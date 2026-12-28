//! Power-source policy and power request lifetime.
//!
//! The window and the notification area share this controller. It knows nothing
//! about texts or preferences, and preview instances never touch real power.

use crate::activity::Session;
use crate::power::{self, PowerSource, SleepGuard};

/// A failure, with its Windows error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Source(u32),
    Acquire(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Off,
    Failed,
    Active,
    /// Appear active waits for external power: the charge is low or unknown.
    NeedsPower,
    /// Appear active waits until the PC is unlocked.
    Locked,
    /// Appear active waits until Windows tells whether the PC is locked.
    LockUnknown,
    Battery,
    Unknown,
}

/// Prevents sleep until dropped.
pub trait Assertion {
    fn display(&self) -> bool;
}

impl Assertion for SleepGuard {
    fn display(&self) -> bool {
        self.keeps_display_awake()
    }
}

pub trait PowerBackend {
    fn source(&mut self) -> Result<PowerSource, u32>;
    fn acquire(&mut self, display: bool) -> Result<Box<dyn Assertion>, u32>;
}

pub struct NativePower {
    /// Shown by `powercfg /requests`.
    pub reason: &'static str,
}

impl PowerBackend for NativePower {
    fn source(&mut self) -> Result<PowerSource, u32> {
        power::power_source()
    }

    fn acquire(&mut self, display: bool) -> Result<Box<dyn Assertion>, u32> {
        SleepGuard::new(display, self.reason).map(|guard| Box::new(guard) as Box<dyn Assertion>)
    }
}

struct PreviewPower(PowerSource);
struct PreviewAssertion(bool);

impl Assertion for PreviewAssertion {
    fn display(&self) -> bool {
        self.0
    }
}

impl PowerBackend for PreviewPower {
    fn source(&mut self) -> Result<PowerSource, u32> {
        Ok(self.0)
    }

    fn acquire(&mut self, display: bool) -> Result<Box<dyn Assertion>, u32> {
        Ok(Box::new(PreviewAssertion(display)))
    }
}

pub struct Controller {
    pub enabled: bool,
    pub display: bool,
    /// Keeps the PC awake too, also on battery, but only for an open session.
    pub appear_active: bool,
    /// The next refresh takes it into account. Appear active needs an open one:
    /// a locked laptop must not stay on because Windows didn't tell.
    pub session: Session,
    pub source: PowerSource,
    /// The current power-source or acquisition failure, cleared after recovery.
    pub problem: Option<Problem>,
    /// The battery reached its limit, and no external power came since.
    low: bool,
    guard: Option<Box<dyn Assertion>>,
    /// The guard predates a system resume, so Windows may have ended it.
    stale: bool,
    backend: Box<dyn PowerBackend>,
}

impl Controller {
    pub fn new(enabled: bool, display: bool, backend: Box<dyn PowerBackend>) -> Self {
        let mut controller = Self {
            enabled,
            display,
            appear_active: false,
            session: Session::Open,
            source: PowerSource::Unknown,
            problem: None,
            low: false,
            guard: None,
            stale: false,
            backend,
        };
        controller.refresh();
        controller
    }

    /// Isolated state for headless screenshots and scripted UI checks.
    pub fn preview(source: PowerSource, enabled: bool, display: bool) -> Self {
        Self::new(enabled, display, Box::new(PreviewPower(source)))
    }

    /// Refresh even while the settings window is closed. Returns whether the
    /// visible source, status, or problem changed; no request is recreated when
    /// its settings remain the same.
    pub fn refresh(&mut self) -> bool {
        let before = (self.source, self.active(), self.problem);
        match self.backend.source() {
            Ok(source) => {
                self.source = self.limited(source);
                self.problem = None;
                self.reconcile();
            }
            Err(code) => {
                self.source = PowerSource::Unknown;
                self.problem = Some(Problem::Source(code));
                // Losing reliable information must never strand protection on
                // battery, even if reading the source repeatedly fails.
                self.guard = None;
            }
        }
        before != (self.source, self.active(), self.problem)
    }

    /// Call after the system resumes: sleeping may have ended the requests.
    pub fn resume(&mut self) -> bool {
        self.stale = true;
        self.refresh()
    }

    pub fn set_enabled(&mut self, value: bool) {
        self.enabled = value;
        self.refresh();
    }

    pub fn set_display(&mut self, value: bool) {
        self.display = value;
        self.refresh();
    }

    pub fn set_appear_active(&mut self, value: bool) {
        self.appear_active = value;
        self.refresh();
    }

    pub fn active(&self) -> bool {
        self.guard.is_some()
    }

    /// Whether Appear active may work now, with the PC really kept awake.
    pub fn appears_active(&self) -> bool {
        self.may_appear() && self.active()
    }

    pub fn status(&self) -> Status {
        use PowerSource::{LowBattery, UncertainBattery, Unknown};

        if !self.enabled && !self.appear_active {
            Status::Off
        } else if self.problem.is_some() {
            Status::Failed
        } else if self.active() {
            Status::Active
        } else if self.appear_active && matches!(self.source, LowBattery | UncertainBattery) {
            Status::NeedsPower
        } else if self.appear_active && self.session != Session::Open && self.source != Unknown {
            if self.session == Session::Closed {
                Status::Locked
            } else {
                Status::LockUnknown
            }
        } else if self.source.on_battery() {
            Status::Battery
        } else {
            Status::Unknown
        }
    }

    /// Once the battery reached its limit, only external power ends the pause: a
    /// charge that moves around the limit must not switch protection on and off.
    fn limited(&mut self, source: PowerSource) -> PowerSource {
        match source {
            PowerSource::Ac => self.low = false,
            PowerSource::LowBattery => self.low = true,
            PowerSource::Battery if self.low => return PowerSource::LowBattery,
            _ => {}
        }
        source
    }

    fn may_appear(&self) -> bool {
        self.appear_active && self.session == Session::Open && power::may_appear_active(self.source)
    }

    fn wanted(&self) -> bool {
        power::should_inhibit(self.enabled, self.source) || self.may_appear()
    }

    /// On battery Windows may soon end a request for the system alone, and a PC
    /// with Modern Standby sleeps once its display turns off.
    fn wants_display(&self) -> bool {
        self.display || self.source.on_battery()
    }

    fn reconcile(&mut self) {
        let stale = std::mem::take(&mut self.stale);
        if !self.wanted() {
            self.guard = None;
            return;
        }
        let display = self.wants_display();
        let current = self
            .guard
            .as_ref()
            .is_some_and(|guard| guard.display() == display);
        if current && !stale {
            return;
        }
        // Acquire first so a successful option change doesn't briefly permit
        // sleep. A failure drops the old guard as well: keeping it could leave
        // the display on after the user turned that option off.
        match self.backend.acquire(display) {
            Ok(guard) => self.guard = Some(guard),
            Err(code) => {
                self.guard = None;
                self.problem = Some(Problem::Acquire(code));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    struct FakeState {
        source: Result<PowerSource, u32>,
        fail_acquire: bool,
        events: Vec<String>,
    }

    struct FakePower(Rc<RefCell<FakeState>>);
    struct FakeAssertion {
        state: Rc<RefCell<FakeState>>,
        display: bool,
    }

    impl Assertion for FakeAssertion {
        fn display(&self) -> bool {
            self.display
        }
    }

    impl Drop for FakeAssertion {
        fn drop(&mut self) {
            let event = format!("release:{}", self.display);
            self.state.borrow_mut().events.push(event);
        }
    }

    impl PowerBackend for FakePower {
        fn source(&mut self) -> Result<PowerSource, u32> {
            self.0.borrow().source
        }

        fn acquire(&mut self, display: bool) -> Result<Box<dyn Assertion>, u32> {
            let mut state = self.0.borrow_mut();
            state.events.push(format!("acquire:{display}"));
            if state.fail_acquire {
                return Err(8);
            }
            Ok(Box::new(FakeAssertion {
                state: self.0.clone(),
                display,
            }))
        }
    }

    fn fixture() -> (Controller, Rc<RefCell<FakeState>>) {
        let state = Rc::new(RefCell::new(FakeState {
            source: Ok(PowerSource::Ac),
            fail_acquire: false,
            events: Vec::new(),
        }));
        let controller = Controller::new(false, false, Box::new(FakePower(state.clone())));
        (controller, state)
    }

    #[test]
    fn unplug_releases_and_replug_reacquires_without_changing_preference() {
        let (mut controller, state) = fixture();
        assert!(!controller.active());
        controller.set_enabled(true);
        assert!(controller.active());
        assert!(!controller.refresh(), "steady state has no UI changes");
        assert_eq!(state.borrow().events, ["acquire:false"]);

        state.borrow_mut().source = Ok(PowerSource::Battery);
        assert!(controller.refresh());
        assert!(!controller.active());
        assert!(controller.enabled);
        assert_eq!(controller.status(), Status::Battery);

        state.borrow_mut().source = Ok(PowerSource::Ac);
        assert!(controller.refresh());
        assert!(controller.active());
        controller.set_enabled(false);
        assert!(!controller.active());
        assert_eq!(controller.status(), Status::Off);
        assert_eq!(
            state.borrow().events,
            [
                "acquire:false",
                "release:false",
                "acquire:false",
                "release:false"
            ]
        );
    }

    #[test]
    fn unknown_or_unreadable_source_releases_protection_and_recovers() {
        let (mut controller, state) = fixture();
        controller.set_enabled(true);
        state.borrow_mut().source = Ok(PowerSource::Unknown);
        controller.refresh();
        assert!(!controller.active());
        assert_eq!(controller.status(), Status::Unknown);

        state.borrow_mut().source = Ok(PowerSource::Ac);
        controller.refresh();
        assert!(controller.active());
        state.borrow_mut().source = Err(31);
        assert!(controller.refresh());
        assert!(!controller.active());
        assert_eq!(controller.problem, Some(Problem::Source(31)));
        assert_eq!(controller.source, PowerSource::Unknown);
        assert_eq!(controller.status(), Status::Failed);

        state.borrow_mut().source = Ok(PowerSource::Ac);
        controller.refresh();
        assert!(controller.active());
        assert_eq!(controller.problem, None);
        assert_eq!(controller.status(), Status::Active);
    }

    #[test]
    fn display_change_acquires_before_releasing_and_drops_every_guard() {
        let (mut controller, state) = fixture();
        controller.set_enabled(true);
        controller.set_display(true);
        assert!(controller.active());
        assert_eq!(
            state.borrow().events,
            ["acquire:false", "acquire:true", "release:false"]
        );
        drop(controller);
        assert_eq!(state.borrow().events.last().unwrap(), "release:true");
    }

    #[test]
    fn failed_display_change_releases_old_guard_then_retries_on_refresh() {
        let (mut controller, state) = fixture();
        controller.set_enabled(true);
        controller.set_display(true);
        state.borrow_mut().fail_acquire = true;
        controller.set_display(false);
        assert!(!controller.active());
        assert!(!controller.display);
        assert_eq!(controller.problem, Some(Problem::Acquire(8)));
        assert_eq!(controller.status(), Status::Failed);
        assert_eq!(state.borrow().events.last().unwrap(), "release:true");
        state.borrow_mut().fail_acquire = false;
        controller.refresh();
        assert!(controller.active());
        assert_eq!(controller.problem, None);
    }

    #[test]
    fn display_alone_or_on_battery_does_not_acquire() {
        let (mut controller, state) = fixture();
        controller.set_display(true);
        assert_eq!(controller.status(), Status::Off);

        state.borrow_mut().source = Ok(PowerSource::Battery);
        controller.set_enabled(true);
        controller.set_display(false);
        controller.set_display(true);
        assert!(controller.enabled && controller.display);
        assert!(!controller.active());
        assert!(state.borrow().events.is_empty());
    }

    #[test]
    fn resume_acquires_a_fresh_request_before_releasing() {
        let (mut controller, state) = fixture();
        controller.set_enabled(true);
        assert!(!controller.resume(), "nothing visible changes");
        assert!(controller.active());
        controller.refresh();
        assert_eq!(
            state.borrow().events,
            ["acquire:false", "acquire:false", "release:false"],
            "only the resume itself replaces the request"
        );

        state.borrow_mut().source = Ok(PowerSource::Battery);
        assert!(controller.resume());
        assert!(!controller.active());
        assert_eq!(state.borrow().events.len(), 4, "released, not reacquired");
    }

    #[test]
    fn resume_failure_releases_and_reports_then_recovers() {
        let (mut controller, state) = fixture();
        controller.set_enabled(true);
        state.borrow_mut().fail_acquire = true;
        assert!(controller.resume());
        assert!(!controller.active());
        assert_eq!(controller.problem, Some(Problem::Acquire(8)));
        state.borrow_mut().fail_acquire = false;
        assert!(controller.refresh());
        assert!(controller.active());
    }

    #[test]
    fn every_combination_follows_the_policy() {
        use PowerSource::{Ac, Battery, LowBattery, UncertainBattery, Unknown};
        for bits in 0..24 {
            let (enabled, appear_active) = (bits & 1 != 0, bits & 2 != 0);
            let fails = bits & 4 != 0;
            let session = [Session::Open, Session::Closed, Session::Unknown][bits / 8];
            for source in [Ac, Battery, LowBattery, UncertainBattery, Unknown] {
                let (mut controller, state) = fixture();
                state.borrow_mut().source = Ok(source);
                state.borrow_mut().fail_acquire = fails;
                controller.session = session;
                controller.set_enabled(enabled);
                controller.set_appear_active(appear_active);
                let label = format!(
                    "enabled: {enabled}, appear active: {appear_active}, {source:?}, \
                     session: {session:?}, fails: {fails}"
                );
                let may_appear =
                    appear_active && session == Session::Open && matches!(source, Ac | Battery);
                let wanted = may_appear || (enabled && source == Ac);
                let active = wanted && !fails;
                assert_eq!(controller.active(), active, "{label}");
                assert_eq!(controller.appears_active(), may_appear && !fails, "{label}");
                let status = if !enabled && !appear_active {
                    Status::Off
                } else if wanted {
                    if fails {
                        Status::Failed
                    } else {
                        Status::Active
                    }
                } else if source == Unknown {
                    Status::Unknown
                } else if appear_active && matches!(source, LowBattery | UncertainBattery) {
                    Status::NeedsPower
                } else if appear_active && session == Session::Unknown {
                    Status::LockUnknown
                } else if appear_active {
                    Status::Locked
                } else {
                    Status::Battery
                };
                assert_eq!(controller.status(), status, "{label}");
            }
        }
    }

    #[test]
    fn unplugging_adds_the_display_without_a_gap() {
        let (mut controller, state) = fixture();
        controller.set_appear_active(true);
        state.borrow_mut().source = Ok(PowerSource::Battery);
        controller.refresh();
        assert!(controller.active() && !controller.display);
        state.borrow_mut().source = Ok(PowerSource::Ac);
        controller.refresh();
        assert_eq!(
            state.borrow().events,
            [
                "acquire:false",
                "acquire:true",
                "release:false",
                "acquire:false",
                "release:true"
            ]
        );
    }

    #[test]
    fn low_battery_pauses_until_external_power() {
        let (mut controller, state) = fixture();
        controller.set_appear_active(true);
        state.borrow_mut().source = Ok(PowerSource::Battery);
        controller.refresh();
        let before = state.borrow().events.len();
        for source in [
            PowerSource::LowBattery,
            PowerSource::Battery,
            PowerSource::Unknown,
            PowerSource::Battery,
            PowerSource::LowBattery,
        ] {
            state.borrow_mut().source = Ok(source);
            controller.refresh();
            assert!(!controller.active(), "{source:?}");
        }
        assert_eq!(controller.status(), Status::NeedsPower);
        // Not even a failure to read, or the option itself, ends the pause.
        state.borrow_mut().source = Err(31);
        controller.refresh();
        state.borrow_mut().source = Ok(PowerSource::Battery);
        controller.set_appear_active(false);
        controller.set_appear_active(true);
        assert!(!controller.active());
        assert_eq!(state.borrow().events[before..], ["release:true"]);

        state.borrow_mut().source = Ok(PowerSource::Ac);
        controller.refresh();
        assert!(controller.active());
        state.borrow_mut().source = Ok(PowerSource::Battery);
        controller.refresh();
        assert!(controller.active(), "a new start");
    }

    #[test]
    fn locking_releases_only_what_appear_active_needs() {
        let (mut controller, state) = fixture();
        controller.set_appear_active(true);
        controller.session = Session::Closed;
        assert!(controller.refresh());
        assert!(!controller.active());
        assert_eq!(controller.status(), Status::Locked);
        controller.session = Session::Open;
        assert!(controller.refresh());
        assert!(controller.appears_active());

        controller.set_enabled(true);
        controller.session = Session::Closed;
        controller.refresh();
        assert!(controller.active() && !controller.appears_active());
        assert_eq!(
            state.borrow().events,
            ["acquire:false", "release:false", "acquire:false"]
        );
    }

    #[test]
    fn resume_on_battery_renews_appear_active() {
        let (mut controller, state) = fixture();
        controller.set_appear_active(true);
        state.borrow_mut().source = Ok(PowerSource::Battery);
        controller.refresh();
        let before = state.borrow().events.len();
        controller.resume();
        assert!(controller.active());
        assert_eq!(
            state.borrow().events[before..],
            ["acquire:true", "release:true"]
        );
    }

    #[test]
    fn unreadable_source_releases_appear_active() {
        let (mut controller, state) = fixture();
        controller.set_appear_active(true);
        state.borrow_mut().source = Err(31);
        controller.refresh();
        assert!(!controller.active() && controller.appear_active);
        assert_eq!(controller.status(), Status::Failed);
    }

    #[test]
    fn saved_choices_activate_only_on_ac() {
        let restored = Controller::preview(PowerSource::Battery, true, true);
        assert!(restored.enabled && restored.display);
        assert!(!restored.active());
        assert!(Controller::preview(PowerSource::Ac, true, true).active());
    }

    #[test]
    fn preview_uses_only_simulated_state() {
        let mut controller = Controller::preview(PowerSource::Ac, true, false);
        assert!(controller.active());
        controller.set_enabled(false);
        assert!(!controller.active());
        controller.set_display(true);
        controller.set_enabled(true);
        assert!(controller.active() && controller.display);
    }
}
