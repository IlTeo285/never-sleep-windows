//! The downloaded installer: saved, checked, and started.
//!
//! It is checked through a handle that stops everyone else from changing it, and
//! that stays open until Windows started it. It carries the mark of a file from
//! the internet, so that Windows applies its own checks too.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_CANCELLED, GetLastError};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_SHA256_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, BCryptHash,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::settings::APP_ID;
use crate::startup::{read_text, wide};

/// `FILE_SHARE_READ` in winnt.h: others may read, but not write, delete or
/// rename.
const SHARE_READ: u32 = 1;
/// Where the installer notes its folder, which is the one it will update. The
/// identifier and the file name are those in installer/never-sleep.iss.
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{6C0E7B52-3D0B-4E0E-9B57-5B0C5D7A1F43}_is1";
const APP_PATH: &str = "Inno Setup: App Path";
const EXE: &str = "never-sleep.exe";
/// Zone 3 is the internet.
const ZONE: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Something could not be read or written.
    Failed,
    /// The file isn't the one that was announced.
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    Started,
    /// The user said no to a question of Windows.
    Declined,
    Failed,
}

/// A checked installer in a folder of its own, which goes away with this value
/// unless the installer was started.
#[derive(Debug)]
pub struct Installer {
    folder: PathBuf,
    path: PathBuf,
    /// Open as long as the file must not change.
    lock: Option<File>,
    started: bool,
}

/// Where downloads go: a folder of this user that never leaves this PC.
pub fn root() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    local
        .is_absolute()
        .then(|| local.join(APP_ID).join("updates"))
}

/// Whether this copy is the one that the installer would update. In doubt it
/// isn't.
pub fn installed() -> bool {
    let folder = read_text(UNINSTALL, APP_PATH).ok().flatten();
    match (std::env::current_exe(), folder) {
        (Ok(exe), Some(folder)) => is_installed(&exe, Path::new(&folder)),
        _ => false,
    }
}

/// Compares the real paths, so neither case nor short names or links matter.
fn is_installed(exe: &Path, folder: &Path) -> bool {
    // A relative one, or none, would depend on the current folder.
    folder.is_absolute()
        && match (fs::canonicalize(exe), fs::canonicalize(folder.join(EXE))) {
            (Ok(exe), Ok(installed)) => exe == installed,
            _ => false,
        }
}

/// Saves the installer as `name` in a new folder under `root`, and checks what
/// was saved. The order matters: once the lock is held nothing can change the
/// file, and the digest comes from the locked file, not from `bytes`.
pub fn prepare(
    root: &Path,
    name: &str,
    bytes: &[u8],
    digest: &[u8; 32],
) -> Result<Installer, Error> {
    let folder = root.join(random_name().ok_or(Error::Failed)?);
    fs::create_dir_all(root).map_err(|_| Error::Failed)?;
    // Fails if it exists, so nobody else prepared it.
    fs::create_dir(&folder).map_err(|_| Error::Failed)?;
    // From here on, dropping this removes the folder.
    let mut installer = Installer {
        path: folder.join(name),
        folder,
        lock: None,
        started: false,
    };
    let saved = installer.save(bytes).map_err(|_| Error::Failed)?;
    if sha256(&saved).as_ref() != Some(digest) {
        return Err(Error::Rejected);
    }
    Ok(installer)
}

impl Installer {
    /// Writes the file, locks it, and returns what it holds then.
    fn save(&mut self, bytes: &[u8]) -> io::Result<Vec<u8>> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::write(mark(&self.path), ZONE)?;
        let mut locked = OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(&self.path)?;
        let mut saved = Vec::with_capacity(bytes.len());
        locked.read_to_end(&mut saved)?;
        self.lock = Some(locked);
        Ok(saved)
    }

    /// Opens the installer as File Explorer would, with the checks and questions
    /// of Windows. Waits for the user's answers, but not for the installer.
    pub fn launch(&mut self) -> Launch {
        // SAFETY: the reserved argument must be null. This thread has no other
        // use for COM, which the shell may need.
        let com = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) } >= 0;
        let launch = self.open();
        if com {
            // SAFETY: balances the successful call above.
            unsafe { CoUninitialize() };
        }
        self.started = launch == Launch::Started;
        launch
    }

    fn open(&self) -> Launch {
        let text = |path: &Path| -> Vec<u16> {
            let path = path.as_os_str();
            path.encode_wide().chain(Some(0)).collect()
        };
        let (verb, file, folder) = (wide("open"), text(&self.path), text(&self.folder));
        // SAFETY: plain data, for which zero is the documented empty value.
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        // The first makes the call wait until the installer has started. The
        // second hides errors, not the security questions.
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpDirectory = folder.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        // SAFETY: info is initialized and its texts are NUL-terminated and
        // outlive the call. The error code is read right after a failure.
        unsafe {
            if ShellExecuteExW(&mut info) != 0 {
                Launch::Started
            } else if GetLastError() == ERROR_CANCELLED {
                Launch::Declined
            } else {
                Launch::Failed
            }
        }
    }
}

impl Drop for Installer {
    fn drop(&mut self) {
        // Closed first: it also stops this process from deleting the file.
        drop(self.lock.take());
        if !self.started {
            fs::remove_dir_all(&self.folder).ok();
        }
    }
}

/// Removes what earlier updates left. Only folders with names that `prepare`
/// makes; what is still in use stays until next time.
pub fn clean(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_str().is_some_and(is_random_name);
        if ours && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            fs::remove_dir_all(entry.path()).ok();
        }
    }
}

/// None if Windows can't calculate it.
pub fn sha256(bytes: &[u8]) -> Option<[u8; 32]> {
    let mut digest = [0_u8; 32];
    let size = u32::try_from(bytes.len()).ok()?;
    // SAFETY: this algorithm needs no secret; the input is readable and the
    // digest writable for the given sizes.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            ptr::null_mut(),
            0,
            bytes.as_ptr(),
            size,
            digest.as_mut_ptr(),
            digest.len() as u32,
        )
    };
    (status == 0).then_some(digest)
}

/// The stream where Windows keeps where a file came from.
fn mark(path: &Path) -> PathBuf {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    stream.into()
}

/// 32 hexadecimal digits that nobody can guess.
fn random_name() -> Option<String> {
    let mut bytes = [0_u8; 16];
    // SAFETY: the buffer is writable for its size. With this flag Windows picks
    // the generator, so the algorithm must be null.
    let status = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    (status == 0).then(|| format!("{:032x}", u128::from_be_bytes(bytes)))
}

fn is_random_name(name: &str) -> bool {
    name.len() == 32
        && name
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "never-sleep-9.9.9-setup.exe";
    /// Of "abc", from the SHA-256 standard.
    const ABC: [u8; 32] = [
        0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22,
        0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00,
        0x15, 0xad,
    ];

    /// A private folder, removed even when the test panics.
    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            let name = format!("never-sleep-setup-test-{}", random_name().unwrap());
            Self(std::env::temp_dir().join(name))
        }

        fn entries(&self) -> usize {
            fs::read_dir(&self.0).map_or(0, |entries| entries.count())
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn only_the_registered_copy_counts_as_installed() {
        let root = Root::new();
        let (installed, copy) = (root.0.join("Installed"), root.0.join("Copy"));
        for folder in [&installed, &copy] {
            fs::create_dir_all(folder).unwrap();
            // A copy of the whole folder has the uninstaller, too.
            for file in [EXE, "unins000.exe"] {
                fs::write(folder.join(file), "x").unwrap();
            }
        }
        let exe = installed.join(EXE);
        assert!(is_installed(&exe, &installed));
        let text = installed.to_str().unwrap();
        assert!(is_installed(&exe, Path::new(&format!("{text}\\"))));
        assert!(is_installed(&exe, Path::new(&text.to_uppercase())));

        assert!(!is_installed(&copy.join(EXE), &installed));
        assert!(!is_installed(&installed.join("unins000.exe"), &installed));
        assert!(!is_installed(&exe, &root.0.join("Gone")));
        for unusable in ["", ".", "Installed"] {
            assert!(!is_installed(&exe, Path::new(unusable)), "{unusable:?}");
        }
        assert!(!super::installed(), "tests run from the build folder");
    }

    #[test]
    fn installer_uses_the_same_names() {
        let script = include_str!("../installer/never-sleep.iss");
        let id = UNINSTALL
            .split_once('{')
            .and_then(|(_, rest)| rest.strip_suffix("}_is1"))
            .unwrap();
        assert!(script.contains(&format!("#define Id \"{id}\"")));
        assert!(script.contains(&format!("#define Exe \"{EXE}\"")));
        assert!(script.contains("AppId={{{#Id}}"));
        assert!(script.contains(&format!("'{APP_PATH}'")));
    }

    #[test]
    fn digest_matches_the_standard() {
        assert_eq!(sha256(b"abc"), Some(ABC));
        assert_ne!(sha256(b""), Some(ABC));
    }

    #[test]
    fn checked_installer_is_marked_and_cannot_change() {
        let root = Root::new();
        let installer = prepare(&root.0, NAME, b"abc", &ABC).unwrap();
        let path = installer.path.clone();
        assert!(path.starts_with(&root.0) && path.ends_with(NAME));
        assert_eq!(fs::read(&path).unwrap(), b"abc", "Windows can read it");
        assert_eq!(fs::read_to_string(mark(&path)).unwrap(), ZONE);

        assert!(fs::write(&path, "bad").is_err());
        assert!(OpenOptions::new().append(true).open(&path).is_err());
        assert!(fs::remove_file(&path).is_err());
        assert!(fs::rename(&path, path.with_extension("old")).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"abc");

        drop(installer);
        assert_eq!(root.entries(), 0, "not started, so not kept");
    }

    #[test]
    fn wrong_digest_leaves_nothing() {
        let root = Root::new();
        let error = prepare(&root.0, NAME, b"abd", &ABC).unwrap_err();
        assert_eq!(error, Error::Rejected);
        assert_eq!(root.entries(), 0);
    }

    #[test]
    fn unusable_folder_is_a_failure() {
        let root = Root::new();
        fs::write(&root.0, "a file").unwrap();
        let error = prepare(&root.0, NAME, b"abc", &ABC).unwrap_err();
        fs::remove_file(&root.0).unwrap();
        assert_eq!(error, Error::Failed);

        // The file itself can't be created.
        let error = prepare(&root.0, "missing\\name.exe", b"abc", &ABC).unwrap_err();
        assert_eq!(error, Error::Failed);
        assert_eq!(root.entries(), 0);
    }

    #[test]
    fn cleaning_touches_only_its_own_folders() {
        let root = Root::new();
        clean(&root.0);
        assert!(!root.0.exists(), "nothing to clean");

        let own = random_name().unwrap();
        assert!(is_random_name(&own), "{own}");
        let upper = "A".repeat(32);
        let short = "a".repeat(31);
        for folder in [own.as_str(), upper.as_str(), short.as_str(), "mine"] {
            fs::create_dir_all(root.0.join(folder)).unwrap();
            fs::write(root.0.join(folder).join("file"), "x").unwrap();
        }
        let file = "b".repeat(32);
        fs::write(root.0.join(&file), "x").unwrap();
        clean(&root.0);
        assert!(!root.0.join(&own).exists());
        for kept in [upper.as_str(), short.as_str(), "mine", file.as_str()] {
            assert!(root.0.join(kept).exists(), "{kept}");
        }
    }

    #[test]
    fn a_folder_in_use_is_skipped() {
        let root = Root::new();
        let installer = prepare(&root.0, NAME, b"abc", &ABC).unwrap();
        clean(&root.0);
        assert!(installer.path.exists());
    }
}
