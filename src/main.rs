#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod controller;
mod fetch;
mod instance;
mod power;
mod settings;
mod setup;
mod startup;
mod taskbar;
mod text;
mod tray;
mod ui;
mod update;

use std::sync::Arc;
use std::time::Duration;

use rune::{App, AppHandle, AppSpec, Key, KeyEvent, Tx, WindowHandle};

use activity::{Activity, Session};
use controller::{Controller, NativePower, Status};
use instance::{Instance, Signals};
use power::PowerSource;
use settings::Settings;
use startup::Startup;
use taskbar::TaskbarList;
use text::{Language, Texts, fill};
use tray::{Action, Delivery, Mark, Options, Tray, TrayEvent, TrayView};
use update::{Phase, Updater, Version};

const APP_ICON: &[u8] = include_bytes!("../assets/app-icon.png");

/// Window sizes, in points. The height just fits a 1080p display at 125%.
const SIZE: (f32, f32) = (460.0, 792.0);
const MIN_SIZE: (f32, f32) = (420.0, 420.0);
pub(crate) const TITLEBAR_HEIGHT: f32 = 44.0;
/// Room left on the display for the taskbar and the window's own edges.
const DISPLAY_MARGIN: f64 = 72.0;

/// How often power and the startup entry are read, also without a window.
const REFRESH: Duration = Duration::from_secs(2);

pub(crate) struct State {
    controller: Controller,
    activity: Activity,
    settings: Settings,
    startup: Startup,
    updater: Updater,
    /// Why the last choice could not be saved. It still applies to this run.
    save_error: Option<String>,
    /// Whether `start_native` ran. Previews and tests never poll.
    native: bool,
    /// Windows won't tell when the system resumes from sleep, which may have
    /// ended the power request, so every refresh makes a new one.
    renew: bool,
    tray: Option<Tray>,
    /// The notification area icon could not be added.
    tray_failed: bool,
    /// Made when a button must first be hidden.
    taskbar: Option<TaskbarList>,
    /// The last change of the button failed.
    button_failed: bool,
    /// The last window created, which may be closed by now.
    window: Option<WindowHandle>,
    handle: Option<AppHandle<State>>,
    next_poll: f64,
    icon: Option<rune::Image>,
    image_cache: Option<rune::ImageCache>,
}

impl State {
    /// Simulated power, input, settings, startup entry, and updates: nothing here
    /// has effects outside this process.
    fn new() -> Self {
        Self {
            controller: Controller::preview(PowerSource::Ac, false, false),
            activity: Activity::preview(),
            settings: Settings::memory(),
            startup: Startup::preview(),
            updater: Updater::preview(),
            save_error: None,
            native: false,
            renew: false,
            tray: None,
            tray_failed: false,
            taskbar: None,
            button_failed: false,
            window: None,
            handle: None,
            next_poll: 0.0,
            icon: None,
            image_cache: None,
        }
    }

    /// Replaces every simulated part with the real one. Runs before the first
    /// window, and before the tray icon shows any status.
    fn start_native(&mut self, handle: AppHandle<State>, tx: &mut Tx) {
        // Before the first power request, so that no sleep goes unnoticed, and
        // without the tray, which may fail.
        let resumed = handle.clone();
        self.renew = power::on_resume(move || on_resume(&resumed)).is_err();
        self.settings = Settings::open();
        let reason = self.texts().reason;
        self.controller = Controller::new(
            self.settings.enabled,
            self.settings.display,
            Box::new(NativePower { reason }),
        );
        self.activity = Activity::native();
        self.read_session();
        self.controller
            .set_appear_active(self.settings.appear_active);
        self.startup = Startup::native();
        let updated = handle.clone();
        self.updater = Updater::native(move || updated.update_if(|s, _| s.tick()));
        self.handle = Some(handle.clone());
        self.tray = Tray::new(self.tray_view(), move |event| {
            on_tray_event(&handle, event);
        })
        .ok();
        if self.tray.is_none() {
            self.icon_changed(false);
        }
        self.native = true;
        tx.wake_after(REFRESH);
    }

    fn texts(&self) -> &'static Texts {
        self.settings.language.texts()
    }

    fn set_enabled(&mut self, value: bool) {
        self.save_error = self.settings.set_enabled(value).err();
        self.controller.set_enabled(value);
        self.sync_tray();
    }

    fn set_display(&mut self, value: bool) {
        self.save_error = self.settings.set_display(value).err();
        self.controller.set_display(value);
        self.sync_tray();
    }

    fn set_appear_active(&mut self, value: bool) {
        self.save_error = self.settings.set_appear_active(value).err();
        if !value {
            self.activity.reset();
        }
        self.read_session();
        self.controller.set_appear_active(value);
        self.sync_tray();
    }

    fn set_startup(&mut self, value: bool) {
        self.startup.set(value);
        self.sync_tray();
    }

    fn toggle_enabled(&mut self) {
        self.set_enabled(!self.controller.enabled);
    }

    fn toggle_display(&mut self) {
        self.set_display(!self.controller.display);
    }

    fn toggle_appear_active(&mut self) {
        self.set_appear_active(!self.settings.appear_active);
    }

    fn toggle_startup(&mut self) {
        self.startup.toggle();
        self.sync_tray();
    }

    fn toggle_show_in_taskbar(&mut self) {
        let value = !self.settings.show_in_taskbar;
        self.save_error = self.settings.set_show_in_taskbar(value).err();
        self.sync_taskbar();
    }

    /// Turning this off also ends whatever the network does at that moment.
    fn toggle_check_updates(&mut self) {
        let value = !self.settings.check_updates;
        self.save_error = self.settings.set_check_updates(value).err();
        self.poll_updates();
        self.sync_tray();
    }

    /// The first button of the update box. The download needs two presses: this
    /// one asks, and the next one confirms.
    fn press_update(&mut self, tx: &mut Tx) {
        // Holding the key down must not confirm what it just asked.
        if tx.key_repeat() {
            return;
        }
        let Some(version) = self.updater.offer(&self.settings) else {
            return;
        };
        match self.updater.phase() {
            Phase::Idle if self.updater.installed => self.updater.confirm(),
            Phase::Idle | Phase::Failed | Phase::Rejected => {
                // The address is fixed, so it can't be refused.
                tx.open_url(update::PAGE).ok();
            }
            Phase::Confirming => self.updater.install(version),
            Phase::Downloading | Phase::Starting => {}
        }
    }

    /// The second one: Cancel, or Try again.
    fn press_update_second(&mut self, tx: &mut Tx) {
        if tx.key_repeat() {
            return;
        }
        match self.updater.phase() {
            Phase::Confirming | Phase::Downloading => self.updater.cancel(),
            Phase::Failed | Phase::Rejected => self.updater.confirm(),
            Phase::Idle | Phase::Starting => {}
        }
    }

    /// Returns whether anything visible changed.
    fn poll_updates(&mut self) -> bool {
        let changes = self.updater.poll(&mut self.settings);
        if let (Some(version), Some(tray)) = (changes.notify, &self.tray) {
            let texts = self.texts();
            tray.notify(fill(texts.update_title, version), texts.notify_text.into());
        }
        changes.visible
    }

    /// Only Appear active cares about the session, so it isn't read without it.
    fn read_session(&mut self) {
        self.controller.session = if self.settings.appear_active {
            self.activity.session()
        } else {
            Session::Open
        };
    }

    /// Appear active is allowed now, and Windows doesn't ignore it.
    fn appearing(&self) -> bool {
        self.controller.appears_active() && !self.activity.failing()
    }

    fn mark(&self) -> Mark {
        if self.appearing() {
            Mark::Check
        } else if self.controller.active() {
            Mark::Sun
        } else {
            Mark::Ring
        }
    }

    fn status_text(&self) -> &'static str {
        let texts = self.texts();
        match self.controller.status() {
            Status::Active if self.appearing() => texts.status_appearing,
            status => ui::status_text(texts, status),
        }
    }

    fn tray_view(&self) -> TrayView {
        let options = Options {
            enabled: self.controller.enabled,
            display: self.controller.display,
            appear_active: self.settings.appear_active,
            startup: self.startup.on(),
        };
        let update = self.updater.offer(&self.settings);
        let update = update.map(|version| version.to_string());
        tray::build_view(
            self.texts(),
            self.status_text(),
            self.mark(),
            &options,
            update.as_deref(),
        )
    }

    fn sync_tray(&mut self) {
        if let Some(tray) = &self.tray {
            let delivery = tray.update(self.tray_view());
            self.view_delivered(delivery);
        }
    }

    /// Covers what the tray thread cannot report itself, such as being stuck.
    fn view_delivered(&mut self, delivery: Delivery) {
        match delivery {
            Delivery::Applied if self.tray_failed => self.icon_changed(true),
            Delivery::Overdue if !self.tray_failed => self.icon_changed(false),
            _ => {}
        }
    }

    fn button_visible(&self) -> bool {
        taskbar::button_visible(self.settings.show_in_taskbar, self.tray_failed)
    }

    fn sync_taskbar(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        let visible = self.button_visible();
        if self.taskbar.is_none() && !visible {
            self.taskbar = TaskbarList::new();
        }
        // Without a list the button was never hidden.
        if let Some(taskbar) = &self.taskbar {
            self.button_failed = !taskbar.set(window, visible);
        }
    }

    /// The tray icon was added, or could not be. When it goes missing the window
    /// opens, so that the app can be reached and says what is wrong. Later
    /// reports of the same failure leave the window as the user put it.
    fn icon_changed(&mut self, shown: bool) {
        let lost = !shown && !self.tray_failed;
        self.tray_failed = !shown;
        self.sync_taskbar();
        if let (true, Some(handle)) = (lost, &self.handle) {
            handle.open();
        }
    }

    /// Settings that could not be read at first apply as soon as they can.
    fn retry_settings(&mut self) -> bool {
        let Some(saved) = self.settings.retry() else {
            return false;
        };
        self.save_error = saved.err();
        self.controller.set_display(self.settings.display);
        self.controller.set_enabled(self.settings.enabled);
        self.read_session();
        self.controller
            .set_appear_active(self.settings.appear_active);
        self.sync_taskbar();
        true
    }

    /// Everything that went wrong, so that no problem hides another.
    fn notices(&self) -> Vec<String> {
        let texts = self.texts();
        let power = self.controller.problem;
        let save = self.save_error.as_ref();
        let settings = self.settings.notice();
        let startup = self.startup.notice();
        let activity_failing = self.controller.appears_active() && self.activity.failing();
        [
            power.map(|problem| ui::problem_text(texts, problem)),
            save.map(|error| fill(texts.error_save, error)),
            settings.map(|notice| ui::settings_text(texts, notice)),
            startup.map(|notice| ui::startup_text(texts, notice)),
            self.tray_failed.then(|| texts.error_tray.to_owned()),
            activity_failing.then(|| texts.error_active.to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Returns whether anything visible changed.
    fn tick(&mut self) -> bool {
        let tray_failed = self.tray_failed;
        let before = (self.status_text(), self.mark());
        self.read_session();
        let power_changed = if self.renew {
            self.controller.resume()
        } else {
            self.controller.refresh()
        };
        // Not `||`: everything must run.
        let changed = self.retry_settings() | power_changed | self.startup.refresh();
        // Only now, since it depends on the settings and power read above.
        let activity_changed = self.activity.update(self.controller.appears_active());
        let update_changed = self.poll_updates();
        // A lock can change these with the same source and request.
        let status_changed = before != (self.status_text(), self.mark());
        self.sync_tray();
        if taskbar::needs_refresh(self.button_visible(), self.button_failed) {
            self.sync_taskbar();
        }
        changed
            || activity_changed
            || update_changed
            || status_changed
            || tray_failed != self.tray_failed
    }

    /// Like `tick`, after the system resumed from sleep.
    fn resume(&mut self) -> bool {
        let before = (self.status_text(), self.mark());
        self.read_session();
        let changed = self.controller.resume() | self.tick();
        changed || before != (self.status_text(), self.mark())
    }
}

/// What other threads may ask of the UI thread. A trait, so that tests can follow
/// the requests without a running app.
trait UiThread {
    fn open(&self);
    fn quit(&self);
    /// `change` returns whether anything visible changed.
    fn update(&self, change: impl FnOnce(&mut State) -> bool + Send + 'static);
}

impl UiThread for AppHandle<State> {
    fn open(&self) {
        AppHandle::open(self);
    }

    fn quit(&self) {
        AppHandle::quit(self);
    }

    fn update(&self, change: impl FnOnce(&mut State) -> bool + Send + 'static) {
        self.update_if(move |s, _| change(s));
    }
}

/// Runs on the tray thread: only hands the work to the UI thread.
fn on_tray_event(ui: &impl UiThread, event: TrayEvent) {
    let set = |set: fn(&mut State, bool), value| {
        ui.update(move |s| {
            set(s, value);
            true
        });
    };
    match event {
        TrayEvent::Action(Action::Open) => ui.open(),
        TrayEvent::Action(Action::SetEnabled(value)) => set(State::set_enabled, value),
        TrayEvent::Action(Action::SetDisplay(value)) => set(State::set_display, value),
        TrayEvent::Action(Action::SetAppearActive(value)) => set(State::set_appear_active, value),
        TrayEvent::Action(Action::SetStartup(value)) => set(State::set_startup, value),
        TrayEvent::Action(Action::Quit) => ui.quit(),
        TrayEvent::PowerChanged => ui.update(State::tick),
        TrayEvent::Icon(shown) => set(State::icon_changed, shown),
    }
}

/// Runs on a thread of Windows when the system resumes from sleep.
fn on_resume(ui: &impl UiThread) {
    ui.update(State::resume);
}

/// Opens the window for another launch, which waits for `confirm`. The answer
/// comes one turn of the event loop after the request, so an app that is already
/// quitting never gives it, and that launch takes over instead.
fn show_for_launch(handle: &AppHandle<State>, signals: Arc<Signals>) {
    handle.open();
    let next_turn = handle.clone();
    handle.update_if(move |_, _| {
        next_turn.update_if(move |_, _| {
            if !rune::quitting() {
                signals.confirm();
            }
            false
        });
        false
    });
}

/// Closing destroys the window, and its taskbar button with it. When there is no
/// tray icon either, a minimized window takes its place.
fn on_close(s: &mut State, _: &mut Tx) {
    if s.tray_failed
        && !rune::quitting()
        && let Some(handle) = &s.handle
    {
        handle.show();
        handle.minimize();
    }
}

fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    if !s.native {
        return false;
    }
    if clock < s.next_poll {
        tx.wake_after(Duration::from_secs_f64(s.next_poll - clock));
        return false;
    }
    s.next_poll = clock + REFRESH.as_secs_f64();
    tx.wake_after(REFRESH);
    s.tick()
}

/// `Key::Command` is Ctrl on Windows.
fn on_key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    match event.key {
        Key::Command('q') => tx.quit(),
        Key::Command('w') => tx.close_window(),
        // Holding the keys down must not flip protection over and over.
        Key::Command('k') if tx.key_repeat() => {}
        Key::Command('k') => s.toggle_enabled(),
        _ => return false,
    }
    true
}

/// The window height for a display too short for `SIZE`, in points.
fn fitted_height(display_pixels: u32, scale: f64) -> Option<f32> {
    let available = (f64::from(display_pixels) / scale - DISPLAY_MARGIN) as f32;
    (available < SIZE.1).then(|| available.max(MIN_SIZE.1))
}

fn fit_window(window: &WindowHandle) {
    let Some(placement) = window.placement() else {
        return;
    };
    let Some((_, (_, display_pixels))) = placement.display else {
        return;
    };
    if let Some(height) = fitted_height(display_pixels, placement.scale) {
        window.resize_instant((SIZE.0, height));
    }
}

/// Connects the app to the real system. Without this, as in headless runs, it
/// stays a preview. An automatic start opens no window.
fn connect(app: App<State>, instance: &Instance, automatic: bool) -> App<State> {
    let handle = app.handle();
    let own = handle.clone();
    // Runs before the first window, and also when there is none.
    handle.update(move |s, tx| {
        tx.instant();
        s.start_native(own, tx);
    });
    // After that, so that the app is connected before it answers. Whatever comes
    // before the event loop runs waits for it.
    let launched = handle.clone();
    instance.listen(move |signals| show_for_launch(&launched, signals));
    let created = handle.clone();
    let app = app
        .on_close(on_close)
        .on_window(move |window| {
            fit_window(window);
            let window = window.clone();
            created.update_if(move |s, _| {
                s.window = Some(window);
                s.sync_taskbar();
                false
            });
        })
        // Showing the window can add its button again.
        .on_ready(move |_| {
            handle.update_if(|s, _| {
                s.sync_taskbar();
                false
            });
        });
    if automatic { app.windowless() } else { app }
}

fn main() {
    let automatic = std::env::args_os().any(|argument| argument == startup::AUTOSTART_ARG);
    // Kept until the end: another launch takes over once it is gone.
    let instance = if rune::is_headless() {
        None
    } else {
        let Some(instance) = instance::claim(automatic) else {
            return;
        };
        rune::set_app_icon(APP_ICON).ok();
        rune::fast_exit(tray::remove_icon);
        Some(instance)
    };
    // The title is needed before any setting is read.
    let title = Language::English.texts().app_name;
    let app = App::new(AppSpec::<State> {
        min_size: Some(MIN_SIZE),
        families: ("Segoe UI", "Consolas"),
        setup: Some(|s, waker| {
            let cache = rune::ImageCache::new(waker);
            let icon = cache.load(APP_ICON);
            if rune::tooling::headless_run().is_some() {
                icon.wait().expect("embedded icon decodes");
            }
            s.icon = Some(icon);
            s.image_cache = Some(cache);
        }),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: &[
            ("active", |s| {
                s.controller = Controller::preview(PowerSource::Ac, true, false)
            }),
            ("display", |s| {
                s.controller = Controller::preview(PowerSource::Ac, true, true)
            }),
            ("battery", |s| {
                s.controller = Controller::preview(PowerSource::Battery, true, false)
            }),
            ("off", |s| {
                s.controller = Controller::preview(PowerSource::Ac, false, false)
            }),
            ("unknown", |s| {
                s.controller = Controller::preview(PowerSource::Unknown, true, false)
            }),
            ("appearing", |s| {
                s.controller = Controller::preview(PowerSource::Ac, true, false);
                s.set_appear_active(true);
            }),
            ("appearing-battery", |s| {
                s.controller = Controller::preview(PowerSource::Battery, false, false);
                s.set_appear_active(true);
            }),
            ("low", |s| {
                s.controller = Controller::preview(PowerSource::LowBattery, false, false);
                s.set_appear_active(true);
            }),
            ("update", |s| {
                s.controller = Controller::preview(PowerSource::Ac, true, false);
                s.settings.set_update(0, Version::parse("9.9.9"));
            }),
        ],
        ..AppSpec::new(title, SIZE, State::new, ui::view)
    })
    .keep_running()
    .release_gpu_when_closed()
    .titlebar(rune::Titlebar::new(TITLEBAR_HEIGHT))
    .tab_visits_controls(true);
    let app = match &instance {
        Some(instance) => connect(app, instance, automatic),
        None => app,
    };
    app.run();
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use rune::{Env, Mods, Runtime, el::Shell};

    use super::*;
    use activity::fake::Desk;
    use controller::{Assertion, PowerBackend, Problem};
    use setup::{Error, Launch};
    use startup::{Notice, RunKey};
    use update::fake::Server;
    use update::{Job, Outcome};

    const SWITCHES: [&str; 6] = [
        "enable-switch",
        "display-switch",
        "active-switch",
        "startup-switch",
        "taskbar-switch",
        "updates-switch",
    ];

    fn preview(source: PowerSource, enabled: bool, display: bool) -> State {
        State {
            controller: Controller::preview(source, enabled, display),
            ..State::new()
        }
    }

    fn runtime_sized(state: State, size: (f32, f32), scale: f32) -> Runtime<State> {
        let mut rt = Runtime::new(state, ui::view, size, Env::new(false, scale));
        rt.on_key = Some(on_key);
        rt.set_tab_visits_controls(true);
        rt.set_font_families("Segoe UI", "Consolas");
        rt.frame(0.0);
        rt
    }

    fn runtime(state: State) -> Runtime<State> {
        runtime_sized(state, SIZE, 1.0)
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).expect("control must be reachable");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.3);
    }

    fn press(rt: &mut Runtime<State>, key: Key) {
        rt.key(key.into());
        rt.frame(0.3);
    }

    /// Ctrl plus a letter, as Rune reports it on Windows.
    fn ctrl(letter: char) -> KeyEvent {
        KeyEvent {
            key: Key::Command(letter),
            mods: Mods {
                cmd: true,
                ctrl: true,
                ..Mods::default()
            },
        }
    }

    /// Whether each switch is on, in window order.
    fn switches(state: &State) -> [bool; 6] {
        [
            state.controller.enabled,
            state.controller.display,
            state.settings.appear_active,
            state.startup.on(),
            state.settings.show_in_taskbar,
            state.settings.check_updates,
        ]
    }

    fn shown_texts(rt: &Runtime<State>) -> Vec<String> {
        rt.elements().into_iter().filter_map(|e| e.text).collect()
    }

    fn text_of(rt: &Runtime<State>, key: &str) -> Option<String> {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.text)
    }

    #[test]
    fn state_starts_without_native_effects() {
        let mut state = State::new();
        assert_eq!(switches(&state), [false, false, false, false, true, true]);
        assert!(!state.controller.active());
        assert!(state.notices().is_empty());

        state.toggle_enabled();
        state.toggle_display();
        state.toggle_appear_active();
        state.toggle_startup();
        state.toggle_show_in_taskbar();
        state.toggle_check_updates();
        assert_eq!(switches(&state), [true, true, true, true, false, false]);
        assert!(state.controller.active(), "simulated AC");
        assert!(state.appearing(), "simulated input");
        assert!(state.settings.enabled && state.settings.display);
        assert!(state.notices().is_empty(), "saved in memory only");

        // Not even refreshing or resuming connects anything to the system.
        state.tick();
        state.resume();
        assert!(!state.native);
        assert!(state.tray.is_none() && state.taskbar.is_none());
        assert!(state.window.is_none() && state.handle.is_none());

        let mut rt = runtime(State::new());
        rt.poll = Some(poll);
        rt.state.controller.source = PowerSource::Unknown;
        rt.frame(5.0);
        assert_eq!(rt.state.controller.source, PowerSource::Unknown, "no polls");
    }

    #[test]
    fn taskbar_button_stays_without_tray() {
        for (show_in_taskbar, tray_failed, visible) in [
            (true, false, true),
            (false, false, false),
            (true, true, true),
            (false, true, true),
        ] {
            assert_eq!(
                taskbar::button_visible(show_in_taskbar, tray_failed),
                visible
            );
        }
        let mut state = State::new();
        state.toggle_show_in_taskbar();
        assert!(!state.button_visible());
        state.icon_changed(false);
        assert!(state.button_visible());
        assert!(!state.settings.show_in_taskbar, "the choice is kept");
        state.icon_changed(true);
        assert!(!state.button_visible());
    }

    #[test]
    fn missing_tray_is_reported() {
        let texts = Language::English.texts();
        let mut state = State::new();
        state.icon_changed(false);
        assert_eq!(state.notices(), [texts.error_tray]);
        let mut rt = runtime(state);
        assert_eq!(text_of(&rt, "notice-0").as_deref(), Some(texts.error_tray));

        // Explorer is back.
        rt.update(|s, _| s.icon_changed(true));
        rt.frame(0.3);
        assert!(rt.state.notices().is_empty());
        assert_eq!(text_of(&rt, "notice-0"), None);
    }

    #[test]
    fn lost_view_shows_the_button_until_it_is_delivered() {
        let mut state = State::new();
        state.toggle_show_in_taskbar();
        state.view_delivered(Delivery::Pending);
        assert!(!state.tray_failed);
        state.view_delivered(Delivery::Overdue);
        assert!(state.tray_failed && state.button_visible());
        state.view_delivered(Delivery::Pending);
        assert!(state.tray_failed, "not solved yet");
        state.view_delivered(Delivery::Applied);
        assert!(!state.tray_failed && !state.button_visible());
    }

    #[test]
    fn settings_apply_once_they_can_be_read() {
        let desk = Rc::new(Desk::default());
        desk.now.set(50_000);
        // A folder in the file's place can't be read, whoever runs the test.
        let path = std::env::temp_dir().join(format!("never-sleep-late-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let mut state = State {
            settings: Settings::at(&path),
            activity: Activity::new(Box::new(desk.clone())),
            ..State::new()
        };
        assert_eq!(state.notices().len(), 1);
        state.toggle_show_in_taskbar();
        state.tick();
        assert!(!state.controller.active(), "still unknown");
        assert_eq!(desk.sends.get(), 0);

        std::fs::remove_dir(&path).unwrap();
        std::fs::write(
            &path,
            r#"{"enabled": true, "display": true, "appear_active": true}"#,
        )
        .unwrap();
        assert!(state.tick(), "the window must redraw");
        let on = switches(&state);
        let active = state.controller.active();
        let notices = state.notices();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(on, [true, true, true, false, false, true]);
        assert!(active);
        assert_eq!(desk.sends.get(), 1, "in the same refresh");
        assert!(notices.is_empty());
    }

    #[test]
    fn taskbar_button_is_set_again_when_needed() {
        for (visible, failed, expected) in [
            (true, false, false),
            (true, true, true),
            (false, false, true),
            (false, true, true),
        ] {
            assert_eq!(taskbar::needs_refresh(visible, failed), expected);
        }
    }

    /// Runs updates at once, on the test's own thread.
    struct FakeUi {
        state: RefCell<State>,
        opened: Cell<u32>,
        quits: Cell<u32>,
    }

    impl FakeUi {
        fn new(state: State) -> Self {
            Self {
                state: RefCell::new(state),
                opened: Cell::new(0),
                quits: Cell::new(0),
            }
        }

        /// The switches, and how often the window opened and the app quit.
        fn seen(&self) -> ([bool; 5], u32, u32) {
            // The menu doesn't have the last one.
            let [menu @ .., updates] = switches(&self.state.borrow());
            assert!(updates);
            (menu, self.opened.get(), self.quits.get())
        }
    }

    impl UiThread for FakeUi {
        fn open(&self) {
            self.opened.set(self.opened.get() + 1);
        }

        fn quit(&self) {
            self.quits.set(self.quits.get() + 1);
        }

        fn update(&self, change: impl FnOnce(&mut State) -> bool + Send + 'static) {
            change(&mut self.state.borrow_mut());
        }
    }

    #[test]
    fn tray_events_reach_the_right_place() {
        let ui = FakeUi::new(State::new());
        for (action, on, opened, quits) in [
            (
                Action::SetEnabled(true),
                [true, false, false, false, true],
                0,
                0,
            ),
            // A menu that shows an older state asks for what is already there.
            (
                Action::SetEnabled(true),
                [true, false, false, false, true],
                0,
                0,
            ),
            (
                Action::SetDisplay(true),
                [true, true, false, false, true],
                0,
                0,
            ),
            (
                Action::SetAppearActive(true),
                [true, true, true, false, true],
                0,
                0,
            ),
            (
                Action::SetAppearActive(true),
                [true, true, true, false, true],
                0,
                0,
            ),
            (
                Action::SetStartup(true),
                [true, true, true, true, true],
                0,
                0,
            ),
            (
                Action::SetStartup(true),
                [true, true, true, true, true],
                0,
                0,
            ),
            (
                Action::SetEnabled(false),
                [false, true, true, true, true],
                0,
                0,
            ),
            (
                Action::SetDisplay(false),
                [false, false, true, true, true],
                0,
                0,
            ),
            (
                Action::SetAppearActive(false),
                [false, false, false, true, true],
                0,
                0,
            ),
            (
                Action::SetStartup(false),
                [false, false, false, false, true],
                0,
                0,
            ),
            (Action::Open, [false, false, false, false, true], 1, 0),
            (Action::Quit, [false, false, false, false, true], 1, 1),
        ] {
            on_tray_event(&ui, TrayEvent::Action(action));
            assert_eq!(ui.seen(), (on, opened, quits), "{action:?}");
        }
        on_tray_event(&ui, TrayEvent::Icon(false));
        assert!(ui.state.borrow().tray_failed);
        on_tray_event(&ui, TrayEvent::Icon(true));
        assert!(!ui.state.borrow().tray_failed);

        ui.state.borrow_mut().controller.source = PowerSource::Unknown;
        on_tray_event(&ui, TrayEvent::PowerChanged);
        assert_eq!(ui.state.borrow().controller.source, PowerSource::Ac);
    }

    /// Always on AC, and counts the power requests made.
    struct CountingPower(Rc<Cell<u32>>);
    struct Held;

    impl Assertion for Held {
        fn display(&self) -> bool {
            false
        }
    }

    impl PowerBackend for CountingPower {
        fn source(&mut self) -> Result<PowerSource, u32> {
            Ok(PowerSource::Ac)
        }

        fn acquire(&mut self, _: bool) -> Result<Box<dyn Assertion>, u32> {
            self.0.set(self.0.get() + 1);
            Ok(Box::new(Held))
        }
    }

    #[test]
    fn resume_renews_protection_without_a_tray() {
        let requests = Rc::new(Cell::new(0));
        let mut state = State::new();
        state.controller = Controller::new(true, false, Box::new(CountingPower(requests.clone())));
        // The tray's thread and window were never created.
        state.icon_changed(false);
        assert!(state.tray.is_none() && state.controller.active());
        assert_eq!(requests.get(), 1);

        let ui = FakeUi::new(state);
        on_tray_event(&ui, TrayEvent::PowerChanged);
        assert_eq!(requests.get(), 1, "an ordinary refresh keeps the request");
        on_resume(&ui);
        assert_eq!(requests.get(), 2, "sleep may have ended it");
        assert!(ui.state.borrow().controller.active());

        // Windows refused to tell about sleep: no request gets old.
        ui.state.borrow_mut().renew = true;
        for expected in 3..6 {
            ui.state.borrow_mut().tick();
            assert_eq!(requests.get(), expected);
            assert!(ui.state.borrow().controller.active());
        }
    }

    /// Power that a test controls, with every request made and released.
    struct Supply {
        source: Cell<PowerSource>,
        fails: Cell<bool>,
        events: RefCell<Vec<String>>,
    }

    struct SuppliedPower(Rc<Supply>);
    struct SuppliedAssertion {
        supply: Rc<Supply>,
        display: bool,
    }

    impl Assertion for SuppliedAssertion {
        fn display(&self) -> bool {
            self.display
        }
    }

    impl Drop for SuppliedAssertion {
        fn drop(&mut self) {
            let event = format!("release:{}", self.display);
            self.supply.events.borrow_mut().push(event);
        }
    }

    impl PowerBackend for SuppliedPower {
        fn source(&mut self) -> Result<PowerSource, u32> {
            Ok(self.0.source.get())
        }

        fn acquire(&mut self, display: bool) -> Result<Box<dyn Assertion>, u32> {
            self.0
                .events
                .borrow_mut()
                .push(format!("acquire:{display}"));
            if self.0.fails.get() {
                return Err(8);
            }
            Ok(Box::new(SuppliedAssertion {
                supply: self.0.clone(),
                display,
            }))
        }
    }

    /// An app on AC, idle since time zero, with every option off.
    fn supplied() -> (State, Rc<Supply>, Rc<Desk>) {
        let supply = Rc::new(Supply {
            source: Cell::new(PowerSource::Ac),
            fails: Cell::new(false),
            events: RefCell::default(),
        });
        let desk = Rc::new(Desk::default());
        let state = State {
            controller: Controller::new(false, false, Box::new(SuppliedPower(supply.clone()))),
            activity: Activity::new(Box::new(desk.clone())),
            ..State::new()
        };
        (state, supply, desk)
    }

    fn tick_at(state: &mut State, desk: &Desk, now: u32) -> bool {
        desk.now.set(now);
        state.tick()
    }

    #[test]
    fn every_combination_sends_and_tells_the_truth() {
        use PowerSource::{Ac, Battery, LowBattery, UncertainBattery, Unknown};
        let texts = Language::English.texts();
        for bits in 0..16 {
            let (appear_active, enabled) = (bits & 1 != 0, bits & 2 != 0);
            let (fails, locked) = (bits & 4 != 0, bits & 8 != 0);
            for source in [Ac, Battery, LowBattery, UncertainBattery, Unknown] {
                let (mut state, supply, desk) = supplied();
                supply.source.set(source);
                supply.fails.set(fails);
                desk.locked.set(locked);
                state.set_appear_active(appear_active);
                state.set_enabled(enabled);
                tick_at(&mut state, &desk, 50_000);
                let label = format!(
                    "appear active: {appear_active}, enabled: {enabled}, {source:?}, \
                     fails: {fails}, locked: {locked}"
                );
                let appearing =
                    appear_active && matches!(source, Ac | Battery) && !locked && !fails;
                let active = appearing || (enabled && source == Ac && !fails);
                assert_eq!(state.controller.active(), active, "{label}");
                assert_eq!(state.controller.enabled, enabled, "{label}");
                assert_eq!(state.settings.appear_active, appear_active, "{label}");
                assert_eq!(desk.sends.get(), u32::from(appearing), "{label}");
                let mark = match (appearing, active) {
                    (true, _) => Mark::Check,
                    (false, true) => Mark::Sun,
                    (false, false) => Mark::Ring,
                };
                assert_eq!(state.mark(), mark, "{label}");
                let status = state.status_text();
                assert_eq!(status == texts.status_appearing, appearing, "{label}");
                let awake = active && !appearing;
                assert_eq!(status == texts.status_active, awake, "{label}");
            }
        }
    }

    #[test]
    fn icon_text_and_request_agree_at_every_step() {
        let texts = Language::English.texts();
        let (mut state, supply, desk) = supplied();
        let step = |state: &State, mark: Mark, status: &'static str, events: &[&str]| {
            assert_eq!((state.mark(), state.status_text()), (mark, status));
            let view = state.tray_view();
            assert_eq!(view.mark, mark);
            assert_eq!(view.tooltip, fill(texts.tooltip, status));
            assert_eq!(supply.events.take(), events, "{status}");
        };
        step(&state, Mark::Ring, texts.status_off, &[]);
        state.set_appear_active(true);
        step(
            &state,
            Mark::Check,
            texts.status_appearing,
            &["acquire:false"],
        );

        desk.locked.set(true);
        assert!(state.tick(), "the window must redraw");
        step(&state, Mark::Ring, texts.status_locked, &["release:false"]);
        // The other option doesn't care about the lock.
        state.set_enabled(true);
        step(&state, Mark::Sun, texts.status_active, &["acquire:false"]);
        desk.locked.set(false);
        assert!(state.tick(), "only the text and the icon change");
        step(&state, Mark::Check, texts.status_appearing, &[]);
        state.set_enabled(false);

        supply.source.set(PowerSource::Battery);
        assert!(state.tick());
        step(
            &state,
            Mark::Check,
            texts.status_appearing,
            &["acquire:true", "release:false"],
        );
        supply.source.set(PowerSource::LowBattery);
        assert!(state.tick());
        step(
            &state,
            Mark::Ring,
            texts.status_needs_power,
            &["release:true"],
        );
        supply.source.set(PowerSource::Battery);
        assert!(!state.tick(), "still paused");
        step(&state, Mark::Ring, texts.status_needs_power, &[]);
        supply.source.set(PowerSource::Ac);
        assert!(state.tick());
        step(
            &state,
            Mark::Check,
            texts.status_appearing,
            &["acquire:false"],
        );
        state.set_appear_active(false);
        step(&state, Mark::Ring, texts.status_off, &["release:false"]);
    }

    #[test]
    fn untold_lock_state_pauses_appear_active_until_it_is_known() {
        let texts = Language::English.texts();
        for source in [PowerSource::Ac, PowerSource::Battery] {
            let (mut state, supply, desk) = supplied();
            supply.source.set(source);
            state.set_appear_active(true);
            let display = source == PowerSource::Battery;
            let acquired = format!("acquire:{display}");
            assert_eq!(supply.events.take(), [acquired.as_str()]);

            // The query fails, and then the user locks the PC.
            desk.untold.set(true);
            for locked in [false, true] {
                desk.locked.set(locked);
                tick_at(&mut state, &desk, 100_000);
                assert!(!state.controller.active());
                let seen = (state.mark(), state.status_text());
                assert_eq!(seen, (Mark::Ring, texts.status_lock_unknown));
            }
            assert_eq!(supply.events.take(), [format!("release:{display}")]);
            assert_eq!(desk.sends.get(), 0);
            // The other option doesn't care.
            state.set_enabled(true);
            assert_eq!(state.controller.active(), source == PowerSource::Ac);
            state.set_enabled(false);
            supply.events.take();

            desk.untold.set(false);
            desk.locked.set(false);
            assert!(state.tick(), "goes on by itself");
            assert_eq!(state.mark(), Mark::Check);
            assert_eq!(supply.events.take(), [acquired]);
        }
    }

    #[test]
    fn sends_without_a_tray() {
        let (mut state, _, desk) = supplied();
        state.set_enabled(true);
        state.set_appear_active(true);
        state.icon_changed(false);
        tick_at(&mut state, &desk, 50_000);
        assert!(state.tray.is_none() && state.tray_failed);
        assert_eq!(desk.sends.get(), 1);
    }

    #[test]
    fn battery_keeps_sending_until_it_is_low_and_keeps_the_choice() {
        let (mut state, supply, desk) = supplied();
        state.set_appear_active(true);
        tick_at(&mut state, &desk, 50_000);
        assert_eq!(desk.sends.get(), 1);

        supply.source.set(PowerSource::Battery);
        for now in (52_000..=300_000).step_by(2_000) {
            tick_at(&mut state, &desk, now);
        }
        assert_eq!(desk.sends.get(), 6, "every 50 seconds");

        supply.source.set(PowerSource::LowBattery);
        for now in (302_000..600_000).step_by(2_000) {
            tick_at(&mut state, &desk, now);
        }
        assert_eq!(desk.sends.get(), 6);
        assert!(state.settings.appear_active);

        supply.source.set(PowerSource::Ac);
        tick_at(&mut state, &desk, 600_000);
        assert_eq!(desk.sends.get(), 7);
    }

    #[test]
    fn appear_active_shares_the_request_on_external_power() {
        let events = |appear_active| {
            let (mut state, supply, desk) = supplied();
            state.set_enabled(true);
            state.set_appear_active(appear_active);
            tick_at(&mut state, &desk, 50_000);
            state.set_display(true);
            tick_at(&mut state, &desk, 100_000);
            state.toggle_appear_active();
            state.toggle_appear_active();
            state.resume();
            state.set_display(false);
            state.set_appear_active(false);
            state.set_enabled(false);
            assert_eq!(desk.sends.get() > 0, appear_active);
            supply.events.take()
        };
        let without = events(false);
        assert_eq!(without.len(), 8, "{without:?}");
        assert_eq!(events(true), without);
    }

    #[test]
    fn successful_send_does_not_redraw() {
        let (mut state, _, desk) = supplied();
        state.set_enabled(true);
        state.set_appear_active(true);
        assert!(!tick_at(&mut state, &desk, 0));
        for now in (50_000..300_000).step_by(2_000) {
            assert!(!tick_at(&mut state, &desk, now), "at {now}");
        }
        assert_eq!(desk.sends.get(), 5);
    }

    #[test]
    fn activity_warning_keeps_protection_active() {
        let texts = Language::English.texts();
        let (mut state, supply, desk) = supplied();
        state.set_enabled(true);
        state.set_appear_active(true);
        desk.stuck.set(true);
        for now in (0..152_000).step_by(2_000) {
            assert!(!tick_at(&mut state, &desk, now), "at {now}");
            assert!(state.notices().is_empty());
        }
        assert!(
            tick_at(&mut state, &desk, 152_000),
            "the window must redraw"
        );
        assert_eq!(state.notices(), [texts.error_active]);
        assert_eq!(state.controller.status(), Status::Active);
        assert_eq!(state.mark(), Mark::Sun, "awake, but not appearing active");
        assert_eq!(state.status_text(), texts.status_active);

        // Hidden while there is nothing to send, but not forgotten.
        supply.source.set(PowerSource::LowBattery);
        state.tick();
        assert!(state.notices().is_empty());
        supply.source.set(PowerSource::Ac);
        state.tick();
        assert_eq!(state.notices(), [texts.error_active]);

        // Just as useful to those who only use this option.
        state.set_enabled(false);
        assert_eq!(state.notices(), [texts.error_active]);
        state.set_enabled(true);

        state.set_appear_active(false);
        assert!(state.notices().is_empty());
        state.set_appear_active(true);
        assert!(state.notices().is_empty(), "a new start");
        assert_eq!(state.controller.status(), Status::Active);
    }

    #[test]
    fn tray_view_follows_state() {
        let texts = Language::English.texts();
        let mut state = State::new();
        let mut options = Options::default();
        assert_eq!(
            state.tray_view(),
            tray::build_view(texts, texts.status_off, Mark::Ring, &options, None)
        );
        state.toggle_enabled();
        state.toggle_startup();
        (options.enabled, options.startup) = (true, true);
        assert_eq!(
            state.tray_view(),
            tray::build_view(texts, texts.status_active, Mark::Sun, &options, None)
        );
        state.toggle_appear_active();
        options.appear_active = true;
        assert_eq!(
            state.tray_view(),
            tray::build_view(texts, texts.status_appearing, Mark::Check, &options, None)
        );
        state.settings.set_update(0, Version::parse("9.9.9"));
        let update = Some("9.9.9");
        assert_eq!(
            state.tray_view(),
            tray::build_view(texts, texts.status_appearing, Mark::Check, &options, update)
        );
        let state = preview(PowerSource::Battery, true, true);
        let options = Options {
            enabled: true,
            display: true,
            ..Options::default()
        };
        assert_eq!(
            state.tray_view(),
            tray::build_view(texts, texts.status_battery, Mark::Ring, &options, None)
        );
    }

    /// A copy that found version 9.9.9.
    fn with_update() -> (State, Rc<Server>) {
        let server = Rc::new(Server::default());
        server.uptime.set(60);
        let mut state = State {
            updater: Updater::new(Box::new(server.clone()), true),
            ..State::new()
        };
        assert!(!state.tick());
        server.answer(Outcome::Checked(Ok(Version::parse("9.9.9"))));
        assert!(state.tick(), "the window must redraw");
        assert!(!state.tick());
        (state, server)
    }

    /// What the update box says, and its buttons.
    fn update_box(rt: &Runtime<State>) -> [Option<String>; 3] {
        let name = |key: &str| {
            let mut nodes = vec![rt.accessibility_json()];
            while let Some(node) = nodes.pop() {
                if node["key"] == key {
                    assert_eq!(node["role"], "button");
                    return node["name"].as_str().map(str::to_owned);
                }
                if let Some(children) = node["children"].as_array() {
                    nodes.extend(children.iter().cloned());
                }
            }
            None
        };
        [
            text_of(rt, "update-info"),
            name("update-primary"),
            name("update-secondary"),
        ]
    }

    fn some(texts: [&str; 3]) -> [Option<String>; 3] {
        texts.map(|text| (!text.is_empty()).then(|| text.to_owned()))
    }

    #[test]
    fn update_is_downloaded_only_after_a_confirmation() {
        let texts = Language::English.texts();
        let (state, server) = with_update();
        let mut rt = runtime(state);
        assert_eq!(
            text_of(&rt, "update-title").as_deref(),
            Some("Never Sleep 9.9.9 is available")
        );
        let current = format!("You have version {}.", env!("CARGO_PKG_VERSION"));
        assert_eq!(update_box(&rt), some([&current, texts.update_button, ""]));
        assert!(rt.state.notices().is_empty(), "not a problem");

        click(&mut rt, "update-primary");
        let question = some([texts.update_confirm, texts.update_start, texts.cancel]);
        assert_eq!(update_box(&rt), question);
        click(&mut rt, "update-secondary");
        assert_eq!(update_box(&rt), some([&current, texts.update_button, ""]));
        assert_eq!(server.started.get(), 1, "only the check");

        click(&mut rt, "update-primary");
        click(&mut rt, "update-primary");
        let version = Version::parse("9.9.9").unwrap();
        assert_eq!(server.jobs.borrow()[1].job, Job::Install(version));
        assert_eq!(
            update_box(&rt),
            some([texts.update_downloading, "", texts.cancel])
        );
        server.answer(Outcome::Starting);
        rt.update(|s, _| assert!(s.tick()));
        rt.frame(0.3);
        assert_eq!(update_box(&rt), some([texts.update_starting, "", ""]));
        server.answer(Outcome::Installed(Launch::Declined));
        rt.update(|s, _| assert!(s.tick()));
        rt.frame(0.3);
        assert_eq!(update_box(&rt), some([&current, texts.update_button, ""]));
        assert!(rt.take_url_requests().is_empty());
    }

    #[test]
    fn failed_update_offers_the_page_and_another_try() {
        let texts = Language::English.texts();
        for (error, info) in [
            (Error::Failed, texts.update_failed),
            (Error::Rejected, texts.update_rejected),
        ] {
            let (state, server) = with_update();
            let mut rt = runtime(state);
            click(&mut rt, "update-primary");
            click(&mut rt, "update-primary");
            server.answer(Outcome::Failed(error));
            rt.update(|s, _| assert!(s.tick()));
            rt.frame(0.3);
            let failed = some([info, texts.update_page, texts.update_retry]);
            assert_eq!(update_box(&rt), failed);
            click(&mut rt, "update-primary");
            assert_eq!(rt.take_url_requests(), [update::PAGE]);
            click(&mut rt, "update-secondary");
            assert_eq!(rt.state.updater.phase(), Phase::Confirming);
            assert_eq!(server.started.get(), 2, "not without another confirmation");
        }
    }

    #[test]
    fn copy_without_the_installer_only_opens_the_page() {
        let texts = Language::English.texts();
        let (mut state, server) = with_update();
        state.updater.installed = false;
        let mut rt = runtime(state);
        let [info, first, second] = update_box(&rt);
        assert!(info.unwrap().contains(texts.update_portable));
        assert_eq!((first.as_deref(), second), (Some(texts.update_page), None));
        click(&mut rt, "update-primary");
        assert_eq!(rt.take_url_requests(), [update::PAGE]);
        assert_eq!(rt.state.updater.phase(), Phase::Idle);
        assert_eq!(server.started.get(), 1, "only the check");
    }

    #[test]
    fn turning_checks_off_ends_the_update_at_once() {
        let (state, server) = with_update();
        let mut rt = runtime(state);
        click(&mut rt, "update-primary");
        click(&mut rt, "update-primary");
        rt.update(|s, _| s.toggle_check_updates());
        rt.frame(0.3);
        assert_eq!(update_box(&rt), [None, None, None]);
        assert!(
            server.jobs.borrow()[1]
                .stop
                .load(std::sync::atomic::Ordering::SeqCst)
        );
        assert_eq!(text_of(&rt, "update-title"), None);
        rt.state.tick();
        assert_eq!(server.started.get(), 2);
        assert!(rt.state.settings.show_in_taskbar);
    }

    #[test]
    fn keyboard_reaches_the_update_buttons() {
        let (state, server) = with_update();
        let mut rt = runtime(state);
        press(&mut rt, Key::Tab);
        press(&mut rt, Key::Text(" ".into()));
        assert_eq!(rt.state.updater.phase(), Phase::Confirming);
        for expected in ["update-secondary", "enable-switch"] {
            press(&mut rt, Key::Tab);
            let focused = rt.elements().into_iter().find(|element| element.focused);
            assert_eq!(focused.and_then(|e| e.key).as_deref(), Some(expected));
        }
        assert_eq!(server.started.get(), 1);
    }

    #[test]
    fn hanging_network_holds_nothing_up() {
        let (mut state, supply, desk) = supplied();
        let server = Rc::new(Server::default());
        server.uptime.set(60);
        state.updater = Updater::new(Box::new(server.clone()), true);
        state.set_appear_active(true);
        // Never answered.
        for now in (0..=100_000).step_by(2_000) {
            tick_at(&mut state, &desk, now);
        }
        assert_eq!((server.started.get(), desk.sends.get()), (1, 2));
        supply.source.set(PowerSource::LowBattery);
        assert!(state.tick());
        assert!(!state.controller.active());
    }

    #[test]
    fn every_status_has_its_text() {
        let texts = Language::English.texts();
        let mut failed = preview(PowerSource::Unknown, true, false);
        failed.controller.problem = Some(Problem::Source(31));
        let appear_active = |source| {
            let mut state = preview(source, false, false);
            state.set_appear_active(true);
            state
        };
        let mut locked = appear_active(PowerSource::Battery);
        locked.controller.session = Session::Closed;
        locked.controller.refresh();
        let mut untold = appear_active(PowerSource::Battery);
        untold.controller.session = Session::Unknown;
        untold.controller.refresh();
        for (state, status, status_text, source_text) in [
            (
                preview(PowerSource::Ac, false, false),
                Status::Off,
                texts.status_off,
                texts.source_ac,
            ),
            (
                failed,
                Status::Failed,
                texts.status_failed,
                texts.source_unknown,
            ),
            (
                preview(PowerSource::Ac, true, false),
                Status::Active,
                texts.status_active,
                texts.source_ac,
            ),
            (
                preview(PowerSource::Battery, true, false),
                Status::Battery,
                texts.status_battery,
                texts.source_battery,
            ),
            (
                preview(PowerSource::Unknown, true, false),
                Status::Unknown,
                texts.status_unknown,
                texts.source_unknown,
            ),
            (
                appear_active(PowerSource::Ac),
                Status::Active,
                texts.status_appearing,
                texts.source_ac,
            ),
            (
                appear_active(PowerSource::Battery),
                Status::Active,
                texts.status_appearing,
                texts.source_battery,
            ),
            (
                locked,
                Status::Locked,
                texts.status_locked,
                texts.source_battery,
            ),
            (
                untold,
                Status::LockUnknown,
                texts.status_lock_unknown,
                texts.source_battery,
            ),
            (
                appear_active(PowerSource::LowBattery),
                Status::NeedsPower,
                texts.status_needs_power,
                texts.source_low,
            ),
            (
                appear_active(PowerSource::UncertainBattery),
                Status::NeedsPower,
                texts.status_needs_power,
                texts.source_uncertain,
            ),
            // Without the option the charge doesn't matter.
            (
                preview(PowerSource::LowBattery, true, false),
                Status::Battery,
                texts.status_battery,
                texts.source_battery,
            ),
        ] {
            assert_eq!(state.controller.status(), status);
            assert_eq!(state.status_text(), status_text);
            let rt = runtime(state);
            assert_eq!(text_of(&rt, "status-label").as_deref(), Some(status_text));
            assert!(shown_texts(&rt).iter().any(|text| text == source_text));
        }
    }

    #[test]
    fn switches_drive_state() {
        let mut rt = runtime(State::new());
        for key in SWITCHES {
            click(&mut rt, key);
        }
        assert_eq!(switches(&rt.state), [true, true, true, true, false, false]);
        assert!(rt.state.controller.active());
        click(&mut rt, "enable-switch");
        assert_eq!(switches(&rt.state), [false, true, true, true, false, false]);
        assert!(rt.state.appearing(), "works on its own");
        click(&mut rt, "active-switch");
        assert_eq!(
            switches(&rt.state),
            [false, true, false, true, false, false]
        );
        assert!(!rt.state.controller.active());
        click(&mut rt, "hide-window");
        assert_eq!(rt.shell_request.take(), Some(Shell::Close));

        let mut rt = runtime(preview(PowerSource::Battery, false, false));
        click(&mut rt, "enable-switch");
        assert!(rt.state.controller.enabled);
        assert_eq!(rt.state.controller.status(), Status::Battery);
    }

    #[test]
    fn tab_and_space_reach_every_switch() {
        let mut rt = runtime(State::new());
        let mut expected = switches(&rt.state);
        for (index, key) in SWITCHES.into_iter().enumerate() {
            press(&mut rt, Key::Tab);
            let focused = rt.elements().into_iter().find(|element| element.focused);
            assert_eq!(focused.and_then(|e| e.key).as_deref(), Some(key));
            press(&mut rt, Key::Text(" ".into()));
            expected[index] = !expected[index];
            assert_eq!(switches(&rt.state), expected, "{key}");
        }
        press(&mut rt, Key::Tab);
        assert!(rt.shell_request.is_none());
        press(&mut rt, Key::Text(" ".into()));
        assert_eq!(rt.shell_request.take(), Some(Shell::Close));
    }

    #[test]
    fn shortcuts_toggle_close_and_quit() {
        let mut rt = runtime(State::new());
        rt.key(ctrl('k'));
        rt.frame(0.1);
        assert!(rt.state.controller.enabled);
        rt.repeat_key(ctrl('k'));
        rt.frame(0.1);
        assert!(rt.state.controller.enabled, "a held key toggles once");

        // Shortcuts also work while a control has focus.
        press(&mut rt, Key::Tab);
        rt.key(ctrl('k'));
        rt.frame(0.1);
        assert!(!rt.state.controller.enabled);
        assert!(rt.shell_request.is_none());

        rt.key(ctrl('w'));
        rt.frame(0.1);
        assert_eq!(rt.shell_request.take(), Some(Shell::Close));
        rt.key(ctrl('q'));
        rt.frame(0.1);
        assert_eq!(rt.shell_request.take(), Some(Shell::Quit));
    }

    #[test]
    fn switches_expose_name_role_state() {
        let texts = Language::English.texts();
        let names = [
            (texts.enabled_title, texts.enabled_info),
            (texts.display_title, texts.display_info),
            (texts.active_title, texts.active_info),
            (texts.startup_title, texts.startup_info),
            (texts.taskbar_title, texts.taskbar_info),
            (texts.updates_title, texts.updates_info),
        ];
        let mut rt = runtime(State::new());
        for _ in 0..2 {
            let on = switches(&rt.state);
            let mut found = 0;
            let mut nodes = vec![rt.accessibility_json()];
            while let Some(node) = nodes.pop() {
                if let Some(children) = node["children"].as_array() {
                    nodes.extend(children.iter().cloned());
                }
                if node["key"] == "hide-window" {
                    assert_eq!(node["role"], "button");
                    assert_eq!(node["name"], texts.done_label);
                }
                let Some(index) = SWITCHES.iter().position(|key| node["key"] == *key) else {
                    continue;
                };
                found += 1;
                assert_eq!(node["role"], "switch");
                assert_eq!(node["name"], names[index].0);
                assert_eq!(node["description"], names[index].1);
                let state = if on[index] { "checked" } else { "unchecked" };
                let states = node["states"].as_array().expect("a switch has states");
                assert!(states.iter().any(|value| value == state), "{node}");
            }
            assert_eq!(found, SWITCHES.len());
            for key in SWITCHES {
                click(&mut rt, key);
            }
        }
    }

    #[test]
    fn window_shows_catalog_texts() {
        let texts = Language::English.texts();
        let shown = shown_texts(&runtime(State::new()));
        for expected in [
            texts.app_name,
            texts.status_off,
            texts.source_ac,
            texts.enabled_title,
            texts.enabled_info,
            texts.display_title,
            texts.display_info,
            texts.active_title,
            texts.active_info,
            texts.startup_title,
            texts.startup_info,
            texts.taskbar_title,
            texts.taskbar_info,
            texts.updates_title,
            texts.updates_info,
            texts.note_title,
            texts.note_info,
            texts.footer,
            texts.done,
        ] {
            assert!(shown.iter().any(|text| text == expected), "{expected}");
        }
        let mut state = State::new();
        state.set_appear_active(true);
        let shown = shown_texts(&runtime(state));
        for expected in [texts.note_active_title, texts.note_active_info] {
            assert!(shown.iter().any(|text| text == expected), "{expected}");
        }
        assert!(!shown.iter().any(|text| text == texts.note_title));
    }

    /// A startup entry that cannot be read.
    struct UnreadableKey;

    impl RunKey for UnreadableKey {
        fn command(&self) -> Result<Option<String>, u32> {
            Err(5)
        }

        fn blocked(&self) -> bool {
            false
        }

        fn write(&mut self, _: &str) -> Result<(), u32> {
            Err(5)
        }

        fn delete(&mut self) -> Result<(), u32> {
            Err(5)
        }
    }

    #[test]
    fn every_problem_is_shown_together() {
        let (mut state, _, desk) = supplied();
        state.set_enabled(true);
        state.set_appear_active(true);
        desk.stuck.set(true);
        for now in (0..=152_000).step_by(2_000) {
            tick_at(&mut state, &desk, now);
        }
        state.controller.problem = Some(Problem::Acquire(8));
        state.save_error = Some("disk full".into());
        state.startup = Startup::new(Ok("test".into()), Box::new(UnreadableKey));
        state.tray_failed = true;
        let rt = runtime(state);
        for (key, expected) in [
            ("notice-0", "Could not prevent sleep (Windows error 8)."),
            (
                "notice-1",
                "Settings apply now but could not be saved: disk full",
            ),
            (
                "notice-2",
                "Could not read the startup setting (Windows error 5).",
            ),
            (
                "notice-3",
                "The notification area icon is unavailable. Use the taskbar button to reopen this window.",
            ),
            (
                "notice-4",
                "Appear active isn't working right now. Chat apps may show you as away.",
            ),
        ] {
            assert_eq!(text_of(&rt, key).as_deref(), Some(expected));
        }
    }

    #[test]
    fn every_notice_has_its_text() {
        let texts = Language::English.texts();
        for (notice, expected) in [
            (Notice::Blocked, texts.startup_blocked.to_owned()),
            (Notice::OtherCopy, texts.startup_other.to_owned()),
            (Notice::TooLong, texts.startup_too_long.to_owned()),
            (Notice::BadPath, texts.startup_bad_path.to_owned()),
            (Notice::ReadFailed(5), fill(texts.startup_read_failed, 5)),
            (Notice::WriteFailed(5), fill(texts.startup_write_failed, 5)),
        ] {
            assert_eq!(ui::startup_text(texts, notice), expected);
        }
        for (notice, expected) in [
            (
                settings::Notice::Unreadable("in use".into()),
                fill(texts.settings_unreadable, "in use"),
            ),
            (settings::Notice::Damaged, texts.settings_damaged.to_owned()),
            (
                settings::Notice::Temporary,
                texts.settings_temporary.to_owned(),
            ),
        ] {
            assert_eq!(ui::settings_text(texts, &notice), expected);
        }
        assert_eq!(
            ui::problem_text(texts, Problem::Source(5)),
            fill(texts.error_source, 5)
        );
    }

    #[test]
    fn poll_refreshes_every_two_seconds() {
        // Polls like the real app, still with simulated parts.
        let mut rt = runtime(State {
            native: true,
            ..State::new()
        });
        rt.poll = Some(poll);
        rt.frame(0.0);
        rt.state.controller.source = PowerSource::Unknown;
        rt.frame(1.0);
        assert_eq!(rt.state.controller.source, PowerSource::Unknown);
        rt.frame(1.5);
        assert_eq!(rt.state.controller.source, PowerSource::Ac);
    }

    /// Bottom edge of the scrolled content, and of the area that shows it.
    fn content_and_viewport(rt: &Runtime<State>) -> (f32, f32) {
        let bottom = |key: &str| {
            let ([_, y, _, height], _) = rt.presented(key).expect("element is drawn");
            y + height
        };
        (bottom("content"), bottom("scroll"))
    }

    #[test]
    fn content_fits_without_scrolling() {
        for scale in [1.0, 1.5, 2.0] {
            for (source, enabled, display) in [
                (PowerSource::Ac, true, false),
                (PowerSource::Ac, true, true),
                (PowerSource::Battery, true, false),
                (PowerSource::Ac, false, false),
                (PowerSource::Unknown, true, false),
                (PowerSource::LowBattery, false, false),
            ] {
                for appear_active in [false, true] {
                    let mut state = preview(source, enabled, display);
                    state.set_appear_active(appear_active);
                    let rt = runtime_sized(state, SIZE, scale);
                    let (content, viewport) = content_and_viewport(&rt);
                    assert!(
                        content <= viewport + 0.5,
                        "content ends at {content}, viewport at {viewport}, scale {scale}"
                    );
                }
            }
        }
        // The same measure does see an overflow in the smallest window.
        let (content, viewport) = content_and_viewport(&runtime_sized(State::new(), MIN_SIZE, 1.0));
        assert!(content > viewport);
    }

    #[test]
    fn window_height_fits_display() {
        for (display_pixels, scale, expected) in [
            (1080, 1.0, None),
            (1080, 1.25, None),
            (864, 1.0, None),
            (863, 1.0, Some(791.0)),
            (1080, 1.5, Some(648.0)),
            (1440, 2.0, Some(648.0)),
            (768, 2.0, Some(MIN_SIZE.1)),
        ] {
            assert_eq!(
                fitted_height(display_pixels, scale),
                expected,
                "{display_pixels} pixels at {scale}"
            );
        }
    }
}
