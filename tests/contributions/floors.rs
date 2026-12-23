// #53: a floor after fees holds for one call. What is split over calls has a floor for each call only, so a
// floor for the whole has to be one call, and a plan that can't be one is refused before anything is written.
use super::*;
use agent::{check, proof};

const RULE: &str = "starts report";
const TOOLS: [&str; 2] = ["give_many", "reuse_many"];
const LINKS: &str = "io.github.kimjooyoon/links";

/// Two orders of 10: each brings 9 after its fee, both 18. `src` is what `reuse_many` delivers again.
fn market(name: &str) -> Market {
    let rule = proof(RULE);
    let data = format!(
        "{}deposit p 1000\noffer src p 10 {rule}\nprove src maker {}\noffer a p 10 {rule}\noffer b p 10 {rule}\n",
        check(RULE),
        lines::to_hex(b"report")
    );
    Market::new(name, &data)
}

fn request(tool: &str, ids: &[&str], floor: u64) -> Value {
    let mut args = json!({"ids":ids,"min_total_earned":floor});
    let (key, value) = if tool == "give_many" { ("text", "report") } else { ("source", "src") };
    args[key] = value.into();
    args
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Request,
    Reply,
}

/// Sends each part once, asks the ledger after a fault, and sends again only what it says is still offered.
fn settle(name: &str, tool: &str, parts: &[(&[&str], u64)], whole: u64, fault: Fault) -> Value {
    let market = market(&format!("floor-{name}-{tool}"));
    let ids: Vec<String> = parts.iter().flat_map(|part| part.0).map(|id| id.to_string()).collect();
    let mut agent = Agent::new(&market.0, MAKER);
    let (mut requests, mut resent) = (vec![], 0);
    for (at, (part, floor)) in parts.iter().enumerate() {
        let args = request(tool, part, *floor);
        let before = file(&market);
        let is_lost = at == 0 && fault != Fault::None;
        if is_lost {
            if fault == Fault::Reply {
                agent.send(0, "tools/call", json!({"name":tool,"arguments":args}));
            }
            // Ends after the call was done, and nobody reads its answer.
            drop(agent);
            agent = Agent::new(&market.0, MAKER);
        }
        let part: Vec<String> = part.iter().map(|id| id.to_string()).collect();
        let known = is_lost.then(|| earnings(&mut agent, "maker", &part, 0));
        let is_done = known.as_ref().is_some_and(|known| known["ids_by_status"]["paid"] == json!(part));
        let reply = if is_done {
            json!({"fee":known.as_ref().unwrap()["fee"],"earned":known.as_ref().unwrap()["earned"]})
        } else {
            resent += usize::from(is_lost);
            let mut reply = agent.call(tool, args);
            reply["result"]["structuredContent"].take()
        };
        if reply.is_null() {
            assert_eq!(file(&market), before, "a refused part writes nothing");
        }
        requests.push(
            json!({"ids":part,"floor":floor,"paid":!reply.is_null(),"fee":reply["fee"],"earned":reply["earned"]}),
        );
    }
    let ledger = earnings(&mut agent, "maker", &ids, 0);
    let paid = ids_of(&ledger["ids_by_status"]["paid"]);
    let earned = ledger["earned"].as_u64().unwrap();
    let claimed = requests.iter().filter(|r| r["paid"] == true);
    let under = claimed.filter(|r| r["earned"].as_u64() < r["floor"].as_u64()).count();
    let written = file(&market);
    let times = |id: &String| {
        ["prove", "reuse"].iter().map(|event| written.matches(&format!("\n{event} {id} maker ")).count()).sum::<usize>()
    };
    json!({"tool":tool,"case":name,"requests":requests,"fee":ledger["fee"],"earned":earned,"whole_floor":whole,
        "whole_met":earned >= whole,"confirmed":paid,"not_done":ids_of(&ledger["ids_by_status"]["offered"]),
        "unconfirmed":ids.len() - paid.len() - ids_of(&ledger["ids_by_status"]["offered"]).len(),
        "resent":resent,"false_successes":under,"paid_twice":ids.iter().filter(|id| times(id) > 1).count()})
}

fn all() -> Vec<Value> {
    let mut rows = vec![];
    for tool in TOOLS {
        for floor in [17, 18, 19] {
            rows.push(settle(&format!("whole{floor}"), tool, &[(&["a", "b"], floor)], floor, Fault::None));
        }
        let split: [(&[&str], u64); 2] = [(&["a"], 9), (&["b"], 10)];
        rows.push(settle("split", tool, &split, 19, Fault::None));
        for (name, fault) in [("lost-request", Fault::Request), ("lost-reply", Fault::Reply)] {
            rows.push(settle(name, tool, &[(&["a", "b"], 18)], 18, fault));
            rows.push(settle(&format!("split-{name}"), tool, &split, 19, fault));
        }
    }
    rows
}

#[test]
fn a_floor_holds_for_each_call_and_a_split_keeps_only_what_was_paid() {
    for row in all() {
        let case = row["case"].as_str().unwrap();
        assert_eq!(
            (&row["false_successes"], &row["paid_twice"], &row["unconfirmed"]),
            (&json!(0), &json!(0), &json!(0))
        );
        let (confirmed, open, earned) = match case {
            "whole19" => (json!([]), json!(["a", "b"]), 0),
            _ if case.starts_with("split") => (json!(["a"]), json!(["b"]), 9),
            _ => (json!(["a", "b"]), json!([]), 18),
        };
        assert_eq!((&row["confirmed"], &row["not_done"], &row["earned"]), (&confirmed, &open, &json!(earned)), "{row}");
        assert_eq!(row["fee"], earned / 9, "{row}");
        assert_eq!(row["whole_met"], earned == 18, "{row}");
        assert_eq!(row["resent"], usize::from(case.ends_with("lost-request")), "{row}");
    }
}

#[test]
fn a_whole_floor_no_single_call_can_reach_is_refused_while_planning() {
    let rule = proof(RULE);
    let ids: Vec<String> = (0..65).map(|i| format!("j{i:02}")).collect();
    let mut data = check(RULE) + "deposit p 1000\n";
    ids.iter().for_each(|id| data += &format!("offer {id} p 10 {rule}\n"));
    let market = Market::new("floor-65", &data);
    let mut agent = Agent::new(&market.0, MAKER);
    let mut plan = |floor: u64| {
        let args = json!({"who":"maker","text":"report","cost":0,"ids":ids,"limit":64,"min_total_earned":floor});
        agent.ok("draft_plan", args)
    };
    let none = plan(65 * 9);
    assert_eq!((&none["ids"], &none["selected_max_per_payer"]), (&json!([]), &Value::Null), "{none}");
    let most = plan(64 * 9);
    assert_eq!((most["ids"].as_array().unwrap().len(), &most["earned"]), (64, &json!(64 * 9)), "{most}");
    let mut whole = json!({"ids":ids,"text":"report","min_total_earned":65 * 9});
    assert!(refusal(&mut agent, "give_many", whole.clone()).contains("-32602"));
    assert_eq!(file(&market), data);
    whole["ids"] = most["ids"].clone();
    whole["min_total_earned"] = (64 * 9).into();
    assert_eq!(agent.ok("give_many", whole)["earned"], 64 * 9);
}

#[test]
fn a_reviewed_plan_cannot_be_split() {
    let rule = proof(RULE);
    let data =
        format!("{}deposit p 100\ndeposit q 100\noffer a p 10 maker {rule}\noffer b q 10 maker {rule}\n", check(RULE));
    let market = Market::new("floor-review", &data);
    let mut agent = Agent::new(&market.0, MAKER);
    let args = json!({"who":"maker","text":"report","cost":0,"revision":"latest","ids":{"scope":"assigned","proof":rule},
        "min_total_earned":18,"min_assigned_without_largest":1});
    agent.send(0, "tools/call", json!({"name":"draft_plan","arguments":args,"_meta":{LINKS:true}}));
    let reply = agent.reply();
    let mut review = reply["result"]["_meta"][LINKS]["_links"]["review"]["params"]["arguments"].clone();
    assert_eq!((&review["ids"], &review["min_total_earned"]), (&json!(["a", "b"]), &json!(18)), "{reply}");
    review["text"] = "report".into();
    for (id, floor) in [("a", 9), ("b", 9), ("a", 18)] {
        let mut part = review.clone();
        part["ids"] = json!([id]);
        part["min_total_earned"] = floor.into();
        part["min_assigned_without_largest"] = 0.into();
        assert!(refusal(&mut agent, "give_many", part).starts_with("delivery_changed"));
        assert_eq!(file(&market), data);
    }
    assert_eq!(agent.ok("give_many", review)["earned"], 18);
}

#[test]
#[ignore = "a measurement"]
fn floors_of_split_deliveries() {
    let rows = all();
    for row in &rows {
        answered(&format!("floors.{}.{}", row["tool"].as_str().unwrap(), row["case"].as_str().unwrap()), row);
    }
    for (what, unit) in
        [("false_successes", "calls"), ("paid_twice", "orders"), ("unconfirmed", "orders"), ("resent", "calls")]
    {
        measured(&format!("floors.{what}"), rows.iter().map(|row| row[what].as_u64().unwrap()).sum::<u64>(), unit);
    }
}
