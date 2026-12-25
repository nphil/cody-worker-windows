//! What the small window and the tray icon show, from the page's picture and this PC's own.

use shared::{Do, Hold, Icon, Job, Kind, Machine, Power, Stage, State, Vm};

use crate::icons::Mark;

pub const OWN: &str = "pc";

/// What this PC knows of itself.
pub struct Own {
    pub now: u64,
    pub vm: Vm,
    pub playing: bool,
    pub takes: bool,
    pub in_use: bool,
    pub cpu: Option<f32>,
    pub mem: Option<f32>,
    pub disk: Option<shared::Disk>,
    pub holds: Vec<Hold>,
}

/// The page's picture with this PC's part fresher from itself; without the page, this PC alone.
pub fn state(page: Option<&State>, own: &Own) -> State {
    let power = if own.playing {
        Power::Playing
    } else if matches!(own.vm, Vm::Saved | Vm::Off) {
        Power::Asleep
    } else if own.vm == Vm::Starting {
        Power::Waking
    } else {
        Power::On
    };
    let mut state = page.cloned().unwrap_or_default();
    state.now = own.now;
    let mine = Machine {
        id: OWN.into(),
        name: "Gaming PC".into(),
        icon: Icon::Pc,
        state: power,
        cpu: own.cpu,
        mem: own.mem,
        disk: own.disk,
        takes: own.takes,
        can: vec![Do::Takes, Do::Sleep],
        in_use: own.in_use,
    };
    match state.machines.iter_mut().find(|m| m.id == OWN) {
        Some(m) => *m = Machine { name: std::mem::take(&mut m.name), ..mine },
        None => state.machines.push(mine),
    }
    if page.is_none() {
        state.jobs = own.holds.iter().map(|hold| held(hold, own)).collect();
    }
    state
}

fn held(hold: &Hold, own: &Own) -> Job {
    Job {
        id: format!("hold:{}", hold.who),
        kind: Kind::Hold,
        machine: Some(OWN.into()),
        name: holder(&hold.who),
        what: String::new(),
        state: if own.playing { Stage::Paused } else { Stage::Running },
        since: own.now,
        started: None,
        usual: None,
        link: None,
        can: Vec::new(),
    }
}

/// The name a holder is shown by.
pub fn holder(who: &str) -> String {
    match who {
        "cody" => "Cody".into(),
        "forge" => "Forge".into(),
        "sim" => "Simulator".into(),
        other => other.into(),
    }
}

fn here(state: &State) -> impl Iterator<Item = &Job> {
    state.jobs.iter().filter(|j| j.machine.as_deref() == Some(OWN) && j.state != Stage::Waiting)
}

/// The job that will take longest yet, and how far it is (0 to 1) and how many seconds are left.
fn longest(state: &State) -> Option<(f32, u64)> {
    here(state)
        .filter_map(|j| {
            let (started, usual) = (j.started?, u64::from(j.usual?));
            let ran = state.now.saturating_sub(started);
            let part = if usual == 0 { 0.95 } else { (ran as f32 / usual as f32).clamp(0.0, 0.95) };
            Some((part, usual.saturating_sub(ran)))
        })
        .max_by_key(|&(_, left)| left)
}

/// Which icon stands by the clock.
pub fn mark(state: &State, connected: bool, playing: bool) -> Mark {
    if playing {
        Mark::Aside
    } else if !connected {
        Mark::Offline
    } else if here(state).next().is_some() {
        Mark::Working(longest(state).map_or(0, |(part, _)| (part * 100.0).round() as u8))
    } else {
        Mark::Idle
    }
}

/// A few words under the pointer.
pub fn tooltip(state: &State, connected: bool, takes: bool, playing: Option<&str>) -> String {
    if let Some(game) = playing {
        let what = if game.contains("stream") { "the stream" } else { "your game" };
        return format!("Stepping aside for {what}");
    }
    let jobs = here(state).filter(|j| j.kind != Kind::Hold).count();
    let holds = || here(state).find(|j| j.kind == Kind::Hold).map(|j| format!("Held by {}", j.name));
    let said = if jobs > 0 {
        let many = if jobs == 1 { "1 job".to_string() } else { format!("{jobs} jobs") };
        match longest(state) {
            Some((_, left)) if left >= 60 => format!("{many}, {} min left", left.div_ceil(60)),
            _ => many,
        }
    } else if let Some(held) = holds() {
        held
    } else if !takes {
        "Takes no jobs".into()
    } else {
        "Ready".into()
    };
    if connected { said } else { format!("Not connected: {said}") }
}

/// The same facts in lines of text, for a PC without WebView2.
pub fn lines(state: &State, connected: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for machine in &state.machines {
        let jobs: Vec<&Job> = state.jobs.iter().filter(|j| j.machine.as_deref() == Some(&machine.id)).collect();
        if machine.id != OWN {
            lines.push(format!(
                "{}: {}",
                machine.name,
                if jobs.len() == 1 { "1 job".into() } else { format!("{} jobs", jobs.len()) }
            ));
            continue;
        }
        let word = match machine.state {
            Power::Playing => "you are playing",
            Power::Asleep => "asleep",
            Power::Waking => "starting",
            _ => "awake",
        };
        lines.insert(0, format!("This PC: {word}"));
        for (at, job) in jobs.iter().enumerate() {
            let left = job
                .started
                .zip(job.usual)
                .map(|(started, usual)| u64::from(usual).saturating_sub(state.now.saturating_sub(started)).div_ceil(60));
            let left = left.map_or(String::new(), |minutes| format!(", {minutes} min left"));
            lines.insert(1 + at, format!("  {} {}{left}", job.name, job.what).replace("  ,", ","));
        }
    }
    if !connected {
        lines.push("Not connected".into());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(vm: Vm) -> Own {
        Own {
            now: 1_798_220_700,
            vm,
            playing: false,
            takes: true,
            in_use: false,
            cpu: Some(0.5),
            mem: None,
            disk: None,
            holds: vec![Hold { who: "sim".into(), until: 1_798_224_300 }],
        }
    }

    fn page() -> State {
        let text = std::fs::read_to_string(format!("{}/../../contract/orders-pc.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
        serde_json::from_str::<shared::PcOrders>(&text).unwrap().state.unwrap()
    }

    #[test]
    fn without_the_page_the_window_shows_this_pc_and_its_holds() {
        let state = state(None, &own(Vm::Running));
        assert_eq!(state.machines.len(), 1);
        assert_eq!(state.jobs.len(), 1);
        assert_eq!(state.jobs[0].name, "Simulator");
        assert_eq!(mark(&state, false, false), Mark::Offline);
        assert_eq!(tooltip(&state, false, true, None), "Not connected: Held by Simulator");
    }

    #[test]
    fn with_the_page_this_pc_is_told_fresh_and_the_ring_follows_the_longest_job() {
        let mut from_page = page();
        for job in &mut from_page.jobs {
            job.machine = Some(OWN.into());
        }
        let state = state(Some(&from_page), &own(Vm::Saved));
        let mine = state.machines.iter().find(|m| m.id == OWN).unwrap();
        assert_eq!((mine.state, mine.cpu, mine.name.as_str()), (Power::Asleep, Some(0.5), "Gaming PC"));
        assert_eq!(state.machines.len(), 3);
        // The forge job ran 372 of 600 s, Cody's 141 of 480 s: Cody's has the most left.
        assert_eq!(mark(&state, true, false), Mark::Working(29));
        assert_eq!(tooltip(&state, true, true, None), "2 jobs, 6 min left");
        assert_eq!(tooltip(&state, true, true, Some("Steam runs game 7")), "Stepping aside for your game");
    }
}
