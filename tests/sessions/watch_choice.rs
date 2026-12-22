// #30: choosing the options of a poll and how to read its reply, scored on inputs that the chooser has not seen.
// WTN_CHOICE_BRIEF=FOLDER writes what to give to a subject: one file for each guide. WTN_CHOICE_ANSWERS=FILE scores what
// came back, one JSON line for each case. WTN_CHOICE_SEED=N makes another set than the one in this file.
use super::watch_format::{Phases, counts, listed, read};
use super::*;
use lines::dice::Dice;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

const TRIED: u64 = 11;
const FINAL: u64 = 0x0A17_C0DE_5EED;
const CASES: usize = 60;

const PROMPT: &str = "You poll a watch of job IDs with the MCP tool `phase_changes`. For each case below choose the options \
of the first poll after some jobs changed. Aim at a correct result first, then at few bytes. Use nothing but this text: \
no repository, no tools, no calls.\n\
`positions`: length of the watched list. `jobs`: different IDs in it. `order`: how repeated IDs lie in the list. \
`want`: what is needed afterwards: `positions` the phase at every position, `jobs` the phase of every changed job, \
`totals` only how many positions are in each phase. `before`: the options of the previous polls of this watch.\n\
Options (all boolean): counts_only with_counts by_id packed distinct bitmap compact ranges.\n\
`restore`: how you read the reply: `every` an index means that position, `first` an index means each position with the \
same ID, `names` the reply names jobs, `counts` only the counts.\n\
Answer with one JSON line for each case and nothing else: {\"case\":0,\"options\":[\"compact\"],\"restore\":\"every\"}\n";

const RULE: &str = "want totals: counts_only, restore counts. want jobs: by_id and packed, restore names. want positions: \
if jobs < positions use distinct and bitmap, restore first, else bitmap, restore every.\n";

const GUIDES: [&str; 3] = ["none", "generated", "rule"];

#[derive(Clone)]
struct Case {
    ids: Vec<String>,
    jobs: usize,
    order: &'static str,
    want: &'static str,
    before: &'static [&'static str],
    // Percent of the jobs that change.
    share: u64,
}

fn cases(seed: u64) -> Vec<Case> {
    let mut dice = Dice(seed);
    let mut pick = |n: usize| dice.roll(n as u64) as usize;
    (0..CASES)
        .map(|at| {
            let positions = [4, 16, 100, 700, 4096][pick(5)];
            let order = ["unique", "random", "blocks", "cycle"][pick(4)];
            let some = [4, 9, 60][pick(3)].min(positions);
            let list: Vec<usize> = match order {
                "unique" => (0..positions).collect(),
                "random" => (0..positions).map(|_| pick(some)).collect(),
                "blocks" => (0..positions).map(|i| i * some / positions).collect(),
                _ => (0..positions).map(|i| i % some).collect(),
            };
            Case {
                jobs: list.iter().collect::<BTreeSet<_>>().len(),
                ids: list.into_iter().map(|job| format!("c{at}-{job:04}")).collect(),
                order,
                want: ["positions", "positions", "jobs", "totals"][pick(4)],
                before: [&[][..], &["compact"], &["distinct"], &["bitmap"]][pick(4)],
                share: [2, 20, 100][pick(3)],
            }
        })
        .collect()
}

#[derive(Clone, Default)]
struct Choice {
    options: Vec<String>,
    restore: String,
}

fn choice(options: &[&str], restore: &str) -> Choice {
    Choice { options: options.iter().map(|o| o.to_string()).collect(), restore: restore.into() }
}

fn ruled(case: &Case) -> Choice {
    match case.want {
        "totals" => choice(&["counts_only"], "counts"),
        "jobs" => choice(&["by_id", "packed"], "names"),
        _ if case.jobs < case.ids.len() => choice(&["distinct", "bitmap"], "first"),
        _ => choice(&["bitmap"], "every"),
    }
}

// Names of a packed group.
fn names(group: &Value) -> Vec<String> {
    let text = |v: &Value| v.as_str().unwrap().to_string();
    if let Some(all) = group.as_array() {
        return all.iter().map(text).collect();
    }
    let prefix = text(&group["prefix"]);
    if let Some(tails) = group["suffixes"].as_str() {
        return tails.split(' ').map(|tail| format!("{prefix}{tail}")).collect();
    }
    let first = text(&group["first"]);
    let (width, mut number) = (first.len(), first.parse::<i64>().unwrap());
    let steps: Vec<i64> = match group["gaps"].as_str() {
        Some(gaps) => gaps.split(' ').map(|gap| gap.parse().unwrap()).collect(),
        None => vec![group["step"].as_i64().unwrap_or(1); group["count"].as_u64().unwrap() as usize - 1],
    };
    let mut all = vec![format!("{prefix}{first}")];
    for step in steps {
        number += step;
        all.push(format!("{prefix}{number:0width$}"));
    }
    all
}

// What the chooser would know from the reply, or nothing if it can't be read so.
fn restore(reply: &Value, how: &str, case: &Case, old: &Phases, index_us: &mut u64) -> Option<Phases> {
    let mut state = old.clone();
    let label = |label: &str| Some(label.to_string()).filter(|label| label != "missing");
    match how {
        "every" => {
            for (phase, list) in reply["changes"].as_object()? {
                listed(list).into_iter().for_each(|i| state[i] = label(phase));
            }
        }
        "first" | "names" => {
            let start = Instant::now();
            let mut index = HashMap::<&str, Vec<usize>>::new();
            case.ids.iter().enumerate().for_each(|(i, id)| index.entry(id).or_default().push(i));
            *index_us += micros(start);
            let field = if how == "first" { "changes" } else { "changed_ids" };
            for (phase, list) in reply[field].as_object()? {
                let ids: Vec<String> = if how == "names" {
                    names(list)
                } else {
                    listed(list).into_iter().map(|i| case.ids[i].clone()).collect()
                };
                for i in ids.iter().flat_map(|id| &index[id.as_str()]) {
                    state[*i] = label(phase);
                }
            }
        }
        _ => return None,
    }
    Some(state)
}

#[derive(Default)]
struct Score {
    first: u64,
    right: u64,
    calls: u64,
    bytes: u64,
    index_us: u64,
    restore_us: u64,
    each: Vec<(bool, u64)>,
}

fn score(name: &str, cases: &[Case], choices: &[Choice]) -> Score {
    let dir = Dir::new(name);
    dir.write("deposit p 1000000000\n");
    let (mut mcp, mut other) = (Mcp::open(&dir.0, &[]), Mcp::open(&dir.0, &[]));
    let mut score = Score::default();
    for (at, (case, choice)) in cases.iter().zip(choices).enumerate() {
        let start = mcp.call(None, "watch_phases", json!({"ids":case.ids}));
        let old: Phases = vec![None; case.ids.len()];
        assert!(start["phases"].as_array().unwrap().iter().all(Value::is_null));
        let mut dice = Dice(at as u64);
        let mut text = String::new();
        for (i, id) in case.ids.iter().collect::<BTreeSet<_>>().into_iter().enumerate() {
            if i == 0 || dice.roll(100) < case.share {
                writeln!(text, "offer {id} p 10").unwrap();
                if dice.roll(4) == 0 {
                    writeln!(text, "cancel {id} p").unwrap();
                }
            }
        }
        dir.append(&text);
        let (calls, bytes) = (mcp.calls, mcp.sent + mcp.received);
        let mut args = json!({"watch":start["watch"]});
        for option in &choice.options {
            args[option] = true.into();
        }
        mcp.send_call(None, "phase_changes", args);
        let mut reply = mcp.receive(WAIT).unwrap();
        let mut how = choice.restore.as_str();
        let taken = reply["result"]["structuredContent"].is_object();
        if !taken {
            // Refused options cost a second call, without any.
            mcp.send_call(None, "phase_changes", json!({"watch":start["watch"]}));
            reply = mcp.receive(WAIT).unwrap();
            how = "every";
        }
        let used = mcp.sent + mcp.received - bytes;
        let reply = reply["result"]["structuredContent"].take();
        let (truth, _) = read(&mut other, &case.ids);
        let (clock, before) = (Instant::now(), score.index_us);
        let state = restore(&reply, how, case, &old, &mut score.index_us);
        let changed = |state: &Phases| -> BTreeMap<String, Option<String>> {
            let pairs = case.ids.iter().cloned().zip(state.iter().cloned());
            pairs.filter(|(_, phase)| phase.is_some()).collect()
        };
        let right = match case.want {
            "totals" => match &state {
                Some(state) => counts(state) == counts(&truth),
                None => how == "counts" && reply["counts"] == counts(&truth),
            },
            "jobs" => state.is_some_and(|state| changed(&state) == changed(&truth)),
            _ => state.is_some_and(|state| state == truth),
        };
        score.restore_us += micros(clock) - (score.index_us - before);
        score.first += u64::from(taken);
        score.right += u64::from(right);
        score.calls += mcp.calls - calls;
        score.bytes += used;
        score.each.push((right, used));
    }
    score
}

// The fewest bytes that any choice needs which reads correctly: what a perfect chooser would pay.
fn best(name: &str, cases: &[Case]) -> Vec<Choice> {
    let all = [
        choice(&["counts_only"], "counts"),
        choice(&["by_id"], "names"),
        choice(&["by_id", "packed"], "names"),
        choice(&[], "every"),
        choice(&["ranges"], "every"),
        choice(&["compact"], "every"),
        choice(&["bitmap"], "every"),
        choice(&["distinct"], "first"),
        choice(&["distinct", "compact"], "first"),
        choice(&["distinct", "bitmap"], "first"),
    ];
    let runs: Vec<Score> = all
        .iter()
        .enumerate()
        .map(|(i, one)| score(&format!("{name}-{i}"), cases, &vec![one.clone(); cases.len()]))
        .collect();
    let least = |at: usize| (0..all.len()).filter(|&i| runs[i].each[at].0).min_by_key(|&i| runs[i].each[at].1);
    (0..cases.len()).map(|at| all[least(at).unwrap()].clone()).collect()
}

fn answers(text: &str) -> Vec<Choice> {
    let mut all = vec![choice(&[], "none"); CASES];
    for line in text.lines().filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok()) {
        let at = line["case"].as_u64().unwrap_or(u64::MAX) as usize;
        let options = line["options"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
        // The token is the harness's own and not an option.
        if at < CASES && !options.contains(&"watch") {
            all[at] = choice(&options, line["restore"].as_str().unwrap_or("none"));
        }
    }
    all
}

fn generated() -> String {
    let dir = Dir::new("choice-guide");
    dir.write("");
    let mut mcp = Mcp::open(&dir.0, &[]);
    let names = json!({"_meta":{"io.github.kimjooyoon/toolNames":["phase_changes"]}});
    mcp.request(None, "tools/list", names)["tools"][0].to_string() + "\n"
}

fn guide(name: &str) -> String {
    match name {
        "generated" => generated(),
        "rule" => RULE.into(),
        _ => String::new(),
    }
}

fn brief(guide: &str, cases: &[Case]) -> String {
    let mut text = format!("{PROMPT}{guide}");
    for (at, case) in cases.iter().enumerate() {
        let line = json!({"case":at,"positions":case.ids.len(),"jobs":case.jobs,"order":case.order,"want":case.want,
            "before":case.before});
        writeln!(text, "{line}").unwrap();
    }
    text
}

fn report(set: &str, name: &str, guide: &str, score: &Score) {
    let name = format!("choice.{set}.{name}");
    let cases = score.each.len() as u64;
    println!("answered {name}.first_call_taken = {} of {cases}", score.first);
    println!("answered {name}.restored = {} of {cases}", score.right);
    measured(&format!("{name}.wrong"), cases - score.right, "cases/set");
    measured(&format!("{name}.calls"), score.calls as f64 / cases as f64, "calls/case");
    measured(&format!("{name}.bytes"), score.bytes, "bytes/set");
    measured(&format!("{name}.bytes_with_guide"), score.bytes + guide.len() as u64, "bytes/set");
    measured(&format!("{name}.index"), score.index_us, "us/set");
    measured(&format!("{name}.restore"), score.restore_us, "us/set");
}

#[test]
fn the_scorer_tells_right_from_wrong_choices() {
    let cases: Vec<Case> = cases(TRIED).into_iter().filter(|case| case.ids.len() <= 100).take(16).collect();
    let all = |one: Choice| vec![one; cases.len()];
    let rule: Vec<Choice> = cases.iter().map(ruled).collect();
    let right = score("choice-rule", &cases, &rule);
    assert_eq!((right.right, right.first, right.calls), (16, 16, 16));
    // Reading first positions as all of them loses the others, and only those cases.
    let naive = score("choice-naive", &cases, &all(choice(&["distinct"], "every")));
    let lost = |case: &&Case| case.want != "jobs" && case.jobs < case.ids.len();
    assert_eq!(naive.right as usize, 16 - cases.iter().filter(lost).count());
    // Options that exclude each other are refused and cost a second call.
    let refused = score("choice-refused", &cases, &all(choice(&["ranges", "bitmap"], "every")));
    assert_eq!((refused.first, refused.right, refused.calls), (0, 16, 32));
    let silent = score("choice-silent", &cases, &answers("no answer")[..16]);
    assert_eq!(silent.right, 0);
}

#[test]
fn a_brief_has_every_case_and_never_its_changes() {
    let set = cases(FINAL);
    let text = brief(RULE, &set);
    assert_eq!(text.lines().filter(|line| line.starts_with("{\"before\"")).count(), CASES);
    assert!(!text.contains("share"));
    let line = |at: usize| json!({"case":at,"options":["compact"],"restore":"every"}).to_string();
    let read = answers(&(0..CASES).map(|at| line(at) + "\n").collect::<String>());
    assert!(read.iter().all(|choice| choice.restore == "every" && choice.options == ["compact"]));
}

#[test]
#[ignore = "a measurement"]
fn crowd_choice() {
    let seed = std::env::var("WTN_CHOICE_SEED").map_or(FINAL, |seed| seed.parse().unwrap());
    let hidden = cases(seed);
    if let Ok(folder) = std::env::var("WTN_CHOICE_BRIEF") {
        fs::create_dir_all(&folder).unwrap();
        for name in GUIDES {
            fs::write(Path::new(&folder).join(format!("{name}.txt")), brief(&guide(name), &hidden)).unwrap();
        }
    }
    under("alone", 1, 1, 1, "first-poll");
    if let Ok(file) = std::env::var("WTN_CHOICE_ANSWERS") {
        let text = fs::read_to_string(file).unwrap();
        let used = std::env::var("WTN_CHOICE_GUIDE").unwrap_or("none".into());
        report("final", "subject", &guide(&used), &score("choice-subject", &hidden, &answers(&text)));
    }
    for (set, cases) in [("tried", cases(TRIED)), ("final", hidden)] {
        let same = |options: &[&str], restore: &str| vec![choice(options, restore); cases.len()];
        let ruled: Vec<Choice> = cases.iter().map(ruled).collect();
        for (name, guide, choices) in [
            ("plain", "", same(&[], "every")),
            ("distinct", "", same(&["distinct"], "first")),
            ("rule", RULE, ruled),
            ("best", "", best(&format!("choice-{set}-best"), &cases)),
        ] {
            report(set, name, guide, &score(&format!("choice-{set}-{name}"), &cases, &choices));
        }
    }
}
