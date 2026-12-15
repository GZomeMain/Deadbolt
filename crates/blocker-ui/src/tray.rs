use std::ffi::OsStr;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use eframe::egui;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT,
    WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcessId, GetCurrentThreadId, OpenEventW, SetEvent,
    WaitForSingleObject, EVENT_MODIFY_STATE,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIIF_INFO, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DispatchMessageW, EnumThreadWindows, FindWindowW, GetCursorPos, GetMessageW,
    GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    ShowWindow, TrackPopupMenu, TranslateMessage, CW_USEDEFAULT, GW_OWNER, HICON, ICONINFO,
    MB_ICONINFORMATION, MF_SEPARATOR, MF_STRING, MSG, SW_RESTORE, SW_SHOW, SW_SHOWNA,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL,
    WM_RBUTTONUP, WNDCLASSW,
};

#[link(name = "user32")]
extern "system" {
    fn MessageBeep(u_type: u32) -> i32;
}

const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 2;
const WM_TRAY_BALLOON: u32 = WM_APP + 3;
const WM_TRAY_QUIT: u32 = WM_APP + 4;

const CMD_OPEN: usize = 1001;
const CMD_QUICK_15: usize = 1002;
const CMD_QUICK_30: usize = 1003;
const CMD_QUICK_60: usize = 1004;
const CMD_QUIT: usize = 1005;

const SINGLE_INSTANCE_MUTEX: &str = r"Local\DeadboltUiSingleInstance";
const SINGLE_INSTANCE_SHOW_EVENT: &str = r"Local\DeadboltUiShowWindowEvent";

static MAIN_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static MAIN_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static TRAY_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn enum_thread_wnd_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let tray_hwnd = TRAY_HWND_RAW.load(Ordering::Relaxed) as HWND;
    if hwnd == tray_hwnd {
        return 1;
    }
    if !GetWindow(hwnd, GW_OWNER).is_null() {
        return 1;
    }
    if GetWindowTextLengthW(hwnd) <= 0 {
        return 1;
    }
    let out = &mut *(lparam as *mut isize);
    *out = hwnd as isize;
    0
}

fn find_main_hwnd() -> HWND {
    let cached = MAIN_HWND_RAW.load(Ordering::Relaxed) as HWND;
    if !cached.is_null() && unsafe { IsWindow(cached) } != 0 {
        return cached;
    }

    let mut found: isize = 0;
    let tid = MAIN_THREAD_ID.load(Ordering::Relaxed);
    if tid != 0 {
        unsafe {
            EnumThreadWindows(tid, Some(enum_thread_wnd_proc), &mut found as *mut isize as LPARAM);
        }
    }

    if found == 0 {
        let title = to_wide_null("Deadbolt");
        let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
        if !hwnd.is_null() {
            let mut pid: u32 = 0;
            unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
            if pid == unsafe { GetCurrentProcessId() } {
                found = hwnd as isize;
            }
        }
    }

    if found != 0 {
        MAIN_HWND_RAW.store(found, Ordering::Relaxed);
    }
    found as HWND
}

/// Wakes the winit/eframe main window when it has been hidden via `Visible(false)` (`SW_HIDE`).
/// Without `SW_SHOW`/`SW_SHOWNA`, `RedrawWindow` / `WM_PAINT` is never dispatched on Windows,
/// so `eframe::App::update()` would stay frozen and never drain `TrayAction`.
fn wake_main_window(show_and_focus: bool) {
    let hwnd = find_main_hwnd();
    if hwnd.is_null() {
        return;
    }
    unsafe {
        if show_and_focus {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            SetForegroundWindow(hwnd);
        } else if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOWNA);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    QuickLockMins(u64),
    QuitApp,
}

enum TrayMsg {
    UpdateTooltip(String),
    Balloon { title: String, body: String },
    Shutdown,
}

pub struct SingleInstanceGuard {
    _mutex: HANDLE,
    _show_event: HANDLE,
}

unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self._show_event.is_null() {
            unsafe { CloseHandle(self._show_event) };
        }
        if !self._mutex.is_null() {
            unsafe { CloseHandle(self._mutex) };
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Checks whether another `blocker-ui` instance is already running; if so, signals
/// its wakeup event and returns `true` so this process can exit before spawning a tray icon.
pub fn signal_if_already_running() -> bool {
    let mutex_name = to_wide_null(SINGLE_INSTANCE_MUTEX);
    let mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if mutex.is_null() {
        return false;
    }
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    unsafe { CloseHandle(mutex) };
    if already {
        let ev_name = to_wide_null(SINGLE_INSTANCE_SHOW_EVENT);
        let ev = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr()) };
        if !ev.is_null() {
            unsafe {
                SetEvent(ev);
                CloseHandle(ev);
            }
        }
        return true;
    }
    false
}

/// Ensures only one `blocker-ui` instance runs. If another instance is already running,
/// signals its wakeup event so its window surfaces, and returns `None`.
pub fn acquire_single_instance(ctx: &egui::Context, action_tx: Sender<TrayAction>) -> Option<SingleInstanceGuard> {
    let mutex_name = to_wide_null(SINGLE_INSTANCE_MUTEX);
    let mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if mutex.is_null() {
        return None;
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(mutex) };
        let ev_name = to_wide_null(SINGLE_INSTANCE_SHOW_EVENT);
        let ev = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr()) };
        if !ev.is_null() {
            unsafe {
                SetEvent(ev);
                CloseHandle(ev);
            }
        }
        return None;
    }

    let ev_name = to_wide_null(SINGLE_INSTANCE_SHOW_EVENT);
    let show_event = unsafe { CreateEventW(null(), 0, 0, ev_name.as_ptr()) };
    if !show_event.is_null() {
        let ev_raw = show_event as isize;
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || loop {
            let wait = unsafe { WaitForSingleObject(ev_raw as HANDLE, 500) };
            if wait == 0 {
                wake_main_window(true);
                let _ = action_tx.send(TrayAction::ShowWindow);
                ctx_clone.request_repaint();
            } else if wait == 0xFFFF_FFFF {
                break;
            }
        });
    }

    Some(SingleInstanceGuard {
        _mutex: mutex,
        _show_event: show_event,
    })
}

pub struct TrayController {
    action_rx: Receiver<TrayAction>,
    action_tx: Sender<TrayAction>,
    hwnd_raw: isize,
    msg_tx: Sender<TrayMsg>,
    last_tooltip: String,
}

impl TrayController {
    pub fn spawn(repaint_ctx: egui::Context) -> Self {
        MAIN_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
        let (action_tx, action_rx) = mpsc::channel::<TrayAction>();
        let (msg_tx, msg_rx) = mpsc::channel::<TrayMsg>();
        let (hwnd_tx, hwnd_rx) = mpsc::channel::<isize>();

        let action_tx_thread = action_tx.clone();
        let ctx_thread = repaint_ctx.clone();
        std::thread::spawn(move || {
            run_tray_thread(action_tx_thread, msg_rx, hwnd_tx, ctx_thread);
        });

        let hwnd_raw = hwnd_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or(0);
        TRAY_HWND_RAW.store(hwnd_raw, Ordering::Relaxed);

        Self {
            action_rx,
            action_tx,
            hwnd_raw,
            msg_tx,
            last_tooltip: String::new(),
        }
    }

    pub fn action_sender(&self) -> Sender<TrayAction> {
        self.action_tx.clone()
    }

    pub fn drain_actions(&self) -> Vec<TrayAction> {
        let mut out = Vec::new();
        while let Ok(a) = self.action_rx.try_recv() {
            out.push(a);
        }
        out
    }

    pub fn update_tooltip(&mut self, tooltip: &str) {
        if self.last_tooltip == tooltip || self.hwnd_raw == 0 {
            return;
        }
        self.last_tooltip = tooltip.to_string();
        let _ = self.msg_tx.send(TrayMsg::UpdateTooltip(tooltip.to_string()));
        unsafe { PostMessageW(self.hwnd_raw as HWND, WM_TRAY_UPDATE_TIP, 0, 0) };
    }

    pub fn show_balloon(&self, title: &str, body: &str) {
        if self.hwnd_raw == 0 {
            return;
        }
        let _ = self.msg_tx.send(TrayMsg::Balloon {
            title: title.to_string(),
            body: body.to_string(),
        });
        unsafe { PostMessageW(self.hwnd_raw as HWND, WM_TRAY_BALLOON, 0, 0) };
    }

    pub fn shutdown(&self) {
        if self.hwnd_raw != 0 {
            let _ = self.msg_tx.send(TrayMsg::Shutdown);
            unsafe { PostMessageW(self.hwnd_raw as HWND, WM_TRAY_QUIT, 0, 0) };
        }
    }
}

pub fn play_alert_chime() {
    unsafe {
        MessageBeep(MB_ICONINFORMATION);
    }
}

struct TrayThreadState {
    action_tx: Sender<TrayAction>,
    msg_rx: Receiver<TrayMsg>,
    ctx: egui::Context,
    hicon_raw: isize,
}

fn create_deadbolt_hicon() -> HICON {
    const SIZE: i32 = 32;
    let mut bgra = vec![0u8; (SIZE * SIZE * 4) as usize];
    let set_px = |buf: &mut [u8], x: i32, y: i32, r: u8, g: u8, b: u8, a: u8| {
        if (0..SIZE).contains(&x) && (0..SIZE).contains(&y) {
            let idx = ((y * SIZE + x) * 4) as usize;
            buf[idx] = b;
            buf[idx + 1] = g;
            buf[idx + 2] = r;
            buf[idx + 3] = a;
        }
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            set_px(&mut bgra, x, y, 0x0C, 0x0C, 0x0B, 0xFF);
        }
    }
    for y in 6..26 {
        for x in 6..20 {
            let corner = (x == 6 || x == 19) && (y == 6 || y == 25);
            if !corner {
                set_px(&mut bgra, x, y, 0xE8, 0x5D, 0x2A, 0xFF);
            }
        }
    }
    for y in 13..19 {
        for x in 20..27 {
            set_px(&mut bgra, x, y, 0xE8, 0x5D, 0x2A, 0xFF);
        }
    }
    for y in 10..22 {
        for x in 10..16 {
            let dx = x as f32 - 12.5;
            let dy = y as f32 - 13.0;
            if dx * dx + dy * dy <= 6.25 || (y >= 15 && y <= 21 && (x == 12 || x == 13)) {
                set_px(&mut bgra, x, y, 0x0C, 0x0C, 0x0B, 0xFF);
            }
        }
    }

    let and_mask = vec![0u8; (SIZE * SIZE / 8) as usize];
    unsafe {
        let hbm_color: HBITMAP = CreateBitmap(SIZE, SIZE, 1, 32, bgra.as_ptr().cast());
        let hbm_mask: HBITMAP = CreateBitmap(SIZE, SIZE, 1, 1, and_mask.as_ptr().cast());
        let ii = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii);
        if !hbm_color.is_null() {
            DeleteObject(hbm_color.cast());
        }
        if !hbm_mask.is_null() {
            DeleteObject(hbm_mask.cast());
        }
        icon
    }
}

fn copy_wide_slice(dst: &mut [u16], text: &str) {
    dst.fill(0);
    for (i, ch) in text.encode_utf16().take(dst.len().saturating_sub(1)).enumerate() {
        dst[i] = ch;
    }
}

fn base_nid(hwnd: HWND, hicon: HICON) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.hIcon = hicon;
    nid.uCallbackMessage = WM_TRAY_CALLBACK;
    nid
}

fn show_context_menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let open_w = to_wide_null("Open Deadbolt");
        let q15_w = to_wide_null("Quick Lock 15m");
        let q30_w = to_wide_null("Quick Lock 30m");
        let q60_w = to_wide_null("Quick Lock 1h");
        let quit_w = to_wide_null("Quit UI (Service Keeps Running)");

        AppendMenuW(menu, MF_STRING, CMD_OPEN, open_w.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CMD_QUICK_15, q15_w.as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_QUICK_30, q30_w.as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_QUICK_60, q60_w.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CMD_QUIT, quit_w.as_ptr());

        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}

static TRAY_STATE: std::sync::Mutex<Option<TrayThreadState>> = std::sync::Mutex::new(None);

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_CALLBACK => {
            let ev = (lparam as u32) & 0xFFFF;
            if ev == WM_LBUTTONDBLCLK {
                wake_main_window(true);
                if let Ok(guard) = TRAY_STATE.lock() {
                    if let Some(st) = guard.as_ref() {
                        let _ = st.action_tx.send(TrayAction::ShowWindow);
                        st.ctx.request_repaint();
                    }
                }
            } else if ev == WM_RBUTTONUP {
                show_context_menu(hwnd);
            }
            0
        }
        WM_COMMAND => {
            let cmd = (wparam as usize) & 0xFFFF;
            if let Ok(guard) = TRAY_STATE.lock() {
                if let Some(st) = guard.as_ref() {
                    let act = match cmd {
                        CMD_OPEN => Some(TrayAction::ShowWindow),
                        CMD_QUICK_15 => Some(TrayAction::QuickLockMins(15)),
                        CMD_QUICK_30 => Some(TrayAction::QuickLockMins(30)),
                        CMD_QUICK_60 => Some(TrayAction::QuickLockMins(60)),
                        CMD_QUIT => Some(TrayAction::QuitApp),
                        _ => None,
                    };
                    if let Some(a) = act {
                        wake_main_window(matches!(a, TrayAction::ShowWindow));
                        let _ = st.action_tx.send(a);
                        st.ctx.request_repaint();
                    }
                }
            }
            0
        }
        WM_TRAY_UPDATE_TIP | WM_TRAY_BALLOON | WM_TRAY_QUIT => {
            let mut should_quit = false;
            if let Ok(guard) = TRAY_STATE.lock() {
                if let Some(st) = guard.as_ref() {
                    while let Ok(tm) = st.msg_rx.try_recv() {
                        match tm {
                            TrayMsg::UpdateTooltip(tip) => {
                                let mut nid = base_nid(hwnd, st.hicon_raw as HICON);
                                nid.uFlags = NIF_TIP;
                                copy_wide_slice(&mut nid.szTip, &tip);
                                Shell_NotifyIconW(NIM_MODIFY, &nid);
                            }
                            TrayMsg::Balloon { title, body } => {
                                let mut nid = base_nid(hwnd, st.hicon_raw as HICON);
                                nid.uFlags = NIF_INFO;
                                nid.dwInfoFlags = NIIF_INFO;
                                copy_wide_slice(&mut nid.szInfoTitle, &title);
                                copy_wide_slice(&mut nid.szInfo, &body);
                                Shell_NotifyIconW(NIM_MODIFY, &nid);
                            }
                            TrayMsg::Shutdown => {
                                should_quit = true;
                            }
                        }
                    }
                }
            }
            if should_quit || msg == WM_TRAY_QUIT {
                let nid = base_nid(hwnd, null_mut());
                Shell_NotifyIconW(NIM_DELETE, &nid);
                PostQuitMessage(0);
            }
            0
        }
        WM_DESTROY => {
            let nid = base_nid(hwnd, null_mut());
            Shell_NotifyIconW(NIM_DELETE, &nid);
            PostQuitMessage(0);
            0
        }
        other => {
            let taskbar_msg = WM_TASKBAR_CREATED.load(Ordering::Relaxed);
            if taskbar_msg != 0 && other == taskbar_msg {
                if let Ok(guard) = TRAY_STATE.lock() {
                    if let Some(st) = guard.as_ref() {
                        let mut nid = base_nid(hwnd, st.hicon_raw as HICON);
                        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                        copy_wide_slice(&mut nid.szTip, "Deadbolt");
                        Shell_NotifyIconW(NIM_ADD, &nid);
                    }
                }
                0
            } else {
                DefWindowProcW(hwnd, other, wparam, lparam)
            }
        }
    }
}

fn run_tray_thread(
    action_tx: Sender<TrayAction>,
    msg_rx: Receiver<TrayMsg>,
    hwnd_tx: Sender<isize>,
    ctx: egui::Context,
) {
    let class_name = to_wide_null("DeadboltTrayMessageWindow");
    let hinst = unsafe { GetModuleHandleW(null()) };
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(tray_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
    };
    unsafe { RegisterClassW(&wc) };

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };

    if hwnd.is_null() {
        let _ = hwnd_tx.send(0);
        return;
    }

    let hicon = create_deadbolt_hicon();
    let taskbar_msg = unsafe { RegisterWindowMessageW(to_wide_null("TaskbarCreated").as_ptr()) };
    WM_TASKBAR_CREATED.store(taskbar_msg, Ordering::Relaxed);
    {
        let mut guard = TRAY_STATE.lock().unwrap();
        *guard = Some(TrayThreadState {
            action_tx,
            msg_rx,
            ctx,
            hicon_raw: hicon as isize,
        });
    }

    let mut nid = base_nid(hwnd, hicon);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    copy_wide_slice(&mut nid.szTip, "Deadbolt");
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };

    let _ = hwnd_tx.send(hwnd as isize);

    let mut msg: MSG = unsafe { zeroed() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if !hicon.is_null() {
        unsafe { DestroyIcon(hicon) };
    }
    if let Ok(mut guard) = TRAY_STATE.lock() {
        *guard = None;
    }
}
