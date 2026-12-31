#[path = "archive/artifact.rs"]
mod archive;
mod common;

use common::{Agent, Directory, Process};
use serde_json::{Value, json};
use std::{fs, process::Command, sync::Barrier, thread};

const RULES: &str = "has ok";

fn admin(dir: &Directory, args: &[&str]) {
    assert!(Process::of(Command::new(archive::artifact("archive_market")), &dir.0, args).finish(), "{args:?}");
}

fn signer(dir: &Directory, who: &str) -> Agent {
    Agent::using(Command::new(archive::artifact("archive_market")), &dir.0, who)
}

/// A signed market in which three payers have 60 earned points each, and an order for all of them.
fn market(name: &str) -> (Directory, [Agent; 3]) {
    let dir = Directory::new(name);
    for who in ["bank", "a", "b", "c", "m", "n"] {
        admin(&dir, &["key", who]);
    }
    let payers = ["a", "b", "c"].map(|who| {
        admin(&dir, &["add", &format!("deposit {who} 60")]);
        let mut agent = signer(&dir, who);
        agent.call("want", json!({"id":format!("o{who}"),"reward":60,"rules":RULES}));
        agent
    });
    (dir, payers)
}

fn terms(id: &str) -> Value {
    json!({"id":id,"fund":"f","target":150,"closes":2,"due":4})
}

fn join(agent: &mut Agent, id: &str) -> Value {
    let mut args = terms(id);
    let preview = agent.call("join_fund", args.clone());
    assert_eq!(preview["status"], "preview", "{preview}");
    args["commit_revision"] = preview["revision"].clone();
    agent.call("join_fund", args)
}

fn refused(agent: &mut Agent, tool: &str, args: Value) -> Value {
    let reply = agent.ask(0, tool, args).unwrap();
    assert_eq!(reply["isError"], true, "{reply}");
    assert!(reply["structuredContent"]["refusal"].is_string(), "{reply}");
    reply["structuredContent"].clone()
}

fn earned(agent: &mut Agent) -> [u64; 5] {
    let all = agent.call("balances", json!({"people":["a","b","c","m","n"]}));
    ["a", "b", "c", "m", "n"].map(|who| all["accounts"][who]["earned"].as_u64().unwrap())
}

fn nothing_held(agent: &mut Agent) {
    let audit = agent.call("audit", json!({}));
    assert_eq!((&audit["adds_up"], &audit["places"]["held"]), (&json!(true), &json!(0)), "{audit}");
}

#[test]
fn three_payers_reach_a_target_that_two_miss_and_one_of_two_makers_gets_the_right() {
    let (dir, [mut a, mut b, mut c]) = market("fund-target");
    let [mut m, mut n] = ["m", "n"].map(|who| signer(&dir, who));
    let preview = a.call("join_fund", terms("oa"));
    for (key, value) in [("free", json!(0)), ("earned", json!(60)), ("counted", json!(57)), ("rules", json!(RULES))] {
        assert_eq!(preview[key], value, "{preview}");
    }
    assert_eq!(join(&mut a, "oa")["status"], "joined");
    assert_eq!(refused(&mut a, "join_fund", terms("oa"))["refusal"], "order_joined");
    assert_eq!(refused(&mut m, "join_fund", terms("ob"))["refusal"], "not_payer");
    let mut other = terms("ob");
    other["target"] = 151.into();
    assert_eq!(refused(&mut b, "join_fund", other)["refusal"], "terms_differ");
    join(&mut b, "ob");
    let short = refused(&mut m, "reserve_fund", json!({"fund":"f","request":"r1"}));
    assert_eq!(
        (&short["refusal"], &short["counted"], &short["target"], &short["state"]),
        (&json!("below_target"), &json!(114), &json!(150), &json!("open"))
    );
    assert_eq!(m.ask(0, "give", json!({"id":"oa","text":"ok"})).unwrap()["isError"], true, "nobody reserved it");
    assert_eq!(join(&mut c, "oc")["others"], json!({"orders":2,"counted":114}));
    let list = m.call("fund", json!({}));
    assert_eq!((&list["funds"][0]["counted"], &list["next_cursor"]), (&json!(171), &Value::Null), "{list}");

    let gate = Barrier::new(2);
    let ask = |agent: &mut Agent, request: &str| {
        gate.wait();
        agent.ask(0, "reserve_fund", json!({"fund":"f","request":request})).unwrap()
    };
    let replies = thread::scope(|scope| {
        let [one, two] = [scope.spawn(|| ask(&mut m, "r1")), scope.spawn(|| ask(&mut n, "r1"))];
        [one.join().unwrap(), two.join().unwrap()]
    });
    let won = replies.iter().position(|reply| reply["isError"] != true).unwrap();
    let lost = &replies[1 - won]["structuredContent"];
    assert_eq!((&lost["refusal"], &lost["state"]), (&json!("fund_reserved"), &json!("reserved")), "{lost}");
    let first = &replies[won]["structuredContent"];
    assert_eq!((&first["counted"], &first["orders"], &first["day"]), (&json!(171), &json!(3), &json!(0)));
    let (mut winner, mut loser) = if won == 0 { (m, n) } else { (n, m) };

    let again = json!({"fund":"f","request":"r1"});
    assert_eq!(winner.call("reserve_fund", again.clone()), *first);
    assert_eq!(refused(&mut winner, "reserve_fund", json!({"fund":"g","request":"r1"}))["refusal"], "request_reused");
    assert_eq!(refused(&mut winner, "reserve_fund", json!({"fund":"f","request":"r2"}))["refusal"], "fund_reserved");
    assert_eq!(refused(&mut a, "leave_fund", json!({"id":"oa"}))["refusal"], "order_reserved");
    let give = json!({"ids":["oa","ob","oc"],"text":"ok","min_total_earned":171});
    assert_eq!(loser.ask(0, "give_many", give.clone()).unwrap()["isError"], true);
    assert_eq!(winner.call("give_many", give.clone())["status"], "paid");
    assert_eq!(winner.ask(0, "give_many", give).unwrap()["isError"], true, "paid once");
    let who = first["maker"].as_str().unwrap();
    let mut restarted = signer(&dir, who);
    assert_eq!(restarted.call("reserve_fund", again), *first, "the same after a restart and the payment");
    let paid = earned(&mut restarted);
    assert_eq!((&paid[..3], paid[3 + won], paid[4 - won]), (&[0, 0, 0][..], 171, 0));
    nothing_held(&mut restarted);
}

#[test]
fn a_fund_that_is_short_or_late_returns_everything_once() {
    // How many days pass before the reservation, and then before the delivery of one order.
    for (before, after) in [(1, 0), (1, 2), (1, 3), (2, 0), (3, 0)] {
        let (dir, [mut a, mut b, mut c]) = market(&format!("fund-late-{before}-{after}"));
        for (agent, id) in [(&mut a, "oa"), (&mut b, "ob"), (&mut c, "oc")] {
            join(agent, id);
        }
        let days = |n: usize| (0..n).for_each(|_| admin(&dir, &["add", "day"]));
        days(before);
        let mut m = signer(&dir, "m");
        let reserve = json!({"fund":"f","request":"r"});
        let (is_open, is_due) = (before < 2, before < 2 && before + after < 4);
        if is_open {
            m.call("reserve_fund", reserve);
        } else {
            assert_eq!(refused(&mut m, "reserve_fund", reserve)["refusal"], "fund_closed");
            assert_eq!(refused(&mut a, "leave_fund", json!({"id":"oa"}))["refusal"], "order_over");
        }
        days(after);
        let given = m.ask(0, "give", json!({"id":"oa","text":"ok"})).unwrap();
        assert_eq!(given["isError"] != true, is_due, "{given}");
        days(4);
        let paid = u64::from(is_due);
        assert_eq!(earned(&mut m), [60 * (1 - paid), 60, 60, 57 * paid, 0], "{before} {after}");
        nothing_held(&mut m);
        let state = m.call("fund", json!({"fund":"f"}));
        assert_eq!(state["state"], if is_open { "ended" } else { "closed" }, "{state}");
    }
    let (dir, [mut a, mut b, _]) = market("fund-left");
    join(&mut a, "oa");
    join(&mut b, "ob");
    let left = a.call("leave_fund", json!({"id":"oa"}));
    assert_eq!(left["returned"], json!({"free":0,"earned":60}));
    assert_eq!(refused(&mut a, "leave_fund", json!({"id":"oa"}))["refusal"], "order_over");
    assert_eq!(refused(&mut a, "leave_fund", json!({"id":"oc"}))["refusal"], "not_joined");
    assert_eq!(refused(&mut b, "leave_fund", json!({"id":"oa"}))["refusal"], "not_payer");
    let mut m = signer(&dir, "m");
    assert_eq!(m.call("fund", json!({"fund":"f"}))["counted"], 57);
}

#[test]
fn group_settlement_pays_reserved_funds_and_never_plans_one_that_waits() {
    let dir = Directory::new("fund-group");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut ledger = format!("deposit p 10000\noffer src p 10 {proof}\nprove src m 78\n");
    for fund in ["f", "g", "h"] {
        for i in 0..60 {
            let id = format!("{fund}{i:03}");
            ledger += &format!("offer {id} p 20 {proof}\njoin {id} p {fund} 1140 5 9 20\n");
        }
    }
    fs::write(dir.0.join("market.deals"), ledger).unwrap();
    let mut m = Agent::router(Command::new(env!("CARGO_BIN_EXE_wtn")), &dir.0, 2);
    let ids = |fund: &str| (0..60).map(|i| format!("{fund}{i:03}")).collect::<Vec<_>>();
    let all = json!({"unit_cost":1,"min_margin":1,"limit":1024,"range_ids":true});
    assert_eq!(m.call("reuse_exact", all.clone())["gross"], 0, "all of them wait");
    for (slot, fund) in ["f", "g"].into_iter().enumerate() {
        assert_eq!(m.data(slot, "reserve_fund", json!({"fund":fund,"request":fund}))["counted"], 1140);
    }
    assert_eq!(m.call("reuse_exact", all)["gross"], 120 * 20);
    let plans = ["f", "g"].into_iter().enumerate();
    let plans: Vec<_> = plans
        .map(|(slot, fund)| json!({"slot":slot,"candidates":ids(fund),"unit_cost":1,"min_margin":1,"limit":60}))
        .collect();
    let plan = m.call("prepare_group", json!({"plans":plans,"group_ticket":true}));
    let paid = m.call("commit_group", json!({"tickets":plan["group_ticket"],"compact":true}));
    assert!(paid["next_revision"].is_string(), "{paid}");
    let mut waiting = ids("h");
    waiting.extend(ids("f"));
    let phases = m.call("phases", json!({"ids":waiting}));
    let phases = phases["phases"].as_array().unwrap();
    assert!(phases[..60].iter().all(|phase| phase == "funding") && phases[60..].iter().all(|phase| phase == "paid"));
    let page = m.call("fund", json!({"fund":"h"}));
    assert_eq!(page["offers"].as_array().unwrap().len(), 50);
    let rest = m.call("fund", json!({"fund":"h","cursor":page["next_cursor"]}));
    assert_eq!((rest["offers"].as_array().unwrap().len(), &rest["next_cursor"]), (10, &Value::Null));
    assert_eq!(m.call("balances", json!({"people":["m"]}))["accounts"]["m"]["earned"], 9 + 120 * 19);
    assert_eq!(m.call("audit", json!({}))["adds_up"], true);
}
