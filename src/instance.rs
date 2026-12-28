//! One running copy per user session.
//!
//! Three named objects connect the copies. Owning the mutex, not its mere
//! existence, makes a process the active copy, and Windows passes it on when
//! that process ends, however it ends. A later manual launch asks for the window
//! through the `request` event and leaves once `opened` answers. The events
//! exist before anyone can own the mutex, so a request made while the active
//! copy still starts waits for it.
//!
//! Rune's `single_instance` isn't used: a launch that arrives before its event
//! loop runs makes it start new processes over and over.

use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, WAIT_ABANDONED_0, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, ReleaseMutex, ResetEvent, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

use crate::settings::APP_ID;
use crate::startup::wide;

/// How long a launch waits for the active copy to answer or to end.
const LIMIT: Duration = Duration::from_secs(10);
/// One answer releases one launch, and simultaneous requests count as one, so
/// each launch asks again until it gets its own.
const ASK_AGAIN: Duration = Duration::from_millis(250);

/// A kernel object, closed when dropped.
struct Object(HANDLE);

impl Object {
    fn new(handle: HANDLE) -> Option<Self> {
        (!handle.is_null()).then_some(Self(handle))
    }

    /// An event that releases one wait and then resets itself.
    fn event(name: &str) -> Option<Self> {
        let name = wide(name);
        // SAFETY: the name is NUL-terminated and outlives the call.
        Self::new(unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) })
    }

    /// A mutex that this call never takes.
    fn mutex(name: &str) -> Option<Self> {
        let name = wide(name);
        // SAFETY: the name is NUL-terminated and outlives the call.
        Self::new(unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) })
    }

    /// Whether the object was signaled in time. A mutex left by a thread that
    /// ended without releasing it is taken all the same.
    fn wait(&self, milliseconds: u32) -> bool {
        // SAFETY: the handle stays open as long as self.
        let result = unsafe { WaitForSingleObject(self.0, milliseconds) };
        matches!(result, WAIT_OBJECT_0 | WAIT_ABANDONED_0)
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: this value uniquely owns the open handle.
        unsafe { CloseHandle(self.0) };
    }
}

/// How launches and the active copy talk.
pub struct Signals {
    request: Object,
    opened: Object,
}

// SAFETY: Windows allows any thread to set, reset, wait for and close an event.
unsafe impl Send for Signals {}
// SAFETY: as above, also at the same time.
unsafe impl Sync for Signals {}

impl Signals {
    /// Tells a waiting launch that its window is open.
    pub fn confirm(&self) {
        // SAFETY: the handle stays open as long as self.
        unsafe { SetEvent(self.opened.0) };
    }

    fn take_request(&self, milliseconds: u32) -> bool {
        self.request.wait(milliseconds)
    }

    fn ask(&self) {
        // SAFETY: both handles stay open as long as self. An answer to an earlier
        // launch must not count for this one, so it goes first.
        unsafe {
            ResetEvent(self.opened.0);
            SetEvent(self.request.0);
        }
    }
}

/// Proof that this process is the active copy. It must stay on the thread that
/// got it, which owns the mutex; its raw handle already keeps it there.
pub struct Instance {
    active: Object,
    signals: Arc<Signals>,
}

impl Instance {
    /// Calls `on_request`, on a thread of its own, for every launch that wants
    /// the window, including those that came before this call. `on_request` must
    /// lead to `confirm` once the window is open.
    pub fn listen(&self, on_request: impl Fn(Arc<Signals>) + Send + 'static) {
        let signals = self.signals.clone();
        // Without this thread later launches still end, at their time limit.
        std::thread::Builder::new()
            .name("instance".into())
            .spawn(move || {
                while signals.take_request(INFINITE) {
                    on_request(signals.clone());
                }
            })
            .ok();
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: this thread owns the mutex, whose handle is still open.
        unsafe { ReleaseMutex(self.active.0) };
    }
}

/// Returns none if this process must exit, because another copy runs. A manual
/// launch first makes that copy open its window, or takes over if it ends; an
/// automatic one never disturbs it.
pub fn claim(automatic: bool) -> Option<Instance> {
    claim_named(&format!("Local\\{APP_ID}"), automatic, LIMIT)
}

fn claim_named(prefix: &str, automatic: bool, limit: Duration) -> Option<Instance> {
    // Creation fails if the objects belong to a copy with higher privileges:
    // that copy runs, so this one must not.
    let signals = Arc::new(Signals {
        request: Object::event(&format!("{prefix}-request"))?,
        opened: Object::event(&format!("{prefix}-opened"))?,
    });
    let active = Object::mutex(&format!("{prefix}-active"))?;
    if !active.wait(0) && (automatic || !hand_over(&active, &signals, limit)) {
        return None;
    }
    Some(Instance { active, signals })
}

/// Asks the active copy for its window. Returns true if that copy ended instead,
/// which leaves the mutex to this thread.
fn hand_over(active: &Object, signals: &Signals, limit: Duration) -> bool {
    const ACTIVE: u32 = WAIT_OBJECT_0;
    const ACTIVE_ABANDONED: u32 = WAIT_ABANDONED_0;
    const OPENED: u32 = WAIT_OBJECT_0 + 1;

    // The user just started this process, so it may let the other one come to
    // the front.
    // SAFETY: passes no pointers.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    let deadline = Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        signals.ask();
        let objects = [active.0, signals.opened.0];
        let wait = left.min(ASK_AGAIN).as_millis() as u32;
        // SAFETY: the array holds two handles that stay open during the call.
        match unsafe { WaitForMultipleObjects(2, objects.as_ptr(), 0, wait) } {
            ACTIVE | ACTIVE_ABANDONED => return true,
            // If the request is still there, the answer was for another launch.
            OPENED if !signals.take_request(0) => return false,
            OPENED | WAIT_TIMEOUT => {}
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::thread::{JoinHandle, sleep, spawn};

    use super::*;

    const MANUAL: bool = false;
    const AUTOMATIC: bool = true;
    const SHORT: Duration = Duration::from_millis(300);

    /// Names that no other run, and no real copy, uses.
    fn unique(name: &str) -> String {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let process = std::process::id();
        format!("Local\\never-sleep-test-{name}-{process}-{stamp}")
    }

    /// What the simulated copies of one test share.
    #[derive(Default)]
    struct Desk {
        quit: AtomicBool,
        opened: AtomicU32,
    }

    /// A copy of the app as a thread, since Windows ties a mutex to its thread.
    /// It takes `starting` to be ready, then opens windows until told to quit.
    /// Returns whether it became the active copy.
    fn launch(
        prefix: &str,
        automatic: bool,
        starting: Duration,
        desk: &Arc<Desk>,
    ) -> JoinHandle<bool> {
        let (prefix, desk) = (prefix.to_owned(), desk.clone());
        spawn(move || {
            let Some(instance) = claim_named(&prefix, automatic, LIMIT) else {
                return false;
            };
            sleep(starting);
            while !desk.quit.load(Ordering::SeqCst) {
                if instance.signals.take_request(20) {
                    desk.opened.fetch_add(1, Ordering::SeqCst);
                    instance.signals.confirm();
                }
            }
            true
        })
    }

    /// Waits for all but `running` copies to end, well within the time limit.
    fn wait_for_running(copies: &[JoinHandle<bool>], running: usize) {
        let deadline = Instant::now() + LIMIT / 2;
        while copies.iter().filter(|copy| !copy.is_finished()).count() > running {
            assert!(Instant::now() < deadline, "too many copies still run");
            sleep(Duration::from_millis(10));
        }
    }

    fn active_copies(copies: Vec<JoinHandle<bool>>) -> usize {
        copies
            .into_iter()
            .map(|copy| copy.join().unwrap())
            .filter(|active| *active)
            .count()
    }

    #[test]
    #[ignore = "uses real named Windows objects; run explicitly"]
    fn native_simultaneous_launches_leave_one_copy() {
        for round in 0..5 {
            for first in [MANUAL, AUTOMATIC] {
                let prefix = unique("race");
                let desk = Arc::new(Desk::default());
                let mut copies = vec![launch(&prefix, first, SHORT, &desk)];
                for _ in 0..3 {
                    copies.push(launch(&prefix, MANUAL, SHORT, &desk));
                }
                wait_for_running(&copies, 1);
                // Long enough for any request left over to show up.
                sleep(ASK_AGAIN * 2);
                assert_eq!(
                    copies.iter().filter(|copy| !copy.is_finished()).count(),
                    1,
                    "round {round}: one copy stays"
                );
                assert!(desk.opened.load(Ordering::SeqCst) > 0, "a window opened");
                desk.quit.store(true, Ordering::SeqCst);
                assert_eq!(active_copies(copies), 1, "round {round}");
            }
        }
    }

    #[test]
    #[ignore = "uses real named Windows objects; run explicitly"]
    fn native_automatic_launch_leaves_at_once_and_silently() {
        let prefix = unique("automatic");
        let desk = Arc::new(Desk::default());
        let first = launch(&prefix, AUTOMATIC, Duration::ZERO, &desk);
        sleep(SHORT);
        let started = Instant::now();
        assert!(claim_named(&prefix, AUTOMATIC, LIMIT).is_none());
        assert!(started.elapsed() < ASK_AGAIN);
        sleep(SHORT);
        assert_eq!(desk.opened.load(Ordering::SeqCst), 0);

        assert!(claim_named(&prefix, MANUAL, LIMIT).is_none());
        assert!(desk.opened.load(Ordering::SeqCst) > 0);
        desk.quit.store(true, Ordering::SeqCst);
        assert!(first.join().unwrap());
    }

    #[test]
    #[ignore = "uses real named Windows objects; run explicitly"]
    fn native_launch_takes_over_from_a_copy_that_ends() {
        for crashes in [false, true] {
            let prefix = unique("exit");
            let name = prefix.clone();
            let (ready, claimed) = std::sync::mpsc::channel();
            let ending = spawn(move || {
                let instance = claim_named(&name, MANUAL, LIMIT).expect("the first copy");
                ready.send(()).unwrap();
                // Never answers: it is already quitting.
                sleep(SHORT);
                if crashes {
                    std::mem::forget(instance);
                }
            });
            claimed.recv().unwrap();
            let started = Instant::now();
            assert!(claim_named(&prefix, MANUAL, LIMIT).is_some());
            assert!(started.elapsed() < LIMIT / 2);
            ending.join().unwrap();
        }
    }

    #[test]
    #[ignore = "uses real named Windows objects; run explicitly"]
    fn native_launch_gives_up_on_a_copy_that_hangs() {
        let prefix = unique("hang");
        let instance = claim_named(&prefix, MANUAL, LIMIT).expect("the first copy");
        // An answer nobody waited for must not count.
        instance.signals.confirm();
        let name = prefix.clone();
        let started = Instant::now();
        let second = spawn(move || claim_named(&name, MANUAL, SHORT).is_some());
        assert!(!second.join().unwrap());
        assert!(started.elapsed() >= SHORT && started.elapsed() < LIMIT / 2);
        // The request survives, so the window opens once the copy recovers.
        assert!(instance.signals.take_request(0));
    }
}
