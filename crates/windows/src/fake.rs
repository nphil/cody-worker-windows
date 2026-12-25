//! A made-up machine and a made-up PC, for the rules' tests.

use std::cell::Cell;
use std::rc::Rc;

use shared::Vm;

use crate::keeper::{Act, Machine, Progress, World};

pub struct FakeMachine {
    pub state: Vm,
    pub clock: Rc<Cell<u64>>,
    /// How long an action takes.
    pub takes_ms: u64,
    pub job: Option<(Act, u64)>,
    pub did: Vec<Act>,
    pub limit: u8,
    pub memory: u64,
    /// The action that does not work.
    pub broken: Option<Act>,
}

impl Machine for FakeMachine {
    fn state(&mut self) -> Result<Vm, String> {
        Ok(self.state)
    }

    fn begin(&mut self, act: Act) -> Result<(), String> {
        assert!(self.job.is_none(), "one action at a time");
        let fits = match act {
            Act::Start => matches!(self.state, Vm::Saved | Vm::Off),
            Act::Resume => self.state == Vm::Paused,
            Act::Pause => self.state == Vm::Running,
            Act::Save => matches!(self.state, Vm::Running | Vm::Paused),
            Act::ShutDown => self.state == Vm::Running,
        };
        assert!(fits, "{act:?} while {:?}", self.state);
        self.did.push(act);
        self.job = Some((act, self.clock.get() + self.takes_ms));
        Ok(())
    }

    fn progress(&mut self) -> Progress {
        let (act, at) = self.job.expect("asked without an action");
        if self.clock.get() < at {
            return Progress::Busy;
        }
        self.job = None;
        if self.broken == Some(act) {
            return Progress::Done(Err("broken".into()));
        }
        self.state = match act {
            Act::Start | Act::Resume => Vm::Running,
            Act::Pause => Vm::Paused,
            Act::Save => Vm::Saved,
            Act::ShutDown => Vm::Off,
        };
        Progress::Done(Ok(()))
    }

    fn limit(&mut self) -> Result<u8, String> {
        Ok(self.limit)
    }

    fn set_limit(&mut self, percent: u8) -> Result<(), String> {
        self.limit = percent;
        Ok(())
    }

    fn memory(&mut self) -> Result<u64, String> {
        Ok(self.memory)
    }
}

pub struct FakeWorld {
    pub game: Option<String>,
    pub in_use: bool,
    pub free: u64,
    pub awake: bool,
}

impl World for FakeWorld {
    fn game(&mut self) -> Option<String> {
        self.game.clone()
    }

    fn in_use(&mut self) -> bool {
        self.in_use
    }

    fn free_memory(&mut self) -> u64 {
        self.free
    }

    fn stay_awake(&mut self, on: bool) {
        self.awake = on;
    }
}

pub fn pc(clock: &Rc<Cell<u64>>, state: Vm) -> (FakeMachine, FakeWorld) {
    let machine = FakeMachine {
        state,
        clock: clock.clone(),
        takes_ms: 3_000,
        job: None,
        did: Vec::new(),
        limit: 50,
        memory: 16 << 30,
        broken: None,
    };
    let world = FakeWorld { game: None, in_use: true, free: 40 << 30, awake: false };
    (machine, world)
}
