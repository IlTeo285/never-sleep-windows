//! "Start with Windows", through the current user's `Run` registry key.
//!
//! The registry is the only source of truth. It is written only when the user
//! clicks the switch, and `StartupApproved`, where Windows keeps the user's own
//! block, is only ever read.

use std::path::Path;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};

/// Starts the app in the notification area, without its window.
pub const AUTOSTART_ARG: &str = "--autostart";

const VALUE: &str = "NeverSleepWindows";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// Windows ignores longer `Run` commands. Counted in UTF-16 units.
const MAX_COMMAND: usize = 260;

/// Access to this app's startup entry. Errors are Windows error codes.
pub trait RunKey {
    fn command(&self) -> Result<Option<String>, u32>;
    /// Whether the user turned the entry off in Windows.
    fn blocked(&self) -> bool;
    fn write(&mut self, command: &str) -> Result<(), u32>;
    fn delete(&mut self) -> Result<(), u32>;
}

pub struct Registry {
    value: &'static str,
}

impl RunKey for Registry {
    fn command(&self) -> Result<Option<String>, u32> {
        read_text(RUN, self.value)
    }

    /// The format is undocumented: an odd first byte means turned off. Anything
    /// unexpected counts as not blocked.
    fn blocked(&self) -> bool {
        let (key, value) = (wide(APPROVED), wide(self.value));
        let mut buffer = [0_u8; 64];
        let mut size = size_of_val(&buffer) as u32;
        // SAFETY: as in `read_text`.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_BINARY,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        status == ERROR_SUCCESS && size > 0 && buffer[0] % 2 == 1
    }

    fn write(&mut self, command: &str) -> Result<(), u32> {
        let (key, value, data) = (wide(RUN), wide(self.value), wide(command));
        // SAFETY: both names are NUL-terminated and outlive the call; data is
        // readable for the given size in bytes, which includes its NUL.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                size_of_val(data.as_slice()) as u32,
            )
        };
        match status {
            ERROR_SUCCESS => Ok(()),
            code => Err(code),
        }
    }

    fn delete(&mut self) -> Result<(), u32> {
        let (key, value) = (wide(RUN), wide(self.value));
        // SAFETY: both names are NUL-terminated and outlive the call.
        let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        match status {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            code => Err(code),
        }
    }
}

/// A text of the current user's registry, or none if there is no such value.
pub fn read_text(key: &str, value: &str) -> Result<Option<String>, u32> {
    let (key, value) = (wide(key), wide(value));
    // Larger than any text this app looks for.
    let mut buffer = [0_u16; 512];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: both names are NUL-terminated and outlive the call; buffer is
    // writable for size bytes. The type pointer may be null.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    match status {
        ERROR_SUCCESS => {
            let text = buffer.split(|unit| *unit == 0).next().unwrap_or_default();
            Ok(Some(String::from_utf16_lossy(text)))
        }
        ERROR_FILE_NOT_FOUND => Ok(None),
        // Too long to be ours, so any text that differs from ours will do.
        ERROR_MORE_DATA => Ok(Some(String::new())),
        code => Err(code),
    }
}

/// NUL-terminated UTF-16, as Windows takes its texts.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// An entry that exists only in memory.
struct PreviewKey(Option<String>);

impl RunKey for PreviewKey {
    fn command(&self) -> Result<Option<String>, u32> {
        Ok(self.0.clone())
    }

    fn blocked(&self) -> bool {
        false
    }

    fn write(&mut self, command: &str) -> Result<(), u32> {
        self.0 = Some(command.to_owned());
        Ok(())
    }

    fn delete(&mut self) -> Result<(), u32> {
        self.0 = None;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// Turned off by the user in Windows, which only they can undo there.
    Blocked,
    /// The entry starts another executable.
    OtherCopy,
    ReadFailed(u32),
    WriteFailed(u32),
    TooLong,
    /// The path isn't valid Unicode, so the entry would name another file.
    BadPath,
}

pub struct Startup {
    on: bool,
    /// What the registry says now.
    state_notice: Option<Notice>,
    /// Why the last click failed, kept until the next one.
    failure: Option<Notice>,
    /// Or why there is none that starts this executable.
    command: Result<String, Notice>,
    key: Box<dyn RunKey>,
}

impl Startup {
    pub fn native() -> Self {
        let command = std::env::current_exe()
            .map_err(|_| Notice::WriteFailed(ERROR_FILE_NOT_FOUND))
            .and_then(|exe| command_for(&exe));
        Self::new(command, Box::new(Registry { value: VALUE }))
    }

    /// Isolated state for headless screenshots and scripted UI checks.
    pub fn preview() -> Self {
        let command = command_for(Path::new("never-sleep.exe"));
        Self::new(command, Box::new(PreviewKey(None)))
    }

    pub fn new(command: Result<String, Notice>, key: Box<dyn RunKey>) -> Self {
        let mut startup = Self {
            on: false,
            state_notice: None,
            failure: None,
            command,
            key,
        };
        startup.refresh();
        startup
    }

    /// Reads the registry, never writes it. Returns whether the visible state
    /// changed.
    pub fn refresh(&mut self) -> bool {
        let before = (self.on, self.notice());
        (self.on, self.state_notice) = match self.key.command() {
            Err(code) => (false, Some(Notice::ReadFailed(code))),
            Ok(None) => (false, None),
            Ok(Some(command)) if !self.is_ours(&command) => (false, Some(Notice::OtherCopy)),
            Ok(Some(_)) if self.key.blocked() => (false, Some(Notice::Blocked)),
            Ok(Some(_)) => (true, None),
        };
        before != (self.on, self.notice())
    }

    /// Asks for the opposite of what is on screen, which may lag behind a change
    /// made elsewhere.
    pub fn toggle(&mut self) {
        self.set(!self.on);
    }

    /// Does nothing if the registry already says so.
    pub fn set(&mut self, wanted: bool) {
        self.failure = None;
        self.refresh();
        if self.on == wanted || self.state_notice == Some(Notice::Blocked) {
            return;
        }
        self.failure = if wanted {
            self.turn_on().err()
        } else {
            self.key.delete().err().map(Notice::WriteFailed)
        };
        self.refresh();
    }

    pub fn on(&self) -> bool {
        self.on
    }

    pub fn notice(&self) -> Option<Notice> {
        self.failure.or(self.state_notice)
    }

    fn is_ours(&self, command: &str) -> bool {
        self.command
            .as_ref()
            .is_ok_and(|own| own.to_lowercase() == command.to_lowercase())
    }

    fn turn_on(&mut self) -> Result<(), Notice> {
        let command = self.command.as_ref().map_err(|notice| *notice)?;
        if command.encode_utf16().count() > MAX_COMMAND {
            return Err(Notice::TooLong);
        }
        self.key.write(command).map_err(Notice::WriteFailed)
    }
}

/// Quoted, because the path may contain spaces.
pub fn command_for(exe: &Path) -> Result<String, Notice> {
    // Never a replacement character: it would name another file.
    let exe = exe.to_str().ok_or(Notice::BadPath)?;
    Ok(format!("\"{exe}\" {AUTOSTART_ARG}"))
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    struct FakeEntry {
        command: Result<Option<String>, u32>,
        blocked: bool,
        fail_change: Option<u32>,
        writes: Vec<String>,
        deletes: usize,
    }

    struct FakeKey(Rc<RefCell<FakeEntry>>);

    impl RunKey for FakeKey {
        fn command(&self) -> Result<Option<String>, u32> {
            self.0.borrow().command.clone()
        }

        fn blocked(&self) -> bool {
            self.0.borrow().blocked
        }

        fn write(&mut self, command: &str) -> Result<(), u32> {
            let mut entry = self.0.borrow_mut();
            entry.writes.push(command.to_owned());
            if let Some(code) = entry.fail_change {
                return Err(code);
            }
            entry.command = Ok(Some(command.to_owned()));
            Ok(())
        }

        fn delete(&mut self) -> Result<(), u32> {
            let mut entry = self.0.borrow_mut();
            entry.deletes += 1;
            if let Some(code) = entry.fail_change {
                return Err(code);
            }
            entry.command = Ok(None);
            Ok(())
        }
    }

    fn ours() -> String {
        command_for(Path::new(r"C:\My Apps\never-sleep.exe")).unwrap()
    }

    fn other() -> String {
        command_for(Path::new(r"D:\Old\never-sleep.exe")).unwrap()
    }

    fn with_command(
        own: Result<String, Notice>,
        command: Result<Option<String>, u32>,
        blocked: bool,
    ) -> (Startup, Rc<RefCell<FakeEntry>>) {
        let entry = Rc::new(RefCell::new(FakeEntry {
            command,
            blocked,
            fail_change: None,
            writes: Vec::new(),
            deletes: 0,
        }));
        let startup = Startup::new(own, Box::new(FakeKey(entry.clone())));
        (startup, entry)
    }

    fn fixture(
        command: Result<Option<String>, u32>,
        blocked: bool,
    ) -> (Startup, Rc<RefCell<FakeEntry>>) {
        with_command(Ok(ours()), command, blocked)
    }

    #[test]
    fn command_is_quoted() {
        assert_eq!(ours(), r#""C:\My Apps\never-sleep.exe" --autostart"#);
    }

    #[test]
    fn startup_reflects_registry() {
        for (command, blocked, on, notice) in [
            (Ok(None), false, false, None),
            (Ok(None), true, false, None),
            (Ok(Some(ours())), false, true, None),
            (Ok(Some(ours().to_uppercase())), false, true, None),
            (Ok(Some(ours())), true, false, Some(Notice::Blocked)),
            (Ok(Some(other())), false, false, Some(Notice::OtherCopy)),
            (
                Ok(Some(String::new())),
                false,
                false,
                Some(Notice::OtherCopy),
            ),
            (Err(5), false, false, Some(Notice::ReadFailed(5))),
        ] {
            let label = format!("{command:?}, blocked: {blocked}");
            let (startup, entry) = fixture(command, blocked);
            assert_eq!((startup.on(), startup.notice()), (on, notice), "{label}");
            assert!(entry.borrow().writes.is_empty(), "{label}");
            assert_eq!(entry.borrow().deletes, 0, "{label}");
        }

        let (mut startup, entry) = fixture(Ok(None), false);
        assert!(!startup.refresh(), "steady state has no UI changes");
        entry.borrow_mut().command = Ok(Some(ours()));
        assert!(startup.refresh());
        assert!(startup.on(), "changes made elsewhere show up");
    }

    #[test]
    fn write_failure_keeps_switch_off_and_visible() {
        let (mut startup, entry) = fixture(Ok(None), false);
        entry.borrow_mut().fail_change = Some(5);
        startup.toggle();
        assert!(!startup.on());
        assert_eq!(startup.notice(), Some(Notice::WriteFailed(5)));
        assert!(!startup.refresh(), "polling keeps the failure");
        assert_eq!(startup.notice(), Some(Notice::WriteFailed(5)));

        entry.borrow_mut().fail_change = None;
        startup.toggle();
        assert!(startup.on());
        assert_eq!(startup.notice(), None);

        entry.borrow_mut().fail_change = Some(5);
        startup.toggle();
        assert!(startup.on(), "the entry is still there");
        assert_eq!(startup.notice(), Some(Notice::WriteFailed(5)));
    }

    #[test]
    fn unreadable_entry_can_still_be_written() {
        let (mut startup, entry) = fixture(Err(1630), false);
        startup.toggle();
        assert_eq!(entry.borrow().writes, [ours()]);
        assert!(startup.on());
        assert_eq!(startup.notice(), None);
    }

    #[test]
    fn other_copy_is_replaced_only_on_click() {
        let (mut startup, entry) = fixture(Ok(Some(other())), false);
        startup.refresh();
        assert!(entry.borrow().writes.is_empty());

        startup.toggle();
        assert_eq!(entry.borrow().writes, [ours()]);
        assert_eq!(entry.borrow().deletes, 0);
        assert!(startup.on());
        assert_eq!(startup.notice(), None);
    }

    #[test]
    fn blocked_entry_is_never_written() {
        let (mut startup, entry) = fixture(Ok(Some(ours())), true);
        startup.toggle();
        startup.toggle();
        assert!(!startup.on());
        assert_eq!(startup.notice(), Some(Notice::Blocked));
        assert!(entry.borrow().writes.is_empty());
        assert_eq!(entry.borrow().deletes, 0);

        entry.borrow_mut().blocked = false;
        assert!(startup.refresh());
        assert!(startup.on());
    }

    #[test]
    fn delete_removes_only_our_value() {
        let (mut startup, entry) = fixture(Ok(Some(ours())), false);
        startup.toggle();
        assert!(!startup.on());
        assert_eq!(entry.borrow().deletes, 1);
        assert!(entry.borrow().writes.is_empty());

        // Another copy took the entry over after the switch was drawn as on.
        let (mut startup, entry) = fixture(Ok(Some(ours())), false);
        entry.borrow_mut().command = Ok(Some(other()));
        startup.toggle();
        assert!(!startup.on());
        assert_eq!(startup.notice(), Some(Notice::OtherCopy));
        assert_eq!(entry.borrow().deletes, 0);
        assert!(entry.borrow().writes.is_empty());
    }

    #[test]
    fn click_on_an_outdated_switch_does_not_undo_the_change() {
        let (mut startup, entry) = fixture(Ok(None), false);
        entry.borrow_mut().command = Ok(Some(ours()));
        startup.toggle();
        assert!(startup.on(), "the user asked for on");
        assert_eq!(entry.borrow().deletes, 0);
    }

    #[test]
    fn long_path_is_refused() {
        // The emoji takes two UTF-16 units: 131 of them exceed the limit.
        for command in ["x".repeat(261), "😀".repeat(131)] {
            let (mut startup, entry) = with_command(Ok(command), Ok(None), false);
            startup.toggle();
            assert!(!startup.on());
            assert_eq!(startup.notice(), Some(Notice::TooLong));
            assert!(entry.borrow().writes.is_empty());
        }
        let (mut startup, _) = with_command(Ok("x".repeat(260)), Ok(None), false);
        startup.toggle();
        assert!(startup.on());
    }

    #[test]
    fn unknown_executable_path_is_never_written_or_matched() {
        for reason in [Notice::WriteFailed(ERROR_FILE_NOT_FOUND), Notice::BadPath] {
            let (mut startup, entry) = with_command(Err(reason), Ok(Some(String::new())), false);
            assert!(!startup.on());
            startup.toggle();
            assert!(!startup.on());
            assert_eq!(startup.notice(), Some(reason));
            assert!(entry.borrow().writes.is_empty());
        }
    }

    #[test]
    fn path_without_unicode_text_is_refused() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        // Half of a surrogate pair: allowed in a Windows path, but not text.
        let folder = OsString::from_wide(&[0x0043, 0x003A, 0x005C, 0xD800]);
        let exe = Path::new(&folder).join("never-sleep.exe");
        assert_eq!(command_for(&exe), Err(Notice::BadPath));
    }

    #[test]
    fn set_applies_the_wanted_value_whatever_changed_meanwhile() {
        // A menu opened while the entry was missing offers to turn it on. The
        // entry then appears by other means, and the screen already shows it.
        let (mut startup, entry) = fixture(Ok(None), false);
        entry.borrow_mut().command = Ok(Some(ours()));
        startup.refresh();
        startup.set(true);
        assert!(startup.on(), "not turned off");
        assert_eq!(entry.borrow().deletes, 0);
        startup.set(false);
        assert!(!startup.on());
        startup.set(false);
        assert_eq!(entry.borrow().deletes, 1);
        assert!(entry.borrow().writes.is_empty());
    }

    #[test]
    fn preview_toggles_in_memory() {
        let mut startup = Startup::preview();
        assert!(!startup.on());
        startup.toggle();
        assert!(startup.on());
        startup.toggle();
        assert!(!startup.on());
        assert_eq!(startup.notice(), None);
    }

    /// Removes the test entry even when the test panics.
    struct Cleanup(&'static str);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Err(code) = (Registry { value: self.0 }).delete() {
                let value = self.0;
                eprintln!("Remove {value} from the Run key by hand: Windows error {code}");
            }
        }
    }

    #[test]
    #[ignore = "briefly writes a test value to the real Run key; run explicitly"]
    fn native_registry_round_trip() {
        let real_entry = Registry { value: VALUE }.command();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let process = std::process::id();
        let value = &*format!("NeverSleepWindowsTest-{process}-{stamp}").leak();
        let mut registry = Registry { value };
        assert_eq!(registry.command(), Ok(None), "the name is new");
        // Only now is the value certainly ours to delete.
        let _cleanup = Cleanup(value);
        registry.delete().expect("a missing value is not an error");
        assert!(!registry.blocked());

        let command = command_for(Path::new(r"C:\Never Sleep tëst\never-sleep.exe")).unwrap();
        let mut startup = Startup::new(Ok(command.clone()), Box::new(Registry { value }));
        assert!(!startup.on());
        startup.toggle();
        assert_eq!(startup.notice(), None);
        assert!(startup.on());
        assert_eq!(registry.command(), Ok(Some(command)));
        startup.toggle();
        assert!(!startup.on());
        assert_eq!(registry.command(), Ok(None));

        registry
            .write(&"x".repeat(600))
            .expect("write a long value");
        assert_eq!(registry.command(), Ok(Some(String::new())));
        registry.delete().expect("remove the long value");
        assert_eq!(Registry { value: VALUE }.command(), real_entry);
    }
}
