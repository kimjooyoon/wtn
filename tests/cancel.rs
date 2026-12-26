// #59: an order in no fund is taken back over MCP, once.
mod common;

use common::{Agent, Directory, Process};
use serde_json::{Value, json};
use std::{fs, sync::Barrier, thread};

fn market(name: &str, lines: &str) -> Directory {
    let dir = Directory::new(name);
    fs::write(dir.0.join("market.deals"), lines).unwrap();
    dir
}

fn ledger(dir: &Directory) -> String {
    fs::read_to_string(dir.0.join("market.deals")).unwrap()
}

fn cancel(agent: &mut Agent, id: &str) -> Value {
    agent.ask(0, "cancel_want", json!({"id":id})).unwrap()
}

fn done(agent: &mut Agent, id: &str, status: &str) -> Value {
    let mut reply = cancel(agent, id);
    assert!(reply["isError"] != true && reply["structuredContent"]["status"] == status, "{id} {reply}");
    reply["structuredContent"].take()
}

fn purse(agent: &mut Agent, who: &str) -> [u64; 2] {
    let all = agent.call("balances", json!({"people":[who]}));
    ["free", "earned"].map(|kind| all["accounts"][who][kind].as_u64().unwrap())
}

#[test]
fn an_order_is_taken_back_once_and_a_repeat_is_told_apart_from_a_failure() {
    let dir = market("cancel-once", "grant p 15\ndeposit p 100\n");
    let mut p = Agent::open_as(&dir.0, "p");
    p.call("want", json!({"id":"o","reward":40,"rules":"has ok"}));
    assert_eq!(purse(&mut p, "p"), [0, 75]);
    let first = done(&mut p, "o", "cancelled");
    assert_eq!(first, json!({"status":"cancelled","id":"o","amount":40,"returned":{"free":15,"earned":25}}));
    assert_eq!(purse(&mut p, "p"), [15, 100]);
    let written = ledger(&dir);
    let again = json!({"status":"already_cancelled","id":"o","amount":40,"day":0,"returned":{"free":0,"earned":0}});
    assert_eq!(done(&mut p, "o", "already_cancelled"), again);
    let mut restarted = Agent::open_as(&dir.0, "p");
    assert_eq!(done(&mut restarted, "o", "already_cancelled"), again);
    assert_eq!(purse(&mut restarted, "p"), [15, 100]);
    assert_eq!(ledger(&dir), written);
    assert_eq!(written.matches("cancel o p").count(), 1);
    let audit = restarted.call("audit", json!({}));
    assert_eq!((&audit["adds_up"], &audit["places"]["held"]), (&json!(true), &json!(0)), "{audit}");
}

#[test]
#[ignore = "a measurement"]
fn cancelled_orders_in_calls_and_bytes() {
    let dir = market("cancel-measured", "deposit p 100\n");
    let mut p = Agent::open_as(&dir.0, "p");
    let mut since = |name: &str, run: usize, ask: &mut dyn FnMut(&mut Agent)| {
        let (calls, wire) = (p.calls, p.wire);
        ask(&mut p);
        println!("measured cancel.{name}.run{run}.calls {} calls", p.calls - calls);
        println!("measured cancel.{name}.run{run}.sent {} bytes", p.wire[0] - wire[0]);
        println!("measured cancel.{name}.run{run}.received {} bytes", p.wire[1] - wire[1]);
    };
    for run in 0..3 {
        let id = format!("o{run}");
        since("once", run, &mut |p| {
            p.call("want", json!({"id":id,"reward":40,"rules":"has ok"}));
            done(p, &id, "cancelled");
        });
        since("repeat", run, &mut |p| {
            done(p, &id, "already_cancelled");
        });
        since("refused", run, &mut |p| assert_eq!(cancel(p, "none")["isError"], true));
        since("list", run, &mut |p| {
            p.request("tools/list", json!({}));
        });
    }
}

#[test]
fn servers_that_ask_at_once_return_the_points_once() {
    let dir = market("cancel-race", "deposit p 100\noffer o p 40\n");
    let mut servers: Vec<_> = (0..6).map(|_| Agent::open_as(&dir.0, "p")).collect();
    let gate = Barrier::new(servers.len());
    let replies: Vec<Value> = thread::scope(|scope| {
        let asked: Vec<_> = servers
            .iter_mut()
            .map(|agent| {
                scope.spawn(|| {
                    gate.wait();
                    cancel(agent, "o")
                })
            })
            .collect();
        asked.into_iter().map(|reply| reply.join().unwrap()).collect()
    });
    let count = |status: &str| replies.iter().filter(|reply| reply["structuredContent"]["status"] == status).count();
    assert_eq!((count("cancelled"), count("already_cancelled")), (1, 5), "{replies:?}");
    assert!(replies.iter().all(|reply| reply["isError"] != true), "{replies:?}");
    assert_eq!(purse(&mut servers[0], "p"), [0, 100]);
}

#[test]
fn every_order_that_stays_is_refused_with_what_to_do() {
    let y = format!("sha256-{}", deals::hash(b"y"));
    let lines = format!(
        "deposit p 1000\ndeposit m 100\ndeposit bob 100\n\
         offer paid p 10 {y}\nprove paid m 79\n\
         offer open p 10 m\nclaim open m\n\
         offer argued p 10 m\nclaim argued m\ndispute argued p\n\
         offer waiting p 10 {y}\njoin waiting p short 1000 5 9 10\n\
         offer held p 10 {y}\njoin held p full 5 5 9 10\nreserve full bob once\n\
         offer theirs bob 10 p\npay p bob 5 gift\n"
    );
    let dir = market("cancel-refused", &lines);
    let (mut p, mut m) = (Agent::open_as(&dir.0, "p"), Agent::open_as(&dir.0, "m"));
    let before = ledger(&dir);
    for (who_is_p, id, code, advice) in [
        (true, "none", "order_unknown", "phases"),
        (true, "theirs", "not_payer", "only they"),
        (false, "open", "not_payer", "only they"),
        (false, "paid", "not_payer", "only they"),
        (true, "gift", "not_an_order", "payment"),
        (true, "paid", "order_paid", "read"),
        (true, "open", "order_delivered", "read"),
        (true, "argued", "order_delivered", "phases"),
        (true, "waiting", "order_joined", "leave_fund"),
        (true, "held", "order_reserved", "before day 9"),
    ] {
        let reply = cancel(if who_is_p { &mut p } else { &mut m }, id);
        let said = &reply["structuredContent"];
        assert_eq!((&reply["isError"], &said["refusal"]), (&json!(true), &json!(code)), "{id} {reply}");
        assert!(said["message"].as_str().unwrap().contains(advice), "{id} {reply}");
    }
    assert_eq!(ledger(&dir), before);
}

#[test]
fn an_order_that_ended_after_delivery_is_refused_and_one_that_ended_undelivered_is_already_back() {
    let y = format!("sha256-{}", deals::hash(b"y"));
    // `dropped` leaves its fund, `closed` is in a fund that nobody reserves in time.
    let lines = format!(
        "deposit p 100\ndeposit m 100\njudge j\njudge k\noffer wrong p 10 m\nclaim wrong m\ndispute wrong p\nrefute wrong j\n\
         offer dropped p 10 {y}\njoin dropped p f 1000 5 9 10\noffer closed p 10 {y}\njoin closed p g 1000 1 9 10\n"
    );
    let dir = market("cancel-ended", &lines);
    let mut p = Agent::open_as(&dir.0, "p");
    // Two judges have to find it wrong.
    assert!(Process::start(&dir.0, &["add", "refute wrong k"]).finish());
    assert_eq!(p.call("phases", json!({"ids":["wrong"]}))["phases"], json!(["refuted"]));
    assert_eq!(cancel(&mut p, "wrong")["structuredContent"]["refusal"], "order_over");
    assert_eq!(p.call("leave_fund", json!({"id":"dropped"}))["status"], "left");
    assert_eq!(done(&mut p, "dropped", "already_cancelled")["amount"], 10);
    assert!(Process::start(&dir.0, &["add", "day"]).finish());
    assert_eq!(done(&mut p, "closed", "already_cancelled")["day"], 1);
}

#[test]
fn a_named_maker_who_left_an_order_is_recorded_as_ignoring_it() {
    let dir = market("cancel-ignored", "deposit p 100\n");
    let mut p = Agent::open_as(&dir.0, "p");
    for id in ["early", "late"] {
        p.call("want", json!({"id":id,"reward":10,"rules":"has ok","maker":"n"}));
    }
    assert!(done(&mut p, "early", "cancelled")["ignored_by"].is_null());
    assert!(Process::start(&dir.0, &["add", "day"]).finish());
    assert_eq!(done(&mut p, "late", "cancelled")["ignored_by"], "n");
    assert_eq!(done(&mut p, "late", "already_cancelled")["amount"], 10);
    assert_eq!(purse(&mut p, "p"), [0, 100]);
}

#[test]
fn pooled_exit_reconciles_the_original_ids_without_retrying() {
    const LINKS: &str = "io.github.kimjooyoon/links";
    const NAMES: &str = "io.github.kimjooyoon/toolNames";
    for (left, first, expected) in [
        ("a", "b", json!(["cancelled", 0, 0, "ignored", "ignored"])),
        ("b", "a", json!([0, "cancelled", 0, "ignored", "ignored"])),
        ("d", "b", json!(["ignored", 0, 0, "cancelled", "ignored"])),
    ] {
        let d = market("pooled-exit", "");
        let add = |line| assert!(Process::start(&d.0, &["add", line]).finish());
        let mut p = Agent::open_as(&d.0, "p");
        let ids = ["a", "b", "c", "d", "e"];
        for id in ids {
            add("grant p 15");
            add("deposit p 45");
            p.call("want", json!({"id":id,"reward":60,"maker":"mill","rules":"starts report on the north field"}));
            let mut terms = json!({"id":id,"fund":"north","target":150,"closes":3,"due":5});
            terms["commit_revision"] = p.call("join_fund", terms.clone())["revision"].clone();
            assert_eq!(p.call("join_fund", terms)["counted"], 42);
        }
        let before = ledger(&d);
        let entry = p.request("tools/list", json!({"_meta":{(LINKS):true,(NAMES):["leave_fund"]}}));
        let links = &entry["tools"][0]["_meta"][LINKS]["_links"];
        assert!(links["form"].is_null());
        let recover = &links["reconcile"];
        assert_eq!(recover["method"], "tools/list");
        assert_eq!(recover["params"]["_meta"][NAMES], json!(["receipts", "activity"]));
        let catalog = p.request("tools/list", recover["params"].clone());
        let tools = catalog["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(ledger(&d), before);
        p.call("leave_fund", json!({"id":left}));
        let mut maker = Agent::open_as(&d.0, "mill");
        assert_eq!(maker.call("reserve_fund", json!({"fund":"north","request":"take"}))["counted"], 168);
        drop(p);
        add("season");
        let pay = json!({"ids":[first,"c"],"text":"report on the north field\nsample","min_total_earned":84});
        assert_eq!(maker.call("give_many", pay)["status"], "paid");
        for _ in 0..5 {
            add("day");
        }
        let before = ledger(&d);
        let mut peer = Agent::open_as(&d.0, "p");
        let mut read = |name: &str, args: Value| {
            let t = tools.iter().find(|t| t["name"] == name).unwrap();
            let form = &t["_meta"][LINKS]["_links"]["form"];
            assert_eq!(form["method"], "tools/call");
            let mut params = form["params"].clone();
            assert_eq!(params["name"], name);
            params["arguments"] = args;
            peer.request("tools/call", params)["structuredContent"].clone()
        };
        let receipts = read("receipts", json!({"ids":ids,"revision":"latest"}));
        assert!(receipts["revision"].is_string() && receipts["next_cursor"].is_null());
        let activity = read("activity", json!({"payers":["p"],"with_balances":true,"revision":receipts["revision"]}));
        assert_eq!(activity["revision"], receipts["revision"]);
        assert_eq!(activity["rows"], json!([[2, 90, 0, 0, 135]]));
        assert_eq!(receipts["positions"], expected);
        assert_eq!(receipts["rows"], json!([[45, 3, 42, 0, 42, 0]]));
        assert_eq!(ledger(&d), before);
    }
}
