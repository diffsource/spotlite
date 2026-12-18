//! Self-update from the latest stable GitHub release of diffsource/spotlite.
//!
//! Trust: HTTPS to api.github.com, the asset URL must sit under this repository's release
//! downloads, and the file must match the SHA-256 digest GitHub reports for it. The new exe
//! replaces the running one (which is renamed to `.old`, allowed while it runs) and takes over
//! when Spotlite restarts.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::core::{HSTRING, PCWSTR};

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/diffsource/spotlite/releases/latest";
const DOWNLOAD_PREFIX: &str = "https://github.com/diffsource/spotlite/releases/download/";
const ASSET: &str = "Spotlite.exe";
const MAX_DOWNLOAD: usize = 64 << 20;
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    Downloading(String),
    /// Installed on disk; runs after the next restart.
    Installed(String),
    Failed(String),
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn status() -> Status {
    STATUS.lock().map(|s| s.clone()).unwrap_or(Status::Idle)
}

fn set(status: Status, notify: fn()) {
    if let Ok(mut s) = STATUS.lock() {
        *s = status;
    }
    notify();
}

pub fn installed() -> bool {
    matches!(status(), Status::Installed(_))
}

/// Checks and installs on a worker thread; `notify` runs (on that thread) after every status change.
pub fn check_async(notify: fn()) {
    if installed() || BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        set(Status::Checking, notify);
        let result = run(|version| set(Status::Downloading(version.to_string()), notify));
        set(
            match result {
                Ok(Some(version)) => Status::Installed(version),
                Ok(None) => Status::UpToDate,
                Err(e) => Status::Failed(e),
            },
            notify,
        );
        BUSY.store(false, Ordering::Release);
    });
}

/// One full update. `Ok(Some(version))` once the new exe is in place, `Ok(None)` when current.
pub fn run(downloading: impl Fn(&str)) -> Result<Option<String>, String> {
    let json = String::from_utf8(get(API_HOST, API_PATH, 1 << 20)?).map_err(|_| "invalid answer".to_string())?;
    let release = parse_release(&json).ok_or("no valid release found")?;
    if parse_version(&release.tag) <= parse_version(CURRENT) {
        return Ok(None);
    }
    let (host, path) = release.url.strip_prefix("https://").and_then(|r| r.split_once('/')).ok_or("invalid download URL")?;
    downloading(&release.tag);
    let bytes = get(host, &format!("/{path}"), MAX_DOWNLOAD)?;
    if sha256(&bytes)? != release.sha256 {
        return Err("download does not match GitHub's checksum".into());
    }
    replace_exe(&bytes)?;
    Ok(Some(release.tag.trim_start_matches('v').to_string()))
}

struct Release {
    tag: String,
    url: String,
    sha256: [u8; 32],
}

/// The few fields needed from GitHub's release JSON. `/releases/latest` never returns drafts or
/// pre-releases. Field order inside an asset (name … digest … browser_download_url) is GitHub's.
fn parse_release(json: &str) -> Option<Release> {
    let tag = string_field(json, "tag_name")?;
    parse_version(&tag)?;
    // The first "digest" and "browser_download_url" after the asset's name belong to that asset.
    let start = json.match_indices("\"name\"").map(|(i, _)| i).find(|&i| string_field(&json[i..], "name").as_deref() == Some(ASSET))?;
    let asset = &json[start..];
    let url = string_field(asset, "browser_download_url")?;
    if !url.starts_with(DOWNLOAD_PREFIX) || !url.ends_with(&format!("/{ASSET}")) {
        return None;
    }
    let digest = string_field(asset, "digest")?;
    let hex = digest.strip_prefix("sha256:")?;
    if hex.len() != 64 {
        return None;
    }
    let mut sha256 = [0u8; 32];
    for (i, b) in sha256.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(Release { tag, url, sha256 })
}

/// `"key": "value"` → value (no escapes needed for the fields read here).
fn string_field(json: &str, key: &str) -> Option<String> {
    let at = json.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = json[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

fn sha256(data: &[u8]) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.ok().map_err(|e| e.message())?;
    Ok(out)
}

/// HTTPS GET with redirects (GitHub sends downloads on to its CDN), at most `limit` bytes.
fn get(host: &str, path: &str, limit: usize) -> Result<Vec<u8>, String> {
    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                let _ = unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }
    let fail = |what: &str| format!("{what} failed: {}", windows::core::Error::from_thread().message());
    unsafe {
        let agent = HSTRING::from(format!("Spotlite/{CURRENT}"));
        let session = Handle(WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(fail("WinHttpOpen"));
        }
        let connect = Handle(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0));
        if connect.0.is_null() {
            return Err(fail("connect"));
        }
        let request = Handle(WinHttpOpenRequest(connect.0, &HSTRING::from("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if request.0.is_null() {
            return Err(fail("request"));
        }
        let headers: Vec<u16> = "Accept: application/vnd.github+json, application/octet-stream\r\n".encode_utf16().collect();
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0).map_err(|e| e.message())?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| e.message())?;
        let (mut code, mut size) = (0u32, 4u32);
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut code as *mut u32 as _), &mut size, std::ptr::null_mut())
            .map_err(|e| e.message())?;
        if code != 200 {
            return Err(format!("HTTP {code}"));
        }
        let mut body = Vec::new();
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut read = 0u32;
            WinHttpReadData(request.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut read).map_err(|e| e.message())?;
            if read == 0 {
                return Ok(body);
            }
            body.extend_from_slice(&buf[..read as usize]);
            if body.len() > limit {
                return Err("download is unexpectedly large".into());
            }
        }
    }
}

fn old_path(exe: &std::path::Path) -> PathBuf {
    exe.with_extension("old")
}

/// Writes the verified bytes next to the running exe, then swaps the two files.
fn replace_exe(bytes: &[u8]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let new = exe.with_extension("update");
    let old = old_path(&exe);
    std::fs::write(&new, bytes).map_err(|e| format!("cannot write update: {e}"))?;
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(format!("cannot replace Spotlite: {e}"));
    }
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe); // put the running version back
        let _ = std::fs::remove_file(&new);
        return Err(format!("cannot replace Spotlite: {e}"));
    }
    Ok(())
}

/// Removes the previous exe left behind by an update (it is no longer running by now).
pub fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_path(&exe));
    }
}

/// Starts the (new) exe and lets it wait for this process to quit; the caller then exits.
pub fn restart(open_settings: bool) {
    if let Ok(exe) = std::env::current_exe() {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--restarted");
        if open_settings {
            cmd.arg("--settings");
        }
        let _ = cmd.spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"url":"x","tag_name":"v0.3.0","draft":false,"prerelease":false,"assets":[{"url":"https://api.github.com/a","name":"Other.zip","digest":"sha256:00","browser_download_url":"https://github.com/diffsource/spotlite/releases/download/v0.3.0/Other.zip"},{"url":"https://api.github.com/b","name":"Spotlite.exe","uploader":{"login":"x","url":"y"},"size":5,"digest":"sha256:aa5b1a3d18e73d0f047a3c599a02ae8a99ddbad8f20d0e6eff0d57fe308b9ccd","browser_download_url":"https://github.com/diffsource/spotlite/releases/download/v0.3.0/Spotlite.exe"}]}"#;

    #[test]
    fn reads_the_spotlite_asset_only() {
        let r = parse_release(SAMPLE).unwrap();
        assert_eq!(r.tag, "v0.3.0");
        assert!(r.url.ends_with("/v0.3.0/Spotlite.exe"));
        assert_eq!(r.sha256[0], 0xaa);
        assert_eq!(r.sha256[31], 0xcd);
    }

    #[test]
    fn reads_pretty_printed_json() {
        let pretty = SAMPLE.replace("\":\"", "\": \"").replace(",\"", ",\n  \"");
        assert_eq!(parse_release(&pretty).unwrap().tag, "v0.3.0");
    }

    #[test]
    fn rejects_foreign_download_urls() {
        let evil = SAMPLE.replace("https://github.com/diffsource/spotlite/releases/download/v0.3.0/Spotlite.exe", "https://example.com/Spotlite.exe");
        assert!(parse_release(&evil).is_none());
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("v1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
    }

    #[test]
    fn sha256_of_abc() {
        assert_eq!(sha256(b"abc").unwrap()[..4], [0xba, 0x78, 0x16, 0xbf]);
    }
}
