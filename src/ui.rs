//! The settings window. Every text comes from the language's `Texts`.

use rune::tok::{TextStyle, motion};
use rune::{Color, Cx, El, Shape, Tx, canvas, col, el, row, text};

use crate::State;
use crate::controller::{Problem, Status};
use crate::power::PowerSource;
use crate::settings;
use crate::startup::Notice;
use crate::text::{Texts, fill};
use crate::update::{Phase, Version};

pub(crate) fn status_text(texts: &Texts, status: Status) -> &'static str {
    match status {
        Status::Off => texts.status_off,
        Status::Failed => texts.status_failed,
        Status::Active => texts.status_active,
        Status::NeedsPower => texts.status_needs_power,
        Status::Locked => texts.status_locked,
        Status::LockUnknown => texts.status_lock_unknown,
        Status::Battery => texts.status_battery,
        Status::Unknown => texts.status_unknown,
    }
}

/// The charge only matters to Appear active.
pub(crate) fn source_text(texts: &Texts, source: PowerSource, appear_active: bool) -> &'static str {
    match source {
        PowerSource::Ac => texts.source_ac,
        PowerSource::LowBattery if appear_active => texts.source_low,
        PowerSource::UncertainBattery if appear_active => texts.source_uncertain,
        PowerSource::Battery | PowerSource::LowBattery | PowerSource::UncertainBattery => {
            texts.source_battery
        }
        PowerSource::Unknown => texts.source_unknown,
    }
}

/// What the update box says below its title.
pub(crate) fn update_text(texts: &Texts, phase: Phase, installed: bool) -> String {
    match phase {
        Phase::Idle => {
            let current = fill(texts.update_current, Version::current());
            if installed {
                current
            } else {
                format!("{current} {}", texts.update_portable)
            }
        }
        Phase::Confirming => texts.update_confirm.into(),
        Phase::Downloading => texts.update_downloading.into(),
        Phase::Starting => texts.update_starting.into(),
        Phase::Failed => texts.update_failed.into(),
        Phase::Rejected => texts.update_rejected.into(),
    }
}

/// The names of the update box's two buttons, where there are any.
pub(crate) fn update_buttons(
    texts: &Texts,
    phase: Phase,
    installed: bool,
) -> (Option<&'static str>, Option<&'static str>) {
    match phase {
        Phase::Idle if installed => (Some(texts.update_button), None),
        Phase::Idle => (Some(texts.update_page), None),
        Phase::Confirming => (Some(texts.update_start), Some(texts.cancel)),
        Phase::Downloading => (None, Some(texts.cancel)),
        Phase::Starting => (None, None),
        Phase::Failed | Phase::Rejected => (Some(texts.update_page), Some(texts.update_retry)),
    }
}

pub(crate) fn problem_text(texts: &Texts, problem: Problem) -> String {
    match problem {
        Problem::Source(code) => fill(texts.error_source, code),
        Problem::Acquire(code) => fill(texts.error_acquire, code),
    }
}

pub(crate) fn startup_text(texts: &Texts, notice: Notice) -> String {
    match notice {
        Notice::Blocked => texts.startup_blocked.into(),
        Notice::OtherCopy => texts.startup_other.into(),
        Notice::ReadFailed(code) => fill(texts.startup_read_failed, code),
        Notice::WriteFailed(code) => fill(texts.startup_write_failed, code),
        Notice::TooLong => texts.startup_too_long.into(),
        Notice::BadPath => texts.startup_bad_path.into(),
    }
}

pub(crate) fn settings_text(texts: &Texts, notice: &settings::Notice) -> String {
    match notice {
        settings::Notice::Unreadable(why) => fill(texts.settings_unreadable, why),
        settings::Notice::Damaged => texts.settings_damaged.into(),
        settings::Notice::Temporary => texts.settings_temporary.into(),
    }
}

fn color(hex: &str) -> Color {
    rune::color::hex(hex).expect("valid palette color")
}

fn label(value: impl Into<String>, size: f32, weight: f32, ink: Color) -> El {
    text(value).font(TextStyle::new(size, weight)).color(ink)
}

fn switch(
    key: &'static str,
    name: &'static str,
    info: &'static str,
    on: bool,
    ink: Color,
    accent: Color,
    action: fn(&mut State),
) -> El {
    el().key(key)
        .role("switch")
        .label_static(name)
        .description_static(info)
        .checked(on)
        .focusable(true)
        .size(38.0, 22.0)
        .radius(11.0)
        .fill(if on { accent } else { ink.alpha(0.18) })
        .motion(motion::SNAPPY)
        .cursor(rune::Cursor::Pointer)
        .on_press(action)
        .child(
            el().key(format!("{key}-knob"))
                .size(18.0, 18.0)
                .radius(9.0)
                .fill(Color::WHITE)
                .shadow(1.0, 2.0, Color::BLACK.alpha(0.18))
                .absolute(if on { 18.0 } else { 2.0 }, 2.0),
        )
}

#[derive(Clone, Copy)]
enum Icon {
    Power,
    Display,
    Activity,
    Startup,
    Taskbar,
    Updates,
}

fn setting_icon(icon: Icon, ink: Color) -> El {
    let shape = match icon {
        // A power plug.
        Icon::Power => Shape::new()
            .stroke(vec![[7.0, 2.0], [7.0, 7.0]], 1.6, ink)
            .stroke(vec![[13.0, 2.0], [13.0, 7.0]], 1.6, ink)
            .stroke(
                vec![
                    [5.0, 7.0],
                    [15.0, 7.0],
                    [15.0, 10.0],
                    [12.0, 13.0],
                    [8.0, 13.0],
                    [5.0, 10.0],
                    [5.0, 7.0],
                ],
                1.6,
                ink,
            )
            .stroke(vec![[10.0, 13.0], [10.0, 18.0]], 1.6, ink),
        Icon::Display => Shape::new()
            .stroke(
                vec![
                    [2.0, 3.0],
                    [18.0, 3.0],
                    [18.0, 14.0],
                    [2.0, 14.0],
                    [2.0, 3.0],
                ],
                1.5,
                ink,
            )
            .stroke(vec![[10.0, 14.0], [10.0, 18.0]], 1.5, ink)
            .stroke(vec![[6.0, 18.0], [14.0, 18.0]], 1.5, ink),
        // A check mark in a circle, as chat apps show someone available.
        Icon::Activity => {
            let circle = (0..=36)
                .map(|step| {
                    let angle = (step as f32 * 10.0).to_radians();
                    [10.0 + 7.5 * angle.cos(), 10.0 + 7.5 * angle.sin()]
                })
                .collect::<Vec<_>>();
            Shape::new().stroke(circle, 1.5, ink).stroke(
                vec![[6.5, 10.5], [9.0, 13.0], [13.5, 7.5]],
                1.5,
                ink,
            )
        }
        // The power-on symbol: a circle open at the top, and a line through the gap.
        Icon::Startup => {
            let ring = (0..=28)
                .map(|step| {
                    let angle = (step as f32 * 10.0 - 50.0).to_radians();
                    [10.0 + 7.0 * angle.cos(), 11.0 + 7.0 * angle.sin()]
                })
                .collect::<Vec<_>>();
            Shape::new()
                .stroke(ring, 1.5, ink)
                .stroke(vec![[10.0, 2.0], [10.0, 10.0]], 1.5, ink)
        }
        // A window with its button at the bottom.
        Icon::Taskbar => Shape::new()
            .stroke(
                vec![
                    [2.0, 4.0],
                    [18.0, 4.0],
                    [18.0, 17.0],
                    [2.0, 17.0],
                    [2.0, 4.0],
                ],
                1.5,
                ink,
            )
            .stroke(vec![[6.0, 13.0], [14.0, 13.0]], 3.0, ink),
        // An arrow down to a line: a download.
        Icon::Updates => Shape::new()
            .stroke(vec![[10.0, 2.5], [10.0, 13.0]], 1.5, ink)
            .stroke(vec![[6.0, 9.0], [10.0, 13.0], [14.0, 9.0]], 1.5, ink)
            .stroke(vec![[3.5, 17.0], [16.5, 17.0]], 1.5, ink),
    };
    el().size(30.0, 30.0)
        .radius(8.0)
        .continuous_corners()
        .fill(ink.alpha(0.06))
        .center()
        .a11y_hidden()
        .child(canvas(shape).size(20.0, 20.0))
}

fn setting(
    icon: Icon,
    title: &'static str,
    description: &'static str,
    control: El,
    ink: Color,
) -> El {
    row()
        .w_full()
        .padding(14.0)
        .gap(12.0)
        .center_y()
        .child(setting_icon(icon, ink.alpha(0.72)))
        .child(
            col()
                .grow(1.0)
                .gap(3.0)
                .child(label(title, 13.0, 500.0, ink))
                .child(label(description, 11.0, 400.0, ink.alpha(0.58)).wrap()),
        )
        .child(control)
}

/// `name` is what a screen reader says.
fn button(
    key: &'static str,
    title: &'static str,
    name: &'static str,
    ink: Color,
    action: fn(&mut State, &mut Tx),
) -> El {
    row()
        .key(key)
        .role("button")
        .label_static(name)
        .focusable(true)
        .h(28.0)
        .px(19.0)
        .radius(14.0)
        .continuous_corners()
        .center()
        .fill(ink.alpha(0.08))
        .border(0.5, ink.alpha(0.08))
        .hover(ink.alpha(0.08))
        .cursor(rune::Cursor::Pointer)
        .on_press_tx(action)
        .child(label(title, 12.0, 500.0, ink))
}

/// Offers a newer version. News, not a problem, so it has no warning color.
fn update_box(s: &State, version: Version, fill_color: Color, ink: Color) -> El {
    let texts = s.texts();
    let (phase, installed) = (s.updater.phase(), s.updater.installed);
    let title = fill(texts.update_title, version);
    let info = update_text(texts, phase, installed);
    let mut content = col()
        .key("update")
        .w_full()
        .padding(14.0)
        .gap(6.0)
        .radius(12.0)
        .continuous_corners()
        .fill(fill_color)
        .border(0.5, ink.alpha(0.09))
        .child(
            label(title, 13.0, 500.0, ink)
                .key("update-title")
                .live_region(rune::LiveRegion::Polite)
                .wrap(),
        )
        .child(
            label(info, 11.0, 400.0, ink.alpha(0.58))
                .key("update-info")
                .live_region(rune::LiveRegion::Polite)
                .wrap(),
        );
    let (first, second) = update_buttons(texts, phase, installed);
    if first.is_some() || second.is_some() {
        let mut buttons = row().w_full().gap(8.0).pt(4.0).justify_end();
        if let Some(name) = first {
            let action = State::press_update;
            buttons = buttons.child(button("update-primary", name, name, ink, action));
        }
        if let Some(name) = second {
            let action = State::press_update_second;
            buttons = buttons.child(button("update-secondary", name, name, ink, action));
        }
        content = content.child(buttons);
    }
    content
}

pub(crate) fn view(s: &State, cx: &mut Cx<State>) -> El {
    let texts = s.texts();
    let dark = cx.system_dark();
    let ink = color(if dark { "#F5F5F7" } else { "#1D1D1F" });
    let bg = color(if dark { "#29292C" } else { "#F1F1F3" });
    let muted = ink.alpha(0.58);
    let accent = cx.accent();
    let c = &s.controller;
    let status_ink = if c.active() {
        color(if dark { "#62D887" } else { "#248342" })
    } else {
        muted
    };
    let divider = || el().w_full().h(0.5).fill(ink.alpha(0.1));
    let option = |icon: Icon,
                  key: &'static str,
                  title: &'static str,
                  info: &'static str,
                  on: bool,
                  action: fn(&mut State)| {
        let control = switch(key, title, info, on, ink, accent, action);
        setting(icon, title, info, control, ink)
    };
    let panel = Color::WHITE.alpha(if dark { 0.055 } else { 0.48 });
    let settings = col()
        .w_full()
        .radius(12.0)
        .continuous_corners()
        .fill(panel)
        .border(0.5, ink.alpha(0.09))
        .child(option(
            Icon::Power,
            "enable-switch",
            texts.enabled_title,
            texts.enabled_info,
            c.enabled,
            State::toggle_enabled,
        ))
        .child(divider())
        .child(option(
            Icon::Display,
            "display-switch",
            texts.display_title,
            texts.display_info,
            c.display,
            State::toggle_display,
        ))
        .child(divider())
        .child(option(
            Icon::Activity,
            "active-switch",
            texts.active_title,
            texts.active_info,
            s.settings.appear_active,
            State::toggle_appear_active,
        ))
        .child(divider())
        .child(option(
            Icon::Startup,
            "startup-switch",
            texts.startup_title,
            texts.startup_info,
            s.startup.on(),
            State::toggle_startup,
        ))
        .child(divider())
        .child(option(
            Icon::Taskbar,
            "taskbar-switch",
            texts.taskbar_title,
            texts.taskbar_info,
            s.settings.show_in_taskbar,
            State::toggle_show_in_taskbar,
        ))
        .child(divider())
        .child(option(
            Icon::Updates,
            "updates-switch",
            texts.updates_title,
            texts.updates_info,
            s.settings.check_updates,
            State::toggle_check_updates,
        ));
    // The name is written right below, so the icon has nothing to add for a
    // screen reader.
    let icon = el().key("app-icon").size(86.0, 86.0).a11y_hidden();
    let icon = match &s.icon {
        Some(image) => icon.pixels(image.pixels()),
        None => icon,
    };
    let status = row()
        .center_y()
        .gap(6.0)
        .child(el().size(6.0, 6.0).radius(3.0).fill(status_ink))
        .child(label(s.status_text(), 12.0, 500.0, status_ink).key("status-label"));
    let source = source_text(texts, c.source, s.settings.appear_active);
    let header = col()
        .w_full()
        .center()
        .gap(8.0)
        .child(icon)
        .child(label(texts.app_name, 22.0, 650.0, ink))
        .child(status)
        .child(label(source, 11.0, 400.0, muted));
    let (note_title, note_info) = if s.settings.appear_active {
        (texts.note_active_title, texts.note_active_info)
    } else {
        (texts.note_title, texts.note_info)
    };
    let note = col()
        .w_full()
        .gap(4.0)
        .px(5.0)
        .child(label(note_title, 11.0, 500.0, ink.alpha(0.72)))
        .child(label(note_info, 11.0, 400.0, muted).wrap());
    let mut body = col().key("content").w_full().gap(18.0).child(header);
    if let Some(version) = s.updater.offer(&s.settings) {
        body = body.child(update_box(s, version, panel, ink));
    }
    body = body.child(settings).child(note);
    let warning = color(if dark { "#FFB69A" } else { "#A13F26" });
    for (index, notice) in s.notices().into_iter().enumerate() {
        body = body.child(
            label(notice, 11.0, 500.0, warning)
                .key(format!("notice-{index}"))
                .live_region(rune::LiveRegion::Polite)
                .wrap(),
        );
    }
    let title = row()
        .w_full()
        .h(crate::TITLEBAR_HEIGHT)
        .center()
        .window_drag()
        .child(label(texts.app_name, 13.0, 600.0, ink.alpha(0.75)));
    let close = |_: &mut State, tx: &mut Tx| tx.close_window();
    let done = button("hide-window", texts.done, texts.done_label, ink, close);
    let footer = row()
        .w_full()
        .px(24.0)
        .py(16.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(label(texts.footer, 11.0, 400.0, muted))
        .child(done);
    col()
        .key("window")
        .w_full()
        .h_full()
        .fill(bg)
        .child(title)
        .child(
            col()
                .key("scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(body.px(24.0).pt(6.0).pb(18.0)),
        )
        .child(footer)
}
