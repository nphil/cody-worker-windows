//! The Windows service `CodyWorker`, run as the system. It opens no port: it calls the page, and hears the pipe.

use std::ffi::OsString;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shared::{PcOrders, PcReport};
use windows_service::service::{
    PowerEventParam, ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

use super::host::{MachineDisk, WinWorld};
use super::hyperv::{self, HyperV};
use super::{pipe, sys};
use crate::agent::{Agent, Board, Msg, Page, report_loop};
use crate::keeper::{Keeper, Kept};
use crate::log::{self, log};
use crate::punktfunk::crypto;
use crate::settings::{MACHINE, Settings};

pub const SERVICE: &str = "CodyWorker";
/// The most the page says in one answer.
const ANSWER_LIMIT: u64 = 1 << 20;

define_windows_service!(entry, service_main);

/// Hands the process to Windows' service manager; returns when the service has stopped.
pub fn run() -> Result<(), String> {
    service_dispatcher::start(SERVICE, entry).map_err(|e| format!("This is run by Windows' service manager, not by hand ({e})."))
}

fn service_main(_: Vec<OsString>) {
    let (messages, heard) = channel();
    let handler = messages.clone();
    let registered = service_control_handler::register(SERVICE, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = handler.send(Msg::Stop);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::PowerEvent(PowerEventParam::Suspend) => {
            // Windows waits for this answer before it sleeps: long enough for one report.
            let (told, asleep) = channel();
            if handler.send(Msg::Suspend(told)).is_ok() {
                let _ = asleep.recv_timeout(Duration::from_millis(1800));
            }
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::PowerEvent(PowerEventParam::ResumeAutomatic | PowerEventParam::ResumeSuspend) => {
            let _ = handler.send(Msg::Resume);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate | ServiceControl::PowerEvent(_) => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    });
    let Ok(status) = registered else { return };
    let report = |state: ServiceState| {
        let accepts = ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN | ServiceControlAccept::POWER_EVENT;
        let _ = status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running { accepts } else { ServiceControlAccept::empty() },
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        });
    };
    report(ServiceState::Running);
    serve(messages, heard);
    report(ServiceState::Stopped);
}

fn serve(messages: Sender<Msg>, heard: Receiver<Msg>) {
    let data = sys::data_dir();
    let _ = std::fs::create_dir_all(&data);
    log::to(data.join("log.txt"));
    log(&format!("the service {VERSION} runs"));
    // Without settings there is no page, but holds by the command line work all the same.
    let settings = Settings::read(&data.join("settings.json")).map_err(|e| log(&e)).ok();
    let url = settings.as_ref().map(|s| s.url.trim_end_matches('/').to_string()).unwrap_or_default();

    hyperv::start_com();
    let disk = MachineDisk::new(Mutex::new(None));
    let machine = HyperV::new(settings.as_ref().map_or(MACHINE.into(), |s| s.vm.clone()), disk.clone());
    let kept_file = data.join("state.json");
    let keeper = Keeper::new(machine, WinWorld::new(disk), read_kept(&kept_file));
    let board = Arc::new(Board::default());
    let agent =
        Agent::new(keeper, board.clone(), url.clone(), VERSION.into(), Box::new(move |kept| write_kept(&kept_file, kept)));

    pipe::serve(messages.clone());
    if let Some(settings) = settings {
        let board = board.clone();
        std::thread::spawn(move || report_loop(&board, Https::new(&url, &settings.token), &messages));
    }
    agent.run(heard, sys::now_ms);
    log("the service stops");
}

/// The program's version, as `build.rs` was told it.
pub const VERSION: &str = env!("CODY_WORKER_BUILD");

fn read_kept(path: &Path) -> Kept {
    match std::fs::read(path) {
        Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|e| {
            log(&format!("what was kept cannot be read, so nothing is held: {e}"));
            Kept::default()
        }),
        Err(_) => Kept::default(),
    }
}

fn write_kept(path: &Path, kept: &Kept) {
    // Whole or not at all, also when the power goes.
    let new = path.with_extension("new");
    let written = serde_json::to_vec(kept)
        .map_err(std::io::Error::other)
        .and_then(|text| std::fs::write(&new, text))
        .and_then(|()| std::fs::rename(&new, path));
    if let Err(e) = written {
        log(&format!("the holds cannot be kept: {e}"));
    }
}

struct Https {
    address: String,
    token: String,
    agent: ureq::Agent,
}

impl Https {
    fn new(url: &str, token: &str) -> Https {
        Https { address: format!("{url}/api/report/pc"), token: format!("Bearer {token}"), agent: connection() }
    }
}

/// One connection, kept open from report to report.
fn connection() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(crypto()).build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(10)))
        // The token goes to the page's address and nowhere it points to.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

impl Page for Https {
    fn post(&mut self, report: &PcReport) -> Result<PcOrders, String> {
        let body = serde_json::to_vec(report).map_err(|e| e.to_string())?;
        let mut answer = self
            .agent
            .post(&self.address)
            .header("Authorization", &self.token)
            .header("Content-Type", "application/json")
            .send(&body[..])
            .map_err(|e| e.to_string())?;
        if answer.status() != 200 {
            return Err(format!("it answers {}", answer.status()));
        }
        let text = answer.body_mut().with_config().limit(ANSWER_LIMIT).read_to_vec().map_err(|e| e.to_string())?;
        serde_json::from_slice(&text).map_err(|e| format!("its answer cannot be read: {e}"))
    }

    fn reconnect(&mut self) {
        self.agent = connection();
    }
}
