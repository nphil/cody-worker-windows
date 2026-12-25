//! What the parts tell each other. `docs/contract.md` says when and why, `contract/*.json` are the samples every side's tests read.
//! Times are seconds since 1970, sizes are bytes, shares are 0 to 1. A reader ignores what it does not know; a field is only ever added.

use serde::{Deserialize, Serialize};

/// What a page or the small window draws. Sent whole each time it changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub now: u64,
    pub machines: Vec<Machine>,
    pub jobs: Vec<Job>,
    /// Who does not answer the page: `cody`, `forge`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub silent: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub icon: Icon,
    pub state: Power,
    /// Processor and memory in use; nothing while unknown or asleep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<Disk>,
    pub takes: bool,
    /// What may be asked for now, for the buttons.
    pub can: Vec<Do>,
    /// Somebody is at the machine: it works at half its power.
    #[serde(default)]
    pub in_use: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Icon {
    Server,
    Nas,
    Pc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Power {
    On,
    /// The PC sleeps or its machine is saved: one press brings it.
    Asleep,
    Waking,
    /// A game or a stream runs there: it steps aside.
    Playing,
    /// It does not answer and nobody knows why.
    Away,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Disk {
    pub free: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Do {
    Takes,
    Wake,
    Sleep,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    /// `cody:…`, `forge:…` or `hold:…`.
    pub id: String,
    pub kind: Kind,
    /// Nothing while it waits for a machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The chat or the project.
    pub name: String,
    pub what: String,
    pub state: Stage,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<u64>,
    /// How long this job took lately, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub can: Vec<Do>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Cody,
    Forge,
    /// Somebody else holds the machine, such as the Simulator.
    Hold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Waiting,
    /// On its way to the machine.
    Starting,
    Running,
    /// Its machine stands still for a game.
    Paused,
}

// Cody -> page: `POST /api/report/cody`

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CodyReport {
    pub v: u32,
    pub machines: Vec<CodyMachine>,
    pub jobs: Vec<CodyJob>,
    /// Since the last report the page answered.
    #[serde(default)]
    pub ended: Vec<Ended>,
    /// The newest output of the jobs the page watches, at most 64 KiB each.
    #[serde(default)]
    pub output: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodyMachine {
    /// Cody's own id for it; `local` is the server Cody runs on.
    pub id: String,
    pub name: String,
    pub ready: bool,
    #[serde(default)]
    pub cpu: Option<f32>,
    #[serde(default)]
    pub mem: Option<f32>,
    #[serde(default)]
    pub disk: Option<Disk>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodyJob {
    pub id: String,
    #[serde(default)]
    pub machine: Option<String>,
    pub chat: String,
    #[serde(default)]
    pub link: Option<String>,
    pub what: String,
    pub state: Stage,
    pub since: u64,
    #[serde(default)]
    pub started: Option<u64>,
    #[serde(default)]
    pub usual: Option<u32>,
    /// Nobody has room and the job is long enough: a machine on call may be woken for it.
    #[serde(default)]
    pub wake: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ended {
    pub id: String,
    pub at: u64,
    pub result: End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Ok,
    Failed,
    Stopped,
    /// Its machine went away; the job started over elsewhere.
    Lost,
}

/// The page's answer to Cody.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CodyOrders {
    /// Seconds until the next report.
    pub next: u32,
    /// Jobs whose output somebody looks at.
    #[serde(default)]
    pub watch: Vec<String>,
    #[serde(default)]
    pub stop: Vec<String>,
    /// Machines that take no new job.
    #[serde(default)]
    pub closed: Vec<String>,
    /// The machines on call, by Cody's id.
    #[serde(default)]
    pub on_call: std::collections::BTreeMap<String, OnCall>,
    /// Somebody looks at the page: readings of the machines are wanted.
    #[serde(default)]
    pub meters: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnCall {
    /// May be woken: report a job with `wake`.
    Asleep,
    Waking,
    /// Held for Cody: jobs may go there.
    Ready,
    /// Stands still for a game: wait, the job goes on.
    Paused,
    /// Not now. A job that ran there is lost.
    No,
}

// The PC -> page: `POST /api/report/pc`

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PcReport {
    pub v: u32,
    /// The program's version.
    pub program: String,
    pub vm: Vm,
    pub playing: bool,
    pub in_use: bool,
    pub takes: bool,
    #[serde(default)]
    pub cpu: Option<f32>,
    #[serde(default)]
    pub mem: Option<f32>,
    #[serde(default)]
    pub disk: Option<Disk>,
    pub holds: Vec<Hold>,
    #[serde(default)]
    pub done: Vec<Done>,
    /// Jobs somebody stopped in the small window, until the page has answered.
    #[serde(default)]
    pub stop: Vec<String>,
    /// The last report before the PC sleeps.
    #[serde(default)]
    pub sleeping: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vm {
    Running,
    Starting,
    Paused,
    Saving,
    Saved,
    Off,
}

/// Who needs the Linux machine, and until when. It is saved when nobody does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    /// `cody`, `forge`, `sim`.
    pub who: String,
    pub until: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Refusal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    Playing,
    /// Windows needs its memory itself.
    Memory,
    /// Its owner switched it off at the PC.
    Closed,
    Failed,
}

/// The page's answer to the PC.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PcOrders {
    pub next: u32,
    #[serde(default)]
    pub orders: Vec<Order>,
    /// For the small window: what the page itself shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    pub id: String,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum What {
    /// Start the machine or keep it: also renews.
    Hold {
        who: String,
        minutes: u32,
    },
    Release {
        who: String,
    },
    Takes {
        on: bool,
    },
    /// Save the machine now, whoever holds it.
    Sleep,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same<T: Serialize + serde::de::DeserializeOwned>(name: &str) {
        let path = format!("{}/../../contract/{name}.json", env!("CARGO_MANIFEST_DIR"));
        let sample: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let read: T = serde_json::from_value(sample.clone()).unwrap();
        let mut wrote = serde_json::to_value(read).unwrap();
        round(&mut wrote);
        assert_eq!(wrote, sample, "{name}");
    }

    /// Shares are read as f32: written back with two digits, as the samples have them.
    fn round(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Number(n) if n.is_f64() => {
                *value = serde_json::json!((n.as_f64().unwrap() * 100.0).round() / 100.0)
            }
            serde_json::Value::Array(all) => all.iter_mut().for_each(round),
            serde_json::Value::Object(all) => all.values_mut().for_each(round),
            _ => {}
        }
    }

    #[test]
    fn the_samples_are_the_contract() {
        same::<State>("state");
        same::<CodyReport>("report-cody");
        same::<CodyOrders>("orders-cody");
        same::<PcReport>("report-pc");
        same::<PcOrders>("orders-pc");
    }
}
