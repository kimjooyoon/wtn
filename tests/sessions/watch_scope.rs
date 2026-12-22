// #45: what slots that watch overlapping orders of one seller get, against a process of its own for each of them.
use super::*;
use lines::dice::Dice;
use std::collections::BTreeSet;
use std::fmt::Write as _;

const SOURCES: usize = 3;

struct Order {
    id: String,
    by: &'static str,
}

struct Market {
    orders: Vec<Order>,
    offers: String,
    // What each slot watches, as sent and as names.
    slots: Vec<(Value, BTreeSet<String>)>,
}

// Numbers with holes; slots of neighbours share some of them, the last slot shares none.
fn market(dice: &mut Dice, slots: usize, size: usize) -> Market {
    let mut numbers = Vec::new();
    let mut next = 100;
    for _ in 0..size * (slots + 1) {
        next += 1 + dice.roll(3) as usize;
        numbers.push(next);
    }
    let (mut orders, mut offers) = (Vec::new(), String::new());
    for number in &numbers {
        let by = ["", "", " m", " n"][dice.roll(4) as usize];
        let id = format!("j{number:06}");
        let proof = proof(&format!("x{}", dice.roll(SOURCES as u64 + 1)));
        writeln!(offers, "offer {id} p {}{by} {proof}", 20 + dice.roll(400)).unwrap();
        orders.push(Order { id, by });
    }
    let watched = |slot: usize| -> (Value, BTreeSet<String>) {
        if slot + 1 == slots {
            let ids: Vec<String> = (0..size).map(|i| format!("z{i}")).collect();
            return (json!(ids), ids.into_iter().collect());
        }
        let mine = &numbers[slot * size..(slot + 2) * size];
        let gaps: Vec<String> = mine.windows(2).map(|w| (w[1] - w[0]).to_string()).collect();
        let ids = json!({"prefix":"j","first":format!("{:06}", mine[0]),"gaps":gaps.join(" ")});
        (ids, mine.iter().map(|n| format!("j{n:06}")).collect())
    };
    let slots = (0..slots).map(watched).collect();
    Market { orders, offers, slots }
}

fn base() -> String {
    let mut text = String::from("deposit p 1000000000\n");
    for (seller, k) in ["m", "n"].into_iter().flat_map(|s| (0..SOURCES).map(move |k| (s, k))) {
        let delivery = format!("x{k}");
        writeln!(text, "offer src-{seller}{k} p 10 {}", proof(&delivery)).unwrap();
        writeln!(text, "prove src-{seller}{k} {seller} {}", hex(&delivery)).unwrap();
    }
    text
}

fn terms(key: &str, token: &Value) -> Value {
    json!({key:token,"unit_cost":1,"min_margin":1,"limit":256,"prepare":true})
}

// Every job named in an answer.
fn named(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => {
            let job = |w: &&str| w.len() > 1 && w.starts_with(['j', 'z']) && w[1..].bytes().all(|b| b.is_ascii_digit());
            found.extend(text.split(' ').filter(job).map(String::from));
        }
        Value::Array(all) => all.iter().for_each(|v| named(v, found)),
        Value::Object(all) => all.values().for_each(|v| named(v, found)),
        _ => {}
    }
}

// Tokens belong to their process and slot. All the rest has to be the same.
fn facts(mut answer: Value) -> Value {
    for token in ["ticket", "watch", "resume"] {
        answer.as_object_mut().unwrap().remove(token);
    }
    answer
}

#[derive(Default)]
struct Seen {
    slots: u64,
    ranked: u64,
    outside: u64,
    different: u64,
    leaked: u64,
    calls: [u64; 2],
    bytes: [u64; 2],
    peak: [u64; 2],
}

fn compare(name: &str, seed: u64, slots: usize, size: usize, seen: &mut Seen) {
    let market = market(&mut Dice(seed), slots, size);
    for (at, seller) in ["m", "n"].into_iter().enumerate() {
        let dir = Dir::new(&format!("{name}-{seller}"));
        dir.write(&base());
        let count = slots.to_string();
        let mut router = Mcp::spawn(&dir.0, &["--sessions", &count, "--as", seller]);
        let mut alone: Vec<Mcp> = (0..slots).map(|_| Mcp::open(&dir.0, &["--as", seller])).collect();
        for slot in 0..slots {
            router.request(Some(slot), "initialize", json!({}));
        }
        let watch = |mcp: &mut Mcp, slot, ids: &Value| {
            mcp.call(slot, "watch_phases", json!({"ids":ids,"counts_only":true}))["watch"].take()
        };
        let tokens: Vec<[Value; 2]> = (0..slots)
            .map(|i| [watch(&mut router, Some(i), &market.slots[i].0), watch(&mut alone[i], None, &market.slots[i].0)])
            .collect();
        dir.append(&market.offers);
        let hidden = if seller == "m" { " n" } else { " m" };
        let mut resumes = Vec::new();
        // Not in the order of the slots, so that a shared result is made by another slot than the first.
        for slot in (0..slots).map(|i| (i + 1 + at) % slots) {
            let shared = router.call(Some(slot), "reuse_exact", terms("watch", &tokens[slot][0]));
            let single = alone[slot].call(None, "reuse_exact", terms("watch", &tokens[slot][1]));
            seen.slots += 1;
            seen.ranked += shared["ids"].as_array().unwrap().len() as u64;
            let mut found = BTreeSet::new();
            named(&shared, &mut found);
            seen.outside += found.difference(&market.slots[slot].1).count() as u64;
            let ranked = |id: &String| shared["ids"].as_array().unwrap().iter().any(|v| v == id.as_str());
            seen.outside += market.orders.iter().filter(|o| o.by == hidden && ranked(&o.id)).count() as u64;
            assert_eq!(shared["ids"].as_array().unwrap().len(), shared["sources"].as_array().unwrap().len());
            assert_eq!(slot + 1 == slots, shared["ids"] == json!([]));
            let resume = shared["resume"].clone();
            seen.different += u64::from(facts(shared) != facts(single));
            resumes.push((slot, resume));
        }
        for (mode, all) in [std::slice::from_ref(&router), &alone].into_iter().enumerate() {
            seen.calls[mode] += all.iter().map(|mcp| mcp.calls).sum::<u64>();
            seen.bytes[mode] += all.iter().map(|mcp| mcp.sent + mcp.received).sum::<u64>();
        }
        // A slot that starts anew has nothing left of what it or its neighbours watched.
        for (slot, resume) in resumes {
            router.request(Some(slot), "initialize", json!({}));
            let mut old = vec![("watch", tokens[slot][0].clone()), ("watch", tokens[(slot + 1) % slots][0].clone())];
            if resume.is_string() {
                old.push(("resume", resume));
            }
            for (key, token) in old {
                let refusal = router.try_call(Some(slot), "reuse_exact", terms(key, &token));
                let error = refusal.expect_err("an old token was taken");
                assert!(error.starts_with("watch_expired") || error.starts_with("arrivals_expired"), "{error}");
                let mut found = BTreeSet::new();
                named(&json!(error), &mut found);
                seen.leaked += found.len() as u64;
            }
        }
        for (mode, all) in [vec![router], alone].into_iter().enumerate() {
            seen.peak[mode] = seen.peak[mode].max(all.into_iter().map(Mcp::close).sum());
        }
        // The next seller has a router of its own: tokens of the previous one mean nothing to it.
        let next = if seller == "m" { "n" } else { "m" };
        let mut router = Mcp::spawn(&dir.0, &["--sessions", &count, "--as", next]);
        router.request(Some(0), "initialize", json!({}));
        let error = router.try_call(Some(0), "reuse_exact", terms("watch", &tokens[0][0])).unwrap_err();
        assert!(error.starts_with("watch_expired"), "{error}");
    }
}

#[test]
fn slots_get_exactly_what_a_process_of_their_own_gets() {
    let mut seen = Seen::default();
    for seed in 0..3 {
        compare(&format!("scope-{seed}"), seed, 4, 12, &mut seen);
    }
    assert_eq!((seen.outside, seen.different, seen.leaked), (0, 0, 0));
    assert_eq!(seen.slots, 24);
    assert!(seen.ranked > 0);
}

#[test]
#[ignore = "a measurement"]
fn crowd_scope() {
    const SLOTS: usize = 8;
    let mut seen = Seen::default();
    for seed in 0..8 {
        compare(&format!("scope-m{seed}"), seed, SLOTS, 128, &mut seen);
    }
    for (mode, name, processes) in [(1, "alone", SLOTS), (0, "shared", 1)] {
        under(name, processes, SLOTS, 1, "start-to-exit");
        measured("scope.calls", seen.calls[mode] as f64 / seen.slots as f64, "calls/session");
        measured("scope.bytes", seen.bytes[mode] / seen.slots, "bytes/session");
        measured("scope.peak", seen.peak[mode], "KiB/group");
        println!("answered scope.slots = {}", seen.slots);
        println!("answered scope.ranked_orders = {}", seen.ranked);
        println!("answered scope.outside_ids = {}", seen.outside);
        println!("answered scope.different_answers = {}", seen.different);
        println!("answered scope.ids_after_reset = {}", seen.leaked);
    }
}
