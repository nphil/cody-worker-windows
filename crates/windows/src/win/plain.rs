//! The small window on a PC without WebView2: the same facts as text, the switch and the way to the page, in Windows'
//! own controls.

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateFontIndirectW, HFONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, CreateWindowExW, GetClientRect, HMENU, MoveWindow, NONCLIENTMETRICSW,
    SPI_GETNONCLIENTMETRICS, SendMessageW, SetWindowTextW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_SETFONT, WS_CHILD, WS_TABSTOP,
    WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::sys::wide;

/// What `WM_COMMAND` says: Escape, the switch, the button.
pub const ESCAPE: usize = 2;
pub const TAKES: usize = 101;
pub const OPEN: usize = 102;
const LINE: i32 = 20;
const EDGE: i32 = 16;
const ROW: i32 = 32;

/// Logical pixels for so many lines of text.
pub fn height(lines: usize) -> i32 {
    EDGE * 4 + LINE * lines.max(1) as i32 + ROW * 2
}

#[derive(Clone, Copy)]
pub struct Plain {
    text: HWND,
    takes: HWND,
    open: HWND,
}

impl Plain {
    pub fn new(parent: HWND) -> Plain {
        let child = |class: PCWSTR, words: PCWSTR, style: u32, id: usize| {
            // SAFETY: a control of this thread's own window; its number stands where a menu would.
            unsafe {
                let instance = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default();
                let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style);
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    words,
                    style,
                    0,
                    0,
                    0,
                    0,
                    Some(parent),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )
                .unwrap_or_default()
            }
        };
        let plain = Plain {
            text: child(w!("STATIC"), w!(""), 0, 100),
            takes: child(w!("BUTTON"), w!("Takes jobs"), BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0, TAKES),
            open: child(w!("BUTTON"), w!("Show everything"), WS_TABSTOP.0, OPEN),
        };
        if let Some(font) = font(parent) {
            for control in [plain.text, plain.takes, plain.open] {
                // SAFETY: the font lives as long as the process.
                unsafe { SendMessageW(control, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1))) };
            }
        }
        plain
    }

    pub fn lay_out(&self, parent: HWND) {
        let mut rect = RECT::default();
        // SAFETY: this thread's own windows.
        unsafe {
            let _ = GetClientRect(parent, &mut rect);
            let dpi = GetDpiForWindow(parent).max(96) as i32;
            let scaled = |v: i32| v * dpi / 96;
            let (edge, row, width) = (scaled(EDGE), scaled(ROW), rect.right - 2 * scaled(EDGE));
            let open = rect.bottom - edge - row;
            let takes = open - row - edge / 2;
            let _ = MoveWindow(self.text, edge, edge, width, takes - 2 * edge, true);
            let _ = MoveWindow(self.takes, edge, takes, width, row, true);
            let _ = MoveWindow(self.open, edge, open, width, row, true);
        }
    }

    pub fn update(&self, lines: &[String], takes: bool) {
        let text = wide(&lines.join("\r\n"));
        // SAFETY: the words live across the call.
        unsafe {
            let _ = SetWindowTextW(self.text, PCWSTR(text.as_ptr()));
            SendMessageW(self.takes, BM_SETCHECK, Some(WPARAM(usize::from(takes))), None);
        }
    }

    /// Whether the switch is on.
    pub fn takes(&self) -> bool {
        // SAFETY: this thread's own control.
        unsafe { SendMessageW(self.takes, BM_GETCHECK, None, None).0 == 1 }
    }
}

/// The font of Windows' own dialogs, for the window's screen. Kept for the life of the process.
fn font(window: HWND) -> Option<HFONT> {
    thread_local! {
        static FONT: std::cell::Cell<(u32, usize)> = const { std::cell::Cell::new((0, 0)) };
    }
    // SAFETY: the structure says its own size.
    unsafe {
        let dpi = GetDpiForWindow(window).max(96);
        let (made_for, made) = FONT.get();
        if made_for == dpi {
            return Some(HFONT(made as *mut _));
        }
        let mut metrics = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, metrics.cbSize, Some((&raw mut metrics).cast()), 0, dpi).ok()?;
        let font = CreateFontIndirectW(&metrics.lfMessageFont);
        FONT.set((dpi, font.0 as usize));
        Some(font)
    }
}
