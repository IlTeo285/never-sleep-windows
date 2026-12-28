//! The notification area icon, its menu, and changes of the power source.
//!
//! A thread of its own owns a hidden window, the icons, and the menu. It never
//! touches the app's state: it only reports `TrayEvent`s and shows the last
//! `TrayView`. The window is top level, because message-only windows don't hear
//! `TaskbarCreated` or power broadcasts.
//!
//! The view the app wants and whether the shell shows it are kept apart. The app
//! repeats its view at every refresh, and until the shell has taken it each
//! repetition tries again, so no lost message or failed call leaves a wrong icon.
//!
//! Based on Rune's `tray/win32.rs` (MIT, Anomaly).

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WAIT_TIMEOUT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETFOCUS,
    NIM_SETVERSION, NIN_SELECT, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CREATESTRUCTW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetForegroundWindow,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HICON, KillTimer, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PBT_APMPOWERSTATUSCHANGE, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_MENUDROPALIGNMENT,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE,
    WM_CONTEXTMENU, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY, WM_NULL, WM_POWERBROADCAST, WM_TIMER,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::startup::wide;
use crate::text::{Texts, fill};

/// From the icon, about the pointer or the keyboard.
const CALLBACK: u32 = WM_APP + 1;
/// The view changed.
const UPDATE: u32 = WM_APP + 2;
/// The `Tray` was dropped.
const STOP: u32 = WM_APP + 3;
/// `NIN_KEYSELECT` in shellapi.h: the icon was chosen with the keyboard.
const KEY_SELECT: u32 = NIN_SELECT + 1;

const ICON_ID: u32 = 1;
const RETRY_TIMER: usize = 1;
/// The taskbar may not be ready yet right after sign-in.
const RETRIES: u32 = 10;
const RETRY_MILLISECONDS: u32 = 1000;

/// How long the app waits for the tray thread's window.
const START_LIMIT: Duration = Duration::from_secs(5);
/// How long the shell may not show the wanted view before the icon counts as
/// missing. Longer than all retries together, which normally report first.
const PATIENCE: Duration = Duration::from_secs(15);

/// The options carry the value the user chose. The menu may show an older state
/// than the app has, and a toggle would then do the opposite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    SetEnabled(bool),
    SetDisplay(bool),
    SetAppearActive(bool),
    SetStartup(bool),
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Action(Action),
    /// The PC may have changed its power source.
    PowerChanged,
    /// Whether the icon is there, after adding it or giving up.
    Icon(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub enum MenuEntry {
    /// Text that cannot be chosen.
    Label(String),
    Item {
        action: Action,
        text: String,
        checked: bool,
    },
    Separator,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrayView {
    pub tooltip: String,
    pub active: bool,
    pub menu: Vec<MenuEntry>,
}

pub fn build_view(
    texts: &Texts,
    status: &str,
    active: bool,
    enabled: bool,
    display: bool,
    appear_active: bool,
    startup: bool,
) -> TrayView {
    let item = |action, text: &str, checked| MenuEntry::Item {
        action,
        text: text.to_owned(),
        checked,
    };
    TrayView {
        tooltip: fill(texts.tooltip, status),
        active,
        menu: vec![
            MenuEntry::Label(status.to_owned()),
            MenuEntry::Separator,
            item(Action::Open, texts.menu_open, false),
            MenuEntry::Separator,
            item(Action::SetEnabled(!enabled), texts.enabled_title, enabled),
            item(Action::SetDisplay(!display), texts.display_title, display),
            item(
                Action::SetAppearActive(!appear_active),
                texts.active_title,
                appear_active,
            ),
            item(Action::SetStartup(!startup), texts.startup_title, startup),
            MenuEntry::Separator,
            item(Action::Quit, texts.menu_quit, false),
        ],
    }
}

/// How far the wanted view got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The shell shows it.
    Applied,
    Pending,
    /// Pending for too long: the icon is missing or wrong.
    Overdue,
}

/// What the app and the tray thread share.
struct Shared {
    /// What the app wants to show.
    view: TrayView,
    /// Whether the shell shows it.
    applied: bool,
    pending_since: Option<Instant>,
}

impl Shared {
    fn new(view: TrayView) -> Self {
        Self {
            view,
            applied: false,
            pending_since: None,
        }
    }

    fn want(&mut self, view: TrayView, now: Instant) -> Delivery {
        if self.view != view {
            self.view = view;
            self.applied = false;
        }
        if self.applied {
            return Delivery::Applied;
        }
        let since = *self.pending_since.get_or_insert(now);
        if now.duration_since(since) > PATIENCE {
            Delivery::Overdue
        } else {
            Delivery::Pending
        }
    }

    /// Notes how showing `sent` ended. The app may want another view by now.
    fn finish(&mut self, sent: &TrayView, done: bool) {
        self.applied = done && self.view == *sent;
        if self.applied {
            self.pending_since = None;
        }
    }
}

/// Stores the view and wakes the tray thread with `post` if the shell doesn't
/// show it yet. A failed `post` needs no care: the next call repeats it.
fn deliver(shared: &Mutex<Shared>, view: TrayView, now: Instant, post: impl FnOnce()) -> Delivery {
    let delivery = lock(shared).want(view, now);
    if delivery != Delivery::Applied {
        post();
    }
    delivery
}

/// A sun while protection is active, an empty ring otherwise: the shapes differ,
/// not only the colors, and a dark edge keeps both readable on a light taskbar.
/// Straight alpha, `size` pixels square.
pub fn icon_rgba(active: bool, size: u32) -> Vec<u8> {
    /// Samples per pixel side, for smooth edges.
    const SAMPLES: u32 = 4;
    const EDGE: [u8; 3] = [0x20, 0x20, 0x20];
    let fill = if active {
        [0xFF, 0xA0, 0x00]
    } else {
        [0x9A, 0x9A, 0x9A]
    };
    let center = size as f32 / 2.0;
    let edge = (size as f32 / 16.0).max(1.0);
    let offset =
        |pixel: u32, sample: u32| pixel as f32 + (sample as f32 + 0.5) / SAMPLES as f32 - center;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0_u32; 3];
            let mut covered = 0_u32;
            for sample in 0..SAMPLES * SAMPLES {
                let distance = shape_distance(
                    active,
                    center - edge,
                    offset(x, sample % SAMPLES),
                    offset(y, sample / SAMPLES),
                );
                let color = if distance <= 0.0 {
                    fill
                } else if distance <= edge {
                    EDGE
                } else {
                    continue;
                };
                covered += 1;
                for (total, channel) in sum.iter_mut().zip(color) {
                    *total += u32::from(channel);
                }
            }
            rgba.extend(sum.map(|total| (total / covered.max(1)) as u8));
            rgba.push((covered * 255 / (SAMPLES * SAMPLES)) as u8);
        }
    }
    rgba
}

/// Distance from a point, relative to the center, to the edge of the shape that
/// reaches `radius`. Negative inside.
fn shape_distance(active: bool, radius: f32, x: f32, y: f32) -> f32 {
    use std::f32::consts::FRAC_PI_4;

    let from_center = x.hypot(y);
    if !active {
        let half_width = radius * 0.17;
        return (from_center - (radius - half_width)).abs() - half_width;
    }
    let disc = from_center - radius * 0.52;
    // Eight equal rays, so measure from the nearest one as if it lay on the axis.
    let turn = y.atan2(x).rem_euclid(FRAC_PI_4);
    let angle = turn.min(FRAC_PI_4 - turn);
    let (along, across) = (from_center * angle.cos(), from_center * angle.sin());
    let half_width = radius * 0.1;
    let nearest = along.clamp(radius * 0.8, radius - half_width);
    disc.min((along - nearest).hypot(across) - half_width)
}

/// The tray window of this process, or zero. `remove_icon` needs nothing else.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Takes the icon away, from any thread: Windows finds it by window and id. Does
/// nothing if there is none. Rune's fast exit runs no destructors, so without
/// this the icon would stay until the pointer passes over it.
pub fn remove_icon() {
    let window = WINDOW.swap(0, Ordering::SeqCst);
    if window != 0 {
        // SAFETY: the data is initialized; a missing icon only fails the call.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(window as HWND)) };
    }
}

/// The icon, shown until dropped.
pub struct Tray {
    window: isize,
    shared: Arc<Mutex<Shared>>,
}

impl Tray {
    /// Returns once the tray thread has its window; `TrayEvent::Icon` then tells
    /// whether the icon could be added. `on_event` runs on the tray thread and
    /// must not wait for the UI thread.
    pub fn new(view: TrayView, on_event: impl Fn(TrayEvent) + Send + 'static) -> Result<Self, u32> {
        let shared = Arc::new(Mutex::new(Shared::new(view)));
        let own = shared.clone();
        // Without a buffer the thread learns whether its window was taken: if
        // this gave up on it, the thread takes the window away again.
        let (ready, created) = mpsc::sync_channel(0);
        std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || run(own, Box::new(on_event), &ready))
            .map_err(|error| error.raw_os_error().unwrap_or_default() as u32)?;
        let window = created
            .recv_timeout(START_LIMIT)
            .unwrap_or(Err(WAIT_TIMEOUT))?;
        Ok(Self { window, shared })
    }

    /// Call this regularly, also with the same view: that is what repeats a
    /// failed change.
    pub fn update(&self, view: TrayView) -> Delivery {
        deliver(&self.shared, view, Instant::now(), || self.post(UPDATE))
    }

    fn post(&self, message: u32) {
        // SAFETY: passes no pointers; if the window is gone the call only fails.
        unsafe { PostMessageW(self.window as HWND, message, 0, 0) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.post(STOP);
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Call immediately after the failure: any other API may replace the code.
fn last_error() -> u32 {
    // SAFETY: only reads this thread's last error code.
    unsafe { GetLastError() }
}

struct Icon(HICON);

impl Icon {
    fn new(active: bool, size: u32) -> Result<Self, u32> {
        let mut bgra = icon_rgba(active, size);
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        // One bit per pixel in 16-bit rows. Windows uses the alpha instead.
        let mask = vec![0_u8; (size.div_ceil(16) * 2 * size) as usize];
        // SAFETY: both buffers have the size this format needs, and Windows
        // copies them during the call.
        let icon = unsafe {
            CreateIcon(
                ptr::null_mut(),
                size as i32,
                size as i32,
                1,
                32,
                mask.as_ptr(),
                bgra.as_ptr(),
            )
        };
        if icon.is_null() {
            return Err(last_error());
        }
        Ok(Self(icon))
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: this value uniquely owns the icon.
        unsafe { DestroyIcon(self.0) };
    }
}

/// The shell calls that can fail and be repeated.
trait Shell {
    fn add(&self, window: HWND, view: &TrayView) -> bool;
    fn change(&self, window: HWND, view: &TrayView) -> bool;
    /// Starts or stops the timer that sends `WM_TIMER`.
    fn set_timer(&self, window: HWND, on: bool) -> bool;
}

struct WindowsShell {
    /// Inactive, active.
    icons: [Icon; 2],
}

impl WindowsShell {
    fn notify(&self, window: HWND, message: NOTIFY_ICON_MESSAGE, view: &TrayView) -> bool {
        let mut data = icon_data(window);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = CALLBACK;
        data.hIcon = self.icons[usize::from(view.active)].0;
        // The last unit stays zero.
        let room = data.szTip.len() - 1;
        for (slot, unit) in data.szTip[..room]
            .iter_mut()
            .zip(view.tooltip.encode_utf16())
        {
            *slot = unit;
        }
        // SAFETY: the data is initialized and its icon is alive.
        unsafe { Shell_NotifyIconW(message, &data) != 0 }
    }
}

impl Shell for WindowsShell {
    fn add(&self, window: HWND, view: &TrayView) -> bool {
        // After `remove_icon` the app is quitting: an icon would stay behind.
        // After a timeout Windows may have added the icon and still report a
        // failure; then only changing it works.
        WINDOW.load(Ordering::SeqCst) == window as isize
            && (self.notify(window, NIM_ADD, view) || self.notify(window, NIM_MODIFY, view))
            && use_current_messages(window)
    }

    fn change(&self, window: HWND, view: &TrayView) -> bool {
        self.notify(window, NIM_MODIFY, view)
    }

    fn set_timer(&self, window: HWND, on: bool) -> bool {
        // SAFETY: a timer of this thread's window, without a callback. Stopping
        // a missing one only fails.
        unsafe {
            if on {
                SetTimer(window, RETRY_TIMER, RETRY_MILLISECONDS, None) != 0
            } else {
                KillTimer(window, RETRY_TIMER) != 0
            }
        }
    }
}

/// What the window procedure works with. Only the tray thread uses it, always
/// through a shared reference: a menu runs a message loop of its own, so the
/// procedure can run again inside itself.
struct Context {
    shared: Arc<Mutex<Shared>>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
    shell: Box<dyn Shell>,
    /// Sent to every top-level window when Explorer makes a new taskbar.
    taskbar_created: u32,
    /// How often the timer was set to add the icon again. Zero without a timer.
    retries: Cell<u32>,
    menu_open: Cell<bool>,
}

/// The tray thread, from its window's creation to its end.
fn run(
    shared: Arc<Mutex<Shared>>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
    ready: &mpsc::SyncSender<Result<isize, u32>>,
) {
    let created = Context::new(shared, on_event).and_then(|context| {
        let context = Box::new(context);
        create_window(&context).map(|window| (context, window))
    });
    // The context outlives the loop, and so the window that points to it.
    let (context, window) = match created {
        Ok(created) => created,
        Err(code) => {
            ready.send(Err(code)).ok();
            return;
        }
    };
    if ready.send(Ok(window as isize)).is_err() {
        // `Tray::new` already gave up, and nobody would ever use this window.
        // SAFETY: this thread owns the window.
        unsafe { DestroyWindow(window) };
        return;
    }
    WINDOW.store(window as isize, Ordering::SeqCst);
    context.add(window);
    // SAFETY: MSG is plain data, for which zero is valid, and outlives each call.
    unsafe {
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

impl Context {
    fn new(
        shared: Arc<Mutex<Shared>>,
        on_event: Box<dyn Fn(TrayEvent) + Send>,
    ) -> Result<Self, u32> {
        // SAFETY: takes and returns plain numbers.
        let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
        let size = size.max(16) as u32;
        // SAFETY: the name is NUL-terminated and outlives the call.
        let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        Ok(Self {
            shared,
            on_event,
            shell: Box::new(WindowsShell {
                icons: [Icon::new(false, size)?, Icon::new(true, size)?],
            }),
            taskbar_created,
            retries: Cell::new(0),
            menu_open: Cell::new(false),
        })
    }

    /// Never call this with the view locked. A panic must not cross into
    /// Windows, which called the window procedure.
    fn emit(&self, event: TrayEvent) {
        catch_unwind(AssertUnwindSafe(|| (self.on_event)(event))).ok();
    }

    /// Adds the icon, now or on a later timer, and reports how it ended.
    fn add(&self, window: HWND) {
        let added = self.show(|view| self.shell.add(window, view));
        if !added && self.retries.get() < RETRIES && self.shell.set_timer(window, true) {
            self.retries.set(self.retries.get() + 1);
            return;
        }
        self.shell.set_timer(window, false);
        self.retries.set(0);
        self.emit(TrayEvent::Icon(added));
    }

    /// Changes the icon to match the view, or adds it again if that fails: the
    /// icon may be gone.
    fn change(&self, window: HWND) {
        // While the timer runs, it shows the latest view anyway.
        if self.retries.get() == 0 && !self.show(|view| self.shell.change(window, view)) {
            self.add(window);
        }
    }

    /// Hands a copy of the wanted view to `send`, with nothing locked, and notes
    /// the result.
    fn show(&self, send: impl FnOnce(&TrayView) -> bool) -> bool {
        let view = lock(&self.shared).view.clone();
        let done = send(&view);
        lock(&self.shared).finish(&view, done);
        done
    }

    fn show_menu(&self, window: HWND, x: i32, y: i32) {
        if self.menu_open.replace(true) {
            return;
        }
        // A copy, so that nothing is locked while the menu is open.
        let menu = lock(&self.shared).view.menu.clone();
        let action = pick(window, &menu, x, y);
        self.menu_open.set(false);
        if let Some(action) = action {
            self.emit(TrayEvent::Action(action));
        }
    }

    /// The answer to a message, or none to leave it to Windows.
    fn handle(&self, window: HWND, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match message {
            CALLBACK => match (l as u32) & 0xFFFF {
                NIN_SELECT | KEY_SELECT => self.emit(TrayEvent::Action(Action::Open)),
                WM_CONTEXTMENU => {
                    // Signed: a display can be left of or above the main one.
                    let (x, y) = (w as u16 as i16, (w >> 16) as u16 as i16);
                    self.show_menu(window, x.into(), y.into());
                }
                _ => {}
            },
            UPDATE => self.change(window),
            WM_TIMER => self.add(window),
            WM_POWERBROADCAST => {
                // `power::on_resume` hears about sleep, even without a tray.
                if w as u32 == PBT_APMPOWERSTATUSCHANGE {
                    self.emit(TrayEvent::PowerChanged);
                }
                return Some(1);
            }
            // Another program, such as taskkill, asks the app to end. Closing
            // only this window would leave the app running without its icon.
            WM_CLOSE => self.emit(TrayEvent::Action(Action::Quit)),
            // SAFETY: this thread owns the window.
            STOP => unsafe {
                DestroyWindow(window);
            },
            WM_DESTROY => {
                remove_icon();
                // SAFETY: ends this thread's own message loop.
                unsafe { PostQuitMessage(0) };
            }
            _ if message == self.taskbar_created => {
                self.retries.set(0);
                self.add(window);
            }
            _ => return None,
        }
        Some(0)
    }
}

/// An empty request about this process's icon.
fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    // SAFETY: plain data, for which zero is the documented empty value.
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = window;
    data.uID = ICON_ID;
    data
}

/// Asks for the messages `Context::handle` expects. Needed after every addition.
fn use_current_messages(window: HWND) -> bool {
    let mut data = icon_data(window);
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    // SAFETY: the data is initialized.
    unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) != 0 }
}

/// Shows the menu and waits for a choice.
fn pick(window: HWND, menu: &[MenuEntry], x: i32, y: i32) -> Option<Action> {
    // SAFETY: the menu is created, shown and destroyed here, on the window's
    // thread, and Windows copies each NUL-terminated text.
    let picked = unsafe {
        let popup = CreatePopupMenu();
        if popup.is_null() {
            return None;
        }
        for (index, entry) in menu.iter().enumerate() {
            let (flags, text) = match entry {
                MenuEntry::Label(text) => (MF_STRING | MF_GRAYED, text.as_str()),
                MenuEntry::Item { text, checked, .. } => {
                    let mark = if *checked { MF_CHECKED } else { MF_UNCHECKED };
                    (MF_STRING | mark, text.as_str())
                }
                MenuEntry::Separator => (MF_SEPARATOR, ""),
            };
            // A single `&` would underline the next letter.
            let text = wide(&text.replace('&', "&&"));
            AppendMenuW(popup, flags, index + 1, text.as_ptr());
        }
        let side = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 {
            TPM_RIGHTALIGN
        } else {
            TPM_LEFTALIGN
        };
        // Otherwise the menu would stay open when the user clicks elsewhere.
        SetForegroundWindow(window);
        let picked = TrackPopupMenu(
            popup,
            side | TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            x,
            y,
            0,
            window,
            ptr::null(),
        );
        // Keyboard users return to the icon, but a click on another window must
        // keep the focus it got.
        if picked == 0 && GetForegroundWindow() == window {
            Shell_NotifyIconW(NIM_SETFOCUS, &icon_data(window));
        }
        // Documented with TrackPopupMenu: lets the next menu open correctly.
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(popup);
        picked
    };
    let index = usize::try_from(picked).ok()?.checked_sub(1)?;
    match menu.get(index)? {
        MenuEntry::Item { action, .. } => Some(*action),
        MenuEntry::Label(_) | MenuEntry::Separator => None,
    }
}

/// Creates the hidden window on this thread. `context` must outlive it.
fn create_window(context: &Context) -> Result<HWND, u32> {
    let class = wide("NeverSleepTray");
    // SAFETY: zero is valid for the unused fields, the class name is
    // NUL-terminated and outlives both calls, and the caller keeps the context
    // alive as long as the window.
    unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let description = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&description) == 0 {
            let code = last_error();
            if code != ERROR_CLASS_ALREADY_EXISTS {
                return Err(code);
            }
        }
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::from_ref(context).cast(),
        );
        if window.is_null() {
            return Err(last_error());
        }
        Ok(window)
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Windows passes a valid CREATESTRUCTW with WM_NCCREATE. It carries
    // the context given to CreateWindowExW, which outlives the window and is
    // only used on this thread.
    let context = unsafe {
        if message == WM_NCCREATE {
            let create = &*(l as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let context = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Context;
        if message == WM_NCDESTROY {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        }
        context.as_ref()
    };
    context
        .and_then(|context| context.handle(window, message, w, l))
        // SAFETY: passes on exactly what Windows sent.
        .unwrap_or_else(|| unsafe { DefWindowProcW(window, message, w, l) })
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;
    use crate::text::Language;

    #[test]
    fn menu_order_text_and_checks() {
        let texts = Language::English.texts();
        let item = |action, text: &str, checked| MenuEntry::Item {
            action,
            text: text.to_owned(),
            checked,
        };
        for bits in 0..16 {
            let (enabled, display) = (bits & 1 != 0, bits & 2 != 0);
            let (appear_active, startup) = (bits & 4 != 0, bits & 8 != 0);
            let view = build_view(
                texts,
                texts.status_active,
                true,
                enabled,
                display,
                appear_active,
                startup,
            );
            assert_eq!(
                view.menu,
                [
                    MenuEntry::Label("Keeping your PC awake".into()),
                    MenuEntry::Separator,
                    item(Action::Open, "Show Never Sleep…", false),
                    MenuEntry::Separator,
                    item(Action::SetEnabled(!enabled), "Keep awake on power", enabled),
                    item(Action::SetDisplay(!display), "Keep display awake", display),
                    item(
                        Action::SetAppearActive(!appear_active),
                        "Appear active",
                        appear_active
                    ),
                    item(Action::SetStartup(!startup), "Start with Windows", startup),
                    MenuEntry::Separator,
                    item(Action::Quit, "Quit Never Sleep", false),
                ]
            );
        }
        for (status, active) in [(texts.status_active, true), (texts.status_battery, false)] {
            let view = build_view(texts, status, active, true, false, false, false);
            assert_eq!(view.active, active);
            assert_eq!(view.tooltip, format!("Never Sleep — {status}"));
            assert!(view.tooltip.encode_utf16().count() < 128, "fits the icon");
        }
    }

    #[test]
    fn icons_differ_in_shape() {
        for size in [16_u32, 20, 24, 32] {
            let (active, inactive) = (icon_rgba(true, size), icon_rgba(false, size));
            let pixels = (size * size) as usize;
            assert_eq!(active.len(), pixels * 4);
            assert_eq!(inactive.len(), pixels * 4);

            let pixel = |icon: &[u8], x: u32, y: u32| -> [u8; 4] {
                let start = ((y * size + x) * 4) as usize;
                icon[start..start + 4].try_into().unwrap()
            };
            let middle = size / 2;
            assert_eq!(pixel(&active, middle, middle), [0xFF, 0xA0, 0x00, 0xFF]);
            assert_eq!(pixel(&inactive, middle, middle)[3], 0, "the ring is empty");
            for icon in [&active, &inactive] {
                assert_eq!(pixel(icon, 0, 0)[3], 0, "transparent corners");
                assert!(
                    icon.as_chunks::<4>().0.contains(&[0x20, 0x20, 0x20, 0xFF]),
                    "a dark edge"
                );
            }
            // Alpha alone tells them apart, whatever the colors.
            let differing = active
                .as_chunks::<4>()
                .0
                .iter()
                .zip(inactive.as_chunks::<4>().0)
                .filter(|(a, b)| a[3].abs_diff(b[3]) > 128)
                .count();
            assert!(differing * 10 > pixels, "{differing} of {pixels} at {size}");
        }
    }

    fn view() -> TrayView {
        let texts = Language::English.texts();
        build_view(texts, texts.status_off, false, false, false, false, false)
    }

    fn active_view() -> TrayView {
        let texts = Language::English.texts();
        build_view(texts, texts.status_active, true, true, false, false, false)
    }

    /// A shell whose calls succeed or fail on request.
    #[derive(Default)]
    struct FakeState {
        works: bool,
        adds: u32,
        changes: u32,
        timer: bool,
        shown: Option<TrayView>,
    }

    #[derive(Clone, Default)]
    struct FakeShell(Rc<RefCell<FakeState>>);

    impl Shell for FakeShell {
        fn add(&self, _: HWND, view: &TrayView) -> bool {
            let mut state = self.0.borrow_mut();
            state.adds += 1;
            if state.works {
                state.shown = Some(view.clone());
            }
            state.works
        }

        fn change(&self, _: HWND, view: &TrayView) -> bool {
            let mut state = self.0.borrow_mut();
            state.changes += 1;
            if state.works {
                state.shown = Some(view.clone());
            }
            state.works
        }

        fn set_timer(&self, _: HWND, on: bool) -> bool {
            self.0.borrow_mut().timer = on;
            true
        }
    }

    /// Without a window or a real shell: the messages used here need neither.
    fn detached(on_event: impl Fn(TrayEvent) + Send + 'static) -> Context {
        with_shell(FakeShell::default(), on_event)
    }

    fn with_shell(shell: FakeShell, on_event: impl Fn(TrayEvent) + Send + 'static) -> Context {
        Context {
            shared: Arc::new(Mutex::new(Shared::new(view()))),
            on_event: Box::new(on_event),
            shell: Box::new(shell),
            taskbar_created: 0xC000,
            retries: Cell::new(0),
            menu_open: Cell::new(false),
        }
    }

    #[test]
    fn messages_become_events() {
        const SUSPEND: usize = 4;
        // `power::on_resume` handles it: twice would renew the request twice.
        const RESUME: usize = 18;
        let changed = PBT_APMPOWERSTATUSCHANGE as usize;
        // The upper half carries the icon's id.
        let select = ((ICON_ID << 16) | NIN_SELECT) as LPARAM;
        let key_select = ((ICON_ID << 16) | KEY_SELECT) as LPARAM;
        let open = TrayEvent::Action(Action::Open);
        for (message, w, l, answer, event) in [
            (
                WM_POWERBROADCAST,
                changed,
                0,
                Some(1),
                Some(TrayEvent::PowerChanged),
            ),
            (WM_POWERBROADCAST, RESUME, 0, Some(1), None),
            (WM_POWERBROADCAST, SUSPEND, 0, Some(1), None),
            (CALLBACK, 0, select, Some(0), Some(open)),
            (CALLBACK, 0, key_select, Some(0), Some(open)),
            (CALLBACK, 0, 0, Some(0), None),
            (
                WM_CLOSE,
                0,
                0,
                Some(0),
                Some(TrayEvent::Action(Action::Quit)),
            ),
            (WM_NULL, 0, 0, None, None),
        ] {
            let (sender, events) = mpsc::channel();
            let context = detached(move |event| sender.send(event).unwrap());
            assert_eq!(context.handle(ptr::null_mut(), message, w, l), answer);
            assert_eq!(events.try_recv().ok(), event, "message {message}, {w}, {l}");
        }
    }

    #[test]
    fn callback_panic_stays_in_the_tray() {
        let context = detached(|_| panic!("expected by this test"));
        let answer = context.handle(ptr::null_mut(), WM_CLOSE, 0, 0);
        assert_eq!(answer, Some(0));
    }

    #[test]
    fn lost_post_is_repeated_until_the_view_is_shown() {
        let shared = Mutex::new(Shared::new(view()));
        let now = Instant::now();
        let posts = Cell::new(0);
        // Never reaches the tray thread, as when PostMessageW fails.
        let want = |view, seconds| {
            let now = now + Duration::from_secs(seconds);
            deliver(&shared, view, now, || posts.set(posts.get() + 1))
        };
        assert_eq!(want(active_view(), 0), Delivery::Pending);
        assert_eq!(want(active_view(), 2), Delivery::Pending);
        assert_eq!(posts.get(), 2, "the same view is posted again");
        assert_eq!(want(active_view(), 16), Delivery::Overdue);

        lock(&shared).finish(&view(), true);
        assert_eq!(want(active_view(), 18), Delivery::Overdue, "an old view");
        lock(&shared).finish(&active_view(), true);
        assert_eq!(want(active_view(), 20), Delivery::Applied);
        assert_eq!(posts.get(), 4, "nothing left to post");
        assert_eq!(want(view(), 40), Delivery::Pending, "patience starts anew");
    }

    /// Sends a message that must be handled.
    fn send(context: &Context, message: u32) {
        assert_eq!(context.handle(ptr::null_mut(), message, 0, 0), Some(0));
    }

    fn want(context: &Context, view: TrayView) -> Delivery {
        lock(&context.shared).want(view, Instant::now())
    }

    #[test]
    fn failed_change_is_retried_without_a_new_view() {
        let shell = FakeShell::default();
        let (sender, events) = mpsc::channel();
        let context = with_shell(shell.clone(), move |event| sender.send(event).unwrap());
        shell.0.borrow_mut().works = true;
        context.add(ptr::null_mut());
        assert_eq!(events.try_recv(), Ok(TrayEvent::Icon(true)));
        assert_eq!(want(&context, view()), Delivery::Applied);

        shell.0.borrow_mut().works = false;
        assert_eq!(want(&context, active_view()), Delivery::Pending);
        send(&context, UPDATE);
        assert!(shell.0.borrow().timer);
        assert_eq!(want(&context, active_view()), Delivery::Pending);
        assert_eq!(shell.0.borrow().shown, Some(view()), "still the old icon");
        // More requests don't add to the timer's calls.
        send(&context, UPDATE);
        assert_eq!((shell.0.borrow().adds, shell.0.borrow().changes), (2, 1));
        assert!(events.try_recv().is_err(), "too early to give up");

        shell.0.borrow_mut().works = true;
        send(&context, WM_TIMER);
        assert_eq!(shell.0.borrow().shown, Some(active_view()));
        assert!(!shell.0.borrow().timer);
        assert_eq!(want(&context, active_view()), Delivery::Applied);
        assert_eq!(events.try_recv(), Ok(TrayEvent::Icon(true)));
    }

    #[test]
    fn lasting_failure_is_reported_and_can_recover() {
        let shell = FakeShell::default();
        let (sender, events) = mpsc::channel();
        let context = with_shell(shell.clone(), move |event| sender.send(event).unwrap());
        send(&context, UPDATE);
        for _ in 0..RETRIES {
            assert!(events.try_recv().is_err());
            send(&context, WM_TIMER);
        }
        assert_eq!(events.try_recv(), Ok(TrayEvent::Icon(false)));
        assert!(!shell.0.borrow().timer);
        assert_eq!(want(&context, view()), Delivery::Pending);

        // The next refresh asks again, and Explorer is back.
        shell.0.borrow_mut().works = true;
        send(&context, UPDATE);
        assert_eq!(want(&context, view()), Delivery::Applied);

        // A new taskbar starts empty.
        shell.0.borrow_mut().shown = None;
        send(&context, 0xC000);
        assert_eq!(shell.0.borrow().shown, Some(view()));
        assert_eq!(events.try_recv(), Ok(TrayEvent::Icon(true)));
    }

    #[test]
    #[ignore = "briefly shows a real notification area icon; run explicitly"]
    fn native_tray_icon_comes_and_goes() {
        // Safe with no icon at all.
        remove_icon();
        let (sender, events) = mpsc::channel();
        let tray = Tray::new(view(), move |event| {
            sender.send(event).ok();
        })
        .expect("create the tray window");
        let next = || events.recv_timeout(Duration::from_secs(15));
        assert_eq!(next(), Ok(TrayEvent::Icon(true)));

        assert_eq!(tray.update(view()), Delivery::Applied);
        let deadline = Instant::now() + Duration::from_secs(5);
        while tray.update(active_view()) != Delivery::Applied {
            assert!(Instant::now() < deadline, "the shell takes the change");
            std::thread::sleep(Duration::from_millis(10));
        }
        // From another thread, as when the app quits, and then once more.
        remove_icon();
        remove_icon();
        drop(tray);
        assert_eq!(
            next(),
            Err(mpsc::RecvTimeoutError::Disconnected),
            "the thread ends and drops everything it owns"
        );
    }
}
