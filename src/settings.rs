//! Persisted user preferences.
//!
//! "Start with Windows" is deliberately absent: the registry is its only source.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use rune::prefs::Prefs;
use serde_json::Value;

use crate::text::Language;
use crate::update::Version;

pub const APP_ID: &str = "never-sleep-windows";

const ENABLED: &str = "enabled";
const DISPLAY: &str = "display";
const APPEAR_ACTIVE: &str = "appear_active";
const SHOW_IN_TASKBAR: &str = "show_in_taskbar";
const CHECK_UPDATES: &str = "check_updates";
const UPDATE_NEXT: &str = "update_next";
const UPDATE_VERSION: &str = "update_version";
const LANGUAGE: &str = "language";

/// Something about the saved settings that the user should know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The file exists but cannot be read now, for this reason. It stays as it is.
    Unreadable(String),
    /// The file made no sense. Rune kept it as `prefs.json.bad`. Update checks
    /// are off until the user turns them on: they may have been off in it.
    Damaged,
    /// Windows gave no folder for settings, so they end with this run.
    Temporary,
}

enum Store {
    Loaded(Prefs),
    /// Rune treats a file it cannot read as empty, and the next save would
    /// replace it. So nothing is saved until the file can be read, and then only
    /// what the user changed meanwhile.
    Unreadable {
        path: PathBuf,
        changes: BTreeMap<&'static str, bool>,
    },
}

pub struct Settings {
    pub enabled: bool,
    pub display: bool,
    pub appear_active: bool,
    pub show_in_taskbar: bool,
    pub check_updates: bool,
    /// When to look for updates next, in seconds since 1970.
    pub update_next: u64,
    /// The newer version found last, which the user already heard about.
    pub update_version: Option<Version>,
    pub language: Language,
    store: Store,
    notice: Option<Notice>,
}

impl Settings {
    pub fn open() -> Self {
        // Only for the path: what this loads is not used.
        match Prefs::open(APP_ID).path() {
            Some(path) => Self::at(path),
            None => Self {
                notice: Some(Notice::Temporary),
                ..Self::memory()
            },
        }
    }

    pub fn at(path: &Path) -> Self {
        match load(path) {
            // The copy without the original means nothing was saved since.
            Ok((prefs, damaged))
                if damaged || (is_missing(path) && damaged_copy(path).exists()) =>
            {
                Self {
                    check_updates: false,
                    notice: Some(Notice::Damaged),
                    ..Self::from_prefs(prefs)
                }
            }
            Ok((prefs, _)) => Self::from_prefs(prefs),
            Err(error) => Self {
                store: Store::Unreadable {
                    path: path.to_owned(),
                    changes: BTreeMap::new(),
                },
                notice: Some(Notice::Unreadable(error.to_string())),
                ..Self::memory()
            },
        }
    }

    /// Isolated settings for previews and tests.
    pub fn memory() -> Self {
        Self::from_prefs(Prefs::memory())
    }

    /// Each option has its own key, so an invalid value resets only that option.
    pub fn from_prefs(prefs: Prefs) -> Self {
        Self {
            enabled: prefs.get(ENABLED).unwrap_or(false),
            display: prefs.get(DISPLAY).unwrap_or(false),
            appear_active: prefs.get(APPEAR_ACTIVE).unwrap_or(false),
            show_in_taskbar: prefs.get(SHOW_IN_TASKBAR).unwrap_or(true),
            // Except here: it may have meant off, and off uses no network.
            check_updates: prefs
                .get(CHECK_UPDATES)
                .unwrap_or(!prefs.contains(CHECK_UPDATES)),
            update_next: prefs.get(UPDATE_NEXT).unwrap_or(0),
            update_version: prefs
                .get::<String>(UPDATE_VERSION)
                .and_then(|version| Version::parse(&version)),
            language: Language::from_code(prefs.get::<String>(LANGUAGE).as_deref()),
            store: Store::Loaded(prefs),
            notice: None,
        }
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Like the other setters, applies the choice even when saving it fails.
    pub fn set_enabled(&mut self, value: bool) -> Result<(), String> {
        self.set(ENABLED, value)
    }

    pub fn set_display(&mut self, value: bool) -> Result<(), String> {
        self.set(DISPLAY, value)
    }

    pub fn set_appear_active(&mut self, value: bool) -> Result<(), String> {
        self.set(APPEAR_ACTIVE, value)
    }

    pub fn set_show_in_taskbar(&mut self, value: bool) -> Result<(), String> {
        self.set(SHOW_IN_TASKBAR, value)
    }

    pub fn set_check_updates(&mut self, value: bool) -> Result<(), String> {
        self.set(CHECK_UPDATES, value)
    }

    /// Whether the app may use the network. Not while the file can't be read: the
    /// user may have turned the option off in it.
    pub fn may_check_updates(&self) -> bool {
        self.check_updates && matches!(self.store, Store::Loaded(_))
    }

    /// Notes the result of a check. The user didn't ask for this, so a failure
    /// to save stays silent, and the values last for this run.
    pub fn set_update(&mut self, next: u64, version: Option<Version>) {
        let Store::Loaded(prefs) = &mut self.store else {
            return;
        };
        self.update_next = next;
        prefs.set(UPDATE_NEXT, &next).ok();
        if self.update_version != version {
            self.update_version = version;
            let text = version.map(|version| version.to_string());
            prefs.set(UPDATE_VERSION, &text.unwrap_or_default()).ok();
        }
    }

    /// Reads a file that could not be read before, then saves what the user
    /// changed meanwhile. Returns none if there was nothing to do or it still
    /// cannot be read; otherwise any option may have changed.
    pub fn retry(&mut self) -> Option<Result<(), String>> {
        let Store::Unreadable { path, changes } = &self.store else {
            return None;
        };
        let mut loaded = Self::at(path);
        if matches!(loaded.store, Store::Unreadable { .. }) {
            return None;
        }
        let mut result = Ok(());
        for (key, value) in changes {
            let saved = loaded.set(key, *value);
            result = result.and(saved);
        }
        *self = loaded;
        Some(result)
    }

    fn set(&mut self, key: &'static str, value: bool) -> Result<(), String> {
        match key {
            ENABLED => self.enabled = value,
            DISPLAY => self.display = value,
            APPEAR_ACTIVE => self.appear_active = value,
            CHECK_UPDATES => self.check_updates = value,
            _ => self.show_in_taskbar = value,
        }
        let prefs = match &mut self.store {
            Store::Loaded(prefs) => prefs,
            Store::Unreadable { changes, .. } => {
                // `Notice::Unreadable` already says that this isn't saved yet.
                changes.insert(key, value);
                return Ok(());
            }
        };
        if self.notice == Some(Notice::Damaged) {
            // Before anything else reaches the new file: without this key, the
            // next start would turn the checks on. Failures are as below.
            prefs.set(CHECK_UPDATES, &self.check_updates).ok();
        }
        // An unknown code may come from a newer version, so never replace one.
        if !prefs.contains(LANGUAGE) {
            // The value stays in memory on failure and the write below stores
            // the whole file, so that result is the one that matters.
            prefs.set(LANGUAGE, self.language.code()).ok();
        }
        prefs.set(key, &value).map_err(|error| error.to_string())?;
        if self.notice == Some(Notice::Damaged) {
            self.notice = None;
        }
        Ok(())
    }
}

/// Loads the file and tells whether it was damaged, or returns why it cannot be
/// read. A missing one is empty.
fn load(path: &Path) -> io::Result<(Prefs, bool)> {
    // Kept open while Rune reads the file: as long as it is, no other program
    // can lock it against reading, so what worked here also works there.
    let mut bytes = Vec::new();
    let open = match File::open(path) {
        Ok(mut file) => {
            file.read_to_end(&mut bytes)?;
            Some(file)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    // Rune doesn't tell, and leaves the file in place if it can't move it. This
    // is the type it reads.
    let damaged =
        open.is_some() && serde_json::from_slice::<BTreeMap<String, Value>>(&bytes).is_err();
    Ok((Prefs::at(path), damaged))
}

fn is_missing(path: &Path) -> bool {
    matches!(path.try_exists(), Ok(false))
}

/// Where Rune moves a file it cannot parse.
fn damaged_copy(path: &Path) -> PathBuf {
    path.with_added_extension("bad")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// A private directory, removed even when the test panics.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let directory = std::env::temp_dir()
                .join(format!("never-sleep-{name}-{}-{stamp}", std::process::id()));
            std::fs::create_dir(&directory).unwrap();
            Self(directory)
        }

        fn prefs(&self) -> PathBuf {
            self.0.join("prefs.json")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn options(settings: &Settings) -> (bool, bool, bool, bool, Language) {
        (
            settings.enabled,
            settings.display,
            settings.appear_active,
            settings.show_in_taskbar,
            settings.language,
        )
    }

    const DEFAULTS: (bool, bool, bool, bool, Language) =
        (false, false, false, true, Language::English);

    #[test]
    fn settings_defaults_and_round_trip() {
        let directory = TempDir::new("round-trip");
        let path = directory.prefs();
        let mut settings = Settings::from_prefs(Prefs::at(&path));
        assert_eq!(options(&settings), DEFAULTS);
        assert!(!path.exists(), "reading must not create the file");

        settings.set_enabled(true).unwrap();
        let restored = Settings::from_prefs(Prefs::at(&path));
        assert_eq!(
            options(&restored),
            (true, false, false, true, Language::English),
            "missing keys use their defaults"
        );

        settings.set_display(true).unwrap();
        settings.set_appear_active(true).unwrap();
        settings.set_show_in_taskbar(false).unwrap();
        let restored = Settings::from_prefs(Prefs::at(&path));
        assert_eq!(
            options(&restored),
            (true, true, true, false, Language::English)
        );
        assert_eq!(
            Prefs::at(&path).get::<String>("language").as_deref(),
            Some("en")
        );
    }

    #[test]
    fn bad_value_only_resets_its_key() {
        let directory = TempDir::new("bad-value");
        let path = directory.prefs();
        std::fs::write(
            &path,
            r#"{"enabled": "yes", "display": true, "appear_active": "yes", "show_in_taskbar": false, "language": 7}"#,
        )
        .unwrap();
        let settings = Settings::from_prefs(Prefs::at(&path));
        assert_eq!(
            options(&settings),
            (false, true, false, false, Language::English)
        );
    }

    #[test]
    fn corrupt_file_uses_defaults() {
        let directory = TempDir::new("corrupt");
        let path = directory.prefs();
        std::fs::write(&path, "{ not json").unwrap();
        let mut settings = Settings::from_prefs(Prefs::at(&path));
        assert_eq!(options(&settings), DEFAULTS);
        settings.set_enabled(true).unwrap();
        assert!(Settings::from_prefs(Prefs::at(&path)).enabled);
    }

    #[test]
    fn write_failure_keeps_choice() {
        let directory = TempDir::new("write-failure");
        // A regular file used as a parent makes every write fail without
        // changing any permission.
        let file = directory.0.join("file");
        std::fs::write(&file, "").unwrap();
        let mut settings = Settings::from_prefs(Prefs::at(file.join("prefs.json")));
        assert!(!settings.set_enabled(true).unwrap_err().is_empty());
        assert!(settings.set_display(true).is_err());
        assert!(settings.set_appear_active(true).is_err());
        assert!(settings.set_show_in_taskbar(false).is_err());
        assert_eq!(
            options(&settings),
            (true, true, true, false, Language::English)
        );
    }

    #[test]
    fn unknown_language_falls_back_and_keeps_settings() {
        let directory = TempDir::new("language");
        let path = directory.prefs();
        std::fs::write(&path, r#"{"enabled": true, "language": "xx"}"#).unwrap();
        let mut settings = Settings::from_prefs(Prefs::at(&path));
        assert_eq!(
            options(&settings),
            (true, false, false, true, Language::English)
        );

        settings.set_display(true).unwrap();
        let prefs = Prefs::at(&path);
        assert_eq!(prefs.get::<String>("language").as_deref(), Some("xx"));
        assert_eq!(prefs.get::<bool>("enabled"), Some(true));
        assert_eq!(prefs.get::<bool>("display"), Some(true));
    }

    #[test]
    fn memory_settings_never_reach_the_disk() {
        let mut settings = Settings::memory();
        assert_eq!(options(&settings), DEFAULTS);
        settings.set_enabled(true).unwrap();
        assert!(settings.enabled);
        assert!(matches!(&settings.store, Store::Loaded(prefs) if !prefs.is_persistent()));
        assert_eq!(settings.notice(), None);
        assert_eq!(settings.retry(), None);
    }

    /// Opens the file so that nobody else can, like a backup or a virus scanner.
    fn lock(path: &Path) -> File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    }

    const SAVED: &str =
        r#"{"enabled": true, "display": true, "show_in_taskbar": true, "language": "xx"}"#;

    #[test]
    fn unreadable_file_is_kept_and_merged_once_readable() {
        let directory = TempDir::new("unreadable");
        let path = directory.prefs();
        std::fs::write(&path, SAVED).unwrap();
        let locked = lock(&path);
        let mut settings = Settings::at(&path);
        assert!(matches!(settings.notice(), Some(Notice::Unreadable(why)) if !why.is_empty()));
        assert_eq!(options(&settings), DEFAULTS);

        settings.set_show_in_taskbar(false).unwrap();
        assert!(!settings.show_in_taskbar, "the choice applies at once");
        settings.set_appear_active(true).unwrap();
        assert!(settings.appear_active, "this one too");
        assert_eq!(settings.retry(), None, "still locked");
        assert!(!settings.show_in_taskbar && settings.notice().is_some());
        assert!(settings.appear_active);

        drop(locked);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SAVED);
        assert_eq!(settings.retry(), Some(Ok(())));
        assert_eq!(settings.notice(), None);
        assert_eq!(
            options(&settings),
            (true, true, true, false, Language::English)
        );
        assert_eq!(settings.retry(), None, "only once");

        let prefs = Prefs::at(&path);
        assert_eq!(prefs.get::<bool>("enabled"), Some(true));
        assert_eq!(prefs.get::<bool>("display"), Some(true));
        assert_eq!(prefs.get::<bool>("appear_active"), Some(true));
        assert_eq!(prefs.get::<bool>("show_in_taskbar"), Some(false));
        assert_eq!(prefs.get::<String>("language").as_deref(), Some("xx"));
    }

    #[test]
    fn readable_again_without_changes_writes_nothing() {
        let directory = TempDir::new("unchanged");
        let path = directory.prefs();
        std::fs::write(&path, SAVED).unwrap();
        let locked = lock(&path);
        let mut settings = Settings::at(&path);
        drop(locked);
        assert_eq!(settings.retry(), Some(Ok(())));
        assert_eq!(
            options(&settings),
            (true, true, false, true, Language::English)
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SAVED);
    }

    #[test]
    fn appear_active_never_changes_show_in_taskbar() {
        for show_in_taskbar in [false, true] {
            for appear_active in [true, false] {
                let directory = TempDir::new("appear-active");
                let path = directory.prefs();
                let mut settings = Settings::at(&path);
                settings.set_show_in_taskbar(show_in_taskbar).unwrap();
                settings.set_appear_active(appear_active).unwrap();
                let seen = |settings: &Settings| (settings.appear_active, settings.show_in_taskbar);
                assert_eq!(seen(&settings), (appear_active, show_in_taskbar));
                let saved = Settings::at(&path);
                assert_eq!(seen(&saved), (appear_active, show_in_taskbar));

                // While the file is locked the other options show their defaults.
                let locked = lock(&path);
                let mut settings = Settings::at(&path);
                settings.set_appear_active(!appear_active).unwrap();
                assert_eq!(seen(&settings), (!appear_active, true));
                drop(locked);
                assert_eq!(settings.retry(), Some(Ok(())));
                assert_eq!(seen(&settings), (!appear_active, show_in_taskbar));
                let saved = Settings::at(&path);
                assert_eq!(seen(&saved), (!appear_active, show_in_taskbar));
            }
        }
    }

    #[test]
    fn check_updates_is_on_until_turned_off_and_changes_nothing_else() {
        for show_in_taskbar in [false, true] {
            let directory = TempDir::new("check-updates");
            let path = directory.prefs();
            let mut settings = Settings::at(&path);
            assert!(settings.check_updates && settings.may_check_updates());
            settings.set_show_in_taskbar(show_in_taskbar).unwrap();
            settings.set_check_updates(false).unwrap();
            assert_eq!(settings.show_in_taskbar, show_in_taskbar);
            let mut saved = Settings::at(&path);
            assert!(!saved.check_updates && !saved.may_check_updates());
            assert_eq!(saved.show_in_taskbar, show_in_taskbar);
            saved.set_check_updates(true).unwrap();
            assert!(Settings::at(&path).may_check_updates());
        }
    }

    #[test]
    fn update_state_is_saved() {
        let directory = TempDir::new("update");
        let path = directory.prefs();
        let mut settings = Settings::at(&path);
        assert_eq!((settings.update_next, settings.update_version), (0, None));
        let version = Version::parse("1.2.3");
        settings.set_update(5_000_000_000, version);
        let mut saved = Settings::at(&path);
        assert_eq!(saved.update_next, 5_000_000_000);
        assert_eq!(saved.update_version, version);
        saved.set_update(7, None);
        let saved = Settings::at(&path);
        assert_eq!((saved.update_next, saved.update_version), (7, None));

        std::fs::write(
            &path,
            r#"{"check_updates": "no", "update_next": -1, "update_version": "new", "enabled": true}"#,
        )
        .unwrap();
        let settings = Settings::at(&path);
        assert!(!settings.check_updates, "it may have meant off");
        assert!(settings.enabled);
        assert_eq!((settings.update_next, settings.update_version), (0, None));
    }

    #[test]
    fn no_update_checks_without_the_users_choice() {
        let directory = TempDir::new("no-checks");
        let path = directory.prefs();
        let saved = r#"{"check_updates": false}"#;
        std::fs::write(&path, saved).unwrap();
        let locked = lock(&path);
        let mut settings = Settings::at(&path);
        assert!(settings.check_updates && !settings.may_check_updates());
        settings.set_update(7, Version::parse("9.9.9"));
        assert_eq!((settings.update_next, settings.update_version), (0, None));
        drop(locked);
        assert_eq!(settings.retry(), Some(Ok(())));
        assert!(!settings.may_check_updates());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);

        std::fs::write(&path, "{ not json").unwrap();
        let mut settings = Settings::at(&path);
        assert_eq!(settings.notice(), Some(&Notice::Damaged));
        assert!(!settings.may_check_updates());
        settings.set_check_updates(true).unwrap();
        assert!(settings.may_check_updates(), "now the choice is known");
        assert!(Settings::at(&path).may_check_updates());
    }

    #[test]
    fn damaged_file_keeps_checks_off_whatever_else_is_saved() {
        type Set = fn(&mut Settings) -> Result<(), String>;
        let set: [Set; 4] = [
            |settings| settings.set_enabled(true),
            |settings| settings.set_display(true),
            |settings| settings.set_appear_active(true),
            |settings| settings.set_show_in_taskbar(false),
        ];
        for set in set {
            let directory = TempDir::new("damaged-checks");
            let path = directory.prefs();
            std::fs::write(&path, r#"{"check_updates": false"#).unwrap();
            assert!(!Settings::at(&path).may_check_updates());
            // Started again before anything was saved.
            let mut settings = Settings::at(&path);
            assert_eq!(settings.notice(), Some(&Notice::Damaged));
            set(&mut settings).unwrap();
            assert_eq!(settings.notice(), None);
            assert!(!settings.check_updates && !settings.may_check_updates());
            let mut saved = Settings::at(&path);
            assert_eq!(saved.notice(), None);
            assert!(!saved.check_updates && !saved.may_check_updates());
            saved.set_check_updates(true).unwrap();
            assert!(Settings::at(&path).may_check_updates());
        }
    }

    #[test]
    fn damaged_file_that_cannot_be_moved_is_noticed() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = TempDir::new("damaged-stuck");
        let path = directory.prefs();
        std::fs::write(&path, "{ not json").unwrap();
        // Others may read it, but neither move nor replace it.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        let mut settings = Settings::at(&path);
        assert!(path.exists(), "still in its place");
        assert_eq!(settings.notice(), Some(&Notice::Damaged));
        assert!(!settings.may_check_updates());
        assert!(settings.set_enabled(true).is_err());
        assert_eq!(settings.notice(), Some(&Notice::Damaged), "nothing saved");
        assert!(!settings.may_check_updates());

        drop(held);
        settings.set_display(true).unwrap();
        assert_eq!(settings.notice(), None);
        let saved = Settings::at(&path);
        assert!(saved.enabled && saved.display && !saved.may_check_updates());
    }

    #[test]
    fn missing_and_damaged_files_are_told_apart() {
        let directory = TempDir::new("damaged");
        let path = directory.prefs();
        assert_eq!(Settings::at(&path).notice(), None, "a first run");

        std::fs::write(&path, "{ not json").unwrap();
        let mut settings = Settings::at(&path);
        assert_eq!(settings.notice(), Some(&Notice::Damaged));
        assert_eq!(options(&settings), DEFAULTS);
        let copy = std::fs::read_to_string(directory.0.join("prefs.json.bad")).unwrap();
        assert_eq!(copy, "{ not json");

        settings.set_enabled(true).unwrap();
        assert_eq!(settings.notice(), None, "a good file replaced it");
        let restored = Settings::at(&path);
        assert!(restored.enabled);
        assert_eq!(restored.notice(), None);
    }
}
