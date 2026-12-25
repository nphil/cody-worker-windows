//! Windows around the machine: games and streams, who sits at the PC, memory, readings, staying awake. Asked twice a
//! second, so nothing here starts a process, and only a program not seen before is opened to learn its name.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use shared::Disk;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SUCCESS, FILETIME, HLOCAL, LocalFree};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCollectQueryData,
    PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerGetActiveScheme, PowerRequestSystemRequired, PowerSetRequest,
};
use windows::Win32::System::ProcessStatus::K32EnumProcesses;
use windows::Win32::System::Registry::{HKEY_USERS, RRF_RT_REG_DWORD, RegEnumKeyExW, RegGetValueW};
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSINFOW, WTSQuerySessionInformationW, WTSSessionInfo,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows::Win32::System::Threading::{
    GetSystemTimes, OpenEventW, OpenProcess, POWER_REQUEST_CONTEXT_SIMPLE_STRING, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, REASON_CONTEXT, REASON_CONTEXT_0, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::core::{GUID, PCWSTR, PWSTR, w};

use super::sys::{Handle, text, wide};
use crate::keeper::{Readings, World};
use crate::log::log;
use crate::punktfunk;

/// Somebody used the PC within this long.
const IN_USE: Duration = Duration::from_secs(5 * 60);
/// The account the TV's games run in. It has no tray icon and rests behind black screens; a game in it is seen by
/// the signs of a game.
const GAMES_ACCOUNT: &str = "Game";
/// Programs that run while a game does.
const GAME_PROGRAMS: [&str; 3] = ["play.exe", "Longshot.exe", "longshot-game.exe"];
/// Windows' "High performance" power plan, which the games' program switches on while the TV plays.
const HIGH_PERFORMANCE: GUID = GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
/// How often a program's name is asked anew: Windows gives the number of a program that ended to another.
const FORGET_EVERY: Duration = Duration::from_secs(10);
const STREAM_EVERY: Duration = Duration::from_secs(3);

/// The disk the machine's files are on, filled in once the machine is found.
pub type MachineDisk = Arc<Mutex<Option<PathBuf>>>;

/// Whether somebody watches this PC from afar, asked beside the keeper so that a slow answer holds nothing up.
#[derive(Default)]
struct Stream {
    wanted: AtomicBool,
    on: AtomicBool,
}

pub struct WinWorld {
    programs: HashMap<u32, Option<&'static str>>,
    pids: Vec<u32>,
    forgot: Instant,
    stream: Arc<Stream>,
    /// The thread that asks Punktfunk.
    asks: std::thread::Thread,
    told_idle: Option<(Duration, Instant)>,
    awake: Option<Handle>,
    disk: MachineDisk,
    load: Load,
}

impl WinWorld {
    pub fn new(disk: MachineDisk) -> Self {
        let stream = Arc::new(Stream::default());
        let asked = stream.clone();
        let folder = PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into())).join("punktfunk");
        let asks = std::thread::spawn(move || {
            loop {
                let on = asked.wanted.load(Ordering::Relaxed) && punktfunk::streaming(&folder);
                asked.on.store(on, Ordering::Relaxed);
                std::thread::park_timeout(STREAM_EVERY);
            }
        });
        let asks = asks.thread().clone();
        WinWorld {
            programs: HashMap::new(),
            pids: vec![0; 1024],
            forgot: Instant::now(),
            stream,
            asks,
            told_idle: None,
            awake: None,
            disk,
            load: Load::new(),
        }
    }

    /// The first of the games' programs that runs.
    fn program(&mut self) -> Option<&'static str> {
        let count = loop {
            let mut bytes = 0;
            // SAFETY: the buffer is as long as said.
            if !unsafe { K32EnumProcesses(self.pids.as_mut_ptr(), (self.pids.len() * 4) as u32, &mut bytes) }.as_bool() {
                return None;
            }
            let count = bytes as usize / 4;
            if count < self.pids.len() {
                break count;
            }
            self.pids.resize(self.pids.len() * 2, 0);
        };
        let pids = &self.pids[..count];
        if self.forgot.elapsed() >= FORGET_EVERY {
            self.forgot = Instant::now();
            self.programs.clear();
        }
        let mut found = None;
        for &pid in pids {
            let name = *self.programs.entry(pid).or_insert_with(|| game_program(pid));
            found = found.or(name);
        }
        if self.programs.len() > pids.len() * 2 {
            self.programs.retain(|pid, _| pids.contains(pid));
        }
        found
    }
}

fn game_program(pid: u32) -> Option<&'static str> {
    // SAFETY: the handle is closed by its owner, the buffer is as long as said.
    unsafe {
        let process = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut path = [0u16; 512];
        let mut length = path.len() as u32;
        QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length).ok()?;
        let path = String::from_utf16_lossy(&path[..length as usize]);
        let name = path.rsplit('\\').next()?;
        GAME_PROGRAMS.into_iter().find(|game| game.eq_ignore_ascii_case(name))
    }
}

/// The games' program says so itself, by an event that is there exactly while the TV plays.
fn tv_plays() -> bool {
    // SAFETY: the name is a constant.
    match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Global\\LumaGame TV")) } {
        Ok(event) => {
            drop(Handle(event));
            true
        }
        Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
    }
}

/// What Steam says it runs, in any account that is signed in.
fn steam_game() -> Option<u32> {
    let mut index = 0;
    loop {
        let mut name = [0u16; 256];
        let mut length = name.len() as u32;
        // SAFETY: the buffers are as long as said.
        let listed =
            unsafe { RegEnumKeyExW(HKEY_USERS, index, Some(PWSTR(name.as_mut_ptr())), &mut length, None, None, None, None) };
        if listed != ERROR_SUCCESS {
            return None;
        }
        index += 1;
        let account = String::from_utf16_lossy(&name[..length as usize]);
        if !account.starts_with("S-1-5-21-") || account.ends_with("_Classes") {
            continue;
        }
        let key = wide(&format!("{account}\\Software\\Valve\\Steam"));
        let (mut id, mut size) = (0u32, 4u32);
        // SAFETY: a number of four bytes is asked for.
        let read = unsafe {
            RegGetValueW(
                HKEY_USERS,
                PCWSTR(key.as_ptr()),
                w!("RunningAppID"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut id).cast()),
                Some(&mut size),
            )
        };
        if read == ERROR_SUCCESS && id != 0 {
            return Some(id);
        }
    }
}

fn full_speed() -> bool {
    let mut plan = std::ptr::null_mut();
    // SAFETY: Windows allocates the answer, which is freed here.
    unsafe {
        if PowerGetActiveScheme(None, &mut plan) != ERROR_SUCCESS {
            return false;
        }
        let high = *plan == HIGH_PERFORMANCE;
        LocalFree(Some(HLOCAL(plan.cast())));
        high
    }
}

/// Who is at the screen, and since his last key or move of the mouse as far as Windows says.
fn console() -> Option<(String, Option<Duration>)> {
    // SAFETY: the answer is read within its size and freed.
    unsafe {
        let session = WTSGetActiveConsoleSessionId();
        if session == u32::MAX {
            return None;
        }
        let mut answer = PWSTR::null();
        let mut bytes = 0;
        WTSQuerySessionInformationW(Some(WTS_CURRENT_SERVER_HANDLE), session, WTSSessionInfo, &mut answer, &mut bytes).ok()?;
        let info = (bytes as usize >= size_of::<WTSINFOW>()).then(|| {
            let info = &*answer.0.cast::<WTSINFOW>();
            // Often 0 for the screen at the PC itself; then the tray icon says it.
            let idle = (info.LastInputTime > 0)
                .then(|| Duration::from_nanos((info.CurrentTime - info.LastInputTime).max(0) as u64 * 100));
            (text(&info.UserName), idle)
        });
        WTSFreeMemory(answer.0.cast());
        info.filter(|(user, _)| !user.is_empty())
    }
}

fn memory() -> MEMORYSTATUSEX {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure says its own size.
    let _ = unsafe { GlobalMemoryStatusEx(&mut status) };
    status
}

/// The load of the real processors. With Hyper-V, Windows' own counters see only its own share of them, so the
/// hypervisor's are asked first.
struct Load {
    hypervisor: Option<(PDH_HQUERY, PDH_HCOUNTER)>,
    last: Option<(u64, u64)>,
}

// SAFETY: the query is used by the one thread that owns this value.
unsafe impl Send for Load {}

impl Load {
    fn new() -> Load {
        let mut query = PDH_HQUERY::default();
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: the handles are filled in by the calls.
        let found = unsafe {
            PdhOpenQueryW(PCWSTR::null(), 0, &mut query) == 0
                && PdhAddEnglishCounterW(
                    query,
                    w!("\\Hyper-V Hypervisor Logical Processor(_Total)\\% Total Run Time"),
                    0,
                    &mut counter,
                ) == 0
                && PdhCollectQueryData(query) == 0
        };
        Load { hypervisor: found.then_some((query, counter)), last: None }
    }

    /// 0 to 1, since the last asking.
    fn read(&mut self) -> Option<f32> {
        if let Some((query, counter)) = self.hypervisor {
            let mut value = PDH_FMT_COUNTERVALUE::default();
            // SAFETY: the handles are this value's own.
            let ok = unsafe {
                PdhCollectQueryData(query) == 0 && PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut value) == 0
            };
            // SAFETY: a double was asked for.
            return ok.then(|| (unsafe { value.Anonymous.doubleValue } / 100.0).clamp(0.0, 1.0) as f32);
        }
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        // SAFETY: three structures that live across the call.
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        // Kernel time counts the idle time, too.
        let now = (ticks(idle), ticks(kernel) + ticks(user));
        let before = self.last.replace(now)?;
        let all = now.1.saturating_sub(before.1);
        (all > 0).then(|| (1.0 - now.0.saturating_sub(before.0) as f32 / all as f32).clamp(0.0, 1.0))
    }
}

impl World for WinWorld {
    fn game(&mut self) -> Option<String> {
        if tv_plays() {
            return Some("the TV plays".into());
        }
        if let Some(program) = self.program() {
            return Some(format!("{program} is running"));
        }
        if let Some(id) = steam_game() {
            return Some(format!("Steam runs game {id}"));
        }
        if full_speed() {
            return Some("the PC runs at full speed for a game".into());
        }
        self.stream.on.load(Ordering::Relaxed).then(|| "somebody watches this PC's stream".into())
    }

    fn watch_stream(&mut self, on: bool) {
        // Ask at once when it begins to matter.
        if !self.stream.wanted.swap(on, Ordering::Relaxed) && on {
            self.asks.unpark();
        }
    }

    fn told_idle(&mut self, ms: u64) {
        self.told_idle = Some((Duration::from_millis(ms), Instant::now()));
    }

    fn in_use(&mut self) -> bool {
        let Some((user, windows)) = console() else { return false };
        // The tray icon's word is good for a little while.
        let tray = self.told_idle.filter(|(_, at)| at.elapsed() < Duration::from_secs(30)).map(|(idle, at)| idle + at.elapsed());
        match [windows, tray].into_iter().flatten().min() {
            Some(idle) => idle < IN_USE,
            // Nothing known: somebody, unless it is the account that only rests.
            None => !user.eq_ignore_ascii_case(GAMES_ACCOUNT),
        }
    }

    fn free_memory(&mut self) -> u64 {
        memory().ullAvailPhys
    }

    fn stay_awake(&mut self, on: bool) {
        if on && self.awake.is_none() {
            let mut reason = wide("The Linux machine works for Cody or the forge");
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 { SimpleReasonString: PWSTR(reason.as_mut_ptr()) },
            };
            // SAFETY: Windows copies the words during the call.
            match unsafe { PowerCreateRequest(&context) } {
                Ok(request) => self.awake = Some(Handle(request)),
                Err(e) => log(&format!("Windows cannot be kept awake: {e}")),
            }
        }
        let Some(request) = &self.awake else { return };
        // SAFETY: the request is this value's own.
        let done = unsafe {
            if on {
                PowerSetRequest(request.0, PowerRequestSystemRequired)
            } else {
                PowerClearRequest(request.0, PowerRequestSystemRequired)
            }
        };
        if let Err(e) = done {
            log(&format!("Windows cannot be kept awake: {e}"));
        }
    }

    fn readings(&mut self) -> Readings {
        let memory = memory();
        let disk = self.disk.lock().ok().and_then(|d| d.clone()).and_then(|path| {
            // The drive, as `F:\`.
            let root = wide(&format!("{}\\", path.to_str()?.get(..2)?));
            let (mut free, mut total) = (0, 0);
            // SAFETY: the name and the numbers live across the call.
            unsafe { GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), Some(&mut free), Some(&mut total), None) }.ok()?;
            Some(Disk { free, total })
        });
        Readings {
            cpu: self.load.read(),
            mem: (memory.ullTotalPhys > 0).then_some((1.0 - memory.ullAvailPhys as f64 / memory.ullTotalPhys as f64) as f32),
            disk,
        }
    }
}
