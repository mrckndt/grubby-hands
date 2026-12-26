#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub reason: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub delay: Duration,
    pub chunk_size: Option<usize>,
    pub chunk_delay: Duration,
    pub omit_content_length: bool,
    pub drop_connection: bool,
}

impl Response {
    pub fn new(status: u16) -> Self {
        Self {
            status,
            reason: None,
            headers: Vec::new(),
            body: Vec::new(),
            delay: Duration::ZERO,
            chunk_size: None,
            chunk_delay: Duration::ZERO,
            omit_content_length: false,
            drop_connection: false,
        }
    }

    pub fn drop_connection() -> Self {
        Self {
            drop_connection: true,
            ..Self::new(200)
        }
    }

    pub fn html(body: impl Into<String>) -> Self {
        Self::new(200)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(body.into().into_bytes())
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn chunked(mut self, chunk_size: usize, chunk_delay: Duration) -> Self {
        self.chunk_size = Some(chunk_size);
        self.chunk_delay = chunk_delay;
        self
    }

    pub fn without_content_length(mut self) -> Self {
        self.omit_content_length = true;
        self
    }

    pub fn redirect(status: u16, location: &str) -> Self {
        Self::new(status).with_header("Location", location)
    }

    pub fn content_type(mut self, value: &str) -> Self {
        self.headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        self.headers
            .push(("Content-Type".to_string(), value.to_string()));
        self
    }

    pub fn without_content_type(mut self) -> Self {
        self.headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        self
    }
}

#[derive(Debug, Clone)]
pub struct RequestLog {
    pub path: String,
    pub method: String,
    pub user_agent: Option<String>,
    /// `Host` header without the port (`127.0.0.1` or `localhost`).
    pub host: Option<String>,
    pub started: Instant,
    pub finished: Option<Instant>,
}

pub struct Server {
    port: u16,
    logs: Arc<Mutex<Vec<RequestLog>>>,
    stop: Arc<AtomicBool>,
    accept_threads: Vec<JoinHandle<()>>,
}

fn spawn_accept_loop<F>(
    listener: TcpListener,
    handler: Arc<F>,
    logs: Arc<Mutex<Vec<RequestLog>>>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()>
where
    F: Fn(&Request) -> Response + Send + Sync + 'static,
{
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _addr)) => {
                    // Accepted streams must be blocking; nonblocking is not reliably
                    // reset across platforms when inherited from the listener.
                    let _ = stream.set_nonblocking(false);
                    let handler = Arc::clone(&handler);
                    let logs = Arc::clone(&logs);
                    thread::spawn(move || {
                        serve_connection(stream, handler, logs);
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    })
}

impl Server {
    pub fn new<F>(handler: F) -> Self
    where
        F: Fn(&Request) -> Response + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture listener");
        let port = listener.local_addr().expect("listener addr").port();
        let logs = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let handler = Arc::new(handler);
        let mut accept_threads = vec![spawn_accept_loop(
            listener,
            Arc::clone(&handler),
            Arc::clone(&logs),
            Arc::clone(&stop),
        )];
        // Best effort: also answer on the IPv6 loopback at the same port, so a
        // `localhost` URL reaches this server whichever address resolves first.
        if let Ok(v6) = TcpListener::bind(("::1", port)) {
            accept_threads.push(spawn_accept_loop(
                v6,
                handler,
                Arc::clone(&logs),
                Arc::clone(&stop),
            ));
        }
        Self {
            port,
            logs,
            stop,
            accept_threads,
        }
    }

    /// `path` on this server through another loopback hostname, such as `localhost`.
    pub fn url_on(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base(), path)
    }

    pub fn logs(&self) -> Vec<RequestLog> {
        self.logs.lock().unwrap().clone()
    }

    pub fn paths(&self) -> Vec<String> {
        self.logs().into_iter().map(|entry| entry.path).collect()
    }

    pub fn count(&self, path: &str) -> usize {
        self.paths().iter().filter(|p| p.as_str() == path).count()
    }

    pub fn count_prefix(&self, prefix: &str) -> usize {
        self.paths()
            .iter()
            .filter(|p| p.starts_with(prefix))
            .count()
    }

    pub fn clear_logs(&self) {
        self.logs.lock().unwrap().clear();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake accept loop promptly.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        for handle in self.accept_threads.drain(..) {
            let _ = handle.join();
        }
    }
}

fn serve_connection<F>(mut stream: TcpStream, handler: Arc<F>, logs: Arc<Mutex<Vec<RequestLog>>>)
where
    F: Fn(&Request) -> Response + Send + Sync + 'static,
{
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => {
                buffer.extend_from_slice(&chunk[..n]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if buffer.len() > 64 * 1024 {
                    return;
                }
            }
            Err(_) => return,
        }
    }
    let header_text = String::from_utf8_lossy(&buffer);
    let mut lines = header_text.split("\r\n");
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let request = Request {
        method,
        path,
        headers,
    };
    let started = Instant::now();
    let user_agent = request.header("user-agent").map(str::to_string);
    let log_index = {
        let mut guard = logs.lock().unwrap();
        guard.push(RequestLog {
            path: request.path.clone(),
            method: request.method.clone(),
            user_agent,
            host: request.header("host").map(|host| {
                host.rsplit_once(':')
                    .map_or(host, |(name, _)| name)
                    .to_string()
            }),
            started,
            finished: None,
        });
        guard.len() - 1
    };

    let response = handler(&request);
    if response.drop_connection {
        drop(stream);
        let mut guard = logs.lock().unwrap();
        guard[log_index].finished = Some(Instant::now());
        return;
    }
    if !response.delay.is_zero() {
        thread::sleep(response.delay);
    }
    let reason = response
        .reason
        .clone()
        .unwrap_or_else(|| default_reason(response.status).to_string());
    let mut out = format!("HTTP/1.1 {} {}\r\n", response.status, reason);
    let mut has_content_length = false;
    for (name, value) in &response.headers {
        if name.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    if response.chunk_size.is_some() {
        out.push_str("Transfer-Encoding: chunked\r\n");
    } else if !has_content_length && !response.omit_content_length {
        out.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    }
    out.push_str("Connection: close\r\n\r\n");
    if stream.write_all(out.as_bytes()).is_err() {
        return;
    }
    if let Some(chunk_size) = response.chunk_size {
        let chunk_size = chunk_size.max(1);
        for piece in response.body.chunks(chunk_size) {
            let header = format!("{:x}\r\n", piece.len());
            if stream.write_all(header.as_bytes()).is_err()
                || stream.write_all(piece).is_err()
                || stream.write_all(b"\r\n").is_err()
            {
                return;
            }
            let _ = stream.flush();
            if !response.chunk_delay.is_zero() {
                thread::sleep(response.chunk_delay);
            }
        }
        if stream.write_all(b"0\r\n\r\n").is_err() {
            return;
        }
    } else if stream.write_all(&response.body).is_err() {
        return;
    }
    let _ = stream.flush();
    let mut guard = logs.lock().unwrap();
    guard[log_index].finished = Some(Instant::now());
}

fn default_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Unknown",
    }
}

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub fn new(label: &str) -> Self {
        let unique = format!(
            "{label}-{}-{}",
            std::process::id(),
            TEST_COUNTER.fetch_add(1, Ordering::SeqCst)
        );
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(unique);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create test dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A static article page that extraction keeps as main content: `title` is both the
/// `<title>` and the `<h1>`, and `extra` (HTML, often images) sits between a lead and a
/// trailing paragraph that together clear the usable-Markdown minimum.
pub fn article_html(title: &str, extra: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><main><article>\
         <h1>{title}</h1>\
         <p>This technical article has enough readable prose for readability extraction to keep it as the main content of the page.</p>\
         {extra}\
         <p>Trailing paragraph with additional words so the article is clearly the main content block.</p>\
         </article></main></body></html>"
    )
}

pub fn shell_usable_html() -> String {
    "<!DOCTYPE html><html><head><title>Shell With Fallback</title></head><body>\
     <div id=\"root\"></div><script src=\"/app.js\"></script>\
     <p>Fallback paragraph with short meaningful prose.</p>\
     </body></html>"
        .to_string()
}

pub fn shell_unusable_html() -> String {
    "<!DOCTYPE html><html><head><title>Shell Only</title></head><body>\
     <div id=\"root\"></div><script src=\"/app.js\"></script>\
     </body></html>"
        .to_string()
}

pub fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_grubby-hands")
}

pub struct CliRun {
    pub output: Output,
    pub stdout: String,
    pub stderr: String,
}

impl CliRun {
    pub fn code(&self) -> i32 {
        self.output.status.code().unwrap_or(-1)
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|err| {
            panic!(
                "stdout is not valid JSON: {err}\nstdout:\n{}\nstderr:\n{}",
                self.stdout, self.stderr
            )
        })
    }
}

pub fn run_cli(args: &[&str], cwd: &Path) -> CliRun {
    run_cli_env(args, cwd, &[])
}

pub fn run_cli_env(args: &[&str], cwd: &Path, envs: &[(&str, &str)]) -> CliRun {
    let mut command = Command::new(binary());
    command.args(args).current_dir(cwd);
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command.output().expect("run grubby-hands binary");
    CliRun {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        output,
    }
}

/// Run a `--json --delay 0` capture with `args` into `dest`, from `dir`. With
/// `empty_browser_cache`, Playwright sees an empty browser cache, so a run that tries
/// to render fails the way it does on a machine without browsers.
pub fn run_json(dir: &TestDir, dest: &Path, args: &[&str], empty_browser_cache: bool) -> CliRun {
    let dest = dest.to_str().unwrap();
    let mut all = vec!["--dir", dest, "--json", "--delay", "0"];
    all.extend_from_slice(args);
    if !empty_browser_cache {
        return run_cli(&all, dir.path());
    }
    let cache = dir.join("empty-browser-cache");
    fs::create_dir_all(&cache).unwrap();
    run_cli_env(
        &all,
        dir.path(),
        &[("PLAYWRIGHT_BROWSERS_PATH", cache.to_str().unwrap())],
    )
}

/// The bundle directory of the first report entry, under `dest`.
pub fn bundle_path(dest: &Path, report: &serde_json::Value) -> PathBuf {
    dest.join(
        report["entries"][0]["bundle"]
            .as_str()
            .unwrap_or_else(|| panic!("report has no first bundle: {report}")),
    )
}

pub fn read_json(path: &Path) -> serde_json::Value {
    let text =
        fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("parse {}: {err}\n{text}", path.display()))
}

pub struct ParsedMarkdown {
    pub frontmatter: HashMap<String, String>,
    pub frontmatter_order: Vec<String>,
    /// Items of the `discovered` list, each a map of its quoted string fields.
    pub discovered: Vec<HashMap<String, String>>,
    pub body: String,
}

fn parse_quoted_scalar(value: &str) -> String {
    serde_json::from_str(value)
        .unwrap_or_else(|err| panic!("frontmatter scalar not safely quoted: {value:?}: {err}"))
}

pub fn parse_index_md(text: &str) -> ParsedMarkdown {
    assert!(
        text.starts_with("---\n"),
        "index.md must start with frontmatter: {text}"
    );
    let rest = &text[4..];
    let end = rest.find("\n---\n").expect("frontmatter closing delimiter");
    let front = &rest[..end];
    let body = &rest[end + 5..];
    let mut frontmatter = HashMap::new();
    let mut frontmatter_order = Vec::new();
    let mut discovered: Vec<HashMap<String, String>> = Vec::new();
    let mut in_discovered = false;
    for line in front.lines() {
        if line == "discovered:" {
            in_discovered = true;
            frontmatter_order.push("discovered".to_string());
            continue;
        }
        if in_discovered {
            let (item_line, new_item) = if let Some(rest) = line.strip_prefix("  - ") {
                (rest, true)
            } else if let Some(rest) = line.strip_prefix("    ") {
                (rest, false)
            } else {
                panic!("malformed discovered line: {line:?}")
            };
            if new_item {
                discovered.push(HashMap::new());
            }
            let (key, value) = item_line
                .split_once(": ")
                .unwrap_or_else(|| panic!("malformed discovered field: {line:?}"));
            discovered
                .last_mut()
                .expect("discovered item started")
                .insert(key.to_string(), parse_quoted_scalar(value));
            continue;
        }
        let (key, value) = line
            .split_once(": ")
            .unwrap_or_else(|| panic!("malformed frontmatter line: {line:?}"));
        frontmatter.insert(key.to_string(), parse_quoted_scalar(value));
        frontmatter_order.push(key.to_string());
    }
    ParsedMarkdown {
        frontmatter,
        frontmatter_order,
        discovered,
        body: body.to_string(),
    }
}

/// Read a written bundle: `(index.md text, metadata.json, parsed index.md)`.
pub fn read_bundle(bundle: &Path) -> (String, serde_json::Value, ParsedMarkdown) {
    let metadata = read_json(&bundle.join("metadata.json"));
    let index_text = fs::read_to_string(bundle.join("index.md"))
        .unwrap_or_else(|err| panic!("read {}/index.md: {err}", bundle.display()));
    let parsed = parse_index_md(&index_text);
    (index_text, metadata, parsed)
}

/// Read the bundle of the first report entry, relative to `dest`.
pub fn read_bundle_index(
    dest: &Path,
    report: &serde_json::Value,
) -> (String, serde_json::Value, ParsedMarkdown) {
    read_bundle(&bundle_path(dest, report))
}

pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    condition()
}

pub fn max_overlap(logs: &[RequestLog]) -> usize {
    let mut events: Vec<(Instant, i32)> = Vec::new();
    for log in logs {
        let end = log.finished.unwrap_or_else(Instant::now);
        events.push((log.started, 1));
        events.push((end, -1));
    }
    events.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut current = 0i32;
    let mut max = 0i32;
    for (_, delta) in events {
        current += delta;
        max = max.max(current);
    }
    max as usize
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::new();
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Build a gzip-compressed byte stream using the dev-dependency.
pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}
