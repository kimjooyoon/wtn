mod agent;
use agent::{Agent, Market, check, proof, text_of};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

/// Walks every claim of the fixed ledger: no index, no history.
fn walked(ledger: &deals::Ledger, who: &str, cost: i64) -> BTreeMap<String, Value> {
    #[derive(Default)]
    struct Sums {
        gross: u64,
        fee: u64,
        earned: i64,
        assigned: [i64; 2],
        payers: BTreeMap<String, i64>,
    }
    let mut groups = BTreeMap::<String, Sums>::new();
    for c in ledger.claims().into_values() {
        let mine = c.by.is_empty() || c.by == who;
        if c.phase != deals::Phase::Offered || c.payer == who || !mine || ledger.rules(&c.proof).is_none() {
            continue;
        }
        let g = groups.entry(c.proof.to_string()).or_default();
        let (fee, paid) = c.reward.split_fee();
        g.gross += c.amount;
        g.fee += fee.sum();
        g.earned += paid.earned as i64;
        if !c.by.is_empty() {
            g.assigned[0] += 1;
            g.assigned[1] += paid.earned as i64;
        }
        *g.payers.entry(c.payer.to_string()).or_default() += paid.earned as i64;
    }
    let row = |g: &Sums| {
        json!({"gross":g.gross,"fee":g.fee,"earned":g.earned,"margin":g.earned-cost,"assigned":g.assigned[0],
            "assigned_margin":g.assigned[1]-cost,"payers":g.payers.len(),
            "paying_accounts":g.payers.values().filter(|&&v| v > 0).count(),
            "margin_without_largest_payer":g.earned-g.payers.values().max().unwrap()-cost})
    };
    groups.iter().map(|(proof, g)| (proof.clone(), row(g))).collect()
}

fn agrees(page: &Value, expected: &BTreeMap<String, Value>) {
    assert_eq!(page["groups"], expected.len());
    let mut order: Vec<_> = expected
        .iter()
        .map(|(p, g)| (-g["assigned_margin"].as_i64().unwrap(), -g["margin"].as_i64().unwrap(), p.as_str()))
        .collect();
    order.sort();
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), order.len().min(50));
    for (item, (.., proof)) in items.iter().zip(order) {
        assert_eq!(item["proof"], proof);
        for (key, value) in expected[proof].as_object().unwrap() {
            assert_eq!(&item[key], value, "{proof} {key}");
        }
    }
}

fn mixed(count: usize) -> String {
    let mut data = String::from("deposit m 100000\ngrant gift 30000\ndeposit gift 100\n");
    for p in 0..7 {
        data += &format!("deposit p{p} 1000000\n");
    }
    for g in 0..5 {
        data += &check(&format!("has g{g}"));
    }
    for i in 0..count {
        let payer = match i % 11 {
            9 => "m".into(),
            10 => "gift".into(),
            p => format!("p{}", p % 7),
        };
        let maker = if payer == "m" { "" } else { ["", "m ", "n "][i / 5 % 3] };
        data += &format!("offer j{i} {payer} {} {maker}{}\n", 2 + i * 13 % 97, proof(&format!("has g{}", i % 5)));
    }
    data
}

#[test]
fn demand_equals_a_walk_of_the_whole_ledger_around_every_page_size() {
    for count in [0, 1, 255, 256, 257, 513] {
        let market = Market::new(&format!("walk{count}"), &mixed(count));
        let ledger = market.ledger();
        for who in ["m", "n", "nobody"] {
            let page = market.once("demand", json!({"who":who,"cost":12,"limit":50}));
            agrees(&page, &walked(&ledger, who, 12));
        }
    }
}

#[test]
fn one_payer_on_three_pages_is_left_out_once_and_same_day_changes_count() {
    let rule = proof("has x");
    let mut data = check("has x") + "deposit big 100000\n";
    for i in 0..600 {
        let payer = if i % 200 < 60 { "big".into() } else { format!("s{}", i % 5) };
        data += &format!("deposit {payer} 100\noffer j{i} {payer} 20 {rule}\n");
    }
    let market = Market::new("pages", &data);
    let mut agent = Agent::new(&market.0, &[]);
    let page = agent.ok("demand", json!({"who":"m","cost":100}));
    assert_eq!(page["items"][0]["margin"], 600 * 19 - 100);
    assert_eq!(page["items"][0]["margin_without_largest_payer"], 420 * 19 - 100);
    let (mut cursor, mut shares) = (Value::Null, Vec::new());
    loop {
        let mut args = json!({"who":"m","cost":0});
        if cursor.is_string() {
            args["cursor"] = cursor;
        }
        let mut part = agent.ok("plan_work", args);
        shares.push(part["items"][0]["earned_by_payer"]["big"].as_i64().unwrap());
        cursor = part["next_cursor"].take();
        if cursor.is_null() {
            break;
        }
    }
    assert_eq!((shares.len(), shares.iter().sum::<i64>()), (3, 180 * 19));
    assert!(shares.iter().all(|&s| s > 0));
    for (change, orders) in [("cancel j0 big\n", 599), ("offer late big 20 rival PROOF\noffer new big 20 PROOF\n", 600)]
    {
        market.append(&change.replace("PROOF", &rule));
        let after = agent.ok("demand", json!({"who":"m","cost":100}));
        assert_eq!(after["day"], page["day"]);
        assert_eq!(after["items"][0]["margin"], orders * 19 - 100);
        assert_eq!(after["items"][0]["margin_without_largest_payer"], 420 * 19 - 100);
    }
}

#[test]
fn the_last_group_within_the_key_budget_is_ranked_and_the_next_one_refused() {
    // One key costs 256 + 16 + 1 bytes, and a part of the hashes has 1 MiB.
    let fits = (1 << 20) / 273;
    let mut rules = (0..).map(|n| format!("has x{n}")).filter(|r| matches!(proof(r).as_bytes()[6], b'0'..=b'3'));
    let mut data = String::from("deposit p 200000\n");
    for (i, rule) in rules.by_ref().take(fits).enumerate() {
        data += &format!("{}offer j{i} p 10 {}\n", check(&rule), proof(&rule));
    }
    let market = Market::new("budget", &data);
    let mut agent = Agent::new(&market.0, &[]);
    let ask = json!({"who":"m","cost":1,"limit":1});
    assert_eq!(agent.ok("demand", ask.clone())["groups"], fits);
    let last = rules.next().unwrap();
    market.append(&format!("{}offer over p 10 {}\n", check(&last), proof(&last)));
    let refused = agent.call("demand", ask.clone());
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(text_of(&refused), "Too many distinct demand keys. Page with plan_work.");
    assert_eq!(agent.ok("plan_work", json!({"who":"m","cost":1}))["scanned"], 256);
    market.append(&format!("cancel over p\noffer theirs p 10 rival {}\n", proof(&last)));
    assert_eq!(agent.ok("demand", ask)["groups"], fits, "another maker's order takes no key");
}

#[test]
fn cancels_payments_seasons_restarts_and_a_lost_cache_all_agree() {
    let market = Market::new("events", &mixed(513));
    let mut agent = Agent::new(&market.0, &[]);
    let ask = json!({"who":"m","cost":12,"limit":50});
    for change in
        ["", "cancel j0 p0\n", "prove j1 m 6731\n", "prove j2 n 6732\n", "day\n", "season\n", "offer x p1 50 m PROOF\n"]
    {
        market.append(&change.replace("PROOF", &proof("has g4")));
        let live = agent.ok("demand", ask.clone());
        agrees(&live, &walked(&market.ledger(), "m", 12));
        assert_eq!(live, market.once("demand", ask.clone()), "restart after {change}");
        fs::remove_dir_all(market.0.join("cache")).unwrap_or_default();
        assert_eq!(live, market.once("demand", ask.clone()), "rebuilt after {change}");
    }
}

#[test]
#[ignore = "a measurement"]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn the_memory_of_a_million_orders() {
    let mut data = String::from("deposit p0 1000000000\n");
    for p in 1..8 {
        data += &format!("deposit p{p} 1000000000\n");
    }
    let proofs: Vec<_> = (0..64).map(|g| format!("has g{g}")).map(|r| (check(&r), proof(&r))).collect();
    data.extend(proofs.iter().map(|p| p.0.as_str()));
    for i in 0..1_000_000 {
        data += &format!(
            "offer j{i} p{} {} {}{}\n",
            i * 7 % 8,
            10 + i % 89,
            ["m ", "n ", "", ""][i / 64 % 4],
            proofs[i % 64].1
        );
    }
    let market = Market::new("million", &data);
    drop(data);
    drop(Agent::new(&market.0, &[]).ok("ledger_head", json!({})));
    let ask = json!({"who":"m","cost":5});
    let run = |name: &str, demands: usize, changes: usize, tool: &str| {
        let mut agent = Agent::new(&market.0, &[]);
        agent.ok("ledger_head", json!({}));
        (0..demands).for_each(|_| _ = agent.ok("demand", ask.clone()));
        for i in 0..changes {
            market.append(&format!("offer {name}{i} p1 20 m {}\n", proofs[3].1));
            agent.ok(tool, if tool == "demand" { ask.clone() } else { json!({}) });
        }
        let (rss, cpu) = agent.finish();
        println!("measured demand.process.{name}.rss {rss:.0} KiB");
        println!("measured demand.process.{name}.cpu {cpu:.0} ms");
    };
    run("open", 0, 0, "");
    run("first", 1, 0, "");
    run("same", 1001, 0, "");
    run("change", 1, 100, "demand");
    run("head", 1, 100, "ledger_head");
}

fn crowd() -> String {
    let mut data = check("has target") + &check("has other");
    for who in ["a", "b", "m", "n"] {
        data += &format!("deposit {who} 1000000\n");
    }
    data
}

fn reasons(page: &Value) -> Vec<(&str, i64)> {
    let row = |c: &'_ Value| c["margin"].as_i64().unwrap_or(0);
    page["changes"].as_array().unwrap().iter().map(|c| (c["reason"].as_str().unwrap(), row(c))).collect()
}

#[test]
fn crossing_the_margin_is_told_once_and_a_thousand_other_changes_never() {
    let market = Market::new("margin", &crowd());
    let (target, other) = (proof("has target"), proof("has other"));
    let mut agent = Agent::new(&market.0, &[]);
    let mut ask = |since: &Value| {
        agent.ok("subscribe", json!({"who":"m","cost":10,"min_margin":27,"proofs":[target],"since":since}))
    };
    let start = ask(&json!("start"));
    assert_eq!(start["changes"], json!([]), "an empty market");
    let mut poll = start["poll"].clone();
    for (change, told) in [
        ("offer t1 a 20 TARGET\n", None),
        ("offer t2 b 20 TARGET\n", Some(("enter", 28))),
        ("cancel t2 b\n", Some(("leave", 9))),
        ("offer t3 b 19 TARGET\n", Some(("enter", 27))),
        ("offer t4 a 30 TARGET\n", None),
        ("cancel t3 b\ncancel t4 a\n", Some(("leave", 9))),
        ("offer t5 a 30 TARGET\n", Some(("enter", 37))),
        ("cancel t5 a\ncancel t1 a\n", Some(("gone", 0))),
    ] {
        market.append(&change.replace("TARGET", &target));
        let page = ask(&poll);
        let Some(told) = told else {
            assert_eq!(page, json!({"unchanged":true}), "{change}");
            continue;
        };
        assert_eq!(reasons(&page), [told], "{change}");
        assert_eq!(page["changes"][0]["proof"], *target);
        assert_eq!(page["revision"].as_str().unwrap().len(), 64);
        assert_ne!(page["poll"], poll);
        poll = page["poll"].clone();
        assert_eq!(ask(&poll), json!({"unchanged":true}), "told once: {change}");
    }
    let mut notices = 0;
    for i in 0..1000 {
        market.append(&format!("offer o{i} a 90 {other}\n"));
        if i % 100 == 99 {
            notices += usize::from(ask(&poll) != json!({"unchanged":true}));
        }
    }
    assert_eq!(notices, 0);
    market.append(&format!("offer t6 a 90 {target}\n"));
    assert_eq!(reasons(&ask(&poll)), [("enter", 75)], "still found on the same day");
}

#[test]
fn subscribers_keep_their_own_news_and_never_hear_of_orders_they_cannot_take() {
    let market = Market::new("subscribers", &crowd());
    let target = proof("has target");
    let mut agent = Agent::new(&market.0, &["--sessions", "3"]);
    let whos = ["m", "m", "n"];
    let ask = |agent: &mut Agent, slot: usize, since: &Value| {
        agent.on(slot, "subscribe", json!({"who":whos[slot],"cost":5,"min_margin":1,"since":since}))["result"]
            ["structuredContent"]
            .take()
    };
    let mut polls: Vec<_> = (0..3).map(|s| ask(&mut agent, s, &json!("start"))["poll"].clone()).collect();
    for (change, heard) in [
        ("offer own m 50 TARGET\n", [None, None, Some(("enter", 42))]),
        ("offer theirs a 50 n TARGET\n", [None; 3]),
        ("offer mine a 60 m TARGET\n", [Some(("enter", 52)), Some(("enter", 52)), None]),
        ("cancel theirs a\ncancel own m\n", [None, None, Some(("gone", 0))]),
    ] {
        market.append(&change.replace("TARGET", &target));
        for slot in 0..3 {
            let page = ask(&mut agent, slot, &polls[slot]);
            match heard[slot] {
                None => assert_eq!(page, json!({"unchanged":true}), "{slot} {change}"),
                Some(told) => {
                    assert_eq!(reasons(&page), [told], "{slot} {change}");
                    polls[slot] = page["poll"].clone();
                }
            }
        }
    }
    let foreign = agent.on(1, "subscribe", json!({"who":"m","cost":5,"min_margin":1,"since":polls[0]}));
    assert_eq!(text_of(&foreign), "subscription_expired: repeat with since=start");
}

#[test]
fn repeats_without_progress_wait_until_something_new_comes() {
    let market = Market::new("repeats", &crowd());
    let target = proof("has target");
    let ask = |since: &Value, wait: u64| json!({"who":"m","cost":5,"since":since,"wait_ms":wait});
    let mut agent = Agent::new(&market.0, &[]);
    let timed = |agent: &mut Agent, args: Value| {
        let start = Instant::now();
        (agent.call("subscribe", args), start.elapsed())
    };
    let poll = agent.ok("subscribe", ask(&json!("start"), 0))["poll"].clone();
    let second = Duration::from_secs(1);
    for args in [ask(&poll, 0), ask(&json!("0".repeat(64)), 0), ask(&json!("start"), 0)] {
        let times = [0; 4].map(|_| timed(&mut agent, args.clone()));
        assert!(times.iter().all(|t| t.0["result"] == times[0].0["result"]), "{times:?}");
        assert!(times[2].1 >= second && times[3].1 >= second, "{times:?}");
        assert!(times[0].1 < second && times[1].1 < second, "{times:?}");
    }
    let changed = timed(&mut agent, json!({"who":"m","cost":6,"since":"start"}));
    assert!(changed.1 < second, "new input is answered at once");
    let poll = changed.0["result"]["structuredContent"]["poll"].clone();
    let args = json!({"who":"m","cost":6,"since":poll,"wait_ms":60_000});

    agent.send(0, "tools/call", json!({"name":"subscribe","arguments":args}));
    std::thread::sleep(Duration::from_millis(100));
    market.append("day\n");
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    market.append(&format!("offer t a 90 {target}\n"));
    let page = agent.reply()["result"]["structuredContent"].take();
    assert_eq!(reasons(&page), [("enter", 79)]);
    assert!(start.elapsed() < Duration::from_secs(30));

    let args = json!({"who":"m","cost":6,"since":page["poll"],"wait_ms":60_000});
    agent.send(0, "tools/call", json!({"name":"subscribe","arguments":args}));
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    agent.send(0, "notifications/cancelled", json!({"requestId":1}));
    assert_eq!(agent.reply()["result"]["structuredContent"], json!({"unchanged":true}));
    assert!(start.elapsed() < Duration::from_secs(30), "a cancel ends the wait");
    drop(agent);
    let mut restarted = Agent::new(&market.0, &[]);
    let lost = restarted.call("subscribe", args);
    assert_eq!(text_of(&lost), "subscription_expired: repeat with since=start");
    assert_eq!(reasons(&restarted.ok("subscribe", json!({"who":"m","cost":6}))), [("enter", 79)]);
}

#[test]
fn subscriptions_leave_the_ledger_and_the_wait_history_alone() {
    let market = Market::new("history", &(crowd() + &format!("offer t a 90 {}\n", proof("has target"))));
    fs::write(market.0.join("market.needs"), "").unwrap();
    let run = |tool: &str, about: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .args([market.0.to_str().unwrap(), tool, about])
            .env("LINES_CACHE", market.0.join("cache"))
            .env("LINES_KEYS", market.0.join("keys"))
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let told = run("poll", "m");
    assert!(told.contains("give t m"), "{told}");
    let quiet = run("poll", "m");
    let before = fs::read(market.0.join("market.deals")).unwrap();
    let mut agent = Agent::new(&market.0, &[]);
    let page = agent.ok("subscribe", json!({"who":"m","cost":5}));
    assert_eq!(reasons(&page), [("enter", 80)]);
    agent.ok("subscribe", json!({"who":"m","cost":5,"since":page["poll"]}));
    agent.ok("subscribe", json!({"who":"n","cost":5}));
    assert_eq!(fs::read(market.0.join("market.deals")).unwrap(), before);
    assert_eq!(run("poll", "m"), quiet, "already told");
    assert_eq!(run("wait", "m 0").trim(), "# nothing new for m");
    assert_eq!(run("poll", "n"), told.replace("\"m\"", "\"n\"").replace("give t m", "give t n"), "not yet told");
}
