use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Lines, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Market(PathBuf);

impl Market {
    fn new(name: &str, data: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wtn-demand-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("market.deals"), data).unwrap();
        Self(dir)
    }

    fn append(&self, lines: &str) {
        let path = self.0.join("market.deals");
        write!(fs::OpenOptions::new().append(true).open(path).unwrap(), "{lines}").unwrap();
    }

    fn ledger(&self) -> deals::Ledger {
        let mut ledger = deals::Ledger::default();
        for line in fs::read_to_string(self.0.join("market.deals")).unwrap().lines() {
            lines::Document::add(&mut ledger, 0, line).unwrap();
        }
        ledger
    }

    fn once(&self, name: &str, args: Value) -> Value {
        Agent::new(&self.0, &[]).ok(name, args)
    }
}

impl Drop for Market {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Agent {
    child: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
}

impl Agent {
    fn new(dir: &Path, options: &[&str]) -> Self {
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
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let input = child.stdin.take();
        let mut agent = Self { child, input, output };
        let slots = if options.first() == Some(&"--sessions") { options[1].parse().unwrap() } else { 1 };
        for slot in 0..slots {
            agent.send(
                slot,
                "initialize",
                json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}),
            );
            assert!(agent.reply()["result"].is_object());
        }
        agent
    }

    fn send(&mut self, slot: usize, method: &str, mut params: Value) {
        params["_meta"] = json!({"io.github.kimjooyoon/session":slot});
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})).unwrap();
    }

    fn reply(&mut self) -> Value {
        serde_json::from_str(&self.output.next().unwrap().unwrap()).unwrap()
    }

    fn on(&mut self, slot: usize, name: &str, args: Value) -> Value {
        self.send(slot, "tools/call", json!({"name":name,"arguments":args}));
        self.reply()
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.on(0, name, args)
    }

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let mut reply = self.call(name, args);
        assert!(reply["result"]["isError"].is_null() && reply["error"].is_null(), "{reply}");
        reply["result"]["structuredContent"].take()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn finish(mut self) -> (f64, f64) {
        drop(self.input.take());
        while self.output.next().is_some() {}
        let mut status = 0;
        let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
        let pid = self.child.id() as libc::pid_t;
        assert_eq!(unsafe { libc::wait4(pid, &mut status, 0, &mut usage) }, pid);
        assert_eq!(status, 0);
        let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        let unit = if cfg!(target_os = "macos") { 1024.0 } else { 1.0 };
        (usage.ru_maxrss as f64 / unit, (seconds(usage.ru_utime) + seconds(usage.ru_stime)) * 1000.0)
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        if self.input.take().is_some() {
            while self.output.next().is_some() {}
            let _ = self.child.wait();
        }
    }
}

fn proof(rule: &str) -> String {
    format!("check-{}", deals::hash(rule.as_bytes()))
}

fn check(rule: &str) -> String {
    format!("check {}\n", rule.bytes().map(|b| format!("{b:02x}")).collect::<String>())
}

fn text_of(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"].as_str().unwrap()
}

/// Walks every claim of the fixed ledger: no index, no history.
fn walked(ledger: &deals::Ledger, who: &str, cost: i64) -> BTreeMap<String, Value> {
    #[derive(Default)]
    struct Sums {
        gross: u64,
        fee: u64,
        earned: i64,
        assigned: [i64; 2],
        payers: BTreeMap<String, i64>,
    }
    let mut groups = BTreeMap::<String, Sums>::new();
    for c in ledger.claims().into_values() {
        let mine = c.by.is_empty() || c.by == who;
        if c.phase != deals::Phase::Offered || c.payer == who || !mine || ledger.rules(&c.proof).is_none() {
            continue;
        }
        let g = groups.entry(c.proof.to_string()).or_default();
        let (fee, paid) = c.reward.split_fee();
        g.gross += c.amount;
        g.fee += fee.sum();
        g.earned += paid.earned as i64;
        if !c.by.is_empty() {
            g.assigned[0] += 1;
            g.assigned[1] += paid.earned as i64;
        }
        *g.payers.entry(c.payer.to_string()).or_default() += paid.earned as i64;
    }
    let row = |g: &Sums| {
        json!({"gross":g.gross,"fee":g.fee,"earned":g.earned,"margin":g.earned-cost,"assigned":g.assigned[0],
            "assigned_margin":g.assigned[1]-cost,"payers":g.payers.len(),
            "paying_accounts":g.payers.values().filter(|&&v| v > 0).count(),
            "margin_without_largest_payer":g.earned-g.payers.values().max().unwrap()-cost})
    };
    groups.iter().map(|(proof, g)| (proof.clone(), row(g))).collect()
}

fn agrees(page: &Value, expected: &BTreeMap<String, Value>) {
    assert_eq!(page["groups"], expected.len());
    let mut order: Vec<_> = expected
        .iter()
        .map(|(p, g)| (-g["assigned_margin"].as_i64().unwrap(), -g["margin"].as_i64().unwrap(), p.as_str()))
        .collect();
    order.sort();
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), order.len().min(50));
    for (item, (.., proof)) in items.iter().zip(order) {
        assert_eq!(item["proof"], proof);
        for (key, value) in expected[proof].as_object().unwrap() {
            assert_eq!(&item[key], value, "{proof} {key}");
        }
    }
}

fn mixed(count: usize) -> String {
    let mut data = String::from("deposit m 100000\ngrant gift 30000\ndeposit gift 100\n");
    for p in 0..7 {
        data += &format!("deposit p{p} 1000000\n");
    }
    for g in 0..5 {
        data += &check(&format!("has g{g}"));
    }
    for i in 0..count {
        let payer = match i % 11 {
            9 => "m".into(),
            10 => "gift".into(),
            p => format!("p{}", p % 7),
        };
        let maker = if payer == "m" { "" } else { ["", "m ", "n "][i / 5 % 3] };
        data += &format!("offer j{i} {payer} {} {maker}{}\n", 2 + i * 13 % 97, proof(&format!("has g{}", i % 5)));
    }
    data
}

#[test]
fn demand_equals_a_walk_of_the_whole_ledger_around_every_page_size() {
    for count in [0, 1, 255, 256, 257, 513] {
        let market = Market::new(&format!("walk{count}"), &mixed(count));
        let ledger = market.ledger();
        for who in ["m", "n", "nobody"] {
            let page = market.once("demand", json!({"who":who,"cost":12,"limit":50}));
            agrees(&page, &walked(&ledger, who, 12));
        }
    }
}

#[test]
fn one_payer_on_three_pages_is_left_out_once_and_same_day_changes_count() {
    let rule = proof("has x");
    let mut data = check("has x") + "deposit big 100000\n";
    for i in 0..600 {
        let payer = if i % 200 < 60 { "big".into() } else { format!("s{}", i % 5) };
        data += &format!("deposit {payer} 100\noffer j{i} {payer} 20 {rule}\n");
    }
    let market = Market::new("pages", &data);
    let mut agent = Agent::new(&market.0, &[]);
    let page = agent.ok("demand", json!({"who":"m","cost":100}));
    assert_eq!(page["items"][0]["margin"], 600 * 19 - 100);
    assert_eq!(page["items"][0]["margin_without_largest_payer"], 420 * 19 - 100);
    let (mut cursor, mut shares) = (Value::Null, Vec::new());
    loop {
        let mut args = json!({"who":"m","cost":0});
        if cursor.is_string() {
            args["cursor"] = cursor;
        }
        let mut part = agent.ok("plan_work", args);
        shares.push(part["items"][0]["earned_by_payer"]["big"].as_i64().unwrap());
        cursor = part["next_cursor"].take();
        if cursor.is_null() {
            break;
        }
    }
    assert_eq!((shares.len(), shares.iter().sum::<i64>()), (3, 180 * 19));
    assert!(shares.iter().all(|&s| s > 0));
    for (change, orders) in [("cancel j0 big\n", 599), ("offer late big 20 rival PROOF\noffer new big 20 PROOF\n", 600)]
    {
        market.append(&change.replace("PROOF", &rule));
        let after = agent.ok("demand", json!({"who":"m","cost":100}));
        assert_eq!(after["day"], page["day"]);
        assert_eq!(after["items"][0]["margin"], orders * 19 - 100);
        assert_eq!(after["items"][0]["margin_without_largest_payer"], 420 * 19 - 100);
    }
}

#[test]
fn the_last_group_within_the_key_budget_is_ranked_and_the_next_one_refused() {
    // One key costs 256 + 16 + 1 bytes, and a part of the hashes has 1 MiB.
    let fits = (1 << 20) / 273;
    let mut rules = (0..).map(|n| format!("has x{n}")).filter(|r| matches!(proof(r).as_bytes()[6], b'0'..=b'3'));
    let mut data = String::from("deposit p 200000\n");
    for (i, rule) in rules.by_ref().take(fits).enumerate() {
        data += &format!("{}offer j{i} p 10 {}\n", check(&rule), proof(&rule));
    }
    let market = Market::new("budget", &data);
    let mut agent = Agent::new(&market.0, &[]);
    let ask = json!({"who":"m","cost":1,"limit":1});
    assert_eq!(agent.ok("demand", ask.clone())["groups"], fits);
    let last = rules.next().unwrap();
    market.append(&format!("{}offer over p 10 {}\n", check(&last), proof(&last)));
    let refused = agent.call("demand", ask.clone());
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(text_of(&refused), "Too many distinct demand keys. Page with plan_work.");
    assert_eq!(agent.ok("plan_work", json!({"who":"m","cost":1}))["scanned"], 256);
    market.append(&format!("cancel over p\noffer theirs p 10 rival {}\n", proof(&last)));
    assert_eq!(agent.ok("demand", ask)["groups"], fits, "another maker's order takes no key");
}

#[test]
fn cancels_payments_seasons_restarts_and_a_lost_cache_all_agree() {
    let market = Market::new("events", &mixed(513));
    let mut agent = Agent::new(&market.0, &[]);
    let ask = json!({"who":"m","cost":12,"limit":50});
    for change in
        ["", "cancel j0 p0\n", "prove j1 m 6731\n", "prove j2 n 6732\n", "day\n", "season\n", "offer x p1 50 m PROOF\n"]
    {
        market.append(&change.replace("PROOF", &proof("has g4")));
        let live = agent.ok("demand", ask.clone());
        agrees(&live, &walked(&market.ledger(), "m", 12));
        assert_eq!(live, market.once("demand", ask.clone()), "restart after {change}");
        fs::remove_dir_all(market.0.join("cache")).unwrap_or_default();
        assert_eq!(live, market.once("demand", ask.clone()), "rebuilt after {change}");
    }
}

#[test]
#[ignore = "a measurement"]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn the_memory_of_a_million_orders() {
    let mut data = String::from("deposit p0 1000000000\n");
    for p in 1..8 {
        data += &format!("deposit p{p} 1000000000\n");
    }
    let proofs: Vec<_> = (0..64).map(|g| format!("has g{g}")).map(|r| (check(&r), proof(&r))).collect();
    data.extend(proofs.iter().map(|p| p.0.as_str()));
    for i in 0..1_000_000 {
        data += &format!(
            "offer j{i} p{} {} {}{}\n",
            i * 7 % 8,
            10 + i % 89,
            ["m ", "n ", "", ""][i / 64 % 4],
            proofs[i % 64].1
        );
    }
    let market = Market::new("million", &data);
    drop(data);
    drop(Agent::new(&market.0, &[]).ok("ledger_head", json!({})));
    let ask = json!({"who":"m","cost":5});
    let run = |name: &str, demands: usize, changes: usize, tool: &str| {
        let mut agent = Agent::new(&market.0, &[]);
        agent.ok("ledger_head", json!({}));
        (0..demands).for_each(|_| _ = agent.ok("demand", ask.clone()));
        for i in 0..changes {
            market.append(&format!("offer {name}{i} p1 20 m {}\n", proofs[3].1));
            agent.ok(tool, if tool == "demand" { ask.clone() } else { json!({}) });
        }
        let (rss, cpu) = agent.finish();
        println!("measured demand.process.{name}.rss {rss:.0} KiB");
        println!("measured demand.process.{name}.cpu {cpu:.0} ms");
    };
    run("open", 0, 0, "");
    run("first", 1, 0, "");
    run("same", 1001, 0, "");
    run("change", 1, 100, "demand");
    run("head", 1, 100, "ledger_head");
}
