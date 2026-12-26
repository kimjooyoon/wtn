use super::*;

fn given(id: usize, slot: usize, order: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
        "name":"give","arguments":{"id":order,"text":"x"},"_meta":{"io.github.kimjooyoon/session":slot}}})
}

// Runs what waits as `serve` does. While 44 runs, its client takes back 45. Gives the ids of the answers that
// left together, and whether they say that it was written.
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

fn nothing() -> Waiting {
    Waiting { request: Kept::Read(Value::Null), name: None, delivers: false }
}

/// An inbox that read all of these lines while nobody took one, and what that took of the heap.
fn filled(slots: usize, lines: &[Value]) -> (Inbox, [usize; 2]) {
    let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
    let inbox = Inbox { state: Mutex::new(State::new(slots)), changed: Condvar::new() };
    let before = settlement::heap();
    inbox.fill(slots, Frames::of(input.as_bytes())).unwrap();
    let after = settlement::heap();
    inbox.state.lock().unwrap().end = Some(Ok(()));
    (inbox, std::array::from_fn(|i| after[i] - before[i]))
}

fn stateless(slot: usize, id: &Value, text: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"arguments":text,"_meta":{SESSION:slot,
        "io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}})
}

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
