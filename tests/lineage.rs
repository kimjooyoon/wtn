// #14: what was checked on each version of a deliverable, by whom and where, and what a replay says of it.
mod agent;
use agent::{Agent, Market, check, proof, text_of};
use serde_json::{Value, json};
use std::fs;

const RULE: &str = "has blue";
const OTHER: &str = "lacks red";

fn condition(name: &str, rules: &str) -> Value {
    json!({"name":name,"check":rules})
}

fn record(agent: &mut Agent, id: &str, parents: &[&str], text: &str, conditions: Value) -> Value {
    let mut args = json!({"id":id,"text":text,"conditions":conditions});
    if !parents.is_empty() {
        args["parents"] = json!(parents);
    }
    agent.ok("record_checks", args)
}

fn needs(market: &Market) -> String {
    fs::read_to_string(market.0.join("market.needs")).unwrap()
}

fn append(market: &Market, line: &str) {
    fs::write(market.0.join("market.needs"), format!("{}{line}\n", needs(market))).unwrap();
}

fn refused(agent: &mut Agent, name: &str, args: Value) -> String {
    let reply = agent.call(name, args);
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    text_of(&reply).into()
}

#[test]
fn a_regression_stays_visible_after_the_repair_and_branches_never_mix() {
    let market = Market::new("lineage-branches", "");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let both = || json!([condition("color", RULE), condition("clean", OTHER)]);
    record(&mut maker, "a", &[], "blue", both());
    record(&mut maker, "b", &["a"], "green", both());
    record(&mut maker, "c", &["b"], "blue again", both());
    record(&mut maker, "x", &["a"], "blue and red", both());
    record(&mut maker, "y", &["x"], "nothing checked", json!([]));

    let mut reader = Agent::new(&market.0, &[]);
    let mut of = |id: &str, rule: &str| {
        let page = reader.ok("version_lineage", json!({"id":id}));
        let found = page["conditions"].as_array().unwrap().iter().find(|c| c["check"] == proof(rule)).unwrap().clone();
        let full = reader.ok("version_lineage", json!({"id":id,"details":true}));
        assert_eq!(full["versions"][0]["body"], deals::hash(b"blue"));
        assert_eq!(full["conditions"][0]["history"][0]["records"][0]["by"], "maker");
        (page["versions"].clone(), found["history"].clone(), found)
    };
    let (ids, path, color) = of("c", RULE);
    assert_eq!(ids, json!(["a", "b", "c"]));
    assert_eq!(path, json!([["a", "tested"], ["b", "failed"], ["c", "tested"]]));
    assert_eq!((&color["final"], &color["passes"]), (&json!("tested"), &json!(true)));
    assert_eq!(color["regressions"], json!(["b"]));
    let (_, _, clean) = of("c", OTHER);
    assert_eq!((&clean["regressions"], &clean["passes"]), (&json!([]), &json!(true)), "x failed it on another branch");

    let (ids, path, color) = of("x", RULE);
    assert_eq!((ids, path), (json!(["a", "x"]), json!([["a", "tested"]])), "x changed nothing");
    assert_eq!(color["regressions"], json!([]), "b failed it on another branch");
    assert_eq!(of("x", OTHER).2["regressions"], json!(["x"]));
    // Without a check of its own, a version keeps a known failure and loses a pass.
    assert_eq!(of("y", RULE).2["final"], "unverified");
    assert_eq!(of("y", OTHER).2["final"], "failed");
}

#[test]
fn only_what_changed_is_checked_again_and_a_display_name_changes_no_key() {
    let market = Market::new("lineage-reuse", "");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let text = "case {\"a\":1} => blue\ncase 2 => blue";
    let base = json!({"name":"color","check":RULE,"input":"{\"a\":1}"});
    let key = record(&mut maker, "a", &[], text, json!([base]))["items"][0]["key"].clone();
    let before = needs(&market);
    let mut ask = |text: &str, change: &[(&str, &str)]| {
        let mut condition = base.clone();
        change.iter().for_each(|(field, value)| condition[*field] = json!(value));
        maker.ok("reuse_checks", json!({"id":"a","text":text,"conditions":[condition]}))["items"][0].take()
    };
    for change in [&[][..], &[("name", "shade")], &[("input", "{ \"a\": 1 }")]] {
        let item = ask(text, change);
        assert_eq!((&item["reuse"], &item["key"]), (&json!(true), &key), "{change:?}: {item}");
    }
    let body = format!("{text} ");
    for (text, change, part) in [
        (&*body, &[][..], "body"),
        (text, &[("input", "2")], "input"),
        (text, &[("check", OTHER)], "checker"),
        (text, &[("environment", "linux")], "environment"),
        (text, &[("policy", "proved")], "policy"),
    ] {
        let item = ask(text, change);
        assert_eq!((&item["reuse"], &item["changed"]), (&json!(false), &json!([part])), "{item}");
        assert_ne!(item["key"], key);
    }
    assert_eq!(needs(&market), before);
}

#[test]
fn two_signed_reviewers_reproduce_an_example_and_nothing_else_looks_like_success() {
    let market = Market::new("lineage-replay", "");
    let file = market.0.join("market.needs");
    let mut signed = lines::Store::<needs::Document>::with_keys(file.to_str().unwrap(), market.0.join("keys"));
    signed.key("rita").unwrap();
    let (key, _) = signed.key("raj").unwrap();
    signed.add(&key).unwrap();
    let agent = |who: &str| Agent::new(&market.0, &["--as", who]);
    let example = "case [] => []\ncase \"x\" => x";
    let conditions = json!([
        {"name":"empty","check":"has []","input":"[]"},
        {"name":"text","check":"lacks \"","input":"\"x\""},
    ]);
    let (mut rita, mut raj) = (agent("rita"), agent("raj"));
    let mine = record(&mut rita, "v", &[], example, conditions.clone());
    let theirs = record(&mut raj, "v", &[], example, conditions.clone());
    assert_eq!((&mine["new_version"], &theirs["new_version"]), (&json!(true), &json!(false)));

    let mut reader = Agent::new(&market.0, &[]);
    let ask = json!({"id":"v","text":example,"conditions":conditions});
    let page = reader.ok("replay_checks", ask.clone());
    assert_eq!((&page["reproduced"], &page["body"]), (&json!(true), &json!("same")), "{page}");
    for item in page["items"].as_array().unwrap() {
        let records = item["records"].as_array().unwrap();
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|r| r["compared"] == "same" && r["run"] == item["run"]), "{item}");
        assert_ne!(records[0]["by"], records[1]["by"]);
    }
    assert_eq!((&page["reviewer_keys"], &page["independent_operators"]), (&json!(2), &Value::Null));

    let mut results = |change: &dyn Fn(&mut Value)| {
        let mut args = ask.clone();
        change(&mut args);
        let page = reader.ok("replay_checks", args);
        let results: Vec<_> = page["items"].as_array().unwrap().iter().map(|i| i["result"].clone()).collect();
        (page["reproduced"].clone(), json!(results))
    };
    let failed = |results: [&str; 2]| (json!(false), json!(results));
    assert_eq!(results(&|a| a["text"] = json!("case [] => []")), failed(["tampered", "tampered"]));
    assert_eq!(results(&|a| _ = a.as_object_mut().unwrap().remove("text")), failed(["missing", "missing"]));
    assert_eq!(
        results(&|a| _ = a["conditions"].as_array_mut().unwrap().pop()),
        failed(["reproduced", "missing"]),
        "a recorded condition left out"
    );
    assert_eq!(results(&|a| a["conditions"][1]["environment"] = json!("linux")), failed(["reproduced", "unsupported"]));
    assert_eq!(results(&|a| a["conditions"] = json!([])), failed(["missing", "missing"]));

    // A signed record that says something else than the run.
    let line = needs(&market);
    let line = line.lines().find(|l| l.starts_with("evidence") && l.contains("by raj") && l.contains("name=empty"));
    let text = line.unwrap().split('"').nth(1).unwrap().replace("scope=tested", "scope=failed");
    signed.add(&format!("evidence forged by raj about v level=executed \"{text}\"")).unwrap();
    assert_eq!(results(&|_| ()), failed(["differs", "reproduced"]));
    let page = raj.ok("version_lineage", json!({"id":"v"}));
    assert!(page["conditions"].as_array().unwrap().iter().any(|c| c["final"] == "conflict" && c["passes"] == false));
}

#[test]
#[ignore = "a measurement"]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn the_price_of_a_long_lineage() {
    const VERSIONS: usize = 256;
    let conditions: Value = (0..8).map(|i| condition(&format!("c{i}"), &format!("lacks {i}x"))).collect();
    let market = Market::new("lineage-price", "");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    for i in 0..VERSIONS {
        let parent = format!("v{}", i.max(1) - 1);
        let parents = if i == 0 { vec![] } else { vec![parent.as_str()] };
        record(&mut maker, &format!("v{i}"), &parents, &format!("{}x", i % 16), conditions.clone());
    }
    println!("measured lineage.document {} bytes/record", needs(&market).len() / (VERSIONS * 9));
    let ask = json!({"id":format!("v{}", VERSIONS - 1)});
    let page = maker.ok("version_lineage", ask.clone());
    assert_eq!(page["versions"].as_array().unwrap().len(), VERSIONS);
    println!("measured lineage.answer {} bytes", page.to_string().len());
    let full = maker.ok("version_lineage", json!({"id":ask["id"],"details":true}));
    println!("measured lineage.details {} bytes", full.to_string().len());
    drop(maker);
    let cpu = |calls: usize| {
        let mut agent = Agent::new(&market.0, &[]);
        (0..calls).for_each(|_| assert_eq!(agent.ok("version_lineage", ask.clone()), page));
        agent.finish().1
    };
    println!("measured lineage.cpu {:.2} ms/call", (cpu(21) - cpu(1)) / 20.0);
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let over = json!({"id":"over","text":"x","parents":[format!("v{}", VERSIONS - 1)],"conditions":[]});
    maker.ok("record_checks", over);
    assert!(refused(&mut maker, "version_lineage", json!({"id":"over"})).contains("more than 256"));
}

#[test]
fn programs_and_foreign_runs_stay_unverified_or_declared_and_parents_are_exact() {
    // Accepts everything, if it ran.
    let program = b"\0asm\x01\0\0\0\x01\x07\x01\x60\x02\x7f\x7f\x01\x7f\x03\x02\x01\0\x05\x03\x01\0\x01\
        \x07\x12\x02\x06memory\x02\0\x05check\0\0\x0a\x06\x01\x04\0\x41\x01\x0b";
    let hash = format!("check-{}", deals::hash(program));
    let evidence = "e".repeat(64);
    let market = Market::new("lineage-scopes", &format!("{}check {}\n", check(RULE), lines::to_hex(program)));
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let scopes = |page: &Value| -> Value {
        page["items"].as_array().unwrap().iter().map(|i| json!([i["scope"], i["passes"], i["not_run"]])).collect()
    };
    let page = record(
        &mut maker,
        "a",
        &[],
        "blue",
        json!([
            condition("known", &proof(RULE)),
            condition("absent", &proof("has nothing")),
            condition("program", &hash),
            {"name":"strict","check":"has b","policy":"proved"},
            {"name":"assumed","check":"has c","scope":"assumed"},
            {"name":"outside","check":"has d","scope":"out_of_scope"},
            {"name":"no-case","check":"has e","input":"1"},
            {"name":"elsewhere","check":"has f","environment":"linux","scope":"proved","evidence":evidence},
            {"name":"not-run","check":"has g","environment":"linux"},
        ]),
    );
    assert_eq!(
        scopes(&page),
        json!([
            ["tested", true, null],
            ["unverified", false, "missing"],
            ["unverified", false, "unsupported"],
            ["tested", false, null],
            ["assumed", false, null],
            ["out_of_scope", false, null],
            ["unverified", false, "missing"],
            ["proved", true, null],
            ["unverified", false, "unsupported"],
        ])
    );
    let size = needs(&market).len();
    let again = json!({"id":"a","text":"blue","conditions":[condition("renamed", RULE)]});
    assert_eq!(maker.ok("record_checks", again)["items"][0]["known"], true);
    for (args, why) in [
        (json!({"id":"b","text":"x","parents":["b"],"conditions":[]}), "isn't a recorded version"),
        (json!({"id":"b","text":"x","parents":["missing"],"conditions":[]}), "isn't a recorded version"),
        (json!({"id":"a","text":"other","conditions":[]}), "another body"),
        (json!({"id":"a","text":"blue","parents":["a"],"conditions":[]}), "other parents"),
        (json!({"id":"b","conditions":[]}), "send the text"),
        (json!({"id":"b","text":"x","conditions":[{"name":"n","check":RULE,"scope":"proved"}]}), "another environment"),
        (json!({"id":"b","text":"x","conditions":[condition("n", RULE), condition("m", RULE)]}), "twice"),
        (json!({"id":"b","text":"x","conditions":[condition("n", "check-abc")]}), "isn't a rule"),
    ] {
        let said = refused(&mut maker, "record_checks", args);
        assert!(said.contains(why), "{said}");
    }
    assert_eq!(needs(&market).len(), size, "what is refused or known writes nothing");
    append(&market, "evidence odd by eve about a level=executed \"wtn-check name=x scope=proved\"");
    assert_eq!(maker.ok("version_lineage", json!({"id":"a"}))["unread"], 1);
}

#[test]
fn replay_separates_requested_policy_from_history_and_direct_retraction() {
    let market = Market::new("lineage-policy", "");
    let mut ann = Agent::new(&market.0, &["--as", "ann"]);
    let mut raj = Agent::new(&market.0, &["--as", "raj"]);
    let text = "case 1 => blue";
    let strict = json!({"name":"tone","input":"1","check":RULE,"policy":"proved"});
    let mut lab = strict.clone();
    lab["environment"] = json!("lab");
    lab["scope"] = json!("proved");
    lab["evidence"] = json!(deals::hash(b"synthetic-declaration-only"));
    assert_eq!(record(&mut ann, "v1", &[], text, json!([strict]))["items"][0]["passes"], false);
    record(&mut raj, "v1", &[], text, json!([lab]));
    record(&mut ann, "v2", &["v1"], text, json!([strict]));
    lab["scope"] = json!("failed");
    record(&mut raj, "v2", &[], text, json!([lab]));
    let mut read = Agent::new(&market.0, &[]);
    let args = json!({"id":"v1","text":text,"conditions":[strict]});
    let files = || (needs(&market), fs::read(market.0.join("market.deals")).unwrap());
    let before = files();
    let page = read.ok("replay_checks", args.clone());
    let item = &page["items"][0];
    assert_eq!(page["reproduced"], true);
    assert_eq!(page["retracted"], false);
    assert_eq!(item["records"][0]["compared"], "same");
    assert_eq!(item["records"][1]["compared"], "unsupported");
    assert_eq!(item["scope"], "tested");
    assert_eq!(item["policy"], "proved");
    assert_eq!(item["local_passes"], false);
    assert_eq!(read.ok("reuse_checks", args.clone())["items"][0]["reuse"], true);
    assert_eq!(read.ok("version_lineage", json!({"id":"v1"}))["conditions"][0]["passes"], true);
    for (id, policy, passes) in
        [("v1", "tested", true), ("v1", "assumed", true), ("v2", "proved", false), ("v2", "tested", true)]
    {
        let ask =
            json!({"id":id,"text":text,"conditions":[{"name":"renamed","input":" 1 ","check":RULE,"policy":policy}]});
        let p = read.ok("replay_checks", ask);
        assert_eq!(p["items"][0]["policy"], policy);
        assert_eq!(p["items"][0]["local_passes"], passes);
        assert!(p.get("passes").is_none());
    }
    assert_eq!(read.ok("version_lineage", json!({"id":"v2"}))["conditions"][0]["final"], "conflict");
    assert_eq!(files(), before);
    append(&market, "retract v1 by ann");
    let before = files();
    let mut after = read.ok("replay_checks", args);
    assert_eq!(after["retracted"], true);
    after["retracted"] = json!(false);
    assert_eq!(after, page);
    let child = read.ok("replay_checks", json!({"id":"v2","text":text,"conditions":[strict]}));
    assert_eq!(child["retracted"], false);
    assert_eq!(child["items"][0]["local_passes"], false);
    assert_eq!(files(), before);
    let mut next = json!({"id":"v3","parents":["v1"],"text":text,"conditions":[]});
    assert!(refused(&mut ann, "record_checks", next.clone()).contains("v1 was retracted"));
    next["parents"] = json!(["v2"]);
    assert_eq!(ann.ok("record_checks", next)["new_version"], true);
}

#[test]
fn replay_reports_only_the_scope_of_a_fresh_local_run() {
    let market = Market::new("lineage-local", "");
    let mut ann = Agent::new(&market.0, &["--as", "ann"]);
    let good = condition("tone", RULE);
    let bad = condition("missing", "has red");
    let text = "blue";
    record(&mut ann, "v", &[], text, json!([good, bad]));
    record(&mut ann, "empty", &[], text, json!([]));
    let before = needs(&market);
    let mut reader = Agent::new(&market.0, &["--sessions", "3"]);
    let mut replay = |args: Value| {
        let reply = reader.on(1, "replay_checks", args);
        let p = &reply["result"]["structuredContent"];
        assert_eq!(p["retracted"], false, "{reply}");
        let mut values = vec![];
        for item in p["items"].as_array().unwrap() {
            assert!(item.get("local_passes").is_some());
            values.push(json!([item["result"], item["policy"], item["local_passes"]]));
        }
        json!([p["reproduced"], values])
    };
    let args = json!({"id":"v","text":text,"conditions":[good,bad]});
    assert_eq!(replay(args.clone()), json!([true, [["reproduced", "tested", true], ["reproduced", "tested", false]]]));
    for policy in ["tested", "assumed", "proved"] {
        let mut request = args.clone();
        request["conditions"][0]["policy"] = json!(policy);
        request["conditions"][1]["policy"] = json!(policy);
        assert_eq!(
            replay(request),
            json!([true, [["reproduced", policy, policy != "proved"], ["reproduced", policy, false]]])
        );
    }
    for (field, why) in [(None, "missing"), (Some("changed"), "tampered")] {
        let mut request = args.clone();
        if let Some(body) = field {
            request["text"] = json!(body);
        } else {
            request.as_object_mut().unwrap().remove("text");
        }
        assert_eq!(replay(request), json!([false, [[why, "tested", null], [why, "tested", null]]]));
    }
    let mut foreign = good.clone();
    foreign["environment"] = json!("lab");
    assert_eq!(
        replay(json!({"id":"v","text":text,"conditions":[foreign]})),
        json!([false, [["unsupported", "tested", null], ["missing", null, null]]])
    );
    let fresh = json!({"id":"empty","text":text,"conditions":[good,bad]});
    assert_eq!(replay(fresh), json!([false, [["unrecorded", "tested", true], ["unrecorded", "tested", false]]]));
    assert_eq!(replay(json!({"id":"empty","text":text,"conditions":[]})), json!([false, []]));
    assert_eq!(
        replay(json!({"id":"v","text":text,"conditions":[]})),
        json!([false, [["missing", null, null], ["missing", null, null]]])
    );
    assert_eq!(needs(&market), before);
}
