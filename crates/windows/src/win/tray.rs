//! The icon by the clock, in the signed-in user's own session: what the PC is at, a left click for the small window,
//! a right click for a short menu. It learns everything from the service over the pipe.

use std::cell::RefCell;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, HICON, ICONINFO, IsDialogMessageW, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SW_SHOWNORMAL,
    SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_APP,
    WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_NULL, WM_SETTINGCHANGE, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use super::pipe;
use super::sys::wide;
use super::window::{self, Action, Shown};
use crate::icons::{self, Mark};
use crate::view;
use crate::wire::{Request, Status};

const CLASS: PCWSTR = w!("CodyWorkerTray");
const WM_ICON: u32 = WM_APP + 1;
const WM_STATUS: u32 = WM_APP + 2;
pub const WM_ACTION: u32 = WM_APP + 3;
const WM_SHOW: u32 = WM_APP + 4;
/// A key on the icon chosen, as `NIN_SELECT` is a click.
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
const ICON: u32 = 1;
const EVERY: Duration = Duration::from_secs(2);
const EVERY_OPEN: Duration = Duration::from_secs(1);

struct Tray {
    hwnd: HWND,
    status: Option<Box<Status>>,
    /// What the icon shows now: its mark, on a light taskbar, its size and its words.
    shown: Option<(Mark, bool, u32, String)>,
    added: bool,
    icon: HICON,
    closed: Option<Instant>,
    /// Asks the poller to look again at once; with `true` while the window is open.
    poke: Sender<bool>,
    taskbar_created: u32,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

fn with<T>(act: impl FnOnce(&mut Tray) -> T) -> Option<T> {
    TRAY.with(|tray| tray.try_borrow_mut().ok()?.as_mut().map(act))
}

/// `--not NAME`: not for that account. `--show`: with the small window.
pub fn run(words: &[String]) -> Result<(), String> {
    let show = words.iter().any(|w| w == "--show");
    let not = words.iter().position(|w| w == "--not").and_then(|at| words.get(at + 1));
    let user = std::env::var("USERNAME").unwrap_or_default();
    if not.is_some_and(|name| name.eq_ignore_ascii_case(&user)) {
        return Ok(());
    }
    let fail = |e: windows::core::Error| format!("the icon by the clock cannot be shown: {e}");
    // SAFETY: the mutex is kept until the process ends; the window and its procedure live on this thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _one = CreateMutexW(None, false, w!("Local\\CodyWorkerTray")).map_err(fail)?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if show && let Ok(other) = FindWindowW(CLASS, PCWSTR::null()) {
                let _ = PostMessageW(Some(other), WM_SHOW, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        let instance = HINSTANCE(GetModuleHandleW(None).map_err(fail)?.0);
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&class);
        // A window nobody sees: it hears the taskbar and Windows' broadcasts.
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Cody Worker"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
        .map_err(fail)?;
        let (poke, poked) = channel();
        TRAY.with(|tray| {
            *tray.borrow_mut() = Some(Tray {
                hwnd,
                status: None,
                shown: None,
                added: false,
                icon: HICON::default(),
                closed: None,
                poke,
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            });
        });
        refresh();
        poll(hwnd, poked);
        if show {
            let _ = PostMessageW(Some(hwnd), WM_SHOW, WPARAM(0), LPARAM(0));
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            // The plain window's keys (Tab, Escape) are a dialog's.
            if window::plain_window().is_some_and(|w| IsDialogMessageW(w, &message).as_bool()) {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

/// Asks the service how things are, and tells the window's thread.
fn poll(hwnd: HWND, poked: std::sync::mpsc::Receiver<bool>) {
    let to = hwnd.0 as usize;
    std::thread::spawn(move || {
        let mut open = false;
        loop {
            let status = pipe::call(&Request::Status { idle_ms: idle_ms(), full: false }).ok().and_then(|reply| reply.status);
            let status = Box::into_raw(Box::new(status));
            // SAFETY: the window's thread takes the box back.
            if unsafe { PostMessageW(Some(HWND(to as *mut _)), WM_STATUS, WPARAM(0), LPARAM(status as isize)) }.is_err() {
                // SAFETY: nobody else has it.
                drop(unsafe { Box::from_raw(status) });
            }
            match poked.recv_timeout(if open { EVERY_OPEN } else { EVERY }) {
                Ok(now) => open = now,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return,
            }
        }
    });
}

/// Since the last key or move of the mouse in this session.
fn idle_ms() -> Option<u64> {
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: the structure says its own size.
    unsafe { GetLastInputInfo(&mut last).as_bool().then(|| u64::from(GetTickCount().wrapping_sub(last.dwTime))) }
}

fn light_taskbar() -> bool {
    let (mut value, mut size) = (0u32, 4u32);
    // SAFETY: a number of four bytes is asked for.
    let _ = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    value == 1
}

/// The size of an icon by the clock, on the screen the taskbar is on.
fn icon_size() -> u32 {
    // SAFETY: only reads.
    unsafe {
        let dpi = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).map_or(96, |taskbar| GetDpiForWindow(taskbar).max(96));
        GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16) as u32
    }
}

fn make_icon(mark: Mark, size: u32, light: bool) -> Option<HICON> {
    let pixels = icons::tray(mark, size, light);
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size as i32,
        // From the top down.
        biHeight: -(size as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
    let mask = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
    // SAFETY: the bitmap's memory is as large as the picture; Windows copies both bitmaps into the icon.
    unsafe {
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let to = std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixels.len());
        for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(pixels.as_chunks::<4>().0) {
            *to = [from[2], from[1], from[0], from[3]];
        }
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

/// Puts the icon by the clock, or changes it when something it says has changed.
fn refresh() {
    let light = light_taskbar();
    let size = icon_size();
    with(|tray| {
        let (mark, tip) = match &tray.status {
            Some(s) => (
                view::mark(&s.state, s.connected, s.playing.is_some()),
                view::tooltip(&s.state, s.connected, s.takes, s.playing.as_deref()),
            ),
            None => (Mark::Offline, "Not connected".to_string()),
        };
        let now = (mark, light, size, tip);
        if tray.added && tray.shown.as_ref() == Some(&now) {
            return;
        }
        let Some(icon) = make_icon(now.0, size, light) else { return };
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: tray.hwnd,
            uID: ICON,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_ICON,
            hIcon: icon,
            ..Default::default()
        };
        let words = wide(&now.3);
        let length = words.len().min(data.szTip.len() - 1);
        data.szTip[..length].copy_from_slice(&words[..length]);
        // SAFETY: the structure is filled in and lives across the calls.
        unsafe {
            if !tray.added || !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                tray.added = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
            }
            if !tray.icon.is_invalid() {
                let _ = DestroyIcon(tray.icon);
            }
        }
        tray.icon = icon;
        tray.shown = Some(now);
    });
}

fn shown() -> Shown {
    with(|tray| match &tray.status {
        Some(s) => Shown { state: s.state.clone(), connected: s.connected, takes: s.takes },
        None => Shown { state: Default::default(), connected: false, takes: false },
    })
    .unwrap_or_default()
}

/// Where the icon is, or the mouse when Windows does not say.
fn anchor(hwnd: HWND) -> RECT {
    let identifier =
        NOTIFYICONIDENTIFIER { cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: hwnd, uID: ICON, ..Default::default() };
    // SAFETY: only reads.
    unsafe {
        Shell_NotifyIconGetRect(&identifier).unwrap_or_else(|_| {
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            RECT { left: at.x, top: at.y, right: at.x, bottom: at.y }
        })
    }
}

fn open_window(hwnd: HWND) {
    with(|tray| tray.poke.send(true));
    window::open(hwnd, anchor(hwnd), shown());
}

fn toggle_window(hwnd: HWND) {
    if window::is_open() {
        window::close();
        return;
    }
    // The click on the icon has just closed it by taking the focus away.
    if with(|tray| tray.closed.is_some_and(|at| at.elapsed() < Duration::from_millis(400))) == Some(true) {
        return;
    }
    open_window(hwnd);
}

/// Sends the service a wish without waiting here for it: saving the machine takes a while.
fn ask(request: Request) {
    let Some(poke) = with(|tray| tray.poke.clone()) else { return };
    let open = window::is_open();
    std::thread::spawn(move || {
        let _ = pipe::call(&request);
        let _ = poke.send(open);
    });
}

fn open_page(job: Option<String>) {
    let Some(Some(url)) = with(|tray| tray.status.as_ref().map(|s| s.url.clone())) else { return };
    if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
        return;
    }
    let job = job.filter(|j| j.bytes().all(|b| b.is_ascii_alphanumeric() || b":-_.".contains(&b)));
    let address = wide(&job.map_or_else(|| url.clone(), |job| format!("{url}/#job={job}")));
    // SAFETY: the address lives across the call; it is a web address, which Windows hands to the browser.
    unsafe { ShellExecuteW(None, w!("open"), PCWSTR(address.as_ptr()), None, None, SW_SHOWNORMAL) };
}

fn menu(hwnd: HWND) {
    let takes = with(|tray| tray.status.as_ref().map(|s| s.takes)).flatten();
    // SAFETY: the menu is this function's own.
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        if let Some(takes) = takes {
            let _ = AppendMenuW(menu, MF_STRING | if takes { MF_CHECKED } else { Default::default() }, 1, w!("Takes jobs"));
        }
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("Show everything"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, 3, w!("Quit"));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Or the menu stays open when one clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen.0
    };
    match chosen {
        1 => ask(Request::Takes { on: takes != Some(true) }),
        2 => open_page(None),
        3 => {
            window::close();
            // SAFETY: the window is this thread's own.
            unsafe { PostQuitMessage(0) };
            remove_icon();
        }
        _ => {}
    }
}

fn remove_icon() {
    with(|tray| {
        let data =
            NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: tray.hwnd, uID: ICON, ..Default::default() };
        // SAFETY: names the icon to take away.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        tray.added = false;
    });
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_ICON => {
            match lparam.0 as u32 & 0xffff {
                NIN_SELECT | NIN_KEYSELECT => toggle_window(hwnd),
                WM_CONTEXTMENU => menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_STATUS => {
            // SAFETY: the box the poller made for this message.
            let status = unsafe { Box::from_raw(lparam.0 as *mut Option<Box<Status>>) };
            with(|tray| tray.status = *status);
            refresh();
            if window::is_open() {
                window::update(shown());
            }
            LRESULT(0)
        }
        WM_ACTION => {
            // SAFETY: the box the window made for this message.
            let action = unsafe { Box::from_raw(lparam.0 as *mut Action) };
            match *action {
                Action::Takes(on) => ask(Request::Takes { on }),
                Action::Sleep => ask(Request::Sleep),
                Action::Stop(job) => ask(Request::Stop { job }),
                Action::Open(job) => {
                    window::close();
                    open_page(job);
                }
                Action::Closed => {
                    with(|tray| {
                        tray.closed = Some(Instant::now());
                        tray.poke.send(false)
                    });
                }
            }
            LRESULT(0)
        }
        WM_SHOW => {
            if !window::is_open() {
                open_window(hwnd);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            refresh();
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_icon();
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => {
            // Explorer started anew and forgot every icon.
            if with(|tray| tray.taskbar_created) == Some(message) {
                with(|tray| tray.added = false);
                refresh();
                return LRESULT(0);
            }
            // SAFETY: everything else is Windows' to do.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
    }
}
