use super::*;
use std::collections::VecDeque;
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

struct Turns<T> {
    slots: Vec<(usize, VecDeque<(usize, T)>)>,
    ring: VecDeque<usize>,
}

impl<T> Turns<T> {
    fn new(slots: usize) -> Self {
        Self { slots: (0..slots).map(|_| (0, VecDeque::new())).collect(), ring: VecDeque::new() }
    }

    fn offer(&mut self, slot: usize, bytes: usize, job: T) -> bool {
        let (held, own) = &mut self.slots[slot];
        if own.len() == EACH || *held + bytes > BYTES {
            return false;
        }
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

pub(super) struct Frames<R> {
    input: io::BufReader<R>,
    line: Vec<u8>,
    large: bool,
    // What came after the request that ran and does not cancel it.
    held: Option<Option<Frame>>,
}

// A request with its size, or the answer to a frame that holds none.
type Frame = Result<(usize, Value), Value>;

impl Frames<io::StdinLock<'static>> {
    pub(super) fn stdin() -> Self {
        Self { input: io::BufReader::new(io::stdin().lock()), line: Vec::new(), large: false, held: None }
    }

    /// Whether the message that came next takes back the request that ran.
    pub(super) fn is_cancelled(&mut self, id: &Value) -> Result<bool, String> {
        if !self.is_waiting() && !subscribe::has_input(0) {
            return Ok(false);
        }
        let next = self.next()?;
        if let Some(Ok((_, notice))) = &next
            && revision::cancelled(notice) == Some(id)
        {
            return Ok(true);
        }
        self.held = Some(next);
        Ok(false)
    }
}

impl<R: io::Read> Frames<R> {
    pub(super) fn is_waiting(&self) -> bool {
        !self.input.buffer().is_empty()
    }

    pub(super) fn next(&mut self) -> Result<Option<Frame>, String> {
        if let Some(held) = self.held.take() {
            return Ok(held);
        }
        let n = crate::read_frame(&mut self.input, &mut self.line, LIMIT).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(None);
        }
        if n > LIMIT {
            (self.line, self.large) = (Vec::new(), false);
            return Ok(Some(Err(error(&Value::Null, -32600, "MCP request exceeds 1 MiB"))));
        }
        let request = serde_json::from_slice(&self.line);
        recycle_input(&mut self.line, &mut self.large);
        Ok(Some(request.map(|r| (n, r)).map_err(|_| error(&Value::Null, -32700, "Parse error"))))
    }
}

struct State {
    turns: Turns<Value>,
    end: Option<Result<(), String>>,
    // A notification, such as a cancel, came for what runs or waits.
    noticed: bool,
    began: Option<Instant>,
    // The slot and ID of the request that runs, if a cancel ends it without an answer.
    runs: Option<(Value, Value)>,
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

    fn take(&mut self, now: Instant) -> Option<(usize, Value)> {
        if let Some(began) = self.began.take() {
            if self.took.len() == RECENT {
                self.took.pop_front();
            }
            self.took.push_back(now.saturating_duration_since(began));
        }
        (self.runs, self.is_cancelled) = (None, false);
        let job = self.turns.take()?;
        self.began = Some(now);
        self.runs = cancellable(&job.1);
        Some(job)
    }

    // A client of 2026-07-28 gets no answer to what it takes back, and what waits never runs. Without a slot
    // the ID has to name one request alone.
    fn cancel(&mut self, notice: &Value) {
        let Some(id) = revision::cancelled(notice) else { return };
        let slot = &notice["params"]["_meta"][SESSION];
        let is_meant = |(own, name): &(Value, Value)| name == id && (slot.is_null() || slot == own);
        let waiting = self.turns.slots.iter().enumerate().flat_map(|(slot, (_, own))| {
            own.iter().enumerate().map(move |(at, (_, request))| (Some((slot, at)), cancellable(request)))
        });
        let mut found = waiting.chain([(None, self.runs.clone())]).filter(|(_, r)| r.as_ref().is_some_and(is_meant));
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

/// The slot and ID by which a request can be taken back.
pub(super) fn cancellable(request: &Value) -> Option<(Value, Value)> {
    let is_stateless = Revision::of(request).is_ok_and(Revision::is_stateless);
    is_stateless.then(|| (request["params"]["_meta"][SESSION].clone(), request["id"].clone()))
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
            let end = filled.fill(slots);
            filled.state.lock().unwrap().end = Some(end);
            filled.changed.notify_one();
        });
        inbox
    }

    fn fill(&self, slots: usize) -> Result<(), String> {
        let mut frames = Frames::stdin();
        while let Some(frame) = frames.next()? {
            let asked = frame.and_then(|(bytes, request)| match route(&request, slots)? {
                Some((slot, _)) => self.offer(slot, bytes, request),
                None => {
                    let mut state = self.state.lock().unwrap();
                    state.cancel(&request);
                    state.noticed = state.began.is_some() || !state.turns.ring.is_empty();
                    self.changed.notify_one();
                    Ok(())
                }
            });
            if let Err(refusal) = asked {
                write_reply(&mut io::stdout().lock(), &refusal).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn offer(&self, slot: usize, bytes: usize, request: Value) -> Result<(), Value> {
        let id = request["id"].clone();
        let mut state = self.state.lock().unwrap();
        if state.turns.offer(slot, bytes, request) {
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

    pub(super) fn take(&self) -> Result<Option<(usize, Value)>, String> {
        let mut state = self.state.lock().unwrap();
        state.noticed &= !state.turns.ring.is_empty();
        loop {
            if let Some(job) = state.take(Instant::now()) {
                return Ok(Some(job));
            }
            if let Some(end) = state.end.take() {
                return end.map(|()| None);
            }
            state = self.changed.wait(state).unwrap();
        }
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

// Clients that ask again when told, on a clock of the test: `flood` requests of slot 0, then 4 of each of
// 8 others. The first request that runs takes `first`, all others 3 ms.
#[cfg(test)]
fn obey(flood: usize, first: Duration) -> (Duration, usize, Duration) {
    let (start, step, each) = (Instant::now(), Duration::from_micros(500), Duration::from_millis(3));
    let mut state = State::new(9);
    let slots = std::iter::repeat_n(0, flood).chain((0..32).map(|j| 1 + j % 8));
    let mut later: Vec<_> = slots.map(|slot| (start, slot)).collect();
    let (mut now, mut ends, mut done, mut refused) = (start, start, 0, 0);
    let (mut idle, all) = (Duration::ZERO, later.len());
    while done < all {
        let due: Vec<_> = later.extract_if(.., |(at, _)| *at <= now).collect();
        for (_, slot) in due {
            if !state.turns.offer(slot, 1, Value::Null) {
                refused += 1;
                later.push((now + state.after(slot, 1, now), slot));
            }
        }
        if ends <= now {
            done += usize::from(state.began.is_some());
            let runs = state.take(now).is_some();
            ends = now
                + if !runs {
                    step
                } else if state.took.is_empty() {
                    first
                } else {
                    each
                };
            idle += if runs || done == all { Duration::ZERO } else { step };
        }
        now += step;
    }
    (now - start, refused, idle)
}

#[test]
fn a_slow_first_request_costs_a_flooding_slot_no_more_than_as_long_again() {
    for first in [3, 700, 5_000, 20_000].map(Duration::from_millis) {
        let (wall, refused, idle) = obey(200, first);
        assert!(idle <= first.max(FIRST), "{first:?}: idle for {idle:?} of {wall:?}");
        // Twice as long each time, until the slow one ends.
        let rounds = (first.as_millis() as f64 / 100.0).max(1.0).log2().ceil() as usize;
        assert!(refused <= 168 * (rounds + 5), "{first:?}: {refused} refused");
    }
}

#[test]
fn a_refused_request_is_told_when_there_is_room_for_its_size() {
    let now = Instant::now();
    let each = Duration::from_millis(10);
    let mut state = State::new(3);
    assert_eq!(state.after(0, 1, now), FIRST + Duration::from_millis(1));
    state.told[0].clear();
    state.took.extend([Duration::from_secs(9), each, each]);
    for _ in 0..4 {
        assert!(state.turns.offer(0, BYTES / 4, Value::Null));
    }
    assert!(state.turns.offer(1, 1, Value::Null));
    // One turn, or all four, and the one of the other slot.
    let told = |turns: u64| Duration::from_millis(10 + 10 * (turns + 1) + 1);
    assert_eq!(state.after(0, 1, now), told(1));
    state.told[0].clear();
    assert_eq!(state.after(0, BYTES, now), told(4));
    // The next is told a turn after the promise that stands, until that is due.
    assert_eq!(state.after(0, 1, now), told(2));
    assert_eq!(state.after(0, 1, now + told(4)), told(1));
}

#[test]
fn a_full_slot_is_refused_and_the_slots_take_turns() {
    let mut turns = Turns::new(3);
    let taken = (0..100).filter(|&job| turns.offer(0, 1, job)).count();
    assert_eq!(taken, EACH);
    assert!(turns.offer(2, BYTES, 200) && !turns.offer(2, 1, 201));
    assert!(turns.offer(1, 1, 300) && turns.offer(1, BYTES - 1, 301) && !turns.offer(1, 1, 302));
    let first: Vec<_> = (0..6).map(|_| turns.take().unwrap().1).collect();
    assert_eq!(first, [0, 200, 300, 1, 301, 2]);
    assert!(turns.offer(2, BYTES, 202));
    let rest: Vec<_> = std::iter::from_fn(|| turns.take()).map(|(_, job)| job).collect();
    assert_eq!(rest.len(), EACH - 3 + 1);
    assert_eq!(rest[..3], [3, 202, 4]);
    assert!(turns.ring.is_empty() && turns.slots.iter().all(|(bytes, own)| *bytes == 0 && own.is_empty()));
}

#[test]
fn a_full_slot_never_has_more_than_its_limits() {
    let mut dice = lines::dice::Dice::for_round(17);
    let mut turns = Turns::new(4);
    let (mut asked, mut refused, mut taken) = (0, 0, Vec::new());
    for _ in 0..20_000 {
        if dice.roll(5) < 3 {
            let bytes = if dice.roll(40) == 0 { BYTES } else { 1 + dice.roll(BYTES as u64 / 20) as usize };
            refused += usize::from(!turns.offer(dice.roll(4) as usize, bytes, asked));
            asked += 1;
        } else {
            taken.extend(turns.take().map(|(_, job)| job));
        }
        for (held, own) in &turns.slots {
            assert!(own.len() <= EACH && *held <= BYTES);
            assert_eq!(*held, own.iter().map(|(bytes, _)| bytes).sum::<usize>());
        }
    }
    taken.extend(std::iter::from_fn(|| turns.take()).map(|(_, job)| job));
    assert!(refused > 0);
    assert_eq!(taken.len() + refused, asked);
    taken.sort_unstable();
    taken.dedup();
    assert_eq!(taken.len() + refused, asked, "a request was taken twice");
}
