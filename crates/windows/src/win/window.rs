//! The small window by the clock: made when it is asked for, gone when it is closed, so that the idle icon stays
//! small. Its content is the page's own `window.html`, carried inside the program and shown by WebView2; a PC without
//! WebView2 gets the same facts in Windows' own controls.

use std::cell::RefCell;
use std::ffi::c_void;

use serde::Serialize;
use shared::State;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_COLOR, COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Controller2, ICoreWebView2Environment, ICoreWebView2Settings3,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, WebMessageReceivedEventHandler,
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOW, CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW, GetSysColor, GetSysColorBrush, HDC,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, SetBkColor,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, DestroyWindow, GA_ROOTOWNER, GetAncestor, GetClientRect, GetForegroundWindow,
    HTCLIENT, IsChild, KillTimer, PostMessageW, RegisterClassW, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_ERASEBKGND,
    WM_NCCALCSIZE, WM_NCHITTEST, WM_SETFOCUS, WM_SIZE, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_THICKFRAME,
};
use windows::core::{HRESULT, Interface, PCWSTR, PWSTR, s, w};

use super::plain::{self, Plain};
use super::sys::{self, wide};
use super::tray::WM_ACTION;
use crate::log::log;

include!(concat!(env!("OUT_DIR"), "/page.rs"));

const CLASS: PCWSTR = w!("CodyWorkerWindow");
/// Logical pixels.
const WIDTH: i32 = 380;
const HEIGHT: i32 = 420;
const MARGIN: i32 = 12;
const VK_ESCAPE: u32 = 0x1b;
/// Where the embedded page pretends to live. Nothing goes over a network.
const ORIGIN: &str = "https://cody.window";
/// The page speaks to the program as `window.ipc`.
const BRIDGE: PCWSTR = w!("window.ipc = { postMessage: (m) => window.chrome.webview.postMessage(m) };");

/// What the window shows.
#[derive(Default, Serialize)]
pub struct Shown {
    pub state: State,
    pub connected: bool,
    pub takes: bool,
}

/// What somebody did in the window.
pub enum Action {
    Takes(bool),
    Sleep,
    Stop(String),
    Open(Option<String>),
    Closed,
}

struct Panel {
    hwnd: HWND,
    tray: HWND,
    anchor: RECT,
    /// Logical pixels, as the content asks.
    height: i32,
    controller: Option<ICoreWebView2Controller>,
    view: Option<ICoreWebView2>,
    plain: Option<Plain>,
    shown: Shown,
    /// The last words given to the page.
    told: String,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

/// Never held while Windows or WebView2 is called: they call back.
fn with<T>(act: impl FnOnce(&mut Panel) -> T) -> Option<T> {
    PANEL.with(|panel| panel.try_borrow_mut().ok()?.as_mut().map(act))
}

pub fn is_open() -> bool {
    with(|_| ()).is_some()
}

/// The window, when it is Windows' own controls that fill it.
pub fn plain_window() -> Option<HWND> {
    with(|panel| panel.plain.is_some().then_some(panel.hwnd)).flatten()
}

fn light_apps() -> bool {
    let (mut value, mut size) = (1u32, 4u32);
    // SAFETY: a number of four bytes is asked for.
    let _ = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    value != 0
}

/// The page's ground, as (red, green, blue).
fn canvas() -> (u8, u8, u8) {
    if light_apps() { (0xfa, 0xf4, 0xed) } else { (0x19, 0x17, 0x24) }
}

/// Above the taskbar of the screen the icon is on, at its right end; sizes are that screen's.
fn place(hwnd: HWND, anchor: RECT, height: i32) {
    // SAFETY: only reads about the screen, then moves this thread's own window.
    unsafe {
        let monitor = MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let (mut dpi, mut other) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut other);
        let scaled = |v: i32| v * dpi as i32 / 96;
        let work = info.rcWork;
        let margin = scaled(MARGIN);
        let width = scaled(WIDTH).min(work.right - work.left - 2 * margin);
        let height = scaled(height).min(work.bottom - work.top - 2 * margin);
        // A taskbar on the left or at the top takes the window to its side.
        let x = if anchor.right <= work.left { work.left + margin } else { work.right - width - margin };
        let y = if anchor.bottom <= work.top { work.top + margin } else { work.bottom - height - margin };
        let _ = SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub fn open(tray: HWND, anchor: RECT, shown: Shown) {
    if is_open() {
        return;
    }
    // SAFETY: a window of this thread's own, with its procedure below.
    let hwnd = unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let instance = HINSTANCE(module.0);
        let class = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        // The thick frame, cut away below, is what gets Windows' shadow and rounded corners.
        let made = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS,
            w!("Cody"),
            WS_POPUP | WS_THICKFRAME,
            0,
            0,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(instance),
            None,
        );
        let Ok(hwnd) = made else { return };
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), 4);
        hwnd
    };
    PANEL.with(|panel| {
        *panel.borrow_mut() = Some(Panel {
            hwnd,
            tray,
            anchor,
            height: HEIGHT,
            controller: None,
            view: None,
            plain: None,
            shown,
            told: String::new(),
        });
    });
    place(hwnd, anchor, HEIGHT);
    // SAFETY: the window made above.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    if let Err(why) = start_web(hwnd) {
        fall_back(hwnd, &why);
    }
}

pub fn close() {
    let Some(panel) = PANEL.with(|p| p.try_borrow_mut().ok()?.take()) else { return };
    // SAFETY: this thread's own window and its view.
    unsafe {
        if let Some(controller) = &panel.controller {
            let _ = controller.Close();
        }
        drop(panel.view);
        drop(panel.controller);
        let _ = DestroyWindow(panel.hwnd);
    }
    post(panel.tray, Action::Closed);
}

fn post(tray: HWND, action: Action) {
    let action = Box::into_raw(Box::new(action));
    // SAFETY: the tray's window takes the box back.
    if unsafe { PostMessageW(Some(tray), WM_ACTION, WPARAM(0), LPARAM(action as isize)) }.is_err() {
        // SAFETY: nobody else has it.
        drop(unsafe { Box::from_raw(action) });
    }
}

fn act(action: Action) {
    if let Some(tray) = with(|panel| panel.tray) {
        post(tray, action);
    }
}

/// New facts.
pub fn update(shown: Shown) {
    with(|panel| panel.shown = shown);
    show_facts();
}

fn show_facts() {
    enum To {
        Page(ICoreWebView2, String),
        Controls(Plain, Vec<String>, bool),
    }
    let to = with(|panel| {
        if let Some(plain) = panel.plain {
            return Some(To::Controls(plain, crate::view::lines(&panel.shown.state, panel.shown.connected), panel.shown.takes));
        }
        let view = panel.view.clone()?;
        let json = serde_json::json!({ "state": panel.shown.state, "own": crate::view::OWN, "connected": panel.shown.connected })
            .to_string();
        if json == panel.told {
            return None;
        }
        panel.told = json.clone();
        Some(To::Page(view, format!("window.show && window.show({json})")))
    })
    .flatten();
    match to {
        Some(To::Page(view, script)) => {
            let script = wide(&script);
            let done = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
            // SAFETY: the words live across the call.
            let _ = unsafe { view.ExecuteScript(PCWSTR(script.as_ptr()), &done) };
        }
        Some(To::Controls(plain, lines, takes)) => plain.update(&lines, takes),
        None => {}
    }
}

/// Windows' own controls in the window's place for the page.
fn fall_back(hwnd: HWND, why: &str) {
    log(&format!("WebView2 is not there: {why}"));
    let plain = Plain::new(hwnd);
    let Some((height, anchor)) = with(|panel| {
        panel.plain = Some(plain);
        panel.height = plain::height(crate::view::lines(&panel.shown.state, panel.shown.connected).len());
        (panel.height, panel.anchor)
    }) else {
        return;
    };
    place(hwnd, anchor, height);
    plain.lay_out(hwnd);
    show_facts();
}

type CreateEnvironment = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut c_void, *mut c_void) -> HRESULT;

/// Microsoft's small loader, which lies beside the program.
fn loader() -> Result<CreateEnvironment, String> {
    let path = wide(&sys::program_dir().join("WebView2Loader.dll").to_string_lossy());
    // SAFETY: the full path of the program's own file; the function has the type Microsoft documents.
    unsafe {
        let library = LoadLibraryExW(PCWSTR(path.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH)
            .map_err(|e| format!("WebView2Loader.dll: {e}"))?;
        let function = GetProcAddress(library, s!("CreateCoreWebView2EnvironmentWithOptions"))
            .ok_or("WebView2Loader.dll is not Microsoft's")?;
        Ok(std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateEnvironment>(function))
    }
}

/// Whether `hwnd` is still the window; a closed one's late answers are dropped.
fn still(hwnd: HWND) -> bool {
    with(|panel| panel.hwnd == hwnd) == Some(true)
}

fn start_web(hwnd: HWND) -> Result<(), String> {
    let create = loader()?;
    let data = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("no folder for its data")?)
        .join("Cody Worker")
        .join("window");
    let data = wide(&data.to_string_lossy());
    let made = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, environment| {
        if !still(hwnd) {
            return Ok(());
        }
        match result
            .and_then(|()| environment.ok_or_else(windows::core::Error::empty))
            .and_then(|environment| start_view(hwnd, environment))
        {
            Ok(()) => {}
            Err(e) => fall_back(hwnd, &e.message()),
        }
        Ok(())
    }));
    // SAFETY: the folder's name lives across the call; the handler is counted by COM.
    unsafe { create(PCWSTR::null(), PCWSTR(data.as_ptr()), std::ptr::null_mut(), made.as_raw()) }.ok().map_err(|e| e.message())
}

fn start_view(hwnd: HWND, environment: ICoreWebView2Environment) -> windows::core::Result<()> {
    let with_environment = environment.clone();
    let made = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
        let Some(controller) = controller.filter(|_| result.is_ok()) else {
            if still(hwnd) {
                fall_back(hwnd, "it cannot be started");
            }
            return Ok(());
        };
        if !still(hwnd) {
            // SAFETY: a view nobody wants any more.
            return unsafe { controller.Close() };
        }
        if let Err(e) = set_up(hwnd, &with_environment, controller) {
            fall_back(hwnd, &e.message());
        }
        Ok(())
    }));
    // SAFETY: this thread's own window.
    unsafe { environment.CreateCoreWebView2Controller(hwnd, &made) }
}

fn client(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    // SAFETY: a rectangle is written.
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    rect
}

fn set_up(hwnd: HWND, environment: &ICoreWebView2Environment, controller: ICoreWebView2Controller) -> windows::core::Result<()> {
    let environment = environment.clone();
    // SAFETY: calls on the view made a moment ago, on its own thread.
    let view = unsafe {
        let (r, g, b) = canvas();
        if let Ok(controller) = controller.cast::<ICoreWebView2Controller2>() {
            controller.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: r, G: g, B: b })?;
        }
        controller.SetBounds(client(hwnd))?;
        let view = controller.CoreWebView2()?;
        let settings = view.Settings()?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        if let Ok(settings) = settings.cast::<ICoreWebView2Settings3>() {
            settings.SetAreBrowserAcceleratorKeysEnabled(false)?;
        }
        let mut token = 0;

        let escape = AcceleratorKeyPressedEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let (mut key, mut kind) = (0, COREWEBVIEW2_KEY_EVENT_KIND::default());
            args.VirtualKey(&mut key)?;
            args.KeyEventKind(&mut kind)?;
            if key == VK_ESCAPE && kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
                args.SetHandled(true)?;
                if let Some(window) = with(|panel| panel.hwnd) {
                    PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0))?;
                }
            }
            Ok(())
        }));
        controller.add_AcceleratorKeyPressed(&escape, &mut token)?;

        view.AddWebResourceRequestedFilter(w!("https://cody.window/*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        let carried = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut address = PWSTR::null();
            args.Request()?.Uri(&mut address)?;
            let address = take_pwstr(address);
            let path = address.strip_prefix(ORIGIN).unwrap_or("").split(['?', '#']).next().unwrap_or("");
            let answer = match PAGE.iter().find(|(name, ..)| *name == path) {
                Some((_, kind, bytes)) => {
                    let stream = SHCreateMemStream(Some(bytes));
                    let header = wide(&format!("Content-Type: {kind}"));
                    environment.CreateWebResourceResponse(stream.as_ref(), 200, w!("OK"), PCWSTR(header.as_ptr()))?
                }
                None => environment.CreateWebResourceResponse(None, 404, w!("Not Found"), PCWSTR::null())?,
            };
            args.SetResponse(&answer)
        }));
        view.add_WebResourceRequested(&carried, &mut token)?;

        // The window shows what the program carries and nothing else.
        let stay = NavigationStartingEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut address = PWSTR::null();
            args.Uri(&mut address)?;
            if !take_pwstr(address).starts_with("https://cody.window/") {
                args.SetCancel(true)?;
            }
            Ok(())
        }));
        view.add_NavigationStarting(&stay, &mut token)?;
        let no_windows =
            NewWindowRequestedEventHandler::create(Box::new(|_, args| args.map_or(Ok(()), |args| args.SetHandled(true))));
        view.add_NewWindowRequested(&no_windows, &mut token)?;

        let heard = WebMessageReceivedEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut words = PWSTR::null();
            args.TryGetWebMessageAsString(&mut words)?;
            hear(&take_pwstr(words));
            Ok(())
        }));
        view.add_WebMessageReceived(&heard, &mut token)?;

        let bridged = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
        view.AddScriptToExecuteOnDocumentCreated(BRIDGE, &bridged)?;
        view
    };
    with(|panel| {
        panel.controller = Some(controller.clone());
        panel.view = Some(view.clone());
    });
    // SAFETY: as above.
    unsafe {
        view.Navigate(w!("https://cody.window/window.html"))?;
        controller.SetIsVisible(true)?;
        controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
    }
}

/// What the page says.
fn hear(words: &str) {
    let Ok(message) = serde_json::from_str::<serde_json::Value>(words) else { return };
    match message["do"].as_str() {
        Some("ready") => {
            with(|panel| panel.told.clear());
            show_facts();
        }
        Some("size") => {
            let Some(height) = message["height"].as_f64().filter(|h| *h >= 40.0) else { return };
            if let Some((hwnd, anchor, height)) = with(|panel| {
                panel.height = height.min(2000.0).ceil() as i32;
                (panel.hwnd, panel.anchor, panel.height)
            }) {
                place(hwnd, anchor, height);
            }
        }
        Some("takes") => {
            if let Some(on) = message["on"].as_bool() {
                act(Action::Takes(on));
            }
        }
        Some("sleep") => act(Action::Sleep),
        Some("stop") => {
            if let Some(job) = message["job"].as_str() {
                act(Action::Stop(job.into()));
            }
        }
        Some("open") => act(Action::Open(message["job"].as_str().map(str::to_string))),
        _ => {}
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    const TIMER: usize = 1;
    match message {
        // No frame is drawn: the whole window is the content.
        WM_NCCALCSIZE if wparam.0 != 0 => LRESULT(0),
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_ACTIVATE => {
            if wparam.0 as u32 & 0xffff == WA_INACTIVE {
                // SAFETY: this thread's own window. Who has the focus is known a moment later.
                unsafe { SetTimer(Some(hwnd), TIMER, 60, None) };
            }
            // SAFETY: Windows gives the focus to the window.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_TIMER if wparam.0 == TIMER => {
            // SAFETY: only reads and this thread's own window.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER);
                let front = GetForegroundWindow();
                if front != hwnd && !IsChild(hwnd, front).as_bool() && GetAncestor(front, GA_ROOTOWNER) != hwnd {
                    close();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close();
            LRESULT(0)
        }
        WM_SIZE => {
            if let Some(controller) = with(|panel| panel.controller.clone()).flatten() {
                // SAFETY: the view on its own thread.
                let _ = unsafe { controller.SetBounds(client(hwnd)) };
            } else if let Some(plain) = with(|panel| panel.plain).flatten() {
                plain.lay_out(hwnd);
            }
            LRESULT(0)
        }
        WM_SETFOCUS => {
            if let Some(controller) = with(|panel| panel.controller.clone()).flatten() {
                // SAFETY: as above.
                let _ = unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match (with(|panel| panel.plain).flatten(), wparam.0 & 0xffff) {
                (Some(_), plain::ESCAPE) => close(),
                (Some(plain), plain::TAKES) => act(Action::Takes(plain.takes())),
                (Some(_), plain::OPEN) => act(Action::Open(None)),
                _ => {}
            }
            LRESULT(0)
        }
        // The plain window's words and switch lie on the window's own colour, not on a dialog's grey.
        WM_CTLCOLORSTATIC => {
            // SAFETY: the context Windows gave for this message.
            unsafe {
                SetBkColor(HDC(wparam.0 as *mut _), windows::Win32::Foundation::COLORREF(GetSysColor(COLOR_WINDOW)));
                LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
            }
        }
        WM_ERASEBKGND => {
            let dc = HDC(wparam.0 as *mut _);
            let rect = client(hwnd);
            // SAFETY: the context Windows gave for this message.
            unsafe {
                if plain_window().is_some() {
                    FillRect(dc, &rect, GetSysColorBrush(COLOR_WINDOW));
                } else {
                    let (r, g, b) = canvas();
                    let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(
                        u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16,
                    ));
                    FillRect(dc, &rect, brush);
                    let _ = DeleteObject(brush.into());
                }
            }
            LRESULT(1)
        }
        // SAFETY: everything else is Windows' to do.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}
