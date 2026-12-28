//! Temporary Windows sleep prevention. No power plan setting changes.
//!
//! Power requests prevent automatic idle sleep and belong to this process, so
//! Windows drops them when it exits, even after a crash. They don't block an
//! explicit Sleep command, shutdown, or closing the lid. The app must keep
//! checking the power source and drop its guard when the policy below ends.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, GetSystemPowerStatus, POWER_REQUEST_TYPE,
    PowerClearRequest, PowerCreateRequest, PowerRegisterSuspendResumeNotification,
    PowerRequestDisplayRequired, PowerRequestSystemRequired, PowerSetRequest, SYSTEM_POWER_STATUS,
};
use windows_sys::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
};

/// `POWER_REQUEST_CONTEXT_VERSION` in winnt.h.
const CONTEXT_VERSION: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    Ac,
    /// Above the limit. Includes a UPS that Windows reports as a battery.
    Battery,
    /// At or below `BATTERY_LIMIT`.
    LowBattery,
    /// On battery, but Windows doesn't tell a charge that makes sense.
    UncertainBattery,
    /// Windows cannot tell. Fail closed.
    Unknown,
}

impl PowerSource {
    pub fn on_battery(self) -> bool {
        matches!(
            self,
            Self::Battery | Self::LowBattery | Self::UncertainBattery
        )
    }
}

/// The charge, in percent, at which Appear active stops keeping the PC awake.
pub const BATTERY_LIMIT: u8 = 20;

/// "Keep awake on power" never works on battery or on an unrecognized source.
pub fn should_inhibit(enabled: bool, source: PowerSource) -> bool {
    enabled && source == PowerSource::Ac
}

/// Appear active also works on battery, as long as the charge is known to be
/// above the limit.
pub fn may_appear_active(source: PowerSource) -> bool {
    matches!(source, PowerSource::Ac | PowerSource::Battery)
}

/// Interprets `ACLineStatus`, `BatteryFlag` and `BatteryLifePercent`. Charging
/// state is deliberately irrelevant: a full battery on AC is still AC.
pub fn map_source(ac_line: u8, battery_flag: u8, percent: u8) -> PowerSource {
    const NO_BATTERY: u8 = 128;
    match (ac_line, battery_flag) {
        (1, _) => PowerSource::Ac,
        (0, _) if percent <= BATTERY_LIMIT => PowerSource::LowBattery,
        (0, _) if percent <= 100 => PowerSource::Battery,
        (0, _) => PowerSource::UncertainBattery,
        // A PC without a battery can only be running on external power.
        (255, NO_BATTERY) => PowerSource::Ac,
        _ => PowerSource::Unknown,
    }
}

/// Reads the current power source, or returns the Windows error code.
pub fn power_source() -> Result<PowerSource, u32> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: status is initialized, writable storage of the expected type.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return Err(last_error());
    }
    Ok(map_source(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
    ))
}

/// Call immediately after the failure: any other API may replace the code.
fn last_error() -> u32 {
    // SAFETY: only reads this thread's last error code.
    unsafe { GetLastError() }
}

/// Holds the power requests until dropped. Construct only while policy permits.
///
/// The optional display request keeps the screen on; it doesn't bypass the lock
/// screen or prevent the user from locking the PC.
pub struct SleepGuard {
    request: HANDLE,
    display: bool,
}

impl SleepGuard {
    /// `reason` is the text shown by `powercfg /requests`.
    pub fn new(display: bool, reason: &str) -> Result<Self, u32> {
        let mut reason: Vec<u16> = reason.encode_utf16().chain(Some(0)).collect();
        let context = REASON_CONTEXT {
            Version: CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: context and the NUL-terminated buffer it points to outlive the
        // call, and the flag selects the union field initialized above.
        let request = unsafe { PowerCreateRequest(&context) };
        if request.is_null() || request == INVALID_HANDLE_VALUE {
            return Err(last_error());
        }
        if let Err(code) = set_request(request, PowerRequestSystemRequired) {
            // SAFETY: request is a valid handle that nothing else owns yet.
            unsafe { CloseHandle(request) };
            return Err(code);
        }
        // From here on, dropping the guard releases everything it holds.
        let mut guard = Self {
            request,
            display: false,
        };
        if display {
            set_request(guard.request, PowerRequestDisplayRequired)?;
            guard.display = true;
        }
        Ok(guard)
    }

    pub fn keeps_display_awake(&self) -> bool {
        self.display
    }
}

impl Drop for SleepGuard {
    fn drop(&mut self) {
        // SAFETY: this guard uniquely owns the open handle, and clears only the
        // request types it set. Closing it releases them even if a clear fails.
        unsafe {
            if self.display {
                PowerClearRequest(self.request, PowerRequestDisplayRequired);
            }
            PowerClearRequest(self.request, PowerRequestSystemRequired);
            CloseHandle(self.request);
        }
    }
}

fn set_request(request: HANDLE, kind: POWER_REQUEST_TYPE) -> Result<(), u32> {
    // SAFETY: Windows validates both arguments; no memory is passed.
    if unsafe { PowerSetRequest(request, kind) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

type OnResume = Box<dyn Fn() + Send + Sync>;

/// Calls `callback` whenever the system resumes from sleep, which may have ended
/// every power request. Needs no window. It runs on a thread of Windows and must
/// only hand the work on. Lasts until the process ends, so call this once.
pub fn on_resume(callback: impl Fn() + Send + Sync + 'static) -> Result<(), u32> {
    // Never freed: Windows may use both at any time from now on.
    let callback: OnResume = Box::new(callback);
    let callback: &'static OnResume = Box::leak(Box::new(callback));
    let parameters = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(suspend_or_resume),
        Context: std::ptr::from_ref(callback).cast_mut().cast(),
    }));
    let mut registration = std::ptr::null_mut();
    // SAFETY: with this flag the recipient is a DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS;
    // it and its context live forever, and registration is writable.
    let status = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            std::ptr::from_mut(parameters).cast(),
            &mut registration,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(()),
        code => Err(code),
    }
}

unsafe extern "system" fn suspend_or_resume(
    context: *const c_void,
    event: u32,
    _: *const c_void,
) -> u32 {
    // The first comes with every resume, the second only if the user caused it.
    // Acting twice is harmless.
    if matches!(event, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) {
        // SAFETY: the context is the OnResume that `on_resume` leaked.
        let callback = unsafe { &*context.cast::<OnResume>() };
        // A panic must not cross into Windows.
        catch_unwind(AssertUnwindSafe(callback)).ok();
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows_sys::Win32::System::Power::{
        CallNtPowerInformation, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SystemExecutionState,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{PBT_APMPOWERSTATUSCHANGE, PBT_APMSUSPEND};

    use super::*;

    #[test]
    fn each_option_has_its_own_sources() {
        // On battery, keep awake on power, and Appear active.
        for (source, on_battery, on_power, appear_active) in [
            (PowerSource::Ac, false, true, true),
            (PowerSource::Battery, true, false, true),
            (PowerSource::LowBattery, true, false, false),
            (PowerSource::UncertainBattery, true, false, false),
            (PowerSource::Unknown, false, false, false),
        ] {
            assert_eq!(source.on_battery(), on_battery, "{source:?}");
            assert!(!should_inhibit(false, source), "{source:?}");
            assert_eq!(should_inhibit(true, source), on_power, "{source:?}");
            assert_eq!(may_appear_active(source), appear_active, "{source:?}");
        }
    }

    #[test]
    fn maps_windows_power_status() {
        for (ac_line, battery_flag, percent, expected) in [
            (1, 0, 50, PowerSource::Ac),
            (1, 8, 5, PowerSource::Ac),
            (1, 128, 255, PowerSource::Ac),
            (1, 255, 255, PowerSource::Ac),
            (0, 4, 0, PowerSource::LowBattery),
            (0, 2, 20, PowerSource::LowBattery),
            (0, 0, 21, PowerSource::Battery),
            (0, 1, 100, PowerSource::Battery),
            (0, 1, 101, PowerSource::UncertainBattery),
            (0, 128, 255, PowerSource::UncertainBattery),
            (255, 128, 255, PowerSource::Ac),
            (255, 0, 50, PowerSource::Unknown),
            (255, 255, 255, PowerSource::Unknown),
            (2, 128, 50, PowerSource::Unknown),
        ] {
            assert_eq!(
                map_source(ac_line, battery_flag, percent),
                expected,
                "ACLineStatus {ac_line}, BatteryFlag {battery_flag}, {percent}%"
            );
        }
    }

    /// What Windows does with a registered callback, without registering one.
    fn send(callback: &OnResume, event: u32) -> u32 {
        // SAFETY: the context is an OnResume that outlives the call.
        unsafe { suspend_or_resume(std::ptr::from_ref(callback).cast(), event, std::ptr::null()) }
    }

    #[test]
    fn only_resuming_calls_back() {
        let calls = Arc::new(AtomicU32::new(0));
        let counter = calls.clone();
        let callback: OnResume = Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        for (event, expected) in [
            (PBT_APMSUSPEND, 0),
            (PBT_APMPOWERSTATUSCHANGE, 0),
            (PBT_APMRESUMEAUTOMATIC, 1),
            (PBT_APMRESUMESUSPEND, 2),
        ] {
            assert_eq!(send(&callback, event), ERROR_SUCCESS);
            assert_eq!(calls.load(Ordering::SeqCst), expected, "event {event}");
        }
    }

    #[test]
    fn callback_panic_stays_out_of_windows() {
        let callback: OnResume = Box::new(|| panic!("expected by this test"));
        assert_eq!(send(&callback, PBT_APMRESUMEAUTOMATIC), ERROR_SUCCESS);
    }

    #[test]
    #[ignore = "registers for real suspend and resume notifications; run explicitly"]
    fn native_resume_notification_registers() {
        assert_eq!(on_resume(|| {}), Ok(()));
    }

    /// The system-wide execution state: other apps contribute to it too.
    fn execution_state() -> u32 {
        let mut state = 0_u32;
        // SAFETY: this level takes no input and writes one u32, whose storage
        // and size are passed.
        let status = unsafe {
            CallNtPowerInformation(
                SystemExecutionState,
                std::ptr::null(),
                0,
                (&raw mut state).cast(),
                size_of::<u32>() as u32,
            )
        };
        assert_eq!(status, 0, "CallNtPowerInformation failed");
        state & (ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)
    }

    #[test]
    #[ignore = "reads the real power source; run explicitly"]
    fn native_power_source_is_readable() {
        let source = power_source().expect("read the power source");
        eprintln!("Current power source: {source:?}");
    }

    #[test]
    #[ignore = "briefly acquires real power requests; run explicitly"]
    fn native_power_request_is_visible() {
        let initial = execution_state();
        eprintln!("Initial execution state: {initial:#x}");
        for (display, expected) in [
            (false, ES_SYSTEM_REQUIRED),
            (true, ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED),
        ] {
            // Dropped, and so released, even if an assertion below panics.
            let guard = SleepGuard::new(display, "Never Sleep: test").expect("create requests");
            assert_eq!(guard.keeps_display_awake(), display);
            assert_eq!(
                execution_state() & expected,
                expected,
                "not visible here: check `powercfg /requests` in an elevated terminal"
            );
            if !display {
                assert_eq!(
                    execution_state() & ES_DISPLAY_REQUIRED,
                    initial & ES_DISPLAY_REQUIRED,
                    "keeping the system awake must not keep the display on"
                );
            }
            drop(guard);
            assert_eq!(
                execution_state(),
                initial,
                "leaked, or another app changed its own request meanwhile"
            );
        }
    }
}
