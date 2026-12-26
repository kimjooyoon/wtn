#[path = "mcp/activity.rs"]
mod activity;
#[path = "mcp/buyer.rs"]
mod buyer;
#[path = "mcp/delivery.rs"]
mod delivery;
#[path = "mcp/delivery_pages.rs"]
mod delivery_pages;
#[path = "mcp/earnings.rs"]
mod earnings;
#[path = "mcp/earnings_batches.rs"]
mod earnings_batches;
#[path = "mcp/gaps.rs"]
mod gaps;
#[path = "mcp/job_ids.rs"]
mod job_ids;
#[path = "mcp/listings.rs"]
mod listings;
#[path = "mcp/offers.rs"]
mod offers;
#[path = "mcp/phase_changes.rs"]
mod phase_changes;
#[path = "mcp/phases.rs"]
mod phases;
#[path = "mcp/quotes.rs"]
mod quotes;
#[path = "mcp/receipts.rs"]
mod receipts;
#[path = "mcp/reward_path.rs"]
mod reward_path;
#[path = "mcp/wanted_orders.rs"]
mod wanted_orders;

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
