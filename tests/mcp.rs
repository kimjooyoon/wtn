use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn session(dir: &Path, options: &[&str], calls: Vec<(&str, Value)>) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
        .arg(dir)
        .arg("mcp")
        .args(options)
        .env("LINES_CACHE", dir.join("cache"))
        .env("LINES_KEYS", dir.join("keys"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut receive = || serde_json::from_str::<Value>(&output.next().unwrap().unwrap()).unwrap();
    writeln!(input, "bad").unwrap();
    assert_eq!(receive()["error"]["code"], -32700);
    writeln!(input,"{}",json!({"jsonrpc":"2.0","method":"initialize","id":0,"params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    assert_eq!(receive()["result"]["protocolVersion"], "2025-11-25");
    writeln!(input, "{}", json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","method":"tools/list","id":"list"})).unwrap();
    let list = receive();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(
        tools.len(),
        match options.first() {
            None => 18,
            Some(&"--sponsor") => 20,
            _ => 22,
        }
    );
    let replies = calls
        .into_iter()
        .enumerate()
        .map(|(id, (name, args))| {
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}})
            )
            .unwrap();
            let r = receive();
            assert_eq!(r["id"], id);
            r
        })
        .collect();
    drop(input);
    assert!(child.wait().unwrap().success());
    replies
}

#[test]
fn fixed_identity_and_reviewed_spending() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-mcp-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let run = |options: &[&str], calls| session(&dir.0, options, calls);
    run(&[], vec![]);
    let ledger = dir.0.join("market.deals");
    assert!(!ledger.exists());
    fs::write(dir.0.join("market.needs"), "product p by bob gives x cost=5\nneed n by ann wants x\n").unwrap();
    let start = "deposit ann 100\ndeposit bob 100\n";
    fs::write(&ledger, start).unwrap();
    let quote = ("quote", json!({"need":"n"}));
    let r = run(
        &[],
        vec![
            quote.clone(),
            ("claim", json!({"id":"n.p bob"})),
            ("buy", json!({"need":"n","quote_id":"x"})),
            ("balances", json!({"people":[]})),
        ],
    );
    for invalid in &r[1..] {
        assert_eq!(invalid["error"]["code"], -32602);
    }
    let buy = |reply: &Value| {
        let id = reply["result"]["structuredContent"]["quote_id"].as_str().unwrap();
        ("buy", json!({"need":"n","quote_id":id}))
    };
    let ann = &["--as", "ann"][..];
    let bob = &["--as", "bob"][..];
    let denied = run(bob, vec![buy(&r[0])]);
    assert_eq!(denied[0]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&ledger).unwrap(), start);
    fs::write(&ledger, format!("{start}grant ann 1\n")).unwrap();
    let fresh = run(ann, vec![buy(&r[0]), quote]);
    assert_eq!(fresh[0]["result"]["isError"], true);
    let paid = run(
        ann,
        vec![
            buy(&fresh[1]),
            buy(&fresh[1]),
            ("want", json!({"id":"msg","reward":5,"rules":"starts hello"})),
            ("give", json!({"id":"msg","who":"bob","text":"hello"})),
        ],
    );
    assert!(paid[0]["result"]["structuredContent"]["receipt"].is_string(), "{paid:?}");
    assert_eq!(paid[1]["result"]["isError"], true);
    assert!(paid[2]["result"]["structuredContent"]["receipt"].is_string(), "{paid:?}");
    assert_eq!(paid[3]["error"]["code"], -32602);
    let text = "hello 한글\nadd deposit eve 100";
    let reply = run(
        bob,
        vec![
            ("give", json!({"id":"n.p","text":text})),
            ("read", json!({"id":"n.p"})),
            ("balances", json!({"people":["eve"]})),
        ],
    );
    assert_eq!(reply[1]["result"]["structuredContent"]["value"], text, "{reply:?}");
    assert_eq!(reply[2]["result"]["structuredContent"]["accounts"]["eve"]["earned"], 0);
}

#[test]
fn cursor_reads_remaining_offers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-pages-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut ledger = String::from("deposit ann 1000\n");
    for i in 0..51 {
        ledger.push_str(&format!("offer p{i} ann 5\n"));
    }
    fs::write(dir.0.join("market.deals"), ledger).unwrap();
    for (name, mut args, field) in [("offers", json!({}), "offers"), ("balance", json!({"who":"ann"}), "held")] {
        for n in [50, 1] {
            let r = session(&dir.0, &[], vec![(name, args.clone())]);
            let page = &r[0]["result"]["structuredContent"];
            assert_eq!(page[field].as_array().map(Vec::len), Some(n), "{r:?}");
            args["cursor"] = page["next_cursor"].clone();
            assert_eq!(args["cursor"].is_null(), n == 1);
        }
    }
}

#[test]
fn usage_counts_only_settled_jobs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-usage-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit ann 100\npay ann bob 10 transfer\n").unwrap();
    let usage = ("usage", json!({"payer":"ann"}));
    let initial = session(
        &dir.0,
        &["--as", "ann"],
        vec![("want", json!({"id":"job","reward":7,"rules":"starts hello"})), usage.clone()],
    );
    let before = &initial[1]["result"]["structuredContent"];
    assert_eq!(before["paid_jobs"], 0);
    assert!(before["last_paid_day"].is_null());
    let reply = session(&dir.0, &["--as", "bob"], vec![("give", json!({"id":"job","text":"hello"}))]);
    assert!(reply[0]["result"]["structuredContent"]["receipt"].is_string());
    let r = session(&dir.0, &[], vec![usage, ("usage", json!({"payer":"bob"}))]);
    assert_eq!(
        r[0]["result"]["structuredContent"],
        json!({"payer":"ann","day":0,"gross_rewards":7,"last_paid_day":0,"paid_jobs":1})
    );
    assert_eq!(r[1]["result"]["structuredContent"]["paid_jobs"], 0);
}

#[test]
fn a_reviewed_demand_is_paid_once_and_buys_a_report() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demands-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit pool 100\n").unwrap();
    let call = |opts: &[&str], tool, args| session(&dir.0, opts, vec![(tool, args)]).remove(0);
    let mina = &["--as", "mina"][..];
    let seller = &["--as", "seller"][..];
    let sponsor = &["--sponsor", "pool"][..];
    let ask = json!({"id":"c","text":"PDF 보고서가 필요해요"});
    let review = json!({"id":"c","reward":100});
    assert_eq!(call(&[], "complain", ask.clone())["error"]["code"], -32602);
    assert_eq!(call(sponsor, "complain", ask.clone())["error"]["code"], -32602);
    assert_eq!(call(sponsor, "give", json!({"id":"x","text":"x"}))["error"]["code"], -32602);
    for text in ["  ", "bad\ncomplaint c by seller", "~private", "injected\""] {
        assert_eq!(call(mina, "complain", json!({"id":"bad","text":text}))["result"]["isError"], true);
    }
    assert_eq!(call(mina, "complain", ask)["result"]["structuredContent"]["status"], "published");
    assert_eq!(call(mina, "review_reward", review.clone())["error"]["code"], -32602);
    assert_eq!(call(&["--sponsor", "mina"], "review_reward", review.clone())["result"]["isError"], true);
    let preview = call(sponsor, "review_reward", review.clone());
    let q = &preview["result"]["structuredContent"];
    assert_eq!(q["net"], 95, "{preview:?}");
    assert_eq!(q["author"], "mina");
    let pay = |reward| json!({"id":"c","reward":reward,"review_id":q["review_id"]});
    assert_eq!(call(mina, "reward_demand", pay(100))["error"]["code"], -32602);
    assert_eq!(call(sponsor, "reward_demand", pay(90))["result"]["isError"], true);
    assert_eq!(call(sponsor, "reward_demand", pay(100))["result"]["structuredContent"]["status"], "paid");
    let file = dir.0.join("market.deals");
    let paid = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("{paid}deposit pool 100\n")).unwrap();
    assert_eq!(call(sponsor, "reward_demand", pay(100))["result"]["isError"], true);
    let duplicate = call(seller, "complain", json!({"id":"d","text":"pdf   보고서가 필요해요"}));
    assert_eq!(duplicate["result"]["structuredContent"]["author"], "seller");
    assert_eq!(call(sponsor, "review_reward", json!({"id":"d","reward":90}))["result"]["isError"], true);
    assert!(call(mina,"want",json!({"id":"report","reward":60,"rules":"starts PDF"}))["result"]["structuredContent"]["receipt"].is_string());
    assert_eq!(call(seller, "give", json!({"id":"report","text":"wrong"}))["result"]["isError"], true);
    assert!(
        call(seller, "give", json!({"id":"report","text":"PDF report"}))["result"]["structuredContent"]["receipt"]
            .is_string()
    );
    let r = call(&[], "balances", json!({"people":["pool","mina","seller"]}));
    let accounts = &r["result"]["structuredContent"]["accounts"];
    assert_eq!(accounts["mina"]["earned"], 35);
    assert_eq!(accounts["seller"]["earned"], 57);
    assert_eq!(accounts["pool"]["earned"], 100);
}

#[test]
fn directed_work_rejects_an_earlier_rival_and_exposes_the_fee() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-maker-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit mina 30\n").unwrap();
    let want = |maker| ("want", json!({"id":"order","rules":"starts OCR","reward":30,"maker":maker}));
    let r = session(
        &dir.0,
        &["--as", "mina"],
        vec![want("seller rival"), want("mina"), want("seller"), ("claim", json!({"id":"order"}))],
    );
    assert_eq!(r[0]["error"]["code"], -32602);
    assert_eq!(r[1]["result"]["isError"], true);
    let offer = &r[3]["result"]["structuredContent"];
    assert_eq!(offer["by"], "seller", "{r:?}");
    assert_eq!(offer["if_paid"], json!({"gross":30,"fee":2,"net":28}));
    let give = ("give", json!({"id":"order","text":"OCR summary"}));
    let r = session(&dir.0, &["--as", "rival"], vec![give.clone()]);
    assert_eq!(r[0]["result"]["isError"], true);
    let r = session(
        &dir.0,
        &["--as", "seller"],
        vec![("rules", json!({"proof":offer["proof"]})), give, ("balance", json!({"who":"seller"}))],
    );
    assert_eq!(r[0]["result"]["structuredContent"]["value"], "starts OCR");
    assert_eq!(r[2]["result"]["structuredContent"]["has"], 28);
}

#[test]
fn bulk_reads_match_individual_results_including_duplicates_and_errors() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-bulk-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(
        dir.0.join("market.needs"),
        "product p by bob gives x cost=5\nneed n by ann wants x\nneed poor by cy wants x\n",
    )
    .unwrap();
    let initial = "deposit ann 100\ndeposit bob 100\noffer a ann 5 bob\npay ann bob 10 transfer\n";
    let file = dir.0.join("market.deals");
    fs::write(&file, initial).unwrap();
    let calls = vec![
        ("claims", json!({"ids":["a","bad","a","transfer"]})),
        ("claim", json!({"id":"a"})),
        ("claim", json!({"id":"bad"})),
        ("claim", json!({"id":"transfer"})),
        ("quotes", json!({"needs":["n","bad","n","poor"]})),
        ("quote", json!({"need":"n"})),
        ("quote", json!({"need":"bad"})),
        ("quote", json!({"need":"poor"})),
        ("activity", json!({"payers":["ann","bob","ann"]})),
        ("usage", json!({"payer":"ann"})),
        ("usage", json!({"payer":"bob"})),
        ("quotes", json!({"needs":vec!["n";65]})),
        ("claims", json!({"ids":["a","a bob"]})),
        ("activity", json!({"payers":[]})),
    ];
    let replies = session(&dir.0, &[], calls);
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in [0, 4] {
        let items = &result(i)["items"];
        assert_eq!(items[0], *result(i + 1));
        assert_eq!(items[1]["error"], replies[i + 2]["result"]["content"][0]["text"]);
        assert_eq!(items[2], items[0]);
        assert_eq!(items[3], *result(i + 3));
        assert_eq!(
            serde_json::from_str::<Value>(replies[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap(),
            *result(i)
        );
    }
    assert_eq!(result(0)["items"][0]["if_paid"]["net"], 4);
    assert!(result(4)["items"][0]["quote_id"].is_string());
    assert!(result(4)["items"][3]["refused"].is_string());
    assert_eq!(result(8)["items"], json!([result(9), result(10), result(9)]));
    for r in &replies[11..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(file).unwrap(), initial);
}

#[test]
fn work_is_affordable_ranked_and_read_only() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-work-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 500\ndeposit a 44\noffer own a 20\ncancel own a\noffer high p 12 a\noffer exact p 11 a\noffer other p 50 b\noffer low p 6\noffer gone p 40\ncancel gone p\n").unwrap();
    let want = |id, reward| ("want", json!({"id":id,"reward":reward,"rules":"starts hello"}));
    let r = session(&dir.0, &["--as", "p"], vec![want("check1", 20), want("check2", 9)]);
    assert!(r.iter().all(|x| x["result"]["structuredContent"].is_object()), "{r:?}");
    let before = fs::read(&path).unwrap();
    let query = ("work", json!({"who":"a"}));
    let r = session(
        &dir.0,
        &[],
        vec![
            query.clone(),
            ("work", json!({"who":"a","limit":1})),
            ("work", json!({"who":"p"})),
            ("work", json!({"who":"poor"})),
            ("work", json!({"who":"a","limit":0})),
            ("work", json!({"who":"a","limit":51})),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    let ids = |i| page(i)["items"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(ids(0), ["check1", "exact", "check2", "low"]);
    assert_eq!(ids(1), ["check1"]);
    assert!(ids(2).is_empty());
    assert_eq!(ids(3), ["check1", "check2"]);
    assert_eq!(page(0)["more"], false);
    assert_eq!(page(1)["more"], true);
    assert_eq!(page(0)["rules"].as_object().unwrap().len(), 1);
    let rows = &page(0)["items"];
    assert_eq!(page(0)["rules"][rows[0]["proof"].as_str().unwrap()], "starts hello");
    assert_eq!(rows[0]["bond"], 0);
    assert_eq!(rows[1]["bond"], 44);
    assert_eq!(rows[1]["assigned"], true);
    assert_eq!(rows[1]["net"], 10);
    for reply in &r[4..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(before, fs::read(&path).unwrap());
    let preview = |id, who, text| ("preview", json!({"id":id,"who":who,"text":text}));
    let yes = preview("check1", "poor", "hello");
    let r = session(
        &dir.0,
        &[],
        vec![
            yes.clone(),
            preview("check1", "poor", "bye"),
            preview("check1", "p", "hello"),
            preview("exact", "a", "hello"),
            preview("other", "a", "hello"),
        ],
    );
    assert_eq!(r[0]["result"]["structuredContent"]["matches"], true);
    assert_eq!(r[1]["result"]["structuredContent"]["matches"], false);
    assert!(r[2..].iter().all(|v| v["result"]["isError"] == true));
    assert_eq!(before, fs::read(&path).unwrap());
    let r = session(&dir.0, &["--as", "poor"], vec![("give", json!({"id":"check1","text":"hello"})), query, yes]);
    assert_eq!(r[2]["result"]["isError"], true);
    assert_eq!(r[1]["result"]["structuredContent"]["items"][0]["id"], "exact");
}
