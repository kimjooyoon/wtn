#[path = "mcp/activity.rs"]
mod activity;
#[path = "mcp/buyer.rs"]
mod buyer;
#[path = "mcp/delivery.rs"]
mod delivery;
#[path = "mcp/delivery_pages.rs"]
mod delivery_pages;
#[path = "mcp/demand.rs"]
mod demand;
#[path = "mcp/demand_refresh.rs"]
mod demand_refresh;
#[path = "mcp/draft_payers.rs"]
mod draft_payers;
#[path = "mcp/draft_refill.rs"]
mod draft_refill;
#[path = "mcp/earnings.rs"]
mod earnings;
#[path = "mcp/earnings_batches.rs"]
mod earnings_batches;
#[path = "mcp/exact.rs"]
mod exact;
#[path = "mcp/exact_arrivals.rs"]
mod exact_arrivals;
#[path = "mcp/exact_orders.rs"]
mod exact_orders;
#[path = "mcp/exact_policy.rs"]
mod exact_policy;
#[path = "mcp/gaps.rs"]
mod gaps;
#[path = "mcp/job_ids.rs"]
mod job_ids;
#[path = "mcp/listings.rs"]
mod listings;
#[path = "mcp/matching.rs"]
mod matching;
#[path = "mcp/offers.rs"]
mod offers;
#[path = "mcp/phase_changes.rs"]
mod phase_changes;
#[path = "mcp/phases.rs"]
mod phases;
#[path = "mcp/plans.rs"]
mod plans;
#[path = "mcp/product_effect.rs"]
mod product_effect;
#[path = "mcp/product_roles.rs"]
mod product_roles;
#[path = "mcp/quotes.rs"]
mod quotes;
#[path = "mcp/receipts.rs"]
mod receipts;
#[path = "mcp/reuse.rs"]
mod reuse;
#[path = "mcp/reuse_costs.rs"]
mod reuse_costs;
#[path = "mcp/reward_path.rs"]
mod reward_path;
#[path = "mcp/shared_drafts.rs"]
mod shared_drafts;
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

#[path = "archive/artifact.rs"]
mod archive;

fn session(dir: &Path, options: &[&str], calls: Vec<(&str, Value)>) -> Vec<Value> {
    session_after(dir, options, calls, |_| {})
}

fn session_after(dir: &Path, options: &[&str], calls: Vec<(&str, Value)>, after: impl FnMut(usize)) -> Vec<Value> {
    run_session(env!("CARGO_BIN_EXE_wtn"), dir, options, calls, after)
}

fn historical_session(dir: &Path, options: &[&str], calls: Vec<(&str, Value)>) -> Vec<Value> {
    run_session(archive::artifact("archive_market"), dir, options, calls, |_| {})
}

fn run_session(
    exe: &str,
    dir: &Path,
    options: &[&str],
    calls: Vec<(&str, Value)>,
    mut after: impl FnMut(usize),
) -> Vec<Value> {
    let mut child = Command::new(exe)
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
    let (expected, plans) = match options.first() {
        None => (47, false),
        Some(&"--sponsor") => (51, false),
        Some(&"--buyer" | &"--ledger-buyer") => (12, false),
        _ => (67, true),
    };
    assert_eq!(tools.len(), expected);
    assert_eq!(tools.iter().filter(|tool| tool["name"] == "product_effect").count(), usize::from(plans));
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
