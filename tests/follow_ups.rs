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

fn publish(sponsor: &mut Agent, draft: &Value) -> Value {
    let receipt = sponsor.ok("approve_follow_up", draft["next"]["arguments"].clone());
    assert_eq!(receipt["status"], "published");
    receipt["need"].clone()
}

#[test]
fn merged_paid_failure_survives_rotation_repair_and_recurrence() {
    let market = Market::new("follow-rotate", "deposit pool 1000\ndeposit payer 1000\n");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let mut second = Agent::new(&market.0, &["--as", "second"]);
    let mut keeper = Agent::new(&market.0, &["--sponsor", "keeper"]);
    let mut pool = Agent::new(&market.0, &["--sponsor", "pool"]);
    let mut payer = Agent::new(&market.0, &["--as", "payer"]);
    let color = || json!([condition(RULE)]);
    let roots: Vec<_> = (0..16).map(|i| format!("r{i}")).collect();
    record(&mut maker, "r0", &[], "red", color());
    record(&mut second, "r0", &[], "red", color());
    for root in &roots[1..] {
        record(&mut maker, root, &[], "red", json!([]));
    }
    let first = drafts(&mut maker, "r0").remove(0);
    let need = publish(&mut keeper, &first)["id"].clone();
    let mut reward = json!({"id":need,"reward":20});
    reward["review_id"] = pool.ok("review_reward", reward.clone())["review_id"].clone();
    assert_eq!(pool.ok("reward_demand", reward)["status"], "paid");
    payer.ok("want", json!({"id":need,"reward":50,"rules":RULE,"maker":"maker"}));
    maker.ok("give", json!({"id":need,"text":"blue"}));
    let paid = drafts(&mut maker, "r0").remove(0);
    assert_eq!(paid["need"]["orders"], json!([[need, "paid"]]));
    assert_eq!(paid["need"]["rewarded"], true);
    let mut rows = Vec::new();
    for n in [2, 4, 8, 16] {
        let mut parents: Vec<_> = roots[..n].iter().map(String::as_str).collect();
        for i in 0..n {
            let id = format!("m{n}-{i}");
            record(&mut maker, &id, &parents, "red", json!([]));
            let before = files(&market);
            let params = json!({"name":"follow_ups","arguments":{"id":id},"_meta":{"io.github.kimjooyoon/session":0}});
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params});
            let reply = maker.call("follow_ups", json!({"id":id}));
            assert_eq!(reply["result"]["structuredContent"]["items"], json!([paid]), "{id}");
            let mut saved = first["next"]["arguments"].clone();
            saved["id"] = json!(id);
            assert_eq!(keeper.ok("approve_follow_up", saved)["need"], paid["need"]);
            assert_eq!(files(&market), before);
            rows.push([
                n,
                i,
                request.to_string().len() + 1,
                reply.to_string().len() + 1,
                before[0].len(),
                before[1].len(),
            ]);
            parents.rotate_left(1);
        }
    }
    println!("{}", json!({"columns":["parents","rotation","request_B","reply_B","needs_B","deals_B"],"rows":rows}));
    record(&mut maker, "nested", &["r1", "m2-1", "m16-9"], "red", json!([]));
    assert_eq!(drafts(&mut maker, "nested"), std::slice::from_ref(&paid));
    record(&mut maker, "fixed", &["r2", "nested"], "blue", color());
    let repaired = maker.ok("follow_ups", json!({"id":"fixed"}));
    assert_eq!(repaired["solved"], json!([paid["key"]]));
    record(&mut maker, "again", &["r3", "fixed"], "red", color());
    let back = drafts(&mut maker, "again").remove(0);
    assert_eq!(back["recurred"], true);
    assert_eq!(back["need"], paid["need"]);
    assert!(back.get("next").is_none());
}

#[test]
fn merged_inputs_keep_separate_needs_and_saved_approvals_converge() {
    let market = Market::new("follow-sources", "");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let mut keeper = Agent::new(&market.0, &["--sponsor", "keeper"]);
    let mut other = Agent::new(&market.0, &["--sponsor", "other"]);
    let text = "case 1 => red\ncase 2 => red";
    for id in ["one", "two"] {
        let input = if id == "one" { "1" } else { "2" };
        record(&mut maker, id, &[], text, json!([{"name":"tone","check":RULE,"input":input}]));
    }
    record(&mut maker, "v", &["two", "one"], text, json!([]));
    let one = drafts(&mut maker, "one").remove(0);
    let two = drafts(&mut maker, "two").remove(0);
    let old = drafts(&mut maker, "v");
    let find = |d: &Value| old.iter().find(|x| x["input"] == d["input"]).unwrap().clone();
    let saved = find(&one);
    let published = publish(&mut keeper, &one);
    let before = files(&market);
    assert_eq!(keeper.ok("approve_follow_up", saved["next"]["arguments"].clone())["need"], published);
    assert_eq!(files(&market), before);
    keeper.send(0, "tools/call", two["next"].clone());
    other.send(0, "tools/call", find(&two)["next"].clone());
    let mut statuses = [keeper.reply(), other.reply()]
        .map(|r| r["result"]["structuredContent"]["status"].as_str().unwrap().to_owned());
    statuses.sort();
    assert_eq!(statuses, ["linked", "published"]);
    let after = files(&market);
    assert_eq!(after[0].strip_prefix(&before[0]).unwrap().lines().count(), 1);
    assert_eq!(after[1], before[1]);
    let open = drafts(&mut maker, "v");
    assert_eq!(open.len(), 2);
    assert_ne!(open[0]["need"]["id"], open[1]["need"]["id"]);
    assert!(open.iter().all(|d| d["need"].is_object() && d.get("next").is_none()));
    assert_eq!(files(&market), after);
}

fn old_key(root: &str, draft: &Value) -> String {
    let check = draft["check"].as_str().unwrap();
    let input = draft["input"].as_str().unwrap();
    deals::hash(format!("wtn-follow-up-v1 {root} {check} {input}").as_bytes())
}

fn old_preview(id: &str, key: &str, draft: &Value) -> Value {
    let review = deals::hash(json!([id, key, draft["kind"], draft["sources"]]).to_string().as_bytes());
    json!({"id":id,"key":key,"review_id":review})
}

fn append_need(market: &Market, line: &str) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().append(true).open(market.0.join("market.needs")).unwrap();
    writeln!(file, "{line}").unwrap();
}

#[test]
fn legacy_merge_receipts_require_their_source_and_cannot_create_a_second_need() {
    let market = Market::new("follow-legacy", "");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let mut keeper = Agent::new(&market.0, &["--sponsor", "keeper"]);
    record(&mut maker, "a", &[], "red", json!([condition(RULE)]));
    record(&mut maker, "b", &[], "red", json!([]));
    record(&mut maker, "v", &["b", "a"], "red", json!([]));
    let preview = drafts(&mut maker, "v").remove(0);
    assert_eq!(preview["key"], old_key("a", &preview));
    let old = old_key("b", &preview);
    let prior = old_preview("v", &old, &preview);
    let before = files(&market);
    assert!(error(&keeper.call("approve_follow_up", prior.clone())).contains("review follow_ups"));
    assert_eq!(files(&market), before);
    append_need(
        &market,
        &format!(
            "need fix-{old} by keeper from v wants pass-{old} \"Follow-up {old}: record a next version of v that passes this condition, see follow_ups\""
        ),
    );
    record(&mut maker, "x", &["a", "v"], "red", json!([]));
    let before = files(&market);
    for version in ["v", "x"] {
        let known = drafts(&mut maker, version).remove(0);
        assert_eq!(known["key"], old);
        assert_eq!(known["need"]["id"], format!("fix-{old}"));
        assert!(known.get("next").is_none());
    }
    assert_eq!(keeper.ok("approve_follow_up", prior)["status"], "linked");
    assert!(error(&approve(&mut keeper, &preview)).contains("review follow_ups"));
    assert_eq!(files(&market), before);
    let original = drafts(&mut maker, "a").remove(0);
    assert_eq!(original["key"], preview["key"]);
    assert!(original["need"].is_null());
}

#[test]
fn independent_roots_expose_all_candidates_without_a_new_approval() {
    let market = Market::new("follow-ambiguous", "deposit pool 1000\n");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let mut keeper = Agent::new(&market.0, &["--sponsor", "keeper"]);
    let mut pool = Agent::new(&market.0, &["--sponsor", "pool"]);
    record(&mut maker, "a", &[], "red", json!([condition(RULE)]));
    record(&mut maker, "b", &[], "red", json!([]));
    record(&mut maker, "v", &["a", "b"], "red", json!([]));
    let preview = drafts(&mut maker, "v").remove(0);
    record(&mut maker, "b", &[], "red", json!([condition(RULE)]));
    record(&mut maker, "w", &["b", "a"], "red", json!([]));
    let before = files(&market);
    assert!(error(&approve(&mut keeper, &preview)).contains("review follow_ups"));
    assert_eq!(files(&market), before);
    let mut ids = Vec::new();
    for id in ["a", "b"] {
        let first = drafts(&mut maker, id).remove(0);
        let need = publish(&mut keeper, &first)["id"].clone();
        let mut reward = json!({"id":need,"reward":20});
        reward["review_id"] = pool.ok("review_reward", reward.clone())["review_id"].clone();
        assert_eq!(pool.ok("reward_demand", reward)["status"], "paid");
        ids.push(need.as_str().unwrap().to_owned());
    }
    ids.sort();
    let before = files(&market);
    let merged = drafts(&mut maker, "v").remove(0);
    assert_eq!(drafts(&mut maker, "w"), std::slice::from_ref(&merged));
    assert_eq!(merged["resolution"], "ambiguous");
    assert!(merged["key"].is_null() && merged["need"].is_null() && merged.get("next").is_none());
    let candidates = merged["candidates"].as_array().unwrap();
    assert_eq!(candidates.iter().map(|c| c["need"]["id"].as_str().unwrap()).collect::<Vec<_>>(), ids);
    assert!(candidates.iter().all(|c| c["need"]["rewarded"] == true));
    assert!(error(&approve(&mut keeper, &preview)).contains("review follow_ups"));
    assert_eq!(files(&market), before);
}

#[test]
fn a_new_condition_at_a_merge_uses_the_merge_and_unread_records_block_approval() {
    let market = Market::new("follow-missing", "");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let mut keeper = Agent::new(&market.0, &["--sponsor", "keeper"]);
    for id in ["a", "b"] {
        record(&mut maker, id, &[], "red", json!([]));
    }
    record(&mut maker, "v", &["b", "a"], "red", json!([condition(RULE)]));
    let first = drafts(&mut maker, "v").remove(0);
    assert_eq!(first["key"], old_key("v", &first));
    record(&mut maker, "x", &["a", "v"], "red", json!([]));
    assert_eq!(drafts(&mut maker, "x")[0]["key"], first["key"]);
    append_need(&market, "evidence odd by eve about a level=executed \"wtn-check name=x scope=proved\"");
    let before = files(&market);
    let unresolved = maker.ok("follow_ups", json!({"id":"v"}));
    assert_eq!(unresolved["unread"], 1);
    assert_eq!(unresolved["items"][0]["resolution"], "incomplete");
    assert!(unresolved["items"][0].get("next").is_none());
    assert!(error(&approve(&mut keeper, &first)).contains("incomplete evidence"));
    assert_eq!(files(&market), before);
}

#[test]
fn late_ancestor_reports_keep_a_merge_receipt_and_exclude_sibling_contracts() {
    let market = Market::new("follow-late", "");
    let mut maker = Agent::new(&market.0, &["--as", "maker"]);
    let mut keeper = Agent::new(&market.0, &["--sponsor", "keeper"]);
    let blue = || json!([condition(RULE)]);
    let green = || json!([condition("has green")]);
    record(&mut maker, "a", &[], "red", blue());
    record(&mut maker, "b", &[], "red", json!([]));
    record(&mut maker, "other", &["b"], "red", blue());
    let sibling = drafts(&mut maker, "other").remove(0);
    publish(&mut keeper, &sibling);
    record(&mut maker, "v", &["b", "a"], "red", green());
    record(&mut maker, "x", &["a", "v"], "red", json!([]));
    let first = drafts(&mut maker, "x");
    assert_eq!(first.len(), 2);
    let from_a = first.iter().find(|d| d["check"] == sibling["check"]).unwrap();
    assert_eq!(from_a["key"], old_key("a", from_a));
    assert!(from_a["need"].is_null());
    let foreign = old_preview("x", sibling["key"].as_str().unwrap(), from_a);
    assert!(error(&keeper.call("approve_follow_up", foreign)).contains("review follow_ups"));
    let from_merge = first.iter().find(|d| d["check"] != sibling["check"]).unwrap();
    let issued = publish(&mut keeper, from_merge);
    let earlier = publish(&mut keeper, from_a);
    record(&mut maker, "a", &[], "red", green());
    let before = files(&market);
    let merged = drafts(&mut maker, "x");
    assert_eq!(merged.len(), 2);
    assert!(merged.iter().any(|d| d["need"] == issued && d["key"] == from_merge["key"]));
    assert!(merged.iter().any(|d| d["need"] == earlier && d["key"] == from_a["key"]));
    assert!(merged.iter().all(|d| d.get("next").is_none()));
    assert_eq!(files(&market), before);
}
