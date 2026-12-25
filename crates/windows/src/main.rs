//! `cody-worker.exe`: the service, the tray icon and the command line of the program on the PC.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows_program::win::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This program is for Windows; its rules are tested with `cargo test`.");
    std::process::exit(1);
}
