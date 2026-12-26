mod frames;
#[cfg(test)]
mod tests;

use super::*;
pub(super) use frames::Frames;
use frames::{Frame, parse};
use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

// What one slot may have waiting. One request of any allowed size always fits an empty queue.
const EACH: usize = 32;
const BYTES: usize = LIMIT;
const LONGEST: Duration = Duration::from_secs(60);
// What a refused request is told while nobody knows how long requests take.
const FIRST: Duration = Duration::from_millis(100);
// How many of the last requests say how long the next take, and how many promises a slot keeps.
const RECENT: usize = 16;
const PROMISES: usize = 1024;
// How many deliveries share a sync at most. The first of them waits for the work of the others.
const TOGETHER: usize = 16;
// No further one starts after this: other processes wait for the ledger, and a check can take long.
pub(super) const HELD: Duration = Duration::from_millis(20);

struct Turns<T> {
    slots: Vec<(usize, VecDeque<(usize, T)>)>,
    ring: VecDeque<usize>,
}

impl<T> Turns<T> {
    fn new(slots: usize) -> Self {
        Self { slots: (0..slots).map(|_| (0, VecDeque::new())).collect(), ring: VecDeque::new() }
    }

    fn has_room(&self, slot: usize, bytes: usize) -> bool {
        let (held, own) = &self.slots[slot];
        own.len() < EACH && held + bytes <= BYTES
    }

    fn offer(&mut self, slot: usize, bytes: usize, job: T) -> bool {
        if !self.has_room(slot, bytes) {
            return false;
        }
        let (held, own) = &mut self.slots[slot];
        if own.is_empty() {
            self.ring.push_back(slot);
        }
        *held += bytes;
        own.push_back((bytes, job));
        true
    }

    // The oldest request of the slot whose turn it is.
    fn take(&mut self) -> Option<(usize, T)> {
        let slot = self.ring.pop_front()?;
        let (held, own) = &mut self.slots[slot];
        let job = own.pop_front()?;
        *held -= job.0;
        if own.is_empty() {
            *own = VecDeque::new();
        } else {
            self.ring.push_back(slot);
        }
        Some(job)
    }

    fn remove(&mut self, slot: usize, at: usize) {
        let (held, own) = &mut self.slots[slot];
        *held -= own.remove(at).map_or(0, |(bytes, _)| bytes);
        if own.is_empty() {
            self.ring.retain(|&other| other != slot);
        }
    }

    // How many turns of the slot make room for a request of this size.
    fn until(&self, slot: usize, bytes: usize) -> usize {
        let (held, own) = &self.slots[slot];
        let (mut left, mut held) = (own.len(), *held);
        for (turns, (size, _)) in own.iter().enumerate() {
            if left < EACH && held + bytes <= BYTES {
                return turns;
            }
            left -= 1;
            held -= size;
        }
        own.len()
    }

    // How many requests run before the slot had this many turns, if nobody asks more.
    fn before(&self, slot: usize, turns: usize) -> usize {
        let others = self.slots.iter().enumerate().filter(|(other, _)| *other != slot);
        turns + others.map(|(_, (_, own))| own.len().min(turns)).sum::<usize>()
    }
}

/// A request that waits. Read, it takes up to about a hundred times its bytes, so only one is kept so: the one that
/// came while nothing waited, which mostly runs at once.
enum Kept {
    Read(Value),
    Bytes(Box<[u8]>),
}

impl Kept {
    fn read(self) -> Frame {
        match self {
            Kept::Read(request) => Ok(request),
            Kept::Bytes(line) => parse(&line),
        }
    }
}

/// What takes a request back: the slot that it names, and a hash of its ID, which can be as long as the frame.
type Name = (Option<u64>, u64);

struct Waiting {
    request: Kept,
    name: Option<Name>,
    delivers: bool,
}

struct State {
    turns: Turns<Waiting>,
    end: Option<Result<(), String>>,
    // A notification, such as a cancel, came for what runs or waits.
    noticed: bool,
    began: Option<Instant>,
    // The request that runs, if a cancel ends it without an answer.
    runs: Option<Name>,
    is_cancelled: bool,
    // How long the last requests ran.
    took: VecDeque<Duration>,
    // For each slot, when the refused requests that did not come again yet were told to.
    told: Vec<Vec<Instant>>,
}

impl State {
    fn new(slots: usize) -> Self {
        Self {
            turns: Turns::new(slots),
            end: None,
            noticed: false,
            began: None,
            runs: None,
            is_cancelled: false,
            took: VecDeque::new(),
            told: vec![Vec::new(); slots],
        }
    }

    fn take(&mut self, now: Instant) -> Option<Kept> {
        if let Some(began) = self.began.take() {
            if self.took.len() == RECENT {
                self.took.pop_front();
            }
            self.took.push_back(now.saturating_duration_since(began));
        }
        (self.runs, self.is_cancelled) = (None, false);
        let (_, job) = self.turns.take()?;
        self.began = Some(now);
        self.runs = job.name;
        Some(job.request)
    }

    // A client of 2026-07-28 gets no answer to what it takes back, and what waits never runs. Without a slot
    // the ID has to name one request alone.
    fn cancel(&mut self, slot: &Value, id: u64) {
        let is_meant = |(own, name): Name| name == id && (slot.is_null() || (own.is_some() && slot.as_u64() == own));
        let waiting = self.turns.slots.iter().enumerate().flat_map(|(slot, (_, own))| {
            own.iter().enumerate().map(move |(at, (_, waiting))| (Some((slot, at)), waiting.name))
        });
        let mut found = waiting.chain([(None, self.runs)]).filter(|(_, name)| name.is_some_and(is_meant));
        let (Some((place, _)), None) = (found.next(), found.next()) else { return };
        drop(found);
        match place {
            Some((slot, at)) => self.turns.remove(slot, at),
            None => self.is_cancelled = true,
        }
    }

    // The mean without the longest: the first request reads the whole ledger, those after it only what is new.
    fn each(&self) -> Option<Duration> {
        let longest = self.took.iter().max().filter(|_| self.took.len() > 1)?;
        Some((self.took.iter().sum::<Duration>() - *longest) / (self.took.len() - 1) as u32)
    }

    // When to ask again what the slot has no room for. Nobody can take back what a client was told, so
    // the time one request already ran counts once: a client waits at most about as long again.
    fn after(&mut self, slot: usize, bytes: usize, now: Instant) -> Duration {
        let ran = self.began.map_or(Duration::ZERO, |began| now.saturating_duration_since(began));
        self.told[slot].retain(|due| *due > now);
        let after = match self.each() {
            None => ran.max(FIRST),
            Some(each) => {
                let left = if ran > each { ran } else { each - ran };
                let turns = self.turns.until(slot, bytes) + self.told[slot].len();
                left + each * self.turns.before(slot, turns) as u32
            }
        };
        let after = Duration::from_millis(after.min(LONGEST).as_millis() as u64 + 1).min(LONGEST);
        if self.told[slot].len() < PROMISES {
            self.told[slot].push(now + after);
        }
        after
    }
}

/// The ID by which a request can be taken back.
pub(super) fn cancellable(request: &Value) -> Option<&Value> {
    Revision::of(request).is_ok_and(Revision::is_stateless).then(|| &request["id"])
}

/// What the slots of a router asked and nobody began yet. A second thread fills it, so a full
/// slot is told at once, also while a request runs.
pub(super) struct Inbox {
    state: Mutex<State>,
    changed: Condvar,
}

impl Inbox {
    pub(super) fn open(slots: usize) -> Arc<Self> {
        let inbox = Arc::new(Self { state: Mutex::new(State::new(slots)), changed: Condvar::new() });
        let filled = inbox.clone();
        std::thread::spawn(move || {
            let end = filled.fill(slots, Frames::stdin());
            filled.state.lock().unwrap().end = Some(end);
            filled.changed.notify_one();
        });
        inbox
    }

    fn fill<R: io::Read>(&self, slots: usize, mut frames: Frames<R>) -> Result<(), String> {
        // Keyed at random, so that nobody can choose an ID that takes back the request of another.
        let ids = RandomState::new();
        while let Some(frame) = frames.read()? {
            let asked = frame.and_then(|request| match route(&request, slots)? {
                Some((slot, _)) => {
                    let own = &request["params"]["_meta"][SESSION];
                    let name = cancellable(&request).map(|id| (own.as_u64(), ids.hash_one(id)));
                    self.offer(slot, &frames.line, request, name)
                }
                None => {
                    let back = revision::cancelled(&request).map(|id| ids.hash_one(id));
                    let mut state = self.state.lock().unwrap();
                    if let Some(id) = back {
                        state.cancel(&request["params"]["_meta"][SESSION], id);
                    }
                    state.noticed = state.began.is_some() || !state.turns.ring.is_empty();
                    self.changed.notify_one();
                    Ok(())
                }
            });
            frames.recycle();
            if let Err(refusal) = asked {
                write_reply(&mut io::stdout().lock(), &refusal).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn offer(&self, slot: usize, line: &[u8], request: Value, name: Option<Name>) -> Result<(), Value> {
        let (bytes, id) = (line.len(), request["id"].clone());
        let mut state = self.state.lock().unwrap();
        if state.turns.has_room(slot, bytes) {
            let (is_next, delivers) = (state.turns.ring.is_empty(), delivers(&request));
            let request = if is_next { Kept::Read(request) } else { Kept::Bytes(line.into()) };
            state.turns.offer(slot, bytes, Waiting { request, name, delivers });
            self.changed.notify_one();
            return Ok(());
        }
        // A turn of this slot frees one place, so each refused request is told a turn of its own.
        let after = state.after(slot, bytes, Instant::now());
        drop(state);
        let mut refusal = error(&id, -32000, "saturated");
        refusal["error"]["data"] = json!({"retryable":true,"after_ms":after.as_millis() as u64});
        Err(refusal)
    }

    pub(super) fn take(&self) -> Result<Option<Frame>, String> {
        let mut state = self.state.lock().unwrap();
        state.noticed &= !state.turns.ring.is_empty();
        loop {
            if let Some(request) = state.take(Instant::now()) {
                drop(state);
                return Ok(Some(request.read()));
            }
            if let Some(end) = state.end.take() {
                return end.map(|()| None);
            }
            state = self.changed.wait(state).unwrap();
        }
    }

    /// The next request if it is there already and delivers.
    fn take_delivery(&self) -> Option<Value> {
        let mut state = self.state.lock().unwrap();
        let slot = *state.turns.ring.front()?;
        let is_one = state.turns.slots[slot].1.front().is_some_and(|(_, next)| next.delivers);
        let next = is_one.then(|| state.take(Instant::now())).flatten()?;
        drop(state);
        next.read().ok()
    }

    /// Whether the request that ran was taken back.
    pub(super) fn is_cancelled(&self) -> bool {
        self.state.lock().unwrap().is_cancelled
    }

    /// Whether a request, a notification or the end comes within `pause`.
    pub(super) fn comes(&self, pause: Duration) -> bool {
        let state = self.state.lock().unwrap();
        let idle = |s: &mut State| s.turns.ring.is_empty() && s.end.is_none() && !s.noticed;
        let start = Instant::now();
        let (mut state, waited) = self.changed.wait_timeout_while(state, pause, idle).unwrap();
        // Any request ends such a wait, so it says nothing of how long the next ones take.
        state.began = state.began.map(|began| began + start.elapsed());
        !waited.timed_out()
    }
}

fn delivers(request: &Value) -> bool {
    request["method"] == "tools/call" && request["params"]["name"] == "give"
}

/// Runs `request` and, if it delivers, the deliveries that wait right behind it, with one sync of the ledger
/// for all. No answer is given before that. Only `give` may run so: until the sync the ledger is locked, and
/// `give` opens it nowhere but in `Market::deals`.
pub(super) fn together(
    m: &mut Market,
    inbox: Option<&Inbox>,
    request: Value,
    longest: Duration,
    mut dispatch: impl FnMut(&mut Market, Value) -> Result<Option<Response>, String>,
) -> Result<Vec<Response>, String> {
    let Some(inbox) = inbox.filter(|_| delivers(&request)) else {
        return Ok(dispatch(m, request)?.into_iter().collect());
    };
    m.deals.hold(true);
    let start = Instant::now();
    let next = std::iter::from_fn(|| if start.elapsed() < longest { inbox.take_delivery() } else { None });
    let mut answers = Vec::new();
    let ran = std::iter::once(request).chain(next).take(TOGETHER).try_for_each(|request| {
        answers.extend(dispatch(m, request)?);
        Ok(())
    });
    m.deals.hold(false);
    let synced = m.deals.sync();
    ran.map(|()| told(answers, synced))
}

// What was written says so only if it is on the disk.
fn told(mut answers: Vec<Response>, synced: Result<(), String>) -> Vec<Response> {
    if let Err(lost) = synced {
        for answer in &mut answers {
            if let Response::Call { id, revision, .. } = answer {
                let mut result = json!({"isError":true,"content":[{"type":"text","text":lost}]});
                revision.complete(&mut result);
                *answer = Response::Json(json!({"jsonrpc":"2.0","id":id.take(),"result":result}));
            }
        }
    }
    answers
}
