use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[path = "archive/artifact.rs"]
mod archive;

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &Sandbox, exe: &str, args: &[&str], input: &str, success: bool) -> String {
    let mut child = Command::new(exe)
        .current_dir(&dir.0)
        .env("LINES_KEYS", dir.0.join("keys"))
        .env("LINES_CACHE", dir.0.join("cache"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(i32::from(!success)), "{args:?}: {out:?}");
    let said = String::from_utf8(if success { out.stdout } else { out.stderr }).unwrap().trim().to_string();
    if !success {
        let fault: lines::Value = said.parse().unwrap_or_else(|_| panic!("{args:?}: {said}"));
        assert!(fault["error"].is_string(), "{args:?}: {fault}");
    }
    said
}

// The one fact that `key`, `init` and `commit` answer.
fn fact(said: String, name: &str) -> String {
    let said: lines::Value = said.parse().unwrap();
    said[name].as_str().unwrap().to_string()
}

#[test]
fn validators_replay_two_blocks_and_refuse_conflicting_history() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-chain-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::create_dir(dir.0.join("market")).unwrap();
    let chain = |args: &[&str], input: &str| run(&dir, archive::artifact("archive_chain"), args, input, true);
    let reject = |args: &[&str], input: &str| run(&dir, archive::artifact("archive_chain"), args, input, false);
    let market = |args: &[&str]| run(&dir, archive::artifact("archive_market"), args, "", true);
    let nodes = ["a", "b", "c", "d"];
    assert!(reject(&["a", "nothing"], "").contains("genesis") || reject(&["a"], "").contains("no_command"));
    let keys = nodes.map(|node| fact(chain(&[node, "key"], ""), "key"));
    let [a, b, c, d] = keys.each_ref().map(String::as_str);
    let init = |node| chain(&[node, "init", "market", a, b, c, d], "");
    assert!(reject(&["a", "init", "market", a, b, c, c], "").contains("distinct_validators"));
    market(&["market", "key", "ann"]);
    market(&["market", "add", "deposit ann 100"]);
    market(&["market", "add", "need n by ann wants x"]);
    let genesis = nodes.map(init);
    assert!(genesis.iter().all(|id| id == &genesis[0]));
    let one = chain(&["a", "propose", "market"], "");
    reject(&["a", "vote"], &one.replace("deposit ann 100", "deposit ann 110"));
    let first = chain(&["a", "vote"], &one);
    assert_eq!(chain(&["a", "vote"], &first), first);
    let second = chain(&["b", "vote"], &first);
    assert!(reject(&["d", "commit"], &second).contains("two_thirds_missing"));
    let mut duplicate: lines::Value = second.parse().unwrap();
    let votes = duplicate["votes"].as_array_mut().unwrap();
    votes.push(votes[0].clone());
    assert!(reject(&["d", "commit"], &duplicate.to_string()).contains("duplicate"));
    market(&["market", "add", "deposit ann 8"]);
    let competing = chain(&["c", "propose", "market"], "");
    assert!(reject(&["a", "vote"], &competing).contains("voted_for_another_block"));
    let certified = chain(&["c", "vote"], &second);
    reject(&["d", "commit"], &certified.replace("deposit ann 100", "deposit ann 110"));
    for node in nodes {
        chain(&[node, "commit"], &certified);
    }
    assert!(reject(&["a", "commit"], &certified).contains("parent"));
    let two = chain(&["a", "propose", "market"], "");
    assert!(!two.contains("deposit ann 100"));
    let signed = nodes[..3].iter().fold(two, |block, node| chain(&[node, "vote"], &block));
    for node in &nodes[..3] {
        chain(&[node, "commit"], &signed);
    }
    let status = chain(&["a", "status"], "");
    let parsed: lines::Value = status.parse().unwrap();
    let expected = parsed["head"].as_str().unwrap();
    assert!(reject(&["d", "restore", "replica", expected], "").contains("other_head"));
    chain(&["d", "commit"], &chain(&["a", "export", "2"], ""));
    assert_eq!(status, chain(&["d", "restore", "replica", expected], ""));
    reject(&["d", "restore", "market"], "");
    for file in ["market.needs", "market.deals"] {
        assert_eq!(
            fs::read(dir.0.join("market").join(file)).unwrap(),
            fs::read(dir.0.join("replica").join(file)).unwrap()
        );
    }
    assert!(market(&["replica", "balance", "ann"]).contains(r#""has":108"#));
    assert!(reject(&["d", "propose", "market"], "").contains("empty"));
    market(&["market", "add", "need next by ann wants y"]);
    let three = chain(&["a", "propose", "market"], "");
    let signed = nodes[..3].iter().fold(three, |block, node| chain(&[node, "vote"], &block));
    chain(&["d", "commit"], &signed);
    let summary: lines::Value = chain(&["d", "supply", "ann"], "").parse().unwrap();
    assert_eq!(summary["height"], 3);
    assert_eq!(summary["first_block_available"]["earned"], 100);
    assert_eq!(summary["available"]["earned"], 108);
    fs::write(dir.0.join("d/1.block"), certified.replace("deposit ann 100", "deposit ann 110")).unwrap();
    reject(&["d", "status"], "");
    reject(&["d", "supply", "ann"], "");
    reject(&["d", "restore", "corrupt"], "");
    assert!(!dir.0.join("corrupt").exists());
}

#[test]
fn streamed_batches_answer_every_line_in_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::create_dir(dir.0.join("market")).unwrap();
    let batch = |input: &str, disconnect: bool| {
        let mut child = Command::new(archive::artifact("archive_market"))
            .current_dir(&dir.0)
            .env("LINES_KEYS", dir.0.join("keys"))
            .env("LINES_CACHE", dir.0.join("cache"))
            .args(["market", "batch", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        if disconnect {
            drop(child.stdout.take());
        }
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let setup = batch("add deposit ann 100\nwant doc ann 10 starts text\ngive doc bob \"text 한글\\n끝\"", false);
    assert!(!setup.contains("\"error\""), "{setup}");
    let input = format!("# skip\n{}nosuch\nbalance ann\nwait ann 0\n", "read doc\n".repeat(100));
    let streamed = batch(&input, false);
    assert_eq!(streamed.lines().count(), 103);
    assert_eq!(streamed.matches("한글\\n끝").count(), 100);
    assert!(streamed.ends_with("{\"error\":\"not_waited\"}\n"));
    batch(&format!("{}add deposit cy 123", "read doc\n".repeat(200)), true);
    assert!(batch("balance cy", false).contains("123"));
}

fn compact_supply_matches(dir: &Sandbox, page: &lines::Value) {
    let mut args = vec!["b", "supply-many", "--compact", page["head"].as_str().unwrap()];
    let rows = page["items"].as_array().unwrap();
    args.extend(rows.iter().map(|v| v["who"].as_str().unwrap()));
    let raw = run(dir, archive::artifact("archive_chain"), &args, "", true);
    let request = serde_json::to_string(&args[4..]).unwrap();
    assert_eq!(run(dir, archive::artifact("archive_chain"), &["b", "supply-stream", args[3]], &request, true), raw);
    let mut compact: lines::Value = raw.parse().unwrap();
    let obj = compact.as_object_mut().unwrap();
    assert_eq!(
        obj.remove("columns").unwrap(),
        lines::json!([
            "who",
            "first_free",
            "first_earned",
            "free",
            "earned",
            "paid_jobs",
            "gross_rewards",
            "last_paid_day"
        ])
    );
    let day = obj.remove("day").unwrap();
    let values = obj.remove("items").unwrap();
    assert_eq!(values.as_array().unwrap().len(), rows.len());
    for (row, v) in rows.iter().zip(values.as_array().unwrap()) {
        assert_eq!(row["usage"]["day"], day);
        assert_eq!(row["usage"]["payer"], row["who"]);
        assert_eq!(
            *v,
            lines::json!([
                row["who"],
                row["first_block_available"]["free"],
                row["first_block_available"]["earned"],
                row["available"]["free"],
                row["available"]["earned"],
                row["usage"]["paid_jobs"],
                row["usage"]["gross_rewards"],
                row["usage"]["last_paid_day"]
            ])
        );
    }
    compact["items"] = page["items"].clone();
    assert_eq!(&compact, page);
}

#[test]
fn fixed_allocation_pins_owners_and_rejects_reissuance_after_expiry() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-fixed-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::create_dir(dir.0.join("market")).unwrap();
    let chain = |args: &[&str], input: &str| run(&dir, archive::artifact("archive_chain"), args, input, true);
    let reject = |args: &[&str], input: &str| run(&dir, archive::artifact("archive_chain"), args, input, false);
    let market = |args: &[&str]| run(&dir, archive::artifact("archive_market"), args, "", true);
    let nodes = ["a", "b", "c"];
    let keys = nodes.map(|n| fact(chain(&[n, "key"], ""), "key"));
    let [a, b, c] = keys.each_ref().map(String::as_str);
    market(&["market", "key", "ann"]);
    assert!(reject(&["a", "init-fixed", "market", a, b, c], "").contains("empty_allocation"));
    market(&["market", "add", "deposit ann 100"]);
    market(&["market", "key", "bob"]);
    market(&["market", "add", "grant bob 50"]);
    let ids = nodes.map(|n| chain(&[n, "init-fixed", "market", a, b, c], ""));
    assert!(ids.iter().all(|id| id == &ids[0]));
    assert!(reject(&["a", "supply", "ann"], "").contains("nothing_finalized"));
    let first = chain(&["a", "propose", "market"], "");
    assert!(reject(&["a", "vote"], &first.replace("deposit ann", "deposit bob")).contains("allocation"));
    let finalize = |block: String| {
        let signed = nodes.iter().fold(block, |s, n| chain(&[n, "vote"], &s));
        let heads = nodes.map(|n| fact(chain(&[n, "commit"], &signed), "head"));
        assert!(heads.iter().all(|h| h == &heads[0]));
        heads[0].clone()
    };
    let head = finalize(first);
    let pinned = chain(&["b", "supply-many", "--compact", &head, "bob", "ann"], "");
    let mut stream = Command::new(archive::artifact("archive_chain"))
        .current_dir(&dir.0)
        .args(["b", "supply-stream", &head])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = stream.stdin.take().unwrap();
    let mut replies = BufReader::new(stream.stdout.take().unwrap()).lines();
    let query = r#"["bob","ann"]"#;
    writeln!(input, "{query}").unwrap();
    assert_eq!(replies.next().unwrap().unwrap(), pinned);
    assert!(!dir.0.join(format!("b/.replay-{}", stream.id())).exists());
    fs::File::open(dir.0.join("b/genesis")).unwrap().try_lock().unwrap();
    let page: lines::Value = chain(&["b", "supply-many", &head, "bob", "ann"], "").parse().unwrap();
    compact_supply_matches(&dir, &page);
    assert_eq!(page["items"][0]["first_block_available"]["free"], 50);
    assert_eq!(page["items"][1]["available"]["earned"], 100);
    assert_eq!(page["items"][0]["available"], page["items"][0]["first_block_available"]);
    market(&["market", "add", "pay ann bob 10 transfer"]);
    market(&["market", "add", "season"]);
    market(&["market", "add", "withdraw ann 5"]);
    market(&["market", "want", "doc", "ann", "10", "starts hello"]);
    market(&["market", "give", "doc", "bob", "hello"]);
    market(&["market", "want", "pending", "ann", "5", "starts hello"]);
    assert!(reject(&["other", "init-fixed", "market", a, b, c], "").contains("only_keys_grants_deposits"));
    let latest = finalize(chain(&["a", "propose", "market"], ""));
    writeln!(input, "{query}").unwrap();
    drop(input);
    assert_eq!(replies.next().unwrap().unwrap(), pinned);
    assert!(replies.next().is_none());
    assert!(stream.wait().unwrap().success());
    assert!(reject(&["b", "supply-stream", &head], "").contains("other_head"));
    let args = ["b", "supply-stream", &latest];
    let large = serde_json::to_string(&(0..257).map(|n| format!("id{n}")).collect::<Vec<_>>()).unwrap();
    let requests = format!("not-json\n[]\n[\"ann\",\"ann\"]\n[\"a b\"]\n{large}\n[\"new\",\"ann\"]\n");
    let output = chain(&args, &requests);
    let mixed = r#"["ann"] []
["bob",false]
["\u0061nn","bob"]
["bob"]"#;
    let expected_pair = chain(&["b", "supply-many", "--compact", &latest, "ann", "bob"], "");
    let expected_one = chain(&["b", "supply-many", "--compact", &latest, "bob"], "");
    let invalid = r#"{"error":"invalid_wallets"}"#;
    assert_eq!(chain(&args, mixed), format!("{invalid}\n{invalid}\n{expected_pair}\n{expected_one}"));
    let expected = chain(&["b", "supply-many", "--compact", &latest, "new", "ann"], "");
    assert_eq!(output, format!("{}{expected}", concat!(r#"{"error":"invalid_wallets"}"#, "\n").repeat(5)));
    assert!(reject(&args, &" ".repeat(65537)).contains("request_over_64_kib"));
    assert!(reject(&["b", "supply", "ann", &head], "").contains("other_head"));
    assert!(reject(&["b", "supply-many", &head, "bob", "ann"], "").contains("other_head"));
    let summary: lines::Value = chain(&["c", "supply", "ann", &latest], "").parse().unwrap();
    assert_eq!(summary["fixed"], true);
    assert_eq!(summary["first_block_available"]["earned"], 100);
    assert_eq!(summary["available"]["earned"], 70);
    assert_eq!(summary["usage"]["paid_jobs"], 1);
    assert_eq!(summary["usage"]["gross_rewards"], 10);
    assert_eq!(summary["issued"], lines::json!({"free":50,"earned":100}));
    assert_eq!(summary["expired"]["free"], 50);
    assert_eq!(summary["withdrawn"]["earned"], 5);
    let page: lines::Value = chain(&["b", "supply-many", &latest, "ann", "bob"], "").parse().unwrap();
    compact_supply_matches(&dir, &page);
    assert!(reject(&["b", "supply-many", "--compact", &head, "ann"], "").contains("other_head"));
    assert_eq!(page["items"][0]["usage"], summary["usage"]);
    assert_eq!(page["expired"], summary["expired"]);
    assert_eq!(page["withdrawn"], summary["withdrawn"]);
    let file = dir.0.join("market/market.deals");
    let base = fs::read_to_string(&file).unwrap();
    for event in ["grant bob 50", "deposit ann 5"] {
        fs::write(&file, &base).unwrap();
        market(&["market", "add", event]);
        assert!(reject(&["a", "propose", "market"], "").contains("additional_issuance"));
        let ledger = fs::read_to_string(&file).unwrap();
        // With the state that it leads to it is `additional_issuance`: see the tests of the program itself.
        let mut bad: lines::Value = chain(&["b", "export", "2"], "").parse().unwrap();
        bad["height"] = 3.into();
        bad["parent"] = latest.as_str().into();
        bad["votes"] = lines::json!([]);
        bad["events"] = lines::json!(["", &ledger[base.len()..]]);
        assert!(reject(&["b", "vote"], &bad.to_string()).contains("other_state"));
        assert!(!dir.0.join("b/3.vote").exists());
    }
}

#[test]
fn agent_genesis_binds_equal_wallets_and_pays_for_verified_work() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-agents-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::create_dir(dir.0.join("market")).unwrap();
    let chain = |args: &[&str], input: &str| run(&dir, archive::artifact("archive_chain"), args, input, true);
    let market = |args: &[&str]| run(&dir, archive::artifact("archive_market"), args, "", true);
    let nodes = ["a", "b", "c"];
    let keys = nodes.map(|n| fact(chain(&[n, "key"], ""), "key"));
    let [a, b, c] = keys.each_ref().map(String::as_str);
    for who in ["reserve", "rewards", "agent"] {
        market(&["market", "key", who]);
    }
    let log = fs::read_to_string(dir.0.join("market/market.deals")).unwrap();
    let key = |name: &str| {
        log.lines().find(|s| s.starts_with(&format!("key {name} "))).unwrap().split_whitespace().nth(2).unwrap()
    };
    let (r, p) = (key("reserve"), key("rewards"));
    let init = |node, rk, pk, ok| {
        run(
            &dir,
            archive::artifact("archive_chain"),
            &[node, "init-agents", "market", "reserve", rk, "rewards", pk, a, b, c],
            "",
            ok,
        )
    };
    market(&["market", "add", "deposit reserve 100"]);
    market(&["market", "add", "deposit rewards 99"]);
    assert!(init("a", r, p, false).contains("not_half_each"));
    market(&["market", "add", "deposit rewards 1"]);
    assert!(init("a", r, r, false).contains("same_wallets"));
    assert!(init("a", p, r, false).contains("no_matching_wallet_key"));
    let ids = nodes.map(|n| init(n, r, p, true));
    assert!(ids.iter().all(|id| id == &ids[0]));
    let finalize = || {
        let first = chain(&["a", "propose", "market"], "");
        let signed = nodes.iter().fold(first, |s, n| chain(&[n, "vote"], &s));
        let heads = nodes.map(|n| fact(chain(&[n, "commit"], &signed), "head"));
        assert!(heads.iter().all(|h| h == &heads[0]));
        heads[0].clone()
    };
    finalize();
    market(&["market", "want", "job", "rewards", "10", "starts hello"]);
    market(&["market", "give", "job", "agent", "hello"]);
    let head = finalize();
    let supply = |who| chain(&["c", "supply", who, &head], "").parse::<lines::Value>().unwrap();
    assert_eq!(supply("reserve")["available"]["earned"], 100);
    assert_eq!(supply("rewards")["first_block_available"]["earned"], 100);
    assert_eq!(supply("rewards")["available"]["earned"], 90);
    assert_eq!(supply("agent")["reserve_rewards"][1], "rewards");
    assert!(supply("agent")["available"]["earned"].as_u64().unwrap() > 0);
    let ids = ["rewards", "agent", "reserve", "신규"];
    let mut args = vec!["c", "supply-many", head.as_str()];
    args.extend(ids);
    let mut page: lines::Value = chain(&args, "").parse().unwrap();
    compact_supply_matches(&dir, &page);
    let rows = page.as_object_mut().unwrap().remove("items").unwrap();
    for (i, who) in ids.iter().enumerate() {
        let mut restored = page.clone();
        restored.as_object_mut().unwrap().extend(rows[i].as_object().unwrap().clone());
        assert_eq!(restored, supply(who));
    }
    for bad in [vec![], vec!["agent", "agent"], vec![""], vec!["bad name"]] {
        let mut args = vec!["c", "supply-many", &head];
        args.extend(bad);
        run(&dir, archive::artifact("archive_chain"), &args, "", false);
        args.insert(2, "--compact");
        run(&dir, archive::artifact("archive_chain"), &args, "", false);
    }
    let names: Vec<_> = (0..257).map(|i| format!("wallet{i}")).collect();
    let mut args = vec!["c", "supply-many", &head];
    args.extend(names.iter().map(String::as_str));
    assert!(run(&dir, archive::artifact("archive_chain"), &args, "", false).contains("256"));
    args.pop();
    let all: lines::Value = chain(&args, "").parse().unwrap();
    assert_eq!(all["items"].as_array().unwrap().len(), 256);
    compact_supply_matches(&dir, &all);
    assert_eq!(all["items"][255]["who"], "wallet255");
    fs::remove_file(dir.0.join("c/1.block")).unwrap();
    run(&dir, archive::artifact("archive_chain"), &args, "", false);
}

/// Calls of each version, and by which name to find the program that wrote them: that of c072231, before there were
/// states, and that of e25740f, before there were rounds.
const VERSIONS: [(&str, &str); 2] = [("tests/chain/v1.json", "WTN_CHAIN_V1"), ("tests/chain/v2.json", "WTN_CHAIN_V2")];

/// One call of a program in the folder of a chain, and what it said.
fn said(dir: &Path, exe: &str, args: &[&str], input: &str) -> lines::Value {
    let mut child = Command::new(exe);
    child.current_dir(dir).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = child.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    lines::json!({"ok":out.status.success(),"said":text(out.stdout),"fault":text(out.stderr)})
}

fn kept_files(dir: &Path) -> lines::Value {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|end| end == "block" || end == "vote") {
            files.push((path.file_name().unwrap().display().to_string(), fs::read_to_string(&path).unwrap()));
        }
    }
    files.sort();
    lines::json!(files)
}

#[test]
fn a_chain_of_an_earlier_version_still_gives_the_same_bytes() {
    VERSIONS.iter().for_each(|(file, _)| repeat(file));
}

fn repeat(file: &str) {
    let chains: Vec<lines::Value> = serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(chains.len(), 3);
    for (i, chain) in chains.iter().enumerate() {
        let dir = Sandbox(std::env::temp_dir().join(format!("wtn-kept-{i}-{}", std::process::id())));
        fs::create_dir_all(dir.0.join("market")).unwrap();
        for (node, secret) in chain["secrets"].as_object().unwrap() {
            fs::create_dir(dir.0.join(node)).unwrap();
            let secret: Vec<u8> = serde_json::from_value(secret.clone()).unwrap();
            fs::write(dir.0.join(node).join("validator.private"), secret).unwrap();
            fs::write(dir.0.join(node).join("genesis"), chain["genesis"].as_str().unwrap()).unwrap();
        }
        for call in chain["calls"].as_array().unwrap() {
            for (name, text) in call["market"].as_object().unwrap() {
                fs::write(dir.0.join("market").join(name), text.as_str().unwrap()).unwrap();
            }
            let args: Vec<&str> = call["args"].as_array().unwrap().iter().map(|word| word.as_str().unwrap()).collect();
            let exe = match args.get(1).copied() {
                Some(
                    "supply" | "status" | "export" | "certificate" | "start" | "next" | "evidence" | "highest"
                    | "trail" | "follow" | "judge",
                ) => env!("CARGO_BIN_EXE_wtn-chain"),
                _ => archive::artifact("archive_chain"),
            };
            let mut answers = [said(&dir.0, exe, &args, call["input"].as_str().unwrap()), call["answer"].clone()];
            // Which commands there are is a fact about the program and not about the chain.
            for answer in &mut answers {
                if answer["fault"].as_str().unwrap().contains(r#""error":"no_command""#) {
                    answer["fault"] = "no_command".into();
                }
            }
            assert_eq!(answers[0], answers[1], "{args:?}");
        }
        assert_eq!(kept_files(&dir.0.join("a")), chain["kept"]);
        for name in ["market.needs", "market.deals"] {
            let text = |folder: &str| fs::read_to_string(dir.0.join(folder).join(name)).unwrap();
            assert!(text("market").starts_with(&text("restored")));
        }
    }
}

#[test]
#[ignore = "writes the calls with the programs that VERSIONS name"]
fn write_the_calls_of_earlier_versions() {
    for (i, (file, old)) in VERSIONS.iter().enumerate() {
        if let Ok(old) = std::env::var(old) {
            write_calls(file, &old, i == 1);
        }
    }
}

fn write_calls(file: &str, old: &str, has_states: bool) {
    let mut chains = Vec::new();
    for kind in ["init", "init-fixed", "init-agents"] {
        let dir = Sandbox(std::env::temp_dir().join(format!("wtn-write-{kind}-{}", std::process::id())));
        fs::create_dir_all(dir.0.join("market")).unwrap();
        let market = |args: &[&str]| run(&dir, archive::artifact("archive_market"), args, "", true);
        for who in ["ann", "bob", "cy"] {
            market(&["market", "key", who]);
        }
        market(&["market", "add", "deposit ann 100"]);
        market(&["market", "add", if kind == "init-agents" { "deposit bob 100" } else { "grant bob 50" }]);
        let ledger = fs::read_to_string(dir.0.join("market/market.deals")).unwrap();
        let key = |who: &str| {
            let line = ledger.lines().find(|line| line.starts_with(&format!("key {who} "))).unwrap();
            line.split(' ').nth(2).unwrap().to_string()
        };
        let nodes = ["a", "b", "c"];
        let keys =
            nodes.map(|node| fact(said(&dir.0, old, &[node, "key"], "")["said"].as_str().unwrap().into(), "key"));
        let (one, two) = (key("ann"), key("bob"));
        let mut init = vec!["", kind, "market"];
        if kind == "init-agents" {
            init.extend(["ann", &one, "bob", &two]);
        }
        init.extend(keys.iter().map(String::as_str));
        let mut genesis = String::new();
        for node in nodes {
            init[0] = node;
            genesis = fact(said(&dir.0, old, &init, "")["said"].as_str().unwrap().into(), "genesis");
        }
        // The same keys in other folders, for what nobody does who follows the rules.
        let twins = if has_states { &["d", "e", "f"][..] } else { &[] };
        for (twin, node) in twins.iter().zip(nodes) {
            fs::create_dir(dir.0.join(twin)).unwrap();
            for name in ["validator.private", "genesis"] {
                fs::copy(dir.0.join(node).join(name), dir.0.join(twin).join(name)).unwrap();
            }
        }
        let (mut calls, mut last) = (Vec::new(), lines::Value::Null);
        let mut call = |args: &[&str], input: &str| {
            let text = |name: &str| fs::read_to_string(dir.0.join("market").join(name)).unwrap();
            let market = lines::json!({"market.needs":text("market.needs"),"market.deals":text("market.deals")});
            let answer = said(&dir.0, old, args, input);
            let changed = if market == last { lines::json!({}) } else { market.clone() };
            last = market;
            calls.push(lines::json!({"market":changed,"args":args,"input":input,"answer":answer}));
            answer["said"].as_str().unwrap().trim_end().to_string()
        };
        let mut head = String::new();
        call(&["a", "status"], "");
        call(&["a", "supply", "ann"], "");
        if has_states {
            init[0] = "new";
            call(&init, "");
            for args in [&["new", kind, "market"][..], &["no", kind], &["no", kind, "market", "x"], &["a", "prepare"]] {
                call(args, "");
            }
        }
        let follow = ["-", "follow", &genesis];
        for height in ["1", "2", "3", "4"] {
            match height {
                "2" => {
                    market(&["market", "add", "pay ann bob 10 p1"]);
                    market(&["market", "want", "doc", "ann", "20", "starts hello"]);
                }
                "3" => drop(market(&["market", "give", "doc", "cy", "hello 한글"])),
                "4" => drop(market(&["market", "add", "season"])),
                _ => {}
            }
            let proposed = call(&["a", "propose", "market"], "");
            call(&["b", "vote"], &proposed.replace(" 10 p1", " 11 p1").replace("grant bob 50", "grant bob 51"));
            let signed = nodes.iter().fold(proposed.clone(), |block, node| call(&[node, "vote"], &block));
            call(&["a", "commit"], &proposed);
            for node in nodes {
                head = fact(call(&[node, "commit"], &signed), "head");
            }
            if has_states {
                if height == "1" {
                    twins.iter().for_each(|twin| _ = call(&[twin, "commit"], &signed));
                }
                let certificate = call(&["b", "certificate", height], "");
                call(&["b", "accuse"], &certificate);
                call(&["b", "evidence", height], "");
                call(&["b", "start", height], "");
                let start = call(&["b", "start", "1"], "");
                let next = call(&["b", "next", "2", height], "");
                call(&follow, &format!("{start}\n{next}\n"));
                call(&follow, &format!("{start}\n{}\n", next.replace(" 10 p1", " 11 p1")));
                call(&follow, &start.replace("deals", "deal"));
                call(&follow, "{}");
            }
            call(&["b", "commit"], &signed);
            call(&["b", "status", &head], "");
            call(&["c", "status", "other"], "");
            call(&["c", "export", height], "");
            call(&["c", "export", "9"], "");
            call(&["c", "supply", "ann", &head], "");
            call(&["c", "supply-many", &head, "bob", "ann", "none"], "");
            call(&["c", "supply-many", "--compact", &head, "bob", "ann"], "");
            call(&["a", "supply-stream", &head], "[\"ann\"]\nno\n[\"cy\",\"bob\"]\n");
        }
        call(&["b", "restore", "restored", &head], "");
        call(&["b", "restore", "restored"], "");
        call(&["b", "propose", "market"], "");
        market(&["market", "add", "deposit ann 5"]);
        let proposed = call(&["a", "propose", "market"], "");
        call(&["a", "vote"], &proposed);
        // What a proposer says who doesn't look at the genesis.
        let text = fs::read_to_string(dir.0.join("market/market.deals")).unwrap();
        let line = text.lines().last().unwrap();
        let block = lines::json!({"height":5,"parent":head,"events":["",format!("{line}\n")],"votes":[]}).to_string();
        call(&["b", "vote"], &block);
        call(&["b", "vote"], &block.replace("deposit ann 5", "deposit ann 6"));
        call(&["b", "vote"], "{}");
        if has_states {
            // Two finalized blocks at the second height.
            let other = call(&["d", "propose", "market"], "");
            let signed = twins.iter().fold(other, |block, twin| call(&[twin, "vote"], &block));
            for words in [&["a", "commit"][..], &["a", "status"], &["a", "propose", "market"]] {
                call(words, &signed);
            }
            let evidence = call(&["a", "evidence", "2"], "");
            call(&["-", "judge", &genesis], &evidence);
            call(&["-", "judge", &head], &evidence);
            call(&["-", "judge", &genesis], "{}");
            call(&["b", "accuse"], &evidence);
            call(&["b", "accuse"], "{}");
            for words in ["prepare", "learn", "round", "highest"] {
                call(&["c", words], &signed);
            }
            call(&["c", "trail", "1"], "");
        }
        let secret = |node: &&str| (node.to_string(), fs::read(dir.0.join(node).join("validator.private")).unwrap());
        let secrets: std::collections::BTreeMap<_, _> = nodes.iter().chain(twins).map(secret).collect();
        let genesis = fs::read_to_string(dir.0.join("a/genesis")).unwrap();
        chains.push(
            lines::json!({"secrets":secrets,"genesis":genesis,"calls":calls,"kept":kept_files(&dir.0.join("a"))}),
        );
    }
    fs::create_dir_all("tests/chain").unwrap();
    fs::write(file, serde_json::to_string(&chains).unwrap() + "\n").unwrap();
}
