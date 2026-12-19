//! Independent validator processes using disposable keys and no network.
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const CHAIN: &str = env!("CARGO_BIN_EXE_wtn-chain");
const MARKET: &str = env!("CARGO_BIN_EXE_wtn");

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn validators_replay_two_blocks_and_refuse_conflicting_history() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-chain-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::create_dir(dir.0.join("market")).unwrap();
    let run = |exe: &str, args: &[&str], input: &str, success: bool| {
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
        String::from_utf8(if success { out.stdout } else { out.stderr }).unwrap().trim().to_string()
    };
    let chain = |args: &[&str], input: &str| run(CHAIN, args, input, true);
    let reject = |args: &[&str], input: &str| run(CHAIN, args, input, false);
    let market = |args: &[&str]| run(MARKET, args, "", true);
    let nodes = ["a", "b", "c", "d"];
    let keys = nodes.map(|node| chain(&[node, "key"], ""));
    let [a, b, c, d] = keys.each_ref().map(String::as_str);
    let init = |node| chain(&[node, "init", "market", a, b, c, d], "");
    assert!(reject(&["a", "init", "market", a, b, c, c], "").contains("distinct"));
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
    assert!(reject(&["d", "commit"], &second).contains("two thirds"));
    let mut duplicate: lines::Value = second.parse().unwrap();
    let votes = duplicate["votes"].as_array_mut().unwrap();
    votes.push(votes[0].clone());
    assert!(reject(&["d", "commit"], &duplicate.to_string()).contains("duplicate"));
    market(&["market", "add", "deposit ann 8"]);
    let competing = chain(&["c", "propose", "market"], "");
    assert!(reject(&["a", "vote"], &competing).contains("already voted"));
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
    assert!(reject(&["d", "restore", "replica", expected], "").contains("checkpoint"));
    chain(&["d", "commit"], &chain(&["a", "export", "2"], ""));
    assert_eq!(status, chain(&["d", "restore", "replica", expected], ""));
    reject(&["d", "restore", "market"], "");
    for file in ["market.needs", "market.deals"] {
        assert_eq!(
            fs::read(dir.0.join("market").join(file)).unwrap(),
            fs::read(dir.0.join("replica").join(file)).unwrap()
        );
    }
    assert!(market(&["replica", "balance", "ann"]).contains("has 108"));
    assert!(reject(&["d", "propose", "market"], "").contains("empty"));
    fs::write(dir.0.join("d/1.block"), certified.replace("deposit ann 100", "deposit ann 110")).unwrap();
    reject(&["d", "status"], "");
    reject(&["d", "restore", "corrupt"], "");
    assert!(!dir.0.join("corrupt").exists());
}

#[test]
fn streamed_and_logged_batches_have_identical_output() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::create_dir(dir.0.join("market")).unwrap();
    let batch = |input: &str, disconnect: bool| {
        let mut child = Command::new(MARKET)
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
    assert!(!setup.contains("error:"), "{setup}");
    let input = format!("# skip\n{}nosuch\nbalance ann\nwait ann 0\n", "read doc\n".repeat(100));
    let streamed = batch(&input, false);
    assert_eq!(streamed.lines().count(), 103);
    assert_eq!(streamed.matches("한글\\n끝").count(), 100);
    assert!(streamed.ends_with("error: didn't wait, since something was refused\n"));
    batch(&format!("{}add deposit cy 123", "read doc\n".repeat(200)), true);
    assert!(batch("balance cy", false).contains("123"));
    let log = dir.0.join("market.calls");
    fs::write(&log, "").unwrap();
    assert_eq!(batch(&input, false), streamed);
    assert_eq!(fs::read_to_string(log).unwrap(), format!("> batch {input}{streamed}"));
}
