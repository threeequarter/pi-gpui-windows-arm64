//! The Windows notification area (tray): an icon while a tray option is on,
//! minimize and close hiding the main window to it, a tray menu to bring the
//! window back or quit, and the Run registry entry that starts the app at
//! sign-in. Other platforms keep the settings but have no tray; windows
//! minimize and close as usual there.

use gpui::{AnyWindowHandle, App, Window};

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};

#[cfg(windows)]
use futures::StreamExt as _;

#[cfg(windows)]
use crate::{hub::TITLE_BAR_HEIGHT, platform, settings::Settings, window_state};

#[cfg(windows)]
mod badge;

/// The hub window's handle, for the tray thread and the window subclass.
#[cfg(windows)]
static WINDOW: AtomicIsize = AtomicIsize::new(0);
#[cfg(windows)]
static TRAY_WINDOW: AtomicIsize = AtomicIsize::new(0);
#[cfg(windows)]
static HUB_WINDOW: std::sync::OnceLock<AnyWindowHandle> = std::sync::OnceLock::new();
#[cfg(windows)]
static HIDDEN: AtomicBool = AtomicBool::new(false);
/// Created hidden at startup: its saved placement is still pending, and the
/// first show must go through gpui's activate to apply it.
#[cfg(windows)]
static CREATED_HIDDEN: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static MINIMIZE_TO_TRAY: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static CLOSE_TO_TRAY: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static ICON_WANTED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static OPEN_SESSION_COUNT: AtomicUsize = AtomicUsize::new(0);
/// Set once the icon is really there; hiding without it would leave the
/// window unreachable. Explorer restarts clear it (TaskbarCreated).
#[cfg(windows)]
static ICON_PRESENT: AtomicBool = AtomicBool::new(false);
/// Quit in progress: no reconcile may add an icon after the final delete.
#[cfg(windows)]
static STOPPING: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static START_ON_LOGIN: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static LOGIN_SYNCED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static ORIGINAL_PROC: AtomicIsize = AtomicIsize::new(0);
#[cfg(windows)]
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

#[cfg(windows)]
const WM_APP: u32 = 0x8000;
#[cfg(windows)]
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
#[cfg(windows)]
const WM_TRAY_RECONCILE: u32 = WM_APP + 2;
#[cfg(windows)]
const WM_TRAY_EXIT: u32 = WM_APP + 3;
#[cfg(windows)]
const WM_TRAY_TASKBAR: u32 = WM_APP + 4;
#[cfg(windows)]
const WM_TRAY_CHECK_PLACEMENT: u32 = WM_APP + 5;
#[cfg(windows)]
const PLACEMENT_TIMER: usize = WM_APP as usize + 5;
#[cfg(windows)]
const PLACEMENT_DELAY_MS: u32 = 500;

#[cfg(windows)]
const SW_HIDE: i32 = 0;
#[cfg(windows)]
const SW_SHOW: i32 = 5;
#[cfg(windows)]
const SW_RESTORE: i32 = 9;
#[cfg(windows)]
const GWLP_WNDPROC: i32 = -4;
#[cfg(windows)]
const GWL_STYLE: i32 = -16;
#[cfg(windows)]
const GWL_EXSTYLE: i32 = -20;
#[cfg(windows)]
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
#[cfg(windows)]
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
#[cfg(windows)]
const SWP_NOSIZE: u32 = 0x0001;
#[cfg(windows)]
const SWP_NOMOVE: u32 = 0x0002;
#[cfg(windows)]
const SWP_NOZORDER: u32 = 0x0004;
#[cfg(windows)]
const SWP_NOACTIVATE: u32 = 0x0010;
#[cfg(windows)]
const SWP_FRAMECHANGED: u32 = 0x0020;
#[cfg(windows)]
const WM_NULL: u32 = 0x0000;
#[cfg(windows)]
const WM_SIZE: u32 = 0x0005;
#[cfg(windows)]
const SIZE_MAXIMIZED: usize = 2;
#[cfg(windows)]
const WM_DISPLAYCHANGE: u32 = 0x007E;
#[cfg(windows)]
const WM_NCCALCSIZE: u32 = 0x0083;
#[cfg(windows)]
const WM_DPICHANGED: u32 = 0x02E0;
#[cfg(windows)]
const WM_LBUTTONUP: u32 = 0x0202;
#[cfg(windows)]
const WM_LBUTTONDBLCLK: u32 = 0x0203;
#[cfg(windows)]
const WM_RBUTTONUP: u32 = 0x0205;
#[cfg(windows)]
const WM_SYSCOMMAND: u32 = 0x0112;
#[cfg(windows)]
const WM_TIMER: u32 = 0x0113;
#[cfg(windows)]
const WM_DEVICECHANGE: u32 = 0x0219;
#[cfg(windows)]
const DBT_DEVNODES_CHANGED: usize = 0x0007;
#[cfg(windows)]
const DBT_CONFIGCHANGED: usize = 0x0018;
#[cfg(windows)]
const SC_MINIMIZE: usize = 0xF020;
#[cfg(windows)]
const SC_RESTORE: usize = 0xF120;
#[cfg(windows)]
const CS_DBLCLKS: u32 = 0x0008;
#[cfg(windows)]
const IMAGE_ICON: u32 = 1;
#[cfg(windows)]
const LR_SHARED: u32 = 0x8000;
#[cfg(windows)]
const SM_CXSMICON: i32 = 49;
#[cfg(windows)]
const SM_CYSMICON: i32 = 50;
#[cfg(windows)]
const IDI_APPLICATION: usize = 32512;
#[cfg(windows)]
const NIM_ADD: u32 = 0x0;
#[cfg(windows)]
const NIM_MODIFY: u32 = 0x1;
#[cfg(windows)]
const NIM_DELETE: u32 = 0x2;
#[cfg(windows)]
const NIF_MESSAGE: u32 = 0x1;
#[cfg(windows)]
const NIF_ICON: u32 = 0x2;
#[cfg(windows)]
const NIF_TIP: u32 = 0x4;
#[cfg(windows)]
const MF_STRING: u32 = 0x0;
#[cfg(windows)]
const MF_SEPARATOR: u32 = 0x800;
#[cfg(windows)]
const TPM_RETURNCMD: u32 = 0x100;
#[cfg(windows)]
const TPM_RIGHTBUTTON: u32 = 0x2;
#[cfg(windows)]
const TPM_NONOTIFY: u32 = 0x80;
/// The SDK casts through signed LONG, so the pseudo-handle sign-extends.
#[cfg(windows)]
const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
#[cfg(windows)]
const KEY_SET_VALUE: u32 = 0x0002;
#[cfg(windows)]
const REG_SZ: u32 = 1;
#[cfg(windows)]
const ERROR_FILE_NOT_FOUND: i32 = 2;
#[cfg(windows)]
const ERROR_PATH_NOT_FOUND: i32 = 3;
#[cfg(windows)]
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "Pi GPUI";

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn ShowWindowAsync(hwnd: isize, command: i32) -> i32;
    fn IsIconic(hwnd: isize) -> i32;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn GetForegroundWindow() -> isize;
    fn SetTimer(hwnd: isize, id: usize, delay: u32, callback: Option<TimerProc>) -> usize;
    fn KillTimer(hwnd: isize, id: usize) -> i32;
    fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
    fn SetWindowPos(
        hwnd: isize,
        after: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> i32;
    fn CallWindowProcW(proc: isize, hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn RegisterClassW(class: *const WndClass) -> u16;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *const std::ffi::c_void,
    ) -> isize;
    fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn GetMessageW(message: *mut Msg, hwnd: isize, filter_min: u32, filter_max: u32) -> i32;
    fn TranslateMessage(message: *const Msg) -> i32;
    fn DispatchMessageW(message: *const Msg) -> isize;
    fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn PostQuitMessage(exit_code: i32);
    fn GetCursorPos(point: *mut CursorPoint) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, text: *const u16) -> i32;
    fn TrackPopupMenu(
        menu: isize,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        hwnd: isize,
        rect: *const std::ffi::c_void,
    ) -> i32;
    fn DestroyMenu(menu: isize) -> i32;
    fn LoadIconW(instance: isize, name: *const u16) -> isize;
    fn LoadImageW(
        instance: isize,
        name: *const u16,
        kind: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> isize;
    fn GetSystemMetrics(index: i32) -> i32;
}

#[cfg(windows)]
#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(message: u32, data: *const NotifyIconData) -> i32;
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}

#[cfg(windows)]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        key: isize,
        sub_key: *const u16,
        reserved: u32,
        class: *mut u16,
        options: u32,
        access: u32,
        security: *const std::ffi::c_void,
        result: *mut isize,
        disposition: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(
        key: isize,
        sub_key: *const u16,
        options: u32,
        access: u32,
        result: *mut isize,
    ) -> i32;
    fn RegSetValueExW(
        key: isize,
        name: *const u16,
        reserved: u32,
        kind: u32,
        data: *const u8,
        size: u32,
    ) -> i32;
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

#[cfg(windows)]
#[repr(C)]
struct WndClass {
    style: u32,
    wnd_proc: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
    cls_extra: i32,
    wnd_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct CursorPoint {
    x: i32,
    y: i32,
}

#[cfg(windows)]
type TimerProc = unsafe extern "system" fn(isize, u32, usize, u32);

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: CursorPoint,
}

/// NOTIFYICONDATAW; all-zero is valid except for `size`, which callers set.
#[cfg(windows)]
#[repr(C)]
struct NotifyIconData {
    size: u32,
    window: isize,
    id: u32,
    flags: u32,
    callback_message: u32,
    icon: isize,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon_icon: isize,
}

#[cfg(windows)]
enum TrayEvent {
    Toggle,
    Show,
    Hide,
    /// The icon was lost: bring a hidden window back unless it is usable again.
    Recover,
    Quit,
}

/// What a tray click asks for, extracted before any re-entrant call.
#[cfg(windows)]
enum TrayClick {
    Toggle,
    Menu,
}

#[cfg(windows)]
type TraySender = futures::channel::mpsc::UnboundedSender<TrayEvent>;

/// The tray thread's state, for its window procedure: the popup menu's modal
/// loop dispatches messages straight to the procedure, so everything the
/// thread owns must be reachable from there.
#[cfg(windows)]
struct TrayState {
    icon: isize,
    events: TraySender,
    skip_next_up: bool,
}

#[cfg(windows)]
thread_local! {
    static TRAY: std::cell::RefCell<Option<TrayState>> = const { std::cell::RefCell::new(None) };
}

/// Starts the tray thread and the window subclass for the hub window.
/// `hidden` marks a window created hidden at startup (start minimized).
#[cfg(windows)]
pub fn init(cx: &mut App, window: AnyWindowHandle, hidden: bool) {
    let native = window
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    let Some(native) = native else {
        recover_hidden(cx, window, hidden);
        return;
    };
    WINDOW.store(native.hwnd(), Ordering::Relaxed);
    let _ = HUB_WINDOW.set(window);
    HIDDEN.store(hidden, Ordering::Relaxed);
    CREATED_HIDDEN.store(hidden, Ordering::Relaxed);
    install_subclass(native.hwnd());
    apply(cx);
    let (sender, mut receiver) = futures::channel::mpsc::unbounded::<TrayEvent>();
    let spawned = std::thread::Builder::new()
        .name("pi-gpui-tray".into())
        .spawn(move || tray_thread(sender));
    if let Err(error) = spawned {
        eprintln!("pi-gpui: could not start the tray thread: {error}");
        recover_hidden(cx, window, hidden);
    }
    cx.spawn(async move |cx| {
        while let Some(event) = receiver.next().await {
            let handled = cx.update(|cx| match event {
                TrayEvent::Toggle => {
                    window.update(cx, |_, window, _| toggle(window)).ok();
                }
                TrayEvent::Show => {
                    window.update(cx, |_, window, _| restore(window)).ok();
                }
                TrayEvent::Hide => {
                    window
                        .update(cx, |_, window, _| hide_if_wanted(window))
                        .ok();
                }
                TrayEvent::Recover => {
                    window
                        .update(cx, |_, window, _| {
                            if HIDDEN.load(Ordering::Relaxed)
                                && !ICON_PRESENT.load(Ordering::Relaxed)
                            {
                                restore(window);
                            }
                        })
                        .ok();
                }
                TrayEvent::Quit => {
                    window
                        .update(cx, |_, window, cx| {
                            // A created-hidden window that never became visible
                            // still has its default placement; keep the saved one.
                            let placement_pending = CREATED_HIDDEN.load(Ordering::Relaxed)
                                && unsafe { IsWindowVisible(WINDOW.load(Ordering::Relaxed)) } == 0;
                            if !placement_pending {
                                window_state::save_now(window, cx);
                            }
                        })
                        .ok();
                    cx.quit();
                }
            });
            if handled.is_err() {
                return;
            }
        }
    })
    .detach();
}

#[cfg(not(windows))]
pub fn init(_cx: &mut App, _window: AnyWindowHandle, _hidden: bool) {}

/// A startup that cannot own a tray must not leave the window hidden.
#[cfg(windows)]
fn recover_hidden(cx: &mut App, window: AnyWindowHandle, hidden: bool) {
    if !hidden {
        return;
    }
    HIDDEN.store(false, Ordering::Relaxed);
    CREATED_HIDDEN.store(false, Ordering::Relaxed);
    window
        .update(cx, |_, window, _| window.activate_window())
        .ok();
}

/// Applies the tray settings: icon presence, the login entry, and a window
/// hidden to a tray that is being turned off comes back on screen.
#[cfg(windows)]
pub fn apply(cx: &mut App) {
    let settings = Settings::get(cx).clone();
    MINIMIZE_TO_TRAY.store(settings.minimize_to_tray, Ordering::Relaxed);
    CLOSE_TO_TRAY.store(settings.close_to_tray, Ordering::Relaxed);
    let wanted = settings.minimize_to_tray || settings.close_to_tray;
    ICON_WANTED.store(wanted, Ordering::Relaxed);
    if !wanted
        && HIDDEN.load(Ordering::Relaxed)
        && let Some(window) = HUB_WINDOW.get()
    {
        window.update(cx, |_, window, _| restore(window)).ok();
    }
    sync_login(settings.start_on_login);
    post(TRAY_WINDOW.load(Ordering::Relaxed), WM_TRAY_RECONCILE);
    post(WINDOW.load(Ordering::Relaxed), WM_TRAY_TASKBAR);
}

#[cfg(not(windows))]
pub fn apply(_cx: &mut App) {}

#[cfg(windows)]
pub fn set_open_session_count(count: usize) {
    if OPEN_SESSION_COUNT.swap(count, Ordering::SeqCst) != count {
        post(TRAY_WINDOW.load(Ordering::SeqCst), WM_TRAY_RECONCILE);
    }
}

/// Minimizes the hub window to the tray while a tray option is on; other
/// windows (file viewers) and other platforms minimize as usual.
#[cfg(windows)]
pub fn minimize(window: &Window) {
    let is_hub = platform::native_window(window)
        .is_some_and(|native| native.hwnd() == WINDOW.load(Ordering::Relaxed));
    let to_tray = MINIMIZE_TO_TRAY.load(Ordering::Relaxed) || CLOSE_TO_TRAY.load(Ordering::Relaxed);
    if is_hub && to_tray && ICON_PRESENT.load(Ordering::Relaxed) {
        hide(window);
        return;
    }
    window.minimize_window();
}

#[cfg(not(windows))]
pub fn minimize(window: &Window) {
    window.minimize_window();
}

/// Whether closing the window should hide it to the tray instead.
#[cfg(windows)]
pub fn close_to_tray() -> bool {
    CLOSE_TO_TRAY.load(Ordering::Relaxed) && ICON_PRESENT.load(Ordering::Relaxed)
}

#[cfg(not(windows))]
pub fn close_to_tray() -> bool {
    false
}

#[cfg(windows)]
pub fn hide(window: &Window) {
    let Some(native) = platform::native_window(window) else {
        return;
    };
    // SAFETY: gpui's live window handle; ShowWindowAsync only posts the show
    // command, so no message is dispatched from inside this gpui update.
    if unsafe { ShowWindowAsync(native.hwnd(), SW_HIDE) } != 0 {
        HIDDEN.store(true, Ordering::Relaxed);
    }
}

#[cfg(not(windows))]
pub fn hide(_window: &Window) {}

#[cfg(windows)]
pub fn is_hidden() -> bool {
    HIDDEN.load(Ordering::Relaxed)
}

#[cfg(not(windows))]
pub fn is_hidden() -> bool {
    false
}

/// Shows the window again and brings it to the foreground.
#[cfg(windows)]
pub fn restore(window: &Window) {
    let hwnd = WINDOW.load(Ordering::Relaxed);
    let pending = CREATED_HIDDEN.load(Ordering::Relaxed);
    // SAFETY: reads the show state of gpui's live window.
    let visible = unsafe { IsWindowVisible(hwnd) } != 0;
    if pending && visible {
        // The first show applied the saved placement; later hides are ordinary.
        CREATED_HIDDEN.store(false, Ordering::Relaxed);
    }
    if pending && !visible {
        HIDDEN.store(false, Ordering::Relaxed);
        // The window was created hidden: activate applies its saved placement
        // and shows it; the posted show command is a no-op once it is visible.
        window.activate_window();
        // SAFETY: gpui's live window handle; a posted show command.
        unsafe { ShowWindowAsync(hwnd, SW_SHOW) };
        schedule_placement_check(hwnd);
        return;
    }
    let command = if unsafe { IsIconic(hwnd) } != 0 {
        SW_RESTORE
    } else {
        SW_SHOW
    };
    // SAFETY: gpui's live window handle; a posted show command, processed
    // before the activation gpui's activate_window posts after it.
    if unsafe { ShowWindowAsync(hwnd, command) } != 0 {
        HIDDEN.store(false, Ordering::Relaxed);
    }
    window.activate_window();
    schedule_placement_check(hwnd);
}

#[cfg(not(windows))]
pub fn restore(window: &Window) {
    window.activate_window();
}

/// Removes the tray icon when the app quits. STOPPING keeps a queued
/// reconcile from re-adding it, and an add already inside the shell call
/// deletes itself when it completes. The delete here is synchronous, so the
/// icon is gone even if the process exits before the tray thread drains its
/// queue.
#[cfg(windows)]
pub fn shutdown() {
    STOPPING.store(true, Ordering::Relaxed);
    let hwnd = TRAY_WINDOW.load(Ordering::Relaxed);
    if hwnd == 0 {
        return;
    }
    delete_icon(hwnd);
    post(hwnd, WM_TRAY_EXIT);
}

/// Hides only while the tray is really there: a click queued before the
/// settings turned the tray off must not strand the window.
#[cfg(windows)]
fn hide_if_wanted(window: &Window) {
    if ICON_WANTED.load(Ordering::Relaxed) && ICON_PRESENT.load(Ordering::Relaxed) {
        hide(window);
    }
}

#[cfg(windows)]
fn toggle(window: &Window) {
    let hwnd = WINDOW.load(Ordering::Relaxed);
    // SAFETY: reads the foreground window; the tray does not take foreground
    // on a click, so this is the window the person was last using.
    let foreground = unsafe { GetForegroundWindow() } == hwnd;
    if foreground {
        hide_if_wanted(window);
    } else {
        // Hidden, minimized or behind other windows: come to the front.
        restore(window);
    }
}

#[cfg(windows)]
fn post(hwnd: isize, message: u32) {
    if hwnd == 0 {
        return;
    }
    // SAFETY: posts to our own tray window; nothing is dispatched here.
    unsafe { PostMessageW(hwnd, message, 0, 0) };
}

/// Handles native tray behavior around gpui's window procedure.
#[cfg(windows)]
fn install_subclass(hwnd: isize) {
    // SAFETY: subclasses gpui's live window; the previous procedure is kept
    // and called for every message this one does not handle.
    let original =
        unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, subclass_proc as *const () as isize) };
    if original == 0 {
        eprintln!("pi-gpui: could not subclass the window for minimize to tray");
        return;
    }
    ORIGINAL_PROC.store(original, Ordering::Relaxed);
}

#[cfg(windows)]
unsafe extern "system" fn subclass_proc(
    hwnd: isize,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    if msg == WM_TRAY_TASKBAR {
        sync_taskbar_style(hwnd);
        if CLOSE_TO_TRAY.load(Ordering::Relaxed)
            && is_windowed_maximized(hwnd)
            && let Err(error) = platform::fit_window_to_reserved_work_area(hwnd)
        {
            eprintln!("pi-gpui: could not fit the maximized window to the work area: {error}");
        }
        return 0;
    }
    if msg == WM_SIZE && wparam == SIZE_MAXIMIZED && CLOSE_TO_TRAY.load(Ordering::Relaxed) {
        // Maximizing a tool window can cover the taskbar. Correct the native
        // bounds after Windows finishes, not from inside the resize handler.
        post(hwnd, WM_TRAY_TASKBAR);
    }
    if msg == WM_TIMER && wparam == PLACEMENT_TIMER {
        // SAFETY: cancels the one-shot check on the hub's own window.
        unsafe { KillTimer(hwnd, PLACEMENT_TIMER) };
        recover_offscreen_window(hwnd);
        return 0;
    }
    if msg == WM_TRAY_CHECK_PLACEMENT {
        recover_offscreen_window(hwnd);
        return 0;
    }
    if msg == WM_DISPLAYCHANGE {
        if HIDDEN.load(Ordering::Relaxed) {
            // GPUI's disconnect handler shows the window. Leave it in the
            // tray and check the placement when the user restores it.
            return 0;
        }
        schedule_placement_check(hwnd);
    }
    if msg == WM_DEVICECHANGE && matches!(wparam, DBT_DEVNODES_CHANGED | DBT_CONFIGCHANGED) {
        if !HIDDEN.load(Ordering::Relaxed) {
            schedule_placement_check(hwnd);
        }
        return 1;
    }
    if msg == WM_SYSCOMMAND && wparam & 0xFFF0 == SC_RESTORE {
        schedule_placement_check(hwnd);
    }
    if msg == WM_SYSCOMMAND
        && wparam & 0xFFF0 == SC_MINIMIZE
        && (MINIMIZE_TO_TRAY.load(Ordering::Relaxed) || CLOSE_TO_TRAY.load(Ordering::Relaxed))
        && ICON_PRESENT.load(Ordering::Relaxed)
    {
        // SAFETY: a posted hide command; no modal loop runs from this
        // procedure, so gpui is never re-entered.
        if unsafe { ShowWindowAsync(hwnd, SW_HIDE) } != 0 {
            HIDDEN.store(true, Ordering::Relaxed);
        }
        return 0;
    }
    let maximized =
        lparam != 0 && matches!(msg, WM_NCCALCSIZE | WM_DPICHANGED) && is_windowed_maximized(hwnd);
    if maximized && msg == WM_NCCALCSIZE && wparam != 0 {
        // SAFETY: the first RECT of NCCALCSIZE_PARAMS holds the proposed outer bounds.
        let outer = unsafe { &*(lparam as *const platform::ScreenRect) };
        if platform::reserved_work_area(outer).as_ref() == Some(outer) {
            // The window already fits the work area. Insetting the client for
            // GPUI's usual off-screen resize border would leave visible gaps.
            return 0;
        }
    }
    let dpi_bounds = if maximized && msg == WM_DPICHANGED && CLOSE_TO_TRAY.load(Ordering::Relaxed) {
        // GPUI uses this RECT both to move the window and to size its renderer.
        // SAFETY: WM_DPICHANGED supplies a proposed screen RECT.
        platform::reserved_work_area(unsafe { &*(lparam as *const platform::ScreenRect) })
    } else {
        None
    };
    let lparam = dpi_bounds
        .as_ref()
        .map_or(lparam, |bounds| std::ptr::from_ref(bounds) as isize);
    // SAFETY: the procedure gpui installed, kept when subclassing. A replacement
    // DPI rectangle, if any, lives until this synchronous call returns.
    let result = unsafe {
        CallWindowProcW(
            ORIGINAL_PROC.load(Ordering::Relaxed),
            hwnd,
            msg,
            wparam,
            lparam,
        )
    };
    if maximized && msg == WM_NCCALCSIZE && wparam != 0 && result == 0 {
        // SAFETY: GPUI populated the first RECT of NCCALCSIZE_PARAMS.
        let client = unsafe { &mut *(lparam as *mut platform::ScreenRect) };
        platform::constrain_to_monitor_work_area(client);
    }
    result
}

#[cfg(windows)]
fn is_windowed_maximized(hwnd: isize) -> bool {
    // SAFETY: hwnd is the live hub window.
    platform::is_windowed_maximized(unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32)
}

#[cfg(windows)]
fn schedule_placement_check(hwnd: isize) {
    // Repeated topology notifications reset the timer so Windows and GPUI can
    // finish repositioning before the queued WM_TIMER runs.
    // SAFETY: hwnd is the live hub window, on its owning thread.
    if unsafe { SetTimer(hwnd, PLACEMENT_TIMER, PLACEMENT_DELAY_MS, None) } == 0 {
        post(hwnd, WM_TRAY_CHECK_PLACEMENT);
    }
}

#[cfg(windows)]
fn recover_offscreen_window(hwnd: isize) {
    // SAFETY: these queries use the live hub handle. Hidden or minimized
    // windows stay put until they are shown again.
    if HIDDEN.load(Ordering::Relaxed)
        || unsafe { IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 }
    {
        return;
    }
    if let Err(error) = platform::recover_offscreen_window(hwnd, TITLE_BAR_HEIGHT) {
        eprintln!("pi-gpui: could not recover the off-screen window: {error}");
    }
}

/// While close-to-tray is on the window lives in the notification area only:
/// the tool-window style keeps it out of the taskbar (and Alt+Tab), and
/// minimizing hides to the tray since there is no taskbar button to minimize
/// to. Turning the setting off restores gpui's app-window style.
#[cfg(windows)]
fn sync_taskbar_style(hwnd: isize) {
    // SAFETY: gpui's live window; gpui sets the extended style only at
    // creation. The frame change runs gpui's own window procedure the way any
    // OS-driven style change does, with no app borrows held here.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let updated = if CLOSE_TO_TRAY.load(Ordering::Relaxed) {
            (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW
        } else {
            (style | WS_EX_APPWINDOW) & !WS_EX_TOOLWINDOW
        };
        if updated == style {
            return;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, updated as isize);
        SetWindowPos(
            hwnd,
            0,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Handles everything the tray window receives, including the control
/// messages: TrackPopupMenu's modal loop dispatches straight here, so a
/// GetMessage-loop-only handler would lose reconciles and shutdowns while
/// the menu is open.
#[cfg(windows)]
unsafe extern "system" fn tray_wnd_proc(
    hwnd: isize,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    let taskbar_created = TASKBAR_CREATED.load(Ordering::Relaxed);
    if msg == WM_TRAY_RECONCILE || (taskbar_created != 0 && msg == taskbar_created) {
        if msg == taskbar_created {
            // Explorer restarted: the icon is gone whatever the last add said.
            ICON_PRESENT.store(false, Ordering::Relaxed);
        }
        // Snapshot under the borrow, call outside it: the shell call can
        // dispatch incoming messages back into this procedure.
        let state = TRAY.with(|tray| {
            tray.borrow()
                .as_ref()
                .map(|tray| (tray.icon, tray.events.clone()))
        });
        if let Some((icon, events)) = state {
            reconcile(hwnd, icon, &events);
        }
        return 0;
    }
    match msg {
        WM_TRAY_EXIT => {
            delete_icon(hwnd);
            // SAFETY: ends this thread's GetMessage loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_TRAY_CALLBACK => {
            // Extract the action under the borrow and drop it before any call
            // that can re-enter this procedure: the menu's modal loop
            // dispatches messages straight back here.
            let action = TRAY.with(|tray| {
                let mut state = tray.borrow_mut();
                let tray = state.as_mut()?;
                // A double click arrives as up, double-click, up; skip the
                // second up so one double click toggles once.
                match lparam as u32 & 0xFFFF {
                    WM_LBUTTONUP if tray.skip_next_up => {
                        tray.skip_next_up = false;
                        None
                    }
                    WM_LBUTTONUP => Some((TrayClick::Toggle, tray.events.clone())),
                    WM_LBUTTONDBLCLK => {
                        tray.skip_next_up = true;
                        None
                    }
                    WM_RBUTTONUP => Some((TrayClick::Menu, tray.events.clone())),
                    _ => None,
                }
            });
            match action {
                Some((TrayClick::Toggle, events)) => {
                    events.unbounded_send(TrayEvent::Toggle).ok();
                }
                Some((TrayClick::Menu, events)) => show_menu(hwnd, &events),
                None => {}
            }
            0
        }
        // SAFETY: default processing for everything else.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Owns the tray icon on its own thread: the icon's menu runs a modal loop
/// that must never run inside a gpui listener. Events for the app go through
/// a channel the foreground executor drains.
#[cfg(windows)]
fn tray_thread(events: TraySender) {
    let class: Vec<u16> = wide("PiGpuiTray");
    // SAFETY: the class name is null-terminated and lives for the calls. The
    // window is top-level but never shown: unlike a message-only window it
    // receives the TaskbarCreated broadcast and can own the popup menu.
    let tray_hwnd = unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let window_class = WndClass {
            style: CS_DBLCLKS,
            wnd_proc: tray_wnd_proc,
            cls_extra: 0,
            wnd_extra: 0,
            instance,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: std::ptr::null(),
            class_name: class.as_ptr(),
        };
        if RegisterClassW(&window_class) == 0 {
            0
        } else {
            CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                instance,
                std::ptr::null(),
            )
        }
    };
    if tray_hwnd == 0 {
        eprintln!("pi-gpui: could not create the tray window");
        if HIDDEN.load(Ordering::Relaxed) {
            events.unbounded_send(TrayEvent::Show).ok();
        }
        return;
    }
    // Either the publisher sees this handle and posts, or startup reads its count.
    TRAY_WINDOW.store(tray_hwnd, Ordering::SeqCst);
    let taskbar_created = wide("TaskbarCreated");
    // SAFETY: the message name is null-terminated and lives for the call.
    TASKBAR_CREATED.store(
        unsafe { RegisterWindowMessageW(taskbar_created.as_ptr()) },
        Ordering::Relaxed,
    );
    let icon = load_icon();
    TRAY.with(|tray| {
        *tray.borrow_mut() = Some(TrayState {
            icon,
            events: events.clone(),
            skip_next_up: false,
        });
    });
    reconcile(tray_hwnd, icon, &events);
    let mut message = Msg::default();
    let status;
    // SAFETY: the loop reads into a valid local and dispatches only messages
    // for this thread's own window.
    unsafe {
        loop {
            let result = GetMessageW(&mut message, 0, 0, 0);
            if result <= 0 {
                status = result;
                break;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    if status < 0 {
        eprintln!("pi-gpui: the tray message loop failed");
        // Unpublish the dead tray so nothing hides to it, and let the app
        // bring a hidden window back.
        delete_icon(tray_hwnd);
        // SAFETY: this thread's own window, no longer needed.
        unsafe { DestroyWindow(tray_hwnd) };
        TRAY_WINDOW.store(0, Ordering::Relaxed);
        events.unbounded_send(TrayEvent::Recover).ok();
    }
}

/// Keeps the icon in sync with tray settings and the number of open sessions.
#[cfg(windows)]
fn reconcile(tray_hwnd: isize, icon: isize, events: &TraySender) {
    if STOPPING.load(Ordering::Relaxed) {
        return;
    }
    if !ICON_WANTED.load(Ordering::Relaxed) {
        delete_icon(tray_hwnd);
        return;
    }
    let present = ICON_PRESENT.load(Ordering::Relaxed);
    let count = OPEN_SESSION_COUNT.load(Ordering::SeqCst);
    // SAFETY: reads two small-icon metrics; no pointers or window handles.
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) };
    let badge = badge::render(count, width, height);
    if count != 0 && badge.is_none() {
        eprintln!("pi-gpui: could not render the tray session badge");
    }
    let label = if count == 1 { "session" } else { "sessions" };
    let tip = wide(&format!("Pi GPUI — {count} open {label}"));
    let command = if present { NIM_MODIFY } else { NIM_ADD };
    // SAFETY: an all-zero NOTIFYICONDATAW is valid once its size is set; the
    // tooltip fits in the buffer and the icon handle lives through the call.
    let updated = unsafe {
        let mut data: NotifyIconData = std::mem::zeroed();
        data.size = std::mem::size_of::<NotifyIconData>() as u32;
        data.window = tray_hwnd;
        data.id = 1;
        data.flags = NIF_ICON | NIF_TIP;
        if !present {
            data.flags |= NIF_MESSAGE;
            data.callback_message = WM_TRAY_CALLBACK;
        }
        data.icon = badge.as_ref().map_or(icon, badge::BadgeIcon::handle);
        data.tip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(command, &data) != 0
    };
    if present {
        if !updated {
            eprintln!("pi-gpui: could not update the tray icon");
        }
        return;
    }
    if !updated {
        eprintln!("pi-gpui: could not add the tray icon");
        // The app thread decides: a window hidden meanwhile must come back.
        events.unbounded_send(TrayEvent::Recover).ok();
        return;
    }
    ICON_PRESENT.store(true, Ordering::Relaxed);
    if STOPPING.load(Ordering::Relaxed) {
        // Quit raced the add; the final delete already ran or skipped.
        delete_icon(tray_hwnd);
    }
}

/// Idempotent: the swap keeps the quit path and the tray thread from both
/// deleting (and logging) the same icon.
#[cfg(windows)]
fn delete_icon(tray_hwnd: isize) {
    if !ICON_PRESENT.swap(false, Ordering::Relaxed) {
        return;
    }
    // SAFETY: identifies our icon by window and id; the struct lives for the
    // call.
    unsafe {
        let mut data: NotifyIconData = std::mem::zeroed();
        data.size = std::mem::size_of::<NotifyIconData>() as u32;
        data.window = tray_hwnd;
        data.id = 1;
        if Shell_NotifyIconW(NIM_DELETE, &data) == 0 {
            eprintln!("pi-gpui: could not remove the tray icon");
        }
    }
}

/// The app icon embedded by build.rs, at the tray's small-icon size.
#[cfg(windows)]
fn load_icon() -> isize {
    // SAFETY: a null module handle means this executable; resource 1 is its
    // icon. Falls back to the generic application icon.
    unsafe {
        let icon = LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            std::ptr::without_provenance::<u16>(1),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        );
        if icon != 0 {
            return icon;
        }
        LoadIconW(0, std::ptr::without_provenance::<u16>(IDI_APPLICATION))
    }
}

#[cfg(windows)]
fn show_menu(tray_hwnd: isize, events: &TraySender) {
    const ID_TOGGLE: usize = 1;
    const ID_QUIT: usize = 2;
    let hwnd = WINDOW.load(Ordering::Relaxed);
    // SAFETY: reads the show state of gpui's live window.
    let visible = hwnd != 0 && unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
    let toggle_label = wide(if visible {
        "Hide Pi GPUI"
    } else {
        "Show Pi GPUI"
    });
    let quit_label = wide("Quit Pi GPUI");
    // SAFETY: menu handles are checked and the labels are null-terminated and
    // live for the calls. TrackPopupMenu runs its modal loop on this thread,
    // never inside a gpui listener.
    unsafe {
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        AppendMenuW(menu, MF_STRING, ID_TOGGLE, toggle_label.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_QUIT, quit_label.as_ptr());
        // The menu only dismisses on outside clicks when its owner is
        // foreground (MSDN); the tray window is top-level, so it can be.
        SetForegroundWindow(tray_hwnd);
        let mut point = CursorPoint::default();
        GetCursorPos(&mut point);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            point.x,
            point.y,
            0,
            tray_hwnd,
            std::ptr::null(),
        );
        PostMessageW(tray_hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        // Explicit commands: a stale click must not toggle whatever state
        // happens to be current when the app gets to it.
        match command as usize {
            ID_TOGGLE => {
                let event = if visible {
                    TrayEvent::Hide
                } else {
                    TrayEvent::Show
                };
                events.unbounded_send(event).ok();
            }
            ID_QUIT => {
                events.unbounded_send(TrayEvent::Quit).ok();
            }
            _ => {}
        }
    }
}

/// Writes or removes the HKCU Run entry, once per change and once at startup
/// (which also refreshes the path when the executable moved). A failed sync
/// is not cached, so the next apply retries it.
#[cfg(windows)]
fn sync_login(enabled: bool) {
    if LOGIN_SYNCED.load(Ordering::Relaxed) && START_ON_LOGIN.load(Ordering::Relaxed) == enabled {
        return;
    }
    let result = if enabled {
        set_login_entry()
    } else {
        remove_login_entry()
    };
    match result {
        Ok(()) => {
            START_ON_LOGIN.store(enabled, Ordering::Relaxed);
            LOGIN_SYNCED.store(true, Ordering::Relaxed);
        }
        Err(error) => {
            eprintln!("pi-gpui: could not update the Windows login entry: {error}");
        }
    }
}

#[cfg(windows)]
fn set_login_entry() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    let value = wide(&format!("\"{}\"", exe.display()));
    let sub_key = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    let mut key = 0isize;
    // SAFETY: the strings are null-terminated and live for the calls; the
    // opened key is closed on every path.
    unsafe {
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub_key.as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        );
        if status != 0 {
            return Err(format!("registry error {status}"));
        }
        let status = RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            value.as_ptr() as *const u8,
            (value.len() * 2) as u32,
        );
        RegCloseKey(key);
        if status != 0 {
            return Err(format!("registry error {status}"));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn remove_login_entry() -> Result<(), String> {
    let sub_key = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    let mut key = 0isize;
    // SAFETY: the strings are null-terminated and live for the calls; the
    // opened key is closed on every path.
    unsafe {
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            sub_key.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        );
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        if status != 0 {
            return Err(format!("registry error {status}"));
        }
        let status = RegDeleteValueW(key, name.as_ptr());
        RegCloseKey(key);
        if status != 0 && status != ERROR_FILE_NOT_FOUND {
            return Err(format!("registry error {status}"));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
