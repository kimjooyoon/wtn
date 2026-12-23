use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

// What one slot may have waiting. One request of any allowed size always fits an empty queue.
const EACH: usize = 32;
const BYTES: usize = LIMIT;
const LONGEST: Duration = Duration::from_secs(60);
// How far apart refused requests are told to come: a slow first request must not idle a slot for long.
const SPREAD: Duration = Duration::from_secs(1);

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
}

pub(super) struct Frames<R> {
    input: io::BufReader<R>,
    line: Vec<u8>,
    large: bool,
}

// A request with its size, or the answer to a frame that holds none.
type Frame = Result<(usize, Value), Value>;

impl Frames<io::StdinLock<'static>> {
    pub(super) fn stdin() -> Self {
        Self { input: io::BufReader::new(io::stdin().lock()), line: Vec::new(), large: false }
    }
}

impl<R: io::Read> Frames<R> {
    pub(super) fn is_waiting(&self) -> bool {
        !self.input.buffer().is_empty()
    }

    pub(super) fn next(&mut self) -> Result<Option<Frame>, String> {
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
    each: Duration,
    // For each slot, when the last request refused was told to come again.
    free: Vec<Instant>,
}

/// What the slots of a router asked and nobody began yet. A second thread fills it, so a full
/// slot is told at once, also while a request runs.
pub(super) struct Inbox {
    state: Mutex<State>,
    changed: Condvar,
}

impl Inbox {
    pub(super) fn open(slots: usize) -> Arc<Self> {
        let state = State {
            turns: Turns::new(slots),
            end: None,
            noticed: false,
            began: None,
            each: Duration::ZERO,
            free: vec![Instant::now(); slots],
        };
        let inbox = Arc::new(Self { state: Mutex::new(state), changed: Condvar::new() });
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
                Some(slot) => self.offer(slot, bytes, request),
                None => {
                    let mut state = self.state.lock().unwrap();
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
        let now = Instant::now();
        let each = state.each.max(state.began.map_or(Duration::ZERO, |began| now - began));
        let each = each.clamp(Duration::from_millis(1), LONGEST);
        let last = state.free[slot].max(now);
        // Once the others have nothing left, every request that runs is a turn.
        let others =
            state.turns.slots.iter().map(|(_, own)| own.len()).sum::<usize>() - state.turns.slots[slot].1.len();
        let round = each * state.turns.ring.len() as u32;
        let free = (last + round).min(last.max(now + each * others as u32) + each);
        let free = free.min(now + round.clamp(SPREAD, LONGEST));
        state.free[slot] = free;
        drop(state);
        let mut refusal = error(&id, -32000, "saturated");
        let after = ((free - now).as_millis() as u64).max(1);
        refusal["error"]["data"] = json!({"retryable":true,"after_ms":after});
        Err(refusal)
    }

    pub(super) fn take(&self) -> Result<Option<(usize, Value)>, String> {
        let mut state = self.state.lock().unwrap();
        if let Some(took) = state.began.take().map(|began| began.elapsed()) {
            state.each = if state.each.is_zero() { took } else { (state.each * 7 + took) / 8 };
        }
        state.noticed &= !state.turns.ring.is_empty();
        loop {
            if let Some(job) = state.turns.take() {
                state.began = Some(Instant::now());
                return Ok(Some(job));
            }
            if let Some(end) = state.end.take() {
                return end.map(|()| None);
            }
            state = self.changed.wait(state).unwrap();
        }
    }

    /// Whether a request, a notification or the end comes within `pause`.
    pub(super) fn comes(&self, pause: Duration) -> bool {
        let state = self.state.lock().unwrap();
        let idle = |s: &mut State| s.turns.ring.is_empty() && s.end.is_none() && !s.noticed;
        !self.changed.wait_timeout_while(state, pause, idle).unwrap().1.timed_out()
    }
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
