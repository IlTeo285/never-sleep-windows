//! "Show in taskbar": the window's taskbar button, added or removed on request.

use rune::raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList as TaskbarListClass};

/// Without a notification area icon, the button is the only way back to the
/// window, so it stays whatever the user chose.
pub fn button_visible(show_in_taskbar: bool, tray_failed: bool) -> bool {
    show_in_taskbar || tray_failed
}

/// Whether a regular refresh must set the button again: Explorer brings a hidden
/// one back when it restarts, and a failed change was never applied.
pub fn needs_refresh(visible: bool, failed: bool) -> bool {
    !visible || failed
}

thread_local! {
    /// Joins this thread to COM, once. It never leaves: the only thread that
    /// gets here is the UI thread, which lasts as long as the process.
    static COM: () = {
        // SAFETY: winit also makes this thread single threaded for COM. A
        // refused call changes nothing, and creating the list then fails.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    };
}

/// The shell's list of taskbar buttons. Use it on the UI thread, which made it.
pub struct TaskbarList(ITaskbarList);

impl TaskbarList {
    /// None if the shell isn't ready, for example while Explorer restarts.
    pub fn new() -> Option<Self> {
        COM.with(|()| ());
        // SAFETY: this thread joined COM above. The list is initialized before
        // any other use, as its contract asks.
        unsafe {
            let list: ITaskbarList =
                CoCreateInstance(&TaskbarListClass, None, CLSCTX_INPROC_SERVER).ok()?;
            list.HrInit().ok()?;
            Some(Self(list))
        }
    }

    /// Returns false if the button may not match and must be set again. A closed
    /// window has no button, so there is nothing to repeat.
    pub fn set(&self, window: &rune::WindowHandle, visible: bool) -> bool {
        window
            .with_raw_handle(|handle| {
                let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                    return true;
                };
                let window = HWND(handle.hwnd.get() as *mut _);
                // SAFETY: the window is alive during this callback.
                let result = unsafe {
                    if visible {
                        self.0.AddTab(window)
                    } else {
                        self.0.DeleteTab(window)
                    }
                };
                result.is_ok()
            })
            .unwrap_or(true)
    }
}
