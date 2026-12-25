//! The service's two threads, apart from Windows: one owns the keeper and hears the pipe, the page's orders and
//! Windows' power events; one reports to the page. A page that is slow or gone never holds up a game.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use shared::{Done, Order, PcOrders, PcReport, Refusal, State, Vm, What};

use crate::keeper::{Keeper, Kept, Machine, Readings, Ticket, World};
use crate::log::log;
use crate::view::{self, Own};
use crate::wire::{Reply, Request, Status, name_ok};

/// How often the machine and the game are looked after.
pub const TICK_MS: u64 = 500;
const READ_EVERY_MS: u64 = 2_000;
const REMEMBERED: usize = 128;

pub enum Msg {
    Call {
        request: Request,
        admin: bool,
        reply: Sender<Reply>,
    },
    Orders(Vec<Order>),
    /// Windows is about to sleep; answered once the page knows, or cannot be told.
    Suspend(Sender<()>),
    Resume,
    Stop,
}

/// The page, as the reporter reaches it.
pub trait Page: Send {
    fn post(&mut self, report: &PcReport) -> Result<PcOrders, String>;
    /// The connection is old, as after a sleep.
    fn reconnect(&mut self) {}
}

#[derive(Default)]
pub struct Inner {
    pub report: Option<PcReport>,
    pub done: Vec<Done>,
    pub stop: Vec<String>,
    pub page: Option<State>,
    pub connected: bool,
    pub woken: bool,
    pub sleeping: bool,
    pub asleep: Vec<Sender<()>>,
    pub fresh: bool,
    pub quit: bool,
}

/// What the two threads tell each other.
#[derive(Default)]
pub struct Board {
    inner: Mutex<Inner>,
    wake: Condvar,
}

impl Board {
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self, inner: &mut Inner) {
        inner.woken = true;
        self.wake.notify_all();
    }
}

pub struct Agent<M, W> {
    pub keeper: Keeper<M, W>,
    board: Arc<Board>,
    persist: Box<dyn FnMut(&Kept) + Send>,
    saved: Kept,
    url: String,
    version: String,
    calls: HashMap<u64, Sender<Reply>>,
    next_call: u64,
    /// Orders taken on, and their answers once there are any: the page repeats one until it hears it.
    seen: VecDeque<(String, Option<Done>)>,
    readings: Readings,
    read_at: u64,
}

impl<M: Machine, W: World> Agent<M, W> {
    pub fn new(
        keeper: Keeper<M, W>,
        board: Arc<Board>,
        url: String,
        version: String,
        persist: Box<dyn FnMut(&Kept) + Send>,
    ) -> Self {
        let saved = keeper.kept().clone();
        Agent {
            keeper,
            board,
            persist,
            saved,
            url,
            version,
            calls: HashMap::new(),
            next_call: 0,
            seen: VecDeque::new(),
            readings: Readings::default(),
            read_at: 0,
        }
    }

    /// Runs until told to stop.
    pub fn run(mut self, messages: Receiver<Msg>, clock: impl Fn() -> u64) {
        let mut due = 0u64;
        loop {
            let wait = due.saturating_sub(clock()).min(TICK_MS);
            match messages.recv_timeout(Duration::from_millis(wait)) {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(message) => self.handle(message, clock()),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = clock();
            // A clock set back must not stop the ticking.
            if now >= due || due - now > TICK_MS {
                due = now + TICK_MS;
                self.keeper.tick(now);
            }
            self.after(now);
        }
        self.keeper.world.stay_awake(false);
        let mut inner = self.board.lock();
        inner.quit = true;
        self.board.wake(&mut inner);
    }

    pub fn handle(&mut self, message: Msg, now: u64) {
        match message {
            Msg::Call { request, admin, reply } => self.call(request, admin, reply, now),
            Msg::Orders(orders) => orders.into_iter().for_each(|order| self.order(order, now)),
            Msg::Suspend(told) => {
                log("Windows goes to sleep");
                self.after(now);
                let mut inner = self.board.lock();
                inner.sleeping = true;
                inner.asleep.push(told);
                self.board.wake(&mut inner);
            }
            Msg::Resume => {
                log("Windows woke");
                self.keeper.woke(now);
                let mut inner = self.board.lock();
                inner.sleeping = false;
                inner.fresh = true;
                self.board.wake(&mut inner);
            }
            Msg::Stop => {}
        }
    }

    fn call(&mut self, request: Request, admin: bool, reply: Sender<Reply>, now: u64) {
        let refuse = |said: &str| Reply { ok: false, why: Some(Refusal::Failed), said: said.into(), status: None };
        if request.needs_admin() && !admin {
            let _ = reply.send(refuse("this needs an administrator"));
            return;
        }
        if let Request::Hold { who, .. } | Request::Release { who } = &request
            && !name_ok(who)
        {
            let _ = reply.send(refuse("a holder's name is small letters, digits and -"));
            return;
        }
        match request {
            Request::Status { idle_ms, full } => {
                if let Some(idle) = idle_ms {
                    self.keeper.world.told_idle(idle);
                }
                let status = self.status(full, now);
                let _ = reply.send(Reply { ok: true, status: Some(Box::new(status)), ..Reply::default() });
            }
            Request::Takes { on } => {
                self.keeper.takes_jobs(on);
                let _ = reply.send(Reply { ok: true, ..Reply::default() });
            }
            Request::Stop { job } => {
                let mut inner = self.board.lock();
                let ok = job.len() <= 200 && inner.stop.len() < 32;
                if ok && !inner.stop.contains(&job) {
                    inner.stop.push(job);
                    self.board.wake(&mut inner);
                }
                let _ = reply.send(Reply { ok, ..Reply::default() });
            }
            Request::Sleep => {
                let ticket = self.wait_for(reply);
                self.keeper.sleep(ticket, now);
            }
            Request::Hold { who, minutes } => {
                let ticket = self.wait_for(reply);
                self.keeper.hold(ticket, &who, minutes, now);
            }
            Request::Release { who } => {
                let ticket = self.wait_for(reply);
                self.keeper.release(ticket, &who, now);
            }
            Request::Off => {
                let ticket = self.wait_for(reply);
                self.keeper.off(ticket, now);
            }
        }
    }

    /// Keeps a caller's end of the line until the keeper has its answer.
    fn wait_for(&mut self, reply: Sender<Reply>) -> Ticket {
        self.next_call += 1;
        self.calls.insert(self.next_call, reply);
        Ticket::Call(self.next_call)
    }

    fn order(&mut self, order: Order, now: u64) {
        if let Some((_, done)) = self.seen.iter().find(|(id, _)| *id == order.id) {
            if let Some(done) = done.clone() {
                self.tell(done);
            }
            return;
        }
        if self.seen.len() >= REMEMBERED {
            self.seen.pop_front();
        }
        self.seen.push_back((order.id.clone(), None));
        let ticket = Ticket::Order(order.id.clone());
        match order.what {
            What::Hold { who, minutes } if name_ok(&who) => self.keeper.hold(ticket, &who, minutes, now),
            What::Release { who } if name_ok(&who) => self.keeper.release(ticket, &who, now),
            What::Takes { on } => {
                self.keeper.takes_jobs(on);
                self.finished(order.id, Ok(()));
            }
            What::Sleep => self.keeper.sleep(ticket, now),
            _ => self.finished(order.id, Err(Refusal::Failed)),
        }
    }

    fn finished(&mut self, id: String, result: Result<(), Refusal>) {
        let done = Done { id: id.clone(), ok: result.is_ok(), why: result.err() };
        if let Some((_, slot)) = self.seen.iter_mut().find(|(seen, _)| *seen == id) {
            *slot = Some(done.clone());
        }
        self.tell(done);
    }

    fn tell(&mut self, done: Done) {
        let mut inner = self.board.lock();
        if !inner.done.iter().any(|d| d.id == done.id) {
            if inner.done.len() >= REMEMBERED {
                inner.done.remove(0);
            }
            inner.done.push(done);
            self.board.wake(&mut inner);
        }
    }

    /// Sends the answers there are, keeps what has to outlive the service and hands the reporter the picture.
    pub fn after(&mut self, now: u64) {
        for answer in self.keeper.answers() {
            match answer.ticket {
                Ticket::Order(id) => self.finished(id, answer.result.map_err(|no| no.why)),
                Ticket::Call(number) => {
                    if let Some(reply) = self.calls.remove(&number) {
                        let status = Some(Box::new(self.status(false, now)));
                        let _ = reply.send(match answer.result {
                            Ok(()) => Reply { ok: true, status, ..Reply::default() },
                            Err(no) => Reply { ok: false, why: Some(no.why), said: no.text, status },
                        });
                    }
                }
            }
        }
        if *self.keeper.kept() != self.saved {
            self.saved = self.keeper.kept().clone();
            (self.persist)(&self.saved);
        }
        if now.saturating_sub(self.read_at) >= READ_EVERY_MS {
            self.read_at = now;
            self.readings = self.keeper.world.readings();
        }
        let report = PcReport {
            v: 1,
            program: self.version.clone(),
            vm: self.keeper.vm(),
            playing: self.keeper.game().is_some(),
            in_use: self.keeper.in_use(),
            takes: self.keeper.takes(),
            cpu: self.readings.cpu,
            mem: self.readings.mem,
            disk: self.readings.disk,
            holds: self.keeper.holds().to_vec(),
            done: Vec::new(),
            stop: Vec::new(),
            sleeping: false,
        };
        let mut inner = self.board.lock();
        let news = inner.report.as_ref().is_none_or(|old| {
            (old.vm, old.playing, old.takes, &old.holds) != (report.vm, report.playing, report.takes, &report.holds)
        });
        inner.report = Some(report);
        if news {
            self.board.wake(&mut inner);
        }
    }

    fn status(&mut self, full: bool, now: u64) -> Status {
        // Three more questions to Hyper-V: only for one who asks for all.
        let (load, limit, memory) = if full {
            let running = self.keeper.vm() == Vm::Running;
            let machine = &mut self.keeper.machine;
            (running.then(|| machine.load()), machine.limit().ok(), machine.memory().ok().map(|b| (b + (1 << 29)) >> 30))
        } else {
            (None, None, None)
        };
        let (page, connected) = {
            let inner = self.board.lock();
            (inner.page.clone(), inner.connected)
        };
        let own = Own {
            now: now / 1000,
            vm: self.keeper.vm(),
            playing: self.keeper.game().is_some(),
            takes: self.keeper.takes(),
            in_use: self.keeper.in_use(),
            cpu: self.readings.cpu,
            mem: self.readings.mem,
            disk: self.readings.disk,
            holds: self.keeper.holds().to_vec(),
        };
        Status {
            vm: own.vm,
            playing: self.keeper.game().map(str::to_string),
            in_use: own.in_use,
            takes: own.takes,
            holds: own.holds.clone(),
            limit,
            load,
            memory_gb: memory,
            connected,
            url: self.url.clone(),
            version: self.version.clone(),
            trouble: self.keeper.trouble().map(str::to_string),
            state: view::state(page.as_ref(), &own),
        }
    }
}

/// How long until the next report when the page does not say.
pub fn own_interval(report: &PcReport) -> u32 {
    if report.playing {
        10
    } else if matches!(report.vm, Vm::Running | Vm::Starting | Vm::Saving) {
        2
    } else {
        5
    }
}

/// Reports until the board says to quit.
pub fn report_loop(board: &Board, mut page: impl Page, orders: &Sender<Msg>) {
    let mut failing = false;
    loop {
        let (report, fresh) = {
            let mut inner = board.lock();
            while inner.report.is_none() && !inner.quit {
                inner = board.wake.wait(inner).unwrap_or_else(|e| e.into_inner());
            }
            if inner.quit {
                return;
            }
            inner.woken = false;
            let Some(mut report) = inner.report.clone() else { return };
            report.done = inner.done.clone();
            report.stop = inner.stop.clone();
            report.sleeping = inner.sleeping;
            (report, std::mem::take(&mut inner.fresh))
        };
        if fresh {
            page.reconnect();
        }
        let result = page.post(&report);
        let mut given = Vec::new();
        let next = {
            let mut inner = board.lock();
            let next = match result {
                Ok(answer) => {
                    if failing {
                        log("the page answers again");
                        failing = false;
                    }
                    inner.done.retain(|d| !report.done.contains(d));
                    inner.stop.retain(|s| !report.stop.contains(s));
                    inner.connected = true;
                    inner.page = answer.state;
                    given = answer.orders;
                    answer.next.clamp(1, 60)
                }
                Err(why) => {
                    if !failing {
                        log(&format!("the page does not answer: {why}"));
                        failing = true;
                    }
                    inner.connected = false;
                    inner.page = None;
                    own_interval(&report)
                }
            };
            if report.sleeping {
                for told in inner.asleep.drain(..) {
                    let _ = told.send(());
                }
            }
            next
        };
        if !given.is_empty() && orders.send(Msg::Orders(given)).is_err() {
            return;
        }
        let inner = board.lock();
        // After the last report before a sleep, nothing more until Windows is back or says otherwise.
        if report.sleeping {
            drop(board.wake.wait_timeout_while(inner, Duration::from_secs(60), |i| i.sleeping && !i.quit));
        } else {
            drop(board.wake.wait_timeout_while(inner, Duration::from_secs(next.into()), |i| !i.woken && !i.quit));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::mpsc::channel;

    use super::*;
    use crate::fake::{FakeMachine, FakeWorld, pc};

    const T0: u64 = 1_800_000_000_000;

    fn agent(state: Vm) -> (Agent<FakeMachine, FakeWorld>, Arc<Board>, Rc<Cell<u64>>) {
        let clock = Rc::new(Cell::new(T0));
        let (machine, world) = pc(&clock, state);
        let board = Arc::new(Board::default());
        let keeper = Keeper::new(machine, world, Kept::default());
        (Agent::new(keeper, board.clone(), "https://page.test".into(), "0.1.0".into(), Box::new(|_| {})), board, clock)
    }

    fn pass(agent: &mut Agent<FakeMachine, FakeWorld>, clock: &Cell<u64>, seconds: u64) {
        for _ in 0..seconds * 2 {
            clock.set(clock.get() + TICK_MS);
            agent.keeper.tick(clock.get());
            agent.after(clock.get());
        }
    }

    fn orders() -> Vec<Order> {
        let text = std::fs::read_to_string(format!("{}/../../contract/orders-pc.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
        serde_json::from_str::<PcOrders>(&text).unwrap().orders
    }

    #[test]
    fn each_order_is_done_once_and_answered_each_time_it_is_asked() {
        let (mut agent, board, clock) = agent(Vm::Saved);
        let hold = orders()[0].clone();
        agent.handle(Msg::Orders(vec![hold.clone()]), clock.get());
        assert!(board.lock().done.is_empty(), "not before it runs");
        pass(&mut agent, &clock, 5);
        assert_eq!(board.lock().done, [Done { id: "9".into(), ok: true, why: None }]);
        assert_eq!(board.lock().report.as_ref().unwrap().vm, Vm::Running);
        board.lock().done.clear();
        agent.handle(Msg::Orders(vec![hold]), clock.get());
        assert_eq!(board.lock().done.len(), 1);
        assert_eq!(agent.keeper.machine.did.len(), 1);
    }

    #[test]
    fn the_four_orders_of_the_contract() {
        let (mut agent, board, clock) = agent(Vm::Saved);
        agent.handle(Msg::Orders(orders()), clock.get());
        pass(&mut agent, &clock, 15);
        let mut done: Vec<String> = board.lock().done.iter().map(|d| d.id.clone()).collect();
        done.sort_unstable();
        assert_eq!(done, ["10", "11", "12", "9"]);
        assert!(!agent.keeper.takes());
        assert_eq!(agent.keeper.machine.state, Vm::Saved);
    }

    #[test]
    fn who_is_no_administrator_cannot_hold() {
        let (mut agent, _, clock) = agent(Vm::Saved);
        let (tx, rx) = channel();
        agent.handle(
            Msg::Call { request: Request::Hold { who: "sim".into(), minutes: 60 }, admin: false, reply: tx },
            clock.get(),
        );
        assert!(!rx.try_recv().unwrap().ok);
        assert!(agent.keeper.holds().is_empty());
        let (tx, rx) = channel();
        agent
            .handle(Msg::Call { request: Request::Hold { who: "sim".into(), minutes: 60 }, admin: true, reply: tx }, clock.get());
        assert!(rx.try_recv().is_err(), "answered once it runs");
        pass(&mut agent, &clock, 5);
        let reply = rx.try_recv().unwrap();
        assert!(reply.ok && reply.status.unwrap().vm == Vm::Running);
    }

    struct Once {
        seen: Sender<PcReport>,
        answers: VecDeque<Result<PcOrders, String>>,
    }

    impl Page for Once {
        fn post(&mut self, report: &PcReport) -> Result<PcOrders, String> {
            self.seen.send(report.clone()).unwrap();
            self.answers.pop_front().unwrap_or_else(|| Ok(PcOrders { next: 60, ..PcOrders::default() }))
        }
    }

    #[test]
    fn what_the_page_has_not_answered_is_said_again_and_the_last_word_before_sleep_is_sleeping() {
        let (mut agent, board, clock) = agent(Vm::Saved);
        let (seen, reports) = channel();
        let (orders, _given) = channel();
        let (tx, _rx) = channel();
        agent.handle(Msg::Call { request: Request::Stop { job: "forge:1".into() }, admin: false, reply: tx }, clock.get());
        agent.after(clock.get());
        let page = Once { seen, answers: [Err("away".to_string())].into() };
        let reporter = {
            let board = board.clone();
            std::thread::spawn(move || report_loop(&board, page, &orders))
        };
        let next = || reports.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(next().stop, ["forge:1"]);
        // Said again as soon as something else happens, and gone once answered.
        let (told, asleep) = channel();
        agent.handle(Msg::Suspend(told), clock.get());
        let last = next();
        assert!(last.sleeping);
        assert_eq!(last.stop, ["forge:1"]);
        asleep.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(board.lock().stop.is_empty() && board.lock().connected);
        agent.handle(Msg::Resume, clock.get());
        assert!(!next().sleeping);
        {
            let mut inner = board.lock();
            inner.quit = true;
            board.wake(&mut inner);
        }
        reporter.join().unwrap();
    }
}
