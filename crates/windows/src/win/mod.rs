//! `cody-worker.exe` on Windows: what its first word starts.

mod host;
mod hyperv;
mod pipe;
mod plain;
mod service;
mod sys;
mod tray;
mod window;

use std::process::ExitCode;

use crate::cli;

/// `service` (run by Windows), `tray` (run at sign-in), or a command for scripts. Started by hand with nothing, it
/// shows the small window.
pub fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let done = match words.first().map(String::as_str) {
        Some("service") => service::run(),
        Some("tray") => tray::run(&words[1..]),
        None => tray::run(&["--show".to_string()]),
        Some("--version") => {
            sys::use_parents_console();
            println!("{}", service::VERSION);
            Ok(())
        }
        Some(_) => return command(&words),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            sys::use_parents_console();
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn command(words: &[String]) -> ExitCode {
    sys::use_parents_console();
    let asked = cli::parse(words).and_then(|request| pipe::call(&request).map(|reply| (request, reply)));
    match asked {
        Ok((request, reply)) => {
            println!("{}", cli::render(&request, &reply, sys::clock));
            ExitCode::from(cli::exit_code(&reply))
        }
        Err(why) => {
            println!("{why}");
            ExitCode::FAILURE
        }
    }
}
