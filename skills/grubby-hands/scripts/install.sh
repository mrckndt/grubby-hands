#!/bin/sh
set -eu

GITHUB_BASE="https://github.com/mrckndt/grubby-hands"
GITHUB_GIT="https://github.com/mrckndt/grubby-hands"
FORGEJO_GIT="https://forge.spa5.dev/mrckndt/grubby-hands"

version=""
version_supplied=false
tag=""
release_bases=""

if [ -n "${GRUBBY_HANDS_RELEASE_BASE:-}" ]; then
  release_bases="$GRUBBY_HANDS_RELEASE_BASE"
fi

usage() {
  cat <<'EOF'
Usage: install.sh [OPTIONS]

Install a released grubby-hands binary into ~/.local/bin, or fall back to cargo.

Options:
  --version <vX.Y.Z>     Install this release version instead of the latest.
  --release-base <URL>   Use this release host base instead of GitHub.
  --help                 Show this help.
EOF
}

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      [ "$#" -ge 2 ] || die "--version requires a value"
      version="$2"
      version_supplied=true
      shift 2
      ;;
    --version=*)
      version="${1#--version=}"
      version_supplied=true
      shift
      ;;
    --release-base)
      [ "$#" -ge 2 ] || die "--release-base requires a value"
      release_bases="$2"
      shift 2
      ;;
    --release-base=*)
      release_bases="${1#--release-base=}"
      shift
      ;;
    --help|-h)
      usage
      exit 0
      ;;
    *)
      die "unknown option: $1"
      ;;
  esac
done

if [ "$version_supplied" = true ]; then
  version="${version#v}"
  [ -n "$version" ] || die "invalid version"
  tag="v${version}"
fi

detect_target() {
  case "$(uname -s):$(uname -m)" in
    Darwin:arm64)
      printf '%s\n' "aarch64-apple-darwin"
      ;;
    Linux:x86_64|Linux:amd64)
      printf '%s\n' "x86_64-unknown-linux-gnu"
      ;;
    Linux:aarch64|Linux:arm64)
      printf '%s\n' "aarch64-unknown-linux-gnu"
      ;;
    *)
      return 1
      ;;
  esac
}

target=""
if ! target=$(detect_target); then
  target=""
  printf 'note: no release build for %s %s; installing with cargo instead\n' "$(uname -s)" "$(uname -m)" >&2
elif ! command -v curl >/dev/null 2>&1; then
  die "curl is required to download release builds; install curl and rerun"
fi

if [ -z "$target" ]; then
  release_bases=""
elif [ -z "$release_bases" ]; then
  release_bases="$GITHUB_BASE"
fi

tmp_dir=$(mktemp -d "${TMPDIR:-/tmp}/grubby-hands-install.XXXXXX") || die "failed to create temporary directory"
staged_tmp=""
cleanup() {
  rm -rf "$tmp_dir"
  if [ -n "$staged_tmp" ]; then
    rm -f "$staged_tmp"
  fi
}
trap cleanup 0
trap 'exit 1' INT TERM HUP

# Fetch a URL with curl; HTTPS URLs may not be downgraded to another protocol.
fetch() {
  fetch_url="$1"
  shift
  case "$fetch_url" in
    https://*) curl --proto '=https' -fsSL "$@" "$fetch_url" ;;
    *) curl -fsSL "$@" "$fetch_url" ;;
  esac
}

report_path() {
  report_binary="$1"
  report_dir=$(dirname "$report_binary")
  case ":${PATH:-}:" in
    *":${report_dir}:"*) ;;
    *)
      printf 'note: %s is not on PATH; add it to PATH or run %s directly\n' "$report_dir" "$report_binary"
      ;;
  esac
}

attempt_release() {
  cur_base=${1%/}
  if [ -n "$tag" ]; then
    cur_tag="$tag"
    cur_version="$version"
  else
    latest_url=$(fetch "$cur_base/releases/latest" --max-time 60 -o /dev/null -w '%{url_effective}') || return 1
    case "$latest_url" in
      */releases/tag/*) ;;
      *)
        printf 'warning: could not resolve latest release from %s\n' "$cur_base" >&2
        return 1
        ;;
    esac
    cur_tag=${latest_url##*/releases/tag/}
    cur_tag=${cur_tag%%\?*}
    cur_tag=${cur_tag%%#*}
    [ -n "$cur_tag" ] || return 1
    case "$cur_tag" in
      v*) ;;
      *) cur_tag="v${cur_tag}" ;;
    esac
    cur_version=${cur_tag#v}
    tag="$cur_tag"
    version="$cur_version"
  fi

  asset="grubby-hands-${cur_version}-${target}.tar.gz"
  work_dir="$tmp_dir/attempt"
  rm -rf "$work_dir"
  mkdir -p "$work_dir"

  if ! fetch "$cur_base/releases/download/$cur_tag/$asset" --max-time 300 -o "$work_dir/$asset"; then
    printf 'warning: release asset not available from %s\n' "$cur_base" >&2
    return 1
  fi
  if ! fetch "$cur_base/releases/download/$cur_tag/SHA256SUMS" --max-time 60 -o "$work_dir/SHA256SUMS"; then
    printf 'warning: SHA256SUMS not available from %s\n' "$cur_base" >&2
    return 1
  fi

  expected=$(awk -v f="$asset" '{
    name = $2
    sub(/^\*/, "", name)
    if (name == f) { print $1; exit }
  }' "$work_dir/SHA256SUMS")
  if [ -z "$expected" ]; then
    printf 'warning: %s missing from SHA256SUMS at %s\n' "$asset" "$cur_base" >&2
    return 1
  fi

  if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$work_dir/$asset" | awk '{print $1}')
  elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 "$work_dir/$asset" | awk '{print $1}')
  else
    printf 'warning: sha256sum or shasum is required to verify downloads\n' >&2
    return 1
  fi
  expected=$(printf '%s' "$expected" | tr 'A-F' 'a-f')
  actual=$(printf '%s' "$actual" | tr 'A-F' 'a-f')
  if [ "$actual" != "$expected" ]; then
    printf 'warning: checksum mismatch for %s from %s\n' "$asset" "$cur_base" >&2
    return 1
  fi

  if ! tar -xzf "$work_dir/$asset" -C "$work_dir" 2>/dev/null || [ ! -f "$work_dir/grubby-hands" ]; then
    printf 'warning: release archive from %s could not be extracted\n' "$cur_base" >&2
    return 1
  fi

  bin_dir="$HOME/.local/bin"
  mkdir -p "$bin_dir" || return 1
  install_tmp="$bin_dir/.grubby-hands.$$.tmp"
  staged_tmp="$install_tmp"
  rm -f "$install_tmp"
  if ! cp "$work_dir/grubby-hands" "$install_tmp"; then
    rm -f "$install_tmp"
    staged_tmp=""
    return 1
  fi
  if ! chmod 755 "$install_tmp"; then
    rm -f "$install_tmp"
    staged_tmp=""
    return 1
  fi
  if ! "$install_tmp" --version >/dev/null 2>&1; then
    printf 'warning: downloaded binary from %s failed to run\n' "$cur_base" >&2
    rm -f "$install_tmp"
    staged_tmp=""
    return 1
  fi
  if ! mv -f "$install_tmp" "$bin_dir/grubby-hands"; then
    rm -f "$install_tmp"
    staged_tmp=""
    return 1
  fi
  staged_tmp=""

  installed_path="$bin_dir/grubby-hands"
  installed_version="$cur_version"
  return 0
}

installed=false
for raw_base in $release_bases; do
  if attempt_release "$raw_base"; then
    installed=true
    break
  fi
done

if [ "$installed" = true ]; then
  printf 'installed grubby-hands %s to %s\n' "$installed_version" "$installed_path"
  report_path "$installed_path"
  exit 0
fi

if ! command -v cargo >/dev/null 2>&1; then
  die "could not install from a release and cargo is not available"
fi

cargo_ok=false
for git_url in "$GITHUB_GIT" "$FORGEJO_GIT"; do
  if [ -n "$tag" ]; then
    if cargo install --force --git "$git_url" --tag "$tag"; then
      cargo_ok=true
      break
    fi
  else
    if cargo install --force --git "$git_url"; then
      cargo_ok=true
      break
    fi
  fi
done

if [ "$cargo_ok" != true ]; then
  die "release download and cargo install both failed"
fi

cargo_bin_dir="${CARGO_HOME:-$HOME/.cargo}/bin"
installed_path="$cargo_bin_dir/grubby-hands"
if [ ! -x "$installed_path" ]; then
  found=$(command -v grubby-hands 2>/dev/null || true)
  if [ -n "$found" ]; then
    installed_path="$found"
  fi
fi
if [ ! -x "$installed_path" ]; then
  die "cargo install succeeded but grubby-hands was not found in $cargo_bin_dir"
fi
if ! "$installed_path" --version >/dev/null 2>&1; then
  die "installed grubby-hands failed to run"
fi

printf 'installed grubby-hands via cargo to %s\n' "$installed_path"
report_path "$installed_path"
