// What one request may cost the only thread of a server, and what may enter a ledger to be judged again by every replay.
mod agent;
use agent::{Agent, Market, check, proof, text_of};
use serde_json::{Value, json};
use std::fs;

// A module that accepts everything. Its bytes are a text too, and end in a section without white space to trim.
const PROGRAM: &str = "\0asm\x01\0\0\0\x01\x07\x01\x60\x02\x7f\x7f\x01\x7f\x03\x02\x01\0\x05\x03\x01\0\x01\
    \x07\x12\x02\x06memory\x02\0\x05check\0\0\x0a\x06\x01\x04\0\x41\x01\x0b\0\x04\x03end";

/// About 4 KiB of rules, which hold for `text(i)` alone.
fn rules(i: usize) -> String {
    format!("{}ends z{i}", "has a;".repeat(680))
}

/// 4096 bytes.
fn text(i: usize) -> String {
    let end = format!("z{i}");
    "a".repeat(4096 - end.len()) + &end
}

#[test]
fn a_request_that_asks_too_much_to_be_judged_says_so_and_a_smaller_one_is_answered() {
    let market = Market::new(
        "bounds-drafts",
        &format!("deposit p 100\n{}offer o p 20 {}\n", check(&rules(3)), proof(&rules(3))),
    );
    let mut agent = Agent::new(&market.0, &["--as", "m"]);
    let plans = |count: usize| {
        let plan = |i| json!({"ids":{"proof":proof(&rules(3)),"scope":"both"},"cost":1,"text":text(i + 1000)});
        let mut plans: Vec<_> = (0..count).map(plan).collect();
        plans[count / 2]["text"] = json!(text(3));
        json!({"who":"m","plans":plans})
    };
    let refused = agent.call("draft_plans", plans(128));
    assert!(text_of(&refused).starts_with("too_much_to_judge: nothing was changed."), "{refused}");
    // The work of a request is its own: what one was refused takes nothing from the next.
    for _ in 0..2 {
        let page = agent.ok("draft_plans", plans(64));
        assert_eq!(page["items"].as_array().unwrap().len(), 64, "{page}");
        assert!(page.to_string().contains("[\"o\"]"), "{page}");
    }
}

#[test]
fn matching_goes_on_in_pages_where_the_work_of_a_request_ends() {
    let mut lines = "deposit p 1000\n".to_string();
    for i in 0..6 {
        lines += &format!("{}offer o{i} p 20 {}\n", check(&rules(i)), proof(&rules(i)));
    }
    let market = Market::new("bounds-pages", &lines);
    let mut agent = Agent::new(&market.0, &["--as", "m"]);
    // All orders but the last can be met, by the last texts.
    let texts: Vec<_> = (0..64).map(|i| text(if i < 59 { i + 1000 } else { i - 59 })).collect();
    let (mut found, mut pages, mut args) = (vec![], 0, json!({"who":"m","text":texts}));
    loop {
        let page = agent.ok("match_work", args.clone());
        found.extend(
            page["items"].as_array().unwrap().iter().map(|item| (item["id"].clone(), item["text_index"].clone())),
        );
        pages += 1;
        if page["next_cursor"].is_null() {
            break;
        }
        assert!(page["scanned"].as_u64() > Some(0) && pages < 10, "{page}");
        args["cursor"] = page["next_cursor"].clone();
    }
    assert_eq!(found, (0..5).map(|i| (json!(format!("o{i}")), json!(59 + i))).collect::<Vec<_>>());
    assert_eq!(pages, 6, "each order is most of what one request may ask");
    // One order on all of these texts is more than that, and to ask again would not help.
    let texts: Vec<_> = (0..128).map(|i| text(i + 1000)).collect();
    let refused = agent.call("match_work", json!({"who":"m","text":texts}));
    assert!(text_of(&refused).starts_with("too_much_to_judge: "), "{refused}");
}

#[test]
fn orders_take_rules_in_words_and_no_program() {
    let market = Market::new("bounds-program", "deposit p 1000\n");
    let before = fs::read(market.0.join("market.deals")).unwrap();
    let mut agent = Agent::new(&market.0, &["--as", "p"]);
    for (tool, args) in [
        ("want", json!({"id":"o","reward":2,"rules":PROGRAM})),
        ("want", json!({"id":"o","reward":2,"rules":PROGRAM,"maker":"m"})),
        ("want_many", json!({"ids":["o"],"reward":2,"rules":PROGRAM})),
    ] {
        let said = agent.call(tool, args);
        assert_eq!((&said["result"]["isError"], text_of(&said)), (&json!(true), "rules are one line"), "{tool}");
    }
    assert_eq!(fs::read(market.0.join("market.deals")).unwrap(), before);
    agent.ok("want", json!({"id":"o","reward":2,"rules":"has a"}));
    assert_eq!(agent.ok("phases", json!({"ids":["o"]}))["phases"], json!(["offered"]));

    // A program that is in a ledger already is judged as it was, by a server that starts from the file alone.
    let hash = proof(PROGRAM);
    market.append(&format!("{}offer old p 2 {hash}\nprove old m {}\noffer next p 2 {hash}\n", check(PROGRAM), "78"));
    let mut maker = Agent::new(&market.0, &["--as", "m"]);
    let phases = |agent: &mut Agent| -> Value { agent.ok("phases", json!({"ids":["old","next"]}))["phases"].take() };
    assert_eq!(phases(&mut maker), json!(["paid", "offered"]));
    assert_eq!(maker.ok("preview", json!({"id":"next","text":"y","who":"m"}))["matches"], true);
    maker.ok("give", json!({"id":"next","text":"y"}));
    assert_eq!(phases(&mut maker), json!(["paid", "paid"]));
}
