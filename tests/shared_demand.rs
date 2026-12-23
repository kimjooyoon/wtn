mod agent;
use agent::{Agent, Market, check, proof, text_of};
use serde_json::{Value, json};

fn crowded(orders: usize, payers: usize) -> String {
    let mut data: String = (0..8).map(|g| check(&format!("has g{g}"))).collect();
    (0..payers).for_each(|p| data += &format!("deposit p{p} 1000000\n"));
    ["m", "n", "o"].iter().for_each(|who| data += &format!("deposit {who} 1000000\n"));
    for i in 0..orders {
        let payer =
            if i % 31 == 0 && i / 8 % 4 % 3 == 0 { ["m", "n"][i % 2].into() } else { format!("p{}", i * 7 % payers) };
        let maker = ["", "m ", "n ", ""][i / 8 % 4];
        data += &format!("offer j{i} {payer} {} {maker}{}\n", 10 + i % 89, proof(&format!("has g{}", i % 8)));
    }
    data
}

fn asks(who: &str) -> [Value; 4] {
    [
        json!({"who":who,"cost":5,"limit":50,"include_ids":true}),
        json!({"who":who,"cost":5,"screened":true,"costs":[1,9,99]}),
        json!({"who":who,"cost":5,"assigned_only":true}),
        json!({"who":who,"cost":5,"screened":true,"assigned_only":true,"costs":[1,9,99]}),
    ]
}

#[test]
fn many_makers_of_one_server_get_the_answers_of_a_server_of_their_own() {
    let payers = 700;
    let market = Market::new("shared", &crowded(4000, payers));
    let makers = ["m", "n", "o", "p3"];
    let mut agent = Agent::new(&market.0, &["--sessions", "4"]);
    for change in [
        String::new(),
        format!("offer big p5 5000 {}\n", proof("has g2")),
        format!("offer own m 900 n {}\noffer free n 40 {}\n", proof("has g3"), proof("has g3")),
        "cancel big p5\ncancel own m\n".into(),
        (0..600).map(|i| format!("offer burst{i} p{i} 20 m {}\n", proof("has g7"))).collect(),
        "season\n".into(),
        "day\n".into(),
    ] {
        market.append(&change);
        for (slot, who) in makers.iter().enumerate() {
            let mut own = Agent::new(&market.0, &[]);
            for ask in asks(who) {
                let shared = agent.on(slot, "demand", ask.clone())["result"]["structuredContent"].take();
                assert_eq!(shared, own.ok("demand", ask.clone()), "{who} {ask} after {change:.40}");
            }
        }
    }
}

#[test]
fn a_reserved_fund_paid_by_group_settlement_leaves_the_demand_of_a_new_server() {
    let exact = format!("sha256-{}", deals::hash(b"x"));
    let mut data = crowded(4000, 700);
    data += &format!("offer src p1 10 {exact}\nprove src m 78\n");
    for (fund, proof) in [("f", &exact), ("g", &exact), ("h", &proof("has g3"))] {
        for i in 0..60 {
            data += &format!("offer {fund}{i:03} p{i} 20 {proof}\njoin {fund}{i:03} p{i} {fund} 1140 5 9 20\n");
        }
    }
    let market = Market::new("funds", &data);
    let ids = |fund: &str| (0..60).map(|i| format!("{fund}{i:03}")).collect::<Vec<_>>();
    let mut maker = Agent::new(&market.0, &["--sessions", "2", "--as", "m"]);
    let mut others = Agent::new(&market.0, &[]);
    let mut agree = |maker: &mut Agent, step: &str| {
        for who in ["m", "n", "o"] {
            let mut own = Agent::new(&market.0, &[]);
            for ask in asks(who) {
                let wanted = own.ok("demand", ask.clone());
                assert_eq!(others.ok("demand", ask.clone()), wanted, "{step} {who} {ask}");
                if who == "m" {
                    assert_eq!(maker.ok("demand", ask.clone()), wanted, "{step} {ask}");
                }
            }
        }
    };
    agree(&mut maker, "waiting");
    for (slot, fund) in [(0, "f"), (1, "g"), (0, "h")] {
        let reply = maker.on(slot, "reserve_fund", json!({"fund":fund,"request":fund}));
        assert_eq!(reply["result"]["structuredContent"]["counted"], 1140, "{reply}");
    }
    agree(&mut maker, "reserved");
    let plan = |(slot, fund)| json!({"slot":slot,"candidates":ids(fund),"unit_cost":1,"min_margin":1,"limit":60});
    let plans: Vec<_> = ["f", "g"].into_iter().enumerate().map(plan).collect();
    let plan = maker.ok("prepare_group", json!({"plans":plans,"group_ticket":true}));
    maker.ok("commit_group", json!({"tickets":plan["group_ticket"],"compact":true}));
    agree(&mut maker, "group paid");
    let paid = maker.ok("give_many", json!({"ids":ids("h")[..50],"text":"g3","min_total_earned":950}));
    assert_eq!(paid["status"], "paid", "{paid}");
    agree(&mut maker, "rule paid");
    market.append(&"day\n".repeat(9));
    agree(&mut maker, "late");
    let all = [ids("f"), ids("g"), ids("h")[..51].to_vec()].concat();
    let phases = maker.ok("phases", json!({"ids":all}));
    let phases = phases["phases"].as_array().unwrap();
    assert!(phases[..170].iter().all(|phase| phase == "paid") && phases[170] == "ignored", "{phases:?}");
}

#[test]
fn too_many_payers_for_one_maker_do_not_refuse_the_others() {
    let mut data = check("has x");
    let payers = (1 << 20) / (16 + 32) + 1;
    for i in 0..payers {
        data += &format!("deposit {i:032} 100\noffer j{i} {i:032} 20 big {}\n", proof("has x"));
    }
    data += &format!("deposit a 100\noffer last a 20 {}\n", proof("has x"));
    let market = Market::new("refused", &data);
    let mut agent = Agent::new(&market.0, &[]);
    for _ in 0..2 {
        let refused = agent.call("demand", json!({"who":"big","cost":1}));
        assert_eq!(text_of(&refused), "Too many distinct demand keys. Page with plan_work.");
        let small = agent.ok("demand", json!({"who":"m","cost":1}));
        assert_eq!((&small["groups"], &small["items"][0]["margin"]), (&json!(1), &json!(18)));
    }
}

#[test]
#[ignore = "a measurement"]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn the_memory_of_many_payers() {
    for (name, payers, groups) in [("2000", 2000, 64), ("50000", 50_000, 64), ("250000", 250_000, 4096)] {
        let mut data: String = (0..groups).map(|g| check(&format!("has g{g}"))).collect();
        (0..payers).for_each(|p| data += &format!("deposit p{p} 1000000\n"));
        let proofs: Vec<_> = (0..groups).map(|g| proof(&format!("has g{g}"))).collect();
        for i in 0..1_000_000 {
            let maker = ["m ", "n ", "o ", ""][i / 64 % 4];
            data += &format!("offer j{i} p{} {} {maker}{}\n", i * 7 % payers, 10 + i % 89, proofs[i % groups]);
        }
        let market = Market::new(&format!("payers{payers}"), &data);
        drop(data);
        drop(Agent::new(&market.0, &[]).ok("ledger_head", json!({})));
        for (what, makers) in [("open", &[][..]), ("one", &["m"]), ("three", &["m", "n", "o"])] {
            let mut agent = Agent::new(&market.0, &[]);
            agent.ok("ledger_head", json!({}));
            for who in makers {
                let _ = agent.call("demand", json!({"who":who,"cost":5}));
            }
            println!("measured payers.{name}.{what}.rss {:.0} KiB", agent.finish().0);
        }
    }
}
