// #29: what the first poll after a change of its options leaves out, for a client that reads the reply and for one that
// keeps reading as before.
use super::*;
use lines::dice::Dice;
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub const FORMATS: [&[&str]; 6] =
    [&[], &["compact"], &["bitmap"], &["distinct"], &["compact", "distinct"], &["bitmap", "distinct"]];
const HISTORIES: [usize; 3] = [0, 1, 3];
const JOBS: usize = 9;

pub type Phases = Vec<Option<String>>;

pub fn listed(list: &Value) -> Vec<usize> {
    let number = |v: &Value| v.as_u64().unwrap() as usize;
    if let Some(flat) = list.as_array() {
        return flat.iter().map(number).collect();
    }
    if let Some(ranges) = list["ranges"].as_array() {
        return ranges.iter().flat_map(|r| number(&r[0])..number(&r[1])).collect();
    }
    if let Some(runs) = list["runs"].as_array() {
        let run = |r: &Value| (0..number(&r[2])).map(move |i| i).map(|i| number(&r[0]) + i * number(&r[1])).collect();
        return runs.iter().flat_map(|r| -> Vec<usize> { run(r) }).collect();
    }
    let (start, hex) = (number(&list["start"]), list["hex"].as_str().unwrap());
    let byte = |j: usize| u8::from_str_radix(&hex[2 * j..2 * j + 2], 16).unwrap();
    (0..hex.len() * 4).filter(|i| byte(i / 8) >> (i % 8) & 1 == 1).map(|i| start + i).collect()
}

// How often each position was told, after spreading first positions over all of their job if `spread`.
pub fn apply(reply: &Value, ids: &[String], spread: bool, state: &mut Phases) -> Vec<usize> {
    let mut told = vec![0; ids.len()];
    for (label, list) in reply["changes"].as_object().unwrap() {
        for first in listed(list) {
            let every: Vec<usize> =
                if spread { (0..ids.len()).filter(|&i| ids[i] == ids[first]).collect() } else { vec![first] };
            for i in every {
                told[i] += 1;
                state[i] = Some(label.clone()).filter(|label| label != "missing");
            }
        }
    }
    told
}

pub fn counts(state: &Phases) -> Value {
    let mut counts = BTreeMap::<&str, usize>::new();
    for phase in state {
        *counts.entry(phase.as_deref().unwrap_or("missing")).or_default() += 1;
    }
    json!(counts)
}

pub fn read(mcp: &mut Mcp, ids: &[String]) -> (Phases, Value) {
    let page = mcp.call(None, "phases", json!({"ids":ids,"revision":"latest"}));
    let phases = page["phases"].as_array().unwrap().iter().map(|p| p.as_str().map(String::from)).collect();
    (phases, page["revision"].clone())
}

fn options(format: &[&str], watch: &Value) -> Value {
    let mut args = json!({"watch":watch,"with_counts":true});
    for option in format {
        args[option] = true.into();
    }
    args
}

#[derive(Default)]
pub struct Seen {
    transitions: u64,
    calls: u64,
    missing: u64,
    twice: u64,
    retries: u64,
    consumed: u64,
    // The client that keeps reading as before.
    habit_wrong: u64,
    habit_missing: u64,
    habit_noticed: u64,
}

pub fn switches(name: &str, seed: u64) -> Seen {
    let dir = Dir::new(name);
    let mut dice = Dice(seed);
    dir.write("deposit p 1000000\n");
    // Every edit offers or cancels jobs of this watch, and changes the ledger outside of it.
    let edit = |dice: &mut Dice, steps: &mut [u8; JOBS], at: u64| {
        let mut text = String::from("deposit q 1\n");
        for _ in 0..1 + dice.roll(4) {
            let job = dice.roll(JOBS as u64) as usize;
            match steps[job] {
                0 => writeln!(text, "offer t{at}-{job} p 10").unwrap(),
                1 => writeln!(text, "cancel t{at}-{job} p").unwrap(),
                _ => {}
            }
            steps[job] += 1;
        }
        dir.append(&text);
    };
    let (mut mcp, mut other) = (Mcp::open(&dir.0, &[]), Mcp::open(&dir.0, &[]));
    let mut seen = Seen::default();
    for (from, before) in FORMATS.iter().enumerate() {
        for after in FORMATS.iter().enumerate().filter(|(to, _)| *to != from).map(|(_, after)| after) {
            for (history, unrelated) in HISTORIES.into_iter().flat_map(|h| [(h, false), (h, true)]) {
                let (at, mut steps) = (seen.transitions + seen.consumed, [0; JOBS]);
                let size = 40 + dice.roll(120) as usize;
                let ids: Vec<String> = (0..size).map(|_| format!("t{at}-{}", dice.roll(JOBS as u64 + 1))).collect();
                let start = mcp.call(None, "watch_phases", json!({"ids":ids}));
                let mut state: Phases =
                    start["phases"].as_array().unwrap().iter().map(|p| p.as_str().map(String::from)).collect();
                let mut watch = start["watch"].clone();
                for _ in 0..history {
                    edit(&mut dice, &mut steps, at);
                    let reply = mcp.call(None, "phase_changes", options(before, &watch));
                    apply(&reply, &ids, reply["distinct"] == true, &mut state);
                    watch = reply["watch"].clone();
                }
                if unrelated {
                    mcp.call(None, "phases", json!({"ids":["t0-0", "t0-0"],"revision":"latest"}));
                }
                let mut habit = state.clone();
                let old = state.clone();
                edit(&mut dice, &mut steps, at);
                let calls = mcp.calls;
                // A wrong option is refused and takes nothing from the cursor.
                for wrong in [json!({"ranges":true,"compact":true}), json!({"distinct":1})] {
                    let mut args = options(after, &watch);
                    args.as_object_mut().unwrap().extend(wrong.as_object().unwrap().clone());
                    mcp.send_call(None, "phase_changes", args);
                    assert_eq!(mcp.receive(WAIT).unwrap()["error"]["code"], -32602);
                    seen.retries += 1;
                }
                let reply = match mcp.try_call(None, "phase_changes", options(after, &watch)) {
                    Ok(reply) => reply,
                    Err(_) => {
                        seen.consumed += 1;
                        continue;
                    }
                };
                seen.calls += mcp.calls - calls;
                seen.transitions += 1;
                let told = apply(&reply, &ids, reply["distinct"] == true, &mut state);
                let (truth, revision) = read(&mut other, &ids);
                for i in 0..ids.len() {
                    seen.missing += u64::from(state[i] != truth[i] || (told[i] == 0 && old[i] != truth[i]));
                    seen.twice += u64::from(told[i] > 1);
                }
                assert_eq!(reply["counts"], counts(&truth), "{before:?} {after:?}");
                assert_eq!(reply["revision"], revision);
                assert!(reply["watch"].is_string());
                let spent = mcp.try_call(None, "phase_changes", options(after, &watch));
                if reply["watch"] != watch {
                    assert!(spent.unwrap_err().starts_with("watch_expired"));
                }
                // Without a history it takes every index for a position, as the plain reply means.
                let spread = history > 0 && before.contains(&"distinct");
                apply(&reply, &ids, spread, &mut habit);
                let left = habit.iter().zip(&truth).filter(|(a, b)| a != b).count() as u64;
                seen.habit_wrong += u64::from(left != 0);
                seen.habit_missing += left;
                seen.habit_noticed += u64::from(left != 0 && counts(&habit) != reply["counts"]);
            }
        }
    }
    seen
}

#[test]
fn the_first_poll_in_a_new_format_tells_every_position_once() {
    let seen = switches("format", 1);
    assert_eq!((seen.missing, seen.twice, seen.consumed), (0, 0, 0));
    assert_eq!(seen.transitions, 180);
    assert!(seen.habit_wrong > 0);
}

#[test]
#[ignore = "a measurement"]
fn crowd_format() {
    under("alone", 1, 1, 1, "first-poll-after-switch");
    let mut all = Seen::default();
    for seed in 1..=8 {
        let seen = switches(&format!("format-{seed}"), seed);
        all.transitions += seen.transitions;
        all.calls += seen.calls;
        all.missing += seen.missing;
        all.twice += seen.twice;
        all.retries += seen.retries;
        all.consumed += seen.consumed;
        all.habit_wrong += seen.habit_wrong;
        all.habit_missing += seen.habit_missing;
        all.habit_noticed += seen.habit_noticed;
    }
    measured("format.missing", all.missing, "positions/run");
    measured("format.twice", all.twice, "positions/run");
    measured("format.consumed_by_wrong_options", all.consumed, "cursors/run");
    measured("format.calls", (all.calls - all.retries) as f64 / all.transitions as f64, "calls/switch");
    println!("answered format.switches = {}", all.transitions);
    println!("answered format.wrong_options_refused = {}", all.retries);
    println!("answered format.habit.wrong_first_polls = {} of {}", all.habit_wrong, all.transitions);
    println!("answered format.habit.missing_positions = {}", all.habit_missing);
    println!("answered format.habit.noticed_by_counts = {} of {}", all.habit_noticed, all.habit_wrong);
}
