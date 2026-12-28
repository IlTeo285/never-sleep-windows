//! Interface languages and every text the user can see.
//!
//! To add a language: add a `Language` variant, list it in `ALL`, and write its
//! `Texts`. The compiler rejects a missing text.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
}

impl Language {
    pub const ALL: &'static [Language] = &[Language::English];

    /// The code stored in the preferences.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
        }
    }

    /// Unknown and missing codes fall back to English.
    pub fn from_code(code: Option<&str>) -> Self {
        Self::ALL
            .iter()
            .copied()
            .find(|language| Some(language.code()) == code)
            .unwrap_or(Language::English)
    }

    pub fn texts(self) -> &'static Texts {
        match self {
            Language::English => &ENGLISH,
        }
    }
}

/// `{0}` marks where `fill` inserts a value.
pub struct Texts {
    pub app_name: &'static str,
    pub status_off: &'static str,
    pub status_failed: &'static str,
    pub status_active: &'static str,
    pub status_appearing: &'static str,
    pub status_needs_power: &'static str,
    pub status_locked: &'static str,
    pub status_lock_unknown: &'static str,
    pub status_battery: &'static str,
    pub status_unknown: &'static str,
    pub source_ac: &'static str,
    pub source_battery: &'static str,
    pub source_low: &'static str,
    pub source_uncertain: &'static str,
    pub source_unknown: &'static str,
    pub enabled_title: &'static str,
    pub enabled_info: &'static str,
    pub display_title: &'static str,
    pub display_info: &'static str,
    pub active_title: &'static str,
    pub active_info: &'static str,
    pub startup_title: &'static str,
    pub startup_info: &'static str,
    pub taskbar_title: &'static str,
    pub taskbar_info: &'static str,
    pub updates_title: &'static str,
    pub updates_info: &'static str,
    pub update_title: &'static str,
    pub update_current: &'static str,
    pub update_portable: &'static str,
    pub update_confirm: &'static str,
    pub update_downloading: &'static str,
    pub update_starting: &'static str,
    pub update_failed: &'static str,
    pub update_rejected: &'static str,
    pub update_button: &'static str,
    pub update_start: &'static str,
    pub update_page: &'static str,
    pub update_retry: &'static str,
    pub cancel: &'static str,
    pub note_title: &'static str,
    pub note_info: &'static str,
    pub note_active_title: &'static str,
    pub note_active_info: &'static str,
    pub footer: &'static str,
    pub done: &'static str,
    pub done_label: &'static str,
    pub menu_open: &'static str,
    pub menu_update: &'static str,
    pub menu_quit: &'static str,
    pub notify_text: &'static str,
    pub tooltip: &'static str,
    pub reason: &'static str,
    pub error_source: &'static str,
    pub error_acquire: &'static str,
    pub error_save: &'static str,
    pub error_tray: &'static str,
    pub error_active: &'static str,
    pub startup_blocked: &'static str,
    pub startup_other: &'static str,
    pub startup_read_failed: &'static str,
    pub startup_write_failed: &'static str,
    pub startup_too_long: &'static str,
    pub startup_bad_path: &'static str,
    pub settings_unreadable: &'static str,
    pub settings_damaged: &'static str,
    pub settings_temporary: &'static str,
}

static ENGLISH: Texts = Texts {
    app_name: "Never Sleep",
    status_off: "Sleep is allowed",
    status_failed: "Unable to prevent sleep",
    status_active: "Keeping your PC awake",
    status_appearing: "Awake and appearing active",
    status_needs_power: "Appear active paused: plug in to resume",
    status_locked: "Paused while your PC is locked",
    status_lock_unknown: "Paused: can't tell if your PC is locked",
    status_battery: "Ready when you plug in",
    status_unknown: "Check power connection",
    source_ac: "Power adapter connected",
    source_battery: "Running on battery",
    source_low: "Battery reached the 20% limit",
    source_uncertain: "On battery, charge unknown",
    source_unknown: "Power source unavailable",
    enabled_title: "Keep awake on power",
    enabled_info: "Prevent idle sleep while plugged in.",
    display_title: "Keep display awake",
    display_info: "Keep the screen on while your PC is kept awake.",
    active_title: "Appear active",
    active_info: "Helps you stay available in chat apps. Keeps your PC awake, even on battery. It may not lock by itself.",
    startup_title: "Start with Windows",
    startup_info: "Open in the notification area when you sign in.",
    taskbar_title: "Show in taskbar",
    taskbar_info: "Turn off to use only the notification area.",
    updates_title: "Check for updates",
    updates_info: "Asks GitHub for new versions once a day.",
    update_title: "Never Sleep {0} is available",
    update_current: "You have version {0}.",
    update_portable: "This copy wasn't installed. The installer may add a separate one.",
    update_confirm: "The installer is downloaded from GitHub, checked, and started. It isn't signed, so Windows may warn you. It closes this app and can open it again.",
    update_downloading: "Downloading the update… You can keep using the app.",
    update_starting: "Starting the installer. Windows may ask you to confirm.",
    update_failed: "The update could not be downloaded or started.",
    update_rejected: "The file didn't pass the safety check, so it was not started.",
    update_button: "Update…",
    update_start: "Download and start",
    update_page: "Open download page",
    update_retry: "Try again",
    cancel: "Cancel",
    note_title: "Automatically pauses on battery",
    note_info: "Resumes when you plug back in. Choosing Sleep from the Start menu always works.",
    note_active_title: "Appear active also works on battery",
    note_active_info: "It keeps the PC and screen on until 20% charge or until you lock the PC. Choosing Sleep always works.",
    footer: "Always available in the notification area",
    done: "Done",
    done_label: "Close window and keep running",
    menu_open: "Show Never Sleep…",
    menu_update: "Update to {0}…",
    menu_quit: "Quit Never Sleep",
    notify_text: "Open Never Sleep to update.",
    tooltip: "Never Sleep — {0}",
    reason: "Never Sleep: keep this PC awake",
    error_source: "Could not read the power source (Windows error {0}).",
    error_acquire: "Could not prevent sleep (Windows error {0}).",
    error_save: "Settings apply now but could not be saved: {0}",
    error_tray: "The notification area icon is unavailable. Use the taskbar button to reopen this window.",
    error_active: "Appear active isn't working right now. Chat apps may show you as away.",
    startup_blocked: "Start with Windows is turned off in Windows Settings > Apps > Startup. Turn it on there.",
    startup_other: "Start with Windows points to another copy of Never Sleep. Turn it on to use this one.",
    startup_read_failed: "Could not read the startup setting (Windows error {0}).",
    startup_write_failed: "Could not change the startup setting (Windows error {0}).",
    startup_too_long: "This folder path is too long for Windows startup. Move Never Sleep to a shorter path.",
    startup_bad_path: "This folder path has characters that Windows startup can't use. Move Never Sleep to another folder.",
    settings_unreadable: "Your saved settings can't be read right now. They are kept, and changes are saved as soon as they can be read. Quitting before then discards the changes: {0}",
    settings_damaged: "The settings file was damaged, so the default settings are in use and Check for updates is off. The old file is kept as prefs.json.bad.",
    settings_temporary: "Windows has no folder for settings. Your choices last until you quit Never Sleep.",
};

/// Replaces `{0}` in `template` with `value`.
pub fn fill(template: &str, value: impl std::fmt::Display) -> String {
    template.replace("{0}", &value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Destructured without `..`, so a new field must be listed here to compile.
    fn fields(texts: &Texts) -> Vec<(&'static str, &'static str)> {
        macro_rules! list {
            ($($name:ident),* $(,)?) => {{
                let Texts { $($name),* } = texts;
                vec![$((stringify!($name), *$name)),*]
            }};
        }
        list!(
            app_name,
            status_off,
            status_failed,
            status_active,
            status_appearing,
            status_needs_power,
            status_locked,
            status_lock_unknown,
            status_battery,
            status_unknown,
            source_ac,
            source_battery,
            source_low,
            source_uncertain,
            source_unknown,
            enabled_title,
            enabled_info,
            display_title,
            display_info,
            active_title,
            active_info,
            startup_title,
            startup_info,
            taskbar_title,
            taskbar_info,
            updates_title,
            updates_info,
            update_title,
            update_current,
            update_portable,
            update_confirm,
            update_downloading,
            update_starting,
            update_failed,
            update_rejected,
            update_button,
            update_start,
            update_page,
            update_retry,
            cancel,
            note_title,
            note_info,
            note_active_title,
            note_active_info,
            footer,
            done,
            done_label,
            menu_open,
            menu_update,
            menu_quit,
            notify_text,
            tooltip,
            reason,
            error_source,
            error_acquire,
            error_save,
            error_tray,
            error_active,
            startup_blocked,
            startup_other,
            startup_read_failed,
            startup_write_failed,
            startup_too_long,
            startup_bad_path,
            settings_unreadable,
            settings_damaged,
            settings_temporary,
        )
    }

    #[test]
    fn every_text_is_present_and_placeholders_match() {
        let with_value = [
            "tooltip",
            "update_title",
            "update_current",
            "menu_update",
            "error_source",
            "error_acquire",
            "error_save",
            "startup_read_failed",
            "startup_write_failed",
            "settings_unreadable",
        ];
        for language in Language::ALL {
            for (name, text) in fields(language.texts()) {
                assert!(!text.trim().is_empty(), "{language:?} {name} is empty");
                let expected = usize::from(with_value.contains(&name));
                assert_eq!(
                    text.matches("{0}").count(),
                    expected,
                    "{language:?} {name} has the wrong placeholders"
                );
                assert_eq!(
                    text.matches(['{', '}']).count(),
                    expected * 2,
                    "{language:?} {name} has a stray brace"
                );
            }
        }
    }

    #[test]
    fn texts_name_the_real_battery_limit() {
        let limit = format!("{}%", crate::power::BATTERY_LIMIT);
        for language in Language::ALL {
            let texts = language.texts();
            for text in [texts.source_low, texts.note_active_info] {
                assert!(text.contains(&limit), "{language:?}: {text}");
            }
        }
    }

    #[test]
    fn language_codes_round_trip_and_unknown_codes_mean_english() {
        for language in Language::ALL {
            assert_eq!(Language::from_code(Some(language.code())), *language);
        }
        for code in [None, Some(""), Some("xx"), Some("EN")] {
            assert_eq!(Language::from_code(code), Language::English);
        }
    }

    #[test]
    fn fill_inserts_the_value() {
        assert_eq!(fill("Windows error {0}.", 5), "Windows error 5.");
        assert_eq!(fill("No value", 5), "No value");
    }
}
