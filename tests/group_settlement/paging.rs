// #60: a group preview that doesn't fit one answer comes in parts.
use crate::common::{Agent, Directory};
use crate::proof;
use serde_json::{Value, json};
use std::{fs, io::Write, process::Command};

const SLOTS: usize = 256;

struct Group {
    dir: Directory,
    agent: Agent,
    plans: Value,
    jobs: Vec<Vec<String>>,
}

impl Group {
    // Every slot settles `each` jobs of its own.
    fn new(name: &str, each: usize) -> Self {
        let dir = Directory::new(name);
        let hash = proof();
        let mut ledger = format!("deposit p 1000000\noffer src p 10 {hash}\nprove src m 78\n");
        let jobs: Vec<Vec<String>> =
            (0..SLOTS).map(|slot| (0..each).map(|i| format!("g{slot:03}-{i}")).collect()).collect();
        for (at, id) in jobs.iter().flatten().enumerate() {
            ledger += &format!("offer {id} p {} {hash}\n", 20 + at * 7 % 50);
        }
        fs::write(dir.0.join("market.deals"), ledger).unwrap();
        let agent = Agent::router(Command::new(env!("CARGO_BIN_EXE_wtn")), &dir.0, SLOTS);
        let plan = |(slot, jobs): (usize, &Vec<String>)| json!({"slot":slot,"candidates":jobs,"unit_cost":1,"min_margin":1,"limit":each});
        let plans = jobs.iter().enumerate().map(plan).collect();
        Self { dir, agent, plans, jobs }
    }

    // The structured content and the length of its compact JSON, or the text of a refusal.
    fn prepare(&mut self, args: Value) -> Result<(Value, usize), String> {
        let mut answer = self.agent.ask(0, "prepare_group", args).unwrap();
        let text = answer["content"][0]["text"].as_str().unwrap().to_string();
        match answer["isError"] == true {
            true => Err(text),
            false => Ok((answer["structuredContent"].take(), text.len())),
        }
    }

    fn all(&self, more: Value) -> Value {
        let mut args = json!({"plans":self.plans,"group_ticket":true});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        args
    }

    fn append(&self, line: &str) {
        let path = self.dir.0.join("market.deals");
        fs::OpenOptions::new().append(true).open(path).unwrap().write_all(line.as_bytes()).unwrap();
    }
}

// The answer that the parts make together, and how many there were.
fn gathered(group: &mut Group, form: &Value, limit: usize) -> (Value, usize) {
    let mut args = group.all(form.clone());
    args["max_bytes"] = limit.into();
    let (mut whole, length) = group.prepare(args).unwrap();
    assert!(length <= limit, "{length} > {limit}");
    let field = if form["compact"] == true { "rows" } else { "results" };
    let mut parts = 1;
    while let Some(cursor) = whole["next_cursor"].as_str().map(str::to_owned) {
        assert!(whole["group_ticket"].is_null(), "the ticket comes with the last part");
        let next = json!({"cursor":cursor,"max_bytes":limit});
        let (mut part, length) = group.prepare(next.clone()).unwrap();
        assert!(length <= limit, "{length} > {limit}");
        // A lost reply costs nothing: the same cursor gives the same part.
        assert_eq!(group.prepare(next).unwrap().0, part);
        let mut rows = whole[field].take();
        let more = part[field].take();
        assert!(!more.as_array().unwrap().is_empty());
        rows.as_array_mut().unwrap().extend(more.as_array().unwrap().iter().cloned());
        part[field] = rows;
        whole = part;
        parts += 1;
    }
    whole.as_object_mut().unwrap().remove("next_cursor");
    (whole, parts)
}

fn parts_make_the_whole(each: usize, limit: usize) {
    for (at, form) in [json!({}), json!({"compact":true})].iter().enumerate() {
        let mut group = Group::new(&format!("paging-{each}-{at}"), each);
        let one = group.prepare(group.all(form.clone())).unwrap().0;
        assert!(serde_json::to_string(&one).unwrap().len() > 4 * limit);
        let (whole, parts) = gathered(&mut group, form, limit);
        assert!(parts > 4, "{parts}");
        // Every preview has a group ticket of its own; all else is the same.
        let mut same = one.clone();
        same["group_ticket"] = whole["group_ticket"].clone();
        assert!(whole["group_ticket"].is_string() && whole["group_ticket"] != one["group_ticket"]);
        assert_eq!(whole, same);
        let paid = group.agent.data(0, "commit_group", json!({"tickets":whole["group_ticket"],"compact":true}));
        assert!(paid["next_revision"].is_string(), "{paid}");
        let ids: Vec<&String> = group.jobs.iter().flatten().collect();
        let phases = group.agent.call("phases", json!({"ids":ids}));
        assert!(phases["phases"].as_array().unwrap().iter().all(|phase| phase == "paid"), "{phases}");
    }
}

#[test]
fn the_parts_of_256_slots_together_equal_the_one_answer() {
    parts_make_the_whole(1, 4000);
}

#[test]
fn the_parts_of_1024_jobs_in_256_slots_together_equal_the_one_answer() {
    parts_make_the_whole(4, 6000);
}

#[test]
fn a_ledger_that_changed_between_parts_is_told_and_the_old_rows_pay_nothing() {
    let mut group = Group::new("paging-changed", 1);
    let args = group.all(json!({"compact":true,"max_bytes":4000}));
    let (first, _) = group.prepare(args.clone()).unwrap();
    let next = json!({"cursor":first["next_cursor"],"max_bytes":4000});
    group.append("grant z 5\n");
    let told = group.prepare(next.clone()).unwrap_err();
    assert!(told.starts_with("ledger_changed: discard all parts"), "{told}");
    let at = first["columns"].as_array().unwrap().iter().position(|column| column == "ticket").unwrap();
    let tickets: Vec<&Value> = first["rows"].as_array().unwrap().iter().map(|row| &row[at]).collect();
    let paid = group.agent.ask(0, "commit_group", json!({"tickets":tickets})).unwrap();
    assert_eq!(paid["isError"], true, "{paid}");
    // A new preview has parts of its own, and the old cursor leads nowhere.
    let (fresh, _) = group.prepare(args).unwrap();
    assert_ne!(fresh["revision"], first["revision"]);
    let told = group.prepare(next).unwrap_err();
    assert!(told.starts_with("preview_expired"), "{told}");
    assert!(group.prepare(json!({"cursor":fresh["next_cursor"],"max_bytes":4000})).is_ok());
}

#[test]
fn a_ticket_replaced_between_parts_ends_the_preview() {
    let mut group = Group::new("paging-replaced", 1);
    let (first, _) = group.prepare(group.all(json!({"max_bytes":4000}))).unwrap();
    // Other terms make another ticket.
    let single = json!({"candidates":["g007-0"],"unit_cost":1,"min_margin":2,"prepare":true,"groupable":true});
    group.agent.data(7, "reuse_exact", single);
    let told = group.prepare(json!({"cursor":first["next_cursor"]})).unwrap_err();
    assert!(told.starts_with("preview_expired"), "{told}");
}

#[test]
fn a_limit_too_small_for_a_row_changes_nothing() {
    let mut group = Group::new("paging-small", 1);
    let (first, _) = group.prepare(group.all(json!({"max_bytes":4000}))).unwrap();
    let cursor = json!({"cursor":first["next_cursor"],"max_bytes":100});
    for args in [group.all(json!({"max_bytes":100})), cursor] {
        let told = group.prepare(args).unwrap_err();
        assert!(told.ends_with("Increase max_bytes."), "{told}");
    }
    // The refused preview replaced no ticket and no part.
    let (second, _) = group.prepare(json!({"cursor":first["next_cursor"]})).unwrap();
    assert!(second["next_cursor"].is_null());
    let paid = group.agent.data(0, "commit_group", json!({"tickets":second["group_ticket"]}));
    assert!(paid["next_revision"].is_string(), "{paid}");
}

#[test]
fn a_linked_part_says_how_to_ask_for_the_next() {
    let mut group = Group::new("paging-linked", 1);
    let mut args = group.all(json!({"compact":true,"max_bytes":4000}));
    let mut rows = 0;
    loop {
        let params = json!({"name":"prepare_group","arguments":args,"_meta":{"io.github.kimjooyoon/links":true}});
        let answer = group.agent.send(0, "tools/call", params).unwrap();
        rows += answer["structuredContent"]["rows"].as_array().unwrap().len();
        let next = &answer["_meta"]["io.github.kimjooyoon/links"]["_links"]["next"];
        if answer["structuredContent"]["next_cursor"].is_null() {
            assert!(next.is_null(), "{next}");
            break;
        }
        args = next["params"]["arguments"].clone();
        assert_eq!(args, json!({"cursor":answer["structuredContent"]["next_cursor"],"max_bytes":4000}), "{answer}");
    }
    assert_eq!(rows, SLOTS);
}

#[test]
#[ignore = "a measurement"]
fn previewed_and_settled_slots_in_calls_and_bytes() {
    for run in 0..3 {
        for (name, limit) in [("whole", None), ("parts-4000", Some(4000)), ("parts-16000", Some(16000))] {
            let mut group = Group::new(&format!("paging-measured-{name}-{run}"), 1);
            let (calls, wire) = (group.agent.calls, group.agent.wire);
            let mut args = group.all(json!({"compact":true}));
            if let Some(limit) = limit {
                args["max_bytes"] = limit.into();
            }
            let (mut part, mut largest) = group.prepare(args).unwrap();
            while let Some(cursor) = part["next_cursor"].as_str().map(str::to_owned) {
                let (next, length) = group.prepare(json!({"cursor":cursor,"max_bytes":limit})).unwrap();
                (part, largest) = (next, largest.max(length));
            }
            group.agent.data(0, "commit_group", json!({"tickets":part["group_ticket"],"compact":true}));
            println!("measured prepare_group.{name}.run{run}.calls {} calls", group.agent.calls - calls);
            println!("measured prepare_group.{name}.run{run}.sent {} bytes", group.agent.wire[0] - wire[0]);
            println!("measured prepare_group.{name}.run{run}.received {} bytes", group.agent.wire[1] - wire[1]);
            println!("measured prepare_group.{name}.run{run}.largest {largest} bytes");
        }
    }
}

#[test]
fn a_cursor_takes_nothing_of_the_first_request() {
    let mut group = Group::new("paging-arguments", 1);
    let mut args = group.all(json!({}));
    args["cursor"] = "0:0".into();
    let refused = group.agent.ask(0, "prepare_group", args).unwrap_err();
    assert!(refused.contains("-32602"), "{refused}");
    let told = group.prepare(json!({"cursor":"0:0"})).unwrap_err();
    assert!(told.starts_with("preview_expired"), "{told}");
}
