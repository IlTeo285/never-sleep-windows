//! Downloads over HTTPS, through WinHTTP: the only network code of the app.
//!
//! WinHTTP uses the proxy and the certificates of Windows. Nothing here relaxes
//! its checks. Every call blocks, so use it on a thread of its own.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_FILE_TOO_LARGE, ERROR_INVALID_DATA, GetLastError, WAIT_TIMEOUT,
};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_OPTION_URL, WINHTTP_QUERY_CUSTOM, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpQueryOption, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts,
};

use crate::startup::wide;

/// All that a server learns about the app.
const AGENT: &str = concat!("never-sleep/", env!("CARGO_PKG_VERSION"));
const HTTPS: u16 = 443;
/// The limit of each phase, in milliseconds. By default finding the server's
/// address has none.
const PHASE_LIMIT: i32 = 10_000;
const REDIRECTS: u32 = 5;
const BLOCK: usize = 64 * 1024;
/// Room for the final address, in UTF-16 units. A longer one is refused.
const URL_ROOM: usize = 16 * 1024;

pub struct Reply {
    pub status: u32,
    /// Empty unless the status is 200.
    pub body: Vec<u8>,
    /// The header, if it is a number of seconds.
    pub retry_after: Option<u64>,
    /// When GitHub accepts requests again, in seconds since 1970.
    pub reset: Option<u64>,
}

/// Gets `path` from `host`, at most `limit` bytes, or returns a Windows error
/// code. `time` and `stop` are looked at between the phases, each of which has a
/// limit of its own.
pub fn get(
    host: &str,
    path: &str,
    limit: usize,
    time: Duration,
    stop: &AtomicBool,
) -> Result<Reply, u32> {
    let started = Instant::now();
    let go_on = || {
        if stop.load(Ordering::SeqCst) {
            Err(ERROR_CANCELLED)
        } else if started.elapsed() >= time {
            Err(WAIT_TIMEOUT)
        } else {
            Ok(())
        }
    };
    go_on()?;
    let (agent, host, path, verb) = (wide(AGENT), wide(host), wide(path), wide("GET"));
    // SAFETY: the text is NUL-terminated and outlives the call.
    let session = Handle::new(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    })?;
    // SAFETY: the session is open; only numbers are passed.
    done(unsafe {
        WinHttpSetTimeouts(
            session.0,
            PHASE_LIMIT,
            PHASE_LIMIT,
            PHASE_LIMIT,
            PHASE_LIMIT,
        )
    })?;
    // SAFETY: the session is open, and the text outlives the call.
    let connection = Handle::new(unsafe { WinHttpConnect(session.0, host.as_ptr(), HTTPS, 0) })?;
    // SAFETY: the connection is open, the texts outlive the call, and the null
    // arguments stand for the defaults.
    let request = Handle::new(unsafe {
        WinHttpOpenRequest(
            connection.0,
            verb.as_ptr(),
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    })?;
    for (option, value) in [
        (WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_COOKIES),
        (
            WINHTTP_OPTION_REDIRECT_POLICY,
            WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
        ),
        (WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS, REDIRECTS),
    ] {
        request.set(option, value)?;
    }
    go_on()?;
    // SAFETY: the request is open and has neither extra headers nor a body.
    done(unsafe { WinHttpSendRequest(request.0, ptr::null(), 0, ptr::null_mut(), 0, 0, 0) })?;
    go_on()?;
    // SAFETY: the request was sent; the reserved argument must be null.
    done(unsafe { WinHttpReceiveResponse(request.0, ptr::null_mut()) })?;
    go_on()?;
    // After redirects this is the address that really answered.
    if !trusted(&request.url()?) {
        return Err(ERROR_INVALID_DATA);
    }
    let status = request
        .number(WINHTTP_QUERY_STATUS_CODE, None)
        .ok_or(ERROR_INVALID_DATA)?;
    let header = |name| {
        request
            .number(WINHTTP_QUERY_CUSTOM, Some(name))
            .map(u64::from)
    };
    let mut body = Vec::new();
    if status == 200 {
        let mut block = vec![0_u8; BLOCK];
        loop {
            go_on()?;
            let read = request.read(&mut block)?;
            if read == 0 {
                break;
            }
            if body.len() + read > limit {
                return Err(ERROR_FILE_TOO_LARGE);
            }
            body.extend_from_slice(&block[..read]);
        }
    }
    Ok(Reply {
        status,
        body,
        retry_after: header("retry-after"),
        reset: header("x-ratelimit-reset"),
    })
}

/// Whether an answer may come from this address: one of GitHub's, over HTTPS,
/// with nothing around the name of the host.
fn trusted(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let in_name = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.');
    matches!(host, "api.github.com" | "github.com")
        || host
            .strip_suffix(".githubusercontent.com")
            .is_some_and(|name| !name.is_empty() && name.bytes().all(in_name))
}

/// Turns the result of a call into the error code, right after that call.
fn done(result: i32) -> Result<(), u32> {
    if result == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// Call immediately after the failure: any other API may replace the code.
fn last_error() -> u32 {
    // SAFETY: only reads this thread's last error code.
    unsafe { GetLastError() }
}

/// A WinHTTP handle, closed when dropped.
struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> Result<Self, u32> {
        if handle.is_null() {
            return Err(last_error());
        }
        Ok(Self(handle))
    }

    fn set(&self, option: u32, value: u32) -> Result<(), u32> {
        // SAFETY: the handle is open; these options take one u32, which is copied.
        done(unsafe {
            WinHttpSetOption(
                self.0,
                option,
                ptr::from_ref(&value).cast(),
                size_of::<u32>() as u32,
            )
        })
    }

    fn url(&self) -> Result<String, u32> {
        let mut buffer = vec![0_u16; URL_ROOM];
        let mut size = size_of_val(buffer.as_slice()) as u32;
        // SAFETY: the handle is open, and the buffer is writable for size bytes.
        done(unsafe {
            WinHttpQueryOption(
                self.0,
                WINHTTP_OPTION_URL,
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        })?;
        let text = buffer.split(|unit| *unit == 0).next().unwrap_or_default();
        String::from_utf16(text).map_err(|_| ERROR_INVALID_DATA)
    }

    /// A header of the answer, if it is there and holds a number.
    fn number(&self, header: u32, name: Option<&str>) -> Option<u32> {
        let name = name.map(wide);
        let mut value = 0_u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: the handle is open, the name is null or NUL-terminated, and
        // with this flag Windows writes one u32. A null index means the first.
        let read = unsafe {
            WinHttpQueryHeaders(
                self.0,
                header | WINHTTP_QUERY_FLAG_NUMBER,
                name.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
                (&raw mut value).cast(),
                &mut size,
                ptr::null_mut(),
            )
        };
        (read != 0).then_some(value)
    }

    /// Returns how much was read. Zero means the end.
    fn read(&self, block: &mut [u8]) -> Result<usize, u32> {
        let mut read = 0_u32;
        // SAFETY: the handle is open, and the block is writable for its length.
        done(unsafe {
            WinHttpReadData(
                self.0,
                block.as_mut_ptr().cast(),
                block.len() as u32,
                &mut read,
            )
        })?;
        Ok(read as usize)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this value uniquely owns the open handle.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{setup, update};

    #[test]
    fn only_github_over_https_is_trusted() {
        for url in [
            "https://api.github.com/repos/IlTeo285/never-sleep-windows/releases/latest",
            "https://github.com/IlTeo285",
            "https://github.com",
            "https://release-assets.githubusercontent.com/file?token=a@b:c",
            "https://objects.githubusercontent.com/file",
        ] {
            assert!(trusted(url), "{url}");
        }
        for url in [
            "",
            "github.com",
            "http://github.com/",
            "https://github.com.evil.com/",
            "https://evilgithub.com/",
            "https://evil@github.com/",
            "https://github.com@evil.com/",
            "https://github.com:443/",
            "https://github.com:8443/",
            "https://evil.com/github.com",
            "https://evil.com/.githubusercontent.com",
            "https://evil.com\\.githubusercontent.com",
            "https://evil.com#.githubusercontent.com",
            "https://githubusercontent.com/",
            "https://.githubusercontent.com/",
            "https://a@b.githubusercontent.com/",
            "https://objects.githubusercontent.com.evil.com/",
            "https://objects.githubusercontent.com:444/",
            "ftp://github.com/",
        ] {
            assert!(!trusted(url), "{url}");
        }
    }

    #[test]
    fn agent_tells_only_name_and_version() {
        assert_eq!(AGENT, format!("never-sleep/{}", update::Version::current()));
    }

    #[test]
    fn stopped_or_late_requests_never_start() {
        let get = |time, stop| {
            get("github.com", "/", 1, time, &AtomicBool::new(stop))
                .err()
                .unwrap()
        };
        assert_eq!(get(Duration::from_secs(30), true), ERROR_CANCELLED);
        assert_eq!(get(Duration::ZERO, false), WAIT_TIMEOUT);
    }

    #[test]
    #[ignore = "downloads the latest release from GitHub, starts nothing; run explicitly"]
    fn native_release_download_matches_its_digest() {
        let stop = AtomicBool::new(false);
        let get = |host: &str, path: &str, limit, time| get(host, path, limit, time, &stop);
        let release = update::latest(get, 0)
            .expect("GitHub answers")
            .expect("there is a release with an installer");
        eprintln!("Latest release: {}", release.version);
        let bytes = update::download(&release, get).expect("download the installer");
        assert_eq!(bytes.len(), release.size);
        assert!(release.digest.is_some(), "GitHub tells the digest");
        assert_eq!(setup::sha256(&bytes), release.digest);
        assert!(bytes.starts_with(b"MZ"), "an executable");
    }
}
