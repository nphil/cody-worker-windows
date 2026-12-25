//! Small things of Windows' that several parts need.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, SYSTEMTIME};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

/// A handle that is closed with its owner.
pub struct Handle(pub HANDLE);

// SAFETY: a handle of the kernel may be used from any thread.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: owned by this value alone.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Up to the first zero.
pub fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

/// Milliseconds since 1970.
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// `C:\ProgramData\Cody Worker`: settings, what outlives the service, the log.
pub fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into())).join("Cody Worker")
}

/// The folder the program is in.
pub fn program_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default()
}

/// A time as the PC's clock shows it: `HH:mm`.
pub fn clock(unix: u64) -> String {
    // Windows counts in 100 ns from 1601.
    let ticks = (unix + 11_644_473_600) * 10_000_000;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: both structures live across the calls.
    let converted = unsafe {
        FileTimeToSystemTime(&file, &mut utc).is_ok() && SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_ok()
    };
    if converted { format!("{:02}:{:02}", local.wHour, local.wMinute) } else { "?".into() }
}

/// A program without a console of its own writes to the one that started it, unless it was given somewhere else
/// to write (a pipe, a file).
pub fn use_parents_console() {
    // SAFETY: handles are only read and put back.
    unsafe {
        let had = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|which| (which, GetStdHandle(which)));
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        for (which, handle) in had {
            if let Ok(handle) = handle
                && !handle.0.is_null()
                && handle != INVALID_HANDLE_VALUE
            {
                let _ = SetStdHandle(which, handle);
            }
        }
    }
}
