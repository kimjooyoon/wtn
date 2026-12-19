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
    assert_eq!(tools.len(), if options.is_empty() { 13 } else { 16 });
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
