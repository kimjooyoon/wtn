// One recorded day of a market that uses every tool, asked in either revision.
use super::*;
use std::collections::BTreeSet;

mod playback;
use playback::play;

const RULE: &str = "has x";

pub enum Step {
    // A method or a tool, its arguments and what to keep of the answer.
    Ask(usize, &'static str, Value, &'static [(&'static str, &'static str)]),
    Append(String),
    // Bytes of a client of 2025-11-25 and whether they get an answer.
    Raw(String, bool),
}
use Step::{Append, Ask, Raw};

const METHODS: [&str; 4] = ["initialize", "ping", "tools/list", "resources/list"];

pub fn world(name: &str) -> Dir {
    let dir = Dir::new(name);
    let [x, y] = ["x", "y"].map(|text| format!("sha256-{}", deals::hash(text.as_bytes())));
    let mut deals = "deposit p 100000\ndeposit m 500\ndeposit bob 100\ndeposit pool 1000\n".to_string();
    deals += &format!("{}offer src p 10 {x}\nprove src m 78\n", check(RULE));
    (0..32).for_each(|i| deals += &format!("offer j{i:03} p {} {x}\n", 40 + i % 12));
    deals += &format!("offer a p 30 {}\n", proof(RULE));
    deals += &format!("offer fr p 30 {y}\noffer mine m 10 {y}\noffer own m 10 {y}\n");
    deals += "join fr p taken 10 5 9 30\njoin own m other 500 5 9 10\n";
    dir.write("market.deals", &deals);
    let needs =
        "product thing by bob gives it cost=5\nneed n by m wants it\nneed k by m wants it\nneed l by m wants it\n";
    dir.write("market.needs", needs);
    dir
}

fn ask(name: &'static str, args: Value) -> Step {
    Ask(0, name, args, &[])
}

fn range(count: usize) -> Value {
    json!({"prefix":"j","first":"000","count":count})
}

fn reads(late: &str) -> Vec<Step> {
    let condition = json!([{"name":"color","check":"has blue"}]);
    vec![
        ask("tools/list", json!({})),
        ask("tools/list", json!({"_meta":{"io.github.kimjooyoon/toolNames":["work","audit"]}})),
        ask("tools/list", json!({"_meta":{"io.github.kimjooyoon/toolNames":["work","work"]}})),
        ask("resources/list", json!({})),
        ask("ping", json!({})),
        ask("no_such_tool", json!({})),
        ask("ledger_head", json!({})),
        ask("ledger_head", json!({"since":"no revision"})),
        ask("audit", json!({})),
        ask("audit", json!({"extra":1})),
        ask("balances", json!({"people":["m","p"]})),
        ask("balance", json!({"who":"p"})),
        ask("usage", json!({"payer":"p"})),
        ask("activity", json!({"payers":["p"]})),
        Ask(0, "watch_activity", json!({"payers":["p"]}), &[("activity", "/watch")]),
        ask("work", json!({"who":"m"})),
        ask("demand", json!({"who":"m","cost":1})),
        ask("plan_work", json!({"who":"m","cost":1})),
        ask("reuse_top", json!({"who":"m","unit_cost":1})),
        ask("reuse_plan", json!({"who":"m"})),
        ask("reuse_costs", json!({"who":"m","costs":[1,2]})),
        Ask(0, "subscribe", json!({"who":"m","cost":1,"since":"start"}), &[("news", "/poll")]),
        ask("subscribe", json!({"who":"m","cost":1,"since":"$news"})),
        ask("version_lineage", json!({"id":"v"})),
        ask("replay_checks", json!({"id":"v","conditions":condition})),
        ask("reuse_checks", json!({"id":"v","conditions":condition})),
        ask("follow_ups", json!({"id":"v"})),
        ask("draft_plan", json!({"who":"m","text":"x","cost":1,"ids":["a","j001"]})),
        ask("draft_plans", json!({"who":"m","plans":[{"text":"x","cost":1,"ids":["a","j001"]}]})),
        ask("draft_plans", json!({"who":"m","plans":[{"text":"x","cost":1,"ids":["a"],"limit":0}]})),
        ask("match_work", json!({"who":"m","text":"x"})),
        ask("previews", json!({"ids":["a","j001"],"who":"m","text":"x"})),
        ask("preview", json!({"id":"a","who":"m","text":"x"})),
        ask("next", json!({"who":"m"})),
        Ask(
            0,
            "earnings",
            json!({"who":"m","ids":range(256),"cost":[{"count":256,"cost":8}],"summary":true,"revision":"latest","watch":true}),
            &[("earned", "/watch")],
        ),
        ask("phases", json!({"ids":["src","a","none"]})),
        Ask(0, "watch_phases", json!({"ids":range(8)}), &[("phases", "/watch")]),
        Append(format!("deposit x 1\noffer {late} p 50 {}\n", proof(RULE))),
        ask("phase_changes", json!({"watch":"$phases"})),
        ask("phase_changes", json!({"watch":"$activity"})),
        ask("activity_changes", json!({"watch":"$activity"})),
        ask("earnings_changes", json!({"watch":"$earned"})),
        ask("receipts", json!({"ids":["src"]})),
        ask("claims", json!({"ids":["src","a"],"include_text":true})),
        ask("claim", json!({"id":"src"})),
        ask("rules", json!({"proof":proof(RULE)})),
        ask("find", json!({"words":"it"})),
        ask("why", json!({"name":"n"})),
        ask("gaps", json!({})),
        ask("quote", json!({"need":"n"})),
        ask("quotes", json!({"needs":["n","k"],"compact":true})),
        ask("phase_totals", json!({})),
        ask("offers", json!({})),
        Ask(0, "offer_changes", json!({}), &[("offers", "/revision")]),
        ask("offer_changes", json!({"since":"$offers"})),
        ask("fund", json!({"fund":"taken"})),
    ]
}

// All that needs a name.
fn maker() -> Vec<Step> {
    let exact = |first: usize| json!({"candidates":{"prefix":"j","first":format!("{first:03}"),"count":2},"unit_cost":1,"min_margin":1,"prepare":true});
    let terms = json!({"id":"mine","fund":"taken2","target":20,"closes":5,"due":9});
    let mut joined = terms.clone();
    joined["commit_revision"] = "$joined".into();
    let listing = json!([{"id":"many","wants":["it"],"budget":9}]);
    let groups = json!([{"ids":["w4"],"reward":5,"rules":RULE}]);
    let conditions = json!([{"name":"color","check":"has blue"}]);
    vec![
        ask("read", json!({"id":"src"})),
        ask("reads", json!({"ids":["src","a"]})),
        ask("match_paid", json!({"who":"m","source":"src"})),
        ask("simulate", json!({"who":"m","text":"x","ids":["a"],"cost":1})),
        ask("record_checks", json!({"id":"v","text":"red","conditions":conditions})),
        ask("follow_ups", json!({"id":"v"})),
        ask("version_lineage", json!({"id":"v"})),
        Ask(0, "reuse_exact", exact(0), &[("ticket", "/ticket")]),
        ask("commit_exact", json!({"ticket":"$ticket"})),
        ask("commit_exact", json!({"ticket":"$ticket"})),
        ask("reuse_many", json!({"source":"src","ids":["j010","j011"]})),
        ask("give", json!({"id":"j012","text":"x"})),
        ask("give", json!({"id":"j013","text":"y"})),
        ask("give_many", json!({"ids":["j014","j015"],"text":"x"})),
        ask("publish_need", json!({"id":"need","wants":["it"],"budget":9})),
        ask("publish_product", json!({"id":"product","gives":["that"],"cost":2})),
        Ask(0, "publish_many", json!({"items":listing}), &[("listed", "/commit_revision")]),
        ask("publish_many", json!({"items":listing,"commit_revision":"$listed"})),
        ask("complain", json!({"id":"c","text":"no paper","public":true})),
        ask("want", json!({"id":"w1","reward":5,"rules":RULE})),
        ask("cancel_want", json!({"id":"w1"})),
        ask("cancel_want", json!({"id":"src"})),
        Ask(0, "want_many", json!({"ids":["w2","w3"],"reward":5,"rules":RULE}), &[("wanted", "/revision")]),
        ask("want_many", json!({"ids":["w2","w3"],"reward":5,"rules":RULE,"commit_revision":"$wanted"})),
        Ask(0, "want_groups", json!({"groups":groups}), &[("grouped", "/revision")]),
        ask("want_groups", json!({"groups":groups,"commit_revision":"$grouped"})),
        Ask(0, "join_fund", terms, &[("joined", "/revision")]),
        ask("join_fund", joined),
        ask("leave_fund", json!({"id":"own"})),
        ask("reserve_fund", json!({"fund":"taken","request":"once"})),
        Ask(0, "quote", json!({"need":"n"}), &[("quote", "/quote_id")]),
        ask("buy", json!({"need":"n","quote_id":"$quote"})),
        ask("buy", json!({"need":"n","quote_id":"$quote"})),
        ask("balance", json!({"who":"m"})),
    ]
}

fn router() -> Vec<Step> {
    let exact = |first: usize| json!({"candidates":{"prefix":"j","first":format!("{first:03}"),"count":2},"unit_cost":1,"min_margin":1,"prepare":true});
    let windows = json!({"ids":range(32),"windows":[[0,32],[1,8,2]],"retain":true});
    let earnings = json!({"who":"m","ids":range(256),"cost":[{"count":256,"cost":1}],"summary":true,"revision":"latest","watch":true});
    let plan = |slot: usize| json!({"slot":slot,"candidates":[format!("j02{slot}")],"unit_cost":1,"min_margin":1});
    let all = json!({"with_activity":true,"with_earnings":true,"with_offers":true,"with_windows":true});
    vec![
        Ask(3, "phase_alerts", all.clone(), &[]),
        Ask(1, "watch_phases", json!({"ids":range(8)}), &[("phases", "/watch")]),
        Ask(2, "watch_activity", json!({"payers":["p"]}), &[("activity", "/watch")]),
        Ask(2, "offer_changes", json!({}), &[("offers", "/revision")]),
        Ask(0, "phases", windows.clone(), &[("a", "/poll")]),
        Ask(1, "phases", windows, &[("b", "/poll")]),
        Ask(0, "window_group", json!({"polls":["$a","$b"]}), &[]),
        Ask(0, "earnings", earnings, &[("earned", "/watch")]),
        Ask(
            0,
            "earnings_fork",
            json!({"watch":"$earned","targets":[{"slot":1},{"slot":3}]}),
            &[("copies", "/watches")],
        ),
        Append(format!("offer late p 77 {}\ndeposit x 1\n", proof(RULE))),
        Ask(3, "phase_alerts", all.clone(), &[]),
        Ask(0, "window_group", json!({"polls":["$a","$b"],"delta":true}), &[("both", "/polls")]),
        Ask(3, "earnings_group", json!({"watches":"$copies"}), &[]),
        Ask(1, "reuse_exact", exact(2), &[("one", "/ticket")]),
        Ask(2, "reuse_exact", exact(4), &[("two", "/ticket")]),
        // Of another slot.
        Ask(2, "commit_exact", json!({"ticket":"$one"}), &[]),
        Ask(2, "phase_changes", json!({"watch":"$phases"}), &[]),
        Ask(1, "activity_changes", json!({"watch":"$activity"}), &[]),
        Ask(1, "commit_exact", json!({"ticket":"$one","summary":true}), &[]),
        Ask(1, "phase_changes", json!({"watch":"$phases"}), &[]),
        Ask(2, "activity_changes", json!({"watch":"$activity"}), &[]),
        Ask(2, "offer_changes", json!({"since":"$offers"}), &[]),
        Ask(2, "reuse_exact", exact(4), &[("two", "/ticket")]),
        Ask(2, "commit_exact", json!({"ticket":"$two"}), &[]),
        Ask(0, "prepare_group", json!({"plans":[plan(0),plan(3)],"group_ticket":true}), &[("group", "/group_ticket")]),
        Ask(1, "commit_group", json!({"tickets":"$group"}), &[]),
        Ask(1, "commit_group", json!({"tickets":"$group"}), &[]),
        Ask(3, "phase_alerts", all, &[]),
        Ask(9, "audit", json!({}), &[]),
    ]
}

fn sponsor() -> Vec<Step> {
    let review = json!({"id":"c","reward":100});
    let mut pay = review.clone();
    pay["review_id"] = "$review".into();
    vec![
        Ask(0, "review_reward", review, &[("review", "/review_id")]),
        ask("reward_demand", pay),
        Ask(0, "follow_ups", json!({"id":"v"}), &[("draft", "/items/0/next/arguments")]),
        ask("approve_follow_up", json!("$draft")),
    ]
}

fn buyer(need: &'static str) -> Vec<Step> {
    vec![
        ask("tools/list", json!({})),
        Ask(0, "quote", json!({"need":need}), &[("quote", "/quote_id")]),
        ask("buy", json!({"need":need,"quote_id":"$quote"})),
        ask("buy", json!({"need":need,"quote_id":"$quote"})),
        ask("ping", json!({})),
        ask("give", json!({"id":"a","text":"x"})),
    ]
}

// What only a client of 2025-11-25 says, and what no client may.
/// Each process with its options and what it is asked, one after the other in the same market.
pub fn day() -> Vec<(&'static str, Vec<&'static str>, usize, Vec<Step>)> {
    vec![
        ("nobody", vec![], 1, reads("late1")),
        ("maker", vec!["--as", "m"], 1, reads("late2").into_iter().chain(maker()).collect()),
        ("router", vec!["--sessions", "4", "--as", "m"], 4, router()),
        ("readers", vec!["--sessions", "2"], 2, reads("late3")),
        ("sponsor", vec!["--sponsor", "pool"], 1, sponsor()),
        ("buyer", vec!["--buyer", "m", "40"], 1, buyer("k")),
        ("ledger-buyer", vec!["--ledger-buyer", "m", "200"], 1, buyer("l")),
    ]
}

#[test]
#[ignore = "a measurement"]
fn clients_of_2025_11_25_get_the_bytes_they_always_got() {
    let dir = world("bytes");
    for (name, options, slots, steps) in day() {
        let said = play(&dir, &options, &steps, slots, false);
        let bytes: String = said.iter().flatten().map(|line| format!("{line}\n")).collect();
        let answers = said.iter().flatten().count();
        println!("answered 2025-11-25.{name} = {answers} answers {}", deals::hash(bytes.as_bytes()));
    }
    println!("answered 2025-11-25.ledger = {}", deals::hash(dir.read().as_bytes()));
}

/// What 2026-07-28 adds to an answer, taken off again.
fn strip(name: &str, mut said: Value) -> Value {
    if said["error"].is_object() {
        return said;
    }
    let result = said["result"].as_object_mut().unwrap();
    assert_eq!(result.remove("resultType"), Some(json!("complete")));
    if name == "tools/list" {
        assert_eq!(result.remove("cacheScope"), Some(json!("private")));
        assert_eq!(result.remove("ttlMs"), Some(json!(3_600_000)));
    }
    if let Some(meta) = result.get_mut("_meta").and_then(Value::as_object_mut) {
        meta.remove(SERVER);
        if meta.is_empty() {
            result.remove("_meta");
        }
    }
    said
}

#[test]
fn every_tool_answers_the_same_in_both_revisions() {
    let [old, new] = ["old", "new"].map(world);
    let (mut listed, mut answered) = (BTreeSet::new(), BTreeSet::new());
    for (process, options, slots, mut steps) in day() {
        match process {
            "maker" => {
                steps.push(ask("reward_status", json!({"id":"c"})));
                steps.push(ask("product_effect", json!({"id":"trial","gives":["it"],"cost":2})));
            }
            "sponsor" => steps.insert(0, ask("reward_queue", json!({}))),
            "buyer" => steps.insert(5, ask("quotes", json!({"needs":["l"],"compact":true}))),
            _ => {}
        }
        let before = play(&old, &options, &steps, slots, false);
        let after = play(&new, &options, &steps, slots, true);
        let skipped = before.len() - steps.len();
        for ((step, before), after) in steps.iter().zip(&before[skipped..]).zip(&after[skipped..]) {
            let (Ask(_, name, ..), Some(before), Some(after)) = (step, before, after) else { continue };
            let [mut before, after]: [Value; 2] = [before, after].map(|line| serde_json::from_str(line).unwrap());
            if process == "buyer" && matches!(*name, "quote" | "quotes") {
                let result = &before["result"];
                let left = if *name == "quote" { 40 } else { 30 };
                assert!(result["structuredContent"].is_object() && result["isError"] != true, "{before}");
                assert_eq!(result["_meta"]["io.github.kimjooyoon/buyerRemaining"], left, "{name}");
            }
            for tool in after["result"]["tools"].as_array().into_iter().flatten() {
                listed.insert(tool["name"].as_str().unwrap().to_string());
            }
            if after["result"].is_object() && after["result"]["isError"].is_null() {
                answered.insert(name.to_string());
            }
            // Arguments that a tool does not take are told to the model, no longer to its client alone.
            if before["error"]["code"] == -32602 && after["result"]["isError"] == true {
                let text = before["error"]["message"].take();
                let result = json!({"isError":true,"content":[{"type":"text","text":text}]});
                before = json!({"jsonrpc":"2.0","id":before["id"],"result":result});
            }
            assert_eq!(strip(name, after), before, "{process} {name}");
        }
        assert_eq!(old.read(), new.read(), "{process}");
    }
    for process in [&["--sessions", "2", "--as", "m"][..], &["--sponsor", "pool"]] {
        let mut wire = Wire::open(&new, process, true);
        let said = wire.ask("tools/list", json!({"_meta":{(SLOT):0}}));
        listed.extend(said["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().into()));
    }
    let silent: Vec<_> = listed.difference(&answered).collect();
    assert!(silent.is_empty(), "never answered: {silent:?}");
}
