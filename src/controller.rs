//! Power-source policy and power request lifetime.
//!
//! The window and the notification area share this controller. It knows nothing
//! about texts or preferences, and preview instances never touch real power.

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
    pub source: PowerSource,
    /// The current power-source or acquisition failure, cleared after recovery.
    pub problem: Option<Problem>,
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
            source: PowerSource::Unknown,
            problem: None,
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
                self.source = source;
                self.problem = None;
                self.reconcile();
            }
            Err(code) => {
                self.source = PowerSource::Unknown;
                self.problem = Some(Problem::Source(code));
                // Losing reliable AC information must never strand protection
                // on battery, even if reading the source repeatedly fails.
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

    pub fn active(&self) -> bool {
        self.guard.is_some()
    }

    pub fn status(&self) -> Status {
        if !self.enabled {
            Status::Off
        } else if self.problem.is_some() {
            Status::Failed
        } else if self.active() {
            Status::Active
        } else if self.source == PowerSource::Battery {
            Status::Battery
        } else {
            Status::Unknown
        }
    }

    fn reconcile(&mut self) {
        let stale = std::mem::take(&mut self.stale);
        if !power::should_inhibit(self.enabled, self.source) {
            self.guard = None;
            return;
        }
        let current = self
            .guard
            .as_ref()
            .is_some_and(|guard| guard.display() == self.display);
        if current && !stale {
            return;
        }
        // Acquire first so a successful option change doesn't briefly permit
        // sleep. A failure drops the old guard as well: keeping it could leave
        // the display on after the user turned that option off.
        match self.backend.acquire(self.display) {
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
