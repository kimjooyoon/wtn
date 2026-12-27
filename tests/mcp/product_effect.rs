#[path = "../common/mod.rs"]
mod common;

use super::{Command, Value, fs, json};
use common::{Agent, Directory};
use std::collections::BTreeSet;
use std::fmt::Write as _;

const SLOTS: usize = 8;

fn fixture(last: &str, budget: u64) -> (Directory, String, String) {
    let dir = Directory::new(&format!("effect-{last}"));
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut funds = format!("deposit p 5000\ndeposit m 5000\noffer src p 10 {proof}\nprove src m 78\n");
    for slot in 0..SLOTS {
        writeln!(funds, "offer j{slot} p 20 {proof}").unwrap();
    }
    let mut needs = String::new();
    for i in 0..51 {
        let (has, limit) = if i == 50 { (last, budget) } else { ("raw", 7) };
        writeln!(needs, "need n{i} by buyer{i} has {has} wants tax cost<={limit}").unwrap();
        writeln!(funds, "deposit buyer{i} 100").unwrap();
    }
    fs::write(dir.0.join("market.needs"), &needs).unwrap();
    fs::write(dir.0.join("market.deals"), &funds).unwrap();
    (dir, needs, funds)
}

fn pending(agent: &mut Agent) -> (Value, Value) {
    let plans: Vec<_> = (0..SLOTS)
        .map(|slot| json!({"slot":slot,"candidates":[format!("j{slot}")],"unit_cost":1,"min_margin":1}))
        .collect();
    let first = agent.call("prepare_group", json!({"plans":plans,"group_ticket":true,"max_bytes":1024}));
    let cursor = first["next_cursor"].as_str().unwrap();
    let query = json!({"cursor":cursor});
    let tail = agent.call("prepare_group", query.clone());
    let head = first["results"].as_array().unwrap();
    let rest = tail["results"].as_array().unwrap();
    assert!(!head.is_empty() && !rest.is_empty());
    assert_eq!(head.len() + rest.len(), SLOTS);
    assert_eq!(tail["group_ticket"].as_str().unwrap().len(), 64);
    assert!(head.iter().chain(rest).all(|row| row["ticket"].is_string()));
    (query, tail)
}

fn registered_quotes(original: &Directory, product: &Value, meets: usize) {
    let copy = Directory::new(&format!("effect-copy-{}", product["cost"]));
    for file in ["market.needs", "market.deals"] {
        fs::copy(original.0.join(file), copy.0.join(file)).unwrap();
    }
    let mut maker = Agent::open(&copy.0);
    let published = maker.call("publish_product", product.clone());
    assert_eq!(published["status"], "published");
    assert_eq!(published["id"], product["id"]);
    let ids: Vec<_> = (0..51).map(|i| format!("n{i}")).collect();
    let page = maker.call("quotes", json!({"needs":ids}));
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), ids.len());
    let mut quoted = BTreeSet::new();
    for (i, (id, item)) in ids.iter().zip(items).enumerate() {
        if i < meets {
            assert_eq!(item["need"], id.as_str());
            assert_eq!(item["cost"], product["cost"]);
            let ticket = item["quote_id"].as_str().unwrap();
            assert_eq!(ticket.len(), 64);
            assert!(quoted.insert(ticket));
        } else {
            assert_eq!(i, 50);
            assert!(item["quote_id"].is_null());
            assert!(item["error"].is_string() || item["refused"].is_string());
            assert_eq!(item.get("need").unwrap_or(&item["id"]), id.as_str());
        }
    }
    assert_eq!(quoted.len(), meets);
    assert!(maker.process.finish());
    assert_eq!(fs::read(copy.0.join("market.deals")).unwrap(), fs::read(original.0.join("market.deals")).unwrap());
}

#[test]
fn the_last_need_reverses_the_better_product_without_changing_the_market_or_pending_tickets() {
    let alternatives = [
        json!({"id":"service","takes":["raw"],"gives":["tax"],"cost":4}),
        json!({"id":"service","gives":["tax"],"cost":7}),
    ];
    let mut revisions = BTreeSet::new();
    for (last, budget, expected) in [("raw", 4, [51, 50]), ("aux", 7, [50, 51])] {
        let (dir, needs, funds) = fixture(last, budget);
        let unchanged = || {
            assert_eq!(fs::read(dir.0.join("market.needs")).unwrap(), needs.as_bytes());
            assert_eq!(fs::read(dir.0.join("market.deals")).unwrap(), funds.as_bytes());
        };
        let mut agent = Agent::router(Command::new(env!("CARGO_BIN_EXE_wtn")), &dir.0, SLOTS);
        let gaps = agent.call("gaps", json!({"needs_revision":"latest"}));
        let revision = gaps["needs_revision"].as_str().unwrap();
        assert_eq!(revision.len(), 64);
        assert!(revisions.insert(revision.to_owned()));
        let (query, tail) = pending(&mut agent);
        for (product, meets) in alternatives.iter().zip(expected) {
            let before = agent.wire[1];
            let reply = agent.ask(0, "product_effect", product.clone()).unwrap();
            assert!(agent.wire[1] - before <= 512);
            assert_ne!(reply["isError"], true);
            let effect = &reply["structuredContent"];
            assert_eq!(effect.as_object().unwrap().len(), 6);
            assert_eq!(effect["basis"], "plan");
            assert_eq!(effect["revision"], revision);
            assert_eq!(effect["meets"], meets);
            let dear = usize::from(product["cost"] == 7 && budget == 4);
            assert_eq!(effect["too_dear"], dear);
            assert_eq!(effect["loses"], 0);
            assert!(effect["closer"].as_u64().unwrap() <= (51 - meets - dear) as u64);
            assert_eq!(serde_json::from_str::<Value>(reply["content"][0]["text"].as_str().unwrap()).unwrap(), *effect);
            unchanged();
            assert_eq!(agent.call("prepare_group", query.clone()), tail);
        }
        assert_eq!(agent.call("gaps", json!({"needs_revision":revision})), json!({"unchanged":true}));
        assert!(agent.process.finish());
        unchanged();
        for (product, meets) in alternatives.iter().zip(expected) {
            registered_quotes(&dir, product, meets);
            unchanged();
        }
    }
}
