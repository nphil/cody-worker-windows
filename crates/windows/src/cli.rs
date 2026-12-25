//! The command line, for scripts and ssh: `status`, `hold <who> [minutes]`, `release <who>`, `sleep`, `off`.
//! Exit codes: 0 done, 3 a game or a stream goes first, 4 Windows needs its memory itself, 1 anything else.

use shared::{Refusal, Vm};

use crate::view::holder;
use crate::wire::{Reply, Request, Status, name_ok};

pub const USAGE: &str = "cody-worker status | hold <who> [minutes] | release <who> | sleep | off";
/// How long a hold lasts when nothing is said.
const MINUTES: u32 = 60;

/// The request the words ask for.
pub fn parse(words: &[String]) -> Result<Request, String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let name = |who: &str| if name_ok(who) { Ok(who.to_string()) } else { Err(format!("not a holder's name: {who}")) };
    Ok(match words[..] {
        ["status"] => Request::Status { idle_ms: None, full: true },
        ["hold", who] => Request::Hold { who: name(who)?, minutes: MINUTES },
        ["hold", who, minutes] => Request::Hold {
            who: name(who)?,
            minutes: minutes
                .parse()
                .ok()
                .filter(|m| (1..=crate::keeper::MAX_MINUTES).contains(m))
                .ok_or("minutes are 1 to 720")?,
        },
        ["release", who] => Request::Release { who: name(who)? },
        ["sleep"] => Request::Sleep,
        ["off"] => Request::Off,
        _ => return Err(USAGE.into()),
    })
}

pub fn exit_code(reply: &Reply) -> u8 {
    match (reply.ok, reply.why) {
        (true, _) => 0,
        (false, Some(Refusal::Playing)) => 3,
        (false, Some(Refusal::Memory)) => 4,
        (false, _) => 1,
    }
}

fn state(vm: Vm) -> &'static str {
    match vm {
        Vm::Running => "Running",
        Vm::Starting => "Starting",
        Vm::Paused => "Paused",
        Vm::Saving => "Saving",
        Vm::Saved => "Saved",
        Vm::Off => "Off",
    }
}

/// What is printed for the answer. `clock` writes a time as the PC's `HH:mm`.
pub fn render(request: &Request, reply: &Reply, clock: impl Fn(u64) -> String) -> String {
    if !reply.ok {
        return format!("not now: {}", reply.said);
    }
    let Some(status) = &reply.status else { return "done".into() };
    match request {
        Request::Hold { who, .. } => match status.holds.iter().find(|h| &h.who == who) {
            Some(hold) => format!("running until {}", clock(hold.until)),
            None => format!("state: {}", state(status.vm)),
        },
        Request::Status { .. } => lines(status, clock),
        _ => format!("state: {}", state(status.vm)),
    }
}

/// The lines `control.ps1 status` printed, and a few more.
fn lines(status: &Status, clock: impl Fn(u64) -> String) -> String {
    let mut out = vec![format!("state: {}", state(status.vm))];
    if let (Some(limit), Some(memory)) = (status.limit, status.memory_gb) {
        out.push(format!("processor: {}% of at most {limit}%  memory: {memory} GB", status.load.unwrap_or(0)));
    }
    if status.vm == Vm::Running
        && let Some(until) = status.holds.iter().map(|h| h.until).max()
    {
        out.push(format!("until: {}", clock(until)));
    }
    if let Some(game) = &status.playing {
        out.push(format!("steps aside: {game}"));
    }
    if !status.holds.is_empty() {
        let held: Vec<String> = status.holds.iter().map(|h| format!("{} until {}", holder(&h.who), clock(h.until))).collect();
        out.push(format!("held by: {}", held.join(", ")));
    }
    out.push(format!("takes jobs: {}", if status.takes { "yes" } else { "no" }));
    out.push(format!("page: {}", if status.connected { "connected" } else { "not connected" }));
    if let Some(trouble) = &status.trouble {
        out.push(format!("trouble: {trouble}"));
    }
    out.push(format!("guard: {}", if status.holds.is_empty() { "Ready" } else { "Running" }));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn the_commands_and_their_exit_codes() {
        assert_eq!(parse(&words("hold sim")).unwrap(), Request::Hold { who: "sim".into(), minutes: 60 });
        assert_eq!(parse(&words("hold sim 5")).unwrap(), Request::Hold { who: "sim".into(), minutes: 5 });
        for bad in ["hold", "hold sim 0", "hold sim 721", "release", "sleep now", "takes off", ""] {
            assert!(parse(&words(bad)).is_err(), "{bad}");
        }
        let refused = |why| Reply { why: Some(why), ..Reply::default() };
        assert_eq!(exit_code(&refused(Refusal::Playing)), 3);
        assert_eq!(exit_code(&refused(Refusal::Memory)), 4);
        assert_eq!(exit_code(&refused(Refusal::Closed)), 1);
        assert_eq!(exit_code(&Reply { ok: true, ..Reply::default() }), 0);
    }

    #[test]
    fn status_reads_as_the_old_script_did() {
        let status = Status {
            vm: Vm::Running,
            playing: None,
            in_use: true,
            takes: true,
            holds: vec![shared::Hold { who: "sim".into(), until: 7 }],
            limit: Some(50),
            load: Some(3),
            memory_gb: Some(16),
            connected: true,
            url: String::new(),
            version: String::new(),
            trouble: None,
            state: shared::State::default(),
        };
        let reply = Reply { ok: true, status: Some(Box::new(status)), ..Reply::default() };
        let said = render(&Request::Status { idle_ms: None, full: true }, &reply, |_| "14:05".into());
        assert!(said.starts_with("state: Running\nprocessor: 3% of at most 50%  memory: 16 GB\nuntil: 14:05\n"), "{said}");
        assert!(said.ends_with("guard: Running"));
        assert_eq!(render(&Request::Hold { who: "sim".into(), minutes: 1 }, &reply, |_| "14:05".into()), "running until 14:05");
    }
}
