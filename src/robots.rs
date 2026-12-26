//! robots.txt for Discovered URLs: a per-run cache by origin, fetched through the
//! shared scheduler, with the RFC 9309 outcome table and a `Crawl-delay` cap. This is
//! the only module that touches the robots.txt parser.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use texting_robots::Robot;
use tokio::task::JoinSet;
use url::Url;

use crate::http::{HttpClient, PageFetchError, PageFetchFailure, PageResponse, Scheduler};

/// Product token matched against robots.txt `User-agent` lines.
pub(crate) const ROBOTS_TOKEN: &str = "grubby-hands";
/// Longest `Crawl-delay` honored; a longer one disallows the origin for the run.
pub(crate) const MAX_CRAWL_DELAY: Duration = Duration::from_secs(30);

/// What one origin's robots.txt allows for the run.
enum Rules {
    AllowAll,
    DisallowAll,
    Parsed(Box<Robot>),
}

impl Rules {
    fn allows(&self, url: &Url) -> bool {
        match self {
            Self::AllowAll => true,
            Self::DisallowAll => false,
            Self::Parsed(robot) => robot.allowed(url.as_str()),
        }
    }
}

/// How a robots.txt body parsed.
#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    DisallowAll,
    /// Parsed rules, with the matched group's `Crawl-delay` when present.
    Parsed {
        crawl_delay: Option<Duration>,
    },
}

/// Whether a failed robots.txt fetch allows everything: 4xx other than 429 does; 429,
/// 5xx after retries, transport failures, and any redirect, bound, or challenge
/// failure disallow the origin. A 2xx response is parsed instead.
fn failure_allows_all(failure: &PageFetchFailure) -> bool {
    matches!(
        failure.error,
        PageFetchError::HttpStatus { status, .. } if (400..500).contains(&status) && status != 429
    )
}

/// Parse a robots.txt body for [`ROBOTS_TOKEN`]. An unparseable body or a
/// `Crawl-delay` over [`MAX_CRAWL_DELAY`] disallows the origin.
fn parse(body: &[u8]) -> (Outcome, Option<Robot>) {
    let Ok(robot) = Robot::new(ROBOTS_TOKEN, body) else {
        return (Outcome::DisallowAll, None);
    };
    let crawl_delay = match robot.delay {
        Some(seconds) if seconds.is_finite() && seconds > 0.0 => {
            match Duration::try_from_secs_f32(seconds) {
                Ok(delay) if delay <= MAX_CRAWL_DELAY => Some(delay),
                _ => return (Outcome::DisallowAll, None),
            }
        }
        _ => None,
    };
    (Outcome::Parsed { crawl_delay }, Some(robot))
}

/// `scheme://host:port` of `url`: robots.txt applies per origin.
fn origin_key(url: &Url) -> String {
    format!(
        "{}://{}:{}",
        url.scheme(),
        url.host_str().unwrap_or(""),
        url.port_or_known_default().unwrap_or(0)
    )
}

/// robots.txt rules of every origin a run has asked about.
#[derive(Default)]
pub(crate) struct RobotsCache {
    origins: HashMap<String, Rules>,
}

impl RobotsCache {
    /// Whether robots.txt allows capturing `url`. The origin's robots.txt is fetched
    /// once per run, by [`Self::prefetch`] or else on first use; a `Crawl-delay`
    /// raises the host's page spacing.
    pub(crate) async fn allows(
        &mut self,
        http: &HttpClient,
        scheduler: &Arc<Scheduler>,
        url: &Url,
    ) -> bool {
        let key = origin_key(url);
        if let Some(rules) = self.origins.get(&key) {
            return rules.allows(url);
        }
        let rules = Self::load(http, scheduler, url).await;
        let allowed = rules.allows(url);
        self.origins.insert(key, rules);
        allowed
    }

    /// Fetch, concurrently through the shared scheduler, the robots.txt of every
    /// origin among `urls` not already known, so later [`Self::allows`] calls answer
    /// without waiting on one origin after another. Each origin is fetched once per
    /// run; a `Crawl-delay` raises the host's page spacing before this returns.
    pub(crate) async fn prefetch<'a>(
        &mut self,
        http: &HttpClient,
        scheduler: &Arc<Scheduler>,
        urls: impl IntoIterator<Item = &'a Url>,
    ) {
        let mut pending: Vec<String> = Vec::new();
        let mut queued: HashSet<String> = HashSet::new();
        let mut join_set: JoinSet<(usize, Rules)> = JoinSet::new();
        for url in urls {
            let key = origin_key(url);
            if self.origins.contains_key(&key) || !queued.insert(key.clone()) {
                continue;
            }
            let (http, scheduler, url) = (http.clone(), Arc::clone(scheduler), url.clone());
            let slot = pending.len();
            pending.push(key);
            join_set.spawn(async move { (slot, Self::load(&http, &scheduler, &url).await) });
        }
        let mut loaded: Vec<Option<Rules>> = pending.iter().map(|_| None).collect();
        while let Some(joined) = join_set.join_next().await {
            if let Ok((slot, rules)) = joined {
                loaded[slot] = Some(rules);
            }
        }
        for (key, rules) in pending.into_iter().zip(loaded) {
            // A fetch task that did not finish leaves its outcome unknown: the origin is
            // disallowed rather than fetched a second time.
            self.origins
                .insert(key, rules.unwrap_or(Rules::DisallowAll));
        }
    }

    async fn load(http: &HttpClient, scheduler: &Arc<Scheduler>, url: &Url) -> Rules {
        let Ok(robots_url) = url.join("/robots.txt") else {
            return Rules::DisallowAll;
        };
        let response: PageResponse = match http.fetch_robots(scheduler, &robots_url).await {
            Ok(response) => response,
            Err(failure) if failure_allows_all(&failure) => return Rules::AllowAll,
            Err(_) => return Rules::DisallowAll,
        };
        match parse(&response.body) {
            (Outcome::Parsed { crawl_delay }, Some(robot)) => {
                if let Some(delay) = crawl_delay {
                    scheduler.raise_page_delay(url, delay).await;
                }
                Rules::Parsed(Box::new(robot))
            }
            _ => Rules::DisallowAll,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(error: PageFetchError) -> PageFetchFailure {
        PageFetchFailure {
            error,
            final_url: None,
        }
    }

    fn status(status: u16) -> PageFetchFailure {
        failure(PageFetchError::HttpStatus {
            status,
            reason: String::new(),
        })
    }

    #[test]
    fn fetch_failures_follow_rfc_9309() {
        for code in [400, 401, 403, 404, 410, 451] {
            assert!(failure_allows_all(&status(code)), "{code}");
        }
        for code in [429, 500, 502, 503, 504] {
            assert!(!failure_allows_all(&status(code)), "{code}");
        }
        for error in [
            PageFetchError::RequestFailed("reset".into()),
            PageFetchError::RetryAfterTooLong { status: 503 },
            PageFetchError::BotChallenge { status: 403 },
            PageFetchError::TooManyRedirects,
            PageFetchError::NonHttpUrl,
            PageFetchError::CredentialsInUrl,
            PageFetchError::BodyTooLarge,
        ] {
            assert!(!failure_allows_all(&failure(error.clone())), "{error:?}");
        }
    }

    #[test]
    fn parsing_matches_the_grubby_hands_group_and_caps_crawl_delay() {
        let (outcome, robot) = parse(
            b"User-agent: grubby-hands\nDisallow: /private\nCrawl-delay: 2.5\n\nUser-agent: *\nDisallow: /\n",
        );
        assert_eq!(
            outcome,
            Outcome::Parsed {
                crawl_delay: Some(Duration::from_millis(2500))
            }
        );
        let robot = robot.expect("parsed rules");
        assert!(!robot.allowed("https://e.x/private/a"));
        assert!(robot.allowed("https://e.x/public"));

        let (outcome, _) = parse(b"User-agent: *\nDisallow: /tmp\n");
        assert_eq!(outcome, Outcome::Parsed { crawl_delay: None });

        let (outcome, robot) = parse(b"User-agent: *\nCrawl-delay: 31\n");
        assert_eq!(outcome, Outcome::DisallowAll);
        assert!(robot.is_none());
        let (outcome, _) = parse(b"User-agent: *\nCrawl-delay: 30\n");
        assert_eq!(
            outcome,
            Outcome::Parsed {
                crawl_delay: Some(Duration::from_secs(30))
            }
        );
    }

    #[test]
    fn origins_include_scheme_and_port() {
        let a = origin_key(&Url::parse("https://e.x/a").unwrap());
        assert_eq!(a, "https://e.x:443");
        assert_eq!(origin_key(&Url::parse("https://e.x:443/b").unwrap()), a);
        assert_ne!(origin_key(&Url::parse("http://e.x/a").unwrap()), a);
        assert_ne!(origin_key(&Url::parse("https://e.x:8443/a").unwrap()), a);
    }
}
