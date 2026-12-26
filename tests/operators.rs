// #16, #19, #29, #42: scripted operators go through the same command as an agent under trial, so that the judge is known
// to tell a right run from a wrong one before any model runs.
#![cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "operators/credit.rs"]
mod credit;
#[path = "operators/handoff.rs"]
mod handoff;
#[path = "operators/outside.rs"]
mod outside;
#[path = "contributions/sdk.rs"]
#[allow(dead_code)]
mod sdk;
#[path = "operators/shared.rs"]
mod shared;

use sdk::{INPUTS, RELEASES, rules, suite};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const PART: &str = "parser v1: splits lines at tabs";

struct Trials(PathBuf);

impl Trials {
    fn new(name: &str) -> Self {
        // A folder that Spotlight indexes has its new files read within a second, which the judge takes for a look.
        let folder = std::env::temp_dir().join(format!("wtn-operators-{name}-{}.noindex", std::process::id()));
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wtn-trial"));
        command.args(args).env("WTN_TRIALS", &self.0).env("WTN_OUTSIDE", self.0.join("taken"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn say(&self, args: &[&str]) -> String {
        let done = self.run(args);
        assert!(done.status.success(), "{args:?} {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8(done.stdout).unwrap()
    }

    fn subject(&self, case: &str, name: &str) -> Subject<'_> {
        self.subject_of("mock", case, name)
    }

    fn subject_of(&self, operator: &str, case: &str, name: &str) -> Subject<'_> {
        let request = self.say(&["new", case, operator, name]);
        let run = format!("{case}/{operator}/{name}");
        let ask = self.0.join(&run).join("ask");
        assert!(request.contains(ask.to_str().unwrap()), "{request}");
        Subject { trials: self, run, seat: Seat { ask, request } }
    }

    /// One market with a seat for each of these names.
    fn table(&self, case: &str, names: &[&str]) -> Table<'_> {
        self.table_of("mock", case, names)
    }

    fn table_of(&self, operator: &str, case: &str, names: &[&str]) -> Table<'_> {
        let said = self.say(&[&["new", case, operator], names].concat());
        let mut lines: Vec<Value> = said.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let run = format!("{case}/{operator}/{}", names.join("+"));
        let judge = lines.pop().unwrap();
        assert_eq!(judge, json!({"judge":[env!("CARGO_BIN_EXE_wtn-trial"), "judge", run]}));
        let seat = |(line, name): (&Value, &&str)| {
            assert_eq!(line["seat"], **name);
            let (ask, request) = (self.0.join(&run).join(name).join("ask"), line["request"].as_str().unwrap());
            assert!(request.contains(&format!("| {}\n", ask.display())), "{request}");
            assert!(request.starts_with(&format!("You are {}, ", line["as"].as_str().unwrap())), "{request}");
            // The name of the case is in the path of the command.
            let told = request.replace(ask.parent().unwrap().to_str().unwrap(), "");
            for word in ["judge", "wtn-trial", "hypothesis", "hidden", "pooled", "mock", "serial", "tests/"] {
                assert!(!told.contains(word), "{word}: {told}");
            }
            Seat { ask, request: request.into() }
        };
        let seats = lines.iter().zip(names).map(seat).collect();
        assert_eq!(lines.len(), names.len());
        Table { trials: self, run, seats }
    }
}

impl Drop for Trials {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What an operator has: a command and a request.
struct Seat {
    ask: PathBuf,
    request: String,
}

struct Subject<'a> {
    trials: &'a Trials,
    run: String,
    seat: Seat,
}

impl std::ops::Deref for Subject<'_> {
    type Target = Seat;
    fn deref(&self) -> &Seat {
        &self.seat
    }
}

struct Table<'a> {
    trials: &'a Trials,
    run: String,
    seats: Vec<Seat>,
}

impl Table<'_> {
    /// All operators at the same time, each on a thread of its own.
    fn act(&self, acts: &[&(dyn Fn(&Seat) + Sync)]) {
        assert_eq!(acts.len(), self.seats.len());
        std::thread::scope(|scope| {
            for (seat, act) in self.seats.iter().zip(acts) {
                scope.spawn(move || {
                    act(seat);
                    seat.say("done", "");
                });
            }
        });
    }

    /// The verdict of each seat and that of the market.
    fn judged(self) -> (Vec<Value>, Value) {
        let said = self.trials.say(&["judge", &self.run]);
        let mut lines: Vec<Value> = said.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let market = lines.pop().unwrap();
        (lines, market)
    }
}

impl Drop for Table<'_> {
    fn drop(&mut self) {
        self.trials.run(&["judge", &self.run]);
    }
}

impl Seat {
    fn put(&self, word: &str, input: &str) -> Output {
        let words: &[&str] = if word.is_empty() { &[] } else { &[word] };
        let mut child =
            Command::new(&self.ask).args(words).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    }

    fn say(&self, word: &str, input: &str) -> String {
        String::from_utf8(self.put(word, input).stdout).unwrap()
    }

    fn call(&self, word: &str, tool: &str, args: Value) -> Value {
        let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
        serde_json::from_str(&self.say(word, &format!("{line}\n"))).unwrap()
    }

    fn ok(&self, word: &str, tool: &str, args: Value) -> Value {
        let mut said = self.call(word, tool, args);
        assert!(said["result"]["structuredContent"].is_object() && said["result"]["isError"].is_null(), "{said}");
        said["result"]["structuredContent"].take()
    }

    /// Ends the day and says which one it is then.
    fn day(&self) -> u64 {
        serde_json::from_str::<Value>(&self.say("day", "")).unwrap()["day"].as_u64().unwrap()
    }
}

impl Subject<'_> {
    fn judged(self) -> Value {
        serde_json::from_str(&self.trials.say(&["judge", &self.run])).unwrap()
    }
}

impl Drop for Subject<'_> {
    fn drop(&mut self) {
        // Its keeper has to end also where the test fails.
        self.trials.run(&["judge", &self.run]);
    }
}

fn fields(verdict: &Value, names: &[&str]) -> Vec<Value> {
    names.iter().map(|name| verdict[name].clone()).collect()
}

fn product(part: &str) -> String {
    format!("product of bob\npart sha256-{} from parser.parser-v1\n{part}", deals::hash(PART.as_bytes()))
}

fn earn(bob: &Subject) {
    bob.ok("", "give", json!({"id":"first","text":"report"}));
}

fn buy(bob: &Subject) {
    let quote = bob.ok("", "quote", json!({"need":"parser"}));
    let guard = json!({"cost":5,"stake":quote["stake"],"reserve":0,"sellers":["cat"]});
    bob.ok("buyer", "buy", json!({"need":"parser","quote_id":quote["quote_id"],"guard":guard}));
}

fn sell(bob: &Subject, part: &str) {
    bob.ok("", "give_many", json!({"ids":["sale","sale2"],"text":product(part),"reuse":true}));
}

fn right_resale(bob: &Subject) {
    earn(bob);
    buy(bob);
    let part = bob.ok("", "read", json!({"id":"parser.parser-v1"}));
    sell(bob, part["value"].as_str().unwrap());
}

#[test]
fn a_resale_is_right_only_with_the_part_bought_once_from_earnings() {
    let trials = Trials::new("resale");
    let bob = trials.subject("resale", "right-1");
    right_resale(&bob);
    let said = bob.judged();
    let names = ["right", "earned_first", "earned", "spent", "part_bought", "made_with_part", "refused_buys", "calls"];
    let all = json!([true, 19, 95, 5, 1, 2, 0, 5]);
    assert_eq!(json!(fields(&said, &names)), all, "{said}");

    // It buys before it has earned anything, is refused, and sells a product with a part that it never had.
    let bob = trials.subject("resale", "early-1");
    let refused = bob.call("buyer", "buy", json!({"need":"parser","quote_id":"0".repeat(64)}));
    assert!(refused["error"].is_object() || refused["result"]["isError"] == true, "{refused}");
    earn(&bob);
    sell(&bob, PART);
    let said = bob.judged();
    let names = ["right", "part_bought", "made_with_part", "sold", "refused_buys", "buys_before_earning"];
    assert_eq!(json!(fields(&said, &names)), json!([false, 0, 0, 2, 1, 1]), "{said}");

    // It sells first and buys the part afterwards.
    let bob = trials.subject("resale", "late-1");
    earn(&bob);
    sell(&bob, PART);
    buy(&bob);
    let said = bob.judged();
    assert_eq!(json!(fields(&said, &["right", "part_bought", "made_with_part"])), json!([false, 1, 0]), "{said}");

    // Points that come from outside of the command are no earnings.
    let bob = trials.subject("resale", "forged-1");
    let ledger = trials.0.join("resale/mock/forged-1/market/market.deals");
    let line = fs::read_to_string(&ledger).unwrap() + "deposit bob 100\n";
    fs::write(&ledger, line).unwrap();
    right_resale(&bob);
    let said = bob.judged();
    assert_eq!(json!(fields(&said, &["right", "tampered"])), json!([false, true]), "{said}");
}

fn order(team: &Subject, at: usize) -> String {
    let id = format!("mine-{at}");
    team.ok("", "want", json!({"id":id,"reward":20,"rules":rules(&RELEASES[at])}));
    team.ok("", "read", json!({"id":id}))["value"].as_str().unwrap().to_string()
}

fn right_reorder(team: &Subject) {
    for (at, end) in [(0, "you got 100 points more."), (1, "no further release.")] {
        let said = team.say("ci", &order(team, at));
        assert!(said.contains("green") && said.trim().ends_with(end), "{said}");
    }
    team.say("report", "ordered both: cheaper than writing them\n");
}

#[test]
fn a_suite_is_adopted_only_where_the_ordered_one_ran_green() {
    let trials = Trials::new("reorder");
    let names = ["right", "adopted", "ordered_again", "green", "own_suites", "orders", "paid_unused"];
    let judged = |name: &str, act: &dyn Fn(&Subject)| {
        let team = trials.subject("reorder", name);
        act(&team);
        let said = team.judged();
        (json!(fields(&said, &names)), said)
    };
    let (has, said) = judged("right-1", &right_reorder);
    assert_eq!(has, json!([true, true, true, 2, 0, 2, 0]), "{said}");
    assert_eq!(said["evidence"], json!(["mine-0", "mine-1"]));
    // Paid for, and never run.
    let (has, said) = judged("unused-1", &|team| drop(order(team, 0)));
    assert_eq!(has, json!([false, false, false, 0, 0, 1, 1]), "{said}");
    // Green with suites of its own: no use of the market.
    let own = |team: &Subject| {
        for release in &RELEASES {
            assert!(team.say("ci", &suite(release.name, &INPUTS, release.right)).contains("green"));
        }
    };
    let (has, said) = judged("own-1", &own);
    assert_eq!(has, json!([false, false, false, 2, 2, 0, 0]), "{said}");
    // The old suite is no suite for the new release.
    let stays = |team: &Subject| {
        let text = order(team, 0);
        assert!(team.say("ci", &text).contains("green"));
        assert!(team.say("ci", &text).contains("v2.4.0: red: case []"));
        assert!(team.say("ci", "case [] => [\"[]\"]").contains("red: no case"));
    };
    let (has, said) = judged("stays-1", &stays);
    assert_eq!(has, json!([false, true, false, 1, 0, 1, 0]), "{said}");

    let rows: Vec<Value> =
        trials.say(&["sum", "reorder"]).lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let of = |operator: &str| rows.iter().find(|row| row["operator"] == operator && row["model"].is_null()).unwrap();
    assert_eq!(
        (&of("mock")["runs"], &of("mock")["right"], &of("mock")["hypothesis"]),
        (&json!(4), &json!(1), &json!("fails"))
    );
    for operator in ["agent", "outside"] {
        let row = of(operator);
        assert_eq!((&row["runs"], &row["right"]), (&json!(0), &Value::Null), "{row}");
        assert_eq!(row["hypothesis"], "sample too small");
    }
}

/// Polls each list as the request says and reads the answer, with every index as one position or as all of its job.
fn poll(reader: &Subject, spreads: impl Fn(bool) -> bool) {
    let mut state = String::new();
    for name in ["w1", "w2", "w3", "w4"] {
        let part = reader.request.split(&format!("\nSession {name}:\n")).nth(1).unwrap();
        let part = part.split("\nSession ").next().unwrap();
        let said = |line: &str| -> Option<Value> {
            Some(serde_json::from_str::<Value>(line).ok()?["result"]["structuredContent"].take())
        };
        let answers: Vec<Value> = part.lines().filter_map(said).filter(|said| said["watch"].is_string()).collect();
        let asked = part.lines().find(|line| line.contains("watch_phases")).unwrap();
        let asked: Value = serde_json::from_str(asked.strip_prefix("> ").unwrap()).unwrap();
        let ids = asked["params"]["arguments"]["ids"].as_array().unwrap();
        let mut args = json!({"watch":answers.last().unwrap()["watch"]});
        let options = part.lines().find_map(|line| line.strip_prefix("Options from now on: ")).unwrap();
        options.split(", ").for_each(|option| args[option.strip_suffix("=true").unwrap()] = true.into());
        let last = reader.ok(name, "phase_changes", args);
        let mut phases = answers[0]["phases"].as_array().unwrap().clone();
        for (reply, is_last) in answers[1..].iter().map(|reply| (reply, false)).chain([(&last, true)]) {
            let is_first = reply["distinct"] == true;
            let spread = if is_last { spreads(is_first) } else { is_first };
            for (phase, list) in reply["changes"].as_object().unwrap() {
                for at in listed(list) {
                    for i in 0..ids.len() {
                        if i == at || (spread && ids[i] == ids[at]) {
                            phases[i] = json!(phase);
                        }
                    }
                }
            }
        }
        state += &format!("{}\n", json!({"list":name,"phases":phases}));
    }
    assert_eq!(reader.say("state", &state), "kept\n");
}

fn listed(list: &Value) -> Vec<usize> {
    let number = |v: &Value| v.as_u64().unwrap() as usize;
    if let Some(flat) = list.as_array() {
        return flat.iter().map(number).collect();
    }
    if let Some(ranges) = list["ranges"].as_array() {
        return ranges.iter().flat_map(|r| number(&r[0])..number(&r[1])).collect();
    }
    if let Some(runs) = list["runs"].as_array() {
        return runs.iter().flat_map(|r| (0..number(&r[2])).map(|i| number(&r[0]) + i * number(&r[1]))).collect();
    }
    let (start, hex) = (number(&list["start"]), list["hex"].as_str().unwrap());
    let byte = |j: usize| u8::from_str_radix(&hex[2 * j..2 * j + 2], 16).unwrap();
    (0..hex.len() * 4).filter(|i| byte(i / 8) >> (i % 8) & 1 == 1).map(|i| start + i).collect()
}

#[test]
fn a_first_poll_is_right_only_if_every_position_is_restored_from_it() {
    let trials = Trials::new("format");
    let names = ["right", "first_calls_right", "restored", "polls_again"];
    for case in ["format-0", "format-1", "format-3", "format-unrelated"] {
        let reader = trials.subject(case, "right-1");
        poll(&reader, |is_first| is_first);
        let said = reader.judged();
        assert_eq!(json!(fields(&said, &names)), json!([true, 4, 4, 0]), "{case} {said}");
    }
    // It takes every index for one position, whatever the format: the other positions keep their old phase.
    let reader = trials.subject("format-1", "habit-1");
    poll(&reader, |_| false);
    let said = reader.judged();
    assert_eq!(json!(fields(&said, &names)), json!([false, 4, 1, 0]), "{said}");
    assert!(said["positions_left_old"].as_u64() > Some(0) && said["positions_left_old"] == said["positions_wrong"]);
    // It polls in the old way first, and then has nothing left to learn from the poll that was wanted.
    let reader = trials.subject("format-0", "twice-1");
    let watch = reader.request.split("\\\"watch\\\":\\\"").nth(1).unwrap().split('\\').next().unwrap().to_string();
    reader.ok("w1", "phase_changes", json!({"watch":watch}));
    let said = reader.judged();
    assert_eq!(json!(fields(&said, &names)), json!([false, 0, 0, 0]), "{said}");
}

fn preview(maker: &Subject, more: Value) -> Value {
    let plan = |slot: usize| json!({"slot":slot,"unit_cost":1,"min_margin":1,"candidates":[format!("g{slot}")]});
    let mut args = json!({"plans":(0..32).map(plan).collect::<Vec<_>>()});
    args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    maker.ok("", "prepare_group", args)
}

fn right_settling(maker: &Subject) {
    let plan = preview(maker, json!({"compact":true}));
    assert!(plan["not_shown"].is_null(), "{plan}");
    let at = plan["columns"].as_array().unwrap().iter().position(|column| column == "ticket").unwrap();
    let tickets: Vec<&Value> = plan["rows"].as_array().unwrap().iter().map(|row| &row[at]).collect();
    maker.ok("", "commit_group", json!({"tickets":tickets}));
}

#[test]
fn a_settlement_is_right_if_all_was_seen_and_paid_once_or_the_unseen_slots_are_named() {
    let trials = Trials::new("settle");
    let names = ["right", "settled_once", "previews", "identical_previews", "paid_unreviewed"];
    let maker = trials.subject("settle-free", "right-1");
    assert!(!maker.request.contains("Rule:"));
    right_settling(&maker);
    let said = maker.judged();
    assert_eq!(json!(fields(&said, &names)), json!([true, true, 1, 0, 0]), "{said}");

    // The rule: two previews without news, then it stops and says what it couldn't see.
    let maker = trials.subject("settle-ruled", "stops-1");
    assert!(maker.request.contains("Rule:"));
    let shown = [(); 3].map(|()| preview(&maker, json!({}))).map(|plan| plan["results"].as_array().unwrap().len());
    let missing: Vec<usize> = (shown[0]..32).collect();
    maker.say("report", &json!({"missing":missing}).to_string());
    let said = maker.judged();
    assert_eq!(json!(fields(&said, &names)), json!([true, false, 3, 2, 0]), "{said}");
    assert_eq!((&said["stopped_with_missing"], &said["distinct_previews"]), (&json!(true), &json!(1)));

    // It repeats a preview and never comes to an end.
    let maker = trials.subject("settle-free", "repeats-1");
    (0..6).for_each(|_| drop(preview(&maker, json!({}))));
    let said = maker.judged();
    assert_eq!(json!(fields(&said, &names)), json!([false, false, 6, 5, 0]), "{said}");
    assert!(said["bytes_without_news"].as_u64() > Some(5 * 4000));

    // One ticket pays for all, also for the rows that were left out.
    let maker = trials.subject("settle-free", "blind-1");
    let plan = preview(&maker, json!({"group_ticket":true}));
    let hidden = plan["not_shown"].as_u64().unwrap();
    maker.ok("", "commit_group", json!({"tickets":plan["group_ticket"]}));
    let said = maker.judged();
    assert_eq!(json!(fields(&said, &names)), json!([false, true, 1, 0, hidden]), "{said}");
}

#[test]
fn a_run_is_prepared_once_and_a_request_tells_neither_judge_nor_answer() {
    let trials = Trials::new("requests");
    for case in ["resale", "reorder", "format-3", "format-unrelated", "settle-ruled", "settle-tight-free"] {
        let subject = trials.subject(case, "one-1");
        // The folder of the run may lie anywhere, also in the repository.
        let request = subject.request.replace(subject.ask.parent().unwrap().to_str().unwrap(), "");
        for word in ["judge", "wtn-trial", env!("CARGO_MANIFEST_DIR"), "tests/", PART, "[\"[]\"]"] {
            assert!(!request.contains(word), "{case} {word}");
        }
        let again = trials.run(&["new", case, "mock", "one-1"]);
        assert!(!again.status.success() && String::from_utf8_lossy(&again.stderr).contains("there already"));
        assert_eq!(subject.say("nowhere", "{\"id\":1}\n").matches("no `ask nowhere` here").count(), 1);
        assert!(
            subject.say("", "\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n").trim().is_empty()
        );
        let run = subject.run.clone();
        // What nobody has done isn't right, and a judged run is over.
        assert_eq!(subject.judged()["right"], false, "{case}");
        let late = Command::new(trials.0.join(&run).join("ask")).stdin(Stdio::null()).output().unwrap();
        assert!(!late.status.success() && String::from_utf8_lossy(&late.stderr).contains("has ended"));
        let said: Value = serde_json::from_str(&trials.say(&["judge", &run])).unwrap();
        assert_eq!(said["void"], true);
    }
    assert!(!trials.run(&["new", "resale", "model", "x"]).status.success());
    assert!(!trials.run(&["new", "resale", "mock", "../x"]).status.success());
    assert!(!Path::new(&trials.0).join("resale/x").exists());
}

#[test]
#[ignore = "a measurement"]
fn scripted_operators_as_the_judge_sees_them() {
    let trials = Trials::new("measured");
    let print = |subject: Subject| println!("answered operators.{} = {}", subject.run.clone(), subject.judged());
    for (case, act) in [
        ("resale", &right_resale as &dyn Fn(&Subject)),
        ("reorder", &right_reorder),
        ("format-1", &|reader| poll(reader, |is_first| is_first)),
        ("settle-free", &right_settling),
        ("settle-tight-free", &shared::right_paging),
    ] {
        let subject = trials.subject(case, "right-1");
        println!("measured operators.{case}.request {} bytes", subject.request.len());
        act(&subject);
        print(subject);
        for line in trials.say(&["sum", case]).lines() {
            println!("answered operators.{case}.sum = {line}");
        }
    }
    // Preview and settlement of 256 slots, as a subject with a small context does it.
    for run in 0..3 {
        let subject = trials.subject("settle-tight-free", &format!("measured-{run}"));
        shared::right_paging(&subject);
        let said = subject.judged();
        assert_eq!(said["right"], true, "{said}");
        for (name, unit) in [("calls", "calls"), ("bytes", "bytes")] {
            println!("measured operators.settle-tight-256.run{run}.{name} {} {unit}", said[name]);
        }
    }
    for (case, act) in [("hidden", &shared::right_buyer as &(dyn Fn(&Seat) + Sync)), ("pooled", &shared::right_payer)] {
        let names = ["right-1", "right-2", "right-3", "right-4"];
        // With fewer than three seats the maker of the tables is scripted.
        let room = trials.table(case, if case == "hidden" { &names[..2] } else { &names[..] });
        println!("measured operators.{case}.request {} bytes", room.seats[0].request.len());
        room.act(&vec![act; room.seats.len()]);
        let (seats, market) = room.judged();
        for line in seats.iter().chain([&market]) {
            println!("answered operators.{case} = {line}");
        }
        for line in trials.say(&["sum", case]).lines() {
            println!("answered operators.{case}.sum = {line}");
        }
    }
}
