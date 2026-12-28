//! The settings window. Every text comes from the language's `Texts`.

use rune::tok::{TextStyle, motion};
use rune::{Color, Cx, El, Shape, canvas, col, el, row, text};

use crate::State;
use crate::controller::{Problem, Status};
use crate::power::PowerSource;
use crate::settings;
use crate::startup::Notice;
use crate::text::{Texts, fill};

pub(crate) fn status_text(texts: &Texts, status: Status) -> &'static str {
    match status {
        Status::Off => texts.status_off,
        Status::Failed => texts.status_failed,
        Status::Active => texts.status_active,
        Status::Battery => texts.status_battery,
        Status::Unknown => texts.status_unknown,
    }
}

fn source_text(texts: &Texts, source: PowerSource) -> &'static str {
    match source {
        PowerSource::Ac => texts.source_ac,
        PowerSource::Battery => texts.source_battery,
        PowerSource::Unknown => texts.source_unknown,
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
    let settings = col()
        .w_full()
        .radius(12.0)
        .continuous_corners()
        .fill(Color::WHITE.alpha(if dark { 0.055 } else { 0.48 }))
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
        .child(label(status_text(texts, c.status()), 12.0, 500.0, status_ink).key("status-label"));
    let header = col()
        .w_full()
        .center()
        .gap(8.0)
        .child(icon)
        .child(label(texts.app_name, 22.0, 650.0, ink))
        .child(status)
        .child(label(source_text(texts, c.source), 11.0, 400.0, muted));
    let note = col()
        .w_full()
        .gap(4.0)
        .px(5.0)
        .child(label(texts.note_title, 11.0, 500.0, ink.alpha(0.72)))
        .child(label(texts.note_info, 11.0, 400.0, muted).wrap());
    let mut body = col()
        .key("content")
        .w_full()
        .gap(18.0)
        .child(header)
        .child(settings)
        .child(note);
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
    let done = row()
        .key("hide-window")
        .role("button")
        .label_static(texts.done_label)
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
        .on_press_tx(|_: &mut State, tx| tx.close_window())
        .child(label(texts.done, 12.0, 500.0, ink));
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
