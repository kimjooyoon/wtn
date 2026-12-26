use super::*;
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

pub(super) struct Frames<R> {
    input: io::BufReader<R>,
    line: Vec<u8>,
    large: bool,
    // What came after the request that ran and does not cancel it.
    held: Option<Option<Frame>>,
}

// A request, or the answer to a frame that holds none.
type Frame = Result<Value, Value>;

impl Frames<io::StdinLock<'static>> {
    pub(super) fn stdin() -> Self {
        Self::of(io::stdin().lock())
    }

    /// Whether the message that came next takes back the request that ran.
    pub(super) fn is_cancelled(&mut self, id: &Value) -> Result<bool, String> {
        if !self.is_waiting() && !subscribe::has_input(0) {
            return Ok(false);
        }
        let next = self.next()?;
        if let Some(Ok(notice)) = &next
            && revision::cancelled(notice) == Some(id)
        {
            return Ok(true);
        }
        self.held = Some(next);
        Ok(false)
    }
}

impl<R: io::Read> Frames<R> {
    fn of(input: R) -> Self {
        Self { input: io::BufReader::new(input), line: Vec::new(), large: false, held: None }
    }

    pub(super) fn is_waiting(&self) -> bool {
        !self.input.buffer().is_empty()
    }

    pub(super) fn next(&mut self) -> Result<Option<Frame>, String> {
        if let Some(held) = self.held.take() {
            return Ok(held);
        }
        let frame = self.read()?;
        self.recycle();
        Ok(frame)
    }

    // As `next`, and `line` has the bytes until `recycle`.
    fn read(&mut self) -> Result<Option<Frame>, String> {
        let n = crate::read_frame(&mut self.input, &mut self.line, LIMIT).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(None);
        }
        if n > LIMIT {
            (self.line, self.large) = (Vec::new(), false);
            return Ok(Some(Err(error(&Value::Null, -32600, "MCP request exceeds 1 MiB"))));
        }
        Ok(Some(parse(&self.line)))
    }

    fn recycle(&mut self) {
        recycle_input(&mut self.line, &mut self.large, LIMIT);
    }
}

fn parse(line: &[u8]) -> Frame {
    serde_json::from_slice(line).map_err(|_| error(&Value::Null, -32700, "Parse error"))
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

#[cfg(test)]
fn given(id: usize, slot: usize, order: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
        "name":"give","arguments":{"id":order,"text":"x"},"_meta":{"io.github.kimjooyoon/session":slot}}})
}

// Runs what waits as `serve` does. While 44 runs, its client takes back 45. Gives the ids of the answers that
// left together, and whether they say that it was written.
#[cfg(test)]
fn drained(m: &mut Market, inbox: &Inbox, path: &std::path::Path, longest: Duration) -> Vec<Vec<(u64, bool)>> {
    let mut sessions: Vec<_> = (0..5).map(|i| Session { ready: true, slot: Some(i), ..Session::default() }).collect();
    let (mut cache, mut left) = (RouterCache::default(), Vec::new());
    let (mut held, mut behind) = (0, 0);
    let is_free = || std::fs::File::open(path).unwrap().try_lock_shared().is_ok();
    while !inbox.state.lock().unwrap().turns.ring.is_empty() {
        let request = inbox.take().unwrap().unwrap().unwrap();
        let mut ran = 0;
        let answers = together(m, Some(inbox), request, longest, |m, request| {
            // Nothing but a delivery runs while nobody else can read the ledger.
            assert!(delivers(&request) || is_free());
            held += usize::from(ran > 0 && !is_free());
            behind += usize::from(ran > 0);
            ran += 1;
            if request["id"] == 44 {
                inbox.state.lock().unwrap().turns.remove(1, 0);
            }
            Ok(dispatch(m, Some("m"), false, &mut sessions, &mut cache, request))
        });
        assert!(is_free());
        let id = |answer| match answer {
            Response::Call { id, .. } => (id.as_u64().unwrap(), true),
            Response::Json(answer) => (answer["id"].as_u64().unwrap(), false),
            Response::List { .. } => unreachable!(),
        };
        left.push(answers.unwrap().into_iter().map(id).collect());
    }
    // An append that took long saves a snapshot, and syncs before it.
    assert!(2 * held >= behind, "{held} of {behind} ran before the sync of the one before");
    left
}

#[test]
fn deliveries_that_wait_share_a_sync_and_no_answer_leaves_before_it() {
    let folder = std::env::temp_dir().join(format!("wtn-together-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let offers: String = (0..60).map(|i| format!("offer o{i} p 10 m {proof}\n")).collect();
    let path = folder.join("market.deals");
    std::fs::write(&path, format!("deposit p 1000\n{offers}")).unwrap();
    let mut m = Market::connect(folder.to_str().unwrap());
    m.deals = m.deals.with_sync();
    let inbox = Inbox { state: Mutex::new(State::new(5)), changed: Condvar::new() };
    let ask = |slot: usize, request: Value| inbox.offer(slot, request.to_string().as_bytes(), request, None).unwrap();
    // One that is refused among them, and one that isn't a delivery, which waits for nobody.
    for id in 0..40 {
        let order = if id == 7 { "nowhere".to_string() } else { format!("o{id}") };
        ask(id % 5, given(id, id % 5, &order));
    }
    let left = drained(&mut m, &inbox, &path, Duration::MAX);
    assert_eq!(left.iter().map(Vec::len).collect::<Vec<_>>(), [16, 16, 8]);
    let wanted: Vec<_> = (0..40).map(|id| (id, id != 7)).collect();
    assert_eq!(left.concat(), wanted);
    let ping = |id: usize, slot: usize| {
        let meta = json!({"io.github.kimjooyoon/session":slot});
        ask(slot, json!({"jsonrpc":"2.0","id":id,"method":"ping","params":{"_meta":meta}}));
    };
    ask(0, given(40, 0, "o40"));
    ping(41, 1);
    ask(2, given(42, 2, "o42"));
    ask(3, given(43, 3, "o43"));
    assert_eq!(drained(&mut m, &inbox, &path, Duration::MAX).iter().map(Vec::len).collect::<Vec<_>>(), [1, 1, 2]);
    // The one behind goes, and what comes then waits for nothing and holds nothing up.
    ask(0, given(44, 0, "o44"));
    ask(1, given(45, 1, "o45"));
    ping(46, 2);
    assert_eq!(drained(&mut m, &inbox, &path, Duration::MAX), [[(44, true)], [(46, false)]]);
    // Out of time, each has a sync of its own.
    (47..50).for_each(|id| ask(id % 5, given(id, id % 5, &format!("o{id}"))));
    assert_eq!(drained(&mut m, &inbox, &path, Duration::ZERO), [[(47, true)], [(48, true)], [(49, true)]]);
    let text = std::fs::read_to_string(&path).unwrap();
    let proved: Vec<_> = text.lines().filter(|line| line.starts_with("prove ")).collect();
    let orders = (0..50).filter(|id| ![7, 41, 45, 46].contains(id));
    assert_eq!(proved, orders.map(|id| format!("prove o{id} m 78")).collect::<Vec<_>>());
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_lost_sync_is_told_to_every_delivery_that_waited_for_it() {
    let call = |id: usize| Response::Call {
        id: id.into(),
        value: Payload::Plain(json!("paid")),
        meta: None,
        structured_only: false,
        revision: if id == 1 { Revision::Handshake } else { Revision::Stateless { named: false } },
    };
    let refused = json!({"jsonrpc":"2.0","id":2,"result":{"isError":true,"content":[{"type":"text","text":"no"}]}});
    let answers = vec![call(1), Response::Json(refused.clone()), call(3)];
    let answers = told(answers, Err("written but durability uncertain: x".into()));
    let answers: Vec<_> =
        answers.into_iter().map(|a| if let Response::Json(a) = a { a } else { panic!("told as written") }).collect();
    assert_eq!(answers[1], refused);
    for (at, id) in [(0, 1), (2, 3)] {
        assert_eq!((&answers[at]["id"], &answers[at]["result"]["isError"]), (&json!(id), &json!(true)));
        assert_eq!(answers[at]["result"]["content"][0]["text"], "written but durability uncertain: x");
    }
}

#[cfg(test)]
fn nothing() -> Waiting {
    Waiting { request: Kept::Read(Value::Null), name: None, delivers: false }
}

/// An inbox that read all of these lines while nobody took one, and what that took of the heap.
#[cfg(test)]
fn filled(slots: usize, lines: &[Value]) -> (Inbox, [usize; 2]) {
    let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
    let inbox = Inbox { state: Mutex::new(State::new(slots)), changed: Condvar::new() };
    let before = settlement::heap();
    inbox.fill(slots, Frames::of(input.as_bytes())).unwrap();
    let after = settlement::heap();
    inbox.state.lock().unwrap().end = Some(Ok(()));
    (inbox, std::array::from_fn(|i| after[i] - before[i]))
}

#[cfg(test)]
fn stateless(slot: usize, id: &Value, text: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"arguments":text,"_meta":{SESSION:slot,
        "io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}})
}

#[cfg(test)]
fn taken(inbox: &Inbox) -> Vec<Value> {
    std::iter::from_fn(|| inbox.take().unwrap()).map(Result::unwrap).collect()
}

#[test]
fn requests_that_wait_take_no_more_memory_than_their_bytes() {
    // Each `{"":0}` is seven bytes and an object of its own.
    let costly = json!(vec![json!({"":0}); 20_000]);
    let ask = |slots: usize| {
        let lines: Vec<_> = (0..slots).map(|slot| stateless(slot, &json!(slot), costly.clone())).collect();
        let bytes: usize = lines.iter().map(|line| line.to_string().len() + 1).sum();
        let (inbox, [_, held]) = filled(slots, &lines);
        assert_eq!(taken(&inbox), lines);
        (bytes, held)
    };
    let ((few, held_by_few), (many, held_by_many)) = (ask(2), ask(12));
    // One of them may be read already.
    assert!(held_by_many - held_by_few < many - few + (64 << 10), "{held_by_few} then {held_by_many} for {many} bytes");
}

#[test]
fn taking_a_request_back_costs_the_same_however_many_wait() {
    let back = |id: &Value, slot: Value| json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id,"_meta":{SESSION:slot}}});
    let (long, other) = (json!("a".repeat(5000) + "1"), json!("a".repeat(5000) + "2"));
    let ask = |each: usize| {
        let mut lines: Vec<_> =
            (0..8 * each).map(|i| stateless(i % 8, &json!(format!("{i}{}", "b".repeat(1000))), json!({}))).collect();
        lines.extend([
            stateless(8, &long, json!({})),
            stateless(8, &other, json!({})),
            stateless(9, &other, json!({})),
        ]);
        let kept = lines.clone();
        let before = filled(10, &lines).1[0];
        // Nobody has the first ID, two have the next, and the slot says which.
        lines.extend(vec![back(&json!("nobody"), Value::Null); 100]);
        lines.extend([
            back(&other, Value::Null),
            back(&other, json!(7)),
            back(&other, json!(8)),
            back(&long, Value::Null),
        ]);
        let (inbox, [count, _]) = filled(10, &lines);
        let mut left = taken(&inbox);
        left.sort_by_key(Value::to_string);
        let mut expected: Vec<_> = kept.into_iter().filter(|line| line["params"]["_meta"][SESSION] != 8).collect();
        expected.sort_by_key(Value::to_string);
        assert_eq!(left, expected);
        count - before
    };
    let (few, many) = (ask(1), ask(EACH));
    assert!(many <= few + few / 10, "{few} allocations with 8 that wait, {many} with {}", 8 * EACH);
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
            if !state.turns.offer(slot, 1, nothing()) {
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
        assert!(state.turns.offer(0, BYTES / 4, nothing()));
    }
    assert!(state.turns.offer(1, 1, nothing()));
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
