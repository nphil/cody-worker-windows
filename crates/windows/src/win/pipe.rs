//! The named pipe between the service and whoever is signed in: one line of JSON asked, one answered. Who may
//! connect is the pipe's own list; what each may ask is decided by whether he is an administrator.

use std::fs::File;
use std::io::{BufReader, ErrorKind};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    RevertToSelf, SECURITY_ATTRIBUTES, WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientSessionId, ImpersonateNamedPipeClient,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, PeekNamedPipe,
    WaitNamedPipeW,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::core::PCWSTR;

use super::sys::wide;
use crate::agent::Msg;
use crate::log::log;
use crate::wire::{self, Reply, Request};

/// Connections served at once.
const BUSY: usize = 24;
/// Read and write without the right to add a pipe of the name: what [`wire::SDDL`] gives whoever is signed in.
const CLIENT_RIGHTS: u32 = 0x12019b;

/// Listens until the process ends.
pub fn serve(messages: Sender<Msg>) {
    std::thread::spawn(move || {
        let name = wide(wire::PIPE);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // The system owns the pipe, so that a client can tell it from a pipe somebody else made first.
        let sddl = wide(&format!("O:SY{}", wire::SDDL));
        // SAFETY: the descriptor is kept for as long as the process listens.
        if let Err(e) = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut descriptor, None)
        } {
            return log(&format!("the pipe cannot be made: {e}"));
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let open = Arc::new(AtomicUsize::new(0));
        let mut first = true;
        loop {
            let mode = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { Default::default() };
            // SAFETY: the name and the attributes live across the call.
            let pipe = unsafe {
                CreateNamedPipeW(
                    PCWSTR(name.as_ptr()),
                    mode,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    256 * 1024,
                    4 * 1024,
                    0,
                    Some(&attributes),
                )
            };
            if pipe.is_invalid() {
                log(&format!("the pipe cannot be made: {}", windows::core::Error::from_thread()));
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            first = false;
            // SAFETY: the handle becomes the file's own.
            let file = unsafe { File::from_raw_handle(pipe.0) };
            // SAFETY: a pipe just made; one that was connected before the call is connected too.
            let connected = unsafe { ConnectNamedPipe(pipe, None) };
            if connected.is_err_and(|e| e.code() != ERROR_PIPE_CONNECTED.to_hresult()) {
                continue;
            }
            if open.load(Ordering::Relaxed) >= BUSY {
                continue;
            }
            open.fetch_add(1, Ordering::Relaxed);
            let (messages, open) = (messages.clone(), open.clone());
            std::thread::spawn(move || {
                answer(file, &messages);
                open.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
}

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

/// Waits until a whole line can be read without waiting for more of it, or until the other side goes.
fn line_is_there(file: &File, patience: Duration) -> bool {
    let start = Instant::now();
    let mut buffer = [0u8; 4096];
    while start.elapsed() < patience {
        let (mut read, mut available) = (0, 0);
        // SAFETY: the buffer is as long as said.
        let peeked = unsafe {
            PeekNamedPipe(
                handle(file),
                Some(buffer.as_mut_ptr().cast()),
                buffer.len() as u32,
                Some(&mut read),
                Some(&mut available),
                None,
            )
        };
        if peeked.is_err() {
            return false;
        }
        if buffer[..read as usize].contains(&b'\n') {
            return true;
        }
        if available as usize >= buffer.len() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// Whether the one on the other end is an administrator with his rights switched on.
fn is_admin(file: &File) -> bool {
    let mut sid = [0u8; 68];
    let mut size = sid.len() as u32;
    let admins = PSID(sid.as_mut_ptr().cast());
    // SAFETY: the buffer holds the largest possible name; the thread is itself again before anything else is done.
    unsafe {
        if CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(admins), &mut size).is_err()
            || ImpersonateNamedPipeClient(handle(file)).is_err()
        {
            return false;
        }
        let mut member = Default::default();
        let checked = CheckTokenMembership(None, admins, &mut member);
        if RevertToSelf().is_err() {
            // The service must not go on as somebody else.
            std::process::exit(1);
        }
        checked.is_ok() && member.as_bool()
    }
}

/// The client sits at the PC's own screen.
fn at_the_screen(file: &File) -> bool {
    let mut session = 0;
    // SAFETY: a number is written.
    unsafe { GetNamedPipeClientSessionId(handle(file), &mut session).is_ok() && session == WTSGetActiveConsoleSessionId() }
}

fn answer(mut file: File, messages: &Sender<Msg>) {
    if !line_is_there(&file, Duration::from_secs(5)) {
        return;
    }
    let request: std::io::Result<Request> = wire::read_line(&mut BufReader::new(&file));
    let reply = match request {
        Ok(mut request) => {
            // Somebody else's idleness says nothing about who sits at the screen.
            if let Request::Status { idle_ms, .. } = &mut request
                && !at_the_screen(&file)
            {
                *idle_ms = None;
            }
            let admin = is_admin(&file);
            let (reply, answered) = channel();
            if messages.send(Msg::Call { request, admin, reply }).is_err() {
                return;
            }
            let Ok(reply) = answered.recv_timeout(Duration::from_secs(660)) else { return };
            reply
        }
        Err(e) => Reply { ok: false, said: format!("not understood: {e}"), ..Reply::default() },
    };
    if wire::write_line(&mut file, &reply).is_ok() {
        // What was not read is lost when the pipe is let go: wait for the other side to go first.
        line_is_there(&file, Duration::from_secs(5));
    }
    // SAFETY: the file is this thread's own.
    let _ = unsafe { DisconnectNamedPipe(handle(&file)) };
}

/// Refuses a pipe of the name that somebody other than the system made.
fn owned_by_system(file: &File) -> bool {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the owner points into the descriptor, which is freed after.
    unsafe {
        let got = GetSecurityInfo(
            handle(file),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        );
        if got.is_err() {
            return false;
        }
        let system = IsWellKnownSid(owner, WinLocalSystemSid).as_bool();
        LocalFree(Some(HLOCAL(descriptor.0)));
        system
    }
}

/// One question to the service.
pub fn call(request: &Request) -> Result<Reply, String> {
    let gone = || "the service does not run".to_string();
    let name = wide(wire::PIPE);
    let start = Instant::now();
    let mut file = loop {
        // SAFETY: the name lives across the call; the handle becomes the file's own.
        let opened = unsafe {
            // The service may learn who asks, but never act as him.
            CreateFileW(
                PCWSTR(name.as_ptr()),
                CLIENT_RIGHTS,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            )
            .map(|pipe| File::from_raw_handle(pipe.0))
        };
        match opened {
            Ok(file) => break file,
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() && start.elapsed() < Duration::from_secs(5) => {
                // SAFETY: as above.
                let _ = unsafe { WaitNamedPipeW(PCWSTR(name.as_ptr()), 1000) };
            }
            Err(e) if e.code() == windows::core::HRESULT::from_win32(5) => {
                return Err("not allowed: sign in at this PC, or ask as an administrator".into());
            }
            Err(_) => return Err(gone()),
        }
    };
    if !owned_by_system(&file) {
        return Err("the pipe of the service's name belongs to somebody else".into());
    }
    wire::write_line(&mut file, request).map_err(|_| gone())?;
    wire::read_line(&mut BufReader::new(&file)).map_err(|e| {
        if e.kind() == ErrorKind::UnexpectedEof { gone() } else { format!("the service's answer cannot be read: {e}") }
    })
}
