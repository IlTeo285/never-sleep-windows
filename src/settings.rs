//! Persisted user preferences.
//!
//! "Start with Windows" is deliberately absent: the registry is its only source.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use rune::prefs::Prefs;

use crate::text::Language;

pub const APP_ID: &str = "never-sleep-windows";

const ENABLED: &str = "enabled";
const DISPLAY: &str = "display";
const APPEAR_ACTIVE: &str = "appear_active";
const SHOW_IN_TASKBAR: &str = "show_in_taskbar";
const LANGUAGE: &str = "language";

/// Something about the saved settings that the user should know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The file exists but cannot be read now, for this reason. It stays as it is.
    Unreadable(String),
    /// The file made no sense. Rune kept it as `prefs.json.bad`.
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
            Ok(prefs) => Self {
                // The copy without the original means nothing was saved since.
                notice: (is_missing(path) && damaged_copy(path).exists())
                    .then_some(Notice::Damaged),
                ..Self::from_prefs(prefs)
            },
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

/// Loads the file, or returns why it cannot be read. A missing one is empty.
fn load(path: &Path) -> io::Result<Prefs> {
    // Kept open while Rune reads the file: as long as it is, no other program
    // can lock it against reading, so what worked here also works there.
    let _open = match File::open(path) {
        Ok(mut file) => {
            io::copy(&mut file, &mut io::sink())?;
            Some(file)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    Ok(Prefs::at(path))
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
