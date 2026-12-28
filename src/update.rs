//! Updates: when to look for one, what counts as one, and how far its
//! installation got.
//!
//! The app looks at the latest GitHub release at most once a day, and only
//! offers it. Nothing is downloaded before the user confirms. The work runs on
//! threads of its own, so a slow network never holds up the window, protection,
//! or quitting.
//!
//! The address, the name and the size limit of the installer are decided here.
//! Whatever else the answer contains is ignored, in particular other addresses.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::fetch::{self, Reply};
use crate::settings::Settings;
use crate::setup::{self, Error, Launch};

/// The page that people see, the only address the app ever opens.
pub const PAGE: &str = "https://github.com/IlTeo285/never-sleep-windows/releases/latest";

const API_HOST: &str = "api.github.com";
const LATEST: &str = "/repos/IlTeo285/never-sleep-windows/releases/latest";
const DOWNLOAD_HOST: &str = "github.com";
const DOWNLOADS: &str = "/IlTeo285/never-sleep-windows/releases/download";

const API_LIMIT: usize = 1024 * 1024;
const API_TIME: Duration = Duration::from_secs(30);
const INSTALLER_LIMIT: usize = 64 * 1024 * 1024;
const DOWNLOAD_TIME: Duration = Duration::from_secs(10 * 60);

/// Leaves the PC alone right after signing in.
const FIRST_CHECK: Duration = Duration::from_secs(60);
const HOUR: u64 = 60 * 60;
const DAY: u64 = 24 * HOUR;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    /// `1.2.3` or `v1.2.3`, and nothing else.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut number = || {
            let part = parts.next()?;
            let plain = part.bytes().all(|byte| byte.is_ascii_digit());
            let zeros = part.len() > 1 && part.starts_with('0');
            // Too many digits don't fit, and an empty part is no number.
            (plain && !zeros).then(|| part.parse().ok()).flatten()
        };
        let version = Self(number()?, number()?, number()?);
        parts.next().is_none().then_some(version)
    }

    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("the package has a plain version")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// A public release with an installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// The version as GitHub writes it, possibly with a `v`.
    tag: String,
    pub size: usize,
    /// The SHA-256 of the installer, if GitHub tells one that makes sense.
    pub digest: Option<[u8; 32]>,
}

impl Release {
    fn installer(&self) -> String {
        installer_name(self.version)
    }

    fn path(&self) -> String {
        format!("{DOWNLOADS}/{}/{}", self.tag, self.installer())
    }
}

fn installer_name(version: Version) -> String {
    format!("never-sleep-{version}-setup.exe")
}

/// Reads GitHub's answer. Returns none if it has nothing to offer, and an error
/// if it isn't such an answer, like the sign-in page of a Wi-Fi network.
fn parse_release(body: &[u8]) -> Result<Option<Release>, serde_json::Error> {
    let release: Value = serde_json::from_slice(body)?;
    let tag: String = serde_json::from_value(release["tag_name"].clone())?;
    // Only an explicit no will do.
    let public = release["draft"] == false && release["prerelease"] == false;
    let Some(version) = Version::parse(&tag).filter(|_| public) else {
        return Ok(None);
    };
    let name = installer_name(version);
    let assets = release["assets"].as_array();
    let asset = assets
        .into_iter()
        .flatten()
        .find(|asset| asset["name"] == name.as_str() && asset["state"] == "uploaded");
    let size = asset
        .and_then(|asset| asset["size"].as_u64())
        .and_then(|size| usize::try_from(size).ok())
        .filter(|size| (1..=INSTALLER_LIMIT).contains(size));
    Ok(size.map(|size| Release {
        version,
        tag,
        size,
        digest: asset
            .and_then(|asset| asset["digest"].as_str())
            .and_then(parse_digest),
    }))
}

fn parse_digest(text: &str) -> Option<[u8; 32]> {
    let digits = text.strip_prefix("sha256:")?.as_bytes();
    if digits.len() != 64 {
        return None;
    }
    let value = |digit: u8| char::from(digit).to_digit(16);
    let mut digest = [0_u8; 32];
    for (byte, [high, low]) in digest.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = (value(*high)? * 16 + value(*low)?) as u8;
    }
    Some(digest)
}

/// Asks for the latest release. An error is how many seconds to wait before the
/// next attempt, as GitHub wants it, given the time `now`.
pub fn latest(
    get: impl Fn(&str, &str, usize, Duration) -> Result<Reply, u32>,
    now: u64,
) -> Result<Option<Release>, u64> {
    let reply = get(API_HOST, LATEST, API_LIMIT, API_TIME).map_err(|_| HOUR)?;
    match reply.status {
        200 => parse_release(&reply.body).map_err(|_| HOUR),
        // No release at all.
        404 => Ok(None),
        _ => {
            let reset = reply.reset.map(|reset| reset.saturating_sub(now));
            Err(reply.retry_after.or(reset).unwrap_or(HOUR))
        }
    }
}

/// None unless the whole installer arrived. Its content isn't checked yet.
pub fn download(
    release: &Release,
    get: impl Fn(&str, &str, usize, Duration) -> Result<Reply, u32>,
) -> Option<Vec<u8>> {
    let reply = get(DOWNLOAD_HOST, &release.path(), release.size, DOWNLOAD_TIME).ok()?;
    (reply.status == 200 && reply.body.len() == release.size).then_some(reply.body)
}

/// Downloads, checks and starts the installer of the version that the user
/// confirmed. `stop` is set by whoever comes first: the user who cancels, or
/// this function right before it starts the installer.
fn install<I>(
    version: Version,
    stop: &AtomicBool,
    get: impl Fn(&str, &str, usize, Duration) -> Result<Reply, u32>,
    prepare: impl FnOnce(&str, &[u8], &[u8; 32]) -> Result<I, Error>,
    launch: impl FnOnce(&mut I) -> Launch,
    starting: impl FnOnce(),
) -> Outcome {
    // Read again: the saved result can be a day old and has no digest.
    let release = match latest(&get, 0) {
        Ok(Some(release)) if release.version == version => release,
        Ok(other) => return Outcome::Changed(other.map(|release| release.version)),
        Err(_) => return Outcome::Failed(Error::Failed),
    };
    let Some(digest) = release.digest else {
        return Outcome::Failed(Error::Rejected);
    };
    let Some(bytes) = download(&release, &get) else {
        return Outcome::Failed(Error::Failed);
    };
    let mut installer = match prepare(&release.installer(), &bytes, &digest) {
        Ok(installer) => installer,
        Err(error) => return Outcome::Failed(error),
    };
    if stop.swap(true, Ordering::SeqCst) {
        return Outcome::Stopped;
    }
    starting();
    Outcome::Installed(launch(&mut installer))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    /// The user must still confirm the download.
    Confirming,
    Downloading,
    /// Too late to cancel.
    Starting,
    Failed,
    /// The file wasn't the announced one, and was never started.
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Check,
    Install(Version),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The latest version, or how many seconds to wait after a failure.
    Checked(Result<Option<Version>, u64>),
    /// The installer is about to start. `Installed` follows.
    Starting,
    Installed(Launch),
    Stopped,
    /// The latest version is no longer the one that the user confirmed.
    Changed(Option<Version>),
    Failed(Error),
}

pub trait UpdateBackend {
    /// How long the app has been running.
    fn uptime(&self) -> Duration;
    /// Seconds since 1970.
    fn now(&self) -> u64;
    /// Must not wait. Dropping `done` without an outcome means failure.
    fn start(&mut self, job: Job, stop: Arc<AtomicBool>, done: Sender<Outcome>);
    /// Removes what earlier updates left on the disk.
    fn clean(&mut self);
}

struct Running {
    job: Job,
    stop: Arc<AtomicBool>,
    outcomes: Receiver<Outcome>,
}

/// What a call of `poll` changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Whether the window looks different.
    pub visible: bool,
    /// A version that the user hasn't heard about.
    pub notify: Option<Version>,
}

pub struct Updater {
    /// Whether the installer would update this copy, and not add another.
    pub installed: bool,
    backend: Box<dyn UpdateBackend>,
    running: Option<Running>,
    phase: Phase,
    cleaned: bool,
    /// The phase and the offer after the last `poll`.
    seen: (Phase, Option<Version>),
}

impl Updater {
    pub fn new(backend: Box<dyn UpdateBackend>, installed: bool) -> Self {
        Self {
            installed,
            backend,
            running: None,
            phase: Phase::Idle,
            cleaned: false,
            seen: (Phase::Idle, None),
        }
    }

    /// `wake` runs on other threads, whenever `poll` has something to do.
    pub fn native(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let backend = NativeUpdates {
            started: Instant::now(),
            wake: Arc::new(wake),
        };
        Self::new(Box::new(backend), setup::installed())
    }

    /// Starts nothing.
    pub fn preview() -> Self {
        Self::new(Box::new(PreviewUpdates), true)
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The version to offer, if any.
    pub fn offer(&self, settings: &Settings) -> Option<Version> {
        settings
            .update_version
            .filter(|version| settings.may_check_updates() && *version > Version::current())
    }

    /// Call this regularly. Takes in results and starts a check when one is due.
    pub fn poll(&mut self, settings: &mut Settings) -> Changes {
        let mut notify = None;
        if settings.may_check_updates() {
            notify = self.take_outcomes(settings);
            self.start_due_work(settings);
        } else {
            self.stop();
            self.phase = Phase::Idle;
        }
        let now = (self.phase, self.offer(settings));
        let visible = std::mem::replace(&mut self.seen, now) != now;
        Changes { visible, notify }
    }

    /// Asks the user before anything is downloaded.
    pub fn confirm(&mut self) {
        if matches!(self.phase, Phase::Idle | Phase::Failed | Phase::Rejected) {
            self.phase = Phase::Confirming;
        }
    }

    /// The user confirmed this version.
    pub fn install(&mut self, version: Version) {
        if self.phase == Phase::Confirming {
            // This also takes the place of a check.
            self.stop();
            self.start(Job::Install(version));
            self.phase = Phase::Downloading;
        }
    }

    /// Does nothing once the installer is starting.
    pub fn cancel(&mut self) {
        let canceled = match self.phase {
            Phase::Confirming => true,
            Phase::Downloading => self.stop(),
            _ => false,
        };
        if canceled {
            self.phase = Phase::Idle;
        }
    }

    fn start(&mut self, job: Job) {
        let stop = Arc::new(AtomicBool::new(false));
        let (done, outcomes) = mpsc::channel();
        self.backend.start(job, stop.clone(), done);
        self.running = Some(Running {
            job,
            stop,
            outcomes,
        });
    }

    /// Ends the current work, whose results no longer count. Returns false if it
    /// was too late: then the installer starts, and its results still come.
    fn stop(&mut self) -> bool {
        if let Some(running) = &self.running
            && running.stop.swap(true, Ordering::SeqCst)
        {
            return false;
        }
        self.running = None;
        true
    }

    /// Returns a version that the user hasn't heard about.
    fn take_outcomes(&mut self, settings: &mut Settings) -> Option<Version> {
        let mut notify = None;
        while let Some(running) = &self.running {
            let outcome = match running.outcomes.try_recv() {
                Ok(outcome) => outcome,
                Err(TryRecvError::Empty) => break,
                // Its thread could not start, or panicked.
                Err(TryRecvError::Disconnected) => match running.job {
                    Job::Check => Outcome::Checked(Err(HOUR)),
                    Job::Install(_) => Outcome::Failed(Error::Failed),
                },
            };
            if outcome == Outcome::Starting {
                self.phase = Phase::Starting;
                continue;
            }
            self.running = None;
            match outcome {
                Outcome::Checked(Ok(version)) => {
                    let known = settings.update_version;
                    self.found(version, settings);
                    notify = settings
                        .update_version
                        .filter(|_| settings.update_version != known);
                }
                Outcome::Checked(Err(wait)) => {
                    let next = self.backend.now() + wait.clamp(HOUR, DAY);
                    settings.set_update(next, settings.update_version);
                }
                Outcome::Changed(version) => {
                    self.phase = Phase::Idle;
                    self.found(version, settings);
                }
                Outcome::Installed(Launch::Failed) | Outcome::Failed(Error::Failed) => {
                    self.phase = Phase::Failed;
                }
                Outcome::Failed(Error::Rejected) => self.phase = Phase::Rejected,
                Outcome::Installed(Launch::Started | Launch::Declined)
                | Outcome::Stopped
                | Outcome::Starting => self.phase = Phase::Idle,
            }
        }
        notify
    }

    /// Saves the latest version, if it is newer than this one.
    fn found(&mut self, version: Option<Version>, settings: &mut Settings) {
        let newer = version.filter(|version| *version > Version::current());
        // The user looks at another version, or at one that is gone.
        if newer != settings.update_version {
            self.phase = Phase::Idle;
        }
        settings.set_update(self.backend.now() + DAY, newer);
    }

    fn start_due_work(&mut self, settings: &Settings) {
        if self.running.is_some() || self.backend.uptime() < FIRST_CHECK {
            return;
        }
        if !self.cleaned {
            self.cleaned = true;
            self.backend.clean();
        }
        let (now, next) = (self.backend.now(), settings.update_next);
        // A time too far ahead comes from a clock that was wrong.
        let due = now >= next || next - now > DAY;
        if due && matches!(self.phase, Phase::Idle | Phase::Failed | Phase::Rejected) {
            self.start(Job::Check);
        }
    }
}

struct NativeUpdates {
    started: Instant,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl UpdateBackend for NativeUpdates {
    fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs())
    }

    fn start(&mut self, job: Job, stop: Arc<AtomicBool>, done: Sender<Outcome>) {
        let wake = self.wake.clone();
        let now = self.now();
        // If the thread can't start, `done` is dropped with the closure.
        std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                let send = |outcome| {
                    done.send(outcome).ok();
                    wake();
                };
                let get = |host: &str, path: &str, limit, time| {
                    fetch::get(host, path, limit, time, &stop)
                };
                send(match job {
                    Job::Check => {
                        let found = latest(get, now);
                        Outcome::Checked(found.map(|release| release.map(|found| found.version)))
                    }
                    Job::Install(version) => install(
                        version,
                        &stop,
                        get,
                        |name, bytes, digest| {
                            let root = setup::root().ok_or(Error::Failed)?;
                            setup::prepare(&root, name, bytes, digest)
                        },
                        setup::Installer::launch,
                        || send(Outcome::Starting),
                    ),
                });
            })
            .ok();
    }

    fn clean(&mut self) {
        if let Some(root) = setup::root() {
            setup::clean(&root);
        }
    }
}

struct PreviewUpdates;

impl UpdateBackend for PreviewUpdates {
    fn uptime(&self) -> Duration {
        Duration::ZERO
    }

    fn now(&self) -> u64 {
        0
    }

    fn start(&mut self, _: Job, _: Arc<AtomicBool>, _: Sender<Outcome>) {}

    fn clean(&mut self) {}
}

/// Updates that only exist in tests.
#[cfg(test)]
pub mod fake {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::Sender;
    use std::time::Duration;

    use super::{Job, Outcome, UpdateBackend};

    pub struct Started {
        pub job: Job,
        pub stop: Arc<AtomicBool>,
        done: Sender<Outcome>,
    }

    /// Keeps what was started, for the test to answer or to leave hanging.
    #[derive(Default)]
    pub struct Server {
        pub uptime: Cell<u64>,
        pub now: Cell<u64>,
        pub jobs: RefCell<Vec<Started>>,
        pub started: Cell<u32>,
        pub cleaned: Cell<u32>,
    }

    impl Server {
        /// Sends results of the latest job.
        pub fn answer(&self, outcome: Outcome) {
            let jobs = self.jobs.borrow();
            let latest = jobs.last().expect("a job was started");
            latest.done.send(outcome).ok();
        }
    }

    impl UpdateBackend for Rc<Server> {
        fn uptime(&self) -> Duration {
            Duration::from_secs(self.uptime.get())
        }

        fn now(&self) -> u64 {
            self.now.get()
        }

        fn start(&mut self, job: Job, stop: Arc<AtomicBool>, done: Sender<Outcome>) {
            self.started.set(self.started.get() + 1);
            self.jobs.borrow_mut().push(Started { job, stop, done });
        }

        fn clean(&mut self) {
            self.cleaned.set(self.cleaned.get() + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use serde_json::json;

    use super::fake::Server;
    use super::*;

    const NOW: u64 = 1_800_000_000;
    const NEW: Version = Version(9, 9, 9);
    const NEWER: Version = Version(9, 10, 0);

    #[test]
    fn versions_are_numbers() {
        for (text, expected) in [
            ("0.2.0", Some(Version(0, 2, 0))),
            ("v10.20.30", Some(Version(10, 20, 30))),
            ("4294967295.0.0", Some(Version(u32::MAX, 0, 0))),
            ("4294967296.0.0", None),
            ("", None),
            ("v", None),
            ("1.2", None),
            ("1.2.3.4", None),
            ("1.2.", None),
            ("1..3", None),
            ("vv1.2.3", None),
            ("V1.2.3", None),
            ("01.2.3", None),
            ("1.2.03", None),
            ("+1.2.3", None),
            ("-1.2.3", None),
            ("1.2.3-beta", None),
            ("1.2.3+4", None),
            (" 1.2.3", None),
            ("1.2.3/../x", None),
        ] {
            assert_eq!(Version::parse(text), expected, "{text}");
        }
        assert!(Version(0, 10, 0) > Version(0, 9, 0));
        assert!(Version(1, 0, 0) > Version(0, 99, 99));
        assert_eq!(Version(0, 10, 0).to_string(), "0.10.0");
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    fn answer() -> Value {
        json!({
            "tag_name": "v9.9.9",
            "draft": false,
            "prerelease": false,
            "assets": [
                { "name": "notes.txt", "state": "uploaded", "size": 1 },
                {
                    "name": "never-sleep-9.9.9-setup.exe",
                    "state": "uploaded",
                    "size": 3,
                    "digest": format!("sha256:{}", "0a".repeat(32)),
                    "browser_download_url": "https://evil.example/setup.exe",
                },
            ],
        })
    }

    fn parsed(answer: &Value) -> Option<Release> {
        parse_release(answer.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn release_needs_an_uploaded_installer() {
        let release = parsed(&answer()).unwrap();
        assert_eq!((release.version, release.size), (NEW, 3));
        assert_eq!(release.digest, Some([0x0a; 32]));
        assert_eq!(
            release.path(),
            "/IlTeo285/never-sleep-windows/releases/download/v9.9.9/never-sleep-9.9.9-setup.exe",
            "never the address in the answer"
        );
        let mut plain = answer();
        plain["tag_name"] = json!("9.9.9");
        assert!(parsed(&plain).unwrap().path().contains("/download/9.9.9/"));

        for (field, value) in [
            ("draft", json!(true)),
            ("draft", json!(null)),
            ("prerelease", json!(true)),
            ("tag_name", json!("v9.9.9-beta")),
            ("tag_name", json!("v9.9.8")),
            ("assets", json!([])),
            ("assets", json!(null)),
        ] {
            let mut answer = answer();
            answer[field] = value.clone();
            assert_eq!(parsed(&answer), None, "{field}: {value}");
        }
        for (field, value) in [
            ("name", json!("never-sleep-9.9.9-setup.zip")),
            ("state", json!("open")),
            ("size", json!(0)),
            ("size", json!(INSTALLER_LIMIT + 1)),
            ("size", json!(-1)),
            ("size", json!("3")),
        ] {
            let mut answer = answer();
            answer["assets"][1][field] = value.clone();
            assert_eq!(parsed(&answer), None, "{field}: {value}");
        }
    }

    #[test]
    fn odd_digests_count_as_missing() {
        for digest in [
            json!(null),
            json!(7),
            json!(""),
            json!("0a".repeat(32)),
            json!(format!("sha256:{}", "0a".repeat(31))),
            json!(format!("sha256:{}", "0a".repeat(33))),
            json!(format!("sha256:{}", "0g".repeat(32))),
            json!(format!("sha256:{}", "é".repeat(32))),
            json!(format!("sha512:{}", "0a".repeat(32))),
        ] {
            let mut answer = answer();
            answer["assets"][1]["digest"] = digest.clone();
            let release = parsed(&answer).expect("still worth telling");
            assert_eq!(release.digest, None, "{digest}");
        }
        let upper = format!("sha256:{}", "AF".repeat(32));
        assert_eq!(parse_digest(&upper), Some([0xaf; 32]));
    }

    fn reply(status: u32, body: impl Into<Vec<u8>>) -> Reply {
        Reply {
            status,
            body: body.into(),
            retry_after: None,
            reset: None,
        }
    }

    #[test]
    fn answers_become_results() {
        let latest = |reply: fn() -> Result<Reply, u32>| {
            latest(
                |host, path, limit, time| {
                    assert_eq!((host, path), (API_HOST, LATEST));
                    assert_eq!((limit, time), (API_LIMIT, API_TIME));
                    reply()
                },
                NOW,
            )
            .map(|release| release.map(|release| release.version))
        };
        assert_eq!(
            latest(|| Ok(reply(200, answer().to_string()))),
            Ok(Some(NEW))
        );
        assert_eq!(latest(|| Ok(reply(404, ""))), Ok(None));
        let failures: [fn() -> Result<Reply, u32>; 6] = [
            || Err(12007),
            || Ok(reply(200, "<html>Sign in</html>")),
            || Ok(reply(200, "")),
            || Ok(reply(200, "[]")),
            || Ok(reply(200, "{}")),
            || Ok(reply(500, "")),
        ];
        for failure in failures {
            assert_eq!(latest(failure), Err(HOUR));
        }
        let limited = || {
            Ok(Reply {
                reset: Some(NOW + 5_000),
                ..reply(403, "")
            })
        };
        assert_eq!(latest(limited), Err(5_000));
        let limited = || {
            Ok(Reply {
                retry_after: Some(7_000),
                reset: Some(NOW + 5_000),
                ..reply(429, "")
            })
        };
        assert_eq!(latest(limited), Err(7_000));
        let past = || {
            Ok(Reply {
                reset: Some(NOW - 5),
                ..reply(403, "")
            })
        };
        assert_eq!(latest(past), Err(0), "limited later");
    }

    /// Runs an installation of `NEW` against made-up answers. Returns how it
    /// ended and the steps it took.
    fn try_install(
        release: &Value,
        download: Result<Reply, u32>,
        prepared: Result<(), Error>,
        canceled: bool,
    ) -> (Outcome, Vec<String>) {
        let steps = RefCell::new(Vec::new());
        let step = |name: String| steps.borrow_mut().push(name);
        let stop = AtomicBool::new(false);
        let download = Cell::new(Some(download));
        let outcome = install(
            NEW,
            &stop,
            |host, path, limit, _| {
                if host == API_HOST {
                    return Ok(reply(200, release.to_string()));
                }
                step(format!("get {host}{path} {limit}"));
                download.take().expect("one download")
            },
            |name, bytes, digest| {
                step(format!("prepare {name} {bytes:?} {}", digest[0]));
                stop.store(canceled, Ordering::SeqCst);
                prepared
            },
            |()| {
                step("launch".into());
                Launch::Started
            },
            || step("starting".into()),
        );
        (outcome, steps.into_inner())
    }

    const GET: &str = "get github.com/IlTeo285/never-sleep-windows/releases/download/v9.9.9/never-sleep-9.9.9-setup.exe 3";
    const PREPARE: &str = "prepare never-sleep-9.9.9-setup.exe [97, 98, 99] 10";

    fn owned(steps: &[&str]) -> Vec<String> {
        steps.iter().map(|step| (*step).to_owned()).collect()
    }

    #[test]
    fn installer_starts_only_after_every_check() {
        let abc = || Ok(reply(200, "abc"));
        assert_eq!(
            try_install(&answer(), abc(), Ok(()), false),
            (
                Outcome::Installed(Launch::Started),
                owned(&[GET, PREPARE, "starting", "launch"])
            )
        );
        assert_eq!(
            try_install(&answer(), abc(), Err(Error::Rejected), false),
            (Outcome::Failed(Error::Rejected), owned(&[GET, PREPARE]))
        );
        for incomplete in [
            Err(12002),
            Ok(reply(404, "")),
            Ok(reply(200, "ab")),
            Ok(reply(200, "abcd")),
        ] {
            assert_eq!(
                try_install(&answer(), incomplete, Ok(()), false),
                (Outcome::Failed(Error::Failed), owned(&[GET]))
            );
        }
        let mut unchecked = answer();
        unchecked["assets"][1]["digest"] = json!(null);
        assert_eq!(
            try_install(&unchecked, abc(), Ok(()), false),
            (Outcome::Failed(Error::Rejected), vec![]),
            "not even downloaded"
        );
        let mut other = answer();
        other["tag_name"] = json!("v9.10.0");
        other["assets"][1]["name"] = json!("never-sleep-9.10.0-setup.exe");
        assert_eq!(
            try_install(&other, abc(), Ok(()), false),
            (Outcome::Changed(Some(NEWER)), vec![]),
            "the user confirmed another version"
        );
    }

    #[test]
    fn canceling_before_the_start_prevents_it() {
        assert_eq!(
            try_install(&answer(), Ok(reply(200, "abc")), Ok(()), true),
            (Outcome::Stopped, owned(&[GET, PREPARE]))
        );
    }

    /// An installed copy that has run for a minute, at the time `NOW`.
    fn fixture() -> (Updater, Settings, Rc<Server>) {
        let server = Rc::new(Server::default());
        server.uptime.set(60);
        server.now.set(NOW);
        let updater = Updater::new(Box::new(server.clone()), true);
        (updater, Settings::memory(), server)
    }

    /// Like `fixture`, with `NEW` found and ready to install.
    fn offered() -> (Updater, Settings, Rc<Server>) {
        let (mut updater, mut settings, server) = fixture();
        updater.poll(&mut settings);
        server.answer(Outcome::Checked(Ok(Some(NEW))));
        updater.poll(&mut settings);
        assert_eq!(updater.offer(&settings), Some(NEW));
        (updater, settings, server)
    }

    #[test]
    fn first_check_waits_a_minute_and_the_next_a_day() {
        let (mut updater, mut settings, server) = fixture();
        server.uptime.set(59);
        updater.poll(&mut settings);
        assert_eq!((server.started.get(), server.cleaned.get()), (0, 0));
        server.uptime.set(60);
        updater.poll(&mut settings);
        updater.poll(&mut settings);
        assert_eq!((server.started.get(), server.cleaned.get()), (1, 1));
        server.answer(Outcome::Checked(Ok(None)));
        assert_eq!(updater.poll(&mut settings), Changes::default());
        assert_eq!(settings.update_next, NOW + DAY);

        // The app starts again an hour later, and then once more after a day.
        for (now, started) in [(NOW + HOUR, 1), (NOW + DAY - 1, 1), (NOW + DAY, 2)] {
            let mut updater = Updater::new(Box::new(server.clone()), true);
            server.now.set(now);
            updater.poll(&mut settings);
            assert_eq!(server.started.get(), started, "at {now}");
        }

        // The clock was a year ahead during the last check.
        server.now.set(NOW - 365 * DAY);
        let mut updater = Updater::new(Box::new(server.clone()), true);
        updater.poll(&mut settings);
        assert_eq!(server.started.get(), 3);
    }

    #[test]
    fn failed_checks_wait_and_stay_silent() {
        for (wait, expected) in [
            (0, HOUR),
            (HOUR, HOUR),
            (2 * HOUR, 2 * HOUR),
            (9 * DAY, DAY),
            (u64::MAX, DAY),
        ] {
            let (mut updater, mut settings, server) = fixture();
            updater.poll(&mut settings);
            server.answer(Outcome::Checked(Err(wait)));
            assert_eq!(updater.poll(&mut settings), Changes::default());
            assert_eq!(settings.update_next, NOW + expected);
            server.now.set(NOW + expected - 1);
            updater.poll(&mut settings);
            assert_eq!(server.started.get(), 1);
            server.now.set(NOW + expected);
            updater.poll(&mut settings);
            assert_eq!(server.started.get(), 2);
        }

        // A thread that never started, or panicked.
        let (mut updater, mut settings, server) = fixture();
        updater.poll(&mut settings);
        server.jobs.borrow_mut().clear();
        updater.poll(&mut settings);
        assert_eq!(settings.update_next, NOW + HOUR);
        assert_eq!(updater.phase(), Phase::Idle);

        // A failure keeps an earlier offer.
        let (mut updater, mut settings, server) = offered();
        server.now.set(NOW + DAY);
        updater.poll(&mut settings);
        server.answer(Outcome::Checked(Err(HOUR)));
        updater.poll(&mut settings);
        assert_eq!(updater.offer(&settings), Some(NEW));
    }

    #[test]
    fn each_new_version_notifies_once() {
        let (mut updater, mut settings, server) = fixture();
        let mut check = |found| {
            server.now.set(server.now.get() + DAY);
            updater.poll(&mut settings);
            server.answer(Outcome::Checked(Ok(found)));
            let changes = updater.poll(&mut settings);
            assert_eq!(updater.poll(&mut settings), Changes::default());
            (changes.visible, changes.notify, updater.offer(&settings))
        };
        assert_eq!(check(Some(Version::current())), (false, None, None));
        assert_eq!(check(Some(Version(0, 0, 1))), (false, None, None));
        assert_eq!(check(Some(NEW)), (true, Some(NEW), Some(NEW)));
        assert_eq!(check(Some(NEW)), (false, None, Some(NEW)));
        assert_eq!(check(Some(NEWER)), (true, Some(NEWER), Some(NEWER)));
        assert_eq!(check(None), (true, None, None), "taken back");

        // Known from before the app started again.
        settings.set_update(NOW, Some(NEW));
        let mut updater = Updater::new(Box::new(server.clone()), true);
        assert_eq!(updater.poll(&mut settings).notify, None);
        server.answer(Outcome::Checked(Ok(Some(NEW))));
        assert_eq!(updater.poll(&mut settings).notify, None);

        // The update was installed.
        settings.set_update(NOW, Some(Version::current()));
        assert_eq!(updater.offer(&settings), None);
    }

    #[test]
    fn turned_off_means_no_work_and_no_offer() {
        let (mut updater, mut settings, server) = fixture();
        settings.set_check_updates(false).unwrap();
        for _ in 0..3 {
            assert_eq!(updater.poll(&mut settings), Changes::default());
        }
        assert_eq!((server.started.get(), server.cleaned.get()), (0, 0));

        let (mut updater, mut settings, server) = offered();
        updater.confirm();
        updater.install(NEW);
        settings.set_check_updates(false).unwrap();
        assert!(updater.poll(&mut settings).visible);
        assert!(server.jobs.borrow()[1].stop.load(Ordering::SeqCst));
        assert_eq!(updater.phase(), Phase::Idle);
        assert_eq!(updater.offer(&settings), None);
    }

    #[test]
    fn installation_needs_a_confirmation() {
        let (mut updater, mut settings, server) = offered();
        updater.install(NEW);
        assert_eq!(server.started.get(), 1, "only the check");
        updater.confirm();
        assert_eq!(updater.phase(), Phase::Confirming);
        assert_eq!(server.started.get(), 1);
        updater.cancel();
        assert_eq!(updater.phase(), Phase::Idle);

        updater.confirm();
        updater.install(NEW);
        assert_eq!(updater.phase(), Phase::Downloading);
        assert_eq!(server.jobs.borrow()[1].job, Job::Install(NEW));
        // Never replaced by a check, however long it takes.
        server.now.set(NOW + 2 * DAY);
        updater.poll(&mut settings);
        assert_eq!(server.started.get(), 2);
        server.answer(Outcome::Starting);
        updater.poll(&mut settings);
        assert_eq!(updater.phase(), Phase::Starting);
    }

    #[test]
    fn results_of_the_installation_are_shown() {
        for (outcome, phase, offer) in [
            (Outcome::Installed(Launch::Started), Phase::Idle, Some(NEW)),
            (Outcome::Installed(Launch::Declined), Phase::Idle, Some(NEW)),
            (Outcome::Installed(Launch::Failed), Phase::Failed, Some(NEW)),
            (Outcome::Failed(Error::Failed), Phase::Failed, Some(NEW)),
            (Outcome::Failed(Error::Rejected), Phase::Rejected, Some(NEW)),
            (Outcome::Stopped, Phase::Idle, Some(NEW)),
            (Outcome::Changed(Some(NEWER)), Phase::Idle, Some(NEWER)),
            (Outcome::Changed(None), Phase::Idle, None),
        ] {
            let (mut updater, mut settings, server) = offered();
            updater.confirm();
            updater.install(NEW);
            server.answer(outcome.clone());
            assert_eq!(updater.poll(&mut settings).notify, None, "{outcome:?}");
            assert_eq!(updater.phase(), phase, "{outcome:?}");
            assert_eq!(updater.offer(&settings), offer, "{outcome:?}");
            if phase == Phase::Failed {
                updater.confirm();
                assert_eq!(updater.phase(), Phase::Confirming, "try again");
            }
        }

        // Its thread is gone without a word.
        let (mut updater, mut settings, server) = offered();
        updater.confirm();
        updater.install(NEW);
        server.jobs.borrow_mut().clear();
        updater.poll(&mut settings);
        assert_eq!(updater.phase(), Phase::Failed);
    }

    #[test]
    fn whoever_is_first_wins_between_cancel_and_start() {
        let (mut updater, mut settings, server) = offered();
        updater.confirm();
        updater.install(NEW);
        updater.cancel();
        assert_eq!(updater.phase(), Phase::Idle);
        assert!(server.jobs.borrow()[1].stop.load(Ordering::SeqCst));
        server.answer(Outcome::Failed(Error::Failed));
        updater.poll(&mut settings);
        assert_eq!(updater.phase(), Phase::Idle, "nobody asks any more");

        updater.confirm();
        updater.install(NEW);
        // What the installation does right before it starts the file.
        assert!(!server.jobs.borrow()[2].stop.swap(true, Ordering::SeqCst));
        updater.cancel();
        assert_eq!(updater.phase(), Phase::Downloading, "too late");
        server.answer(Outcome::Starting);
        server.answer(Outcome::Installed(Launch::Started));
        updater.poll(&mut settings);
        assert_eq!(updater.phase(), Phase::Idle);
    }

    #[test]
    fn a_new_result_ends_the_question_about_the_old_one() {
        for (found, phase) in [
            (Some(NEW), Phase::Confirming),
            (Some(NEWER), Phase::Idle),
            (None, Phase::Idle),
        ] {
            let (mut updater, mut settings, server) = offered();
            server.now.set(NOW + DAY);
            updater.poll(&mut settings);
            updater.confirm();
            server.answer(Outcome::Checked(Ok(found)));
            updater.poll(&mut settings);
            assert_eq!(updater.phase(), phase, "{found:?}");
        }
    }
}
