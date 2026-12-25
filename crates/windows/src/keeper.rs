//! Who holds the Linux machine and what is done with it: holds by name, games first, saved when nobody needs it.
//! Times come from the caller, in milliseconds since 1970, and Windows only through [`Machine`] and [`World`].

use serde::{Deserialize, Serialize};
use shared::{Disk, Hold, Refusal, Vm};

use crate::log::log;

/// How long a game may run before the frozen machine is saved.
pub const SAVE_AFTER_MS: u64 = 120_000;
/// What Windows keeps for itself when the machine starts.
pub const SPARE_MEMORY: u64 = 4 << 30;
/// How long an action may take.
pub const ACT_LIMIT_MS: u64 = 300_000;
/// The longest a hold lasts.
pub const MAX_MINUTES: u32 = 720;
/// Looks at the machine: while somebody needs it, and otherwise.
const LOOK_MS: u64 = 1_000;
const IDLE_LOOK_MS: u64 = 5_000;
/// Looks at who sits at the PC.
const SHARE_EVERY_MS: u64 = 10_000;
/// After Windows wakes, what Hyper-V does with the machine is not somebody's hand.
const AFTER_WAKE_MS: u64 = 60_000;
const RETRY_AFTER_MS: u64 = 10_000;

/// What is done with the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Start,
    Resume,
    Pause,
    Save,
    ShutDown,
}

pub enum Progress {
    Busy,
    Done(Result<(), String>),
}

/// The Linux machine. Actions are begun and then asked after, so that a game is seen while one runs.
pub trait Machine {
    fn state(&mut self) -> Result<Vm, String>;
    fn begin(&mut self, act: Act) -> Result<(), String>;
    /// Only asked while an action begun runs.
    fn progress(&mut self) -> Progress;
    /// How much of its processors it may use, in percent.
    fn limit(&mut self) -> Result<u8, String>;
    fn set_limit(&mut self, percent: u8) -> Result<(), String>;
    /// What it takes of Windows' memory when it runs.
    fn memory(&mut self) -> Result<u64, String>;
    /// The load of its processors, in percent.
    fn load(&mut self) -> u8 {
        0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readings {
    pub cpu: Option<f32>,
    pub mem: Option<f32>,
    pub disk: Option<Disk>,
}

/// Windows around the machine.
pub trait World {
    /// What the machine steps aside for, said in words.
    fn game(&mut self) -> Option<String>;
    /// Somebody used this PC in the last five minutes.
    fn in_use(&mut self) -> bool;
    fn free_memory(&mut self) -> u64;
    /// Keeps Windows from sleeping, or lets it.
    fn stay_awake(&mut self, on: bool);
    /// Whether to keep asking if somebody watches this PC from afar: only while the machine runs or may run again.
    fn watch_stream(&mut self, _on: bool) {}
    /// The tray's word on how long nobody used the mouse or keyboard.
    fn told_idle(&mut self, _ms: u64) {}
    fn readings(&mut self) -> Readings {
        Readings::default()
    }
}

/// Who asked, for the answer to find him.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ticket {
    Order(String),
    Call(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct No {
    pub why: Refusal,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub ticket: Ticket,
    pub result: Result<(), No>,
}

/// What outlives the service: written whenever it changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    #[serde(default = "yes")]
    pub takes: bool,
    #[serde(default)]
    pub holds: Vec<Hold>,
    /// The machine runs because of a hold: it is saved when the last one ends.
    #[serde(default)]
    pub ours: bool,
    /// We froze it for a game, so we let it go on.
    #[serde(default)]
    pub paused_by_us: bool,
    /// When the game it stands still for began.
    #[serde(default)]
    pub frozen_since: Option<u64>,
}

fn yes() -> bool {
    true
}

impl Default for Kept {
    fn default() -> Kept {
        Kept { takes: true, holds: Vec::new(), ours: false, paused_by_us: false, frozen_since: None }
    }
}

enum Want {
    /// A hold, and until when it lasted before this one, to put back when it cannot be.
    Hold {
        who: String,
        before: Option<u64>,
    },
    Release,
    Sleep,
    Off,
}

struct Waiter {
    ticket: Ticket,
    want: Want,
    since: u64,
}

struct Running {
    act: Act,
    since: u64,
}

pub struct Keeper<M, W> {
    pub machine: M,
    pub world: W,
    kept: Kept,
    vm: Option<Vm>,
    looked: u64,
    act: Option<Running>,
    waiters: Vec<Waiter>,
    answers: Vec<Answer>,
    game: Option<String>,
    in_use: bool,
    shared_at: Option<u64>,
    awake: bool,
    hush_until: u64,
    retry_at: u64,
    /// The last thing that did not work, said once.
    trouble: Option<String>,
}

impl<M: Machine, W: World> Keeper<M, W> {
    pub fn new(machine: M, world: W, kept: Kept) -> Self {
        Keeper {
            machine,
            world,
            kept,
            vm: None,
            looked: 0,
            act: None,
            waiters: Vec::new(),
            answers: Vec::new(),
            game: None,
            in_use: false,
            shared_at: None,
            awake: false,
            hush_until: 0,
            retry_at: 0,
            trouble: None,
        }
    }

    pub fn kept(&self) -> &Kept {
        &self.kept
    }

    pub fn takes(&self) -> bool {
        self.kept.takes
    }

    pub fn holds(&self) -> &[Hold] {
        &self.kept.holds
    }

    pub fn game(&self) -> Option<&str> {
        self.game.as_deref()
    }

    pub fn in_use(&self) -> bool {
        self.in_use
    }

    /// The last thing Hyper-V did not do, until it does something again.
    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    /// The machine's state as it is told: what is being done to it first.
    pub fn vm(&self) -> Vm {
        match self.act.as_ref().map(|a| a.act) {
            Some(Act::Start | Act::Resume) => Vm::Starting,
            Some(Act::Save) => Vm::Saving,
            Some(Act::Pause) => Vm::Paused,
            _ => self.vm.unwrap_or(Vm::Off),
        }
    }

    pub fn answers(&mut self) -> Vec<Answer> {
        std::mem::take(&mut self.answers)
    }

    fn answer(&mut self, ticket: Ticket, result: Result<(), No>) {
        self.answers.push(Answer { ticket, result });
    }

    fn refuse(&mut self, ticket: Ticket, why: Refusal, text: impl Into<String>) {
        self.answer(ticket, Err(No { why, text: text.into() }));
    }

    pub fn takes_jobs(&mut self, on: bool) {
        if self.kept.takes != on {
            self.kept.takes = on;
            log(if on { "takes jobs" } else { "takes no jobs" });
        }
    }

    /// Start the machine or keep it, for `who`, for some minutes. Also renews.
    pub fn hold(&mut self, ticket: Ticket, who: &str, minutes: u32, now: u64) {
        self.game = self.world.game();
        if let Some(game) = self.game.clone() {
            self.refuse(ticket, Refusal::Playing, game);
            return self.tick(now);
        }
        if !self.kept.takes && matches!(who, "cody" | "forge") {
            self.refuse(ticket, Refusal::Closed, "this PC takes no jobs");
            return;
        }
        self.look(now, true);
        if self.vm.is_none() {
            let why = self.trouble.clone().unwrap_or_else(|| "the machine does not answer".into());
            return self.refuse(ticket, Refusal::Failed, why);
        }
        if self.act.is_none()
            && matches!(self.vm, Some(Vm::Saved | Vm::Off))
            && let Err((why, text)) = self.room()
        {
            return self.refuse(ticket, why, text);
        }
        let until = now / 1000 + u64::from(minutes.clamp(1, MAX_MINUTES)) * 60;
        let before = match self.kept.holds.iter_mut().find(|h| h.who == who) {
            Some(hold) => Some(std::mem::replace(&mut hold.until, until)),
            None => {
                self.kept.holds.push(Hold { who: who.into(), until });
                log(&format!("held by {who} for {minutes} minutes"));
                None
            }
        };
        self.kept.ours = true;
        self.retry_at = 0;
        self.waiters.push(Waiter { ticket, want: Want::Hold { who: who.into(), before }, since: now });
        self.tick(now);
    }

    /// Ends one hold; the machine is saved when it was the last.
    pub fn release(&mut self, ticket: Ticket, who: &str, now: u64) {
        let before = self.kept.holds.len();
        self.kept.holds.retain(|h| h.who != who);
        if self.kept.holds.len() != before {
            log(&format!("released by {who}"));
        }
        self.retry_at = 0;
        self.waiters.push(Waiter { ticket, want: Want::Release, since: now });
        self.tick(now);
    }

    /// Saves the machine now, whoever holds it.
    pub fn sleep(&mut self, ticket: Ticket, now: u64) {
        log("asked to save the machine");
        self.kept.holds.clear();
        self.retry_at = 0;
        self.waiters.push(Waiter { ticket, want: Want::Sleep, since: now });
        self.tick(now);
    }

    /// Shuts Linux down properly, whoever holds it.
    pub fn off(&mut self, ticket: Ticket, now: u64) {
        log("asked to shut the machine down");
        self.kept.holds.clear();
        self.retry_at = 0;
        self.waiters.push(Waiter { ticket, want: Want::Off, since: now });
        self.tick(now);
    }

    /// Windows woke: Hyper-V may move the machine by itself for a moment.
    pub fn woke(&mut self, now: u64) {
        self.hush_until = now + AFTER_WAKE_MS;
        self.looked = 0;
        self.shared_at = None;
    }

    pub fn tick(&mut self, now: u64) {
        self.finish(now);
        let game = self.world.game();
        let changed = game.is_some() != self.game.is_some();
        self.game = game;
        match (&self.game, self.kept.frozen_since) {
            (Some(game), None) => {
                log(&format!("steps aside: {game}"));
                self.kept.frozen_since = Some(now);
            }
            (None, Some(_)) => {
                log("goes on: the game is over");
                self.kept.frozen_since = None;
            }
            _ => {}
        }
        self.look(now, changed);
        self.expire(now);
        self.reply(now);
        if self.act.is_none() {
            self.act(now);
        }
        self.reply(now);
        self.tidy();
        self.keep_awake();
        let watch = !self.kept.holds.is_empty()
            || self.act.is_some()
            || self.vm == Some(Vm::Running)
            || (self.vm == Some(Vm::Paused) && self.kept.paused_by_us);
        self.world.watch_stream(watch);
        self.share(now);
    }

    fn finish(&mut self, now: u64) {
        let Some(running) = &self.act else { return };
        let result = match self.machine.progress() {
            Progress::Busy if now.saturating_sub(running.since) < ACT_LIMIT_MS => return,
            Progress::Busy => Err("it took too long".into()),
            Progress::Done(result) => result,
        };
        let act = running.act;
        self.act = None;
        self.looked = 0;
        match result {
            Ok(()) => {
                self.trouble = None;
                // Our own change is not taken for somebody's hand.
                self.vm = Some(match act {
                    Act::Start | Act::Resume => Vm::Running,
                    Act::Pause => Vm::Paused,
                    Act::Save => Vm::Saved,
                    Act::ShutDown => Vm::Off,
                });
                log(match act {
                    Act::Start => "started",
                    Act::Resume => "goes on",
                    Act::Pause => "frozen",
                    Act::Save => "saved to disk",
                    Act::ShutDown => "shut down",
                });
                if act == Act::Start || act == Act::Resume {
                    self.shared_at = None;
                }
            }
            Err(why) => self.failed(act, why, now),
        }
    }

    fn failed(&mut self, act: Act, why: String, now: u64) {
        let why = format!(
            "{} did not work: {why}",
            match act {
                Act::Start => "starting",
                Act::Resume => "going on",
                Act::Pause => "freezing",
                Act::Save => "saving",
                Act::ShutDown => "shutting down",
            }
        );
        log(&why);
        self.trouble = Some(why.clone());
        self.retry_at = now + RETRY_AFTER_MS;
        let mut left = Vec::new();
        for waiter in std::mem::take(&mut self.waiters) {
            let concerned = match waiter.want {
                Want::Hold { .. } => matches!(act, Act::Start | Act::Resume),
                Want::Release | Want::Sleep => act == Act::Save,
                Want::Off => matches!(act, Act::ShutDown | Act::Start | Act::Resume),
            };
            if !concerned {
                left.push(waiter);
                continue;
            }
            self.undo(&waiter);
            self.refuse(waiter.ticket, Refusal::Failed, why.clone());
        }
        self.waiters = left;
    }

    /// Takes back the hold of a request that could not be.
    fn undo(&mut self, waiter: &Waiter) {
        let Want::Hold { who, before } = &waiter.want else { return };
        match before {
            Some(until) => self.kept.holds.iter_mut().filter(|h| &h.who == who).for_each(|h| h.until = *until),
            None => self.kept.holds.retain(|h| &h.who != who),
        }
    }

    fn look(&mut self, now: u64, anyway: bool) {
        if self.act.is_some() {
            return;
        }
        let needed = !self.kept.holds.is_empty() || !self.waiters.is_empty() || self.kept.ours || self.game.is_some();
        let every = if needed { LOOK_MS } else { IDLE_LOOK_MS };
        if !anyway && self.vm.is_some() && now.saturating_sub(self.looked) < every {
            return;
        }
        self.looked = now;
        let state = match self.machine.state() {
            Ok(state) => state,
            Err(why) => {
                if self.trouble.as_ref() != Some(&why) {
                    log(&why);
                }
                self.trouble = Some(why);
                self.vm = None;
                return;
            }
        };
        let was_up = matches!(self.vm, Some(Vm::Running | Vm::Paused));
        // Somebody else saved it or shut it down: that is his decision, and nothing starts it again by itself.
        if was_up && matches!(state, Vm::Saved | Vm::Off) && now >= self.hush_until {
            log("somebody else stopped the machine: every hold ends");
            self.kept.holds.clear();
            self.kept.ours = false;
            self.kept.paused_by_us = false;
        }
        if state == Vm::Running && self.vm != Some(Vm::Running) {
            self.shared_at = None;
        }
        self.vm = Some(state);
        if state == Vm::Running {
            self.kept.paused_by_us = false;
        }
    }

    fn expire(&mut self, now: u64) {
        let before = self.kept.holds.len();
        self.kept.holds.retain(|h| h.until * 1000 > now);
        if self.kept.holds.len() != before && self.kept.holds.is_empty() {
            log("nobody renewed its hold");
        }
    }

    /// May the machine start now, as far as memory goes?
    fn room(&mut self) -> Result<(), (Refusal, String)> {
        let wanted = self.machine.memory().map_err(|e| (Refusal::Failed, e))?;
        let free = self.world.free_memory();
        if free < wanted + SPARE_MEMORY {
            return Err((Refusal::Memory, format!("Windows has {} GB of memory left", (free + (1 << 29)) >> 30)));
        }
        Ok(())
    }

    fn holds_waiting(&self) -> bool {
        self.waiters.iter().any(|w| matches!(w.want, Want::Hold { .. }))
    }

    /// Begins the one thing the machine needs now.
    fn act(&mut self, now: u64) {
        let Some(vm) = self.vm else { return };
        if now < self.retry_at || matches!(vm, Vm::Starting | Vm::Saving) {
            return;
        }
        let empty = self.kept.holds.is_empty();
        let sleeps = self.waiters.iter().any(|w| matches!(w.want, Want::Sleep));
        let off = self.waiters.iter().any(|w| matches!(w.want, Want::Off));
        let next = if sleeps {
            matches!(vm, Vm::Running | Vm::Paused).then_some(Act::Save)
        } else if off {
            match vm {
                Vm::Running => Some(Act::ShutDown),
                _ if self.game.is_some() => None,
                Vm::Paused => Some(Act::Resume),
                Vm::Saved => Some(Act::Start),
                _ => None,
            }
        } else if self.game.is_some() {
            let long = self.kept.frozen_since.is_some_and(|since| now.saturating_sub(since) >= SAVE_AFTER_MS);
            match vm {
                Vm::Running => Some(Act::Pause),
                Vm::Paused if self.kept.paused_by_us && long => Some(Act::Save),
                Vm::Paused if self.kept.ours && empty => Some(Act::Save),
                _ => None,
            }
        } else if self.holds_waiting() {
            match vm {
                Vm::Saved | Vm::Off => match self.room() {
                    Ok(()) => Some(Act::Start),
                    Err((why, text)) => {
                        let (holds, rest): (Vec<_>, _) =
                            std::mem::take(&mut self.waiters).into_iter().partition(|w| matches!(w.want, Want::Hold { .. }));
                        self.waiters = rest;
                        for waiter in holds {
                            self.undo(&waiter);
                            self.refuse(waiter.ticket, why, text.clone());
                        }
                        None
                    }
                },
                Vm::Paused => Some(Act::Resume),
                _ => None,
            }
        } else if vm == Vm::Paused && self.kept.paused_by_us {
            Some(if empty { Act::Save } else { Act::Resume })
        } else {
            (vm == Vm::Running && empty && self.kept.ours).then_some(Act::Save)
        };
        let Some(act) = next else { return };
        match self.machine.begin(act) {
            Ok(()) => {
                self.act = Some(Running { act, since: now });
                if act == Act::Pause {
                    self.kept.paused_by_us = true;
                }
            }
            Err(why) => self.failed(act, why, now),
        }
    }

    /// Answers those whose wish has come true, or cannot any more.
    fn reply(&mut self, now: u64) {
        let act = self.act.as_ref().map(|a| a.act);
        let (vm, idle) = (self.vm, self.act.is_none());
        let down = idle && matches!(vm, Some(Vm::Saved | Vm::Off));
        let mut left = Vec::new();
        for waiter in std::mem::take(&mut self.waiters) {
            let late = now.saturating_sub(waiter.since) >= 2 * ACT_LIMIT_MS;
            let result = match &waiter.want {
                Want::Hold { .. } if idle && vm == Some(Vm::Running) => Some(Ok(())),
                // A game came before the machine could start; one that comes while it starts freezes it right after.
                Want::Hold { .. } if self.game.is_some() && !matches!(act, Some(Act::Start | Act::Resume)) => {
                    Some(Err((Refusal::Playing, self.game.clone().unwrap_or_default())))
                }
                Want::Release if !self.kept.holds.is_empty() || down => Some(Ok(())),
                // Nothing of ours to save.
                Want::Release if idle && !self.kept.ours && !(vm == Some(Vm::Paused) && self.kept.paused_by_us) => Some(Ok(())),
                Want::Sleep if down => Some(Ok(())),
                Want::Off if idle && vm == Some(Vm::Off) => Some(Ok(())),
                Want::Off if self.game.is_some() && idle && vm != Some(Vm::Running) => {
                    Some(Err((Refusal::Playing, self.game.clone().unwrap_or_default())))
                }
                _ if late => Some(Err((Refusal::Failed, "the machine does not do it".into()))),
                _ => None,
            };
            match result {
                None => left.push(waiter),
                Some(Ok(())) => self.answer(waiter.ticket, Ok(())),
                Some(Err((why, text))) => {
                    self.undo(&waiter);
                    self.refuse(waiter.ticket, why, text);
                }
            }
        }
        self.waiters = left;
    }

    /// Once the machine is down and nobody waits, nothing of it is ours any more.
    fn tidy(&mut self) {
        if self.act.is_none() && self.waiters.is_empty() && matches!(self.vm, Some(Vm::Saved | Vm::Off)) {
            self.kept.ours = false;
            self.kept.paused_by_us = false;
        }
    }

    /// Windows stays awake while the machine is held and there is something to stay awake for, and always until a step is
    /// done: Windows that falls asleep in the middle of saving breaks the machine.
    fn keep_awake(&mut self) {
        let held = !self.kept.holds.is_empty() && self.game.is_none();
        let works = self.act.is_some() || held && (self.holds_waiting() || !matches!(self.vm, Some(Vm::Saved | Vm::Off)));
        if works != self.awake {
            self.awake = works;
            self.world.stay_awake(works);
        }
    }

    /// Somebody at the PC: half of its processors. Nobody for five minutes: all of them.
    fn share(&mut self, now: u64) {
        if self.shared_at.is_some_and(|at| now.saturating_sub(at) < SHARE_EVERY_MS) {
            return;
        }
        self.in_use = self.world.in_use();
        self.shared_at = Some(now);
        if self.act.is_some() || self.vm != Some(Vm::Running) {
            return;
        }
        let fair = if self.in_use { 50 } else { 100 };
        match self.machine.limit() {
            Ok(limit) if limit == fair => {}
            Ok(_) => {
                if let Err(why) = self.machine.set_limit(fair) {
                    log(&format!("the processor limit cannot be set: {why}"));
                }
            }
            Err(why) => log(&format!("the processor limit cannot be read: {why}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use crate::fake::{FakeMachine, FakeWorld, pc};

    struct Rig {
        clock: Rc<Cell<u64>>,
        k: Keeper<FakeMachine, FakeWorld>,
        answers: Vec<Answer>,
    }

    const T0: u64 = 1_800_000_000_000;

    impl Rig {
        fn new(state: Vm) -> Rig {
            Rig::with(state, Kept::default())
        }

        fn with(state: Vm, kept: Kept) -> Rig {
            let clock = Rc::new(Cell::new(T0));
            let (machine, world) = pc(&clock, state);
            Rig { clock, k: Keeper::new(machine, world, kept), answers: Vec::new() }
        }

        fn now(&self) -> u64 {
            self.clock.get()
        }

        /// Goes on for some seconds, looking twice a second.
        fn pass(&mut self, seconds: u64) {
            for _ in 0..seconds * 2 {
                self.clock.set(self.clock.get() + 500);
                self.k.tick(self.clock.get());
            }
            self.answers.extend(self.k.answers());
        }

        fn hold(&mut self, who: &str, minutes: u32) {
            let now = self.now();
            self.k.hold(Ticket::Order(who.into()), who, minutes, now);
            self.answers.extend(self.k.answers());
        }

        fn release(&mut self, who: &str) {
            let now = self.now();
            self.k.release(Ticket::Order(format!("release {who}")), who, now);
            self.answers.extend(self.k.answers());
        }

        fn answer(&mut self, ticket: &str) -> Option<Result<(), Refusal>> {
            let at = self.answers.iter().position(|a| a.ticket == Ticket::Order(ticket.into()))?;
            Some(self.answers.remove(at).result.map_err(|no| no.why))
        }

        fn holders(&self) -> Vec<&str> {
            self.k.holds().iter().map(|h| h.who.as_str()).collect()
        }

        fn running(&mut self) {
            self.hold("cody", 60);
            self.pass(5);
            assert_eq!(self.k.machine.state, Vm::Running);
            assert_eq!(self.answer("cody"), Some(Ok(())));
        }
    }

    #[test]
    fn a_hold_starts_the_machine_and_answers_once_it_runs() {
        let mut rig = Rig::new(Vm::Saved);
        rig.hold("cody", 10);
        assert_eq!(rig.k.vm(), Vm::Starting);
        assert_eq!(rig.answer("cody"), None);
        assert!(rig.k.world.awake);
        rig.pass(4);
        assert_eq!(rig.answer("cody"), Some(Ok(())));
        assert_eq!(rig.k.vm(), Vm::Running);
        assert_eq!(rig.k.machine.limit, 50, "somebody sits at the PC");
        rig.k.world.in_use = false;
        rig.pass(11);
        assert_eq!(rig.k.machine.limit, 100);
    }

    #[test]
    fn windows_does_not_fall_asleep_before_the_machine_is_saved() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        rig.k.sleep(Ticket::Order("sleep".into()), rig.now());
        assert_eq!(rig.k.vm(), Vm::Saving);
        assert!(rig.k.world.awake, "nobody holds it, but it is still being saved");
        rig.pass(10);
        assert_eq!(rig.k.machine.state, Vm::Saved);
        assert!(!rig.k.world.awake);
    }

    #[test]
    fn a_game_that_starts_under_a_start_freezes_the_machine_once_it_runs() {
        let mut rig = Rig::new(Vm::Saved);
        rig.hold("cody", 10);
        rig.k.world.game = Some("play.exe is running".into());
        rig.pass(1);
        assert_eq!(rig.k.vm(), Vm::Starting);
        rig.pass(4);
        assert_eq!(rig.answer("cody"), Some(Ok(())), "it did start");
        rig.pass(3);
        assert_eq!(rig.k.machine.state, Vm::Paused);
        rig.pass(120);
        assert_eq!(rig.k.machine.state, Vm::Saved);
        assert_eq!(rig.holders(), ["cody"]);
    }

    #[test]
    fn a_game_is_seen_within_a_second_and_a_short_one_loses_nothing() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        rig.k.world.game = Some("Steam runs game 7".into());
        rig.pass(1);
        assert_eq!(rig.k.machine.did.last(), Some(&Act::Pause));
        rig.pass(118);
        assert_eq!(rig.k.machine.state, Vm::Paused);
        rig.k.world.game = None;
        rig.pass(10);
        assert_eq!(rig.k.machine.state, Vm::Running);
        assert!(rig.k.world.awake);
    }

    #[test]
    fn a_long_game_saves_the_machine_and_it_stays_saved() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        rig.k.world.game = Some("Steam runs game 7".into());
        rig.pass(121);
        assert_eq!(rig.k.machine.did.last(), Some(&Act::Save));
        rig.pass(10);
        rig.k.world.game = None;
        rig.pass(60);
        assert_eq!(rig.k.machine.state, Vm::Saved);
        assert_eq!(rig.holders(), ["cody"]);
        assert!(!rig.k.world.awake);
    }

    #[test]
    fn nothing_starts_during_a_game() {
        let mut rig = Rig::new(Vm::Saved);
        rig.k.world.game = Some("the TV is streaming".into());
        rig.hold("cody", 10);
        assert_eq!(rig.answer("cody"), Some(Err(Refusal::Playing)));
        rig.pass(5);
        assert!(rig.k.machine.did.is_empty());
        assert!(rig.holders().is_empty());
    }

    #[test]
    fn it_is_saved_when_the_last_hold_ends_and_only_then() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        rig.hold("sim", 60);
        assert_eq!(rig.answer("sim"), Some(Ok(())), "it already runs");
        rig.release("cody");
        assert_eq!(rig.answer("release cody"), Some(Ok(())));
        rig.pass(10);
        assert_eq!(rig.k.machine.state, Vm::Running);
        rig.release("sim");
        assert_eq!(rig.answer("release sim"), None, "answered once it is saved");
        rig.pass(5);
        assert_eq!(rig.k.machine.state, Vm::Saved);
        assert_eq!(rig.answer("release sim"), Some(Ok(())));
        assert!(!rig.k.world.awake);
    }

    #[test]
    fn a_renewed_hold_lasts_and_a_forgotten_one_runs_out() {
        let mut rig = Rig::new(Vm::Saved);
        rig.hold("cody", 10);
        rig.pass(9 * 60);
        rig.hold("cody", 10);
        rig.pass(9 * 60);
        assert_eq!(rig.k.machine.state, Vm::Running);
        rig.pass(2 * 60);
        assert_eq!(rig.k.machine.state, Vm::Saved);
        assert!(rig.holders().is_empty());
    }

    #[test]
    fn restarted_while_frozen_it_goes_on_or_saves() {
        let kept = |frozen: u64| Kept {
            holds: vec![Hold { who: "cody".into(), until: T0 / 1000 + 600 }],
            ours: true,
            paused_by_us: true,
            frozen_since: Some(frozen),
            ..Kept::default()
        };
        let mut rig = Rig::with(Vm::Paused, kept(T0 - 30_000));
        rig.pass(5);
        assert_eq!(rig.k.machine.state, Vm::Running, "the game is over");

        let mut rig = Rig::with(Vm::Paused, kept(T0 - 130_000));
        rig.k.world.game = Some("Longshot.exe is running".into());
        rig.pass(5);
        assert_eq!(rig.k.machine.state, Vm::Saved, "the game has run for two minutes");
        assert_eq!(rig.holders(), ["cody"]);
    }

    #[test]
    fn frozen_by_hand_it_stays_frozen() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        rig.k.machine.state = Vm::Paused;
        rig.pass(10);
        assert_eq!(rig.k.machine.state, Vm::Paused);
    }

    #[test]
    fn saved_by_somebody_else_ends_the_holds_and_nothing_starts_it_again() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        rig.k.machine.state = Vm::Saved;
        rig.pass(10);
        assert!(rig.holders().is_empty());
        assert_eq!(rig.k.machine.did, [Act::Start]);
        assert!(!rig.k.world.awake);
    }

    #[test]
    fn what_happens_right_after_a_wake_is_not_a_hand() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        let now = rig.now();
        rig.k.woke(now);
        rig.k.machine.state = Vm::Saved;
        rig.pass(5);
        assert_eq!(rig.holders(), ["cody"]);
    }

    #[test]
    fn a_machine_started_by_hand_is_left_alone() {
        let mut rig = Rig::new(Vm::Running);
        rig.pass(60);
        assert_eq!(rig.k.machine.state, Vm::Running);
        assert!(rig.k.machine.did.is_empty());
    }

    #[test]
    fn without_memory_it_does_not_start() {
        let mut rig = Rig::new(Vm::Saved);
        rig.k.world.free = 19 << 30;
        rig.hold("cody", 10);
        assert_eq!(rig.answer("cody"), Some(Err(Refusal::Memory)));
        assert!(rig.holders().is_empty());
        rig.k.world.free = 20 << 30;
        rig.hold("cody", 10);
        rig.pass(5);
        assert_eq!(rig.answer("cody"), Some(Ok(())));
    }

    #[test]
    fn taking_no_jobs_refuses_cody_and_the_forge_but_not_the_phone() {
        let mut rig = Rig::new(Vm::Saved);
        rig.k.takes_jobs(false);
        for who in ["cody", "forge"] {
            rig.hold(who, 10);
            assert_eq!(rig.answer(who), Some(Err(Refusal::Closed)));
        }
        rig.hold("sim", 10);
        rig.pass(5);
        assert_eq!(rig.answer("sim"), Some(Ok(())));
    }

    #[test]
    fn a_start_that_fails_leaves_no_hold() {
        let mut rig = Rig::new(Vm::Saved);
        rig.k.machine.broken = Some(Act::Start);
        rig.hold("cody", 10);
        rig.pass(5);
        assert_eq!(rig.answer("cody"), Some(Err(Refusal::Failed)));
        assert!(rig.holders().is_empty());
        assert_eq!(rig.k.machine.did, [Act::Start], "not again and again");
    }

    #[test]
    fn save_now_ends_every_hold_and_off_shuts_linux_down() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        let now = rig.now();
        rig.k.sleep(Ticket::Order("sleep".into()), now);
        rig.pass(5);
        assert_eq!(rig.answer("sleep"), Some(Ok(())));
        assert_eq!(rig.k.machine.state, Vm::Saved);
        assert!(rig.holders().is_empty());
        let now = rig.now();
        rig.k.off(Ticket::Order("off".into()), now);
        rig.pass(10);
        assert_eq!(rig.answer("off"), Some(Ok(())));
        assert_eq!(rig.k.machine.did, [Act::Start, Act::Save, Act::Start, Act::ShutDown]);
    }

    #[test]
    fn a_hold_that_comes_while_it_saves_starts_it_again() {
        let mut rig = Rig::new(Vm::Saved);
        rig.running();
        rig.release("cody");
        assert_eq!(rig.k.vm(), Vm::Saving);
        rig.hold("forge", 10);
        rig.pass(10);
        assert_eq!(rig.answer("forge"), Some(Ok(())));
        assert_eq!(rig.k.machine.state, Vm::Running);
    }
}
