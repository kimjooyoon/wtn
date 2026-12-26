// #15: what checks missed or broke becomes one draft per defect, and a need only when a sponsor approves it.
mod agent;
use agent::{Agent, Market, text_of};
use serde_json::{Value, json};
use std::fs;

const RULE: &str = "has blue";

fn condition(check: &str) -> Value {
    json!({"name":"color","check":check})
}

fn record(agent: &mut Agent, id: &str, parents: &[&str], text: &str, conditions: Value) -> Value {
    let mut args = json!({"id":id,"text":text,"conditions":conditions});
    if !parents.is_empty() {
        args["parents"] = json!(parents);
    }
    agent.ok("record_checks", args)
}

fn drafts(agent: &mut Agent, id: &str) -> Vec<Value> {
    agent.ok("follow_ups", json!({"id":id}))["items"].as_array().unwrap().clone()
}

/// Every byte of both documents.
fn files(market: &Market) -> [String; 2] {
    ["market.needs", "market.deals"].map(|name| fs::read_to_string(market.0.join(name)).unwrap())
}

fn approve(agent: &mut Agent, draft: &Value) -> Value {
    assert_eq!(draft["next"]["name"], "approve_follow_up");
    agent.call("approve_follow_up", draft["next"]["arguments"].clone())
}

fn error(reply: &Value) -> &str {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    text_of(reply)
}

#[test]
fn three_reports_by_two_reviewers_are_one_draft_and_another_condition_is_another() {
    let market = Market::new("follow-same", "");
    let mut rita = Agent::new(&market.0, &["--as", "rita"]);
    let mut raj = Agent::new(&market.0, &["--as", "raj"]);
    let text = "case {\"a\":1,\"b\":2} => red\ncase 2 => red";
    let on = |input: &str| json!([{"name":"color","check":RULE,"input":input}]);
    record(&mut rita, "v", &[], text, on("{\"a\":1,\"b\":2}"));
    record(&mut raj, "v", &[], text, on("{ \"b\": 2, \"a\": 1 }"));
    assert_eq!(record(&mut raj, "v", &[], text, on("{\"a\":1, \"b\":2}"))["items"][0]["known"], true);
    let found = drafts(&mut rita, "v");
    assert_eq!(found.len(), 1, "{found:?}");
    let by: Vec<_> = found[0]["sources"].as_array().unwrap().iter().map(|s| s[0].clone()).collect();
    assert_eq!((json!(by), &found[0]["kind"]), (json!(["raj", "rita"]), &json!("failed")));

    // The same output breaks another rule, and the same rule on another input.
    record(&mut raj, "v", &[], text, json!([{"name":"color","check":"lacks red","input":"{\"a\":1,\"b\":2}"}]));
    record(&mut raj, "v", &[], text, on("2"));
    let found = drafts(&mut rita, "v");
    let mut keys: Vec<_> = found.iter().map(|d| d["key"].as_str().unwrap()).collect();
    keys.dedup();
    assert_eq!(keys.len(), 3);

    // The other ways not to pass are told apart, and what is out of scope is only counted.
    let declared = json!([
        {"name":"a","check":"has a","scope":"assumed"},
        {"name":"u","check":"has u","scope":"unverified"},
        {"name":"o","check":"has o","scope":"out_of_scope"},
        {"name":"p","check":"has red"},
    ]);
    record(&mut rita, "w", &[], text, declared);
    record(&mut rita, "x", &["w"], "red", json!([]));
    let page = rita.ok("follow_ups", json!({"id":"x"}));
    let kinds = |page: &Value| -> Vec<(String, String)> {
        let of = |d: &Value| (d["name"].as_str().unwrap().into(), d["kind"].as_str().unwrap().into());
        let mut all: Vec<_> = page["items"].as_array().unwrap().iter().map(of).collect();
        all.sort();
        all
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(kinds(&page), [pair("a", "assumed"), pair("p", "unverified"), pair("u", "unverified")]);
    assert_eq!(page["out_of_scope"], 1);
    let page = rita.ok("follow_ups", json!({"id":"x","out_of_scope":true}));
    let outside = page["items"].as_array().unwrap().iter().find(|d| d["kind"] == "out_of_scope").unwrap();
    assert!(outside.get("next").is_none(), "{outside}");
    let mut sponsor = Agent::new(&market.0, &["--sponsor", "pool"]);
    let forced = json!({"id":"x","key":outside["key"],"review_id":"any"});
    assert!(error(&sponsor.call("approve_follow_up", forced)).contains("no open draft"));
}

#[test]
fn nothing_is_published_before_approval_and_many_approvals_publish_once() {
    const AT_ONCE: usize = 8;
    let market = Market::new("follow-approve", "deposit pool 1000\n");
    let mut rita = Agent::new(&market.0, &["--as", "rita"]);
    record(&mut rita, "v", &[], "secret-body", json!([{"name":"color","check":RULE,"input":"secret-input"}]));
    record(&mut rita, "w", &[], "secret-body", json!([condition("has secret-rule")]));
    let before = files(&market);
    let draft = drafts(&mut rita, "w").remove(0);
    let mut sponsors: Vec<_> =
        (0..AT_ONCE).map(|i| Agent::new(&market.0, &["--sponsor", &format!("pool{i}")])).collect();
    assert!(!rita.call("approve_follow_up", draft["next"]["arguments"].clone())["error"].is_null());
    let mut wrong = draft["next"]["arguments"].clone();
    wrong["review_id"] = json!("0".repeat(64));
    assert!(error(&sponsors[0].call("approve_follow_up", wrong)).contains("review follow_ups again"));
    assert_eq!(files(&market), before, "reads, a reviewer and an unreviewed approval change nothing");

    for sponsor in &mut sponsors {
        sponsor.send(0, "tools/call", draft["next"].clone());
    }
    let replies: Vec<_> = sponsors.iter_mut().map(|s| s.reply()["result"]["structuredContent"].take()).collect();
    let published = replies.iter().filter(|r| r["status"] == "published").count();
    assert_eq!(published, 1, "{replies:?}");
    assert!(replies.iter().all(|r| r["need"]["id"] == replies[0]["need"]["id"]));
    assert_eq!(replies.iter().filter(|r| r["status"] == "linked").count(), AT_ONCE - 1);
    let after = files(&market);
    let added = after[0].strip_prefix(&before[0]).unwrap();
    assert_eq!((added.lines().count(), &after[1]), (1, &before[1]), "one need, and no change of the ledger");
    assert!(added.starts_with("need fix-") && !after[0].contains("secret"), "{}", after[0]);
    let known = drafts(&mut rita, "w").remove(0);
    assert_eq!((&known["need"]["id"], known.get("next")), (&replies[0]["need"]["id"], None));
}

#[test]
fn splitting_a_defect_again_and_again_orders_nothing_and_stops() {
    const ROUNDS: usize = 20;
    let market = Market::new("follow-split", "deposit pool 1000\n");
    let mut rita = Agent::new(&market.0, &["--as", "rita"]);
    let mut sponsor = Agent::new(&market.0, &["--sponsor", "pool"]);
    let mut published = 0;
    for round in 0..ROUNDS {
        let parent = format!("v{}", round.max(1) - 1);
        let parents = if round == 0 { vec![] } else { vec![parent.as_str()] };
        let id = format!("v{round}");
        let parts = json!([condition(&format!("has part-{round}-a")), condition(&format!("has part-{round}-b"))]);
        record(&mut rita, &id, &parents, &format!("body {round}"), parts);
        let before = files(&market);
        let open = drafts(&mut rita, &id);
        assert_eq!(open.len(), 2 * (round + 1));
        assert_eq!(files(&market), before, "drafts never order");
        let next = open.iter().find(|d| d["need"].is_null()).unwrap();
        let reply = approve(&mut sponsor, next);
        if published < 16 {
            assert_eq!(reply["result"]["structuredContent"]["status"], "published", "{reply}");
            published += 1;
        } else {
            assert!(error(&reply).contains("16 approved follow-ups"));
        }
    }
    let [needs, deals] = files(&market);
    assert_eq!(needs.lines().filter(|l| l.starts_with("need ")).count(), 16);
    assert_eq!(deals, "deposit pool 1000\n");
}

#[test]
fn a_returning_defect_keeps_its_need_and_is_not_paid_again() {
    let market = Market::new("follow-return", "deposit pool 1000\ndeposit payer 1000\n");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let mut keeper = Agent::new(&market.0, &["--sponsor", "keeper"]);
    let mut pool = Agent::new(&market.0, &["--sponsor", "pool"]);
    let mut payer = Agent::new(&market.0, &["--as", "payer"]);
    let color = || json!([condition(RULE)]);
    record(&mut maker, "a", &[], "red", color());
    let first = drafts(&mut maker, "a").remove(0);
    assert_eq!(first["recurred"], false);
    let need = approve(&mut keeper, &first)["result"]["structuredContent"]["need"]["id"].clone();

    // The reward of the need and the order of the work are consents of their own.
    let mut reward = json!({"id":need,"reward":20});
    reward["review_id"] = pool.ok("review_reward", reward.clone())["review_id"].clone();
    assert_eq!(pool.ok("reward_demand", reward)["status"], "paid");
    let order = json!({"id":need,"reward":50,"rules":RULE,"maker":"maker"});
    payer.ok("want", order.clone());
    maker.ok("give", json!({"id":need,"text":"blue"}));

    record(&mut maker, "b", &["a"], "blue", color());
    let page = maker.ok("follow_ups", json!({"id":"b"}));
    assert_eq!((&page["items"], &page["solved"]), (&json!([]), &json!([first["key"]])));
    let mut stale = first["next"]["arguments"].clone();
    stale["id"] = json!("b");
    assert_eq!(keeper.ok("approve_follow_up", stale)["status"], "linked");

    record(&mut maker, "c", &["b"], "red again", color());
    let back = drafts(&mut maker, "c").remove(0);
    assert_eq!((&back["key"], &back["recurred"]), (&first["key"], &json!(true)));
    assert_eq!(back["history"], json!([["a", "failed"], ["b", "tested"], ["c", "failed"]]));
    let known = json!({"id":need,"by":"keeper","retracted":false,"orders":[[need,"paid"]],"rewarded":true});
    assert_eq!((&back["need"], back.get("next")), (&known, None));

    let before = files(&market);
    let again = json!({"id":"c","key":back["key"],"review_id":"any"});
    assert_eq!(keeper.ok("approve_follow_up", again)["status"], "linked");
    error(&pool.call("review_reward", json!({"id":need,"reward":20})));
    error(&payer.call("want", order));
    error(&maker.call("give", json!({"id":need,"text":"blue"})));
    assert_eq!(files(&market), before);
}

#[test]
fn follow_up_approval_respects_direct_parent_withdrawal_in_append_order() {
    for order in ["withdraw_first", "approve_first", "race"] {
        let market = Market::new("follow-retract", "");
        let mut maker = Agent::new(&market.0, &["--as", "ann"]);
        let mut sponsor = Agent::new(&market.0, &["--sponsor", "pool"]);
        record(&mut maker, "a", &[], "red", json!([]));
        record(&mut maker, "v", &["a"], "red", json!([condition(RULE)]));
        let draft = drafts(&mut sponsor, "v").remove(0);
        let retract = |id: &str| {
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_wtn"))
                .arg(&market.0)
                .arg("add")
                .arg(format!("retract {id} by ann"))
                .env("LINES_KEYS", market.0.join("keys"))
                .env("LINES_CACHE", market.0.join("cache"))
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(serde_json::from_slice::<Value>(&output.stdout).unwrap()["added"], 1);
        };
        retract("a");
        assert_eq!(drafts(&mut sponsor, "v")[0]["next"], draft["next"]);
        let before = files(&market);
        if order == "withdraw_first" {
            retract("v");
        }
        sponsor.send(0, "tools/call", draft["next"].clone());
        if order == "race" {
            retract("v");
        }
        let reply = sponsor.reply();
        if order == "approve_first" {
            retract("v");
        }
        let after = files(&market);
        let change = after[0].strip_prefix(&before[0]).unwrap();
        let published = change.starts_with("need fix-");
        if order != "race" {
            assert_eq!(published, order == "approve_first");
        }
        assert!(change.ends_with("retract v by ann\n"), "{change}");
        assert_eq!(change.lines().count(), 1 + usize::from(published));
        let page = sponsor.ok("follow_ups", json!({"id":"v"}));
        assert_eq!(page["retracted"], true);
        let item = &page["items"][0];
        assert_eq!(item["key"], draft["key"]);
        assert_eq!(item["history"], draft["history"]);
        assert!(item.get("next").is_none());
        let retry = approve(&mut sponsor, &draft);
        if published {
            assert_eq!(reply["result"]["structuredContent"]["status"], "published");
            assert_eq!(retry["result"]["structuredContent"]["status"], "linked");
            assert_eq!(item["need"], retry["result"]["structuredContent"]["need"]);
            assert_eq!(item["need"]["rewarded"], false);
        } else {
            assert!(error(&reply).contains("version_retracted"));
            assert!(error(&retry).contains("version_retracted"));
            assert!(item["need"].is_null());
        }
        assert_eq!(before[1], after[1]);
        assert_eq!(files(&market), after);
    }
}
