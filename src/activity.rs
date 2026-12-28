//! "Appear active": keeps Windows from counting the PC as idle, which is what
//! chat apps look at to show someone as away.
//!
//! After a while without input it sends one mouse movement of zero pixels: no
//! keys, no clicks, and the pointer stays where it is. Windows may accept the
//! movement and still ignore it, so only a new time of the last input counts as
//! a success. While nobody could use the PC, because it is locked for example,
//! it waits.

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSActive, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, INPUT, INPUT_0, INPUT_MOUSE, LASTINPUTINFO, MOUSEEVENTF_MOVE, MOUSEINPUT,
    SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SPI_GETSCREENSAVERRUNNING, SystemParametersInfoW,
};

// All times are in milliseconds, on the clock that Windows uses for input.

/// How long the PC must have had no input.
const IDLE: u32 = 50_000;
/// The least time between two attempts, whether they worked or not.
const INTERVAL: u32 = 50_000;
/// How long an attempt may take to show its effect.
const SETTLE: u32 = 1_000;
/// How many attempts in a row must fail before the user hears about it.
const FAILURES: u32 = 3;

pub trait ActivityBackend {
    fn now(&self) -> u32;
    /// When the last input came, or none if Windows won't tell.
    fn last_input(&self) -> Option<u32>;
    /// Whether someone could use the PC now.
    fn usable(&self) -> bool;
    fn send(&mut self);
}

pub struct Activity {
    backend: Box<dyn ActivityBackend>,
    last_attempt: Option<u32>,
    /// The time of the last input before an attempt whose effect isn't known yet.
    unverified: Option<u32>,
    /// Attempts in a row without effect.
    failures: u32,
}

impl Activity {
    pub fn new(backend: Box<dyn ActivityBackend>) -> Self {
        Self {
            backend,
            last_attempt: None,
            unverified: None,
            failures: 0,
        }
    }

    pub fn native() -> Self {
        Self::new(Box::new(NativeActivity))
    }

    /// Neither reads nor sends any input.
    pub fn preview() -> Self {
        Self::new(Box::new(PreviewActivity))
    }

    /// Call this regularly. Sends a movement if one is due, and first judges the
    /// one before. Returns whether `failing` changed.
    pub fn update(&mut self, allowed: bool) -> bool {
        if !allowed {
            return false;
        }
        // Before the current time, so that it is never the later one.
        let Some(last_input) = self.backend.last_input() else {
            return false;
        };
        let now = self.backend.now();
        let before = self.failing();
        // Real input counts too: the PC isn't idle either way.
        if self.unverified.is_some_and(|earlier| earlier != last_input) {
            self.unverified = None;
            self.failures = 0;
        }
        let since = self.last_attempt.map(|attempt| now.wrapping_sub(attempt));
        let due = idle(now, last_input) >= IDLE && since.is_none_or(|since| since >= INTERVAL);
        let settled = self.unverified.is_some() && since.is_some_and(|since| since >= SETTLE);
        if due || settled {
            if self.backend.usable() {
                if settled {
                    self.failures = self.failures.saturating_add(1);
                    self.unverified = None;
                }
                if due {
                    self.unverified = Some(last_input);
                    self.last_attempt = Some(now);
                    self.backend.send();
                }
            } else {
                // A pause, not a failure: this may be why nothing happened.
                self.unverified = None;
            }
        }
        before != self.failing()
    }

    /// Whether several attempts in a row had no effect.
    pub fn failing(&self) -> bool {
        self.failures >= FAILURES
    }

    /// Call when the user turns the option off. The time of the last attempt
    /// stays, so that turning it on again doesn't shorten the interval.
    pub fn reset(&mut self) {
        self.unverified = None;
        self.failures = 0;
    }
}

/// The clock starts over about every 49 days, so the difference must wrap. A
/// huge one means that the input came just after `now` was read.
fn idle(now: u32, last_input: u32) -> u32 {
    let idle = now.wrapping_sub(last_input);
    if idle > i32::MAX as u32 { 0 } else { idle }
}

struct NativeActivity;

impl ActivityBackend for NativeActivity {
    fn now(&self) -> u32 {
        // SAFETY: takes nothing and returns a number.
        unsafe { GetTickCount() }
    }

    fn last_input(&self) -> Option<u32> {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: info is writable and tells its own size.
        let read = unsafe { GetLastInputInfo(&mut info) } != 0;
        read.then_some(info.dwTime)
    }

    fn usable(&self) -> bool {
        usable(session(), input_desktop_error(), screen_saver_running())
    }

    fn send(&mut self) {
        // The result is ignored on purpose. Windows also reports success when it
        // blocks the input for an app with higher privileges, so `update` looks
        // at the effect, which covers a reported failure as well.
        // SAFETY: passes one initialized INPUT and its size.
        unsafe { SendInput(1, &movement(), size_of::<INPUT>() as i32) };
    }
}

/// One relative movement by nothing. Windows fills in the time.
fn movement() -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_MOVE,
                ..MOUSEINPUT::default()
            },
        },
    }
}

/// The state of this process's session and its lock flags, if Windows tells.
fn session() -> Option<(WTS_CONNECTSTATE_CLASS, i32)> {
    let mut buffer = std::ptr::null_mut();
    let mut size = 0_u32;
    // SAFETY: a null server means this PC, and both results are writable.
    let read = unsafe {
        WTSQuerySessionInformationW(
            std::ptr::null_mut(),
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut size,
        )
    } != 0;
    if !read || buffer.is_null() {
        return None;
    }
    // SAFETY: the buffer holds `size` bytes, so a whole WTSINFOEXW where that is
    // enough. It promises no alignment, which is why it is copied out.
    let info = (size as usize >= size_of::<WTSINFOEXW>())
        .then(|| unsafe { buffer.cast::<WTSINFOEXW>().read_unaligned() });
    // SAFETY: Windows allocated the buffer for this call; nothing uses it later.
    unsafe { WTSFreeMemory(buffer.cast()) };
    let info = info.filter(|info| info.Level == 1)?;
    // SAFETY: level 1 selects this field, the only one there is.
    let level = unsafe { info.Data.WTSInfoExLevel1 };
    Some((level.SessionState, level.SessionFlags))
}

/// Why this process can't open the desktop that receives input, if it can't.
fn input_desktop_error() -> Option<u32> {
    // SAFETY: passes no pointers. The error code is read right after a failure,
    // and an opened desktop is closed once and not used.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return Some(GetLastError());
        }
        CloseDesktop(desktop);
    }
    None
}

fn screen_saver_running() -> bool {
    let mut running = 0_i32;
    // SAFETY: this action writes one BOOL, whose storage is passed. A failure
    // leaves it at zero.
    unsafe {
        SystemParametersInfoW(SPI_GETSCREENSAVERRUNNING, 0, (&raw mut running).cast(), 0);
    }
    running != 0
}

/// No single source covers every case: a locked or disconnected session can
/// still have an ordinary desktop, administrator prompts use a protected desktop
/// in a session that isn't locked, and a screen saver may use neither. Whatever
/// is unknown counts as usable, since Windows blocks input where it must.
fn usable(
    session: Option<(WTS_CONNECTSTATE_CLASS, i32)>,
    desktop_error: Option<u32>,
    screen_saver: bool,
) -> bool {
    !screen_saver
        && desktop_error != Some(ERROR_ACCESS_DENIED)
        && session.is_none_or(|(state, flags)| {
            state == WTSActive && flags as u32 != WTS_SESSIONSTATE_LOCK
        })
}

struct PreviewActivity;

impl ActivityBackend for PreviewActivity {
    fn now(&self) -> u32 {
        0
    }

    fn last_input(&self) -> Option<u32> {
        Some(0)
    }

    fn usable(&self) -> bool {
        false
    }

    fn send(&mut self) {}
}

/// A PC on a desk that only exists in tests.
#[cfg(test)]
pub mod fake {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::ActivityBackend;

    #[derive(Default)]
    pub struct Desk {
        pub now: Cell<u32>,
        pub input: Cell<u32>,
        /// Locked, for example.
        pub paused: Cell<bool>,
        /// Windows ignores what is sent.
        pub stuck: Cell<bool>,
        pub sends: Cell<u32>,
    }

    impl ActivityBackend for Rc<Desk> {
        fn now(&self) -> u32 {
            self.now.get()
        }

        fn last_input(&self) -> Option<u32> {
            Some(self.input.get())
        }

        fn usable(&self) -> bool {
            !self.paused.get()
        }

        fn send(&mut self) {
            self.sends.set(self.sends.get() + 1);
            if !self.stuck.get() {
                self.input.set(self.now.get());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{ERROR_NOT_ENOUGH_MEMORY, POINT};
    use windows_sys::Win32::System::RemoteDesktop::{WTS_SESSIONSTATE_UNLOCK, WTSDisconnected};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    use super::fake::Desk;
    use super::*;

    fn fixture() -> (Activity, Rc<Desk>) {
        let desk = Rc::new(Desk::default());
        (Activity::new(Box::new(desk.clone())), desk)
    }

    /// Updates at a given time, as the app does while protection is active.
    fn at(activity: &mut Activity, desk: &Desk, now: u32) -> bool {
        desk.now.set(now);
        activity.update(true)
    }

    #[test]
    fn event_is_one_movement_of_zero_pixels() {
        let input = movement();
        assert_eq!(input.r#type, INPUT_MOUSE);
        // SAFETY: the type above selects this field.
        let mouse = unsafe { input.Anonymous.mi };
        assert_eq!((mouse.dx, mouse.dy), (0, 0));
        assert_eq!(mouse.dwFlags, MOUSEEVENTF_MOVE, "no buttons and no wheel");
        assert_eq!(mouse.mouseData, 0);
        assert_eq!((mouse.time, mouse.dwExtraInfo), (0, 0));
    }

    #[test]
    fn waits_for_idle_time_and_interval() {
        let (mut activity, desk) = fixture();
        at(&mut activity, &desk, 49_900);
        assert_eq!(desk.sends.get(), 0);
        desk.now.set(50_000);
        activity.update(false);
        assert_eq!(desk.sends.get(), 0, "not allowed");
        for _ in 0..20 {
            at(&mut activity, &desk, 50_000);
        }
        assert_eq!(desk.sends.get(), 1, "once, however often it is asked");

        // Real input 49 seconds later starts the wait anew.
        desk.input.set(99_000);
        at(&mut activity, &desk, 100_000);
        at(&mut activity, &desk, 148_999);
        assert_eq!(desk.sends.get(), 1);
        at(&mut activity, &desk, 149_000);
        assert_eq!(desk.sends.get(), 2);

        // Without effect the PC stays idle, but the interval still counts, even
        // if the option is turned off and on.
        desk.stuck.set(true);
        at(&mut activity, &desk, 199_000);
        assert_eq!(desk.sends.get(), 3);
        activity.reset();
        at(&mut activity, &desk, 248_999);
        assert_eq!(desk.sends.get(), 3);
        at(&mut activity, &desk, 249_000);
        assert_eq!(desk.sends.get(), 4);
    }

    #[test]
    fn idle_time_survives_the_counter_wrap() {
        for (now, last_input, expected) in [
            (50_000, 0, 50_000),
            (7, 7, 0),
            (5, u32::MAX - 4, 10),
            // The input came after the time was read.
            (100, 101, 0),
            (u32::MAX, 0, 0),
            (i32::MAX as u32, 0, i32::MAX as u32),
            (i32::MAX as u32 + 1, 0, 0),
        ] {
            assert_eq!(idle(now, last_input), expected, "{now} - {last_input}");
        }

        let (mut activity, desk) = fixture();
        let input = u32::MAX - 20_000;
        desk.input.set(input);
        at(&mut activity, &desk, input.wrapping_add(49_999));
        assert_eq!(desk.sends.get(), 0);
        at(&mut activity, &desk, input.wrapping_add(50_000));
        assert_eq!(desk.sends.get(), 1);

        // The interval crosses the wrap as well.
        let (mut activity, desk) = fixture();
        desk.stuck.set(true);
        desk.input.set(input.wrapping_sub(50_000));
        at(&mut activity, &desk, input);
        at(&mut activity, &desk, input.wrapping_add(49_999));
        assert_eq!(desk.sends.get(), 1);
        at(&mut activity, &desk, input.wrapping_add(50_000));
        assert_eq!(desk.sends.get(), 2);
    }

    #[test]
    fn effect_counts_not_the_call() {
        let (mut activity, desk) = fixture();
        desk.stuck.set(true);
        at(&mut activity, &desk, 50_000);
        assert_eq!(desk.sends.get(), 1);
        at(&mut activity, &desk, 50_999);
        assert_eq!(activity.failures, 0, "too early to tell");
        at(&mut activity, &desk, 51_000);
        assert_eq!(activity.failures, 1);
        at(&mut activity, &desk, 53_000);
        assert_eq!(activity.failures, 1, "judged once");

        at(&mut activity, &desk, 100_000);
        assert_eq!(desk.sends.get(), 2);
        desk.input.set(100_010);
        at(&mut activity, &desk, 102_000);
        assert_eq!(activity.failures, 0, "this one had an effect");
    }

    /// Lets three attempts fail, one refresh every two seconds, and returns the
    /// time when that became visible.
    fn fail(activity: &mut Activity, desk: &Desk) -> u32 {
        desk.stuck.set(true);
        for now in (0..160_000).step_by(2_000) {
            if at(activity, desk, now) {
                return now;
            }
            assert!(!activity.failing());
        }
        panic!("no warning after {} attempts", desk.sends.get());
    }

    #[test]
    fn third_failure_in_a_row_warns() {
        let (mut activity, desk) = fixture();
        assert_eq!(fail(&mut activity, &desk), 152_000);
        assert!(activity.failing());
        assert_eq!(desk.sends.get(), 3);
        assert!(!at(&mut activity, &desk, 154_000), "nothing new");

        // It keeps trying, and the first success ends the warning.
        desk.stuck.set(false);
        assert!(!at(&mut activity, &desk, 200_000));
        assert!(activity.failing(), "sent, but not known to work yet");
        assert!(at(&mut activity, &desk, 202_000));
        assert!(!activity.failing());

        let (mut activity, desk) = fixture();
        fail(&mut activity, &desk);
        activity.reset();
        assert!(!activity.failing(), "turned off");
    }

    #[test]
    fn pauses_are_not_failures() {
        let (mut activity, desk) = fixture();
        desk.paused.set(true);
        for now in (0..600_000).step_by(2_000) {
            assert!(!at(&mut activity, &desk, now));
        }
        assert_eq!((desk.sends.get(), activity.failures), (0, 0));
        desk.paused.set(false);
        at(&mut activity, &desk, 600_000);
        assert_eq!(desk.sends.get(), 1, "goes on by itself");

        // Locked between an attempt and the look at its effect.
        let (mut activity, desk) = fixture();
        desk.stuck.set(true);
        at(&mut activity, &desk, 50_000);
        desk.paused.set(true);
        at(&mut activity, &desk, 52_000);
        desk.paused.set(false);
        at(&mut activity, &desk, 54_000);
        assert_eq!((desk.sends.get(), activity.failures), (1, 0));
    }

    #[test]
    fn session_states() {
        let locked = WTS_SESSIONSTATE_LOCK as i32;
        let unlocked = WTS_SESSIONSTATE_UNLOCK as i32;
        let active = Some((WTSActive, unlocked));
        for (session, desktop_error, screen_saver, expected) in [
            (active, None, false, true),
            (Some((WTSActive, locked)), None, false, false),
            (Some((WTSDisconnected, unlocked)), None, false, false),
            // Unknown: the lock flags, the session, or the desktop.
            (Some((WTSActive, -1)), None, false, true),
            (None, None, false, true),
            (active, Some(ERROR_NOT_ENOUGH_MEMORY), false, true),
            // An administrator prompt, also when the session is unknown.
            (active, Some(ERROR_ACCESS_DENIED), false, false),
            (None, Some(ERROR_ACCESS_DENIED), false, false),
            (active, None, true, false),
            (None, None, true, false),
        ] {
            assert_eq!(
                usable(session, desktop_error, screen_saver),
                expected,
                "{session:?}, {desktop_error:?}, screen saver: {screen_saver}"
            );
        }
    }

    #[test]
    fn preview_never_sends() {
        let mut activity = Activity::preview();
        for _ in 0..100 {
            assert!(!activity.update(true));
        }
        assert_eq!(activity.last_attempt, None);
        assert!(!activity.failing());
    }

    fn pointer() -> (i32, i32) {
        let mut point = POINT { x: 0, y: 0 };
        // SAFETY: point is writable storage of the expected type.
        assert_ne!(unsafe { GetCursorPos(&mut point) }, 0);
        (point.x, point.y)
    }

    #[test]
    #[ignore = "sends one real mouse movement of zero pixels; run explicitly"]
    fn native_movement_resets_idle_time_and_keeps_the_pointer() {
        let mut native = NativeActivity;
        // Unknown counts as usable, so a query that always fails would hide.
        assert!(session().is_some(), "Windows tells the session state");
        assert!(native.usable(), "unlock the PC and stop the screen saver");
        let (input, position) = (native.last_input().unwrap(), pointer());
        std::thread::sleep(Duration::from_millis(200));
        native.send();
        std::thread::sleep(Duration::from_millis(100));
        assert_ne!(native.last_input().unwrap(), input, "counts as input");
        assert_eq!(pointer(), position, "don't touch the mouse during the test");
    }
}
