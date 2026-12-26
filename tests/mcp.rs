use serde_json::{Value, json};
#[path = "mcp/reward_path.rs"]
mod reward_path;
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
    session_after(dir, options, calls, |_| {})
}

fn session_after(dir: &Path, options: &[&str], calls: Vec<(&str, Value)>, mut after: impl FnMut(usize)) -> Vec<Value> {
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
            None => 47,
            Some(&"--sponsor") => 51,
            Some(&"--buyer" | &"--ledger-buyer") => 12,
            _ => 66,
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
            after(id);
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
    let ask = json!({"id":"c","text":"PDF 보고서가 필요해요","public":true});
    let review = json!({"id":"c","reward":100});
    assert_eq!(call(&[], "complain", ask.clone())["error"]["code"], -32602);
    assert_eq!(call(sponsor, "complain", ask.clone())["error"]["code"], -32602);
    assert_eq!(call(sponsor, "give", json!({"id":"x","text":"x"}))["error"]["code"], -32602);
    for text in ["  ", "bad\ncomplaint c by seller", "~private", "injected\""] {
        assert_eq!(call(mina, "complain", json!({"id":"bad","text":text,"public":true}))["result"]["isError"], true);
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
    let duplicate = call(seller, "complain", json!({"id":"d","text":"pdf   보고서가 필요해요","public":true}));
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

#[test]
fn one_draft_checks_many_orders_and_only_publishes_the_selected_group() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let text = "보고서\ndeposit maker 5000";
    let digest = deals::hash(text.as_bytes());
    fs::write(&path,format!("deposit p 500\ndeposit maker 100\noffer a p 21 maker sha256-{digest}\noffer b p 11 sha256-{digest}\noffer private p 3 other sha256-{digest}\noffer own maker 5 sha256-{digest}\noffer judged p 5\n")).unwrap();
    let order = |id, rules| ("want", json!({"id":id,"reward":7,"rules":rules}));
    let run = |opts: &[&str], calls| session(&dir.0, opts, calls);
    let created = run(&["--as", "p"], vec![order("yes", "starts 보고서"), order("no", "starts different")]);
    assert!(created.iter().all(|r| r["result"]["structuredContent"].is_object()));
    let initial = fs::read(&path).unwrap();
    let preview = |ids: Vec<&str>| ("previews", json!({"who":"maker","ids":ids,"text":text}));
    let give = |ids: Vec<&str>| ("give_many", json!({"ids":ids,"text":text}));
    let orders = vec!["a", "private", "own", "judged", "missing", "no", "yes", "b", "a"];
    let mut queries = vec![preview(orders.clone())];
    queries.extend(orders.iter().map(|id| ("preview", json!({"id":id,"who":"maker","text":text}))));
    let replies = run(&[], queries);
    let rows = replies[0]["result"]["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(rows.len(), orders.len());
    for ((row, reply), id) in rows.iter().zip(&replies[1..]).zip(orders) {
        assert_eq!(row["id"], id);
        if reply["result"]["isError"] == true {
            assert_eq!(row["error"], reply["result"]["content"][0]["text"]);
        } else {
            assert_eq!(*row, reply["result"]["structuredContent"]);
        }
    }
    assert_eq!(rows[0]["matches"], true);
    assert!(rows[1..5].iter().all(|row| row["error"].is_string()));
    assert_eq!(rows[5]["matches"], false);
    assert_eq!(rows[6]["matches"], true);
    let selected = give(vec!["a", "yes"]);
    let maker = &["--as", "maker"][..];
    for opts in [&[][..], &["--sponsor", "p"][..]] {
        assert_eq!(run(opts, vec![selected.clone()])[0]["error"]["code"], -32602);
    }
    let bad = run(
        maker,
        vec![
            give(vec!["a", "no"]),
            give(vec!["a", "judged"]),
            give(vec!["a", "a"]),
            give(vec!["a", "private"]),
            give(vec!["a", "own"]),
            give(vec!["a", "missing"]),
            give(vec!["a"; 65]),
            preview(vec!["a"; 257]),
            preview(vec![]),
            give(vec!["a\nday"]),
            ("give_many", json!({"ids":["a"],"who":"other","text":text})),
        ],
    );
    assert!(bad[..6].iter().all(|r| r["result"]["isError"] == true), "{bad:?}");
    assert!(bad[6..].iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(fs::read(&path).unwrap(), initial);
    let r = run(
        maker,
        vec![
            selected.clone(),
            selected,
            give(vec!["b", "a"]),
            preview(vec!["a", "b"]),
            ("read", json!({"id":"a"})),
            ("balances", json!({"people":["maker"]})),
        ],
    );
    assert_eq!(
        r[0]["result"]["structuredContent"],
        json!({"status":"paid","ids":["a","yes"],"who":"maker","gross":28,"fee":3,"net":25})
    );
    assert!(r[1..3].iter().all(|r| r["result"]["isError"] == true));
    let after = &r[3]["result"]["structuredContent"]["items"];
    assert!(after[0]["error"].is_string());
    assert_eq!(after[1]["matches"], true);
    assert_eq!(r[4]["result"]["structuredContent"]["value"], text);
    assert_eq!(r[5]["result"]["structuredContent"]["accounts"]["maker"]["earned"], 120);
    assert_eq!(fs::read_to_string(path).unwrap().lines().filter(|s| s.starts_with("prove ")).count(), 2);
}

#[test]
fn overlapping_signed_deliveries_pay_only_one_group() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-race-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let market = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(&dir.0)
            .args(args)
            .env("LINES_CACHE", dir.0.join("setup"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    market(&["key", "buyer"]);
    market(&["key", "maker"]);
    market(&["add", "deposit buyer 100"]);
    for id in ["a", "b", "c"] {
        market(&["want", id, "buyer", "11", "starts ok"]);
    }
    let submit = |ids| {
        session(
            &dir.0,
            &["--as", "maker"],
            vec![("give_many", json!({"ids":ids,"text":"ok","min_total_earned":20,"reuse":true}))],
        )
        .remove(0)
    };
    let replies = std::thread::scope(|scope| {
        let r = scope.spawn(|| submit(["a", "b"]));
        let s = submit(["c", "b"]);
        [r.join().unwrap(), s]
    });
    assert_eq!(
        replies.iter().filter(|r| r["result"]["structuredContent"]["status"] == "paid").count(),
        1,
        "{replies:?}"
    );
    assert_eq!(replies.iter().filter(|r| r["result"]["isError"] == true).count(), 1);
    let file = fs::read_to_string(dir.0.join("market.deals")).unwrap();
    for event in ["prove ", "reuse "] {
        assert_eq!(file.lines().filter(|s| s.starts_with(event) && s.contains(" ~")).count(), 1);
    }
    let r =
        session(&dir.0, &[], vec![("claims", json!({"ids":["a","b","c"]})), ("balances", json!({"people":["maker"]}))]);
    let rows = r[0]["result"]["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(rows[1]["phase"], "paid");
    assert_eq!(rows.iter().filter(|row| row["phase"] == "offered").count(), 1);
    assert_eq!(r[1]["result"]["structuredContent"]["accounts"]["maker"]["earned"], 20);
    market(&["want", "later", "buyer", "11", "starts ok"]);
    let later = session(
        &dir.0,
        &["--as", "maker"],
        vec![("reuse_many", json!({"source":"b","ids":["later"],"min_total_earned":10}))],
    );
    assert_eq!(later[0]["result"]["structuredContent"]["earned"], 10);
    let log = fs::read_to_string(dir.0.join("market.deals")).unwrap();
    assert!(log.lines().last().unwrap().starts_with("reuse later maker b ~"));
    let read = session(&dir.0, &["--as", "buyer"], vec![("read", json!({"id":"later"}))]);
    assert_eq!(read[0]["result"]["structuredContent"]["value"], "ok");
}

#[test]
fn draft_market_scan_pages_past_misses_and_estimates_real_settlement() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-match-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let text = "공개 보고서";
    let yes = format!("sha256-{}", deals::hash(text.as_bytes()));
    let no = format!("sha256-{}", deals::hash(b"other"));
    let mut initial = "deposit p 100000\ndeposit maker 100\ngrant m 8\ndeposit m 20\ngrant f 30\n".to_string();
    initial += &format!("offer own maker 90 {yes}\noffer other p 80 rival {yes}\noffer bond p 60 maker\n");
    for i in 0..255 {
        initial += &format!("offer miss{i} p 50 {no}\n");
    }
    initial += &format!("offer free f 30 maker {yes}\noffer mixed m 21 {yes}\noffer fixed p 11 maker {yes}\n");
    fs::write(&path, &initial).unwrap();
    let run = |calls| session(&dir.0, &[], calls);
    let query = |limit, min| ("match_work", json!({"who":"maker","text":text,"limit":limit,"min_earned":min}));
    let first = run(vec![
        query(10, 0),
        query(0, 0),
        query(1, -1),
        query(1, 1000000001),
        ("match_work", json!({"who":"maker","text":"x".repeat(4097)})),
    ]);
    let page = &first[0]["result"]["structuredContent"];
    assert_eq!(page["scanned"], 256);
    assert_eq!(page["items"], json!([]));
    assert!(page["next_cursor"].is_string() && page.get("revision").is_none());
    let linked = reward_path::linked_draft(&dir.0, query(10, 0).1);
    assert!(first[1..4].iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(first[4]["result"]["isError"], true);
    let next = |cursor: &Value, limit, min| {
        let mut q = query(limit, min);
        q.1["cursor"] = cursor.clone();
        q
    };
    let after = |limit, min| next(&page["next_cursor"], limit, min);
    let r = run(vec![after(1, 0), after(10, 0), after(10, 11), after(10, 14)]);
    let get = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(get(0)["items"][0]["id"], "free");
    assert_eq!(get(0)["earned"], 0);
    let rest = run(vec![next(&get(0)["next_cursor"], 10, 0)]);
    assert_eq!(rest[0]["result"]["structuredContent"]["items"][0]["id"], "mixed");
    assert_eq!(get(1)["items"].as_array().unwrap().len(), 3);
    assert_eq!(linked["items"], get(1)["items"]);
    assert!(get(1)["next_cursor"].is_null());
    assert_eq!(get(1)["net"], 57);
    assert_eq!(get(1)["earned"], 23);
    assert_eq!(get(2)["items"].as_array().unwrap().len(), 1);
    assert_eq!(get(2)["items"][0]["id"], "mixed");
    assert_eq!(get(2)["earned"], 13);
    assert_eq!(get(3)["items"], json!([]));
    assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    let paid = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("give_many", json!({"ids":["free","mixed","fixed"],"text":text})),
            ("balances", json!({"people":["maker"]})),
            after(10, 0),
        ],
    );
    for field in ["gross", "fee", "net"] {
        assert_eq!(paid[0]["result"]["structuredContent"][field], get(1)[field]);
    }
    assert_eq!(paid[1]["result"]["structuredContent"]["accounts"]["maker"], json!({"free":34,"earned":33}));
    assert_eq!(paid[2]["result"]["structuredContent"]["items"], json!([]));
}

#[test]
fn wrapped_matches_preserve_exact_bytes_and_original_indices() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-wrap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let prefix = "시작 한";
    let suffix = "서 끝";
    let full = format!("{prefix}글 보고{suffix}");
    let rule = "has 한글 보고서".as_bytes();
    fs::write(
        &path,
        format!(
            "deposit p 1000\ncheck {}\noffer a p 80 check-{}\noffer b p 70 maker sha256-{}\n",
            lines::to_hex(rule),
            deals::hash(rule),
            deals::hash(full.as_bytes())
        ),
    )
    .unwrap();
    let query = |text: Value| ("match_work", json!({"who":"maker","text":text,"revision":"latest"}));
    let mut wrapped = json!({"wrap":[prefix,suffix],"texts":["no","no","글 보고","글 보고"]});
    let mut calls = vec![
        query(json!([format!("{prefix}no{suffix}"), format!("{prefix}no{suffix}"), full, full])),
        query(wrapped.clone()),
        query(json!({"wrap":["a".repeat(4092),"!"],"texts":["한"]})),
        query(json!({"wrap":["a".repeat(4092),"!"],"texts":["한","한","한!"]})),
    ];
    for value in [json!([""]), json!(null), json!(["", 2]), json!(["", "", ""])] {
        wrapped["wrap"] = value;
        calls.push(query(wrapped.clone()));
    }
    calls.push(query(json!({"wrap":["",""],"texts":["x"],"extra":1})));
    calls.push(query(json!({"wrap":["",""],"texts":[]})));
    calls.push(query(json!({"texts":["x"]})));
    let replies = session(&dir.0, &[], calls);
    let page = &replies[1]["result"]["structuredContent"];
    assert_eq!(page, &replies[0]["result"]["structuredContent"]);
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert!(page["items"].as_array().unwrap().iter().all(|item| item["text_index"] == 2));
    assert!(!page.to_string().contains(prefix));
    assert_eq!(replies[2]["result"]["structuredContent"]["scanned"], 2);
    assert!(replies[3]["result"]["content"][0]["text"].as_str().unwrap().contains("text.texts[2]"));
    assert!(replies[4..].iter().all(|r| r["error"]["code"] == -32602));
}

#[test]
fn match_variants_keep_first_text_once_and_resume_before_unchecked_rules() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-variants-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit p 1000\n");
    for (id, price, rule) in [("a", 80, "has miss"), ("b", 70, "has skip"), ("c", 60, "has 한"), ("d", 50, "has 한")]
    {
        if id != "d" {
            data += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
        }
        data += &format!("offer {id} p {price} maker check-{}\n", deals::hash(rule.as_bytes()));
    }
    data += &format!("offer e p 40 sha256-{}\n", deals::hash(b"same"));
    fs::write(&path, &data).unwrap();
    let mut texts: Vec<_> = (0..128).map(|i| format!("no{i}")).collect();
    texts[3] = "same".into();
    texts[127] = "same".into();
    texts[5] = "한글".into();
    texts[6] = "한".into();
    let request = |text: Value| ("match_work", json!({"who":"maker","text":text,"revision":"latest"}));
    let run = |calls| session(&dir.0, &[], calls);
    let mut bad = json!(texts);
    bad[127] = json!("한".repeat(1366));
    let first = run(vec![
        request(json!(texts)),
        request(json!([])),
        request(json!(vec!["x"; 129])),
        request(json!(["x", ""])),
        request(json!(["x", null])),
        request(bad),
    ]);
    let page = &first[0]["result"]["structuredContent"];
    assert_eq!(page["scanned"], 2);
    assert_eq!(page["items"], json!([]));
    assert!(page["next_cursor"].is_string());
    assert!(first[1..5].iter().all(|r| r["error"]["code"] == -32602));
    assert!(first[5]["result"]["content"][0]["text"].as_str().unwrap().contains("text[127]"));
    let mut duplicates = json!(vec!["no"; 128]);
    duplicates[101] = json!("한");
    duplicates[127] = json!("한");
    let dup = run(vec![request(duplicates)]);
    let all = &dup[0]["result"]["structuredContent"];
    assert_eq!(all["scanned"], 5);
    assert_eq!(all["items"][0]["text_index"], 101);
    assert!(all["next_cursor"].is_null());
    let mut next = request(json!(texts));
    next.1["cursor"] = page["next_cursor"].clone();
    next.1["revision"] = page["revision"].clone();
    let rows = run(vec![next, request(json!("한글")), request(json!("same"))]);
    let page = |i: usize| &rows[i]["result"]["structuredContent"];
    assert_eq!(page(0)["scanned"], 3);
    assert!(page(0)["next_cursor"].is_null());
    assert_eq!(page(0)["gross"], 150);
    assert_eq!(page(0)["items"].as_array().unwrap().len(), 3);
    for (j, (r, k, index)) in [(1, 0, 5), (1, 1, 5), (2, 0, 3)].into_iter().enumerate() {
        let mut expected = page(r)["items"][k].clone();
        expected["text_index"] = json!(index);
        assert_eq!(page(0)["items"][j], expected);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
}

#[test]
fn plan_separates_contested_orders_and_aggregates_each_payer_before_costs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plan-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit maker 200\ndeposit alice 500\ngrant bob 8\ndeposit bob 20\ngrant pool 30\n");
    for rule in ["starts report", "starts other"] {
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        data += &format!("check {hex}\n");
    }
    let rule = format!("check-{}", deals::hash(b"starts report"));
    let other = format!("check-{}", deals::hash(b"starts other"));
    let digest = format!("sha256-{}", deals::hash(b"report"));
    data += &format!(
        "offer mine maker 100 {rule}\noffer digest alice 90 {digest}\noffer rival alice 120 rival {rule}\noffer judged alice 100 maker\noffer open alice 70 {other}\noffer a alice 21 maker {rule}\noffer b bob 21 maker {rule}\noffer c alice 11 {rule}\noffer gift pool 30 {rule}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &[], calls);
    let plan = |cost| ("plan_work", json!({"who":"maker","cost":cost}));
    let result = run(vec![
        plan(32i64),
        plan(0),
        plan(256_000_000_000),
        plan(-1),
        plan(256_000_000_001),
        ("plan_work", json!({"who":"maker"})),
        ("plan_work", json!({"who":"maker","cost":0,"scan":257})),
        ("plan_work", json!({"who":"maker","cost":0,"scan":0})),
        ("plan_work", json!({"who":"maker","cost":0.5})),
        ("plan_work", json!({"who":"maker","cost":32,"scan":2})),
    ]);
    let page = |i: usize| &result[i]["result"]["structuredContent"];
    assert_eq!(page(0)["scanned"], 7);
    assert_eq!(page(0)["skipped"], 2);
    assert!(page(0)["next_cursor"].is_null());
    let groups = page(0)["items"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(
        groups[0],
        json!({"proof":rule,"rules":"starts report","assigned_ids":["a","b"],"open_ids":["gift","c"],
        "payers":3,"earned_by_payer":{"alice":29,"bob":13,"pool":0},"gross":83,"fee":7,"net":76,"earned":42,"margin":10,"assigned_margin":0,"margin_without_largest_payer":-19})
    );
    assert_eq!(groups[1]["margin"], 34);
    assert_eq!(groups[1]["assigned_margin"], -32);
    assert_eq!(groups[1]["margin_without_largest_payer"], -32);
    assert_eq!(page(1)["items"][0]["margin"], 42);
    assert_eq!(page(2)["items"][0]["margin"], -255_999_999_958i64);
    assert!(result[3..9].iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(page(9)["items"], json!([]));
    let demand = run(vec![
        ("demand", json!({"who":"maker","cost":32,"limit":1})),
        ("demand", json!({"who":"maker","cost":32,"cursor":"bad"})),
        ("demand", json!({"who":"maker","cost":32,"limit":0})),
    ]);
    assert_eq!(
        demand[0]["result"]["structuredContent"],
        json!({"day":0,"who":"maker","cost":32,
        "scanned":7,"skipped":2,"groups":2,"items":[{"proof":rule,"rules":"starts report",
        "assigned":2,"open":2,"paying_accounts":2,"payers":3,"gross":83,"fee":7,"net":76,
        "earned":42,"margin":10,"assigned_margin":0,"margin_without_largest_payer":-19}]})
    );
    assert!(demand[1..].iter().all(|r| r["error"]["code"] == -32602));
    let rest = run(vec![("plan_work", json!({"who":"maker","cost":32,"cursor":page(9)["next_cursor"]}))]);
    assert_eq!(rest[0]["result"]["structuredContent"]["items"], page(0)["items"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let replies = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("give_many", json!({"ids":["a","b","gift","c"],"text":"report"})),
            ("balances", json!({"people":["maker"]})),
            plan(32),
        ],
    );
    for field in ["fee", "gross", "net"] {
        assert_eq!(replies[0]["result"]["structuredContent"][field], groups[0][field]);
    }
    assert_eq!(replies[1]["result"]["structuredContent"]["accounts"]["maker"], json!({"earned":142,"free":34}));
    assert_eq!(replies[2]["result"]["structuredContent"]["items"], json!([groups[1]]));
}

#[test]
fn plans_keep_large_rewards_and_repeated_payers_across_pages() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plan-pages-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash(b"has x");
    let mut data = "check 6861732078\n".to_string();
    for n in 0..257 {
        data += &format!("deposit buyer 1000000000\noffer j{n:03} buyer 1000000000 check-{proof}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let read = |args| session(&dir.0, &[], vec![("plan_work", args)])[0]["result"]["structuredContent"].clone();
    let first = read(json!({"who":"maker","cost":1}));
    let second = read(json!({"who":"maker","cost":1,"cursor":first["next_cursor"]}));
    assert_eq!(first["scanned"], 256);
    assert_eq!(second["scanned"], 1);
    assert!(second["next_cursor"].is_null());
    let a = &first["items"][0];
    let b = &second["items"][0];
    assert_eq!(a["open_ids"][255], "j255");
    assert_eq!(b["open_ids"][0], "j256");
    assert_eq!(a["earned_by_payer"]["buyer"], 243_200_000_000u64);
    assert_eq!(a["margin"], 243_199_999_999u64);
    assert_eq!(b["margin"], 949_999_999);
    assert_eq!(a["margin_without_largest_payer"], -1);
    assert_eq!(b["proof"], a["proof"]);
    let reply = session(&dir.0, &[], vec![("demand", json!({"who":"maker","cost":1}))]);
    let g = &reply[0]["result"]["structuredContent"]["items"][0];
    assert_eq!(g["margin"], 244_149_999_999u64);
    assert_eq!(g["margin_without_largest_payer"], -1);
    assert_eq!(g["open"], 257);
}

#[test]
fn demand_charges_once_across_pages_and_refreshes_after_cancellation() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = deals::hash(b"has x");
    let mut data = "check 6861732078\n".to_string();
    for n in 0..257 {
        data += &format!("deposit p{n} 10\noffer j{n} p{n} 10 check-{proof}\n");
    }
    for (orders, margin) in [(257, 313), (256, 304)] {
        fs::write(&path, &data).unwrap();
        let reply = session(&dir.0, &[], vec![("demand", json!({"who":"maker","cost":2000}))]);
        let g = &reply[0]["result"]["structuredContent"]["items"][0];
        assert_eq!(g["open"], orders);
        assert_eq!(g["paying_accounts"], orders);
        assert_eq!(g["margin"], margin);
        assert_eq!(g["margin_without_largest_payer"], margin - 9);
        assert_eq!(fs::read_to_string(&path).unwrap(), data);
        data += "cancel j0 p0\n";
    }
}

#[test]
fn earnings_replay_only_the_selected_makers_settled_rewards() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-earned-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = deals::hash(b"x");
    let mut data = format!(
        "grant p 8\ndeposit p 1000\ndeposit maker 1000 start\noffer a p 21 sha256-{hash}\nprove a maker 78\noffer b p 11\nclaim b maker\naccept b p\npay p maker 20 gift\noffer theirs p 21 sha256-{hash}\nprove theirs rival 78\ngrant q 10\noffer gone q 10\nclaim gone maker\nseason\naccept gone q\nwithdraw maker 20 out\noffer c p 20 maker\noffer pending p 5\nclaim pending maker\noffer dispute p 5\nclaim dispute maker\ndispute dispute p\noffer cancelled p 5\ncancel cancelled p\n"
    );
    data.push_str(&"deposit spare 1\n".repeat(1024));
    fs::write(&path, &data).unwrap();
    let report = (
        "earnings",
        json!({"who":"maker","ids":["a","pending","missing","start","gift","b","theirs","gone","c","cancelled","out","dispute"],"cost":24}),
    );
    let query = || {
        session(
            &dir.0,
            &[],
            vec![
                report.clone(),
                ("claims", json!({"ids":["a","b","gone","gift","pending"]})),
                ("earnings", json!({"who":"maker","ids":["a","a"],"cost":0})),
                ("earnings", json!({"who":"maker","ids":[],"cost":0})),
                ("earnings", json!({"who":"maker","ids":vec!["x";257],"cost":0})),
            ],
        )
    };
    let r = query();
    assert_eq!(r, query(), "snapshot replay");
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    assert_eq!(
        r[0]["result"]["structuredContent"],
        json!({"who":"maker","day":0,"gross":32,"fee":3,"net":29,"earned":23,"free":6,"cost":24,"margin":-1,
        "ids_by_status":{"paid":["a","b"],"open":["pending"],"missing":["missing"],"transfer":["start","gift","out"],"other_maker":["theirs"],"zero_net":["gone"],"offered":["c"],"cancelled":["cancelled"],"disputed":["dispute"]}})
    );
    let ids: Vec<_> = report.1["ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap()).collect();
    let compact = session(&dir.0, &[], vec![("earnings", json!({"who":"maker","ids":ids.join(" "),"cost":24}))]);
    let mut decoded = compact[0]["result"]["structuredContent"].clone();
    let codes = decoded.as_object_mut().unwrap().remove("codes").unwrap();
    let legend = decoded.as_object_mut().unwrap().remove("legend").unwrap();
    assert_eq!(codes.as_str().unwrap().len(), ids.len());
    let mut groups = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for (id, code) in ids.into_iter().zip(codes.as_str().unwrap().chars()) {
        groups.entry(legend[code.to_string()].as_str().unwrap()).or_default().push(id);
    }
    decoded["ids_by_status"] = json!(groups);
    assert_eq!(decoded, r[0]["result"]["structuredContent"]);
    let rows = &r[1]["result"]["structuredContent"]["items"];
    assert_eq!(rows[0]["paid"], json!({"gross":21,"fee":2,"net":19,"earned":13,"free":6,"day":0}));
    assert_eq!(rows[1]["paid"]["earned"], 10);
    assert_eq!(rows[2]["paid"]["net"], 0);
    assert!(rows[3].get("paid").is_none() && rows[4].get("paid").is_none());
    assert_eq!(r[2]["result"]["isError"], true);
    for reply in &r[3..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    fs::write(&path, data + "day\naccept pending p\n").unwrap();
    let updated = query();
    let receipt = &updated[0]["result"]["structuredContent"];
    assert_eq!(receipt["margin"], 3);
    assert_eq!(receipt["ids_by_status"]["paid"], json!(["a", "pending", "b"]));
    assert_eq!(updated[1]["result"]["structuredContent"]["items"][4]["paid"]["day"], 1);
}

#[test]
fn demand_rejects_excess_keys_instead_of_ranking_a_partial_scan() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-diverse-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = "deposit p 200000\n".to_string();
    for n in 0..16000 {
        let rule = format!("has x{n}");
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        data += &format!("check {hex}\noffer j{n} p 10 check-{}\n", deals::hash(rule.as_bytes()));
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let result = session(
        &dir.0,
        &[],
        vec![
            ("demand", json!({"who":"maker","cost":1,"limit":1})),
            ("plan_work", json!({"who":"maker","cost":1,"scan":2})),
        ],
    );
    assert_eq!(result[0]["result"]["isError"], true);
    assert!(result[0]["result"]["content"][0]["text"].as_str().unwrap().contains("plan_work"));
    assert_eq!(result[1]["result"]["structuredContent"]["scanned"], 2);
}

#[test]
fn delivery_floor_survives_cancellation_and_excludes_free_rewards() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-floor-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"report"));
    let before = format!(
        "deposit p 30\noffer a p 10 maker {proof}\noffer b p 10 {proof}\noffer c p 10 {proof}\ngrant q 100\noffer gift q 100 {proof}\ncancel a p\n"
    );
    fs::write(&path, &before).unwrap();
    let run = |calls| session(&dir.0, &["--as", "maker"], calls);
    let give = |ids: Value, floor: Value| ("give_many", json!({"ids":ids,"text":"report","min_total_earned":floor}));
    let ids = json!(["b", "c", "gift"]);
    let denied = run(vec![
        give(json!(["a", "b", "c"]), json!(20)),
        give(json!(["b", "c"]), json!(20)),
        give(ids.clone(), json!(19)),
        give(json!(["gift"]), json!(1)),
        give(json!(["b", "b"]), json!(18)),
        ("give_many", json!({"ids":["b"],"text":"wrong","min_total_earned":9})),
        give(ids.clone(), json!(-1)),
        give(ids.clone(), json!(0.5)),
        give(ids.clone(), Value::Null),
        give(ids.clone(), json!(64_000_000_001u64)),
        ("match_work", json!({"who":"maker","text":"report","min_earned":1_000_000_001})),
    ]);
    assert!(denied[..6].iter().all(|r| r["result"]["isError"] == true));
    assert!(denied[6..].iter().all(|r| r["error"]["code"] == -32602));
    for r in &denied[1..3] {
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("earns 18 after fees"));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    let paid = run(vec![
        give(ids.clone(), json!(18)),
        give(ids.clone(), json!(18)),
        ("earnings", json!({"who":"maker","cost":18,"ids":ids})),
    ]);
    let receipt = &paid[0]["result"]["structuredContent"];
    assert_eq!(
        *receipt,
        json!({"who":"maker","ids":ids,"status":"paid","gross":120,"fee":7,"net":113,"earned":18,"free":95})
    );
    assert_eq!(paid[1]["result"]["isError"], true);
    for key in ["gross", "fee", "net", "earned", "free"] {
        assert_eq!(receipt[key], paid[2]["result"]["structuredContent"][key]);
    }
    assert_eq!(fs::read_to_string(path).unwrap().lines().filter(|s| s.starts_with("prove ")).count(), 3);
}

#[test]
fn delivery_floor_checks_all_64_rewards_without_truncation() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-floor-max-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let ids: Vec<_> = (0..64).map(|i| format!("j{i}")).collect();
    let proof = deals::hash(b"x");
    let data: String =
        ids.iter().map(|id| format!("deposit p 1000000000\noffer {id} p 1000000000 sha256-{proof}\n")).collect();
    fs::write(&path, data).unwrap();
    let give = |floor: u64| ("give_many", json!({"ids":ids,"text":"x","min_total_earned":floor}));
    let replies =
        session(&dir.0, &["--as", "maker"], vec![give(64_000_000_000), give(60_800_000_001), give(60_800_000_000)]);
    assert!(replies[..2].iter().all(|r| r["result"]["isError"] == true));
    assert_eq!(replies[2]["result"]["structuredContent"]["earned"], 60_800_000_000u64);
}

#[test]
fn demand_payer_order_matches_sparse_planning_for_mixed_funding() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-payer-order-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let other = format!("check-{}", deals::hash(b"has y"));
    let mut data = "check 6861732078\ncheck 6861732079\n".to_string();
    for i in 0..64 {
        data += &format!(
            "grant p{i} 10\noffer a{i} p{i} 10 maker {proof}\ndeposit p{i} 90\noffer b{i} p{i} 10 {other}\noffer c{i} p{i} 10 {proof}\noffer d{i} p{i} 20 {proof}\n"
        );
    }
    let query = |market: &str| {
        fs::write(&path, market).unwrap();
        session(&dir.0, &[], vec![("demand", json!({"who":"maker","cost":100}))])[0]["result"]["structuredContent"]
            .clone()
    };
    let dense = query(&data);
    let g = &dense["items"][0];
    assert_eq!(g["payers"], 64);
    assert_eq!(g["paying_accounts"], 64);
    assert_eq!(g["assigned_margin"], -100);
    assert_eq!(g["margin"], 64 * 28 - 100);
    assert_eq!(g["margin_without_largest_payer"], 63 * 28 - 100);
    for i in 0..64 {
        data += &format!("offer z{i} p{i} 10 other {proof}\noffer j{i} p{i} 10\n");
    }
    assert_eq!(query(&data), dense);
}

#[test]
fn compact_delivery_groups_by_proof_and_replays_after_restart() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reuse-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let text = "x한글".repeat(500);
    let digest = deals::hash(text.as_bytes());
    let check = deals::hash(b"has x");
    let data = format!(
        "check 6861732078\ndeposit p 100\ngrant q 10\noffer a p 10 maker check-{check}\noffer b p 10 sha256-{digest}\noffer c q 10 check-{check}\noffer d p 10 sha256-{digest}\n"
    );
    fs::write(&path, &data).unwrap();
    let ids = json!(["a", "b", "c", "d"]);
    let give = |body: &str, minimum: u64, reuse: Value| {
        ("give_many", json!({"ids":ids,"text":body,"reuse":reuse,"min_total_earned":minimum}))
    };
    let maker = &["--as", "maker"][..];
    let bad = session(
        &dir.0,
        maker,
        vec![give(&text, 28, json!(true)), give("x", 27, json!(true)), give(&text, 0, json!("true"))],
    );
    assert_eq!(bad[0]["result"]["isError"], true);
    assert_eq!(bad[1]["result"]["isError"], true);
    assert_eq!(bad[2]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = session(&dir.0, maker, vec![give(&text, 27, json!(true)), give(&text, 27, json!(true))]);
    assert_eq!(paid[0]["result"]["structuredContent"]["earned"], 27);
    assert_eq!(paid[0]["result"]["structuredContent"]["free"], 9);
    assert_eq!(paid[1]["result"]["isError"], true);
    let file = fs::read_to_string(&path).unwrap();
    assert_eq!(file.lines().filter(|l| l.starts_with("prove ")).count(), 2);
    assert!(file.ends_with("reuse c maker a\nreuse d maker b\n"));
    let replay = Sandbox(dir.0.join("copy"));
    fs::create_dir(&replay.0).unwrap();
    fs::write(replay.0.join("market.deals"), file).unwrap();
    let results = session(
        &replay.0,
        maker,
        vec![
            ("read", json!({"id":"c"})),
            ("read", json!({"id":"d"})),
            ("earnings", json!({"ids":ids,"who":"maker","cost":27})),
        ],
    );
    for result in &results[..2] {
        assert_eq!(result["result"]["structuredContent"]["value"], text);
    }
    assert_eq!(results[2]["result"]["structuredContent"]["margin"], 0);
}

#[test]
fn paid_source_discovery_and_delivery_preserve_proof_identity_and_the_floor() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-paid-source-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let rule = format!("check-{}", deals::hash(b"has x"));
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let mut data = format!(
        "check 6861732078\ndeposit p 50000\ngrant free 15\ndeposit maker 100\noffer src p 10 {rule}\nprove src maker 78\noffer old p 10 {rule}\nprove old rival 78\noffer mine maker 10 {rule}\noffer private p 10 rival {rule}\noffer a p 11 maker {rule}\noffer b free 15 {rule}\noffer c p 5 {rule}\noffer gone p 6 {rule}\ncancel gone p\n"
    );
    for i in 0..256 {
        data += &format!("offer miss{i} p 50 {hash}\n");
    }
    fs::write(&path, &data).unwrap();
    let find = |source| ("match_paid", json!({"who":"maker","source":source}));
    let send = |src, ids: Value, n| ("reuse_many", json!({"source":src,"ids":ids,"min_total_earned":n}));
    let ids = json!(["a", "b"]);
    let give = send("src", ids.clone(), 10);
    let run = |opts: &[&str], calls| session(&dir.0, opts, calls);
    let read = run(&[], vec![find("src"), find("old"), find("a"), find("missing"), give.clone()]);
    let first = &read[0]["result"]["structuredContent"];
    assert_eq!(first["scanned"], 256);
    assert_eq!(first["items"], json!([]));
    assert!(first["next_cursor"].is_string());
    assert!(read[1..4].iter().all(|r| r["result"]["isError"] == true));
    assert_eq!(read[4]["error"]["code"], -32602);
    let rest =
        |min| ("match_paid", json!({"who":"maker","source":"src","cursor":first["next_cursor"],"min_earned":min}));
    let page = run(&["--sponsor", "p"], vec![rest(0), rest(5), give.clone()]);
    let all = &page[0]["result"]["structuredContent"];
    assert_eq!(all["source"], "src");
    assert_eq!(all["items"].as_array().unwrap().len(), 3);
    assert_eq!(all["earned"], 14);
    assert!(all["next_cursor"].is_null());
    let filtered = &page[1]["result"]["structuredContent"]["items"];
    assert_eq!(filtered.as_array().unwrap().len(), 1);
    assert_eq!(filtered[0]["id"], "a");
    assert_eq!(page[2]["error"]["code"], -32602);
    let maker = &["--as", "maker"][..];
    let bad = run(
        maker,
        vec![
            send("src", ids.clone(), 11),
            send("old", ids.clone(), 0),
            send("a", ids.clone(), 0),
            send("src", json!(["a", "miss0"]), 0),
            send("src", json!(["a", "gone"]), 0),
            send("src", json!(["a", "a"]), 0),
            send("src", json!(["a", "mine"]), 0),
            send("src", json!(["a", "private"]), 0),
            send("src", json!(vec!["a"; 65]), 0),
            send("src\nday", ids.clone(), 0),
            ("reuse_many", json!({"source":"src","ids":ids,"text":"x"})),
            ("reuse_many", json!({"source":"src","ids":ids,"who":"rival"})),
        ],
    );
    assert!(bad[..8].iter().all(|r| r["result"]["isError"] == true));
    assert!(bad[8..].iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = run(maker, vec![give.clone(), give, ("reuse_many", json!({"source":"a","ids":["c"]}))]);
    assert_eq!(
        paid[0]["result"]["structuredContent"],
        json!({"ids":ids,"source":"src","who":"maker","status":"paid","gross":26,"fee":2,"net":24,"free":14,"earned":10})
    );
    assert_eq!(paid[1]["result"]["isError"], true);
    assert_eq!(paid[2]["result"]["structuredContent"]["earned"], 4);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{data}reuse a maker src\nreuse b maker src\nreuse c maker a\n")
    );
    let replay = run(maker, vec![("read", json!({"id":"c"})), find("b")]);
    assert_eq!(replay[0]["result"]["structuredContent"]["value"], "x");
    assert_eq!(replay[1]["result"]["structuredContent"]["items"], json!([]));
}

#[test]
fn paid_ids_fit_one_delivery_and_resume_at_order_65() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-paid-ids-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut data = format!("deposit p 1000\noffer src p 10 {proof}\nprove src maker 78\n");
    for i in 0..65 {
        data += &format!("offer j{i:02} p 10 {proof}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let query = |limit, ids| ("match_paid", json!({"source":"src","who":"maker","limit":limit,"ids_only":ids}));
    let r = session(
        &dir.0,
        &[],
        vec![
            query(64, json!(true)),
            query(64, json!(false)),
            query(65, json!(true)),
            query(64, json!(1)),
            ("match_work", json!({"who":"maker","text":"x","limit":51})),
        ],
    );
    let compact = &r[0]["result"]["structuredContent"];
    let full = &r[1]["result"]["structuredContent"];
    assert_eq!(compact["ids"], json!(full["items"].as_array().unwrap().iter().map(|x| &x["id"]).collect::<Vec<_>>()));
    assert!(compact.get("items").is_none());
    assert_eq!(compact["ids"].as_array().unwrap().len(), 64);
    for field in ["scanned", "gross", "fee", "earned", "net", "next_cursor"] {
        assert_eq!(compact[field], full[field]);
    }
    assert!(r[2..].iter().all(|row| row["error"]["code"] == -32602));
    let mut rest = query(64, json!(true));
    rest.1["cursor"] = compact["next_cursor"].clone();
    let replies = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            (
                "reuse_many",
                json!({"source":compact["source"],"ids":compact["ids"],"min_total_earned":compact["earned"]}),
            ),
            rest,
        ],
    );
    assert_eq!(replies[0]["result"]["structuredContent"]["earned"], 576);
    assert_eq!(replies[1]["result"]["structuredContent"]["ids"], json!(["j64"]));
}

#[test]
fn reuse_plan_finds_originals_and_returns_only_eligible_targets_without_a_source_id() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plan-paid-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let rule = format!("check-{}", deals::hash(b"has x"));
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let missing = format!("sha256-{}", deals::hash(b"y"));
    let mut data = format!(
        "check 6861732078\ndeposit p 50000\ndeposit maker 20\ngrant pool 50\noffer a p 10 {rule}\nprove a maker 78\noffer b p 10 {rule}\nprove b maker 7878\noffer copy p 10 {rule}\nreuse copy maker a\noffer other p 10 {rule}\nprove other rival 78\noffer file p 10 {hash}\nprove file maker 78\noffer private p 11 rival {rule}\noffer self maker 10 {rule}\noffer free pool 50 {rule}\noffer public p 20 {rule}\noffer assigned p 11 maker {rule}\noffer next p 30 {hash}\n"
    );
    for i in 0..256 {
        data += &format!("offer miss{i} p 100 {missing}\n");
    }
    fs::write(&path, &data).unwrap();
    let query = ("reuse_plan", json!({"who":"maker"}));
    let first = session(&dir.0, &[], vec![query.clone(), ("reuse_plan", json!({"who":"maker","source":"a"}))]);
    let page = &first[0]["result"]["structuredContent"];
    assert_eq!(page["scanned"], 256);
    assert_eq!(page["matched"], 0);
    assert!(page["next_cursor"].is_string());
    assert_eq!(first[1]["error"]["code"], -32602);
    let rest = |min| ("reuse_plan", json!({"who":"maker","cursor":page["next_cursor"],"min_earned":min}));
    let result = session(&dir.0, &[], vec![rest(0), rest(1), rest(20)]);
    let get = |i: usize| &result[i]["result"]["structuredContent"];
    assert_eq!(get(0)["matched"], 4);
    assert!(get(0)["next_cursor"].is_null());
    assert_eq!(
        get(0)["items"],
        json!([
            {"source":"b","ids":["free","public","assigned"],"assigned":1,"earned":29},
            {"source":"file","ids":["next"],"assigned":0,"earned":28}
        ])
    );
    assert_eq!(get(1)["items"][0]["ids"], json!(["public", "assigned"]));
    assert_eq!(get(2)["items"], json!([get(0)["items"][1]]));
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let ranked = session(&dir.0, &[], vec![("reuse_top", json!({"who":"maker","unit_cost":9,"revision":"latest"}))]);
    let top = &ranked[0]["result"]["structuredContent"];
    assert_eq!(top["matched"], 3);
    assert_eq!(top["margin"], 30);
    assert_eq!(
        top["items"],
        json!([
            {"source":"file","ids":["next"],"assigned":0,"earned":28,"margin":19},
            {"source":"b","ids":["public","assigned"],"assigned":1,"earned":29,"margin":11}
        ])
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let group = &top["items"][1];
    let paid = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("reuse_many", json!({"source":group["source"],"ids":group["ids"],"min_total_earned":group["earned"]})),
            ("read", json!({"id":"public"})),
            rest(1),
        ],
    );
    assert_eq!(paid[0]["result"]["structuredContent"]["earned"], 29);
    assert_eq!(paid[1]["result"]["structuredContent"]["value"], "xx");
    assert_eq!(paid[2]["result"]["structuredContent"]["matched"], 1);
}

#[test]
fn reuse_plan_resumes_at_the_first_unreturned_order_across_groups() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plan-65-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let x = deals::hash(b"x");
    let y = deals::hash(b"y");
    let mut data =
        format!("deposit p 1000\noffer a p 10 sha256-{x}\nprove a m 78\noffer b p 10 sha256-{y}\nprove b m 79\n");
    for i in 0..65 {
        let proof = if i % 2 == 0 { &x } else { &y };
        data += &format!("offer j{i:02} p 10 sha256-{proof}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let run = |args| session(&dir.0, &[], vec![("reuse_plan", args)])[0]["result"]["structuredContent"].clone();
    let a = run(json!({"who":"m"}));
    assert_eq!(a["matched"], 64);
    assert_eq!(a["items"].as_array().unwrap().len(), 2);
    let b = run(json!({"who":"m","cursor":a["next_cursor"]}));
    assert_eq!(b["items"], json!([{"source":"a","ids":["j64"],"earned":9,"assigned":0}]));
    assert!(b["next_cursor"].is_null());
}

#[test]
fn reads_share_only_the_original_line_in_this_response() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reads-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let rule = format!("check-{}", deals::hash(b"has x"));
    let bytes = deals::hash(&[255, 254]);
    let data = format!(
        "check 6861732078\ndeposit p 500\noffer a p 10 {rule}\nprove a maker 78\noffer b p 10 {rule}\nprove b maker 7878\noffer copy p 10 {rule}\nreuse copy maker a\noffer again p 10 {rule}\nreuse again maker copy\noffer c p 10 sha256-{bytes}\nprove c maker fffe\noffer open p 10 {rule}\n"
    );
    fs::write(&path, &data).unwrap();
    let read = |ids| ("reads", json!({"ids":ids}));
    let replies = session(
        &dir.0,
        &["--as", "p"],
        vec![
            read(vec!["missing", "copy", "a", "open", "b", "again", "c", "b"]),
            read(vec!["a"; 256]),
            read(vec!["a"; 257]),
            read(vec![]),
            read(vec!["bad id"]),
            read(vec!["again", "a"]),
            ("read", json!({"id":"c"})),
        ],
    );
    let items = |i: usize| &replies[i]["result"]["structuredContent"]["items"];
    let first = items(0);
    assert_eq!(first.as_array().unwrap().len(), 8);
    assert!(first[0]["error"].is_string() && first[3]["error"].is_string());
    assert_eq!(first[1], "x");
    assert_eq!(first[2], 1);
    assert_eq!(first[4], "xx");
    assert_eq!(first[5], 1);
    assert_eq!(first[6], "fffe");
    assert_eq!(first[6], replies[6]["result"]["structuredContent"]["value"]);
    assert_eq!(first[7], 4);
    assert_eq!(items(1)[0], "x");
    assert_eq!(items(1)[255], 0);
    for reply in &replies[2..5] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(items(5), &json!(["x", 0]));
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn reads_limit_counts_escaped_text_and_recovers_without_partial_results() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-read-limit-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash(&[0; 4096]);
    let digits = "00".repeat(4096);
    let ids = (0..43).map(|i| format!("j{i}")).collect::<Vec<_>>();
    let mut data = String::from("deposit p 500\n");
    for id in &ids {
        data += &format!("offer {id} p 10 sha256-{proof}\nprove {id} maker {digits}\n");
    }
    data += "offer zero p 10 sha256-";
    data += &deals::hash(b"0");
    data += "\nprove zero maker 30\n";
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let replies = session(
        &dir.0,
        &["--as", "p"],
        vec![
            ("reads", json!({"ids":ids})),
            ("reads", json!({"ids":["zero","zero","j0","j1"]})),
            ("reads", json!({"ids":ids,"max_bytes":1048576})),
            ("reads", json!({"ids":["j42"],"max_bytes":24580})),
            ("reads", json!({"ids":["j42"],"max_bytes":24579})),
        ],
    );
    let page = &replies[2]["result"]["structuredContent"];
    assert_eq!(page["next_index"], 42);
    assert_eq!(page["items"].as_array().unwrap().len(), 42);
    assert!(page["items"].to_string().len() <= 1048576);
    let last = &replies[3]["result"]["structuredContent"];
    assert_eq!(last, &json!({"items":["\0".repeat(4096)],"next_index":null}));
    assert_eq!(last["items"].to_string().len(), 24580);
    assert_eq!(replies[4]["result"]["isError"], true);
    assert!(replies[4]["result"]["content"][0]["text"].as_str().unwrap().contains("24580"));
    let failed = &replies[0]["result"];
    assert_eq!(failed["isError"], true);
    assert!(failed.get("structuredContent").is_none());
    assert!(failed["content"][0]["text"].as_str().unwrap().contains("1 MiB"));
    let result = &replies[1]["result"];
    let items = &result["structuredContent"]["items"];
    assert_eq!(items, &json!(["0", 0, "\0".repeat(4096), "\0".repeat(4096)]));
    assert_eq!(
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
        result["structuredContent"]
    );
}

#[test]
fn reads_page_by_utf8_bytes_and_reset_indexes_for_each_suffix() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-read-page-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash("가".as_bytes());
    fs::write(dir.0.join("market.deals"),format!(
        "deposit p 50\noffer a p 10 sha256-{proof}\nprove a maker eab080\noffer b p 10 sha256-{proof}\nreuse b maker a\n"
    )).unwrap();
    let ids = ["a", "b", "b", "a"];
    let page = |ids: &[&str], budget: Value| ("reads", json!({"ids":ids,"max_bytes":budget}));
    let replies = session(
        &dir.0,
        &["--as", "p"],
        vec![
            page(&ids, json!(9)),
            page(&ids[2..], json!(9)),
            page(&ids, json!(8)),
            page(&ids, json!(0)),
            page(&ids, json!(1048577)),
            page(&ids, json!(null)),
            page(&ids, json!(1.5)),
            page(&["missing", "a", "b"], json!(1024)),
            ("reads", json!({"ids":ids})),
        ],
    );
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(result(0), &json!({"items":["가",0],"next_index":2}));
    assert_eq!(result(1), &json!({"items":["가",0],"next_index":null}));
    assert_eq!(result(2), &json!({"items":["가"],"next_index":1}));
    for reply in &replies[3..7] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert!(result(7)["items"][0]["error"].is_string());
    assert_eq!(result(7)["items"][2], 1);
    assert_eq!(result(8), &json!({"items":["가",0,0,0]}));
}

#[test]
fn same_text_indexes_only_visible_literals_on_each_page() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-visible-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = String::from("deposit p 100\ndeposit x 100\n");
    let proof = deals::hash("가".as_bytes());
    for (id, payer, price) in [("first", "p", 10), ("other", "x", 10), ("own", "p", 20)] {
        data += &format!("offer {id} {payer} {price} sha256-{proof}\nprove {id} maker eab080\n");
    }
    data += &format!(
        "offer copy p 10 sha256-{proof}\nreuse copy maker own\noffer diff p 10 sha256-{}\nprove diff maker 30\n",
        deals::hash(b"0")
    );
    let path = dir.0.join("market.deals");
    fs::write(&path, &data).unwrap();
    let ids = ["missing", "first", "other", "own", "diff", "copy", "other", "first"];
    let calls = vec![
        ("reads", json!({"ids": ids})),
        ("reads", json!({"ids": ids, "same_text":false})),
        ("reads", json!({"ids": ids, "same_text":true})),
        ("claims", json!({"ids": ids, "include_text":true})),
        ("claims", json!({"ids": ids, "include_text":true, "same_text":true})),
        ("reads", json!({"ids":["first","own","copy"],"same_text":true,"max_bytes":9})),
        ("reads", json!({"ids":["copy","own"],"same_text":true,"max_bytes":9})),
        ("reads", json!({"ids":["first"],"same_text":1})),
        ("claims", json!({"ids":ids,"same_text":true})),
    ];
    let replies = session(&dir.0, &["--as", "p"], calls);
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(result(0), result(1));
    assert_eq!(result(0)["items"][3], "가");
    assert_eq!(result(0)["items"][5], 3);
    let mut expected = result(0).clone();
    expected["items"][3] = json!(1);
    expected["items"][5] = json!(1);
    assert_eq!(result(2), &expected);
    assert_eq!(result(2)["items"][2]["withheld"], "not_paid");
    assert_eq!(result(2)["items"][6]["withheld"], "not_paid");
    assert_eq!(result(2)["items"][4], "0");
    let mut claims = result(3).clone();
    claims["items"][3]["text"] = json!(1);
    claims["items"][5]["text"] = json!(1);
    assert_eq!(result(4), &claims);
    assert_eq!(result(4)["items"][3]["paid"]["gross"], 20);
    assert_eq!(result(5), &json!({"items":["가",0],"next_index":2}));
    assert_eq!(result(6), &json!({"items":["가",0],"next_index":null}));
    assert_eq!(replies[7]["error"]["code"], -32602);
    assert!(result(8)["items"].as_array().unwrap().iter().all(|row| row.get("text").is_none()));
    let other = session(&dir.0, &["--as", "x"], vec![("reads", json!({"ids":ids,"same_text":true}))]);
    let items = &other[0]["result"]["structuredContent"]["items"];
    assert_eq!(items[1]["withheld"], "not_paid");
    assert_eq!(items[2], "가");
    assert_eq!(items[3]["withheld"], "not_paid");
    assert_eq!(items[6], 2);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn claims_can_pair_status_and_delivery_on_one_page() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-claim-text-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash(b"0");
    let path = dir.0.join("market.deals");
    let data = format!(
        "deposit p 500\ndeposit maker 500\noffer first p 10 sha256-{proof}\nprove first maker 30\noffer copy p 20 sha256-{proof}\nreuse copy maker first\noffer own p 10 sha256-{proof}\nprove own maker 30\noffer pending p 10\nclaim pending maker 78\noffer open p 10\n"
    );
    fs::write(&path, &data).unwrap();
    let ids = ["unknown", "copy", "first", "own", "pending", "open", "copy"];
    let replies = session(
        &dir.0,
        &["--as", "p"],
        vec![
            ("claims", json!({"ids":ids})),
            ("claims", json!({"ids":ids,"include_text":false})),
            ("claims", json!({"ids":ids,"include_text":true})),
            ("claims", json!({"ids":ids,"include_text":1})),
            ("claim", json!({"id":"copy"})),
            ("claims", json!({"ids":ids,"max_bytes":1048576})),
        ],
    );
    let content = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(content(0), content(1));
    assert_eq!(content(0)["items"], content(5)["items"]);
    assert_eq!(content(0)["items"][1], *content(4));
    assert_eq!(replies[3]["error"]["code"], -32602);
    let rows = &content(2)["items"];
    assert!(rows[0]["error"].is_string());
    assert_eq!(rows[1]["text"], "0");
    assert_eq!(rows[1]["paid"]["net"], 19);
    assert_eq!(rows[2]["text"], 1);
    assert_eq!(rows[3]["text"], "0");
    assert_eq!(rows[4]["phase"], "open");
    assert_eq!(rows[4]["text"], "x");
    assert_eq!(rows[5].get("text"), Some(&Value::Null));
    assert_eq!(rows[6]["text"], 1);
    let mut stripped = content(2).clone();
    for row in stripped["items"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("text");
    }
    assert_eq!(stripped, *content(0));
    let bound = serde_json::to_vec(&rows.as_array().unwrap()[..2]).unwrap().len();
    let pages = session(
        &dir.0,
        &["--as", "p"],
        vec![
            ("claims", json!({"ids":ids,"include_text":true,"max_bytes":bound})),
            ("claims", json!({"ids":&ids[2..],"include_text":true,"max_bytes":4096})),
        ],
    );
    let page = |i: usize| &pages[i]["result"]["structuredContent"];
    assert_eq!(page(0)["next_index"], 2);
    assert_eq!(page(0)["items"].to_string().len(), bound);
    assert_eq!(page(1)["items"][0]["text"], "0");
    assert_eq!(page(1)["items"][4]["text"], 0);
    assert_eq!(page(1)["next_index"], Value::Null);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn ledger_pages_share_a_revision_and_refuse_stale_continuations() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-revision-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = deals::hash(b"x");
    let data = format!(
        "deposit p 100\noffer a p 10 sha256-{proof}\nprove a maker 78\noffer b p 10 sha256-{proof}\noffer c p 10 sha256-{proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let queries = |revision: &str| {
        vec![
            ("claims", json!({"ids":["a"],"include_text":true,"revision":revision})),
            ("reads", json!({"ids":["a","a"],"max_bytes":5,"revision":revision})),
            ("balance", json!({"who":"p","revision":revision})),
            ("offers", json!({"revision":revision})),
            ("plan_work", json!({"who":"maker","cost":0,"scan":1,"revision":revision})),
            ("reuse_plan", json!({"who":"maker","revision":revision})),
            ("match_work", json!({"who":"maker","text":"x","limit":1,"revision":revision})),
            ("match_paid", json!({"who":"maker","source":"a","limit":1,"revision":revision})),
        ]
    };
    let payer = &["--as", "p"][..];
    let first = session(&dir.0, payer, queries("latest"));
    let rev = first[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    assert_eq!(rev.len(), 64);
    for r in &first {
        assert_eq!(r["result"]["structuredContent"]["revision"], rev);
    }
    assert_eq!(first[1]["result"]["structuredContent"]["next_index"], 1);
    assert_eq!(session(&dir.0, payer, queries(rev)), first);
    let cursor = &first[7]["result"]["structuredContent"]["next_cursor"];
    assert!(cursor.is_string());
    let next = ("match_paid", json!({"who":"maker","source":"a","limit":1,"cursor":cursor,"revision":rev}));
    let second = session(&dir.0, &[], vec![next.clone()]);
    assert_eq!(second[0]["result"]["structuredContent"]["revision"], rev);
    fs::write(&path, format!("{data}day\n")).unwrap();
    let mut calls = queries(rev);
    calls.extend([
        next,
        ("offers", json!({"revision":"latest"})),
        ("offers", json!({})),
        ("offers", json!({"revision":"bad"})),
        ("offers", json!({"revision":null})),
    ]);
    let changed = session(&dir.0, &[], calls);
    for r in &changed[..9] {
        let result = &r["result"];
        assert_eq!(result["isError"], true);
        assert!(result.get("structuredContent").is_none());
        assert!(result["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    }
    let latest = &changed[9]["result"]["structuredContent"]["revision"];
    assert!(latest.is_string() && latest != rev);
    assert!(changed[10]["result"]["structuredContent"].get("revision").is_none());
    for r in &changed[11..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn snapshot_pages_stay_on_the_original_delivery_state_until_refresh() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-retain-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = deals::hash(b"x");
    let data = format!(
        "deposit p 100\noffer a p 10 sha256-{proof}\nprove a maker 78\noffer b p 10 sha256-{proof}\noffer c p 10 sha256-{proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let start = ("reads", json!({"ids":["a","b"],"max_bytes":5,"revision":"snapshot"}));
    let r = session(&dir.0, &["--as", "p"], vec![start.clone()]);
    let initial = &r[0]["result"]["structuredContent"];
    assert_eq!(initial["next_index"], 1);
    let token = initial["revision"].as_str().unwrap();
    assert!(token.starts_with("snapshot-"));
    let claims = |rev: &str| ("claims", json!({"ids":["a","b"],"include_text":true,"revision":rev}));
    let r = session_after(
        &dir.0,
        &["--as", "p"],
        vec![
            claims(token),
            start,
            claims(token),
            ("reads", json!({"ids":["b"],"revision":token})),
            ("match_paid", json!({"source":"a","who":"maker","revision":token,"ids_only":true})),
            claims("latest"),
            claims(token),
            claims("snapshot"),
            claims("snapshot-bad"),
        ],
        |id| {
            if id == 1 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "reuse b maker a").unwrap();
            }
        },
    );
    for i in [0, 6] {
        let fail = &r[i]["result"];
        assert_eq!(fail["isError"], true);
        assert!(fail["content"][0]["text"].as_str().unwrap().starts_with("snapshot_expired"));
        assert!(fail.get("structuredContent").is_none());
    }
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(1), initial);
    assert_eq!(page(2)["revision"], token);
    assert_eq!(page(2)["items"][0]["text"], "x");
    assert_eq!(page(2)["items"][1]["phase"], "offered");
    assert_eq!(page(2)["items"][1]["text"], Value::Null);
    assert!(page(3)["items"][0]["error"].is_string());
    assert_eq!(page(4)["ids"], json!(["b", "c"]));
    assert_eq!(page(5)["items"][1]["phase"], "paid");
    assert_eq!(page(5)["items"][1]["text"], 0);
    assert_ne!(page(7)["revision"], token);
    assert_eq!(page(7)["items"], page(5)["items"]);
    assert_eq!(r[8]["error"]["code"], -32602);
}

#[test]
fn phases_match_claims_including_doubt_duplicates_and_missing_ids() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phases-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let text = "deposit ann 500\ndeposit eve 500\njudge jo\njudge carl\noffer c eve 100 ann\nclaim c ann\ndispute c eve\nrefute c carl\noffer b eve 10\npay eve ann 10 gift\n";
    fs::write(&path, text).unwrap();
    let ids = json!(["c", "missing", "b", "gift", "c"]);
    let poll = |ids: Value| ("phases", json!({"ids":ids}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            poll(ids.clone()),
            ("claims", json!({"ids":ids})),
            poll(json!(vec!["c"; 32768])),
            poll(json!(vec!["c"; 32769])),
            poll(json!([])),
            poll(json!(["c", "bad id"])),
            ("phases", json!({"ids":["c"],"include_text":true})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0), &json!({"day":0,"phases":["doubted",null,"offered","given","doubted"]}));
    for (i, item) in page(1)["items"].as_array().unwrap().iter().enumerate() {
        assert_eq!(page(0)["phases"][i], item["phase"]);
    }
    assert_eq!(page(2)["phases"], json!(vec!["doubted"; 32768]));
    for invalid in &replies[3..] {
        assert_eq!(invalid["error"]["code"], -32602);
    }
    let latest = ("phases", json!({"ids":["b"],"revision":"latest"}));
    let pin = ("phases", json!({"ids":["b"],"revision":"snapshot"}));
    let r = session(&dir.0, &[], vec![latest.clone(), pin.clone()]);
    let token = &r[1]["result"]["structuredContent"]["revision"];
    let revision = &r[0]["result"]["structuredContent"]["revision"];
    let r = session_after(
        &dir.0,
        &[],
        vec![
            pin,
            ("phases", json!({"ids":["b"],"revision":token})),
            ("phases", json!({"ids":["b"],"revision":revision})),
            latest,
        ],
        |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel b eve").unwrap();
            }
        },
    );
    assert_eq!(r[0]["result"]["structuredContent"], r[1]["result"]["structuredContent"]);
    assert_eq!(r[1]["result"]["structuredContent"]["phases"], json!(["offered"]));
    assert!(r[2]["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    assert_eq!(r[3]["result"]["structuredContent"]["phases"], json!(["cancelled"]));
}

#[test]
fn ledger_head_detects_same_day_changes_and_matches_fresh_phases() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-head-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit payer 100\noffer a payer 10\n").unwrap();
    let head = ("ledger_head", json!({}));
    let poll = ("phases", json!({"ids":["a","missing","a"],"revision":"latest"}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![poll.clone(), head.clone(), head.clone(), poll, head, ("ledger_head", json!({"ids":["a"]}))],
        |i| match i {
            1 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a payer").unwrap(),
            3 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "day").unwrap(),
            _ => {}
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["phases"], json!(["offered", null, "offered"]));
    assert_eq!(page(3)["phases"], json!(["cancelled", null, "cancelled"]));
    for (i, j) in [(1, 0), (2, 3)] {
        assert_eq!(page(i), &json!({"day":0,"revision":page(j)["revision"]}));
    }
    assert_ne!(page(1)["revision"], page(2)["revision"]);
    assert_ne!(page(2)["revision"], page(4)["revision"]);
    assert_eq!(page(4)["day"], 1);
    assert_eq!(replies[5]["error"]["code"], -32602);
    let check = ("ledger_head", json!({"since":page(4)["revision"]}));
    let checks = session_after(
        &dir.0,
        &[],
        vec![
            check.clone(),
            check.clone(),
            ("ledger_head", json!({"since":"latest"})),
            ("ledger_head", json!({"since":"F".repeat(64)})),
            check,
        ],
        |i| match i {
            0 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "deposit payer 1").unwrap(),
            3 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "invalid").unwrap(),
            _ => {}
        },
    );
    assert_eq!(checks[0]["result"]["structuredContent"], json!({"unchanged":true}));
    let changed = &checks[1]["result"]["structuredContent"];
    assert_eq!(changed["unchanged"], false);
    assert_eq!(changed["day"], 1);
    assert_ne!(changed["revision"], page(4)["revision"]);
    for reply in &checks[2..4] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(checks[4]["result"]["isError"], true);
}

#[test]
fn guarded_phase_poll_defers_without_consuming_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-guarded-poll-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer a p 10\n").unwrap();
    let start = ("watch_phases", json!({"ids":["a","new","a"]}));
    let first = session(&dir.0, &[], vec![start.clone()]);
    let baseline = &first[0]["result"]["structuredContent"];
    let append = "cancel a p\noffer new p 10\n";
    let poll = |rev: Value| json!({"watch":baseline["watch"],"if_revision":rev});
    let stale = poll(baseline["revision"].clone());
    let mut calls = vec![start, ("phase_changes", stale.clone()), ("phase_changes", poll(json!("latest")))];
    for flag in ["counts_only", "by_id", "compact", "distinct"] {
        let mut args = stale.clone();
        args[flag] = true.into();
        calls.push(("phase_changes", args));
    }
    calls.push(("phase_changes", json!({"watch":baseline["watch"]})));
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 1 {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(append.as_bytes()).unwrap();
        }
    });
    assert_eq!(replies[1]["result"]["structuredContent"]["changes"], json!({}));
    assert_eq!(replies[2]["error"]["code"], -32602);
    let delta = &replies[7]["result"]["structuredContent"];
    assert_eq!(delta["changes"], json!({"cancelled":[0,2],"offered":[1]}));
    assert_ne!(delta["revision"], baseline["revision"]);
    for reply in &replies[3..7] {
        assert_eq!(reply["result"]["structuredContent"], json!({"status":"deferred","revision":delta["revision"]}));
    }
}

#[test]
fn watch_reports_net_phases_and_rejects_lost_or_replaced_cursors() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-watch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer a p 10\n").unwrap();
    let start = ("watch_phases", json!({"ids":["a","new","a","unknown"]}));
    let first = session(&dir.0, &[], vec![start.clone()]);
    let baseline = &first[0]["result"]["structuredContent"];
    let poll = ("phase_changes", json!({"watch":baseline["watch"]}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            poll.clone(),
            start.clone(),
            poll.clone(),
            ("phase_changes", json!({"watch":"wrong"})),
            poll.clone(),
            poll.clone(),
            start,
            ("watch_phases", json!({"ids":["new"]})),
            poll,
            ("watch_phases", json!({"ids":[]})),
            ("watch_phases", json!({"ids":vec!["a";32769]})),
        ],
        |i| {
            if i == 2 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a p\noffer new p 10")
                    .unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(1), baseline);
    assert_eq!(page(1)["phases"], json!(["offered", null, "offered", null]));
    assert_eq!(page(2)["changes"], json!({}));
    assert_eq!(page(2)["watch"], baseline["watch"]);
    assert_eq!(page(4)["changes"], json!({"cancelled":[0,2],"offered":[1]}));
    assert_ne!(page(4)["watch"], baseline["watch"]);
    assert_eq!(page(4)["revision"], page(6)["revision"]);
    assert_eq!(page(6)["phases"], json!(["cancelled", "offered", "cancelled", null]));
    assert_eq!(page(7)["phases"], json!(["offered"]));
    for i in [0, 3, 5, 8] {
        assert!(replies[i]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
    }
    for i in [9, 10] {
        assert_eq!(replies[i]["error"]["code"], -32602);
    }
}

#[test]
fn compact_ids_preserve_positions_and_reject_ambiguous_lists_before_replacing_a_watch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compact-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer a p 10\npay p m 5 gift\n").unwrap();
    let array = ("watch_phases", json!({"ids":["a","미등록","gift","a"]}));
    let old = session(&dir.0, &[], vec![array]);
    let baseline = &old[0]["result"]["structuredContent"];
    let mut calls = vec![
        ("watch_phases", json!({"ids":"a 미등록 gift a"})),
        ("phases", json!({"ids":"gift a 미등록","revision":baseline["revision"]})),
        ("phases", json!({"ids":vec!["a";32768].join(" ")})),
    ];
    for invalid in ["", " a", "a ", "a  b", "a\tb", "a\nb", "a\u{a0}b", "a #b", "a b\""] {
        calls.push(("watch_phases", json!({"ids":invalid})));
    }
    calls.push(("watch_phases", json!({"ids":vec!["a";32769].join(" ")})));
    calls.push(("claims", json!({"ids":"a gift"})));
    let end = calls.len();
    calls.push(("phase_changes", json!({"watch":baseline["watch"]})));
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i + 1 == end {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a p").unwrap();
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["watch"], baseline["watch"]);
    for (i, expected) in [(0, baseline["phases"].clone()), (1, json!(["given", "offered", null]))] {
        assert!(page(i).get("phases").is_none());
        let codes = page(i)["codes"].as_str().unwrap();
        assert!(codes.is_ascii());
        let decoded: Vec<_> = codes.chars().map(|c| page(i)["legend"].get(c.to_string()).unwrap()).collect();
        assert_eq!(json!(decoded), expected);
        assert_eq!(page(i)["revision"], baseline["revision"]);
    }
    assert_eq!(page(2)["codes"].as_str().unwrap().len(), 32768);
    for r in &replies[3..end] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(page(end)["changes"], json!({"cancelled":[0,3]}));
}

#[test]
fn phase_ranges_share_a_cursor_with_flat_updates_and_keep_sparse_groups_flat() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ranges-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let initial = "deposit p 100\ndeposit m 100\noffer a p 10\noffer b p 10 m\n";
    let ids = (0..32768)
        .map(|i| match i {
            5 | 7 => "b",
            10 => "missing",
            _ => "a",
        })
        .collect::<Vec<_>>()
        .join(" ");
    let start = ("watch_phases", json!({"ids":ids}));
    fs::write(&path, initial).unwrap();
    let first = session(&dir.0, &[], vec![start.clone()]);
    let token = &first[0]["result"]["structuredContent"]["watch"];
    let poll = |flag: Value| ("phase_changes", json!({"watch":token,"ranges":flag}));
    let run = |flag: bool| {
        fs::write(&path, initial).unwrap();
        session_after(
            &dir.0,
            &[],
            vec![start.clone(), poll(json!("true")), poll(json!(flag)), poll(json!(true))],
            |i| {
                if i == 0 {
                    writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a p\nclaim b m")
                        .unwrap();
                }
            },
        )
    };
    let flat = run(false);
    let compact = run(true);
    assert_eq!(compact[1]["error"]["code"], -32602);
    let a = &flat[2]["result"]["structuredContent"];
    let b = &compact[2]["result"]["structuredContent"];
    assert_eq!(a["watch"], b["watch"]);
    assert_eq!(a["revision"], b["revision"]);
    assert_eq!(a["changes"]["cancelled"].as_array().unwrap().len(), 32765);
    assert_eq!(b["changes"], json!({"cancelled":{"ranges":[[0,5],[6,7],[8,10],[11,32768]]},"open":[5,7]}));
    assert_eq!(compact[3]["result"]["isError"], true);
}

#[test]
fn reuse_top_ranks_earned_units_and_keeps_earliest_ties() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-top-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 1000\ndeposit maker 20\ngrant pool 90\ndeposit pool 10\noffer src p 10 {hash}\nprove src maker 78\noffer mixed pool 100 {hash}\noffer better p 30 maker {hash}\noffer a p 20 {hash}\noffer b p 20 {hash}\noffer low p 10 {hash}\n"
    );
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("reuse_top", json!({"who":"maker","unit_cost":9,"limit":2})),
            ("reuse_top", json!({"who":"maker","unit_cost":28})),
            ("reuse_top", json!({"who":"maker","unit_cost":0,"limit":65})),
            ("reuse_top", json!({"who":"maker"})),
            ("reuse_top", json!({"who":"maker","unit_cost":-1})),
            ("reuse_top", json!({"who":"maker","unit_cost":9})),
        ],
    );
    assert_eq!(
        replies[0]["result"]["structuredContent"]["items"],
        json!([{"source":"src","ids":["better","a"],"earned":47,"margin":29,"assigned":1}])
    );
    assert_eq!(replies[1]["result"]["structuredContent"]["matched"], 0);
    for r in &replies[2..5] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(replies[5]["result"]["structuredContent"]["matched"], 4);
}

#[test]
fn reuse_top_reprices_groups_and_refreshes_on_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reprice-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let data = format!(
        "deposit p 1000\ndeposit m 30\noffer sx p 10 {x}\nprove sx m 78\noffer sy p 10 {y}\nprove sy m 79\noffer a p 20 {x}\noffer b p 20 {x}\noffer c p 30 {y}\n"
    );
    fs::write(&path, &data).unwrap();
    let query = |cost| ("reuse_top", json!({"who":"m","unit_cost":cost}));
    let latest = ("reuse_top", json!({"who":"m","unit_cost":0,"revision":"latest"}));
    let rev = session(&dir.0, &[], vec![latest.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    let responses = session_after(
        &dir.0,
        &[],
        vec![
            query(0),
            query(11),
            query(19),
            query(18),
            query(0),
            ("reuse_top", json!({"who":"m","unit_cost":0,"limit":1})),
            ("reuse_top", json!({"who":"other","unit_cost":0})),
            latest.clone(),
            ("reuse_top", json!({"who":"m","unit_cost":0,"revision":rev})),
            latest,
            query(0),
        ],
        |i| {
            if i == 7 {
                fs::write(&path, format!("{data}reuse c m sy\n")).unwrap()
            }
        },
    );
    let get = |i: usize| &responses[i]["result"]["structuredContent"];
    assert_eq!(get(0)["items"][0]["source"], "sx");
    assert_eq!(get(1)["items"][0]["source"], "sy");
    assert_eq!(get(1)["margin"], 33);
    assert_eq!(get(2)["matched"], 1);
    assert_eq!(get(3)["matched"], 3);
    assert_eq!(get(4), get(0));
    assert_eq!(get(5)["matched"], 1);
    assert_eq!(get(6)["matched"], 0);
    assert_eq!(get(7)["matched"], 3);
    assert_eq!(responses[8]["result"]["isError"], true);
    assert_eq!(get(9)["matched"], 2);
    assert_eq!(get(10)["matched"], 2);
    assert!(get(10).get("revision").is_none());
}

#[test]
fn reuse_top_resumes_at_first_match_and_rechecks_skipped_earnings() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-skip-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let miss = format!("sha256-{}", deals::hash(b"y"));
    fs::write(dir.0.join("market.deals"),format!("deposit p 1000\ndeposit m 50\ngrant pool 90\ndeposit pool 10\noffer src p 10 {hash}\nprove src m 78\noffer mixed pool 100 {hash}\noffer miss p 90 m {miss}\noffer mine m 40 {hash}\noffer a p 20 m {hash}\noffer b p 20 {hash}\n")).unwrap();
    let query = |cost, limit| ("reuse_top", json!({"who":"m","unit_cost":cost,"limit":limit,"revision":"latest"}));
    let calls = vec![query(10, 2), query(11, 1), query(9, 3), query(38, 2), query(19, 1), query(18, 2)];
    let answers = session(&dir.0, &[], calls.clone());
    for (r, q) in answers.iter().zip(calls) {
        assert_eq!(r["result"], session(&dir.0, &[], vec![q])[0]["result"]);
    }
    let get = |i: usize| &answers[i]["result"]["structuredContent"];
    assert_eq!(get(0)["matched"], 2);
    assert_eq!(get(1)["items"][0]["ids"], json!(["a"]));
    assert_eq!(get(2)["matched"], 3);
    assert_eq!(get(3)["scanned"], 3);
    assert_eq!(get(4)["matched"], 0);
    assert_eq!(get(5)["matched"], 2);
}

#[test]
fn reuse_top_checks_live_changes_even_after_exhausting_the_market() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-live-reuse-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    fs::write(&path, format!("deposit p 5000\ndeposit m 50\noffer src p 10 {x}\nprove src m 78\noffer z p 100 {y}\n"))
        .unwrap();
    let changes = [
        format!("offer tail p 20 {x}"),
        format!("offer high p 110 {x}"),
        "reuse high m src".into(),
        format!("offer new p 10 {y}\nprove new m 79"),
        "cancel z p".into(),
    ];
    let query = ("reuse_top", json!({"who":"m","unit_cost":2,"revision":"latest"}));
    let replies = session_after(&dir.0, &[], vec![query; changes.len() + 1], |i| {
        if let Some(line) = changes.get(i) {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
        }
    });
    let get = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, (scanned, matched)) in [(1, 0), (2, 1), (3, 2), (2, 1), (2, 2), (1, 1)].into_iter().enumerate() {
        assert_eq!(get(i)["scanned"], scanned);
        assert_eq!(get(i)["matched"], matched);
        if i > 0 {
            assert_ne!(get(i)["revision"], get(i - 1)["revision"]);
        }
    }
    assert_eq!(get(2)["items"][0]["ids"], json!(["high", "tail"]));
    assert_eq!(get(4)["items"][0]["source"], "new");
}

#[test]
fn exact_batches_require_the_floor_and_revision_and_settle_multiple_sources_once() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-exact-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let rule = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "check 6861732078\ndeposit p 2000\ndeposit m 500\ngrant pool 90\ndeposit pool 10\noffer a p 10 {x}\nprove a m 78\noffer b p 10 {y}\nprove b m 79\noffer c p 10 {rule}\nprove c m 78\noffer wide p 300 {rule}\noffer private p 110 rival {x}\noffer mine m 110 {x}\noffer mixed pool 100 {x}\noffer best p 20 m {y}\noffer zero p 10 {x}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let query = ("reuse_exact", json!({"unit_cost":9,"min_margin":11}));
    let preview = run(vec![query.clone()])[0]["result"]["structuredContent"].clone();
    assert_eq!(preview["status"], "preview");
    assert_eq!(preview["eligible"], true);
    assert_eq!(preview["ids"], json!(["best", "mixed"]));
    assert_eq!(preview["sources"], json!(["b", "a"]));
    assert_eq!(preview["earned"], 29);
    assert_eq!(preview["free"], 85);
    assert_eq!(preview["margin"], 11);
    let commit =
        |margin| ("reuse_exact", json!({"unit_cost":9,"min_margin":margin,"commit_revision":preview["revision"]}));
    let rejected = run(vec![
        commit(12),
        ("reuse_exact", json!({"unit_cost":9,"min_margin":1,"commit_revision":"latest"})),
        ("reuse_exact", json!({"unit_cost":0,"min_margin":0,"limit":257})),
    ]);
    assert_eq!(rejected[0]["result"]["isError"], true);
    for r in &rejected[1..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    for options in [&[][..], &["--sponsor", "m"][..]] {
        assert_eq!(session(&dir.0, options, vec![commit(11)])[0]["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = run(vec![
        commit(11),
        commit(11),
        ("ledger_head", json!({})),
        ("earnings", json!({"who":"m","ids":preview["ids"],"cost":18})),
        query,
    ]);
    let get = |i: usize| &paid[i]["result"]["structuredContent"];
    assert_eq!(get(0)["status"], "paid");
    assert_eq!(paid[1]["result"]["isError"], true);
    assert_eq!(get(0)["next_revision"], get(2)["revision"]);
    for field in ["earned", "free", "gross", "net", "fee", "cost", "margin"] {
        assert_eq!(get(0)[field], get(3)[field]);
    }
    assert_eq!(get(4)["eligible"], false);
    assert_eq!(fs::read_to_string(path).unwrap(), format!("{data}reuse best m b\nreuse mixed m a\n"));
}

#[test]
fn signed_exact_writers_cannot_advance_to_the_next_order_on_retry() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-exact-race-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    for args in [
        ["key", "buyer"],
        ["key", "maker"],
        ["add", "deposit buyer 100"],
        ["add", &format!("offer src buyer 10 {hash}")],
        ["add", "prove src maker 78"],
        ["add", &format!("offer a buyer 10 {hash}")],
        ["add", &format!("offer b buyer 10 {hash}")],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(&dir.0)
            .args(args)
            .env("LINES_CACHE", dir.0.join("setup"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let rev =
        session(&dir.0, &[], vec![("ledger_head", json!({}))])[0]["result"]["structuredContent"]["revision"].clone();
    let submit = || {
        session(
            &dir.0,
            &["--as", "maker"],
            vec![("reuse_exact", json!({"unit_cost":0,"min_margin":1,"limit":1,"commit_revision":rev}))],
        )
        .remove(0)
    };
    let pair = std::thread::scope(|s| {
        let t = s.spawn(submit);
        [submit(), t.join().unwrap()]
    });
    assert_eq!(pair.iter().filter(|r| r["result"]["structuredContent"]["status"] == "paid").count(), 1, "{pair:?}");
    assert_eq!(pair.iter().filter(|r| r["result"]["isError"] == true).count(), 1);
    assert_eq!(
        fs::read_to_string(dir.0.join("market.deals"))
            .unwrap()
            .lines()
            .filter(|l| l.starts_with("reuse ") && l.contains(" ~"))
            .count(),
        1
    );
}

#[test]
fn offer_ids_feed_a_watch_and_resume_at_full_page_cursors() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-id-pages-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut ledger = String::from("deposit ann 1000000\n");
    let prefix = "가".repeat(165);
    for i in 0..2100 {
        ledger.push_str(&format!("offer {}{i:04} ann 5\n", prefix));
    }
    fs::write(&path, &ledger).unwrap();
    let compact = ("offers", json!({"ids_only":true,"revision":"latest"}));
    let replies =
        session(&dir.0, &[], vec![compact, ("offers", json!({"ids_only":false})), ("offers", json!({"ids_only":1}))]);
    let first = &replies[0]["result"]["structuredContent"];
    let full = &replies[1]["result"]["structuredContent"];
    assert!(replies[2]["result"]["isError"] == true || replies[2].get("error").is_some());
    let page = first["ids"].as_str().unwrap();
    assert_eq!(page.len(), 2088 * 500 - 1);
    assert!(first.get("offers").is_none());
    assert_eq!(full["offers"].as_array().unwrap().len(), 50);
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("watch_phases", json!({"ids":page})),
            ("offers", json!({"cursor": first["next_cursor"],"revision":first["revision"]})),
            ("offers", json!({"ids_only":true,"cursor":full["next_cursor"]})),
        ],
    );
    let answer = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(answer(0)["codes"].as_str().unwrap().len(), 2088);
    assert_eq!(answer(1)["offers"].as_array().unwrap().len(), 12);
    assert_eq!(answer(1)["offers"][0]["claim"], format!("{}2088", prefix));
    assert_eq!(
        answer(2)["ids"].as_str().unwrap(),
        (50..2100).map(|i| format!("{}{i:04}", prefix)).collect::<Vec<_>>().join(" ")
    );
    assert!(answer(2)["next_cursor"].is_null());
}

#[test]
fn offer_id_pages_bound_watch_count_and_detect_drift() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-id-count-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let start = ("offers", json!({"ids_only":true,"revision":"latest"}));
    let mut ledger = String::from("deposit ann 1000000\n");
    fs::write(&path, &ledger).unwrap();
    let empty = session(&dir.0, &[], vec![start.clone()]);
    assert_eq!(empty[0]["result"]["structuredContent"]["ids"], "");
    for i in 0..32769 {
        ledger.push_str(&format!("offer x{i:05} ann 5\n"));
    }
    fs::write(&path, &ledger).unwrap();
    let first = session(&dir.0, &[], vec![start]);
    let page = &first[0]["result"]["structuredContent"];
    assert_eq!(page["ids"].as_str().unwrap().split(' ').count(), 32768);
    let next = ("offers", json!({"cursor":page["next_cursor"],"revision":page["revision"],"ids_only":true}));
    let last = session(&dir.0, &[], vec![next.clone()]);
    assert_eq!(last[0]["result"]["structuredContent"]["ids"], "x32768");
    assert!(last[0]["result"]["structuredContent"]["next_cursor"].is_null());
    ledger.push_str("cancel x32768 ann\n");
    fs::write(&path, ledger).unwrap();
    let stale = session(&dir.0, &[], vec![next]);
    assert!(stale[0]["result"]["content"][0]["text"].as_str().unwrap().contains("ledger_changed"));
}

#[test]
fn offer_changes_reconcile_snapshot_appends_and_reject_lost_sessions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-offer-changes-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100000\noffer old p 10\n").unwrap();
    let start = ("offer_changes", json!({}));
    let initial = session(&dir.0, &[], vec![start.clone()]);
    let rev = &initial[0]["result"]["structuredContent"]["revision"];
    let poll = ("offer_changes", json!({"since":rev}));
    let out = session_after(
        &dir.0,
        &[],
        vec![
            poll.clone(),
            start.clone(),
            ("offers", json!({"ids_only":true,"revision":format!("snapshot-{}",rev.as_str().unwrap())})),
            ("watch_phases", json!({"ids":"old"})),
            ("offer_changes", json!({"since":"wrong"})),
            poll.clone(),
            poll,
            ("offer_changes", json!({"since":null})),
            start,
        ],
        |i| {
            if i == 1 {
                writeln!(
                    fs::OpenOptions::new().append(true).open(&path).unwrap(),
                    "offer 한글 p 20\ncancel old p\noffer gone p 10\ncancel gone p\noffer new p 5"
                )
                .unwrap();
            }
        },
    );
    let page = |i: usize| &out[i]["result"]["structuredContent"];
    assert_eq!(page(1), &json!({"revision":rev,"added":[],"removed":[]}));
    assert_eq!(page(2)["ids"], "old");
    assert_eq!(page(5)["added"], json!(["new", "한글"]));
    assert_eq!(page(5)["removed"], json!(["old"]));
    assert_eq!(page(5)["revision"], page(3)["revision"]);
    for i in [0, 4, 6] {
        assert!(out[i]["result"]["content"][0]["text"].as_str().unwrap().contains("offer_watch_expired"));
    }
    assert_eq!(out[7]["error"]["code"], -32602);
    assert_eq!(page(8)["added"], json!([]));
    assert_eq!(page(8)["revision"], page(5)["revision"]);
}

#[test]
fn offer_changes_rank_only_arrivals_and_invalid_options_do_not_drain_the_watch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-arrivals-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let other = format!("sha256-{}", deals::hash(b"y"));
    fs::write(&path,format!("deposit p 5000\ndeposit maker 100\ngrant pool 90\ndeposit pool 10\noffer src p 10 {hash}\nprove src maker 78\noffer old p 500 {hash}\n")).unwrap();
    let start = ("offer_changes", json!({}));
    let initial = session(&dir.0, &[], vec![start.clone()]);
    let rev = &initial[0]["result"]["structuredContent"]["revision"];
    let calls = vec![
        start,
        ("offer_changes", json!({"since":rev,"unit_cost":1})),
        ("offer_changes", json!({"who":"maker"})),
        ("offer_changes", json!({"since":rev,"who":"maker","limit":65})),
        ("offer_changes", json!({"since":rev,"who":"maker","unit_cost":9,"limit":2})),
        ("reuse_top", json!({"who":"maker","unit_cost":9,"limit":1})),
    ];
    let result = session_after(&dir.0, &[], calls, |i| {
        if i == 0 {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(),
            "offer mixed pool 100 {hash}\noffer z p 30 maker {hash}\noffer b p 20 {hash}\noffer a p 20 {hash}\noffer low p 10 {hash}\noffer miss p 100 {other}\noffer self maker 40 {hash}\noffer private p 60 rival {hash}\noffer judge p 90\noffer gone p 99 {hash}\ncancel gone p").unwrap();
        }
    });
    for r in &result[1..3] {
        assert_eq!(r["result"]["isError"], true);
    }
    assert_eq!(result[3]["error"]["code"], -32602);
    let page = &result[4]["result"]["structuredContent"];
    assert_eq!(page["added"], json!(["a", "b", "judge", "low", "miss", "mixed", "private", "self", "z"]));
    assert_eq!(
        page["reuse"],
        json!({"who":"maker","day":0,"unit_cost":9,"matched":2,"scanned":9,"margin":29,"earned":47,
        "items":[{"source":"src","ids":["z","a"],"earned":47,"margin":29,"assigned":1}]})
    );
    assert_eq!(result[5]["result"]["structuredContent"]["items"][0]["ids"], json!(["old"]));
}

#[test]
fn compact_earnings_boundaries_and_ledger_versions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compact-earned-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let data = "deposit p 100\ndeposit m 100\noffer a p 20\nclaim a m\n";
    fs::write(&path, data).unwrap();
    let call = |ids: &str, rev: &str| ("earnings", json!({"who":"m","cost":3,"ids":ids,"revision":rev}));
    let head = session(&dir.0, &[], vec![call("a", "latest")]);
    let revision = head[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let ids = (0..32767).map(|i| format!("x{i}")).collect::<Vec<_>>().join(" ");
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            call("a", "snapshot"),
            call("a", &format!("snapshot-{revision}")),
            call("a", revision),
            call(&format!("a {ids}"), "latest"),
            call(&format!("a {ids} extra"), "latest"),
            call("a missing a", "latest"),
            call("a  b", "latest"),
            call("a ", "latest"),
            call(" a", "latest"),
            call("a\tb", "latest"),
            call("", "latest"),
        ],
        |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "accept a p").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(1)["legend"]["A"], "open");
    assert_eq!(page(1)["margin"], -3);
    assert!(replies[2]["result"]["content"][0]["text"].as_str().unwrap().contains("ledger_changed"));
    assert_eq!(page(3)["codes"], format!("A{}", "B".repeat(32767)));
    assert_eq!(page(3)["legend"], json!({"A":"paid","B":"missing"}));
    assert_eq!(page(3)["margin"], 16);
    assert_ne!(page(3)["revision"], revision);
    assert_eq!(replies[4]["error"]["code"], -32602);
    assert!(replies[5]["result"]["content"][0]["text"].as_str().unwrap().contains("Duplicate job ID"));
    for r in &replies[6..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn compact_exact_checks_the_whole_event_budget_before_publication() {
    use std::fmt::Write as _;
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-budget-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 1000000\noffer s p 10 {x}\nprove s m 78\n");
    for n in 0..4097 {
        writeln!(text, "offer {n:0245} p 20 {x}").unwrap();
    }
    fs::write(&path, &text).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let query = |limit: usize| json!({"compact":true,"limit":limit,"unit_cost":2,"min_margin":69632});
    let preview = run(vec![("reuse_exact", query(4096))])[0]["result"]["structuredContent"].clone();
    assert_eq!(preview["margin"], 69632);
    assert_eq!(preview["eligible"], true);
    assert_eq!(preview["ids"].as_str().unwrap().split(' ').count(), 4096);
    assert_eq!(preview["sources"], vec!["s"; 4096].join(" "));
    let mut bounded = query(32768);
    bounded["max_event_bytes"] = json!(1048576);
    bounded["prepare"] = json!(true);
    let sized = run(vec![("reuse_exact", bounded)]);
    let sized = &sized[0]["result"]["structuredContent"];
    assert_eq!(sized["event_bytes"], 1048576);
    assert_eq!(sized["next_event_bytes"], 256);
    assert_eq!(sized["ids"], preview["ids"]);
    assert_eq!(sized["margin"], preview["margin"]);
    assert!(sized["ticket"].is_string());
    let commit = |n| {
        let mut args = query(n);
        args["commit_revision"] = preview["revision"].clone();
        ("reuse_exact", args)
    };
    let mut high = commit(4096);
    high.1["min_margin"] = json!(69633);
    let rejected = run(vec![("reuse_exact", query(4097)), commit(4097), high, ("reuse_exact", query(32769))]);
    for r in &rejected[..2] {
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("limit 4096"));
    }
    assert_eq!(rejected[2]["result"]["isError"], true);
    assert_eq!(rejected[3]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    let replies = run(vec![
        commit(4096),
        commit(4096),
        ("earnings", json!({"who":"m","ids":preview["ids"],"cost":preview["cost"]})),
        ("reuse_exact", query(1)),
    ]);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["status"], "paid");
    assert_eq!(page(0)["ids"], preview["ids"]);
    assert_eq!(page(0)["sources"], preview["sources"]);
    assert_eq!(replies[1]["result"]["isError"], true);
    assert_eq!(page(2)["codes"], "A".repeat(4096));
    assert_eq!(page(2)["legend"]["A"], "paid");
    assert_eq!(page(2)["margin"], preview["margin"]);
    assert_eq!(page(3)["ids"], format!("{:0245}", 4096));
    assert_eq!(fs::metadata(&path).unwrap().len() as usize, text.len() + 1024 * 1024);
}

#[test]
fn exact_candidates_never_expand_to_the_whole_market() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-subset-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let rule = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "check 6861732078\ndeposit p 2000\ndeposit m 500\noffer a p 10 {x}\nprove a m 78\noffer b p 10 {y}\nprove b m 79\noffer c p 10 {rule}\nprove c m 78\noffer outside p 500 {x}\noffer wide p 300 {rule}\noffer private p 110 rival {x}\noffer mine m 110 {x}\noffer gone p 90 {x}\ncancel gone p\noffer z p 20 {x}\noffer j p 20 {x}\noffer k p 30 m {y}\noffer zero p 10 {x}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let query = |ids: Value| ("reuse_exact", json!({"candidates":ids,"unit_cost":9,"limit":2,"min_margin":1}));
    let scoped = query(json!(["z", "private", "wide", "gone", "mine", "k", "unknown", "zero", "j", "a"]));
    let mut many: Vec<_> = (0..1024).map(|i| format!("missing{i}")).collect();
    let res = run(vec![scoped.clone(), query(json!([])), query(json!(many))]);
    let preview = &res[0]["result"]["structuredContent"];
    assert_eq!(preview["ids"], json!(["k", "j"]));
    assert_eq!(preview["sources"], json!(["b", "a"]));
    assert_eq!(preview["scanned"], 10);
    for r in &res[1..] {
        assert_eq!(r["result"]["structuredContent"]["eligible"], false);
    }
    many.push("j".into());
    let commit = |ids| {
        let mut call = query(ids);
        call.1["commit_revision"] = preview["revision"].clone();
        call
    };
    let bad = run(vec![
        commit(json!(null)),
        commit(json!(["j", "j"])),
        commit(json!(many)),
        commit(json!(["a b"])),
        commit(json!([])),
    ]);
    for r in &bad[..4] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(bad[4]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let pay = commit(scoped.1["candidates"].clone());
    let paid = run(vec![pay.clone(), pay]);
    assert_eq!(paid[0]["result"]["structuredContent"]["ids"], preview["ids"]);
    assert_eq!(paid[1]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{data}reuse k m b\nreuse j m a\n"));
}

#[test]
fn prepared_exact_is_scoped_consumed_and_pinned_to_the_reviewed_revision() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ticket-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let data = format!("deposit p 500\noffer a p 10 {x}\nprove a m 78\noffer outside p 100 {x}\noffer j p 20 {x}\n");
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let prepare = |floor| ("reuse_exact", json!({"prepare":true,"unit_cost":2,"min_margin":floor,"candidates":["j"]}));
    let preview = run(vec![prepare(17)])[0]["result"]["structuredContent"].clone();
    assert_eq!(preview["ids"], json!(["j"]));
    assert_eq!(preview["margin"], 17);
    let pay = ("commit_exact", json!({"ticket":preview["ticket"]}));
    let invalid = run(vec![
        pay.clone(),
        prepare(17),
        prepare(18),
        pay.clone(),
        prepare(16),
        pay.clone(),
        ("commit_exact", json!({"ticket":preview["ticket"],"ids":["outside"]})),
        ("reuse_exact", json!({"prepare":true,"unit_cost":2,"min_margin":0,"commit_revision":preview["revision"]})),
    ]);
    for i in [0, 3, 5] {
        assert_eq!(invalid[i]["result"]["isError"], true);
    }
    assert!(invalid[2]["result"]["structuredContent"].get("ticket").is_none());
    for i in [6, 7] {
        assert_eq!(invalid[i]["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = run(vec![prepare(17), ("commit_exact", json!({"ticket":"wrong"})), pay.clone(), pay]);
    assert_eq!(paid[1]["result"]["isError"], true);
    let receipt = &paid[2]["result"]["structuredContent"];
    assert_eq!(receipt["status"], "paid");
    assert_eq!(receipt["ticket"], preview["ticket"]);
    assert_ne!(receipt["next_revision"], preview["revision"]);
    assert_eq!(paid[3]["result"]["isError"], true);
    let before = format!("{data}reuse j m a\n");
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    let all = ("reuse_exact", json!({"prepare":true,"unit_cost":2,"min_margin":1}));
    let ticket = run(vec![all.clone()])[0]["result"]["structuredContent"]["ticket"].clone();
    let submit = ("commit_exact", json!({"ticket":ticket}));
    let changed = format!("{before}deposit p 1\n");
    let stale = session_after(&dir.0, &["--as", "m"], vec![all, submit.clone(), submit], |i| {
        if i == 0 {
            fs::write(&path, &changed).unwrap()
        }
    });
    for (i, code) in [(1, "ledger_changed"), (2, "preview_expired")] {
        assert!(stale[i]["result"]["content"][0]["text"].as_str().unwrap().starts_with(code));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
}

#[test]
fn prepared_exact_earnings_match_the_post_commit_ledger_with_mixed_funding() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-receipt-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let data = format!(
        "deposit p 500\ngrant pool 90\ndeposit pool 10\noffer a p 10 {x}\nprove a m 78\noffer b p 10 {y}\nprove b m 79\noffer outside p 100 {x}\noffer 혼합 pool 100 {x}\noffer j p 20 m {y}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let prepare = ("reuse_exact", json!({"prepare":true,"unit_cost":9,"min_margin":11,"candidates":["혼합","j"]}));
    let preview = run(vec![prepare.clone()])[0]["result"]["structuredContent"].clone();
    assert_eq!(preview["ids"], json!(["j", "혼합"]));
    let ticket = &preview["ticket"];
    let pay = ("commit_exact", json!({"ticket":ticket,"with_earnings":true}));
    let result = run(vec![
        prepare,
        ("commit_exact", json!({"ticket":ticket,"with_earnings":"true"})),
        ("commit_exact", json!({"ticket":ticket,"with_earnings":true,"cost":0})),
        pay.clone(),
        pay,
    ]);
    for r in &result[1..3] {
        assert_eq!(r["error"]["code"], -32602);
    }
    let paid = &result[3]["result"]["structuredContent"];
    assert_eq!(paid["status"], "paid");
    assert!(paid.get("earnings_error").is_none());
    assert_eq!(result[4]["result"]["isError"], true);
    let separate =
        run(vec![("earnings", json!({"who":"m","ids":"j 혼합","cost":18,"revision":paid["next_revision"]}))]);
    let receipt = &paid["earnings"];
    assert_eq!(receipt, &separate[0]["result"]["structuredContent"]);
    assert_eq!(receipt["codes"], "AA");
    assert_eq!(receipt["legend"], json!({"A":"paid"}));
    assert_eq!(receipt["free"], 85);
    assert_eq!(receipt["margin"], 11);
    assert_eq!(receipt["revision"], paid["next_revision"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{data}reuse j m b\nreuse 혼합 m a\n"));
}

#[test]
fn exact_arrivals_consume_only_a_valid_poll_and_match_explicit_candidates() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-direct-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let before = format!("deposit p 5000\noffer src p 10 {x}\nprove src m 78\noffer old p 500 {x}\n");
    let delta = format!(
        "offer z p 20 {x}\noffer a p 20 {x}\noffer gone p 90 {x}\ncancel gone p\noffer private p 100 rival {x}\n"
    );
    let start = ("offer_changes", json!({}));
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    fs::write(&path, &before).unwrap();
    let rev = run(vec![start.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    fs::write(&path, format!("{before}{delta}")).unwrap();
    let args = json!({"prepare":true,"unit_cost":2,"min_margin":34,"candidates":["a","private","z"]});
    let expected = run(vec![("reuse_exact", args)])[0]["result"]["structuredContent"].clone();
    assert_eq!(expected["ids"], json!(["a", "z"]));
    fs::write(&path, &before).unwrap();
    let query = |r: &Value| ("reuse_exact", json!({"prepare":true,"unit_cost":2,"min_margin":34,"since":r}));
    let mut calls = vec![start];
    for (key, value) in
        [("prepare", json!(false)), ("candidates", json!([])), ("commit_revision", rev.clone()), ("limit", json!(513))]
    {
        let mut bad = query(&rev);
        bad.1["compact"] = json!(true);
        bad.1[key] = value;
        calls.push(bad);
    }
    calls.extend([
        query(&expected["revision"]),
        query(&rev),
        ("commit_exact", json!({"ticket":expected["ticket"],"with_earnings":true})),
        query(&expected["revision"]),
        query(&rev),
    ]);
    let result = session_after(&dir.0, &["--as", "m"], calls, |i| {
        if i == 0 {
            write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{delta}").unwrap();
        }
    });
    for r in &result[1..5] {
        assert_eq!(r["error"]["code"], -32602);
    }
    for i in [5, 9] {
        assert_eq!(result[i]["result"]["isError"], true);
    }
    assert_eq!(result[6]["result"]["structuredContent"], expected);
    assert_eq!(result[7]["result"]["structuredContent"]["status"], "paid");
    let empty = &result[8]["result"]["structuredContent"];
    assert_eq!(empty["scanned"], 0);
    assert_eq!(empty["eligible"], false);
    assert!(empty.get("ticket").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{before}{delta}reuse a m src\nreuse z m src\n"));
}

#[test]
fn retained_arrivals_reprice_after_payment_without_consuming_later_offers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-retained-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let before = format!("deposit p 5000\noffer src p 10 {x}\nprove src m 78\noffer old p 800 {x}\n");
    let delta = format!("offer a p 40 {x}\noffer b p 20 {x}\noffer c p 30 {x}\n");
    let start = ("offer_changes", json!({}));
    fs::write(&path, &before).unwrap();
    let first = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    let poll = |rev: &Value| {
        ("reuse_exact", json!({"since":rev,"retain":true,"unit_cost":25,"min_margin":1,"limit":1,"prepare":true}))
    };
    let append = |s: &str| write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{s}").unwrap();
    let run = |calls| {
        fs::write(&path, &before).unwrap();
        session_after(&dir.0, &["--as", "m"], calls, |i| match i {
            0 => append(&delta),
            2 => append(&format!("cancel c p\noffer new p 900 {x}\n")),
            _ => {}
        })
    };
    let initial = run(vec![start.clone(), poll(&first)]);
    let a = &initial[1]["result"]["structuredContent"];
    assert_eq!(a["ids"], json!(["a"]));
    let resume = ("reuse_exact", json!({"resume":a["resume"],"unit_cost":2,"min_margin":1,"prepare":true}));
    let replies = run(vec![
        start,
        poll(&first),
        ("commit_exact", json!({"ticket":a["ticket"]})),
        resume.clone(),
        poll(&a["revision"]),
        resume.clone(),
    ]);
    assert_eq!(replies[2]["result"]["structuredContent"]["status"], "paid");
    let b = &replies[3]["result"]["structuredContent"];
    assert_eq!(b["ids"], json!(["b"]));
    assert_eq!(b["margin"], 17);
    assert_eq!(b["scanned"], 3);
    assert_eq!(replies[4]["result"]["structuredContent"]["ids"], json!(["new"]));
    assert!(replies[5]["result"].to_string().contains("arrivals_expired"));
    let mut invalid = vec![resume.clone()];
    for (key, value) in [
        ("candidates", json!([])),
        ("since", first),
        ("retain", json!(true)),
        ("prepare", json!(false)),
        ("commit_revision", a["revision"].clone()),
    ] {
        let mut query = resume.clone();
        query.1[key] = value;
        invalid.push(query);
    }
    let fresh = session(&dir.0, &["--as", "m"], invalid);
    assert!(fresh[0]["result"].to_string().contains("arrivals_expired"));
    for r in &fresh[1..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn retained_rank_matches_explicit_ids_when_cost_limit_or_revision_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-retained-rank-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let before = format!("deposit p 5000\noffer src p 10 {x}\nprove src m 78\n");
    let delta = format!("offer d p 10 {x}\noffer b p 30 {x}\noffer a p 30 {x}\noffer z p 40 {x}\n");
    fs::write(&path, &before).unwrap();
    let start = ("offer_changes", json!({}));
    let rev = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    let poll =
        ("reuse_exact", json!({"since":rev,"retain":true,"unit_cost":10,"min_margin":1,"limit":2,"prepare":true}));
    let run = |calls| {
        fs::write(&path, &before).unwrap();
        session_after(&dir.0, &["--as", "m"], calls, |i| {
            let mut append = fs::OpenOptions::new().append(true).open(&path).unwrap();
            if i == 0 {
                write!(append, "{delta}").unwrap();
            }
            if i == 17 {
                writeln!(append, "cancel z p").unwrap();
            }
        })
    };
    let first = run(vec![start.clone(), poll.clone()]);
    let token = &first[1]["result"]["structuredContent"]["resume"];
    let mut calls = vec![start, poll];
    for (unit, limit) in [(38, 1), (10, 2), (10, 4), (30, 3), (50, 4), (0, 4), (9, 1), (0, 4), (0, 4)] {
        let mut args = json!({"unit_cost":unit,"limit":limit,"min_margin":1,"prepare":true,"resume":token});
        calls.push(("reuse_exact", args.clone()));
        args.as_object_mut().unwrap().remove("resume");
        args["candidates"] = json!(["d", "a", "z", "b"]);
        calls.push(("reuse_exact", args));
    }
    let replies = run(calls);
    for pair in replies[2..].as_chunks::<2>().0 {
        let preview = &pair[0]["result"]["structuredContent"];
        assert_eq!(preview["status"], "preview");
        assert_eq!(*preview, pair[1]["result"]["structuredContent"]);
    }
    assert_eq!(replies[4]["result"]["structuredContent"]["ids"], json!(["z", "a"]));
    assert_eq!(replies[18]["result"]["structuredContent"]["ids"], json!(["a", "b", "d"]));
}

#[test]
fn only_a_paid_retained_batch_advances_the_ranked_prefix() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-paid-prefix-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let before = format!("deposit p 5000\noffer src p 10 {x}\nprove src m 78\n");
    let delta = format!("offer a p 10 {x}\noffer b p 40 {x}\noffer c p 40 {x}\noffer d p 20 {x}\n");
    let start = ("offer_changes", json!({}));
    fs::write(&path, &before).unwrap();
    let rev = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    let poll =
        ("reuse_exact", json!({"since":rev,"retain":true,"prepare":true,"limit":2,"unit_cost":30,"min_margin":1}));
    let run = |calls| {
        fs::write(&path, &before).unwrap();
        session_after(&dir.0, &["--as", "m"], calls, |i| {
            if i == 0 {
                write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{delta}").unwrap();
            }
        })
    };
    let initial = run(vec![start.clone(), poll.clone()]);
    let first = &initial[1]["result"]["structuredContent"];
    assert_eq!(first["ids"], json!(["b", "c"]));
    let resume = |cost| {
        ("reuse_exact", json!({"resume":first["resume"],"prepare":true,"limit":4,"unit_cost":cost,"min_margin":1}))
    };
    let pay = ("commit_exact", json!({"ticket":first["ticket"]}));
    let mut calls =
        vec![start, poll, ("commit_exact", json!({"ticket":"wrong"})), pay.clone(), pay, resume(19), resume(0)];
    let second = run(calls.clone());
    let remaining = &second[6]["result"]["structuredContent"];
    assert_eq!(remaining["ids"], json!(["d", "a"]));
    calls.push(("commit_exact", json!({"ticket":remaining["ticket"]})));
    calls.push(resume(0));
    let result = run(calls);
    for i in [2, 4] {
        assert_eq!(result[i]["result"]["isError"], true);
    }
    for i in [3, 7] {
        assert_eq!(result[i]["result"]["structuredContent"]["status"], "paid");
    }
    for i in [5, 8] {
        assert_eq!(result[i]["result"]["structuredContent"]["ids"], json!([]));
    }
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{before}{delta}reuse b m src\nreuse c m src\nreuse d m src\nreuse a m src\n")
    );
}

#[test]
fn mixed_width_exact_previews_keep_the_same_events_in_both_encodings() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-exact-widths-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let source = format!("{}yz", "가".repeat(166));
    let long = "r".repeat(500);
    let data = format!(
        "deposit p 5000\noffer s p 10 {x}\nprove s m 78\noffer {source} p 10 {y}\nprove {source} m 79\noffer b p 20 {y}\noffer {long} p 40 {x}\noffer 한글 p 30 {y}\n"
    );
    fs::write(&path, &data).unwrap();
    let preview = |compact| ("reuse_exact", json!({"unit_cost":2,"min_margin":1,"compact":compact,"prepare":true}));
    let replies = session(&dir.0, &["--as", "m"], vec![preview(false), preview(true)]);
    let array = &replies[0]["result"]["structuredContent"];
    let compact = &replies[1]["result"]["structuredContent"];
    assert_eq!(array["ids"], json!([long, "한글", "b"]));
    assert_eq!(array["sources"], json!(["s", source, source]));
    assert_eq!(compact["ids"], format!("{long} 한글 b"));
    assert_eq!(compact["sources"], format!("s {source} {source}"));
    assert_eq!(array["ticket"], compact["ticket"]);
    let paid = session(
        &dir.0,
        &["--as", "m"],
        vec![preview(false), ("commit_exact", json!({"ticket":compact["ticket"],"with_earnings":true}))],
    );
    assert_eq!(paid[1]["result"]["structuredContent"]["earnings"]["margin"], 79);
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        format!("{data}reuse {long} m s\nreuse 한글 m {source}\nreuse b m {source}\n")
    );
}

#[test]
fn reuse_curve_prices_every_prefix_without_replacing_a_ticket() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-curve-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut data =
        format!("deposit p 500000\noffer src p 10 {proof}\nprove src m 78\noffer hidden p 1000 rival {proof}\n");
    for i in 0..540 {
        data.push_str(&format!("offer j{i:03} p {} {proof}\n", 2 + i / 3));
    }
    fs::write(&path, &data).unwrap();
    let curve = ("reuse_costs", json!({"who":"m","costs":"curve","limit":512}));
    let quotes = |limit| ("reuse_costs", json!({"who":"m","costs":(0..256).collect::<Vec<_>>(),"limit":limit}));
    let preview = ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"limit":1,"prepare":true}));
    let actor = &["--as", "m"];
    let first = session(&dir.0, actor, vec![preview.clone()]);
    let ticket = &first[0]["result"]["structuredContent"]["ticket"];
    let mut calls = vec![preview, ("reuse_costs", json!({"who":"m","costs":[999]})), curve.clone()];
    let limits = [1, 2, 3, 64, 511, 512];
    calls.extend(limits.map(quotes));
    calls.push(("commit_exact", json!({"ticket":ticket})));
    calls.push(curve.clone());
    let replies = session(&dir.0, actor, calls);
    let get = |i: usize| &replies[i]["result"]["structuredContent"];
    let totals: Vec<u64> = serde_json::from_value(get(2)["totals"].clone()).unwrap();
    assert_eq!(totals.len(), 512);
    assert_eq!(totals[0], 171);
    for (i, limit) in limits.into_iter().enumerate() {
        let quote = get(i + 3);
        assert_eq!(get(2)["revision"], quote["revision"]);
        for unit in 0..256 {
            let (count, earned) = wtn::profitable_prefix(&totals[..limit], unit as u64);
            assert_eq!(quote["counts"][unit], count);
            assert_eq!(quote["earned"][unit], earned);
        }
    }
    assert_eq!(get(9)["status"], "paid");
    assert_ne!(get(10)["revision"], get(2)["revision"]);
    assert_ne!(get(10)["totals"], get(2)["totals"]);
    let invalid = session(
        &dir.0,
        actor,
        vec![
            ("reuse_costs", json!({"who":"m","costs":"Curve"})),
            ("reuse_costs", json!({"who":"m","costs":"curve","limit":513})),
            ("reuse_exact", json!({"unit_cost":1,"min_margin":0,"costs":"curve"})),
        ],
    );
    assert!(invalid.iter().all(|v| v["error"]["code"] == -32602));
}

#[test]
fn reuse_cost_ceiling_meets_margin_and_preserves_ticket() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ceiling-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer a p 20 {proof}\noffer b p 10 m {proof}\noffer private p 80 rival {proof}\ngrant q 100\noffer free q 60 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let quote =
        |minimum, limit| ("reuse_costs", json!({"who":"m","costs":"ceiling","min_margin":minimum,"limit":limit}));
    let cases = [
        (0, 2, Some(18), 1, 19, 1),
        (10, 2, Some(9), 1, 19, 10),
        (11, 2, Some(8), 2, 28, 12),
        (28, 2, Some(0), 2, 28, 28),
        (29, 2, None, 0, 0, 0),
        (11, 1, Some(8), 1, 19, 11),
    ];
    let mut calls = vec![("reuse_costs", json!({"who":"m","costs":[999]}))];
    for (minimum, limit, unit, ..) in cases {
        calls.push(quote(minimum, limit));
        let price = unit.unwrap_or(0);
        calls.push(("reuse_costs", json!({"who":"m","costs":[price,price+1],"min_margin":minimum,"limit":limit})));
    }
    let replies = session(&dir.0, &[], calls);
    let get = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, (_, _, unit, count, earned, margin)) in cases.into_iter().enumerate() {
        let (out, prices) = (get(i * 2 + 1), get(i * 2 + 2));
        assert_eq!(out.get("max_unit_cost"), Some(&json!(unit)));
        assert_eq!(out["count"], count);
        assert_eq!(out["earned"], earned);
        assert_eq!(out["margin"], margin);
        assert_eq!(out["revision"], prices["revision"]);
        assert_eq!(prices["eligible"], json!([unit.is_some(), false]));
        assert!(out.get("ticket").is_none() && out.get("ids").is_none());
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let actor = &["--as", "m"];
    let preview =
        ("reuse_exact", json!({"unit_cost":8,"min_margin":11,"prepare":true,"if_revision":get(1)["revision"]}));
    let first = session(&dir.0, actor, vec![preview.clone()]);
    let ticket = &first[0]["result"]["structuredContent"]["ticket"];
    assert!(ticket.is_string());
    let batch = ("reuse_costs", json!({"who":"m","costs":"ceiling","min_margin":[11,28,29,0],"limit":[2,2,2,1]}));
    let replies = session(
        &dir.0,
        actor,
        vec![preview.clone(), quote(11, 2), batch.clone(), ("commit_exact", json!({"ticket":ticket})), batch, preview],
    );
    let values = &replies[2]["result"]["structuredContent"];
    assert_eq!(values["max_unit_cost"], json!([8, 0, null, 18]));
    assert_eq!(values["revision"], get(1)["revision"]);
    assert_eq!(replies[3]["result"]["structuredContent"]["status"], "paid");
    let empty = &replies[4]["result"]["structuredContent"];
    assert_ne!(empty["revision"], values["revision"]);
    assert_eq!(empty["max_unit_cost"], json!([null, null, null, null]));
    assert_eq!(replies[5]["result"]["isError"], true);
}

#[test]
fn reuse_costs_matches_previews_and_leaves_the_prepared_ticket_intact() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compare-costs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer a p 20 {proof}\noffer b p 10 {proof}\noffer private p 80 rival {proof}\ngrant q 100\noffer free q 60 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let costs = json!([9, 2, 9, 19, 0, 256000000000u64]);
    let compare = ("reuse_costs", json!({"who":"m","costs":costs,"min_margin":10}));
    let replies = session(&dir.0, &[], vec![compare.clone()]);
    let result = &replies[0]["result"]["structuredContent"];
    assert_eq!(result["counts"], json!([1, 2, 1, 0, 2, 0]));
    assert_eq!(result["earned"], json!([19, 28, 19, 0, 28, 0]));
    assert_eq!(result["margins"], json!([10, 24, 10, 0, 28, 0]));
    assert_eq!(result["eligible"], json!([true, true, true, false, true, false]));
    assert!(result.get("ticket").is_none());
    let mut invalid = vec![];
    for v in [json!([]), json!([-1]), json!([1.5]), json!([true]), json!([256000000001u64]), json!(vec![0; 257])] {
        invalid.push(("reuse_costs", json!({"who":"m","costs":v})));
    }
    invalid.push(("reuse_costs", json!({"who":"m","costs":[0],"limit":513})));
    for r in session(&dir.0, &[], invalid) {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let preview = ("reuse_exact", json!({"unit_cost":2,"min_margin":10,"prepare":true}));
    let actor = &["--as", "m"];
    let a = session(&dir.0, actor, vec![preview.clone()]);
    let ticket = &a[0]["result"]["structuredContent"]["ticket"];
    let r = session(&dir.0, actor, vec![preview, compare.clone(), ("commit_exact", json!({"ticket":ticket})), compare]);
    assert_eq!(r[1]["result"]["structuredContent"], *result);
    assert_eq!(r[2]["result"]["structuredContent"]["status"], "paid");
    assert_eq!(r[3]["result"]["structuredContent"]["counts"], json!([0, 0, 0, 0, 0, 0]));
}

#[test]
fn price_comparison_never_expands_the_prepared_batch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-costs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer a p 20 {proof}\noffer b p 10 m {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let actor = &["--as", "m"];
    let preview = json!({"unit_cost":9,"min_margin":10,"prepare":true});
    let first = session(&dir.0, actor, vec![("reuse_exact", preview.clone())]);
    let old = &first[0]["result"]["structuredContent"];
    let mut args = preview.clone();
    args["costs"] = json!([0, 9, 19, 9]);
    args["if_revision"] = old["revision"].clone();
    let mut bad = Vec::new();
    for (field, value) in [
        ("costs", json!([])),
        ("costs", Value::Null),
        ("costs", json!([true])),
        ("costs", json!(vec![0; 257])),
        ("costs", json!([256000000001u64])),
        ("limit", json!(513)),
        ("if_revision", json!("latest")),
        ("commit_revision", old["revision"].clone()),
    ] {
        let mut q = args.clone();
        q[field] = value;
        q["compact"] = json!(true);
        q["prepare"] = json!(false);
        bad.push(("reuse_exact", q));
    }
    for reply in session(&dir.0, actor, bad) {
        assert_eq!(reply["error"]["code"], -32602);
    }
    let mut subset = args.clone();
    subset["candidates"] = json!(["b"]);
    let commit = ("commit_exact", json!({"ticket":old["ticket"]}));
    let r = session(
        &dir.0,
        actor,
        vec![("reuse_exact", subset), ("reuse_exact", args.clone()), commit.clone(), ("reuse_exact", args), commit],
    );
    let small = &r[0]["result"]["structuredContent"];
    assert_eq!(small["comparison"]["counts"], json!([1, 0, 0, 0]));
    assert!(small.get("ticket").is_none());
    let a = &r[1]["result"]["structuredContent"];
    assert_eq!(a["ids"], json!(["a"]));
    assert_eq!(a["ticket"], old["ticket"]);
    assert_eq!(
        a["comparison"],
        json!({"limit":10,"min_margin":10,"counts":[2,1,0,1],"earned":[28,19,0,19],"margins":[28,10,0,10],"eligible":[true,true,false,true]})
    );
    assert_eq!(r[2]["result"]["structuredContent"]["status"], "paid");
    assert!(r[3]["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    assert_eq!(r[4]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(path).unwrap(), data + "reuse a m src\n");
}

#[test]
fn retained_candidates_stay_scoped_and_replace_the_previous_set() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-fixed-set-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer outside p 500 {proof}\noffer z p 20 {proof}\noffer a p 20 m {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let keep =
        |ids| ("reuse_exact", json!({"prepare":true,"retain":true,"candidates":ids,"unit_cost":19,"min_margin":0}));
    let first = keep(json!(["z", "a"]));
    let empty = keep(json!([]));
    let r = run(vec![first.clone(), keep(json!(["a", "z"])), empty.clone()]);
    let result = |i: usize| &r[i]["result"]["structuredContent"];
    let token = &result(0)["resume"];
    assert!(token.is_string() && result(0).get("ticket").is_none());
    assert_eq!(token, &result(1)["resume"]);
    let revision = result(0)["revision"].as_str().unwrap();
    assert_eq!(token, &deals::hash(format!("candidates {revision} m a z").as_bytes()));
    let none = &result(2)["resume"];
    assert_ne!(token, none);
    let resume = |t: &Value| ("reuse_exact", json!({"resume":t,"unit_cost":0,"min_margin":0,"limit":1,"prepare":true}));
    let preview = run(vec![first.clone(), resume(token)]);
    let ticket = &preview[1]["result"]["structuredContent"]["ticket"];
    let mut invalid = vec![];
    for (key, value) in [
        ("prepare", json!(false)),
        ("limit", json!(513)),
        ("candidates", json!(["z", "a", "z"])),
        ("candidates", json!(["x".repeat(501)])),
        ("candidates", json!(null)),
    ] {
        let mut args = first.1.clone();
        args["compact"] = json!(true);
        args[key] = value;
        invalid.push(("reuse_exact", args));
    }
    for reply in run(invalid) {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let replies = run(vec![
        first,
        resume(token),
        ("commit_exact", json!({"ticket":ticket})),
        resume(token),
        empty,
        resume(token),
        resume(none),
    ]);
    let got = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(got(1)["ids"], json!(["a"]));
    assert_eq!(got(2)["status"], "paid");
    assert_eq!(got(3)["ids"], json!(["z"]));
    assert!(replies[5].to_string().contains("arrivals_expired"));
    assert_eq!(got(4)["ids"], json!([]));
    assert_eq!(replies[6]["result"]["isError"], true);
}

#[test]
fn shared_prefix_orders_are_literal_bounded_and_match_array_tickets() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-prefix-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {hash}\nprove src m 78\noffer 건-1 p 20 {hash}\noffer 건-2 p 20 {hash}\noffer 건-10 p 500 {hash}\n"
    );
    fs::write(&path, &data).unwrap();
    let query =
        |ids| ("reuse_exact", json!({"candidates":ids,"unit_cost":1,"min_margin":0,"prepare":true,"retain":true}));
    let compact = |prefix: &str, suffixes: &str| query(json!({"prefix":prefix,"suffixes":suffixes}));
    let many = (0..1024).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let long = "한".repeat(166);
    let mut calls = vec![
        query(json!(["건-2", "건-1"])),
        compact("건-", "2 1"),
        compact("", "건-1 건-2"),
        compact(&long, "ab"),
        compact("other-", &many),
    ];
    for text in ["", " 1", "1 ", "1  2", "2 1 2", "1\t2", "1\u{3000}2", "#", "\""] {
        calls.push(compact("건-", text));
    }
    calls.extend([
        compact("건 -", "1"),
        compact(&long, "abc"),
        compact("", &format!("{many} end")),
        query(json!({"prefix":"건-","suffixes":"1","extra":true})),
        query(json!({"prefix":"건-"})),
        query(json!({"prefix":null,"suffixes":"1"})),
    ]);
    let r = session(&dir.0, &["--as", "m"], calls);
    let result = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(result(0)["ids"], json!(["건-1", "건-2"]));
    assert!(result(0)["ticket"].is_string() && result(0)["resume"].is_string());
    assert_eq!(result(0), result(1));
    assert_eq!(result(0), result(2));
    assert_eq!(result(3)["scanned"], 1);
    assert_eq!(result(4)["scanned"], 1024);
    for bad in &r[5..] {
        assert_eq!(bad["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
}

#[test]
fn packed_orders_round_trip_shared_and_mixed_sources_without_changing_the_ticket() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-packed-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {x}\nprove src m 78\noffer alt p 10 {y}\nprove alt m 79\noffer 건-a p 60 {x}\noffer 건-ab p 50 {x}\noffer 건-나 p 40 {y}\noffer 건-1 p 30 {x}\noffer 건-10 p 500 {y}\n"
    );
    fs::write(&path, &data).unwrap();
    let query = |limit, unit| {
        (
            "reuse_exact",
            json!({"packed":true,"retain":true,"prepare":true,"unit_cost":unit,"min_margin":0,"costs":[0,100],"limit":limit,"candidates":{"prefix":"건-","suffixes":"1 나 ab a"}}),
        )
    };
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let mut plain = query(512, 0);
    plain.1.as_object_mut().unwrap().remove("packed");
    plain.1["compact"] = json!(true);
    let mut invalid = query(512, 0);
    invalid.1["compact"] = json!(true);
    let r = run(vec![plain, query(512, 0), query(2, 0), query(10, 100), invalid]);
    let result = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(result(0)["ids"], "건-a 건-ab 건-나 건-1");
    assert_eq!(result(1)["suffixes"], "a ab 나 1");
    assert_eq!(result(1)["prefix"], "건-");
    assert_eq!(result(1)["sources"], "src src alt src");
    assert!(result(1).get("ids").is_none() && result(1).get("source").is_none());
    for key in ["ticket", "resume", "comparison", "margin", "earned"] {
        assert!(!result(0)[key].is_null());
        assert_eq!(result(0)[key], result(1)[key]);
    }
    assert_eq!(result(2)["source"], "src");
    assert!(result(2).get("sources").is_none());
    assert_eq!(result(3)["suffixes"], "");
    assert_eq!(result(3)["sources"], "");
    assert!(result(3).get("ticket").is_none());
    assert_eq!(r[4]["error"]["code"], -32602);
    let more = run(vec![
        query(2, 0),
        (
            "reuse_exact",
            json!({"resume":result(2)["resume"],"prepare":true,"packed":true,"unit_cost":0,"min_margin":0,"limit":512,"costs":[0,100]}),
        ),
        ("commit_exact", json!({"ticket":result(0)["ticket"],"with_earnings":true})),
    ]);
    let resumed = &more[1]["result"]["structuredContent"];
    assert_eq!(resumed["prefix"], "건-");
    assert_eq!(resumed["suffixes"], result(1)["suffixes"]);
    assert_eq!(more[2]["result"]["structuredContent"]["status"], "paid");
}

#[test]
fn prefixed_reconciliation_and_phase_queries_match_literal_ids() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reconcile-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(
        &path,
        format!(
            "deposit p 5000\noffer 건-1 p 20 {proof}\nprove 건-1 m 78\noffer 건-나 p 30 {proof}\noffer 2 p 50 {proof}\n"
        ),
    )
    .unwrap();
    let ids = |s: &str| json!({"prefix":"건-","suffixes":s});
    let earn = |v: Value| ("earnings", json!({"who":"m","ids":v,"cost":2,"revision":"latest"}));
    let phase = |v: Value| ("phases", json!({"ids":v}));
    let watch = |v: Value| ("watch_phases", json!({"ids":v}));
    let full = json!("건-나 건-2 건-1 건-나");
    let dup = ids("나 2 1 나");
    let long = "한".repeat(166);
    let r = session(
        &dir.0,
        &[],
        vec![
            earn(json!("건-나 건-2 건-1")),
            earn(ids("나 2 1")),
            earn(dup.clone()),
            phase(full.clone()),
            phase(dup.clone()),
            watch(full),
            watch(dup),
            phase(json!({"prefix":long,"suffixes":"ab"})),
            phase(json!({"prefix":long,"suffixes":"abc"})),
            watch(ids("a  b")),
            watch(ids("")),
            watch(ids("a\tb")),
            watch(ids("a #")),
            watch(json!({"prefix":"건-","suffixes":"1","extra":true})),
            earn(json!({"suffixes":"1"})),
            phase(ids(&vec!["1"; 32769].join(" "))),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0)["earned"], 19);
    assert_eq!(page(0), page(1));
    assert_eq!(r[2]["result"]["isError"], true);
    assert_eq!(page(3), page(4));
    assert_eq!(page(5), page(6));
    assert!(page(6)["watch"].is_string());
    assert_eq!(page(7)["codes"], "A");
    for bad in &r[8..] {
        assert_eq!(bad["error"]["code"], -32602);
    }
}

#[test]
fn repricing_reuses_only_current_opportunities_and_refreshes_tickets() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-exact-marker-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(&path, format!("deposit p 5000\noffer src p 10 {proof}\noffer old p 20 {proof}\n")).unwrap();
    let costs = ("reuse_costs", json!({"who":"m","costs":[0,19]}));
    let prep =
        ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"prepare":true,"retain":true,"candidates":["old","new"]}));
    let seed = session(&dir.0, &["--as", "m"], vec![prep.clone()]);
    let token = &seed[0]["result"]["structuredContent"]["resume"];
    let resume = ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"prepare":true,"resume":token}));
    let calls = vec![
        prep,
        costs.clone(),
        costs.clone(),
        resume.clone(),
        resume.clone(),
        costs.clone(),
        resume.clone(),
        costs.clone(),
        resume,
        costs,
    ];
    let r = session_after(&dir.0, &["--as", "m"], calls, |i| {
        let line = match i {
            1 => "prove src m 78".to_owned(),
            3 => "deposit p 10".to_owned(),
            5 => format!("offer new p 40 {proof}"),
            7 => "cancel new p".to_owned(),
            _ => return,
        };
        writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
    });
    let a = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(a(1)["earned"], json!([0, 0]));
    assert_eq!(a(2)["earned"], json!([19, 0]));
    assert_eq!(a(3)["ids"], json!(["old"]));
    assert_eq!(a(4)["ids"], a(3)["ids"]);
    assert_ne!(a(4)["revision"], a(3)["revision"]);
    assert_ne!(a(4)["ticket"], a(3)["ticket"]);
    assert_eq!(a(5)["revision"], a(4)["revision"]);
    assert_eq!(a(5)["earned"], a(2)["earned"]);
    assert_eq!(a(6)["ids"], json!(["new", "old"]));
    assert_eq!(a(7)["earned"], json!([57, 38]));
    assert_eq!(a(8)["ids"], json!(["old"]));
    assert_eq!(a(9)["earned"], a(2)["earned"]);
}

#[test]
fn phase_totals_count_positions_and_consume_only_valid_polls() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-counts-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer j-a p 10\n").unwrap();
    let ids = json!({"prefix":"j-","suffixes":"a b a c"});
    let start = ("watch_phases", json!({"ids":ids,"counts_only":true}));
    let baseline = session(&dir.0, &[], vec![start.clone()]);
    let watch = &baseline[0]["result"]["structuredContent"]["watch"];
    let poll = ("phase_changes", json!({"watch":watch,"counts_only":true}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            start,
            ("phases", json!({"ids":["j-a","j-b","j-a","j-c"],"counts_only":true,"revision":"latest"})),
            poll.clone(),
            ("phase_changes", json!({"watch":watch,"counts_only":true,"ranges":true})),
            poll.clone(),
            poll,
            ("phases", json!({"ids":"j-a j-b j-a j-c","counts_only":true})),
            ("phases", json!({"ids":ids,"counts_only":true})),
            ("phases", json!({"ids":ids,"counts_only":1})),
            ("watch_phases", json!({"ids":vec!["j-a";32768],"counts_only":true})),
        ],
        |i| {
            if i == 2 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel j-a p\noffer j-b p 20")
                    .unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in [0, 1, 2] {
        assert_eq!(page(i)["counts"], json!({"missing":2,"offered":2}));
        assert_eq!(page(i)["revision"], page(0)["revision"]);
    }
    assert_eq!(page(2)["watch"], *watch);
    assert_ne!(page(4)["watch"], *watch);
    for i in [4, 6, 7] {
        assert_eq!(page(i)["counts"], json!({"missing":1,"cancelled":2,"offered":1}));
    }
    for i in [0, 1, 2, 4, 6, 7, 9] {
        for field in ["codes", "phases", "legend", "changes"] {
            assert!(page(i).get(field).is_none());
        }
    }
    assert_eq!(page(9)["counts"], json!({"cancelled":32768}));
    assert_eq!(replies[3]["error"]["code"], -32602);
    assert_eq!(replies[8]["error"]["code"], -32602);
    assert!(replies[5]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
}

#[test]
fn phase_repeat_matches_expanded_order_and_invalid_blocks_keep_the_watch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-repeat-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer j-a p 10\n").unwrap();
    let full = ("watch_phases", json!({"ids":"j-a j-b j-a j-b j-a j-b"}));
    let baseline = session(&dir.0, &[], vec![full]);
    let first = &baseline[0]["result"]["structuredContent"];
    let watch = &first["watch"];
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            ("phases", json!({"ids":"j-a j-b","repeat":3})),
            ("phases", json!({"ids":["j-a","j-b"],"repeat":3})),
            ("phases", json!({"ids":"j-a j-b","repeat":16384,"counts_only":true})),
            ("watch_phases", json!({"ids":["j-a","j-b"],"repeat":3})),
            ("watch_phases", json!({"ids":{"prefix":"j-","suffixes":"a b"},"repeat":3})),
            ("watch_phases", json!({"ids":"a b","repeat":16385})),
            ("watch_phases", json!({"ids":"a","repeat":0})),
            ("watch_phases", json!({"ids":"a","repeat":1.5})),
            ("watch_phases", json!({"ids":["a","b"],"repeat":32768})),
            ("watch_phases", json!({"ids":"x".repeat(501),"repeat":2})),
            ("phases", json!({"ids":"x","repeat":null})),
            ("phase_changes", json!({"watch":watch})),
        ],
        |i| {
            if i == 10 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "offer j-b p 10").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["codes"], first["codes"]);
    assert_eq!(page(1)["phases"], json!(["offered", null, "offered", null, "offered", null]));
    assert_eq!(page(2)["counts"], json!({"missing":16384,"offered":16384}));
    assert_eq!(page(3)["phases"], page(1)["phases"]);
    assert_eq!(page(3)["watch"], *watch);
    assert_eq!(page(4), first);
    for r in &replies[5..11] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(page(11)["changes"], json!({"offered":[1,3,5]}));
}

#[test]
fn byte_bounded_preparations_keep_rank_margin_and_receipt_scope() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-fit-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 1000\noffer s p 10 {x}\nprove s m 78\noffer 긴긴 p 60 {x}\noffer b p 40 {x}\noffer c p 20 {x}\n"
    );
    fs::write(&path, &text).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let first = "reuse 긴긴 m s\n".len();
    let second = "reuse b m s\n".len();
    let preview = |n, unit, minimum| {
        (
            "reuse_exact",
            json!({"unit_cost":unit,"min_margin":minimum,"prepare":true,"max_event_bytes":n,"costs":[0,38,57]}),
        )
    };
    let rows = run(vec![
        preview(first - 1, 2, 0),
        preview(first, 2, 55),
        preview(first + second - 1, 2, 56),
        preview(first + second, 2, 91),
        preview(first + second, 38, 0),
        preview(first + 2 * second, 2, 1),
        preview(0, 2, 0),
        preview(1048577, 2, 0),
        ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"max_event_bytes":100})),
        ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"with_earnings":true})),
        ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"max_event_bytes":100,"prepare":true,"since":"rev"})),
    ]);
    let a = |i: usize| &rows[i]["result"]["structuredContent"];
    assert_eq!(a(0)["ids"], json!([]));
    assert_eq!(a(0)["next_event_bytes"], first);
    assert_eq!(a(0)["event_bytes"], 0);
    assert_eq!(a(1)["ids"], json!(["긴긴"]));
    assert_eq!(a(1)["event_bytes"], first);
    assert_eq!(a(1)["next_event_bytes"], second);
    assert!(a(1)["ticket"].is_string());
    assert!(a(2).get("ticket").is_none());
    assert_eq!(a(3)["comparison"]["counts"], json!([2, 1, 0]));
    assert_eq!(a(3)["margin"], 91);
    assert_eq!(a(4)["event_bytes"], first);
    assert_eq!(a(4)["comparison"]["counts"], json!([2, 1, 0]));
    assert!(a(4).get("next_event_bytes").is_none());
    assert!(a(5).get("next_event_bytes").is_none());
    for r in &rows[6..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    let r = run(vec![
        preview(first + second, 2, 91),
        ("commit_exact", json!({"ticket":a(3)["ticket"],"with_earnings":true})),
        ("reuse_exact", json!({"unit_cost":2,"min_margin":1})),
    ]);
    let paid = &r[1]["result"]["structuredContent"];
    assert_eq!(paid["earnings"]["margin"], 91);
    assert_eq!(paid["earnings"]["codes"], "AA");
    assert_eq!(r[2]["result"]["structuredContent"]["ids"], json!(["c"]));
    let direct = run(vec![
        (
            "reuse_exact",
            json!({"unit_cost":2,"min_margin":1,"commit_revision":paid["next_revision"],"with_earnings":true}),
        ),
        ("earnings", json!({"who":"m","ids":"c","cost":2,"revision":"latest"})),
    ]);
    let receipt = &direct[0]["result"]["structuredContent"];
    assert_eq!(receipt["status"], "paid");
    assert_eq!(receipt["earnings"]["margin"], 17);
    assert_eq!(receipt["earnings"], direct[1]["result"]["structuredContent"]);
}

#[test]
fn summary_receipts_match_exact_tickets_and_reconcile_distinct_jobs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-summary-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 1000\ngrant pool 90\ndeposit pool 10\noffer s p 10 {x}\nprove s m 78\noffer j-혼합 pool 100 {x}\noffer j-b p 40 {x}\noffer j-c p 20 {x}\npay p m 10 j-t\n"
    );
    fs::write(&path, &text).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let opts = json!({"prepare":true,"candidates":["j-혼합","j-b"],"unit_cost":9,"min_margin":30});
    let full = run(vec![("reuse_exact", opts.clone())]);
    let plan = &full[0]["result"]["structuredContent"];
    let mut short = opts;
    short["summary"] = json!(true);
    let pay = ("commit_exact", json!({"ticket":plan["ticket"],"summary":true}));
    let r = run(vec![
        ("reuse_exact", short.clone()),
        ("reuse_exact", json!({"unit_cost":9,"min_margin":1,"prepare":true,"summary":true,"packed":true})),
        ("reuse_exact", json!({"unit_cost":9,"min_margin":1,"prepare":true,"summary":true,"compact":true})),
        ("commit_exact", json!({"ticket":plan["ticket"],"summary":true,"with_earnings":false})),
        pay.clone(),
        pay,
        (
            "earnings",
            json!({"who":"m","ids":{"prefix":"j-","suffixes":"혼합 b"},"cost":18,"summary":true,"revision":"latest"}),
        ),
        ("earnings", json!({"who":"m","ids":["j-b","j-t","j-c","unknown"],"cost":0,"summary":true})),
        ("earnings", json!({"who":"m","ids":"j-b j-b","cost":0,"summary":true})),
        ("earnings", json!({"who":"m","ids":["j-b","j-b"],"cost":0,"summary":true})),
    ]);
    let a = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(a(0)["count"], 2);
    for key in ["ticket", "margin", "earned", "cost", "free", "gross", "fee", "net", "revision"] {
        assert_eq!(a(0)[key], plan[key]);
    }
    for row in &r[1..4] {
        assert_eq!(row["error"]["code"], -32602);
    }
    assert_eq!(a(4)["status"], "paid");
    assert_eq!(a(4)["earnings"], *a(6));
    assert_eq!(a(6)["counts"], json!({"paid":2}));
    assert_eq!(a(6)["free"], 85);
    assert_eq!(a(7)["counts"], json!({"paid":1,"transfer":1,"offered":1,"missing":1}));
    for i in [0, 4, 6, 7] {
        for key in ["ids", "sources", "codes", "legend", "ids_by_status", "reconcile_ids"] {
            assert!(a(i).get(key).is_none());
        }
    }
    for i in [5, 8, 9] {
        assert_eq!(r[i]["result"]["isError"], true);
    }
    let direct = run(vec![(
        "reuse_exact",
        json!({"unit_cost":9,"min_margin":1,"summary":true,"limit":32768,"commit_revision":a(4)["next_revision"]}),
    )]);
    let paid = &direct[0]["result"]["structuredContent"];
    assert_eq!(paid["earnings"]["counts"], json!({"paid":1}));
    assert_eq!(paid["earnings"]["revision"], paid["next_revision"]);
    assert_eq!(paid["count"], 1);
    assert!(paid.get("ids").is_none());
    assert_eq!(fs::read_to_string(path).unwrap().matches("\nreuse ").count(), 3);
}

#[test]
fn demand_screens_before_limiting_and_ranks_by_the_weaker_margin() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-screen-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit a 100000\ndeposit b 100000\ngrant pool 1000\n");
    for i in 0..56 {
        let rule = format!("starts report{i}");
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {hex}\n");
        let orders: &[&str] = match i {
            50 => &["a 100 maker", "b 40 maker"],
            51 => &["a 50 maker", "b 50 maker"],
            52 => &["a 300 maker", "pool 200 maker"],
            53 => &["a 90", "b 90"],
            54 => &["a 200 maker", "b 20 maker"],
            55 => &["a 20 maker", "a 80", "b 90"],
            _ => &["a 500 maker"],
        };
        for (j, order) in orders.iter().enumerate() {
            data += &format!("offer j{i}-{j} {order} {proof}\n");
        }
    }
    fs::write(&path, &data).unwrap();
    let args = json!({"who":"maker","cost":19,"limit":50});
    let mut off = args.clone();
    off["screened"] = json!(false);
    let query = |cost, limit| ("demand", json!({"who":"maker","cost":cost,"limit":limit,"screened":true}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("demand", args),
            ("demand", off),
            query(19, 1),
            query(19, 50),
            query(47, 1),
            ("demand", json!({"who":"maker","cost":19,"screened":1})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert!(page(0)["items"].as_array().unwrap().iter().all(|v| v["paying_accounts"] == 1));
    assert_eq!(page(2)["groups"], 56);
    assert_eq!(page(2)["matched"], 2);
    assert_eq!(page(2)["items"].as_array().unwrap().len(), 1);
    assert_eq!(page(2)["items"][0]["rules"], "starts report51");
    assert_eq!(page(3)["items"][1]["rules"], "starts report50");
    assert_eq!(page(4)["matched"], 0);
    assert_eq!(page(4)["items"], json!([]));
    assert_eq!(replies[5]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn demand_reprices_and_refreshes_for_maker_mode_and_external_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reprice-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = deals::hash(b"has x");
    fs::write(&path,format!("check 6861732078\ndeposit p 100\ndeposit q 100\noffer a p 20 m check-{proof}\noffer b q 20 m check-{proof}\n")).unwrap();
    let ask = |who: &str, cost, screened| ("demand", json!({"who":who,"cost":cost,"screened":screened}));
    let calls = vec![
        ask("m", 19, true),
        ask("m", 18, true),
        ask("other", 18, true),
        ask("m", 18, true),
        ask("m", 18, true),
        ask("m", 18, false),
        ask("m", 18, false),
        ask("m", 18, false),
    ];
    let replies = session_after(&dir.0, &[], calls, |i| {
        let change = match i {
            3 => "cancel a p\n",
            5 => "day\n",
            6 => "cancel b q\n",
            _ => return,
        };
        write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{change}").unwrap();
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["matched"], 0);
    assert_eq!(page(1)["items"][0]["margin_without_largest_payer"], 1);
    assert_eq!(page(2)["groups"], 0);
    assert_eq!(page(3), page(1));
    assert_eq!(page(4)["matched"], 0);
    assert_eq!(page(5)["items"][0]["margin"], 1);
    assert_eq!(page(6)["day"].as_u64().unwrap(), page(5)["day"].as_u64().unwrap() + 1);
    assert_eq!(page(7)["groups"], 0);
}

#[test]
fn demand_refreshes_counts_after_external_appends_and_replacement() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-change-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let rule = format!("check-{}", deals::hash(b"has x"));
    let digest = format!("sha256-{}", deals::hash(b"x"));
    let data = format!("deposit p 500\ndeposit m 200\ncheck 6861732078\noffer a p 20 {rule}\noffer b p 10 {digest}\n");
    fs::write(&path, &data).unwrap();
    let updates = [
        "cancel b p".into(),
        format!("offer rival p 30 other {rule}"),
        format!("offer own m 30 {rule}"),
        format!("offer job p 40 m {digest}"),
        "prove job m 78".into(),
        format!("offer c p 20 m {rule}"),
        "cancel a p".into(),
    ];
    let query = ("demand", json!({"who":"m","cost":2}));
    let replies = session_after(&dir.0, &[], vec![query; 9], |i| {
        if let Some(line) = updates.get(i) {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
        } else if i == 7 {
            fs::write(&path, data.replace("a p 20", "a p 70")).unwrap();
        }
    });
    for (reply, (scanned, skipped, gross)) in replies.iter().zip([
        (2, 1, 20),
        (1, 0, 20),
        (1, 0, 20),
        (2, 1, 20),
        (3, 2, 20),
        (2, 1, 20),
        (3, 1, 40),
        (2, 1, 20),
        (2, 1, 70),
    ]) {
        let v = &reply["result"]["structuredContent"];
        assert_eq!(v["scanned"], scanned);
        assert_eq!(v["skipped"], skipped);
        assert_eq!(v["items"][0]["gross"], gross);
    }
}

#[test]
fn demand_matches_fresh_scans_after_payer_turnover_and_history_gaps() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-deltas-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("check-{}", deals::hash(b"has x"));
    let y = format!("check-{}", deals::hash(b"has y"));
    let mut data =
        String::from("deposit a 50000\ndeposit b 50000\ngrant pool 1000\ncheck 6861732078\ncheck 6861732079\n");
    for i in 0..512 {
        data += &format!("offer j{i} a 10 m {x}\n");
    }
    let steps =
        [
            format!("offer b1 b 100 m {x}\noffer b2 b 10 {x}\noffer gift pool 100 m {x}\n"),
            format!("cancel b1 b\noffer y1 a 60 m {y}\noffer y2 b 60 m {y}\n"),
            "cancel b2 b\ncancel y1 a\ncancel y2 b\n".into(),
            (0..64).map(|i| format!("cancel j{i} a\n")).collect(),
            (64..129).map(|i| format!("cancel j{i} a\n")).collect(),
            (0..1024).map(|i| format!("offer run{i} b 21 m {x}\n")).collect(),
            (1024..1153).map(|i| format!("offer run{i} b 21 m {x}\n")).collect(),
            (0..1153).map(|i| format!("cancel run{i} b\n")).collect(),
            (0..256).map(|i| format!("offer mix{i} b {} m {x}\n", 20 + i % 2)).collect(),
            (256..513).map(|i| format!("offer mix{i} b {} m {x}\n", 20 + i % 2)).collect(),
            (0..513).map(|i| format!("cancel mix{i} b\n")).collect(),
            (0..513)
                .map(|i| {
                    if i % 2 == 0 { format!("offer pair{i} a 21 m {x}\n") } else { format!("offer pair{i} b 41 {y}\n") }
                })
                .collect(),
            (0..513).map(|i| format!("cancel pair{i} {}\n", if i % 2 == 0 { "a" } else { "b" })).collect(),
            (0..257).map(|i| format!("offer fallback{i} b {} m {x}\n", 20 + i % 3)).collect(),
            format!("offer back b 100 m {x}\n"),
            "season\n".into(),
        ];
    for screened in [true, false] {
        fs::write(&path, &data).unwrap();
        let query = ("demand", json!({"who":"m","cost":2,"screened":screened}));
        let mut expected = Vec::new();
        let actual = session_after(&dir.0, &[], vec![query.clone(); steps.len() + 1], |i| {
            expected.push(session(&dir.0, &[], vec![query.clone()])[0]["result"]["structuredContent"].clone());
            if let Some(delta) = steps.get(i) {
                write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{delta}").unwrap();
            }
        });
        for (reply, fresh) in actual.iter().zip(expected) {
            assert!(fresh["groups"].is_number());
            assert_eq!(reply["result"]["structuredContent"], fresh);
        }
    }
}

#[test]
fn demand_ids_follow_selection_and_refresh_without_retaining_cancelled_orders() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-ids-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = deals::hash(b"has x");
    let y = deals::hash(b"has y");
    let mut data = format!(
        "check 6861732078\ncheck 6861732079\ndeposit a 50000\ndeposit b 50000\ndeposit m 1000\noffer mine m 900 check-{x}\noffer other a 900 rival check-{x}\noffer skip a 800 m check-{y}\noffer 공개 b 30 check-{x}\noffer small b 10 check-{x}\n"
    );
    for i in 0..257 {
        data += &format!("offer job{i} a 20 m check-{x}\n");
    }
    fs::write(&path, &data).unwrap();
    let ask =
        |cost, include| ("demand", json!({"who":"m","cost":cost,"screened":true,"limit":1,"include_ids":include}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![ask(1, false), ask(1, true), ask(1, true), ask(40, true), ask(1, false)],
        |i| {
            if i == 1 {
                writeln!(
                    fs::OpenOptions::new().append(true).open(&path).unwrap(),
                    "cancel job0 a\noffer replacement a 25 m check-{x}"
                )
                .unwrap();
            }
        },
    );
    let row = |i: usize| &replies[i]["result"]["structuredContent"]["items"][0];
    assert!(row(0).get("open_ids").is_none());
    assert_eq!(row(1)["open_ids"], json!(["공개", "small"]));
    assert_eq!(row(1)["assigned_ids"].as_array().unwrap().len(), 257);
    assert!(row(1)["assigned_ids"].as_array().unwrap().contains(&json!("job0")));
    assert_eq!(row(2)["assigned_ids"][0], "replacement");
    assert!(!row(2)["assigned_ids"].as_array().unwrap().contains(&json!("job0")));
    assert_eq!(replies[3]["result"]["structuredContent"]["items"], json!([]));
    assert!(row(4).get("assigned_ids").is_none());
    assert_eq!(row(4)["assigned"], 257);
}

#[test]
fn oversized_demand_ids_do_not_return_partial_groups_or_break_summary_reads() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-size-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let x = deals::hash(b"has x");
    let mut data = String::from("check 6861732078\ndeposit a 100000\n");
    let prefix = "x".repeat(200);
    for i in 0..2700 {
        data += &format!("offer {prefix}{i} a 10 check-{x}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let ask = |packed| ("demand", json!({"who":"m","cost":0,"include_ids":true,"packed":packed}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            ask(false),
            ("demand", json!({"who":"m","cost":0})),
            ask(true),
            ask(false),
            ask(true),
            ("demand", json!({"who":"m","cost":0,"packed":true})),
        ],
    );
    let packed = &replies[2]["result"]["structuredContent"]["items"][0];
    assert_eq!(packed["open_ids"]["prefix"], prefix);
    assert_eq!(packed["open_ids"]["suffixes"].as_str().unwrap().split(' ').count(), 2700);
    assert_eq!(packed["assigned_ids"], json!({"prefix":"","suffixes":""}));
    assert_eq!(replies[2]["result"], replies[4]["result"]);
    assert_eq!(replies[0]["result"], replies[3]["result"]);
    assert_eq!(replies[5]["error"]["code"], -32602);
    let error = &replies[0]["result"];
    assert_eq!(error["isError"], true);
    assert!(error["content"][0]["text"].as_str().unwrap().contains("plan_work"));
    assert!(error.get("structuredContent").is_none());
    assert_eq!(replies[1]["result"]["structuredContent"]["items"][0]["open"], 2700);
}

#[test]
fn demand_seeks_new_maxima_after_an_incremental_refresh() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-max-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = deals::hash(b"has x");
    let y = deals::hash(b"has y");
    let mut data =
        String::from("check 6861732078\ncheck 6861732079\ndeposit a 50000\ndeposit b 50000\ndeposit m 1000\n");
    for i in 0..256 {
        data += &format!("offer j{i} a 10 m check-{x}\n");
    }
    fs::write(&path, data).unwrap();
    let query = ("demand", json!({"who":"m","cost":0,"include_ids":true}));
    let replies = session_after(&dir.0, &[], vec![query; 4], |i| {
        let events = match i {
            0 => format!("offer new b 100 m check-{x}\noffer public b 99 check-{x}\noffer self m 95 check-{x}\n"),
            1 => format!("offer other b 1000 check-{y}\ncancel new b\n"),
            2 => format!("cancel public b\noffer low b 9 check-{x}\n"),
            _ => return,
        };
        write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{events}").unwrap();
    });
    let rows = |i: usize| &replies[i]["result"]["structuredContent"]["items"];
    assert_eq!(rows(0)[0]["assigned"], 256);
    assert_eq!(rows(1)[0]["assigned_ids"][0], "new");
    assert_eq!(rows(1)[0]["open_ids"], json!(["public"]));
    assert_eq!(rows(2)[0]["assigned"], 256);
    assert_eq!(rows(2)[1]["open_ids"], json!(["other"]));
    assert_eq!(rows(3)[0]["open_ids"], json!(["low"]));
}

#[test]
fn screened_costs_count_beyond_the_page_at_one_ledger_state() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-price-screen-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit a 100000\ndeposit b 100000\n");
    for i in 0..650 {
        let rule = format!("starts draft{i}");
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {hex}\noffer x{i} a 20 m {proof}\noffer y{i} b 20 m {proof}\n");
    }
    fs::write(&path, &data).unwrap();
    let args = json!({"who":"m","cost":19,"screened":true,"costs":[19,18,0,18,256000000000u64],"limit":1});
    let mut calls = vec![("demand", args.clone()), ("demand", args.clone())];
    let mut full = args.clone();
    full["cost"] = json!(0);
    full["costs"] = json!(vec![18; 256]);
    calls.push(("demand", full));
    calls.push(("demand", json!({"who":"m","cost":0,"costs":[1]})));
    for bad in [json!([]), json!([true]), Value::Null, json!([-1]), json!([256000000001u64]), json!(vec![0; 257])] {
        let mut invalid = args.clone();
        invalid["costs"] = bad;
        calls.push(("demand", invalid));
    }
    let replies = session_after(&dir.0, &[], calls, |id| {
        if id == 0 {
            data.push_str("cancel y0 b\n");
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel y0 b").unwrap();
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["items"], json!([]));
    assert_eq!(page(0)["matched"], 0);
    assert_eq!(page(0)["matched_by_cost"], json!([0, 650, 650, 650, 0]));
    assert_eq!(page(1)["matched_by_cost"], json!([0, 649, 649, 649, 0]));
    assert_eq!(page(2)["matched_by_cost"], json!(vec![649; 256]));
    assert_eq!(page(2)["items"].as_array().unwrap().len(), 1);
    for r in &replies[3..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn draft_plan_ranks_earned_units_and_rechecks_before_delivery() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-plan-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"hello"));
    let rule = format!("check-{}", deals::hash(b"starts he"));
    let initial = format!(
        "deposit p 1000\ndeposit m 100\ngrant pool 500\ncheck 737461727473206865\noffer j3 p 20 {proof}\noffer j2 p 20 m {rule}\noffer j1 p 10 {proof}\noffer j4 pool 300 {proof}\noffer j5 m 50 {proof}\noffer j6 p 40 other {proof}\noffer j7 p 20\noffer j8 p 100 sha256-{}\n",
        deals::hash(b"other")
    );
    fs::write(&path, &initial).unwrap();
    let plan = |ids: Value| ("draft_plan", json!({"who":"m","ids":ids,"cost":39,"text":"hello","limit":2}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            plan(json!({"prefix":"j","suffixes":"9 8 7 6 5 4 3 2 1"})),
            plan(json!("j1 j2 j3 j4 j5 j6 j7 j8 j9")),
            plan(json!(["j3", "j1", "j2", "j4", "j5", "j6", "j7", "j8", "j9"])),
            plan(json!("j2 j2")),
            plan(json!(["j1", "j1"])),
            plan(json!([])),
            plan(json!("j7 j8")),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(0), page(2));
    assert_eq!(page(0)["ids"], json!(["j2", "j3"]));
    assert_eq!(page(0)["eligible"], 3);
    assert_eq!(page(0)["margin"], -1);
    assert_eq!(page(0)["earned"], 38);
    assert_eq!(page(0)["fee"], 2);
    assert_eq!(page(0)["free"], 0);
    assert_eq!(page(0)["scanned"], 9);
    assert_eq!(page(6)["ids"], json!([]));
    assert_eq!(page(6)["margin"], -39);
    for r in &replies[3..5] {
        assert_eq!(r["result"]["isError"], true);
    }
    assert_eq!(replies[5]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    let give = ("give_many", json!({"ids":page(0)["ids"],"text":"hello","min_total_earned":page(0)["earned"]}));
    let paid = session(&dir.0, &["--as", "m"], vec![give.clone(), give, plan(json!("j1 j2 j3"))]);
    for key in ["earned", "fee", "gross", "free"] {
        assert_eq!(paid[0]["result"]["structuredContent"][key], page(0)[key]);
    }
    assert_eq!(paid[1]["result"]["isError"], true);
    assert_eq!(paid[2]["result"]["structuredContent"]["ids"], json!(["j1"]));
}

#[test]
fn draft_groups_follow_the_requested_maker_scope_and_revision() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-group-plan-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"starts he"));
    let mut data = format!(
        "deposit p 1000\ndeposit m 100\ncheck 737461727473206865\noffer a p 10 m {proof}\noffer b p 20 {proof}\noffer c p 30 other {proof}\noffer d m 40 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let group =
        |who, scope| ("draft_plan", json!({"who":who,"text":"hello","cost":1,"ids":{"proof":proof,"scope":scope}}));
    let demand = ("demand", json!({"who":"m","cost":1}));
    let bad = |ids: Value| ("draft_plan", json!({"who":"m","text":"hello","cost":1,"ids":ids}));
    let calls = vec![
        demand.clone(),
        group("m", "assigned"),
        group("m", "open"),
        group("m", "both"),
        group("m", "both"),
        demand,
        group("other", "both"),
        group("m", "both"),
        group("m", "bad"),
        bad(json!({"proof":"check-invalid","scope":"both"})),
        bad(json!({"proof":proof})),
        bad(json!({"proof":proof,"scope":"open","prefix":"a"})),
    ];
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 3 {
            let delta = format!("cancel b p\noffer e p 100 {proof}\noffer f p 60 m {proof}\n");
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(delta.as_bytes()).unwrap();
            data += &delta;
        }
    });
    let ids = |i: usize| &replies[i]["result"]["structuredContent"]["ids"];
    assert_eq!(ids(1), &json!(["a"]));
    assert_eq!(ids(2), &json!(["b"]));
    assert_eq!(ids(3), &json!(["b", "a"]));
    assert_eq!(ids(4), &json!(["e", "f", "a"]));
    assert_eq!(ids(6), &json!(["e", "d", "c"]));
    assert_eq!(ids(7), ids(4));
    for r in &replies[8..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn repeated_group_plans_recheck_each_draft_and_replace_equal_rewards() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-repeat-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"starts he"));
    let mut data =
        format!("deposit p 100000\ngrant pool 1000\ncheck 737461727473206865\noffer zero pool 100 {proof}\n");
    for i in 0..80 {
        data += &format!("offer job{i:02} p 20 {proof}\n");
    }
    fs::write(&path, &data).unwrap();
    let plan = |text, limit, cost| {
        (
            "draft_plan",
            json!({"who":"maker","ids":{"proof":proof,"scope":"open"},"text":text,"limit":limit,"cost":cost}),
        )
    };
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            plan("miss", 1, 1),
            plan("hello", 64, 10),
            plan("miss", 64, 15),
            plan("he", 1, 20),
            plan("he", 2, 20),
            plan("hello", 64, 0),
        ],
        |i| {
            if i == 3 {
                let delta = format!("cancel job00 p\noffer first p 20 {proof}\n");
                fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(delta.as_bytes()).unwrap();
                data += &delta;
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in [0, 2] {
        assert_eq!(page(i)["scanned"], 81);
        assert_eq!(page(i)["ids"], json!([]));
        assert_eq!(page(i)["eligible"], 0);
    }
    assert_eq!(page(1)["eligible"], 80);
    assert_eq!(page(1)["margin"], 64 * 19 - 10);
    assert_eq!(page(1)["ids"][63], "job63");
    assert_eq!(page(3)["ids"], json!(["job00"]));
    assert_eq!(page(3)["margin"], -1);
    assert_eq!(page(4)["ids"], json!(["first", "job01"]));
    assert_eq!(page(5)["ids"][0], "first");
    assert_eq!(page(5)["ids"][63], "job63");
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn demand_retains_payer_totals_across_the_third_account_and_cancellations() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-third-payer-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = "check 6861732078\ndeposit a 10000\ndeposit b 10000\ndeposit c 10000\ngrant pool 5000\n".to_string();
    for i in 0..300 {
        let payer = ["a", "b", "c", "pool"][i % 4];
        data += &format!("offer j{i} {payer} 20 maker {proof}\n");
    }
    fs::write(&path, &data).unwrap();
    let query = ("demand", json!({"who":"maker","cost":0,"screened":true}));
    let replies = session_after(&dir.0, &[], vec![query.clone(), query.clone(), query.clone(), query.clone()], |i| {
        if i < 3 {
            let mut out = fs::OpenOptions::new().append(true).open(&path).unwrap();
            for j in (i..300).step_by(4) {
                writeln!(out, "cancel j{j} {}", ["a", "b", "c"][i]).unwrap();
            }
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in 0..2 {
        let item = &page(i)["items"][0];
        assert_eq!(item["payers"], 4 - i);
        assert_eq!(item["paying_accounts"], 3 - i);
        assert_eq!(item["earned"], (3 - i) * 75 * 19);
        assert_eq!(item["margin_without_largest_payer"], (2 - i) * 75 * 19);
    }
    assert_eq!(page(2)["matched"], 0);
    assert_eq!(page(3)["matched"], 0);
    let plan = session(&dir.0, &[], vec![("plan_work", json!({"who":"maker","cost":0}))]);
    assert_eq!(plan[0]["result"]["structuredContent"]["items"][0]["earned_by_payer"], json!({"pool":0}));
}

#[test]
fn demand_revision_pins_the_draft_and_expires_after_a_live_refresh() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-revision-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data =
        format!("deposit a 1000\ndeposit b 1000\ncheck 6861732078\noffer a1 a 40 m {proof}\noffer b1 b 40 m {proof}\n");
    fs::write(&path, &data).unwrap();
    let demand =
        |revision: &str| ("demand", json!({"who":"m","cost":10,"screened":true,"costs":[10,50],"revision":revision}));
    let plan = |revision: &str| {
        ("draft_plan", json!({"who":"m","text":"x","cost":10,"ids":{"proof":proof,"scope":"both"},"revision":revision}))
    };
    let first = session(&dir.0, &[], vec![demand("latest")]);
    let rev = first[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let token = format!("snapshot-{rev}");
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            demand("snapshot"),
            plan(rev),
            demand(&token),
            plan(&token),
            plan(rev),
            demand(rev),
            demand("latest"),
            demand(&token),
            demand("bad"),
        ],
        |i| {
            if i == 1 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel b1 b").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["revision"], token);
    assert_eq!(page(0), page(2));
    assert_eq!(page(0)["matched_by_cost"], json!([1, 0]));
    assert_eq!(page(1)["ids"], json!(["a1", "b1"]));
    assert_eq!(page(1)["ids"], page(3)["ids"]);
    assert_eq!(page(3)["revision"], token);
    for (i, reason) in [(4, "ledger_changed"), (5, "ledger_changed"), (7, "snapshot_expired")] {
        assert!(replies[i]["result"]["content"][0]["text"].as_str().unwrap().starts_with(reason));
    }
    assert_ne!(page(6)["revision"], rev);
    assert_eq!(page(6)["matched_by_cost"], json!([0, 0]));
    assert_eq!(replies[8]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{data}cancel b1 b\n"));
}

#[test]
fn wide_demand_merges_ties_counts_and_order_ids_across_partitions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-wide-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = String::from("deposit a 1000000\ndeposit b 1000000\ndeposit maker 1000\n");
    let mut proofs = Vec::new();
    for i in 0..4096 {
        let rule = format!("starts report{i}");
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {hex}\noffer a{i} a 20 maker {proof}\noffer b{i} b 20 maker {proof}\n");
        proofs.push((proof, i));
    }
    proofs.sort();
    data += &format!("offer own maker 100 {}\n", proofs[0].0);
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let args = json!({"who":"maker","cost":0,"screened":true,"limit":50,"include_ids":true,"costs":[0,100,0]});
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("demand", args),
            ("demand", json!({"who":"maker","cost":100,"screened":true})),
            ("demand", json!({"who":"maker","cost":100,"limit":1})),
            ("demand", json!({"who":"maker","cost":0,"screened":true,"limit":50,"curve_only":true,"costs":[0,100,0]})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert!(!page(0).is_null(), "{}", replies[0]);
    assert_eq!(page(0)["scanned"], 8193);
    assert_eq!(page(0)["skipped"], 1);
    assert_eq!(page(0)["groups"], 4096);
    assert_eq!(page(0)["matched_by_cost"], json!([4096, 0, 4096]));
    assert_eq!(page(3)["matched_by_cost"], page(0)["matched_by_cost"]);
    assert_eq!(page(3)["margin_by_cost"], json!([950, 0, 950]));
    let items = page(0)["items"].as_array().unwrap();
    assert_eq!(items.len(), 50);
    for (item, (proof, i)) in items.iter().zip(&proofs) {
        assert_eq!(item["proof"], *proof);
        assert_eq!(item["assigned_ids"], json!([format!("a{i}"), format!("b{i}")]));
        assert_eq!(item["paying_accounts"], 2);
    }
    assert_eq!(page(1)["items"], json!([]));
    assert_eq!(page(2)["items"][0]["proof"], proofs[0].0);
}

#[test]
fn assigned_screen_excludes_public_rewards_before_dropping_the_largest_payer() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-assigned-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let p = |rule: &str| format!("check-{}", deals::hash(rule.as_bytes()));
    let (x, y, z) = (p("has x"), p("has y"), p("has z"));
    fs::write(dir.0.join("market.deals"), format!(
        "deposit a 10000\ndeposit b 10000\ncheck 6861732078\ncheck 6861732079\ncheck 686173207a\noffer one a 200 maker {x}\noffer public b 200 {x}\noffer left a 40 maker {y}\noffer right b 20 maker {y}\noffer other b 900 {y}\noffer empty a 40 {z}\n"
    )).unwrap();
    let both = json!({"who":"maker","cost":18,"limit":1,"screened":true});
    let strict = json!({"who":"maker","cost":18,"costs":[18,19,0,18],"limit":1,"screened":true,"assigned_only":true,"include_ids":true});
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("demand", both.clone()),
            ("demand", strict.clone()),
            ("demand", both),
            ("demand", strict),
            ("demand", json!({"who":"maker","cost":18,"assigned_only":true})),
            ("demand", json!({"who":"maker","cost":18,"assigned_only":1})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["items"][0]["proof"], x);
    assert_eq!(page(0), page(2));
    assert_eq!(page(1), page(3));
    assert_eq!(page(1)["assigned_only"], true);
    assert_eq!(page(1)["groups"], 2);
    assert_eq!(page(1)["matched_by_cost"], json!([1, 0, 1, 1]));
    assert_eq!(page(1)["skipped"], 3);
    let item = &page(1)["items"][0];
    assert_eq!(item["proof"], y);
    assert_eq!(item["margin_without_largest_payer"], 1);
    assert_eq!(item["open_ids"], json!([]));
    assert_eq!(item["assigned_ids"], json!(["left", "right"]));
    assert_eq!(page(4)["items"][0]["proof"], x);
    assert_eq!(replies[5]["error"]["code"], -32602);
}

#[test]
fn selected_payer_floor_rechecks_the_batch_and_keeps_open_scope_visible() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-payer-floor-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit a 500\ndeposit b 100\ndeposit c 500\ncheck 6861732078\noffer one a 100 m {proof}\noffer two a 100 m {proof}\noffer small b 20 m {proof}\noffer public c 300 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let query = |scope, limit| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","ids":{"proof":proof,"scope":scope},"limit":limit,"cost":18,"payer_summary":true}),
        )
    };
    let give = |ids: Value, floor| ("give_many", json!({"ids":ids,"text":"x","min_assigned_without_largest":floor}));
    let all = json!(["one", "two", "small", "public"]);
    let r = session(
        &dir.0,
        &["--as", "m"],
        vec![
            ("demand", json!({"who":"m","cost":18,"assigned_only":true,"screened":true})),
            query("open", 4),
            query("both", 4),
            query("assigned", 2),
            query("assigned", 3),
            give(json!(["one", "two", "public"]), 1),
            give(all.clone(), 20),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0)["matched"], 1);
    assert_eq!(page(1)["ids"], json!(["public"]));
    assert_eq!(page(2)["scanned"], 4);
    assert_eq!(page(2)["assigned_without_largest"], 19);
    assert_eq!(page(3)["assigned_margin_without_largest"], -18);
    assert_eq!(page(4)["assigned_margin_without_largest"], 1);
    for reply in &r[5..] {
        assert_eq!(reply["result"]["isError"], true);
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("min_assigned_without_largest"));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = session(&dir.0, &["--as", "m"], vec![give(all, 19)]);
    let receipt = &paid[0]["result"]["structuredContent"];
    assert_eq!(receipt["assigned_without_largest"], 19);
    assert_eq!(receipt["earned"], 494);
}

#[test]
fn draft_payer_cap_is_global_and_applies_before_limit() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-cap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit a 500\ndeposit b 100\ndeposit c 100\ncheck 6861732078\noffer a0 a 20 {proof}\noffer a1 a 100 m {proof}\noffer a2 a 100 m {proof}\noffer b0 b 60 m {proof}\noffer c0 c 60 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let group = json!({"proof":proof,"scope":"both"});
    let plan = |ids: Value, limit, cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","ids":ids,"limit":limit,"cost":18,"payer_summary":true,"max_per_payer":cap}),
        )
    };
    let r = session(
        &dir.0,
        &[],
        vec![
            plan(group.clone(), 2, 2),
            plan(group.clone(), 2, 1),
            plan(group.clone(), 64, 1),
            plan(json!(["a0", "a1", "a2", "b0", "c0"]), 2, 1),
            plan(json!("c0 b0 a2 a1 a0"), 2, 1),
            plan(group.clone(), 2, 64),
            plan(group.clone(), 2, 0),
            plan(group, 2, 65),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ids"], json!(["a1", "a2"]));
    assert_eq!(page(0)["assigned_without_largest"], 0);
    assert_eq!(page(1)["ids"], json!(["a1", "b0"]));
    assert_eq!(page(1)["eligible"], 5);
    assert_eq!(page(1)["assigned_without_largest"], 57);
    assert_eq!(page(1)["assigned_margin_without_largest"], 39);
    assert_eq!(page(2)["ids"], json!(["a1", "b0", "c0"]));
    assert_eq!(page(1), page(3));
    assert_eq!(page(1), page(4));
    assert_eq!(page(5)["ids"], page(0)["ids"]);
    for reply in &r[6..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn rising_draft_rewards_keep_the_lowest_tied_id_across_blocks() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-rising-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = "deposit a 1000000\ndeposit b 1000000\ncheck 6861732078\n".to_owned();
    for i in 0..1025 {
        let payer = if i % 2 == 0 { "a" } else { "b" };
        let reward = 10 + (i / 5).min(204);
        data.push_str(&format!("offer job-{i:04} {payer} {reward} m {proof}\n"));
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"max_per_payer":cap,"limit":4}),
        )
    };
    let r = session(&dir.0, &[], vec![plan(1), plan(2)]);
    for (i, n) in [2, 4].into_iter().enumerate() {
        let page = &r[i]["result"]["structuredContent"];
        assert_eq!(page["eligible"], 1025);
        assert_eq!(page["ids"], json!(&["job-1020", "job-1021", "job-1022", "job-1023"][..n]));
    }
}

#[test]
fn draft_edits_rerank_capped_payers_and_restore_omitted_jobs_on_exit() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-edits-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit a 500\ndeposit b 500\ndeposit c 500\ncheck 6861732078\noffer a0 a 20 m {proof}\noffer b0 b 40 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let plan = (
        "draft_plan",
        json!({"who":"m","text":"x","cost":1,"ids":{"proof":proof,"scope":"both"},"max_per_payer":1,"payer_summary":true}),
    );
    let edits = [
        format!("offer a1 a 100 {proof}\noffer c0 c 60 m {proof}\n"),
        format!("offer c1 c 120 m {proof}\ncancel c1 c\noffer b1 b 10 {proof}\n"),
        "cancel a1 a\n".to_owned(),
        format!("cancel b1 b\noffer a2 a 20 m {proof}\n"),
    ];
    let replies = session_after(&dir.0, &[], vec![plan; 5], |i| {
        if let Some(delta) = edits.get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(delta.as_bytes()).unwrap();
        }
    });
    for (i, (expected, count, remaining)) in [
        (json!(["b0", "a0"]), 2, 0),
        (json!(["a1", "c0", "b0"]), 4, 0),
        (json!(["a1", "c0", "b0"]), 5, 0),
        (json!(["c0", "b0", "a0"]), 4, 19),
        (json!(["c0", "b0", "a0"]), 4, 19),
    ]
    .into_iter()
    .enumerate()
    {
        let page = &replies[i]["result"]["structuredContent"];
        assert_eq!(page["ids"], expected);
        assert_eq!(page["eligible"], count);
        assert_eq!(page["assigned_without_largest"], remaining);
    }
}

#[test]
fn draft_refill_keeps_lower_prices_tied_after_fees_and_skips_free_rewards() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-refill-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = format!(
        "check 6861732078\ndeposit p 10000\ngrant free 200\noffer top p 80 {proof}\noffer freejob free 100 {proof}\n"
    );
    for i in 0..66 {
        data += &format!("offer z{i:02} p 21 {proof}\n");
    }
    data += &format!("offer a p 20 {proof}\noffer b p 20 m {proof}\n");
    fs::write(&path, data).unwrap();
    let plan = ("draft_plan", json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":64}));
    let replies = session_after(&dir.0, &[], vec![plan; 2], |i| {
        if i == 0 {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"cancel top p\n").unwrap();
        }
    });
    let page = &replies[1]["result"]["structuredContent"];
    assert_eq!(page["scanned"], 69);
    assert_eq!(page["eligible"], 68);
    assert_eq!(page["ids"][0], "a");
    assert_eq!(page["ids"][1], "b");
    assert_eq!(page["ids"][63], "z61");
    assert_eq!(page["earned"], 64 * 19);
}

#[test]
fn draft_prefix_never_bridges_an_unknown_gap_after_cancellations() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-prefix-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit p 100000\ndeposit q 1000\n");
    let mut cancel = String::new();
    for i in 0..160 {
        data += &format!("offer j{i:03} p 100 m {proof}\n");
        if i < 64 {
            cancel += &format!("cancel j{i:03} p\n");
        }
    }
    fs::write(&path, data).unwrap();
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":64,"max_per_payer":cap,"payer_summary":true}),
        )
    };
    let changes =
        [cancel, format!("cancel j064 p\noffer low q 10 m {proof}\n"), format!("offer first q 100 m {proof}\n")];
    let replies = session_after(&dir.0, &[], vec![plan(64), plan(64), plan(64), plan(1), plan(64)], |i| {
        if let Some(lines) = changes.get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(lines.as_bytes()).unwrap();
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ids"][63], "j063");
    assert_eq!(page(1)["ids"][63], "j127");
    assert_eq!(page(2)["ids"][63], "j128");
    assert_eq!(page(3)["ids"], json!(["first", "j065"]));
    assert_eq!(page(3)["assigned_without_largest"], 95);
    assert_eq!(page(4)["ids"][63], "j127");
    assert_eq!(page(4)["assigned_without_largest"], 95);
}

#[test]
fn draft_scans_past_a_full_prefix_for_lower_rewards_from_other_payers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-rank-floor-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = format!("check 6861732078\ndeposit rich 1000000\ngrant free 1000\noffer zero free 1000 {proof}\n");
    for i in 0..1024 {
        data += &format!("offer a{i:04} rich 100 m {proof}\n");
    }
    for i in 0..64 {
        data += &format!("deposit p{i} 100\noffer b{i:02} p{i} 20 m {proof}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","ids":{"proof":proof,"scope":"both"},"limit":64,"cost":0,"max_per_payer":cap,"payer_summary":true}),
        )
    };
    let replies = session(&dir.0, &[], vec![plan(1), plan(64), plan(1)]);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["scanned"], 1089);
    assert_eq!(page(0)["eligible"], 1088);
    assert_eq!(page(0)["ids"][0], "a0000");
    assert_eq!(page(0)["ids"][63], "b62");
    assert_eq!(page(0)["assigned_without_largest"], 63 * 19);
    assert_eq!(page(1)["ids"][63], "a0063");
    assert_eq!(page(0), page(2));
}

#[test]
fn draft_compares_every_payer_cap_without_changing_the_selected_jobs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compare-payers-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "check 6861732078\ndeposit a 500\ndeposit b 100\ndeposit c 100\noffer a1 a 100 m {proof}\noffer a2 a 90 m {proof}\noffer a3 a 80 {proof}\noffer b1 b 60 m {proof}\noffer c1 c 40 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let plan = |ids: Value, compare: Value, text| {
        (
            "draft_plan",
            json!({"who":"m","text":text,"ids":ids,"limit":3,"cost":18,"max_per_payer":2,"compare_payers":compare}),
        )
    };
    let group = json!({"proof":proof,"scope":"both"});
    let r = session(
        &dir.0,
        &[],
        vec![
            plan(group.clone(), json!(true), "x"),
            plan(json!("a3 a2 a1 c1 b1"), json!(true), "x"),
            plan(group.clone(), json!(false), "x"),
            plan(group.clone(), json!(true), "miss"),
            plan(group, json!(1), "x"),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(0)["ids"], json!(["a1", "a2", "b1"]));
    assert_eq!(
        page(0)["payer_comparison"],
        json!({"counts":[3,3,3],"earned":[190,237,256],"assigned_without_largest":[57,57,0]})
    );
    let mut plain = page(0).clone();
    plain.as_object_mut().unwrap().remove("payer_comparison");
    assert_eq!(&plain, page(2));
    assert_eq!(page(3)["payer_comparison"]["counts"], json!([0, 0, 0]));
    assert_eq!(r[4]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn draft_selects_the_best_qualifying_cap_and_returns_no_ids_on_failure() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-choose-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "check 6861732078\ndeposit a 500\ndeposit b 100\ndeposit c 100\noffer a1 a 100 m {proof}\noffer a2 a 90 m {proof}\noffer a3 a 80 {proof}\noffer b1 b 60 m {proof}\noffer c1 c 40 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let group = json!({"proof":proof,"scope":"both"});
    let plan = |ids: Value, total, remaining, cap, compare| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","ids":ids,"limit":3,"cost":18,"min_total_earned":total,"min_assigned_without_largest":remaining,"max_per_payer":cap,"compare_payers":compare}),
        )
    };
    let r = session(
        &dir.0,
        &[],
        vec![
            plan(group.clone(), 237, 57, 64, true),
            plan(json!("c1 a3 a2 a1 b1"), 237, 57, 64, true),
            plan(group.clone(), 238, 57, 64, false),
            plan(group.clone(), 0, 58, 64, false),
            plan(group.clone(), 0, 0, 1, false),
            plan(group.clone(), 0, 0, 64, false),
            plan(group.clone(), -1, 0, 64, false),
            plan(group, 0, -1, 64, false),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(0)["selected_max_per_payer"], 2);
    assert_eq!(page(0)["ids"], json!(["a1", "a2", "b1"]));
    assert_eq!(page(0)["earned"], 237);
    assert_eq!(page(0)["assigned_margin_without_largest"], 39);
    assert_eq!(page(0)["payer_comparison"]["earned"], json!([190, 237, 256]));
    for i in [2, 3] {
        assert_eq!(page(i).get("selected_max_per_payer"), Some(&Value::Null));
        assert_eq!(page(i)["ids"], json!([]));
        assert_eq!(page(i)["earned"], 0);
        assert_eq!(page(i)["eligible"], 5);
    }
    assert_eq!(page(4)["selected_max_per_payer"], 1);
    assert_eq!(page(4)["earned"], 190);
    assert_eq!(page(5)["selected_max_per_payer"], 3);
    assert_eq!(page(5)["earned"], 256);
    for i in [6, 7] {
        assert_eq!(r[i]["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn draft_alternatives_cover_larger_pages_until_the_group_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-alternatives-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 200000\ndeposit b 1000\n");
    for i in 0..1100 {
        data += &format!("offer j{i:04} a 100 m {proof}\n");
    }
    data += &format!("offer low b 60 m {proof}\n");
    fs::write(&path, data).unwrap();
    let plan = |limit, cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":limit,"max_per_payer":cap,"compare_payers":true}),
        )
    };
    let calls = vec![plan(3, 1), plan(64, 64), plan(64, 1), plan(64, 1), plan(64, 1)];
    let replies = session_after(&dir.0, &[], calls, |i| {
        let change = match i {
            2 => "cancel low b\n".to_owned(),
            3 => format!("offer new b 80 m {proof}\n"),
            _ => return,
        };
        fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(change.as_bytes()).unwrap();
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ids"], json!(["j0000", "low"]));
    assert_eq!(page(1)["ids"][63], "j0063");
    assert_eq!(page(1)["payer_comparison"]["earned"][63], 6080);
    assert_eq!(page(2)["ids"], page(0)["ids"]);
    assert_eq!(page(3)["payer_comparison"]["earned"][0], 95);
    assert_eq!(page(4)["payer_comparison"]["earned"][0], 171);
    assert_eq!(page(4)["ids"], json!(["j0000", "new"]));
}

#[test]
fn draft_live_caps_include_low_new_payers_and_replace_cancelled_winners() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-live-caps-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 100000\ndeposit b 1000\ndeposit c 1000\n");
    for i in 0..300 {
        data += &format!("offer j{i:03} a 100 m {proof}\n");
    }
    fs::write(&path, data).unwrap();
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":64,"max_per_payer":cap,"compare_payers":true}),
        )
    };
    let changes = [
        format!("offer low b 60 m {proof}\n"),
        format!("cancel j299 a\noffer higher c 80 {proof}\n"),
        format!("offer fast a 200 m {proof}\ncancel fast a\ncancel j000 a\n"),
        "cancel low b\n".into(),
    ];
    let replies = session_after(&dir.0, &[], vec![plan(64), plan(64), plan(1), plan(64), plan(1)], |i| {
        if let Some(change) = changes.get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(change.as_bytes()).unwrap();
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["payer_comparison"]["earned"][0], 95);
    assert_eq!(page(1)["payer_comparison"]["earned"][0], 152);
    assert_eq!(page(1)["ids"], page(0)["ids"]);
    assert_eq!(page(2)["ids"], json!(["j000", "higher", "low"]));
    assert_eq!(page(2)["payer_comparison"]["assigned_without_largest"][0], 57);
    assert_eq!(page(3)["ids"][63], "j064");
    assert_eq!(page(4)["ids"], json!(["j001", "higher"]));
}

#[test]
fn draft_covered_prefix_still_finds_a_payer_below_every_full_page() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-covered-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 100000\ndeposit b 100000\ndeposit c 1000\n");
    for i in 0..300 {
        let payer = if i % 2 == 0 { "a" } else { "b" };
        data += &format!("offer j{i:03} {payer} 100 m {proof}\n");
    }
    fs::write(&path, data).unwrap();
    let plan = |limit| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":limit,"max_per_payer":1,"compare_payers":true}),
        )
    };
    let replies = session_after(&dir.0, &[], vec![plan(2), plan(64), plan(64), plan(64)], |i| {
        let edit = match i {
            0 => format!("offer low c 60 m {proof}\n"),
            1 => "cancel j000 a\n".into(),
            2 => "cancel low c\n".into(),
            _ => return,
        };
        fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(edit.as_bytes()).unwrap();
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ids"], json!(["j000", "j001"]));
    assert_eq!(page(1)["ids"], json!(["j000", "j001", "low"]));
    assert_eq!(page(1)["payer_comparison"]["earned"][30], 62 * 95 + 57);
    assert_eq!(page(1)["payer_comparison"]["earned"][31], 64 * 95);
    assert_eq!(page(2)["ids"], json!(["j001", "j002", "low"]));
    assert_eq!(page(3)["ids"], json!(["j001", "j002"]));
}

#[test]
fn alternative_drafts_share_one_read_and_preserve_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plans-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"starts he"));
    let data = format!("deposit p 1000\ncheck 737461727473206865\noffer a p 10 m {proof}\noffer b p 20 {proof}\n");
    let path = dir.0.join("market.deals");
    fs::write(&path, &data).unwrap();
    let a = json!({"ids":["a"],"text":"hello","cost":2,"payer_summary":true});
    let b = json!({"ids":{"scope":"both","proof":proof},"text":"hey","cost":3,"compare_payers":true,"limit":2});
    let single = |mut v: Value| {
        v["who"] = json!("m");
        ("draft_plan", v)
    };
    let batch = |plans: Value| ("draft_plans", json!({"plans":plans,"who":"m","revision":"latest"}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            single(a.clone()),
            single(b.clone()),
            batch(json!([b, a, b])),
            batch(json!(vec![&a; 128])),
            batch(json!([a,{"ids":["a","a"],"text":"hi","cost":2}])),
            ("draft_plans", json!({"plans":[a],"who":"m","revision":"0".repeat(64)})),
            batch(json!([])),
            batch(json!(vec![&a; 129])),
            batch(json!([a,{"who":"x","ids":"a","text":"hello","cost":1}])),
            batch(json!([{"revision":"latest","ids":"a","text":"hello","cost":1}])),
            batch(json!([{"ids":"a","text":"hello","cost":1,"limit":0}])),
        ],
    );
    let read = |i: usize| &replies[i]["result"]["structuredContent"];
    assert!(read(2)["revision"].is_string(), "{replies:?}");
    assert_eq!(read(2)["items"], json!([read(1), read(0), read(1)]));
    assert_eq!(read(3)["items"], json!(vec![read(0); 128]));
    for (i, msg) in [(4, "plans[1]"), (5, "ledger_changed")] {
        assert_eq!(replies[i]["result"]["isError"], true);
        assert!(replies[i].to_string().contains(msg));
        assert!(read(i)["items"].is_null());
    }
    for r in &replies[6..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn best_draft_keeps_the_first_positive_maximum_and_checks_every_plan() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-best-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"starts he"));
    let data = format!("deposit p 1000\ncheck 737461727473206865\noffer a p 10 m {proof}\noffer b p 20 {proof}\n");
    let path = dir.0.join("market.deals");
    fs::write(&path, &data).unwrap();
    let a = json!({"ids":["a"],"text":"hello","cost":1,"payer_summary":true});
    let b = json!({"ids":{"scope":"both","proof":proof},"text":"hey","cost":3,"compare_payers":true,"limit":2});
    let mut tied = b.clone();
    tied["payer_summary"] = json!(true);
    let mut no = b.clone();
    no["min_total_earned"] = json!(100);
    let mut costly = b.clone();
    costly["cost"] = json!(27);
    let mut zero = a.clone();
    zero["cost"] = json!(9);
    let best = |plans: Value| ("draft_plans", json!({"plans":plans,"who":"m","revision":"latest","best_only":true}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("draft_plans", json!({"plans":[a,b,tied],"who":"m","revision":"latest","best_only":false})),
            best(json!([a, b, tied])),
            best(json!([no, costly, a])),
            best(json!([zero,no,{"ids":"a","text":"wrong","cost":10}])),
            best(json!([b,{"ids":["a","a"],"text":"hey","cost":0}])),
            ("draft_plans", json!({"plans":[a],"who":"m","best_only":1})),
            best(json!(vec![&a; 128])),
        ],
    );
    let read = |i: usize| &replies[i]["result"]["structuredContent"];
    let r = read(0);
    assert_eq!(r["items"][1]["margin"], 25);
    for (i, index, source) in [(1, 1, 1), (2, 2, 0), (6, 0, 0)] {
        assert_eq!(*read(i), json!({"index":index,"item":r["items"][source],"revision":r["revision"]}));
    }
    assert_eq!(*read(3), json!({"index":null,"item":null,"revision":r["revision"]}));
    assert!(replies[4]["result"]["isError"] == true && replies[4].to_string().contains("plans[1]"));
    assert_eq!(replies[5]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn activity_joins_balances_in_input_order_at_one_revision() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-activity-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let initial = "deposit p 500\ndeposit m 100\noffer job p 20 m\nclaim job m\n".to_owned() + &"day\n".repeat(7);
    fs::write(&path, &initial).unwrap();
    let payers = ["p", "missing", "m", "p"];
    let r = session(
        &dir.0,
        &[],
        vec![
            ("activity", json!({"payers":payers,"with_balances":true,"revision":"latest"})),
            ("activity", json!({"payers":payers,"with_balances":false})),
            ("balances", json!({"people":payers})),
            ("activity", json!({"payers":vec!["p";1000],"with_balances":true})),
            ("activity", json!({"payers":vec!["p";1001],"with_balances":true})),
            ("activity", json!({"payers":["p"],"with_balances":1})),
        ],
    );
    let result = |i: usize| &r[i]["result"]["structuredContent"];
    let joined = result(0);
    assert!(joined["revision"].is_string(), "{r:?}");
    assert_eq!(joined["columns"], json!(["paid_jobs", "gross_rewards", "last_paid_day", "free", "earned"]));
    assert_eq!(joined["day"], result(2)["day"]);
    assert_eq!(joined["rows"].as_array().unwrap().len(), payers.len());
    assert_eq!(joined["rows"][0][0], 1);
    for (i, payer) in payers.iter().enumerate() {
        let u = &result(1)["items"][i];
        let b = &result(2)["accounts"][*payer];
        assert_eq!(
            joined["rows"][i],
            json!([u["paid_jobs"], u["gross_rewards"], u["last_paid_day"], b["free"], b["earned"]])
        );
    }
    assert_eq!(result(3)["rows"].as_array().unwrap().len(), 1000);
    for reply in &r[4..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), initial);
}

#[test]
fn activity_watch_preserves_unread_rows_on_bad_requests() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-activity-watch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 500\n").unwrap();
    let start = ("watch_activity", json!({"payers":["p","unknown","p"]}));
    let first = session(&dir.0, &[], vec![start.clone()]);
    let baseline = &first[0]["result"]["structuredContent"];
    let poll = ("activity_changes", json!({"watch":baseline["watch"]}));
    let r = session_after(
        &dir.0,
        &[],
        vec![
            poll.clone(),
            start,
            poll.clone(),
            ("watch_activity", json!({"payers":[]})),
            ("watch_activity", json!({"payers":vec!["p";1001]})),
            ("activity_changes", json!({"watch":"wrong"})),
            ("watch_phases", json!({"ids":["job"]})),
            poll.clone(),
            poll,
        ],
        |i| {
            if i == 2 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "deposit p 1\nday").unwrap();
            }
        },
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(1), baseline);
    assert_eq!(page(2)["changes"], json!([]));
    assert_eq!(page(2)["watch"], baseline["watch"]);
    for i in [3, 4] {
        assert_eq!(r[i]["error"]["code"], -32602);
    }
    for i in [0, 5, 8] {
        assert!(r[i]["result"]["content"][0]["text"].as_str().unwrap().contains("activity_watch_expired"));
    }
    assert_eq!(page(7)["day"], 1);
    assert_ne!(page(7)["revision"], baseline["revision"]);
    assert_ne!(page(7)["watch"], baseline["watch"]);
    assert_eq!(page(7)["changes"], json!([[0, [0, 0, null, 0, 501]], [2, [0, 0, null, 0, 501]]]));
}

#[test]
fn want_many_previews_and_reserves_one_check_for_all_orders() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-order-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let file = dir.0.join("market.deals");
    let initial = "deposit p 512\ndeposit maker 10\n";
    fs::write(&file, initial).unwrap();
    let ids: Vec<_> = (0..256).map(|i| format!("건-{i}")).collect();
    let args = json!({"ids":ids,"reward":2,"maker":"maker","rules":"starts 보고서"});
    let run = |calls| session(&dir.0, &["--as", "p"], calls);
    let preview = ("want_many", args.clone());
    for options in [&[][..], &["--sponsor", "p"][..]] {
        assert_eq!(session(&dir.0, options, vec![preview.clone()])[0]["error"]["code"], -32602);
    }
    let result = run(vec![preview, ("want_many", json!({"ids":["any"],"reward":5,"rules":"words <= 3"}))]);
    let info = &result[0]["result"]["structuredContent"];
    assert_eq!(info["status"], "preview", "{result:?}");
    assert_eq!(info["accepts_dot"], false);
    assert_eq!(info["total"], 512);
    assert_eq!(info["count"], 256);
    assert_eq!(result[1]["result"]["structuredContent"]["accepts_dot"], true);
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    let mut commit = args;
    commit["commit_revision"] = info["revision"].clone();
    let mut bad = Vec::new();
    for (field, v) in [
        ("ids", json!(["a", "a"])),
        ("ids", json!(["a", "bad!"])),
        ("ids", json!(["a", "b".repeat(501)])),
        ("maker", json!("p")),
        ("maker", json!("makre")),
        ("reward", json!(3)),
        ("rules", json!("bad")),
        ("rules", json!("has q\nday")),
        ("commit_revision", json!("0".repeat(64))),
    ] {
        let mut a = commit.clone();
        a[field] = v;
        bad.push(("want_many", a));
    }
    for r in run(bad) {
        assert_eq!(r["result"]["isError"], true, "{r:?}");
    }
    for invalid in [json!([]), json!(vec!["a"; 257])] {
        let mut a = commit.clone();
        a["ids"] = invalid;
        assert_eq!(run(vec![("want_many", a)])[0]["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    let r = run(vec![
        ("want_many", commit.clone()),
        ("want_many", commit),
        ("ledger_head", json!({})),
        ("phases", json!({"ids":ids})),
        ("balances", json!({"people":["p"]})),
    ]);
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0)["status"], "offered", "{r:?}");
    assert_eq!(r[1]["result"]["isError"], true);
    assert_eq!(page(0)["next_revision"], page(2)["revision"]);
    assert_eq!(page(3)["phases"], json!(vec!["offered"; 256]));
    assert_eq!(page(4)["accounts"]["p"]["earned"], 0);
    let body = fs::read_to_string(&file).unwrap();
    assert_eq!(body.lines().filter(|l| l.starts_with("check ")).count(), 1);
    assert_eq!(body.lines().filter(|l| l.starts_with("offer ")).count(), 256);
}

#[test]
fn signed_want_many_consumes_a_revision_once() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-buy-race-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    for args in [["key", "buyer"], ["add", "deposit buyer 100"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(&dir.0)
            .args(args)
            .env("LINES_KEYS", dir.0.join("keys"))
            .env("LINES_CACHE", dir.0.join("setup"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let rev =
        session(&dir.0, &[], vec![("ledger_head", json!({}))])[0]["result"]["structuredContent"]["revision"].clone();
    let submit = |ids: [&str; 2]| {
        session(
            &dir.0,
            &["--as", "buyer"],
            vec![("want_many", json!({"ids":ids,"reward":10,"rules":"starts yes","commit_revision":rev}))],
        )
        .remove(0)
    };
    let pair = std::thread::scope(|s| {
        let worker = s.spawn(|| submit(["a", "b"]));
        [submit(["c", "d"]), worker.join().unwrap()]
    });
    assert_eq!(pair.iter().filter(|v| v["result"]["structuredContent"]["status"] == "offered").count(), 1, "{pair:?}");
    assert_eq!(pair.iter().filter(|v| v["result"]["isError"] == true).count(), 1);
    let body = fs::read_to_string(dir.0.join("market.deals")).unwrap();
    assert_eq!(body.lines().filter(|l| l.starts_with("offer ") && l.contains(" ~")).count(), 2);
    let now = session(&dir.0, &[], vec![("balances", json!({"people":["buyer"]}))]);
    assert_eq!(now[0]["result"]["structuredContent"]["accounts"]["buyer"]["earned"], 80);
}

#[test]
fn want_groups_preserves_terms_and_reuses_checks_across_makers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-groups-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let file = dir.0.join("market.deals");
    let initial = "deposit p 100\ndeposit maker 10\ndeposit other 10\n";
    fs::write(&file, initial).unwrap();
    let mut args = json!({"groups":[
        {"ids":["a","b"],"reward":10,"rules":"starts 보고서","maker":"maker"},
        {"ids":["c"],"reward":50,"rules":"words <= 2"},
        {"ids":["d"],"reward":30,"rules":"starts 보고서  ","maker":"other"}
    ]});
    let call = |opts: &[&str], args: &Value| session(&dir.0, opts, vec![("want_groups", args.clone())]).remove(0);
    for opts in [&[][..], &["--sponsor", "p"][..]] {
        assert_eq!(call(opts, &args)["error"]["code"], -32602);
    }
    let actor = &["--as", "p"];
    let preview = &call(actor, &args)["result"]["structuredContent"];
    assert_eq!(preview["status"], "preview", "{preview}");
    assert_eq!(preview["total"], 100);
    assert_eq!(preview["count"], 4);
    assert_eq!(preview["distinct_checks"], 2);
    assert_eq!(preview["accepts_dot"], true);
    let mut compact = args.clone();
    compact["summary"] = json!(true);
    let mut totals = preview.clone();
    totals.as_object_mut().unwrap().remove("groups");
    assert_eq!(call(actor, &compact)["result"]["structuredContent"], totals);
    compact["summary"] = json!("true");
    assert_eq!(call(actor, &compact)["error"]["code"], -32602);
    let rows = &preview["groups"];
    assert_eq!(rows[0]["total"], 20);
    assert_eq!(rows[0]["accepts_dot"], false);
    assert_eq!(rows[1]["accepts_dot"], true);
    assert_eq!(rows[0]["proof"], rows[2]["proof"]);
    assert_ne!(rows[0]["proof"], rows[1]["proof"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    args["commit_revision"] = preview["revision"].clone();
    for (field, value) in [
        ("ids", json!(["d", "a"])),
        ("rules", json!("bad")),
        ("reward", json!(31)),
        ("maker", json!("makre")),
        ("maker", json!("p")),
        ("ids", json!(["d", "bad!"])),
    ] {
        let mut wrong = args.clone();
        wrong["groups"][2][field] = value;
        for summary in [false, true] {
            wrong["summary"] = json!(summary);
            let failed = call(actor, &wrong);
            assert_eq!(failed["result"]["isError"], true, "{failed}");
            if field == "rules" {
                assert!(failed["result"]["content"][0]["text"].as_str().unwrap().contains("groups[2]"));
            }
            assert_eq!(fs::read_to_string(&file).unwrap(), initial);
        }
    }
    let receipt = &call(actor, &args)["result"]["structuredContent"];
    assert_eq!(receipt["status"], "offered");
    assert_eq!(receipt["groups"], *rows);
    assert_eq!(call(actor, &args)["result"]["isError"], true);
    let body = fs::read_to_string(&file).unwrap();
    assert_eq!(body.lines().filter(|l| l.starts_with("check ")).count(), 2);
    let offers = body.lines().filter(|l| l.starts_with("offer ")).collect::<Vec<_>>();
    let proof = |i: usize| rows[i]["proof"].as_str().unwrap();
    assert_eq!(
        offers,
        [
            format!("offer a p 10 maker {}", proof(0)),
            format!("offer b p 10 maker {}", proof(0)),
            format!("offer c p 50 {}", proof(1)),
            format!("offer d p 30 other {}", proof(2))
        ]
    );
    let pages = session(&dir.0, &[], vec![("ledger_head", json!({})), ("balances", json!({"people":["p"]}))]);
    assert_eq!(pages[0]["result"]["structuredContent"]["revision"], receipt["next_revision"]);
    assert_eq!(pages[1]["result"]["structuredContent"]["accounts"]["p"]["earned"], 0);
}

#[test]
fn want_groups_caps_the_combined_order_count_and_rejects_nested_commits() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-group-bound-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let file = dir.0.join("market.deals");
    fs::write(&file, "deposit p 512\n").unwrap();
    let groups = (0..256)
        .map(|i| json!({"ids":[format!("o{i}")],"reward":2,"rules":format!("starts item{i}")}))
        .collect::<Vec<_>>();
    let mut too_many = groups.clone();
    too_many[255]["ids"] = json!(["o255", "extra"]);
    let calls = vec![
        ("want_groups", json!({"groups":[]})),
        ("want_groups", json!({"groups":too_many})),
        ("want_groups", json!({"groups":[{"ids":["x"],"reward":2,"rules":"has x","commit_revision":"a".repeat(64)}]})),
        ("want_groups", json!({"groups":[{"ids":["x"],"reward":2}]})),
        ("want_groups", json!({"groups":[null]})),
        ("want_groups", json!({"groups":groups})),
    ];
    let replies = session(&dir.0, &["--as", "p"], calls);
    for reply in &replies[..5] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    let preview = &replies[5]["result"]["structuredContent"];
    assert_eq!(preview["count"], 256);
    assert_eq!(preview["distinct_checks"], 256);
    assert_eq!(preview["total"], 512);
    let result = session(
        &dir.0,
        &["--as", "p"],
        vec![("want_groups", json!({"groups":groups,"commit_revision":preview["revision"],"summary":true}))],
    );
    assert_eq!(result[0]["result"]["structuredContent"]["status"], "offered");
    let receipt = &result[0]["result"]["structuredContent"];
    assert!(receipt.get("groups").is_none());
    for key in ["count", "payer", "revision", "accepts_dot", "total", "distinct_checks"] {
        assert_eq!(receipt[key], preview[key]);
    }
    assert_ne!(receipt["next_revision"].as_str().unwrap(), preview["revision"]);
    assert_eq!(fs::read_to_string(file).unwrap().lines().count(), 513);
}

#[test]
fn want_groups_columns_match_rows_and_reject_misaligned_terms() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-columns-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let file = dir.0.join("market.deals");
    let initial = "deposit p 100\ndeposit seller 1\n";
    fs::write(&file, initial).unwrap();
    let call = |args| session(&dir.0, &["--as", "p"], vec![("want_groups", args)]).remove(0);
    let rows = json!([
        {"ids":["a"],"rules":"has OCR","reward":20,"maker":"seller"},
        {"ids":["b"],"rules":"has OCR","reward":30}
    ]);
    let columns = json!({"ids":["a","b"],"rules":"has OCR","reward":[20,30],"maker":["seller",null]});
    let preview = call(json!({"groups":rows}));
    let rev = preview["result"]["structuredContent"]["revision"].as_str().unwrap();
    assert_eq!(call(json!({"groups":columns})), preview);
    for (field, value) in [
        ("ids", json!([])),
        ("ids", json!(vec!["a"; 257])),
        ("reward", json!([20])),
        ("reward", json!([20, 1000000001])),
        ("reward", json!([20, 1])),
        ("rules", json!(["has OCR", "has x", "has y"])),
        ("maker", json!([null])),
        ("maker", json!(null)),
        ("maker", json!(["seller", "bad name"])),
        ("commit_revision", json!(rev)),
        ("summary", json!(true)),
    ] {
        let mut wrong = columns.clone();
        wrong[field] = value;
        assert_eq!(call(json!({"groups":wrong,"commit_revision":rev}))["error"]["code"], -32602);
    }
    for (field, value) in [
        ("ids", json!(["a", "a"])),
        ("rules", json!(["has OCR", "bad"])),
        ("maker", json!([null, "p"])),
        ("reward", json!([20, 81])),
    ] {
        let mut wrong = columns.clone();
        wrong[field] = value;
        assert_eq!(call(json!({"groups":wrong,"commit_revision":rev,"summary":true}))["result"]["isError"], true);
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    let receipt = call(json!({"groups":columns,"commit_revision":rev}));
    assert_eq!(receipt["result"]["structuredContent"]["status"], "offered");
    let body = fs::read_to_string(&file).unwrap();
    assert_eq!(body.matches("check ").count(), 1);
    assert!(body.contains("offer a p 20 seller check-"));
    assert!(body.contains("offer b p 30 check-"));
    assert_eq!(call(json!({"groups":columns,"commit_revision":rev}))["result"]["isError"], true);
    assert_eq!(fs::read_to_string(file).unwrap(), body);
}

#[test]
fn draft_cancellations_preserve_tail_payers_and_rebuild_across_the_prefix_boundary() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-payer-tail-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 200000\ndeposit b 10000\ndeposit c 10000\n");
    for i in 0..400 {
        let payer = if i % 4 == 3 { "b" } else { "a" };
        let maker = if i % 3 == 0 { " m" } else { "" };
        data += &format!("offer j{i:03} {payer} 100{maker} {proof}\n");
    }
    data += &format!("offer low c 60 m {proof}\noffer lower c 50 {proof}\n");
    fs::write(&path, data).unwrap();
    let changes = [
        "cancel j000 a\n".to_owned(),
        format!("offer first a 101 {proof}\ncancel j001 a\n"),
        "cancel first a\n".into(),
        (2..42).filter(|i| i % 4 != 3).map(|i| format!("cancel j{i:03} a\n")).collect(),
        "cancel j042 a\n".into(),
        "cancel low c\n".into(),
        "cancel j003 b\n".into(),
    ];
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":1,"ids":{"proof":proof,"scope":"both"},
        "limit":64,"max_per_payer":cap,"compare_payers":true}),
        )
    };
    let calls = [64, 1, 32, 63, 2, 64, 1, 31].map(plan);
    let mut expected = Vec::new();
    let replies = session_after(&dir.0, &[], calls.to_vec(), |i| {
        expected.push(session(&dir.0, &[], vec![calls[i].clone()]).remove(0));
        if let Some(change) = changes.get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(change.as_bytes()).unwrap();
        }
    });
    for (i, (live, fresh)) in replies.iter().zip(expected).enumerate() {
        assert!(live["result"]["structuredContent"]["ids"].is_array(), "{live}");
        assert_eq!(live["result"], fresh["result"], "step {i}");
    }
    assert_eq!(replies[6]["result"]["structuredContent"]["ids"][2], "lower");
}

#[test]
fn draft_refills_when_the_first_uncovered_cap_needs_one_more_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-cap-edge-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 10000\ndeposit b 50000\ndeposit c 1000\n");
    for i in 0..300 {
        let payer = if i < 32 {
            "a"
        } else if i == 32 {
            "c"
        } else {
            "b"
        };
        data += &format!("offer j{i:03} {payer} 100 m {proof}\n");
    }
    data += &format!("offer tail a 80 {proof}\n");
    fs::write(&path, data).unwrap();
    let plan = (
        "draft_plan",
        json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},
        "limit":64,"max_per_payer":32,"compare_payers":true}),
    );
    let mut fresh = Vec::new();
    let replies = session_after(&dir.0, &[], vec![plan.clone(); 3], |i| {
        fresh.push(session(&dir.0, &[], vec![plan.clone()]).remove(0));
        if let Some(change) = ["cancel j000 a\n", "cancel j032 c\n"].get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(change.as_bytes()).unwrap();
        }
    });
    for (live, cold) in replies.iter().zip(fresh) {
        assert_eq!(live["result"], cold["result"]);
    }
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(1)["ids"][63], "j064");
    assert_eq!(page(2)["ids"][63], "tail");
    assert_eq!(page(2)["payer_comparison"]["earned"][31], 63 * 95 + 76);
}

#[test]
fn draft_comparison_keeps_late_payer_winners_and_falls_back_at_the_payer_limit() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-samples-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 1000000\ndeposit b 100000\n");
    let mut ids = Vec::new();
    for i in 0..1024 {
        let id = format!("j{i:04}");
        let payer = if i < 896 { "a" } else { "b" };
        let reward = if i < 896 {
            200
        } else if i < 960 {
            10
        } else {
            90
        };
        let by = if i % 2 == 0 { " m" } else { "" };
        data += &format!("offer {id} {payer} {reward}{by} {proof}\n");
        ids.push(id);
    }
    for i in 0..=64 {
        if i > 0 {
            let id = format!("z{i:02}");
            let reward = if i == 64 { 70 } else { 20 };
            data += &format!("deposit p{i} 100\noffer {id} p{i} {reward} m {proof}\n");
            ids.push(id);
        }
        if ![0, 61, 62, 63, 64].contains(&i) {
            continue;
        }
        fs::write(&path, &data).unwrap();
        let plan = |input: Value, cap| {
            (
                "draft_plan",
                json!({"who":"m","text":"x","ids":input,"limit":64,"cost":4,"max_per_payer":cap,"compare_payers":true,"payer_summary":true}),
            )
        };
        let group = json!({"proof":proof,"scope":"both"});
        let all = json!(ids.join(" "));
        let replies =
            session(&dir.0, &[], vec![plan(group.clone(), 1), plan(all.clone(), 1), plan(group, 32), plan(all, 32)]);
        for pair in replies.as_chunks::<2>().0 {
            assert!(pair[0]["result"]["structuredContent"]["ids"].is_array(), "{:?}", pair[0]);
            assert_eq!(pair[0]["result"], pair[1]["result"], "extra payers {i}");
        }
        assert_eq!(replies[0]["result"]["structuredContent"]["ids"][1], "j0960");
        assert_eq!(replies[2]["result"]["structuredContent"]["ids"][63], "j0991");
        if i >= 63 {
            let ids = &replies[0]["result"]["structuredContent"]["ids"];
            assert_eq!(ids[2], if i == 64 { "z64" } else { "z01" });
            assert_eq!(ids[63], if i == 64 { "z61" } else { "z62" });
        }
    }
}

#[test]
fn compact_jobs_keep_status_order_and_reject_duplicates_before_ranking() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ordered-jobs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit p 1000\ncheck 6861732078\noffer 일-a p 30 m {proof}\noffer 일-b p 30 m {proof}\nprove 일-b m 78\n"
    );
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let mut calls = Vec::new();
    for suffixes in ["a b c", "c b a", "b c a", "a b a", "b b a", "c b a c"] {
        let ids = json!({"prefix":"일-","suffixes":suffixes});
        calls.push(("earnings", json!({"who":"m","ids":ids,"cost":2})));
        calls.push(("earnings", json!({"who":"m","ids":ids,"cost":2,"summary":true})));
        calls.push(("draft_plan", json!({"who":"m","ids":ids,"cost":2,"text":"x"})));
    }
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, order) in [["offered", "paid", "missing"], ["missing", "paid", "offered"], ["paid", "missing", "offered"]]
        .iter()
        .enumerate()
    {
        let receipt = page(i * 3);
        assert_eq!(receipt["codes"], "ABC");
        assert_eq!(receipt["legend"], json!({"A":order[0],"B":order[1],"C":order[2]}));
        assert_eq!(page(i * 3 + 1), page(1));
        assert_eq!(page(i * 3 + 2)["ids"], json!(["일-a"]));
        assert_eq!(page(i * 3 + 2)["scanned"], 3);
    }
    for reply in &replies[9..] {
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("Duplicate job ID"));
    }
}

#[test]
fn decimal_ranges_match_explicit_ids_and_enforce_width_and_repeat_limits() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-decimal-jobs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit p 1000\ncheck 6861732078\noffer 일-098 p 30 m {proof}\noffer 일-100 p 30 m {proof}\nprove 일-100 m 78\n"
    );
    fs::write(dir.0.join("market.deals"), &data).unwrap();
    let mut calls = Vec::new();
    let range = json!({"prefix":"일-","first":"098","count":3});
    for ids in [&range, &json!("일-098 일-099 일-100")] {
        let plan = json!({"ids":ids,"text":"x","cost":2});
        calls.extend([
            ("phases", json!({"ids":ids,"repeat":2})),
            ("phases", json!({"ids":ids,"counts_only":true,"repeat":2})),
            ("earnings", json!({"who":"m","cost":0,"ids":ids})),
            ("earnings", json!({"who":"m","cost":0,"ids":ids,"summary":true})),
            ("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})),
            ("draft_plans", json!({"who":"m","plans":[plan]})),
        ]);
    }
    calls.push(("phases", json!({"ids":{"prefix":"","first":"999999999","count":1}})));
    calls.push(("phases", json!({"ids":{"prefix":"a".repeat(495),"first":"00000","count":32768},"counts_only":true})));
    calls.push(("phases", json!({"ids":range,"repeat":10923})));
    calls.push(("watch_phases", json!({"ids":range,"repeat":10923})));
    for ids in [
        json!({"prefix":"","first":"999999999","count":2}),
        json!({"prefix":"","first":"99","count":2}),
        json!({"prefix":"","first":"0000000000","count":1}),
        json!({"prefix":"","first":"+1","count":1}),
        json!({"prefix":"","first":"１","count":1}),
        json!({"prefix":"","first":1,"count":2}),
        json!({"prefix":"","first":"1","count":0}),
        json!({"prefix":"","first":"00000","count":32769}),
        json!({"prefix":"a".repeat(496),"first":"00000","count":2}),
        json!({"prefix":"a b","first":"1","count":2}),
        json!({"prefix":"","first":"1","count":2,"suffixes":"a b"}),
        json!({"first":"1","count":2}),
    ] {
        calls.push(("watch_phases", json!({"ids":ids})));
        calls.push(("phases", json!({"ids":ids})));
        calls.push(("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})));
        calls.push(("earnings", json!({"who":"m","cost":0,"ids":ids})));
    }
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, reply) in replies.iter().take(6).enumerate() {
        assert!(page(i).is_object(), "{reply}");
        assert_eq!(page(i), page(i + 6));
    }
    assert_eq!(page(0)["codes"], "ABCABC");
    assert_eq!(page(1)["counts"]["missing"], 2);
    assert_eq!(page(4)["ids"], json!(["일-098"]));
    assert_eq!(page(12)["codes"], "A");
    assert_eq!(page(13)["counts"]["missing"], 32768);
    for reply in &replies[14..] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_eq!(fs::read_to_string(dir.0.join("market.deals")).unwrap(), data);
}

#[test]
fn decimal_steps_count_only_selected_jobs_and_reject_invalid_endpoints() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-step-jobs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit p 1000\ncheck 6861732078\noffer j098 p 30 m {proof}\noffer j099 p 80 m {proof}\noffer j100 p 30 m {proof}\nprove j100 m 78\n"
    );
    fs::write(dir.0.join("market.deals"), &data).unwrap();
    let range = json!({"prefix":"j","first":"098","count":3,"step":2});
    let mut calls = Vec::new();
    for ids in [&range, &json!("j098 j100 j102")] {
        let plan = json!({"ids":ids,"text":"x","cost":2});
        calls.extend([
            ("phases", json!({"ids":ids,"repeat":10922,"counts_only":true})),
            ("phases", json!({"ids":ids,"repeat":2})),
            ("earnings", json!({"who":"m","cost":0,"ids":ids})),
            ("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})),
            ("draft_plans", json!({"who":"m","plans":[plan],"best_only":true})),
        ]);
    }
    calls.push(("phases", json!({"ids":{"prefix":"","first":"000000000","step":999999999,"count":2}})));
    calls.push(("phases", json!({"ids":range,"repeat":10923})));
    for step in [json!(0), json!(-1), json!(null), json!("2"), json!(1.5), json!(451), json!(u64::MAX)] {
        calls.push(("phases", json!({"ids":{"prefix":"j","first":"098","step":step,"count":3}})));
    }
    calls.push(("phases", json!({"ids":{"prefix":"","first":"0","step":1000000000,"count":1}})));
    calls.push(("phases", json!({"ids":{"prefix":"","first":"000000000","step":999999999,"count":32768}})));
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in 0..5 {
        assert!(page(i).is_object());
        assert_eq!(page(i), page(i + 5));
    }
    assert_eq!(page(0)["counts"]["missing"], 10922);
    assert_eq!(page(3)["ids"], json!(["j098"]));
    assert_eq!(page(10)["codes"], "AA");
    for reply in &replies[11..] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_eq!(fs::read_to_string(dir.0.join("market.deals")).unwrap(), data);
}

#[test]
fn decimal_ranges_grow_only_on_request_and_keep_padding_and_status_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-grow-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit p 1000\ncheck 6861732078\noffer j98 p 30 m {proof}\noffer j098 p 90 m {proof}\noffer j100 p 30 m {proof}\noffer j102 p 50 m {proof}\nprove j102 m 78\n"
    );
    fs::write(dir.0.join("market.deals"), &data).unwrap();
    let mut calls = Vec::new();
    for ids in [json!({"prefix":"j","first":"98","step":2,"count":4,"grow":true}), json!("j98 j100 j102 j104")] {
        let plan = json!({"ids":ids,"text":"x","cost":2});
        calls.extend([
            ("phases", json!({"ids":ids,"repeat":2})),
            ("earnings", json!({"who":"m","cost":0,"ids":ids})),
            ("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})),
            ("draft_plans", json!({"who":"m","plans":[plan]})),
        ]);
    }
    for ids in [
        json!({"prefix":"j","first":"98","count":3}),
        json!({"prefix":"j","first":"98","count":3,"grow":false}),
        json!({"prefix":"j","first":"98","count":3,"grow":1}),
        json!({"prefix":"j","first":"98","count":3,"grow":true,"extra":true}),
        json!({"prefix":"j","first":"999999999","count":2,"grow":true}),
        json!({"prefix":"j".repeat(498),"first":"99","count":2,"grow":true}),
    ] {
        calls.push(("phases", json!({"ids":ids})));
    }
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in 0..4 {
        assert!(page(i).is_object());
        assert_eq!(page(i), page(i + 4));
    }
    assert_eq!(page(0)["codes"], "AABCAABC");
    assert_eq!(page(2)["ids"], json!(["j100", "j98"]));
    for reply in &replies[8..] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_eq!(fs::read_to_string(dir.0.join("market.deals")).unwrap(), data);
}

#[test]
fn shared_draft_sets_match_independent_pages_and_fallback() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-sets-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proofs = [deals::hash(b"has x"), deals::hash(b"has y")];
    let mut data = String::from("check 6861732078\ncheck 6861732079\n");
    for i in 0..5 {
        data.push_str(&format!("deposit p{i} 1000000\n"));
    }
    for i in 0..900 {
        let payer = i / 200;
        let assigned = if i % 3 == 0 { "m " } else { "" };
        data.push_str(&format!("offer j{i:03} p{payer} {} {assigned}check-{}\n", 100 + i % 7, proofs[i % 2]));
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let mut plans = vec![];
    for count in [800, 801, 901, 200] {
        let ids = json!({"prefix":"j","first":"000","count":count});
        for text in ["xy", "x", "y", "z"] {
            plans.push(json!({"ids":ids,"text":text,"cost":3,"limit":64,"payer_summary":true}));
            plans.push(json!({"ids":ids,"text":text,"cost":1,"limit":12,"max_per_payer":3,"compare_payers":true,"min_assigned_without_largest":1}));
            plans.push(json!({"ids":ids,"text":text,"cost":4,"limit":8,"max_per_payer":1}));
        }
    }
    let mut calls = vec![("draft_plans", json!({"who":"m","plans":plans}))];
    for (index, field, value) in [(0, "limit", json!(65)), (23, "max_per_payer", json!(0)), (47, "limit", json!("1"))] {
        let mut invalid = calls[0].1.clone();
        invalid["plans"][index][field] = value;
        calls.push(("draft_plans", invalid));
    }
    calls.extend(plans.into_iter().map(|mut plan| {
        plan["who"] = json!("m");
        ("draft_plan", plan)
    }));
    let replies = session(&dir.0, &[], calls);
    let items = replies[0]["result"]["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 48);
    assert_eq!(items[0]["eligible"], 800);
    for (reply, path) in replies[1..4].iter().zip(["/plans/0/limit", "/plans/23/max_per_payer", "/plans/47/limit"]) {
        assert_eq!(reply["error"]["code"], -32602);
        assert_eq!(reply["error"]["data"], json!({"path":path,"minimum":1,"maximum":64}));
        assert!(reply["error"]["message"].as_str().unwrap().len() < 100);
    }
    for (item, single) in items.iter().zip(&replies[4..]) {
        assert_eq!(*item, single["result"]["structuredContent"]);
    }
}

#[test]
fn shared_draft_sets_preserve_all_caps_when_new_payers_and_proofs_arrive() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-caps-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = String::new();
    for i in 0..100 {
        data.push_str(&format!("deposit p{i} 5000000\n"));
    }
    for group in 0..9 {
        let letter = b'a' + group;
        let proof = deals::hash(format!("has {}", char::from(letter)).as_bytes());
        data.push_str(&format!("check 68617320{letter:02x}\n"));
        for j in 0..640 {
            let payer = if j < 512 { j % [1, 3, 9, 64, 96, 17, 4, 2, 10][group as usize] } else { j % 100 };
            let reward = if group == 8 {
                250
            } else if j < 512 {
                200 - j % 5
            } else {
                100
            };
            let assigned = if j % 3 == 0 { "m " } else { "" };
            let id = group as usize * 640 + j;
            data.push_str(&format!("offer j{id:04} p{payer} {reward} {assigned}check-{proof}\n"));
        }
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    for (count, text) in [(640, "a"), (5120, "abcdefgh"), (5760, "abcdefghi")] {
        let fixed: Vec<_> = [1, 64, 7, 63, 10]
            .into_iter()
            .flat_map(|limit| {
                [text, "a", "z", "ei"].map(move |draft| {
                    json!({
                        "ids":{"prefix":"j","first":"0000","count":count},"text":draft,"cost":1,
                        "limit":limit,"max_per_payer":3,"payer_summary":true
                    })
                })
            })
            .collect();
        let compare = |plans: Vec<Value>| {
            let mut calls = vec![("draft_plans", json!({"who":"m","plans":plans}))];
            calls.extend(plans.into_iter().map(|mut plan| {
                plan["who"] = json!("m");
                ("draft_plan", plan)
            }));
            let replies = session(&dir.0, &[], calls);
            let items = replies[0]["result"]["structuredContent"]["items"].as_array().unwrap();
            assert_eq!(items.len(), replies.len() - 1);
            assert_eq!(items[0]["eligible"], count);
            for (item, single) in items.iter().zip(&replies[1..]) {
                assert_eq!(*item, single["result"]["structuredContent"]);
            }
            items[0]["ids"].as_array().unwrap().len()
        };
        assert_eq!(compare(fixed), 1);
        let plans: Vec<_> = (1..=64)
            .map(|cap| {
                json!({
                    "ids":{"prefix":"j","first":"0000","count":count},"text":text,"cost":1,
                    "limit":64,"max_per_payer":cap,"compare_payers":true,"payer_summary":true
                })
            })
            .collect();
        assert_eq!(compare(plans), 64);
    }
}

#[test]
fn decimal_watch_matches_expanded_tokens_counts_and_codes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-decimal-watch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit p 1000\noffer 일-98 p 30\noffer 일-102 p 30\ncancel 일-102 p\n")
        .unwrap();
    let mut calls = Vec::new();
    for ids in [json!({"prefix":"일-","first":"98","count":3,"step":2,"grow":true}), json!("일-98 일-100 일-102")] {
        calls.push(("watch_phases", json!({"ids":ids,"repeat":2})));
        calls.push(("watch_phases", json!({"ids":ids,"repeat":2,"counts_only":true})));
    }
    calls.push(("watch_phases", json!({"ids":{"prefix":"","first":"00000","count":32768},"counts_only":true})));
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["codes"], "ABCABC", "{replies:?}");
    assert_eq!(page(1)["counts"]["missing"], 2);
    assert_eq!(page(0), page(2));
    assert_eq!(page(1), page(3));
    assert_eq!(page(4)["counts"]["missing"], 32768);
}

#[test]
fn compact_phase_changes_include_consistent_counts_without_consuming_invalid_calls() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-delta-counts-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 1000\noffer b p 10\n").unwrap();
    let start = ("watch_phases", json!({"ids":"b a a missing","repeat":8192,"with_counts":true}));
    let baseline = session(&dir.0, &[], vec![start.clone()]);
    let token = &baseline[0]["result"]["structuredContent"]["watch"];
    let combined = ("phase_changes", json!({"watch":token,"compact":true,"with_counts":true}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            start,
            combined.clone(),
            ("phase_changes", json!({"watch":token,"compact":true,"ranges":true})),
            ("phase_changes", json!({"watch":token,"compact":true,"counts_only":true})),
            ("phase_changes", json!({"watch":token,"with_counts":true,"counts_only":true})),
            ("phase_changes", json!({"watch":token,"compact":1})),
            ("watch_phases", json!({"ids":"a","with_counts":true,"counts_only":true})),
            ("watch_phases", json!({"ids":"a","with_counts":"true"})),
            combined.clone(),
            combined,
            ("phases", json!({"ids":"b a a missing","repeat":8192,"counts_only":true})),
            ("watch_phases", json!({"ids":["a","b","a"],"with_counts":true})),
            ("watch_phases", json!({"ids":{"prefix":"x","first":"000","count":128},"with_counts":true})),
        ],
        |i| {
            if i == 1 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "offer a p 10\ncancel b p").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["counts"], json!({"offered":8192,"missing":24576}));
    assert_eq!(page(0)["codes"].as_str().unwrap().len(), 32768);
    assert_eq!(page(1)["watch"], *token);
    assert_eq!(page(1)["counts"], page(0)["counts"]);
    assert_eq!(page(1)["changes"], json!({}));
    for reply in &replies[2..8] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_ne!(page(8)["watch"], *token);
    assert_eq!(
        page(8)["changes"],
        json!({"cancelled":{"runs":[[0,4,8192]]},"offered":{"runs":[[1,4,8192],[2,4,8192]]}})
    );
    assert_eq!(page(8)["counts"], page(10)["counts"]);
    assert_eq!(page(8)["counts"], json!({"offered":16384,"cancelled":8192,"missing":8192}));
    assert!(replies[9]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
    assert_eq!(page(11)["phases"], json!(["offered", "cancelled", "offered"]));
    assert_eq!(page(11)["counts"], json!({"offered":2,"cancelled":1}));
    assert_eq!(page(12)["counts"], json!({"missing":128}));
    assert_eq!(page(12)["codes"].as_str().unwrap().len(), 128);
}

#[test]
fn bitmap_and_distinct_polls_preserve_counts_cursor_and_expanded_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-bitmap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let ids = (0..133).map(|i| if i >= 5 && matches!((i - 5) % 16, 0 | 7 | 9) { "a" } else { "b" }).collect::<Vec<_>>();
    let start = ("watch_phases", json!({"ids":ids,"counts_only":true}));
    fs::write(&path, "deposit p 50000\n").unwrap();
    let baseline = session(&dir.0, &[], vec![start.clone()]);
    let token = &baseline[0]["result"]["structuredContent"]["watch"];
    let run = |opts: Value| {
        fs::write(&path, "deposit p 50000\n").unwrap();
        let mut calls = vec![start.clone()];
        for mut bad in [
            json!({"bitmap":true,"counts_only":true}),
            json!({"distinct":true,"counts_only":true}),
            json!({"bitmap":true,"ranges":true}),
            json!({"bitmap":1}),
            json!({"distinct":"true"}),
        ] {
            bad["watch"] = token.clone();
            calls.push(("phase_changes", bad));
        }
        let mut args = opts;
        args["watch"] = token.clone();
        args["with_counts"] = json!(true);
        calls.push(("phase_changes", args.clone()));
        calls.push(("phase_changes", args));
        let replies = session_after(&dir.0, &[], calls, |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "offer a p 10").unwrap();
            }
        });
        for reply in &replies[1..6] {
            assert_eq!(reply["error"]["code"], -32602);
        }
        assert!(replies[7]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
        replies[6]["result"]["structuredContent"].clone()
    };
    let flat = run(json!({}));
    let bits = run(json!({"bitmap":true}));
    let unique = run(json!({"bitmap":true,"distinct":true}));
    assert_eq!(bits["changes"]["offered"], json!({"start":5,"hex":"8102".repeat(8)}));
    assert_eq!(flat["changes"]["offered"].as_array().unwrap().len(), 24);
    assert_eq!(unique["changes"]["offered"], json!([5]));
    assert_eq!(unique["distinct"], true);
    assert!(flat.get("distinct").is_none() && bits.get("distinct").is_none());
    for r in [&bits, &unique] {
        assert_eq!(r["watch"], flat["watch"]);
        assert_eq!(r["revision"], flat["revision"]);
        assert_eq!(r["counts"], json!({"offered":24,"missing":109}));
    }
}

#[test]
fn by_id_polls_return_unique_names_without_consuming_invalid_requests() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-by-id-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    for ids in [
        json!({"prefix":"job-","first":"098","count":257,"grow":true}),
        json!({"prefix":"job-","suffixes":"100 098 100 099"}),
    ] {
        fs::write(&path, "deposit p 50000\n").unwrap();
        let start = ("watch_phases", json!({"ids":ids,"repeat":2,"counts_only":true}));
        let token = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
        let mut calls = vec![start];
        for field in ["counts_only", "compact", "ranges", "bitmap", "distinct", "by_id"] {
            let mut bad = json!({"watch":token,"by_id":true});
            bad[field] = if field == "by_id" { json!(1) } else { json!(true) };
            calls.push(("phase_changes", bad));
        }
        calls.push(("phase_changes", json!({"watch":token,"by_id":true,"with_counts":true})));
        calls.push(("phase_changes", json!({"watch":token,"by_id":true})));
        let replies = session_after(&dir.0, &[], calls, |i| {
            if i == 0 {
                writeln!(
                    fs::OpenOptions::new().append(true).open(&path).unwrap(),
                    "offer job-100 p 10\noffer job-098 p 10\noffer job-099 p 10\ncancel job-099 p"
                )
                .unwrap();
            }
        });
        for r in &replies[1..7] {
            assert_eq!(r["error"]["code"], -32602);
        }
        let delta = &replies[7]["result"]["structuredContent"];
        assert!(delta.get("changes").is_none());
        assert_eq!(delta["changed_ids"], json!({"offered":["job-098","job-100"],"cancelled":["job-099"]}));
        assert_eq!(delta["counts"]["offered"], if ids.get("count").is_some() { 4 } else { 6 });
        assert_eq!(delta["counts"]["cancelled"], 2);
        assert!(replies[8]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
    }
}

#[test]
fn by_id_packed_mixed_phases_keep_padding_counts_and_cursor() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-packed-id-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 50000\n").unwrap();
    let prefix = "가나다-".repeat(10);
    let start = (
        "watch_phases",
        json!({"ids":{"prefix":prefix,"first":"98","count":256,"grow":true},"repeat":2,"counts_only":true}),
    );
    let token = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
    let calls = vec![
        start,
        ("phase_changes", json!({"watch":token,"packed":true})),
        ("phase_changes", json!({"watch":token,"packed":1,"by_id":true})),
        ("phase_changes", json!({"watch":token,"packed":true,"by_id":true,"with_counts":true})),
    ];
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 0 {
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            for n in [105, 102, 98, 106, 100, 104] {
                writeln!(file, "offer {prefix}{n} p 10").unwrap();
                if [102, 104, 106].contains(&n) {
                    writeln!(file, "cancel {prefix}{n} p").unwrap();
                }
            }
        }
    });
    for r in &replies[1..3] {
        assert_eq!(r["error"]["code"], -32602);
    }
    let result = &replies[3]["result"]["structuredContent"];
    assert_eq!(result["changed_ids"]["offered"], json!({"prefix":prefix,"first":"98","gaps":"2 5"}));
    assert_eq!(
        result["changed_ids"]["cancelled"],
        json!({"prefix":prefix,"first":"102","count":3,"step":2,"grow":true})
    );
    assert_eq!(result["counts"], json!({"missing":500,"offered":6,"cancelled":6}));
    assert_ne!(result["watch"], token);
}

#[test]
fn gap_ids_match_explicit_jobs_across_queries_watches_and_exact_candidates() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-gap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(dir.0.join("market.deals"),format!("deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer 일-98 p 30 {proof}\noffer 일-105 p 30 {proof}\noffer 일-99 p 90 {proof}\n")).unwrap();
    let gaps = json!({"prefix":"일-","first":"98","gaps":"2 5"});
    let mut calls = Vec::new();
    for ids in [gaps.clone(), json!("일-98 일-100 일-105")] {
        let plan = json!({"ids":ids,"text":"x","cost":2});
        calls.extend([
            ("phases", json!({"ids":ids,"repeat":2})),
            ("watch_phases", json!({"ids":ids,"repeat":2,"with_counts":true})),
            ("earnings", json!({"who":"m","ids":ids,"cost":0})),
            ("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})),
            ("draft_plans", json!({"who":"m","plans":[plan]})),
        ]);
    }
    let replies = session(&dir.0, &[], calls);
    for i in 0..5 {
        assert!(replies[i]["result"]["structuredContent"].is_object(), "{:?}", replies[i]);
        assert_eq!(replies[i]["result"], replies[i + 5]["result"]);
    }
    let preview =
        |ids| ("reuse_exact", json!({"unit_cost":1,"min_margin":0,"prepare":true,"retain":true,"candidates":ids}));
    let bad = json!({"prefix":"x","first":"0","gaps":"1 ".repeat(1023)+"1"});
    let replies = session(
        &dir.0,
        &["--as", "m"],
        vec![preview(gaps), preview(json!(["일-105", "일-98", "일-100"])), preview(bad)],
    );
    assert!(replies[0]["result"]["structuredContent"]["ticket"].is_string(), "{:?}", replies[0]);
    assert_eq!(replies[0]["result"], replies[1]["result"]);
    assert_eq!(replies[2]["error"]["code"], -32602);
}

#[test]
fn gap_ids_reject_noncanonical_gaps_overflow_and_excess_repeats_before_replacing_watch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-gap-bad-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit p 1000\n").unwrap();
    let start = ("watch_phases", json!({"ids":{"prefix":"k","first":"00","gaps":"1 3"},"counts_only":true}));
    let token = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
    let mut calls = vec![start];
    for gaps in ["", " 1", "1 ", "1  2", "1\t2", "1 0", "01", "+1", "-1", "１", "1.0", "1000000000", "999999999"] {
        calls.push(("watch_phases", json!({"ids":{"prefix":"k","first":"1","gaps":gaps}})));
    }
    for ids in [
        json!({"prefix":"p","first":"9","gaps":"1","step":2}),
        json!({"prefix":"p","first":"9","gaps":"1","count":2}),
        json!({"prefix":"p","first":"9","gaps":"1","grow":true}),
        json!({"prefix":"p","first":"9","gaps":1}),
        json!({"prefix":"q".repeat(499),"first":"9","gaps":"1"}),
        json!({"prefix":"","first":"0","gaps":"1 ".repeat(32767)+"1"}),
    ] {
        calls.push(("watch_phases", json!({"ids":ids})));
    }
    calls.push(("watch_phases", json!({"ids":{"prefix":"k","first":"0","gaps":"2"},"repeat":16385})));
    calls.push(("phase_changes", json!({"watch":token,"by_id":true})));
    let replies = session(&dir.0, &[], calls);
    for reply in &replies[1..replies.len() - 1] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_eq!(replies.last().unwrap()["result"]["structuredContent"]["watch"], token);
}

#[test]
fn watched_exact_poll_is_scoped_atomic_and_matches_explicit_tickets() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-watched-exact-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let baseline = format!(
        "deposit p 50000\noffer src p 10 {proof}\nprove src m 78\noffer old p 600 {proof}\noffer gone p 40 {proof}\n"
    );
    let additions = format!(
        "offer outside p 900 {proof}\noffer j98 p 40 {proof}\noffer j100 p 40 {proof}\noffer private p 250 other {proof}\ncancel gone p\n"
    );
    fs::write(&path, &baseline).unwrap();
    let start = ("watch_phases", json!({"ids":"old gone j98 j100 j98 private","repeat":2,"counts_only":true}));
    let options = &["--as", "m"];
    let r = session(&dir.0, options, vec![start.clone()]);
    let token = r[0]["result"]["structuredContent"]["watch"].clone();
    let mut args = json!({"watch":token,"unit_cost":2,"min_margin":1,"limit":1,"prepare":true,"costs":[1,5,90]});
    let mut calls = vec![start];
    for (key, value) in [
        ("since", json!("other")),
        ("resume", json!("other")),
        ("candidates", json!([])),
        ("prepare", json!(false)),
        ("commit_revision", json!("0".repeat(64))),
        ("limit", json!(513)),
    ] {
        let mut bad = args.clone();
        bad[key] = value;
        calls.push(("reuse_exact", bad));
    }
    let mut stale = args.clone();
    stale["if_revision"] = json!("0".repeat(64));
    calls.push(("reuse_exact", stale));
    calls.push(("reuse_exact", args.clone()));
    calls.push(("reuse_exact", args.clone()));
    args.as_object_mut().unwrap().remove("watch");
    args["candidates"] = json!(["j98", "private", "j100"]);
    calls.push(("reuse_exact", args));
    let replies = session_after(&dir.0, options, calls, |i| {
        if i == 0 {
            write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{additions}").unwrap();
        }
    });
    for r in &replies[1..7] {
        assert_eq!(r["error"]["code"], -32602);
    }
    for (i, code) in [(7, "ledger_changed"), (9, "watch_expired")] {
        assert!(replies[i]["result"]["content"][0]["text"].as_str().unwrap().starts_with(code));
    }
    let mut actual = replies[8]["result"]["structuredContent"].clone();
    assert_eq!(actual["ids"], json!(["j100"]));
    assert_eq!(actual["scanned"], 3);
    assert_eq!(actual["other_changes"], json!({"cancelled":["gone"]}));
    assert_eq!(actual["counts"], json!({"offered":10,"cancelled":2}));
    assert!(actual["resume"].is_string() && actual["watch"] != token);
    for key in ["watch", "resume", "counts", "other_changes"] {
        actual.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(actual, replies[10]["result"]["structuredContent"]);
    assert_eq!(fs::read_to_string(path).unwrap(), baseline + &additions);
}

#[test]
fn watched_exact_empty_poll_never_falls_back_to_market() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-watched-empty-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(
        dir.0.join("market.deals"),
        format!("deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer outside p 500 {proof}\n"),
    )
    .unwrap();
    let start = ("watch_phases", json!({"ids":"outside missing","counts_only":true}));
    let options = &["--as", "m"];
    let token = session(&dir.0, options, vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
    let poll = ("reuse_exact", json!({"watch":token,"prepare":true,"unit_cost":0,"min_margin":0}));
    let replies = session(&dir.0, options, vec![start, poll]);
    let result = &replies[1]["result"]["structuredContent"];
    assert_eq!(result["watch"], token);
    assert_eq!(result["scanned"], 0);
    assert_eq!(result["eligible"], false);
    assert_eq!(result["other_changes"], json!({}));
    assert!(result.get("ticket").is_none() && result.get("resume").is_none());
}

#[test]
fn retained_commit_prepares_only_the_next_reviewed_scope_at_the_same_terms() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-next-ticket-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let initial = format!(
        "deposit p 1000\noffer src p 10 {hash}\nprove src m 78\noffer a p 80 {hash}\noffer b p 60 {hash}\noffer c p 20 {hash}\noffer other p 200 {hash}\n"
    );
    let run = |calls| {
        fs::write(&path, &initial).unwrap();
        session(&dir.0, &["--as", "m"], calls)
    };
    let plan = (
        "reuse_exact",
        json!({"prepare":true,"retain":true,"candidates":["c","a","b"],
        "unit_cost":2,"min_margin":30,"limit":3,"max_event_bytes":14,"costs":[1,3]}),
    );
    let first = run(vec![plan.clone()]);
    let first = &first[0]["result"]["structuredContent"];
    assert_eq!(first["ids"], json!(["a"]));
    let pay = ("commit_exact", json!({"ticket":first["ticket"],"prepare_next":true,"summary":true}));
    let explicit = (
        "reuse_exact",
        json!({"prepare":true,"resume":first["resume"],"unit_cost":2,"min_margin":30,
        "limit":3,"max_event_bytes":14,"packed":true}),
    );
    let result = run(vec![plan.clone(), pay.clone(), explicit]);
    let paid = &result[1]["result"]["structuredContent"];
    let next = &paid["next"];
    assert_eq!(next, &result[2]["result"]["structuredContent"]);
    assert_eq!(next["revision"], paid["next_revision"]);
    assert_eq!(paid["earnings"]["counts"]["paid"], 1);
    assert_eq!(next["suffixes"], "b");
    assert!(next.get("comparison").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{initial}reuse a m src\n"));
    let second = ("commit_exact", json!({"ticket":next["ticket"],"prepare_next":true}));
    let result = run(vec![plan, pay.clone(), pay, second]);
    assert_eq!(result[2]["result"]["isError"], true);
    let last = &result[3]["result"]["structuredContent"]["next"];
    assert_eq!(last["eligible"], false);
    assert_eq!(last["suffixes"], "c");
    assert!(last.get("ticket").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{initial}reuse a m src\nreuse b m src\n"));
}

#[test]
fn prepare_next_rejects_non_retained_tickets_before_payment() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-no-next-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    fs::write(&path, format!("deposit p 100\noffer src p 10 {hash}\nprove src m 78\noffer a p 20 {hash}\n")).unwrap();
    let plan = ("reuse_exact", json!({"prepare":true,"unit_cost":1,"min_margin":0}));
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let ticket = run(vec![plan.clone()])[0]["result"]["structuredContent"]["ticket"].clone();
    let responses = run(vec![
        plan,
        ("commit_exact", json!({"ticket":ticket,"prepare_next":true})),
        ("commit_exact", json!({"ticket":ticket})),
    ]);
    assert_eq!(responses[1]["result"]["isError"], true);
    assert_eq!(responses[2]["result"]["structuredContent"]["status"], "paid");
    assert_eq!(fs::read_to_string(path).unwrap().matches("reuse a m src").count(), 1);
}

#[test]
fn retained_watch_above_512_requires_a_budget_and_preserves_the_unpaid_tail() {
    use std::fmt::Write as _;
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-wide-watch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let initial = format!("deposit p 50000\noffer src p 10 {hash}\nprove src m 78\n");
    let mut delta = format!("offer outside p 500 {hash}\n");
    for i in 0..514 {
        writeln!(delta, "offer j{i:03} p 20 {hash}").unwrap();
    }
    let start = ("watch_phases", json!({"ids":{"prefix":"j","first":"000","count":514},"counts_only":true}));
    let run = |calls| {
        fs::write(&path, &initial).unwrap();
        session_after(&dir.0, &["--as", "m"], calls, |i| {
            if i == 0 {
                write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{delta}").unwrap();
            }
        })
    };
    let token = run(vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
    let size = "reuse j000 m src\n".len();
    let mut args = json!({"watch":token,"unit_cost":1,"min_margin":1,"limit":32768,"prepare":true,"packed":true});
    let mut calls = vec![start, ("reuse_exact", args.clone())];
    args["max_event_bytes"] = json!(size * 513);
    for (field, value) in
        [("limit", json!(32769)), ("max_event_bytes", json!(0)), ("costs", json!([0])), ("packed", json!(false))]
    {
        let mut bad = args.clone();
        bad[field] = value;
        calls.push(("reuse_exact", bad));
    }
    calls.push(("reuse_exact", args));
    let r = run(calls.clone());
    for invalid in &r[1..6] {
        assert_eq!(invalid["error"]["code"], -32602);
    }
    let plan = &r[6]["result"]["structuredContent"];
    assert_eq!(plan["scanned"], 514);
    assert_eq!(plan["event_bytes"], size * 513);
    assert_eq!(plan["next_event_bytes"], size);
    assert_eq!(plan["suffixes"].as_str().unwrap().split(' ').count(), 513);
    calls.push(("commit_exact", json!({"ticket":plan["ticket"],"summary":true,"prepare_next":true})));
    let paid = run(calls);
    let receipt = &paid[7]["result"]["structuredContent"];
    assert_eq!(receipt["earnings"]["counts"]["paid"], 513);
    assert_eq!(receipt["next"]["suffixes"], "513");
    assert_eq!(receipt["next"]["revision"], receipt["next_revision"]);
    assert!(receipt["next"]["ticket"].is_string());
    let text = fs::read_to_string(path).unwrap();
    assert_eq!(text.matches("reuse ").count(), 513);
    assert!(text.ends_with("reuse j512 m src\n"));
}

#[test]
fn earnings_range_rechecks_the_view_and_only_reuses_matching_totals() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-range-receipt-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\ndeposit m 100\noffer a001 p 20\nclaim a001 m\n").unwrap();
    let call = |who: &str, cost: i64, first: &str, rev: &str| {
        let mut args = json!({"who":who,"ids":{"prefix":"a","first":first,"count":256},"cost":cost,"summary":true});
        if !rev.is_empty() {
            args["revision"] = json!(rev);
        }
        ("earnings", args)
    };
    let initial = session(&dir.0, &[], vec![call("m", 0, "001", "latest")]);
    let rev = initial[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let token = format!("snapshot-{rev}");
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            call("m", 0, "001", "snapshot"),
            call("m", 9, "001", &token),
            call("m", 0, "001", rev),
            call("m", 0, "001", "latest"),
            call("m", 3, "001", ""),
            call("m", 0, "001", "latest"),
            call("p", 0, "001", "latest"),
            call("m", 0, "002", "latest"),
            call("m", 0, "001", "latest"),
            ("earnings", json!({"who":"m","ids":{"prefix":"a","first":"001","count":256},"cost":0})),
            call("m", 0, "001", &token),
        ],
        |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "accept a001 p").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["counts"], json!({"open":1,"missing":255}));
    assert_eq!(page(1)["counts"], page(0)["counts"]);
    assert_eq!(page(1)["margin"], -9);
    assert!(replies[2]["result"]["content"][0]["text"].as_str().unwrap().contains("ledger_changed"));
    assert_eq!(page(3)["counts"], json!({"paid":1,"missing":255}));
    assert_eq!(page(4)["margin"], 16);
    assert_eq!(page(4)["cost"], 3);
    assert!(page(4).get("revision").is_none());
    assert_eq!(page(5), page(3));
    assert_eq!(page(6)["counts"]["other_maker"], 1);
    assert_eq!(page(7)["counts"]["missing"], 256);
    assert_eq!(page(8), page(3));
    assert_eq!(page(9)["codes"], format!("A{}", "B".repeat(255)));
    assert!(replies[10]["result"]["content"][0]["text"].as_str().unwrap().contains("snapshot_expired"));
}

#[test]
fn earnings_ranges_match_full_scans_through_edits_overflow_and_replacement() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-edited-receipt-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let base = "deposit p 10000\ndeposit m 1000\n";
    fs::write(&path, base).unwrap();
    let range = json!({"prefix":"주","first":"99","count":256,"step":2,"grow":true});
    let ids = (99..611).step_by(2).map(|n| format!("주{n}")).collect::<Vec<_>>().join(" ");
    let mut calls = vec![("watch_phases", json!({"ids":range,"counts_only":true}))];
    for cost in 0..7 {
        for input in [range.clone(), json!(ids)] {
            calls.push(("earnings", json!({"who":"m","ids":input,"cost":cost,"revision":"latest","summary":true})));
        }
    }
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 12 {
            fs::write(&path, format!("{base}offer 주99 p 99\n")).unwrap();
            return;
        }
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        match i {
            2 => writeln!(f, "offer 주99 p 20\nclaim 주99 m\noffer 주101 p 10 other\noffer 주100 p 10").unwrap(),
            4 => writeln!(f, "accept 주99 p\noffer 주103 p 20\nclaim 주103 m\naccept 주103 p").unwrap(),
            6 => writeln!(f, "day").unwrap(),
            8 => {
                for n in (105..235).step_by(2) {
                    writeln!(f, "offer 주{n} p 10").unwrap();
                }
            }
            10 => writeln!(f, "claim 주105 m\naccept 주105 p").unwrap(),
            _ => {}
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in (1..15).step_by(2) {
        assert!(page(i).is_object(), "{:?}", replies[i]);
        assert_eq!(page(i), page(i + 1));
    }
    assert_eq!(page(5)["counts"]["paid"], 2);
    assert_eq!(page(7)["day"], 1);
    assert_eq!(page(11)["counts"]["paid"], 3);
    assert_eq!(page(13)["counts"], json!({"offered":1,"missing":255}));
}

#[test]
fn multiplex_keeps_previews_and_watches_in_their_own_sessions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-multiplex-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    fs::write(&path, format!("deposit p 500\noffer src p 10 {x}\nprove src m 78\n")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
        .arg(&dir.0)
        .args(["mcp", "--sessions", "2", "--as", "m"])
        .env("LINES_CACHE", dir.0.join("cache"))
        .env("LINES_KEYS", dir.0.join("keys"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut id = 0;
    let mut send = |slot: u8, name: &str, args: Value| {
        id += 1;
        let (method, mut params) = if name == "initialize" {
            (name, json!({}))
        } else {
            ("tools/call", json!({"name":name,"arguments":args}))
        };
        params["_meta"] = json!({"io.github.kimjooyoon/session":slot});
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
        let r: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
        assert_eq!(r["id"], id);
        r
    };
    let data = |r: Value| {
        assert!(r["result"]["structuredContent"].is_object(), "{r}");
        r["result"]["structuredContent"].clone()
    };
    let fails =
        |r: Value, code: &str| assert!(r["result"]["content"][0]["text"].as_str().unwrap().starts_with(code), "{r}");
    send(0, "initialize", json!({}));
    let empty = data(send(0, "phase_alerts", json!({})));
    assert_eq!(empty["pending"], json!([]));
    assert_eq!(empty["inactive"], json!([0]));
    assert_eq!(send(1, "audit", json!({}))["error"]["code"], -32002);
    assert_eq!(send(2, "initialize", json!({}))["error"]["code"], -32602);
    send(1, "initialize", json!({}));
    let watches = [0, 1].map(|i| data(send(i, "watch_phases", json!({"ids":["j"]}))));
    let both = json!({"with_activity":true,"with_offers":true});
    let payer = data(send(1, "watch_activity", json!({"payers":["p","p"]})));
    let offers = data(send(1, "offer_changes", json!({})));
    let idle = data(send(1, "phase_alerts", json!({})));
    assert!(idle.get("offers").is_none() && idle.get("activity").is_none());
    let start = data(send(0, "phase_alerts", both.clone()));
    assert_eq!(start["activity"], json!({"pending":[],"inactive":[0]}));
    assert_eq!(start["offers"], json!({"added":[],"removed":[],"inactive":[0]}));
    assert_eq!(idle["pending"], json!([]));
    assert_eq!(idle["inactive"], json!([]));
    writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "offer j p 20 {x}").unwrap();
    assert_eq!(send(0, "phase_alerts", json!({"slot":0}))["error"]["code"], -32602);
    let alerts = data(send(0, "phase_alerts", json!({})));
    assert_eq!(alerts["pending"], json!([0, 1]));
    assert_eq!(alerts, data(send(1, "phase_alerts", json!({}))));
    assert_ne!(alerts["revision"], idle["revision"]);
    assert_eq!(send(0, "phase_alerts", json!({"with_offers":1}))["error"]["code"], -32602);
    let arrival = data(send(0, "phase_alerts", both.clone()));
    assert_eq!(arrival["offers"]["added"], json!([1]));
    assert_eq!(arrival["revision"], alerts["revision"]);
    assert_eq!(arrival, data(send(1, "phase_alerts", both.clone())));
    let page = data(send(1, "offer_changes", json!({"since":offers["revision"],"who":"m","unit_cost":1})));
    assert_eq!(page["added"], json!(["j"]));
    assert_eq!(data(send(1, "phase_alerts", both.clone()))["offers"]["added"], json!([]));
    let [a,b]=[0,1].map(|i|data(send(i,"reuse_exact",json!({"watch":watches[i as usize]["watch"],"unit_cost":1,"min_margin":1,"prepare":true,"packed":true,"limit":1}))));
    assert!(a["ticket"].is_string() && b["ticket"].is_string(), "{a} {b}");
    assert_ne!(a["ticket"], b["ticket"]);
    assert_eq!(data(send(1, "phase_alerts", json!({})))["pending"], json!([]));
    fails(send(1, "commit_exact", json!({"ticket":a["ticket"]})), "preview_expired");
    send(0, "initialize", json!({}));
    assert_eq!(data(send(1, "phase_alerts", json!({})))["inactive"], json!([0]));
    fails(send(0, "commit_exact", json!({"ticket":a["ticket"]})), "preview_expired");
    fails(send(0, "phase_changes", json!({"watch":a["watch"]})), "watch_expired");
    let before = fs::read(&path).unwrap();
    let prepare = json!({"candidates":["j"],"unit_cost":1,"min_margin":1,"prepare":true});
    let fresh = data(send(0, "reuse_exact", prepare.clone()));
    assert!(fresh["ticket"].is_string());
    assert_ne!(fresh["ticket"], a["ticket"]);
    fails(send(0, "commit_exact", json!({"ticket":a["ticket"]})), "preview_expired");
    assert_eq!(data(send(0, "reuse_exact", prepare))["ticket"], fresh["ticket"]);
    assert_eq!(fs::read(&path).unwrap(), before);
    data(send(1, "commit_exact", json!({"ticket":b["ticket"]})));
    fails(send(1, "commit_exact", json!({"ticket":b["ticket"]})), "preview_expired");
    assert_eq!(data(send(0, "phase_alerts", json!({})))["pending"], json!([1]));
    let paid = data(send(0, "phase_alerts", both.clone()));
    assert_eq!(paid["offers"], json!({"added":[],"removed":[1],"inactive":[0]}));
    assert_eq!(paid["activity"], json!({"pending":[1],"inactive":[0]}));
    assert_eq!(
        data(send(1, "activity_changes", json!({"watch":payer["watch"]})))["changes"].as_array().unwrap().len(),
        2
    );
    assert_eq!(data(send(1, "offer_changes", json!({"since":page["revision"]})))["removed"], json!(["j"]));
    let drained = data(send(0, "phase_alerts", both));
    assert_eq!(drained["offers"], start["offers"]);
    assert_eq!(drained["activity"], start["activity"]);
    let edits = data(send(1, "phase_changes", json!({"watch":b["watch"],"counts_only":true})));
    assert_eq!(edits["counts"]["paid"], 1, "{edits}");
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn offer_changes_share_one_ranking_across_prices_and_validate_before_consuming() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-offer-prices-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(&path, format!("deposit p 5000\noffer src p 10 {proof}\nprove src m 78\n")).unwrap();
    let start = ("offer_changes", json!({}));
    let initial = session(&dir.0, &[], vec![start.clone()]);
    let rev = &initial[0]["result"]["structuredContent"]["revision"];
    let invalid = [
        json!({"since":rev,"costs":[0]}),
        json!({"who":"m","costs":[0]}),
        json!({"who":"m","since":rev,"min_margins":[0]}),
        json!({"who":"m","since":rev,"costs":[1],"min_margins":[]}),
        json!({"who":"m","since":rev,"costs":[1,2],"min_margins":[1]}),
        json!({"who":"m","since":rev,"costs":[1],"min_margins":[-1]}),
        json!({"who":"m","since":rev,"costs":[1],"min_margins":[256000000001u64]}),
        json!({"who":"m","since":rev,"costs":[1],"min_margins":null}),
        json!({"who":"m","since":rev,"costs":vec![1;257]}),
    ];
    let mut calls = vec![start];
    calls.extend(invalid.iter().cloned().map(|args| ("offer_changes", args)));
    calls.push((
        "offer_changes",
        json!({"who":"m","since":rev,"unit_cost":20,"limit":2,"costs":[19,9,9,29,0],"min_margins":[10,29,30,0,47]}),
    ));
    let out = session_after(&dir.0, &[], calls, |i| {
        if i == 0 {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(),
            "offer z p 30 m {proof}\noffer b p 20 {proof}\noffer a p 20 {proof}\noffer private p 90 other {proof}\noffer miss p 40").unwrap();
        }
    });
    for r in &out[1..=invalid.len()] {
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    let page = &out.last().unwrap()["result"]["structuredContent"];
    assert_eq!(page["added"], json!(["a", "b", "miss", "private", "z"]));
    assert_eq!(page["reuse"]["matched"], 1);
    assert_eq!(
        page["comparison"],
        json!({
            "orders":[["src","z",28,true],["src","a",19,false]],
            "counts":[1,2,2,0,2],"earned":[28,47,47,0,47],
            "margins":[9,29,29,0,47],"eligible":[false,true,false,false,true]
        })
    );
}

#[test]
fn exact_policy_prepares_only_the_first_best_eligible_terms() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-policy-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 20 {h}\noffer c p 10 {h}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let args = json!({"prepare":true,"unit_cost":[0,19,9,9,28],"min_margin":[57,9,29,0,0]});
    let first = run(vec![
        ("reuse_exact", json!({"prepare":true,"unit_cost":9,"min_margin":29})),
        ("reuse_exact", args.clone()),
        ("reuse_exact", json!({"prepare":true,"unit_cost":[0,28],"min_margin":[57,0]})),
    ]);
    let winner = &first[1]["result"]["structuredContent"];
    assert_eq!(winner["policy_index"], 2, "{first:?}");
    assert_eq!(winner["comparison"]["margins"], json!([56, 9, 29, 29, 0]));
    assert_eq!(winner["comparison"]["eligible"], json!([false, true, true, true, false]));
    assert_eq!(winner["ids"], json!(["a", "b"]));
    assert_eq!(winner["ticket"], first[0]["result"]["structuredContent"]["ticket"]);
    let rejected = &first[2]["result"]["structuredContent"];
    assert_eq!(rejected["eligible"], false);
    assert!(rejected.get("ticket").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let mut calls = vec![("reuse_exact", args.clone())];
    for (field, value) in [
        ("prepare", json!(false)),
        ("min_margin", json!(0)),
        ("unit_cost", json!([0])),
        ("min_margin", json!([0, 0, -1, 0, 0])),
        ("costs", json!([1])),
        ("limit", json!(513)),
        ("commit_revision", winner["revision"].clone()),
    ] {
        let mut invalid = args.clone();
        invalid[field] = value;
        calls.push(("reuse_exact", invalid));
    }
    for n in [0, 257] {
        calls.push(("reuse_exact", json!({"prepare":true,"unit_cost":vec![0;n],"min_margin":vec![0;n]})));
    }
    let pay = ("commit_exact", json!({"ticket":winner["ticket"],"with_earnings":true}));
    calls.extend([pay.clone(), pay]);
    let result = run(calls);
    let end = result.len() - 2;
    for r in &result[1..end] {
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    assert_eq!(result[end]["result"]["structuredContent"]["earnings"]["margin"], 29, "{:?}", result[end]);
    assert_eq!(result[end + 1]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(path).unwrap(), format!("{data}reuse a m src\nreuse b m src\n"));
}

#[test]
fn winner_only_policy_preserves_preview_and_ticket_at_prefix_boundaries() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-winner-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 20 {h}\noffer c p 10 {h}\n"
    );
    fs::write(&path, &data).unwrap();
    let mut calls = vec![];
    for (units, minima) in [
        (vec![9, 19, 9], vec![0, 1, 1]),
        (vec![19, 0, 9], vec![1, 57, 29]),
        (vec![28, 29], vec![0, 0]),
        (vec![0, 9], vec![57, 30]),
        (vec![28, 0], vec![0, 57]),
        (vec![9; 256], vec![1; 256]),
    ] {
        for budget in [13, 14, 27, 28, 42] {
            let mut args = json!({"prepare":true,"unit_cost":units,"min_margin":minima,"max_event_bytes":budget});
            calls.push(("reuse_exact", args.clone()));
            args["winner_only"] = json!(true);
            calls.push(("reuse_exact", args));
        }
    }
    calls.push(("reuse_exact", json!({"prepare":true,"unit_cost":0,"min_margin":0,"winner_only":true})));
    let mut replies = session(&dir.0, &["--as", "m"], calls);
    assert_eq!(replies.pop().unwrap()["error"]["code"], -32602);
    assert_eq!(replies.len(), 60);
    for pair in replies.as_chunks::<2>().0 {
        let mut expected = pair[0]["result"]["structuredContent"].clone();
        assert!(expected.as_object_mut().unwrap().remove("comparison").is_some());
        assert_eq!(expected, pair[1]["result"]["structuredContent"]);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn saved_policy_tracks_original_indices_and_only_replaces_on_success() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-policy-store-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 20 {h}\noffer c p 10 {h}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let save = json!({"unit_cost":[19,0,9,9,19],"min_margin":[0,57,29,0,0],"prepare":true,"save_policy":true});
    let tool = "reuse_exact";
    let init = run(vec![(tool, save.clone())]);
    let token = &init[0]["result"]["structuredContent"]["policy"];
    assert_eq!(token.as_str().unwrap().len(), 64);
    let use_it = json!({"prepare":true,"policy":token});
    let other = json!({"prepare":true,"save_policy":true,"unit_cost":[28],"min_margin":[0]});
    let mut stale = other.clone();
    stale["if_revision"] = json!("0".repeat(64));
    let mut calls = vec![
        (tool, use_it.clone()),
        (tool, save.clone()),
        (tool, stale),
        (tool, use_it.clone()),
        (tool, json!({"prepare":true,"policy":token,"limit":1})),
        (tool, json!({"prepare":true,"policy":token,"max_event_bytes":1})),
    ];
    for (field, value) in [
        ("min_margin", json!(0)),
        ("unit_cost", json!(1)),
        ("save_policy", json!(true)),
        ("winner_only", json!(false)),
        ("limit", json!(513)),
        ("costs", json!([0])),
        ("prepare", json!(false)),
        ("policy", json!("bad")),
    ] {
        let mut bad = use_it.clone();
        bad[field] = value;
        calls.push((tool, bad));
    }
    calls.extend([(tool, other), (tool, use_it)]);
    let replies = run(calls);
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(replies[0]["result"]["isError"], true);
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(result(3)["policy_index"], 2);
    assert_eq!(result(3)["ticket"], result(1)["ticket"]);
    assert!(result(3).get("comparison").is_none());
    assert_eq!(result(4)["policy_index"], 3);
    assert_eq!(result(5)["policy_index"], 0);
    assert_eq!(result(5)["eligible"], false);
    for r in &replies[6..14] {
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    assert_eq!(result(14)["eligible"], false);
    assert_ne!(result(14)["policy"], *token);
    assert_eq!(replies[15]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn shared_summary_prefix_commit_pays_only_the_shorter_ticket_once() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-short-payment-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut data = format!("deposit p 500000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..1024 {
        data.push_str(&format!("offer j{i:04} p 30 {h}\n"));
    }
    fs::write(&path, &data).unwrap();
    let prepare = |n| ("reuse_exact", json!({"prepare":true,"unit_cost":1,"min_margin":1,"summary":true,"limit":n}));
    let fresh = session(&dir.0, &["--as", "m"], vec![prepare(863)]);
    let ticket = &fresh[0]["result"]["structuredContent"]["ticket"];
    let commit = ("commit_exact", json!({"ticket":ticket,"summary":true}));
    let replies = session(&dir.0, &["--as", "m"], vec![prepare(1024), prepare(863), commit.clone(), commit]);
    assert_eq!(fresh[0]["result"], replies[1]["result"]);
    assert_eq!(replies[2]["result"]["structuredContent"]["earnings"]["counts"]["paid"], 863);
    assert_eq!(replies[3]["result"]["isError"], true);
    for i in 0..863 {
        data.push_str(&format!("reuse j{i:04} m src\n"));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn repeated_quotes_follow_both_documents_and_preserve_request_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-price-view-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let needs = dir.0.join("market.needs");
    let deals = dir.0.join("market.deals");
    let initial = "product a by bob gives x cost=1\nproduct b by bob gives y cost=1\nneed n by ann wants x y cost<=3\n";
    let money = "deposit ann 100\ndeposit bob 100\n";
    fs::write(&needs, initial).unwrap();
    fs::write(&deals, money).unwrap();
    let q = ("quote", json!({"need":"n"}));
    let batch = ("quotes", json!({"needs":["n","missing"]}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            q.clone(),
            q.clone(),
            q.clone(),
            q.clone(),
            q.clone(),
            batch.clone(),
            batch,
            ("quotes", json!({"needs":["missing","n"]})),
            q,
        ],
        |i| match i {
            1 => fs::write(&needs, format!("{initial}product pair by bob gives x y cost=3\n")).unwrap(),
            3 => fs::write(&deals, format!("{money}deposit ann 10\n")).unwrap(),
            7 => fs::write(&needs, format!("{initial}product pair by bob gives x y cost=3\nretract pair by bob\n"))
                .unwrap(),
            _ => {}
        },
    );
    let result = |i: usize| &replies[i]["result"];
    assert_eq!(result(0)["isError"], true);
    assert_eq!(result(0), result(1));
    assert_eq!(result(2)["structuredContent"]["cost"], 3);
    assert_eq!(result(2), result(3));
    assert_eq!(result(4)["structuredContent"]["balance"], 110);
    assert_eq!(result(5), result(6));
    assert_eq!(result(5)["structuredContent"]["items"][0], result(4)["structuredContent"]);
    assert_eq!(result(7)["structuredContent"]["items"][1], result(4)["structuredContent"]);
    assert_eq!(result(8)["isError"], true);
}

#[test]
fn a_quote_dies_with_its_sellers_or_funding_and_the_last_one_buys_once() {
    for order in [[1, 2, 3], [3, 2, 1]] {
        let [a, b] = if order[0] == 1 { ["1", "2"] } else { ["2", "1"] };
        let retract = |i: &str| format!("retract x{i} by s{i}\n");
        let grant = |n: u64| format!("grant ann {n}\n");
        let steps = [
            ([String::new(), String::new()], (a, 2, 0)),
            ([retract(a), String::new()], (b, 2, 0)),
            ([String::new(), grant(1)], (b, 2, 1)),
            ([retract(b), grant(1)], ("3", 3, 2)),
            ([String::new(), grant(9)], ("3", 3, 3)),
            ([String::new(), grant(9)], ("3", 3, 3)),
        ];
        let dir = Sandbox(std::env::temp_dir().join(format!("wtn-old-quotes-{}-{}", order[0], std::process::id())));
        fs::create_dir(&dir.0).unwrap();
        let paths = ["market.needs", "market.deals"].map(|name| dir.0.join(name));
        let products = order.map(|i| format!("product x{i} by s{i} gives x cost={}\n", 2 + i / 3)).concat();
        fs::write(&paths[0], format!("{products}need n by ann wants x\n")).unwrap();
        fs::write(&paths[1], "deposit ann 100\ndeposit s1 100\ndeposit s2 100\ndeposit s3 100\n").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(&dir.0)
            .args(["mcp", "--as", "ann"])
            .env("LINES_CACHE", dir.0.join("cache"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut send = |method: &str, params: Value| {
            writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})).unwrap();
            serde_json::from_str::<Value>(&output.next().unwrap().unwrap()).unwrap()["result"].take()
        };
        send("initialize", json!({}));
        let mut call = |name: &str, args: Value| send("tools/call", json!({"name":name,"arguments":args}));
        let bytes = || paths.each_ref().map(|path| fs::read(path).unwrap());
        let mut ids: Vec<Value> = Vec::new();
        for (lines, (seller, cost, free)) in steps {
            for (path, line) in paths.iter().zip(lines) {
                fs::OpenOptions::new().append(true).open(path).unwrap().write_all(line.as_bytes()).unwrap();
            }
            let quote = call("quote", json!({"need":"n"}))["structuredContent"].take();
            assert_eq!(call("quotes", json!({"needs":["n"]}))["structuredContent"]["items"][0], quote);
            assert_eq!(quote["cost"], cost, "{quote}");
            assert_eq!(quote["spend"], json!({"free":free,"earned":cost - free}), "{quote}");
            assert_eq!(quote["offers"], json!([format!("offer n.x{seller} ann {cost} s{seller}")]));
            let before = bytes();
            for old in ids.iter().filter(|old| **old != quote["quote_id"]) {
                assert_eq!(call("buy", json!({"need":"n","quote_id":old}))["isError"], true);
            }
            assert_eq!(bytes(), before);
            ids.push(quote["quote_id"].clone());
        }
        assert_eq!(ids[4], ids[5], "more free points than the cost change nothing");
        ids.dedup();
        assert_eq!(ids.iter().map(Value::to_string).collect::<std::collections::BTreeSet<_>>().len(), 5);
        let before = bytes();
        let buy = json!({"need":"n","quote_id":ids[4]});
        assert_ne!(call("buy", buy.clone())["isError"], true);
        assert_eq!(call("buy", buy)["isError"], true);
        let after = bytes();
        assert_eq!(after[0], before[0]);
        assert_eq!(after[1].strip_prefix(&before[1][..]).unwrap(), b"offer n.x3 ann 3 s3\n");
        let left = call("balances", json!({"people":["ann"]}))["structuredContent"]["accounts"]["ann"].take();
        assert_eq!((&left["free"], &left["earned"]), (&json!(17), &json!(100)));
        drop(input);
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn exact_ranges_keep_tickets_and_feed_earnings_across_retained_pages() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-range-ticket-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let mut initial = format!("deposit p 5000\noffer src p 10 {hash}\nprove src m 78\n");
    let ids: Vec<_> = (0..128).step_by(2).map(|i| format!("job{i:03}")).collect();
    for id in &ids {
        initial.push_str(&format!("offer {id} p 20 {hash}\n"));
    }
    fs::write(&path, &initial).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let mut args = json!({"prepare":true,"retain":true,"candidates":ids,"unit_cost":2,"min_margin":1,"limit":32});
    let original = run(vec![("reuse_exact", args.clone())]);
    let ticket = &original[0]["result"]["structuredContent"]["ticket"];
    args["range_ids"] = json!(true);
    let first = json!({"prefix":"job","first":"000","step":2,"count":32});
    let result = run(vec![
        ("reuse_exact", args),
        ("commit_exact", json!({"ticket":ticket,"range_ids":true,"prepare_next":true,"summary":true})),
        ("earnings", json!({"ids":first,"who":"m","cost":64,"summary":true})),
    ]);
    let preview = &result[0]["result"]["structuredContent"];
    assert_eq!(preview["ticket"], *ticket);
    assert_eq!(preview["ids"], first);
    assert_eq!(preview["source"], "src");
    let paid = &result[1]["result"]["structuredContent"];
    assert_eq!(paid["next"]["ids"], json!({"prefix":"job","first":"064","step":2,"count":32}));
    assert_eq!(paid["earnings"]["counts"]["paid"], 32);
    let mut receipt = paid["earnings"].clone();
    assert_eq!(receipt.as_object_mut().unwrap().remove("revision").unwrap(), paid["next_revision"]);
    assert_eq!(receipt, result[2]["result"]["structuredContent"]);
    for id in &ids[..32] {
        initial.push_str(&format!("reuse {id} m src\n"));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), initial);
}

#[test]
fn earnings_batches_preserve_input_order_costs_and_one_revision() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-earnings-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = deals::hash(b"x");
    let data = format!(
        "deposit p 1000\noffer j01 p 20 sha256-{hash}\nprove j01 m 78\noffer j02 p 30 sha256-{hash}\nprove j02 rival 78\noffer j03 p 5\n"
    );
    fs::write(&path, &data).unwrap();
    let cost = json!([{"count":2,"cost":7},{"count":2,"cost":19}]);
    let call = |ids: Value, cost: Value, summary: bool| {
        ("earnings", json!({"who":"m","ids":ids,"cost":cost,"revision":"latest","summary":summary}))
    };
    let mut calls = vec![
        call(json!("j03 j02"), json!(7), true),
        call(json!("j01 j04"), json!(19), true),
        call(json!(["j03", "j02", "j01", "j04"]), cost.clone(), true),
        call(json!("j03 j02 j01 j04"), cost.clone(), true),
        call(json!({"prefix":"j","suffixes":"03 02 01 04"}), cost.clone(), true),
        call(json!({"prefix":"j","first":"01","count":4}), cost.clone(), false),
        call(json!("j01 j02 j03 j01"), cost.clone(), false),
        call(json!("j01 j02 j03"), cost.clone(), true),
        call(json!("j01 j02 j03 j04 j05"), cost.clone(), false),
    ];
    for invalid in [
        json!([]),
        json!([{"count":0,"cost":1}]),
        json!([{"count":1,"cost":-1}]),
        json!([{"count":1,"cost":0,"x":1}]),
        json!(vec![json!({"count":1,"cost":0}); 257]),
    ] {
        calls.push(call(json!("j01"), invalid, true));
    }
    let r = session(&dir.0, &[], calls);
    let answer = |i: usize| &r[i]["result"]["structuredContent"];
    let unpack = |i: usize, j: usize| {
        let mut full = json!({});
        let row = answer(i)["rows"][j].as_array().unwrap();
        let columns = answer(i)["columns"].as_array().unwrap();
        assert_eq!(columns.len(), row.len());
        for (key, value) in columns.iter().zip(row) {
            full[key.as_str().unwrap()] = value.clone();
        }
        for key in ["who", "day", "revision"] {
            full[key] = answer(i)[key].clone();
        }
        full
    };
    for i in 2..=4 {
        assert_eq!(answer(i)["rows"].as_array().unwrap().len(), 2);
        for j in 0..2 {
            assert_eq!(&unpack(i, j), answer(j));
        }
    }
    assert_eq!(unpack(5, 0)["legend"], json!({"A":"paid","B":"other_maker"}));
    assert_eq!(unpack(5, 1)["legend"], json!({"A":"offered","B":"missing"}));
    assert_eq!(unpack(5, 1)["margin"], -19);
    for reply in &r[6..9] {
        assert_eq!(reply["result"]["isError"], true);
    }
    for reply in &r[9..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn earnings_partitions_follow_edits_boundaries_new_costs_and_replacements() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-range-parts-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let base = "deposit p 100000\ndeposit m 1000\n";
    fs::write(&path, base).unwrap();
    let range = json!({"prefix":"거래","first":"099","count":512,"step":2,"grow":true});
    let ids = (99..1123).step_by(2).map(|n| format!("거래{n:03}")).collect::<Vec<_>>().join(" ");
    let mut calls = Vec::new();
    for i in 0..10 {
        let split = if i < 5 { 128 } else { 129 };
        let who = if i == 7 { "other" } else { "m" };
        let costs = json!([{"count":split,"cost":i},{"count":512-split,"cost":10-i}]);
        for input in [range.clone(), json!(ids)] {
            calls.push(("earnings", json!({"who":who,"ids":input,"cost":costs,"summary":true,"revision":"latest"})));
        }
    }
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 17 {
            fs::write(&path, format!("{base}offer 거래099 p 20\n")).unwrap();
            return;
        }
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        match i {
            1 => writeln!(
                f,
                "offer 거래353 p 20\nclaim 거래353 m\noffer 거래355 p 10\nclaim 거래355 m\noffer 거래354 p 25"
            )
            .unwrap(),
            3 => writeln!(f, "accept 거래353 p\naccept 거래355 p\noffer 거래1121 p 11 other").unwrap(),
            5 => writeln!(f, "day").unwrap(),
            11 => {
                for j in (401..531).step_by(2) {
                    writeln!(f, "offer 거래{j} p 8").unwrap();
                }
            }
            _ => {}
        }
    });
    let page = |i: usize| &replies[2 * i]["result"]["structuredContent"];
    for i in 0..10 {
        assert!(page(i).is_object(), "{:?}", replies[2 * i]);
        assert_eq!(page(i), &replies[2 * i + 1]["result"]["structuredContent"]);
    }
    assert_eq!(page(2)["rows"][0][8]["paid"], 1);
    assert_eq!(page(2)["rows"][1][8]["paid"], 1);
    assert_eq!(page(3)["day"], 1);
    assert_eq!(page(5)["rows"][0][8]["paid"], 2);
    assert_eq!(page(9)["rows"][0][8]["offered"], 1);
}

#[test]
fn earnings_count_a_full_range_and_remove_the_last_empty_bucket() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-count-limit-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\n").unwrap();
    let ids = json!({"prefix":"j","first":"00000","count":32768});
    let cost = json!([{"count":1,"cost":0},{"count":32767,"cost":1}]);
    let calls = [json!(0), cost.clone(), cost, json!(0)]
        .into_iter()
        .map(|cost| ("earnings", json!({"who":"m","ids":ids,"cost":cost,"summary":true,"revision":"latest"})))
        .collect();
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 1 {
            let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(f, "offer j00000 p 10\noffer j32767 p 12").unwrap();
        }
    });
    let row = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(row(0)["counts"], json!({"missing":32768}));
    assert_eq!(row(1)["rows"][0][8], json!({"missing":1}));
    assert_eq!(row(2)["rows"][0][8], json!({"offered":1}));
    assert_eq!(row(2)["rows"][1][8], json!({"missing":32766,"offered":1}));
    assert_eq!(row(3)["counts"], json!({"missing":32766,"offered":2}));
}

#[test]
fn earnings_split_and_merge_reconcile_changed_jobs_with_fresh_reads() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reshuffle-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit p 100000\ndeposit m 100000\n");
    let ids: Vec<_> = (0..512).map(|i| format!("주문{:03}", 99 + 3 * i)).collect();
    for (i, id) in ids.iter().enumerate() {
        if i % 5 == 0 {
            continue;
        }
        data += &format!("offer {id} p {}\n", 10 + i % 13);
        if i % 5 == 1 {
            data += &format!("claim {id} m\naccept {id} p\n");
        }
    }
    fs::write(&path, &data).unwrap();
    let range = json!({"prefix":"주문","first":"099","count":512,"step":3,"grow":true});
    let text = json!(ids.join(" "));
    let mut calls = Vec::new();
    for sizes in [&[512][..], &[1, 510, 1], &[300, 1, 1, 1, 209], &[1, 1, 1, 509], &[256, 256], &[255, 257], &[512]] {
        let cost: Vec<_> = sizes.iter().enumerate().map(|(i, count)| json!({"count":count,"cost":i+3})).collect();
        for input in [&range, &text] {
            calls.push(("earnings", json!({"who":"m","ids":input,"summary":true,"cost":cost,"revision":"latest"})));
        }
    }
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 3 || i == 9 {
            let id = &ids[if i == 3 { 302 } else { 255 }];
            let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
            if i == 9 {
                writeln!(f, "offer {id} p 18").unwrap();
            }
            writeln!(f, "claim {id} m\naccept {id} p").unwrap();
        }
    });
    for pair in replies.as_chunks::<2>().0 {
        let result = &pair[0]["result"]["structuredContent"];
        assert!(result["rows"].is_array(), "{:?}", pair[0]);
        assert_eq!(result, &pair[1]["result"]["structuredContent"]);
    }
}

#[test]
fn ceiling_columns_match_scalar_queries_and_reject_partial_inputs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ceiling-columns-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut data = format!("deposit p 500000\noffer src p 10 {proof}\nprove src m 78\n");
    for i in 0..540 {
        data.push_str(&format!("offer j{i} p {} {proof}\n", 2 + i / 3));
    }
    let file = dir.0.join("market.deals");
    fs::write(&file, &data).unwrap();
    let limits: Vec<_> = (0..256).map(|i| [512, 1, 2, 10, 511][i % 5]).collect();
    let minima: Vec<_> = (0..256).map(|i| [0, 1, 19, 32768000000000u64, i as u64 * 111][(i / 5) % 5]).collect();
    let mut calls = Vec::new();
    for (m, n) in [(json!(minima), json!(limits)), (json!(minima), json!(512)), (json!(0), json!(limits))] {
        calls.push(("reuse_costs", json!({"who":"m","costs":"ceiling","min_margin":m,"limit":n})));
        for i in 0..256 {
            calls.push((
                "reuse_costs",
                json!({"who":"m","costs":"ceiling","min_margin":m.get(i).unwrap_or(&m),"limit":n.get(i).unwrap_or(&n)}),
            ));
        }
    }
    let replies = session(&dir.0, &[], calls);
    assert_eq!(replies.len(), 3 * 257);
    for group in replies.as_chunks::<257>().0 {
        let batch = &group[0]["result"]["structuredContent"];
        assert!(batch["revision"].is_string());
        assert!(batch.get("ticket").is_none());
        for (i, item) in group[1..].iter().enumerate() {
            let scalar = &item["result"]["structuredContent"];
            assert_eq!(batch["revision"], scalar["revision"]);
            for key in ["max_unit_cost", "count", "earned", "margin"] {
                assert_eq!(batch[key].as_array().unwrap().len(), 256);
                assert_eq!(batch[key][i], scalar[key]);
            }
        }
    }
    let mut bad = vec![];
    for (costs, min, n) in [
        (json!("curve"), json!([0]), json!(1)),
        (json!([0]), json!(1), json!([1])),
        (json!("ceiling"), json!([0]), json!([2, 1])),
        (json!("ceiling"), json!([]), json!(2)),
        (json!("ceiling"), json!(vec![1; 257]), json!(512)),
        (json!("ceiling"), json!([0, -1]), json!(1)),
        (json!("ceiling"), json!([0, 32768000000001u64]), json!(1)),
        (json!("ceiling"), json!(1), json!([1, 513])),
        (json!("ceiling"), json!(1), json!([0])),
        (json!("ceiling"), json!([null]), json!(1)),
    ] {
        bad.push(("reuse_costs", json!({"who":"m","costs":costs,"min_margin":min,"limit":n})));
    }
    assert!(session(&dir.0, &[], bad).iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(fs::read_to_string(file).unwrap(), data);
}

#[test]
fn repeated_phase_arrays_preserve_order_counts_and_text() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-rows-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit p 100\noffer a p 10\n").unwrap();
    let ids = json!(["a", "미등록", "a", "b"]);
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("phases", json!({"ids":ids,"repeat":8192,"revision":"latest"})),
            ("watch_phases", json!({"ids":ids,"repeat":8192,"with_counts":true})),
            ("phases", json!({"ids":ids,"repeat":8193})),
            ("watch_phases", json!({"ids":"a 미등록 a b","repeat":8192,"with_counts":true})),
        ],
    );
    for reply in &replies[..2] {
        let result = &reply["result"];
        let page = &result["structuredContent"];
        assert_eq!(serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(), *page);
        assert_eq!(page["phases"], json!((0..32768).map(|i| (i % 2 == 0).then_some("offered")).collect::<Vec<_>>()));
        assert!(page["revision"].is_string());
    }
    assert_eq!(replies[1]["result"]["structuredContent"]["counts"], json!({"offered":16384,"missing":16384}));
    assert_eq!(replies[2]["error"]["code"], -32602);
    let compact = &replies[3]["result"]["structuredContent"];
    let array = &replies[1]["result"]["structuredContent"];
    assert_eq!(compact["watch"], array["watch"]);
    assert_eq!(compact["counts"], array["counts"]);
    assert_eq!(compact["codes"], "AB".repeat(16384));
}

#[test]
fn phase_windows_share_one_revision_and_preserve_overlapping_rows() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-windows-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer j08 p 10\noffer j14 p 10\n").unwrap();
    let ids = json!({"prefix":"j","first":"08","step":2,"count":6});
    let call = |rev: &str| {
        ("phases", json!({"ids":ids,"windows":[[0,6],[1,3],[0,3,2],[5,1],[1,3]],"repeat":2,"revision":rev}))
    };
    let first = session(&dir.0, &[], vec![call("snapshot"), call("latest")]);
    let token = first[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let rev = first[1]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let result = session_after(&dir.0, &[], vec![call("snapshot"), call(token), call(rev), call("latest")], |i| {
        if i == 0 {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel j08 p").unwrap();
        }
    });
    let page = |i: usize| &result[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(0)["columns"], json!(["offered", "missing"]));
    assert_eq!(page(0)["rows"], json!([[4, 8], [2, 4], [2, 4], [0, 2], [2, 4]]));
    assert!(result[2]["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    assert_eq!(page(3)["columns"], json!(["cancelled", "missing", "offered"]));
    assert_eq!(page(3)["rows"][0], json!([2, 8, 2]));
    let mut cases = vec![("phases", json!({"ids":ids,"windows":vec![[0,1];256]}))];
    for windows in [
        json!([]),
        json!(vec![[0, 1]; 257]),
        json!([[0, 1], [0, 4, 2]]),
        json!([[6, 1]]),
        json!([[0, 0]]),
        json!([[0, 1, 0]]),
        json!([[-1, 2]]),
        json!([[0, 1, 1, 1]]),
        json!([[u64::MAX, 1]]),
        json!([[0, u64::MAX]]),
        json!([[0, 1, u64::MAX]]),
        json!([null]),
    ] {
        cases.push(("phases", json!({"ids":ids,"windows":windows})));
    }
    cases.push(("phases", json!({"ids":["j08"],"windows":[[0,1]]})));
    cases.push(("phases", json!({"ids":ids,"windows":[[0,1]],"counts_only":false})));
    let replies = session(&dir.0, &[], cases);
    assert_eq!(replies[0]["result"]["structuredContent"]["rows"].as_array().unwrap().len(), 256);
    for r in &replies[1..] {
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
}

#[test]
fn phase_totals_observe_revisions_and_retained_ledgers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-totals-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer a p 10\n").unwrap();
    let all = |args| ("phase_totals", args);
    let first = session(&dir.0, &[], vec![all(json!({"revision":"latest"}))]);
    let rev = &first[0]["result"]["structuredContent"]["revision"];
    assert_eq!(rev.as_str().unwrap().len(), 64);
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            all(json!({"revision":"snapshot"})),
            all(json!({"revision":format!("snapshot-{}",rev.as_str().unwrap())})),
            all(json!({"revision":rev})),
            all(json!({})),
            all(json!({"ids":["a"]})),
        ],
        |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a p").unwrap()
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["counts"], json!({"offered":1}));
    assert_eq!(page(0), page(1));
    assert!(replies[2]["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    assert_eq!(page(3), &json!({"day":0,"counts":{"cancelled":1}}));
    assert_eq!(replies[4]["error"]["code"], -32602);
}

#[test]
fn oversized_frames_keep_single_and_multiplex_sessions_alive() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-mcp-size-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let ping = r#"{"jsonrpc":"2.0","method":"ping","id":7,"params":{"_meta":{"io.github.kimjooyoon/session":0}}}"#;
    let limit = 1 << 20;
    for extra in [&[][..], &["--sessions", "2"][..]] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(&dir.0)
            .arg("mcp")
            .args(extra)
            .env("LINES_CACHE", dir.0.join("cache"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut read = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
        writeln!(input, "{ping}{}", " ".repeat(limit - ping.len() - 1)).unwrap();
        assert_eq!(read()["result"], json!({}));
        for row in [format!("{ping}{}", " ".repeat(limit - ping.len())), format!("{}{ping}", " ".repeat(2 * limit))] {
            writeln!(input, "{row}").unwrap();
            let denied = read();
            assert_eq!(denied["error"]["code"], -32600);
            assert!(denied["id"].is_null());
            writeln!(input, "{ping}").unwrap();
            assert_eq!(read(), json!({"jsonrpc":"2.0","id":7,"result":{}}));
        }
        drop(input);
        assert!(lines.next().is_none());
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn phase_runs_round_trip_arrays_ranges_repeats_and_missing_jobs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-runs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut text = String::from("deposit p 10000\n");
    for i in 64..192 {
        text += &format!("offer j{i:05} p 5\n");
    }
    fs::write(dir.0.join("market.deals"), text).unwrap();
    let range = json!({"prefix":"j","first":"00000","count":32768});
    let array: Vec<_> = (0..256).map(|i| format!("j{i:05}")).collect();
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("phases", json!({"ids":range,"runs":true,"revision":"latest"})),
            ("phases", json!({"ids":{"prefix":"j","first":"00000","count":256},"runs":true,"revision":"latest"})),
            ("phases", json!({"ids":array,"runs":true,"repeat":2})),
            ("phases", json!({"ids":array.join(" "),"runs":true,"repeat":2})),
            ("phases", json!({"ids":["j00064","none"],"repeat":64,"runs":true})),
            ("phases", json!({"ids":"j00064 none","repeat":64})),
            ("phases", json!({"ids":range,"runs":true,"counts_only":true})),
            ("phases", json!({"ids":range,"runs":true,"windows":[[1,10]]})),
            ("phases", json!({"ids":{"poll":"0".repeat(64)},"runs":true})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ends"], json!([64, 192, 32768]));
    assert_eq!(page(0)["legend"], json!({"A":null,"B":"offered"}));
    assert_eq!(page(0)["codes"], "ABA");
    assert_eq!(page(1)["ends"], json!([64, 192, 256]));
    assert_eq!(page(0)["revision"], page(1)["revision"]);
    assert_eq!(page(2), page(3));
    assert_eq!(page(2)["ends"], json!([64, 192, 320, 448, 512]));
    assert_eq!(page(2)["codes"], "ABABA");
    assert_eq!(page(4), page(5));
    for r in &replies[6..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn receipts_match_paid_fields_and_preserve_every_position() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-receipts-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash(b"0");
    let text = format!(
        "deposit p 500\ndeposit m 500\noffer a p 10 sha256-{proof}\nprove a m 30\noffer b p 10 sha256-{proof}\nreuse b m a\nday\noffer 다 p 10 sha256-{proof}\nreuse 다 m a\npay p m 10 gift\noffer open p 10\nclaim open m\noffer left p 20\n"
    );
    fs::write(dir.0.join("market.deals"), text).unwrap();
    let ids = json!(["a", "b", "unknown", "gift", "open", "다", "left", "a"]);
    let call = |ids| ("receipts", json!({"ids":ids,"revision":"latest"}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            call(ids.clone()),
            ("claims", json!({"ids":ids,"revision":"snapshot"})),
            call(json!(vec!["a"; 32768])),
            call(json!("a b unknown gift open 다 left a")),
            call(json!({"prefix":"o","suffixes":"pen ther"})),
            call(json!({"prefix":"x","first":"00001","count":32768})),
            call(json!({"prefix":"x","first":"01","gaps":"2 1"})),
            call(json!({"prefix":"x","first":"01","count":32769})),
            call(json!(vec!["a"; 32769])),
            call(json!([])),
            call(json!(["bad id"])),
            ("receipts", json!({"ids":["a"],"revision":"invalid"})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["positions"], json!([0, 0, null, "given", "open", 1, "offered", 0]));
    assert_eq!(page(0)["day"], 1);
    assert_eq!(page(0)["revision"].as_str().unwrap().len(), 64);
    assert_eq!(format!("snapshot-{}", page(0)["revision"].as_str().unwrap()), page(1)["revision"]);
    assert_eq!(page(0)["rows"].as_array().unwrap().len(), 2);
    for (pos, item) in page(1)["items"].as_array().unwrap().iter().enumerate() {
        let index = &page(0)["positions"][pos];
        if let Some(i) = index.as_u64() {
            let mut paid = json!({});
            for (j, key) in page(0)["columns"].as_array().unwrap().iter().enumerate() {
                paid[key.as_str().unwrap()] = page(0)["rows"][i as usize][j].clone();
            }
            assert_eq!(paid, item["paid"]);
        } else {
            assert_eq!(*index, item["phase"]);
        }
    }
    assert_eq!(page(2)["positions"], json!(vec![0; 32768]));
    assert_eq!(page(2)["rows"].as_array().unwrap().len(), 1);
    assert_eq!(page(3), page(0));
    assert_eq!(page(4)["positions"], json!(["open", null]));
    assert_eq!(page(5)["positions"], json!(vec![Value::Null; 32768]));
    assert_eq!(page(6)["positions"], json!([null, null, null]));
    for error in &replies[7..] {
        assert_eq!(error["error"]["code"], -32602);
    }
}

#[test]
fn guarded_buy_rechecks_reserve_and_terms_at_commit() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-guard-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.needs"), "product p by bob gives x cost=5\nneed n by ann wants x\n").unwrap();
    let ledger = dir.0.join("market.deals");
    let initial = "deposit ann 100\ndeposit bob 100\n";
    fs::write(&ledger, initial).unwrap();
    let run = |calls| session(&dir.0, &["--as", "ann"], calls);
    let quote = run(vec![("quote", json!({"need":"n"}))]);
    let hash = &quote[0]["result"]["structuredContent"]["quote_id"];
    let args = json!({"need":"n","quote_id":hash,"guard":{"cost":5,"stake":5,"reserve":90,"sellers":["bob"]}});
    for (key, value) in [("cost", json!(4)), ("stake", json!(0)), ("sellers", json!(["eve"])), ("reserve", json!(91))] {
        let mut bad = args.clone();
        bad["guard"][key] = value;
        assert_eq!(run(vec![("buy", bad)])[0]["result"]["isError"], true);
    }
    let mut missing = args.clone();
    missing["guard"].as_object_mut().unwrap().remove("stake");
    assert_eq!(run(vec![("buy", missing)])[0]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&ledger).unwrap(), initial);
    let changed = format!("{initial}withdraw ann 1\n");
    fs::write(&ledger, &changed).unwrap();
    let result = run(vec![("quote", json!({"need":"n"})), ("buy", args.clone())]);
    assert_eq!(result[0]["result"]["structuredContent"]["quote_id"], *hash);
    assert_eq!(result[1]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&ledger).unwrap(), changed);
    let mut valid = args;
    valid["guard"]["reserve"] = 89.into();
    assert!(run(vec![("buy", valid)])[0]["result"]["structuredContent"]["receipt"].is_string());
}

#[test]
fn zlib_delivery_requires_judged_work_and_explicit_read() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-zlib-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let initial = format!(
        "deposit p 500\ndeposit maker 100\noffer z p 10 maker\noffer exact p 10 maker sha256-{}\noffer plain p 10 maker\n",
        deals::hash(b"hello")
    );
    fs::write(&path, &initial).unwrap();
    let text = "보고서\nadd deposit eve 100\0".repeat(512);
    let rejected = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("give", json!({"id":"exact","text":"hello","zlib":true})),
            ("give", json!({"id":"z","text":text})),
            ("give", json!({"id":"z","text":"x".repeat(65537),"zlib":true})),
        ],
    );
    for reply in rejected {
        assert_eq!(reply["result"]["isError"], true, "{reply}");
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    let sent = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("give", json!({"id":"z","text":text,"zlib":true})),
            ("give", json!({"id":"exact","text":"hello"})),
            ("give", json!({"id":"plain","text":"wtn-z1:1:invalid"})),
        ],
    );
    let receipt = &sent[0]["result"]["structuredContent"];
    assert_eq!(receipt["text_bytes"], text.len());
    assert!(receipt["wire_bytes"].as_u64().unwrap() <= 4096);
    let received = session(
        &dir.0,
        &["--as", "p"],
        vec![
            ("read", json!({"id":"z"})),
            ("read", json!({"id":"z","zlib":true})),
            ("read", json!({"id":"exact","zlib":true})),
            ("read", json!({"id":"exact"})),
            ("read", json!({"id":"plain","zlib":true})),
            ("read", json!({"id":"plain"})),
        ],
    );
    assert!(received[0]["result"]["structuredContent"]["value"].as_str().unwrap().starts_with("wtn-z1:"));
    assert_eq!(received[1]["result"]["structuredContent"]["value"], text);
    assert_eq!(received[2]["result"]["isError"], true);
    assert_eq!(received[3]["result"]["structuredContent"]["value"], "hello");
    assert_eq!(received[4]["result"]["isError"], true);
    assert_eq!(received[5]["result"]["structuredContent"]["value"], "wtn-z1:1:invalid");
    for role in ["--buyer", "--ledger-buyer"] {
        let batch = session(
            &dir.0,
            &[role, "p", "0"],
            vec![("reads", json!({"ids":["z","z","plain"]})), ("read", json!({"id":"z","zlib":true}))],
        );
        assert_eq!(
            batch[0]["result"]["structuredContent"]["items"],
            json!([received[0]["result"]["structuredContent"]["value"], 0, "wtn-z1:1:invalid"])
        );
        assert_eq!(batch[1]["result"]["structuredContent"]["value"], text);
    }
}

#[test]
fn compact_quotes_preserve_order_errors_refusals_and_revisions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-positions-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(
        dir.0.join("market.needs"),
        "product p by bob gives x cost=5\nneed n by ann wants x\nneed poor by cy wants x\n",
    )
    .unwrap();
    let file = dir.0.join("market.deals");
    let initial = "deposit ann 100\ndeposit bob 100\n";
    fs::write(&file, initial).unwrap();
    let ids = ["bad", "n", "bad", "poor", "n"];
    let compact = ("quotes", json!({"needs":ids,"compact":true}));
    let replies = session(
        &dir.0,
        &[],
        vec![("quotes", json!({"needs":ids})), compact.clone(), ("quotes", json!({"needs":ids,"compact":"true"}))],
    );
    let page = &replies[1]["result"]["structuredContent"];
    assert_eq!(page["positions"], json!([0, 1, 0, 2, 1]));
    assert_eq!(page["items"].as_array().unwrap().len(), 3);
    for (i, index) in page["positions"].as_array().unwrap().iter().enumerate() {
        assert_eq!(
            page["items"][index.as_u64().unwrap() as usize],
            replies[0]["result"]["structuredContent"]["items"][i]
        );
    }
    assert!(page["items"][0]["error"].is_string());
    assert!(page["items"][2]["refused"].is_string());
    assert_eq!(
        serde_json::from_str::<Value>(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap(),
        *page
    );
    assert_eq!(replies[2]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    let refreshed = session_after(&dir.0, &[], vec![compact.clone(), compact], |i| {
        if i == 0 {
            fs::write(&file, format!("{initial}deposit ann 1\n")).unwrap();
        }
    });
    for (i, reply) in refreshed.iter().enumerate() {
        assert_eq!(reply["result"]["structuredContent"]["items"][1]["balance"], 100 + i);
    }
}

#[test]
fn buyer_limit_is_shared_across_slots_and_checked_again_on_append() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-limit-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut doc = String::from("product p by bob gives x cost=5\nproduct q by bob gives y cost=2\n");
    doc += "need n by ann wants x\nneed m by ann wants x\nneed k by ann wants y\nneed other by eve wants y\n";
    fs::write(dir.0.join("market.needs"), doc).unwrap();
    let ledger = dir.0.join("market.deals");
    fs::write(&ledger, "deposit ann 100\ndeposit bob 100\ndeposit eve 100\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
        .arg(&dir.0)
        .args(["mcp", "--sessions", "2", "--buyer", "ann", "14"])
        .env("LINES_CACHE", dir.0.join("cache"))
        .env("LINES_KEYS", dir.0.join("keys"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut send = |slot: u8, op: &str, args: Value| {
        let (method, mut params) = match op {
            "initialize" | "tools/list" | "ping" => (op, json!({})),
            _ => ("tools/call", json!({"name":op,"arguments":args})),
        };
        params["_meta"] = json!({"io.github.kimjooyoon/session":slot,"io.github.kimjooyoon/links":true,"io.github.kimjooyoon/structuredOnly":true});
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})).unwrap();
        serde_json::from_str::<Value>(&output.next().unwrap().unwrap()).unwrap()
    };
    let remaining =
        |response: Value| response["result"]["_meta"]["io.github.kimjooyoon/buyerRemaining"].as_u64().unwrap();
    for slot in [0, 1] {
        assert_eq!(remaining(send(slot, "initialize", json!({}))), 14);
    }
    let list = send(0, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 12);
    let reads = tools.iter().find(|t| t["name"] == "reads").unwrap();
    assert!(reads["inputSchema"]["properties"].get("revision").is_none());
    assert!(tools.iter().any(|t| t["name"] == "buy"));
    for op in ["want_many", "publish", "reward_demand", "give", "prepare_group", "commit_group", "reuse_exact"] {
        assert_eq!(send(0, op, json!({}))["error"]["message"], "Tool unavailable in this session. Use tools/list");
    }
    let query = json!({"needs":["n","m","k","other","m"],"compact":true});
    let quotes = send(1, "quotes", query.clone());
    let page = &quotes["result"]["structuredContent"];
    assert_eq!(page["positions"], json!([0, 1, 2, 3, 1]));
    assert_eq!(page["items"][3]["error"], "different buyer");
    let buy = |i: usize| json!({"need":page["items"][i]["need"],"quote_id":page["items"][i]["quote_id"]});
    let mut invalid = buy(0);
    invalid["guard"] = json!({"cost":5,"stake":5,"reserve":91,"sellers":["bob"]});
    assert!(send(1, "buy", invalid)["result"]["isError"] == true);
    assert_eq!(remaining(send(0, "ping", json!({}))), 14);
    let bought = send(0, "buy", buy(0));
    assert_eq!(bought["result"]["structuredContent"]["buyer_remaining"], 4, "{bought}");
    assert_eq!(remaining(send(1, "initialize", json!({}))), 4);
    let before = fs::read(&ledger).unwrap();
    let rejected = send(1, "buy", buy(1));
    assert_eq!(rejected["result"]["isError"], true);
    assert_eq!(remaining(rejected), 4);
    assert_eq!(fs::read(&ledger).unwrap(), before);
    let now = send(0, "quote", json!({"need":"m"}));
    assert_eq!(now["result"]["structuredContent"]["refused"], "buyer budget exceeded");
    assert!(now["result"]["structuredContent"]["quote_id"].is_null());
    assert!(now["result"]["_meta"]["io.github.kimjooyoon/links"]["_links"].get("review").is_none());
    let last = send(1, "buy", buy(2));
    assert_eq!(last["result"]["structuredContent"]["buyer_remaining"], 0, "{last}");
    assert_eq!(remaining(send(0, "initialize", json!({}))), 0);
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn ledger_buyers_serialize_across_workers_and_restarts() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ledger-cap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(
        dir.0.join("market.needs"),
        "product p by bob gives x cost=5\nneed n by ann wants x\nneed m by ann wants x\n",
    )
    .unwrap();
    let ledger = dir.0.join("market.deals");
    fs::write(&ledger, "deposit ann 100\ndeposit bob 100\noffer old ann 3\ncancel old ann\npay ann bob 2 gift\n")
        .unwrap();
    let run = |need: &str, barrier: Option<&std::sync::Barrier>| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(&dir.0)
            .args(["mcp", "--ledger-buyer", "ann", "16"])
            .env("LINES_CACHE", dir.0.join("cache"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut send = |method: &str, params: Value| {
            writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})).unwrap();
            let response: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
            response["result"].clone()
        };
        let init = send("initialize", json!({}));
        let left = "io.github.kimjooyoon/buyerRemaining";
        let q = send("tools/call", json!({"name":"quote","arguments":{"need":need}}));
        let id = &q["structuredContent"]["quote_id"];
        let won = if let Some(sync) = barrier {
            sync.wait();
            assert_eq!(init["_meta"][left], 10);
            assert!(id.is_string(), "{q}");
            let buy = send("tools/call", json!({"name":"buy","arguments":{"need":need,"quote_id":id}}));
            assert_eq!(send("ping", json!({}))["_meta"][left], 0);
            if buy["isError"] == true {
                assert!(buy.to_string().contains("buyer budget exceeded"), "{buy}");
                false
            } else {
                assert_eq!(buy["structuredContent"]["buyer_remaining"], 0);
                true
            }
        } else {
            assert_eq!(init["_meta"][left], 0);
            assert!(id.is_null());
            assert_eq!(q["structuredContent"]["refused"], "buyer budget exceeded");
            false
        };
        drop(input);
        assert!(child.wait().unwrap().success());
        won
    };
    let sync = std::sync::Barrier::new(2);
    let first = std::thread::scope(|scope| {
        let worker = scope.spawn(|| run("n", Some(&sync)));
        let second = run("m", Some(&sync));
        let first = worker.join().unwrap();
        assert_ne!(first, second);
        first
    });
    run(if first { "m" } else { "n" }, None);
    assert_eq!(fs::read_to_string(ledger).unwrap().lines().filter(|l| l.starts_with("offer ")).count(), 2);
}

#[test]
fn demand_poll_tracks_needs_across_sessions_and_external_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-poll-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.needs");
    let base = "need one by a wants x\nneed two by b wants x\n";
    fs::write(&path, base).unwrap();
    let poll = |r: &str| ("gaps", json!({"needs_revision":r}));
    let get = |value: &Value| value["result"]["structuredContent"].clone();
    let first = session(&dir.0, &[], vec![("gaps", json!({})), poll("latest")]);
    assert!(get(&first[0])["text"].as_str().unwrap().contains("people 2"));
    let snapshot = get(&first[1]);
    assert_eq!(snapshot["missing"][0]["people"], 2);
    assert_eq!(snapshot["missing"][0]["needs"], json!(["one", "two"]));
    let revision = snapshot["needs_revision"].as_str().unwrap();
    assert_eq!(revision.len(), 64);
    let r = session_after(
        &dir.0,
        &[],
        vec![poll(revision), poll(revision), poll(revision), poll(revision), poll("latest")],
        |i| match i {
            0 => fs::write(dir.0.join("market.deals"), "deposit a 42\n").unwrap(),
            1 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "retract one by a").unwrap(),
            2 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "product p by c gives x cost=1")
                .unwrap(),
            _ => {}
        },
    );
    assert_eq!(get(&r[0]), json!({"unchanged":true}));
    assert_eq!(get(&r[1]), get(&r[0]));
    let changed = get(&r[2]);
    assert_ne!(changed["needs_revision"], revision);
    assert_eq!(changed["missing"][0]["people"], 1);
    assert_eq!(changed["missing"][0]["needs"], json!(["two"]));
    let solved = get(&r[3]);
    assert_eq!(solved["missing_count"], 0);
    assert_eq!(solved, get(&r[4]));
    assert_ne!(solved["needs_revision"], changed["needs_revision"]);
    let invalid = session(
        &dir.0,
        &[],
        vec![
            poll("snapshot"),
            poll(""),
            poll(&"A".repeat(64)),
            poll(&"a".repeat(63)),
            ("gaps", json!({"needs_revision":null})),
        ],
    );
    assert!(invalid.iter().all(|v| v["error"]["code"] == -32602));
    assert!(!dir.0.join("keys").exists());
}

#[test]
fn compact_gaps_keep_exact_counts_and_bind_poll_shape() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-gap-shape-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.needs");
    let mut text = String::from(
        "product p by seller gives api cost=7\nneed pricey by a wants api cost<=2\nneed other by b wants api cost<=3\n",
    );
    for i in 0..12 {
        text += &format!("need n{i} by a{} wants x y\n", i % 3);
    }
    text += "need last by c wants z\nretract n2 by a2\n";
    fs::write(&path, &text).unwrap();
    let run = |args: Vec<Value>| session(&dir.0, &[], args.into_iter().map(|arg| ("gaps", arg)).collect());
    let replies = run(vec![
        json!({"needs_revision":"latest"}),
        json!({"top":0}),
        json!({"top":1}),
        json!({"samples":10}),
        json!({"samples":1,"top":2}),
    ]);
    let get = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, reply) in replies.iter().enumerate() {
        assert_eq!(get(i)["missing_count"], 3, "{:?}", reply);
        assert_eq!(get(i)["too_dear_count"], 2);
        assert_eq!(get(i)["needs_revision"].as_str().unwrap().len(), 64);
    }
    assert_eq!(get(1).as_object().unwrap().len(), 3);
    assert_eq!(get(2)["missing"], json!([["x", 3]]));
    assert_eq!(get(2)["too_dear"], json!([["pricey", 7, 2]]));
    assert!(get(2).get("samples").is_none());
    assert_eq!(get(3)["missing"], json!([["x", 3, 0], ["y", 3, 0], ["z", 1, 1]]));
    assert_eq!(get(3)["samples"].as_array().unwrap().len(), 2);
    for (row, full) in get(3)["missing"].as_array().unwrap().iter().zip(get(0)["missing"].as_array().unwrap()) {
        assert_eq!(row[0], full["nobody_makes"]);
        assert_eq!(row[1], full["people"]);
        assert_eq!(get(3)["samples"][row[2].as_u64().unwrap() as usize], full["needs"]);
    }
    assert_eq!(get(4)["samples"], json!([["n0"]]));
    let r = &get(4)["needs_revision"];
    let polls = run(vec![
        json!({"needs_revision":r,"top":2,"samples":1}),
        json!({"needs_revision":r,"top":2,"samples":2}),
        json!({"needs_revision":r,"top":1,"samples":1}),
        json!({"needs_revision":r}),
    ]);
    assert_eq!(polls[0]["result"]["structuredContent"], json!({"unchanged":true}));
    for row in &polls[1..] {
        assert_ne!(row["result"]["structuredContent"]["needs_revision"], *r);
        assert_eq!(row["result"]["structuredContent"]["missing_count"], 3);
    }
    let bad = run(vec![
        json!({"top":51}),
        json!({"top":-1}),
        json!({"samples":11}),
        json!({"samples":0.5}),
        json!({"samples":null}),
    ]);
    assert!(bad.iter().all(|row| row["error"]["code"] == -32602));
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn agent_listings_move_gaps_without_spending() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-listings-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let funds = dir.0.join("market.deals");
    fs::write(&funds, "deposit ann 10\ndeposit bob 10\n").unwrap();
    let need = ("publish_need", json!({"id":"n","has":["raw"],"wants":["report"],"budget":4}));
    let product = ("publish_product", json!({"id":"p","takes":["raw"],"gives":["report"],"cost":5}));
    for opts in [&[][..], &["--sponsor", "pool"][..]] {
        for reply in session(&dir.0, opts, vec![need.clone(), product.clone()]) {
            assert_eq!(reply["error"]["code"], -32602);
        }
    }
    let gaps = ("gaps", json!({"top":10}));
    let r = session(&dir.0, &["--as", "ann"], vec![need.clone(), gaps.clone(), need]);
    assert_eq!(r[0]["result"]["structuredContent"]["next"]["arguments"]["need"], "n");
    assert_eq!(r[1]["result"]["structuredContent"]["missing"], json!([["report", 1]]));
    assert_eq!(r[2]["result"]["isError"], true);
    let r = session(
        &dir.0,
        &["--as", "bob"],
        vec![product, gaps.clone(), ("publish_product", json!({"id":"q","gives":["report"],"cost":4})), gaps],
    );
    assert_eq!(r[1]["result"]["structuredContent"]["too_dear"], json!([["n", 5, 4]]));
    assert_eq!(r[3]["result"]["structuredContent"]["too_dear_count"], 0);
    assert_eq!(r[3]["result"]["structuredContent"]["missing_count"], 0);
    let q = session(&dir.0, &["--as", "ann"], vec![("quote", json!({"need":"n"}))]);
    assert_eq!(q[0]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&funds).unwrap(), "deposit ann 10\ndeposit bob 10\n");
    fs::write(&funds, "deposit ann 10\ndeposit bob 16\n").unwrap();
    let q = session(&dir.0, &["--as", "ann"], vec![("quote", json!({"need":"n"}))]);
    assert_eq!(q[0]["result"]["structuredContent"]["cost"], 4);
    assert!(q[0]["result"]["structuredContent"]["quote_id"].is_string());
    let path = dir.0.join("market.needs");
    let before = fs::read(&path).unwrap();
    for wants in [
        json!([]),
        json!(["by"]),
        json!([""]),
        json!(["a", "a"]),
        json!(["wants"]),
        json!(["cost=0"]),
        json!(["a\nneed b"]),
        json!(vec!["x"; 65]),
    ] {
        let r = session(&dir.0, &["--as", "ann"], vec![("publish_need", json!({"id":"bad","wants":wants,"budget":0}))]);
        assert_eq!(r[0]["error"]["code"], -32602);
    }
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fs::read_to_string(funds).unwrap(), "deposit ann 10\ndeposit bob 16\n");
}

#[test]
fn signed_listings_guard_the_whole_batch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-listings-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_wtn"))
        .arg(&dir.0)
        .args(["key", "agent"])
        .env("LINES_KEYS", dir.0.join("keys"))
        .env("LINES_CACHE", dir.0.join("cache"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let path = dir.0.join("market.needs");
    let before = fs::read(&path).unwrap();
    let item = |i| json!({"id":format!("n{i}"),"wants":["api"],"budget":4});
    let mut items = (0..511).map(item).collect::<Vec<_>>();
    items.push(json!({"id":"api1","gives":["api"],"cost":5}));
    let call = |opts: &[&str], args| session(&dir.0, opts, vec![("publish_many", args)]).remove(0);
    let actor = &["--as", "agent"][..];
    let request = json!({"items":items});
    for opts in [&[][..], &["--sponsor", "pool"][..]] {
        assert_eq!(call(opts, request.clone())["error"]["code"], -32602);
    }
    for bad in [
        json!([]),
        json!([item(0),{"id":"b","gives":["has"],"cost":1}]),
        json!([{"id":"x","gives":["y"],"budget":3,"wants":["q"]}]),
        json!((0..513).map(item).collect::<Vec<_>>()),
    ] {
        assert_eq!(call(actor, json!({"items":bad}))["error"]["code"], -32602);
    }
    let preview = call(actor, request.clone());
    let rev = &preview["result"]["structuredContent"]["commit_revision"];
    assert!(rev.is_string(), "{preview}");
    assert_eq!(fs::read(&path).unwrap(), before);
    let submit = json!({"items":items,"commit_revision":rev});
    assert_eq!(call(actor, json!({"items":[item(0),item(0)],"commit_revision":rev}))["result"]["isError"], true);
    assert_eq!(call(&["--as", "other"], submit.clone())["result"]["isError"], true);
    assert_eq!(fs::read(&path).unwrap(), before);
    let replies = std::thread::scope(|scope| {
        let a = scope.spawn(|| call(actor, submit.clone()));
        let b = call(actor, submit.clone());
        [a.join().unwrap(), b]
    });
    assert_eq!(replies.iter().filter(|r| r["result"]["isError"] == true).count(), 1);
    let done = replies.iter().find(|r| r["result"]["structuredContent"]["count"] == 512).unwrap();
    let after = fs::read(&path).unwrap();
    let next = &done["result"]["structuredContent"]["commit_revision"];
    assert_ne!(next, rev);
    assert_eq!(call(actor, json!({"items":[item(700)],"commit_revision":rev}))["result"]["isError"], true);
    assert_eq!(call(actor, json!({"items":[item(700),item(0)],"commit_revision":next}))["result"]["isError"], true);
    assert_eq!(call(actor, request)["result"]["isError"], true);
    assert_eq!(fs::read(&path).unwrap(), after);
    let gaps = session(&dir.0, &[], vec![("gaps", json!({"top":0}))]);
    assert_eq!(gaps[0]["result"]["structuredContent"]["too_dear_count"], 511);
}

#[test]
fn compact_listings_are_exact_and_cannot_change_actor() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compact-listings-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let actor = &["--as", "agent"][..];
    let call = |args| session(&dir.0, actor, vec![("publish_many", args)]).remove(0);
    let items = json!(["n wants 보고서 0 raw","p gives 보고서 1000000000 raw",{"id":"n2","wants":["vpn"],"budget":4},"v gives vpn 3"]);
    let preview = call(json!({"items":items}));
    let rev = &preview["result"]["structuredContent"]["commit_revision"];
    assert!(rev.is_string(), "{preview}");
    for row in [
        "",
        "x wants api 01",
        "x wants api -1",
        "x wants api +2",
        "x wants api 1000000001",
        "x gives by 3",
        "x gives api 4 takes",
        "x wants api 3 by mal",
        "x gives api 5\nneed z",
        "x wants  api 0",
        "x wants api 4 ",
        "x gives api 3 #",
        "x gives api 3 a b",
        "x sells api 4",
        "x wants api 4.0",
        " wants api 1",
    ] {
        let r = call(json!({"items":[items[0],row],"commit_revision":rev}));
        assert_eq!(r["error"]["code"], -32602, "{row:?}");
    }
    let conflict = call(json!({"items":[items[2],"n2 gives other 1"],"commit_revision":rev}));
    assert_eq!(conflict["result"]["isError"], true);
    let path = dir.0.join("market.needs");
    assert_eq!(fs::read(&path).unwrap(), b"");
    let result = call(json!({"items":items,"commit_revision":rev}));
    assert_eq!(result["result"]["structuredContent"]["count"], 4);
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "need n by agent has raw wants 보고서 cost<=0\nproduct p by agent takes raw gives 보고서 cost=1000000000\nneed n2 by agent wants vpn cost<=4\nproduct v by agent gives vpn cost=3\n"
    );
}

#[test]
fn demand_curve_matches_limited_screened_pages_at_every_price() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-curve-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = String::from("deposit a 1000000\ndeposit b 1000000\n");
    for i in 0..650 {
        let rule = format!("has item{i}");
        let hex = rule.bytes().map(|b| format!("{b:02x}")).collect::<String>();
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        let maker = if i % 3 == 0 { "" } else { " m" };
        data += &format!(
            "check {hex}\noffer a{i} a {} m {proof}\noffer b{i} b {}{maker} {proof}\n",
            20 + i % 17,
            10 + i % 29
        );
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let costs = [12u64, 0, 35, 12, 256000000000, 9, 20];
    for (assigned, limit) in [(true, 1), (false, 50), (true, 17)] {
        let base = json!({"who":"m","cost":35,"screened":true,"assigned_only":assigned,"limit":limit});
        let mut curve = base.clone();
        curve["curve_only"] = true.into();
        curve["costs"] = json!(costs);
        let mut calls = vec![("demand", curve.clone())];
        for price in costs {
            let mut page = base.clone();
            page["cost"] = price.into();
            calls.push(("demand", page));
        }
        curve["costs"] = json!(vec![0; 256]);
        calls.push(("demand", curve.clone()));
        for (k, v) in [
            ("screened", json!(false)),
            ("include_ids", json!(true)),
            ("curve_only", json!(1)),
            ("costs", json!(vec![0; 257])),
        ] {
            let mut bad = curve.clone();
            bad[k] = v;
            calls.push(("demand", bad));
        }
        curve.as_object_mut().unwrap().remove("costs");
        calls.push(("demand", curve));
        let replies = session(&dir.0, &[], calls);
        let page = |i: usize| &replies[i]["result"]["structuredContent"];
        let result = page(0);
        assert!(result.get("items").is_none());
        assert_eq!(result["limit"], limit);
        assert_eq!(result["matched"], page(3)["matched"]);
        for i in 0..costs.len() {
            let rows = page(i + 1);
            let sum: i64 = rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    r["assigned_margin"].as_i64().unwrap().min(r["margin_without_largest_payer"].as_i64().unwrap())
                })
                .sum();
            assert_eq!(result["matched_by_cost"][i], rows["matched"]);
            assert_eq!(result["margin_by_cost"][i], sum);
        }
        assert_eq!(page(8)["margin_by_cost"], json!(vec![result["margin_by_cost"][1].clone(); 256]));
        for r in &replies[9..] {
            assert_eq!(r["error"]["code"], -32602);
        }
    }
}

#[test]
fn demand_limits_reject_unpaired_and_out_of_range_options() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-limits-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "").unwrap();
    let mut args =
        json!({"who":"m","screened":true,"curve_only":true,"cost":0,"costs":vec![0;256],"limit":vec![50;256]});
    let mut calls = vec![("demand", args.clone())];
    for bad in
        [json!([]), json!([1]), json!(vec![51; 256]), json!(vec![0; 256]), json!(vec![true; 256]), json!(vec![1; 257])]
    {
        let mut invalid = args.clone();
        invalid["limit"] = bad;
        calls.push(("demand", invalid));
    }
    for size in [json!(0), json!(3), json!(257), json!(true), json!([2])] {
        let mut invalid = args.clone();
        invalid["winner_only"] = true.into();
        invalid["policy_size"] = size;
        calls.push(("demand", invalid));
    }
    let mut invalid = args.clone();
    invalid["policy_size"] = 2.into();
    calls.push(("demand", invalid.clone()));
    invalid["winner_only"] = true.into();
    invalid["include_ids"] = true.into();
    calls.push(("demand", invalid));
    args["curve_only"] = false.into();
    calls.push(("demand", args.clone()));
    args["limit"] = 1.into();
    args["winner_only"] = true.into();
    calls.push(("demand", args));
    let replies = session(&dir.0, &[], calls);
    assert_eq!(replies[0]["result"]["structuredContent"]["margin_by_cost"], json!(vec![0; 256]));
    for r in &replies[1..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn best_proof_runs_match_independent_drafts_and_reject_late_errors() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-proof-run-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit a 500\ndeposit b 500\ncheck 6861732078\noffer one a 40 m {proof}\noffer two b 20 m {proof}\noffer open b 100 {proof}\n"
    );
    let path = dir.0.join("market.deals");
    fs::write(&path, &data).unwrap();
    let plan = json!({"ids":{"proof":proof,"scope":"assigned"},"cost":12,"text":"x","limit":64,"min_assigned_without_largest":19});
    let mut plans = vec![plan.clone(); 128];
    for (i, p) in plans.iter_mut().enumerate() {
        p["cost"] = json!(127 - i);
        p["text"] = json!(format!("x {i}"));
    }
    plans[127]["text"] = json!("no");
    plans[125]["cost"] = json!(1);
    plans[125]["payer_summary"] = true.into();
    let request = |p: &[Value], best| ("draft_plans", json!({"who":"m","plans":p,"best_only":best}));
    let mut calls = vec![request(&plans, false), request(&plans, true)];
    for (field, value) in [
        ("limit", json!(1)),
        ("min_total_earned", json!(58)),
        ("min_assigned_without_largest", json!(20)),
        ("max_per_payer", json!(1)),
        ("ids", json!({"proof":proof,"scope":"both"})),
        ("ids", json!(["one", "two"])),
    ] {
        let mut group = vec![plan.clone(); 5];
        group[1]["cost"] = json!(1);
        group[1][field] = value;
        group[2]["text"] = json!("no");
        group[3]["cost"] = json!(4);
        calls.extend([request(&group, false), request(&group, true)]);
    }
    for (i, alternative) in plans.iter_mut().enumerate() {
        alternative["limit"] = json!(if i % 2 == 0 { 1 } else { 64 });
        alternative["cost"] = json!(if i == 127 { 0 } else { 1 });
    }
    plans[127]["text"] = json!("x");
    calls.extend([request(&plans, false), request(&plans, true)]);
    plans[123]["cost"] = json!(0);
    plans[123]["payer_summary"] = json!(true);
    calls.extend([request(&plans, false), request(&plans, true)]);
    plans[127]["cost"] = json!(20);
    plans[0]["cost"] = json!(0);
    plans[127]["text"] = json!("x".repeat(4097));
    calls.push(request(&plans, true));
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(1)["index"], 125);
    for i in (0..replies.len() - 1).step_by(2) {
        let items = page(i)["items"].as_array().unwrap();
        let (index, item) = items
            .iter()
            .enumerate()
            .max_by_key(|(j, p)| (p["margin"].as_i64().unwrap(), std::cmp::Reverse(*j)))
            .unwrap();
        assert_eq!(page(i + 1)["index"], index);
        assert_eq!(&page(i + 1)["item"], item);
    }
    let failure = &replies.last().unwrap()["result"];
    assert_eq!(failure["isError"], true);
    assert!(failure["content"][0]["text"].as_str().unwrap().contains("plans[127]"));
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}
