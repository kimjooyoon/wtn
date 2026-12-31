//! #67 and #68: what a command of a long chain costs, and one block that is checked from a commitment alone.
//! WTN_CHAIN_BEFORE=another wtn-chain, which reads the chain of the first version beside this one.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;
use std::{env, fs};

use lines::{Document, Store, Value, json};

#[path = "archive/artifact.rs"]
mod archive;

const SIZES: [u64; 3] = [10, 100, 1000];
const RUNS: usize = 5;

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn call(program: &str, dir: &Path, words: &str, input: &str) -> String {
    let mut child = Command::new(program);
    child.current_dir(dir).args(words.split(' ')).stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = child.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{words}");
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

fn add<D: Document>(dir: &Path, name: &str, statements: &str) {
    let mut store = Store::<D>::with_fixture_keys(dir.join("market").join(name).to_str().unwrap(), dir.join("keys"));
    store.add(statements).unwrap();
}

/// The middle of some runs in ms, and the first and last of them.
fn time(name: &str, mut run: impl FnMut()) {
    let mut times: Vec<f64> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            run();
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!("measured {name} {:.2} ms least={:.2} most={:.2} runs={RUNS}", times[RUNS / 2], times[0], times[RUNS - 1]);
}

fn size(name: &str, bytes: u64) {
    println!("measured {name} {bytes} bytes");
}

/// Of the files in a folder whose names end so.
fn bytes(folder: &Path, end: &str) -> u64 {
    let Ok(files) = fs::read_dir(folder) else { return 0 };
    files
        .map(|file| file.unwrap().path())
        .map(|path| match path.is_dir() {
            true => bytes(&path, end),
            false if path.display().to_string().ends_with(end) => path.metadata().unwrap().len(),
            false => 0,
        })
        .sum()
}

/// Nine lines of deals and one of needs in each block, two orders of which stay open.
fn grow(dir: &Path, i: u64) {
    let mut deals: String =
        format!("offer a{i} ann 20 bob\nclaim a{i} bob\naccept a{i} ann\noffer b{i} ann 20 bob\noffer c{i} ann 20\n");
    (0..4).for_each(|n| deals += &format!("pay ann bob 5 p{i}.{n}\n"));
    add::<deals::Ledger>(dir, "market.deals", &deals);
    add::<needs::Document>(dir, "market.needs", &format!("need n{i} by ann wants x"));
}

/// A program that starts by counting to `most`.
fn counting(most: u32) -> String {
    // As a signed number of five times seven bits.
    let most: [u8; 5] = std::array::from_fn(|i| (most >> (7 * i)) as u8 & 127 | if i < 4 { 128 } else { 0 });
    let start =
        [&[1, 1, 0x7f, 3, 0x40, 0x20, 0, 0x41, 1, 0x6a, 0x22, 0, 0x41][..], &most, &[0x49, 0x0d, 0, 0x0b, 0x0b]];
    let start = start.concat();
    let code = [&[2, start.len() as u8][..], &start, &[4, 0, 0x41, 1, 0x0b]].concat();
    let types = [1, 10, 2, 0x60, 0, 0, 0x60, 2, 0x7f, 0x7f, 1, 0x7f, 3, 3, 2, 0, 1, 5, 3, 1, 0, 1];
    let names =
        [&[7, 0x12, 2, 6][..], b"memory", &[2, 0, 5], b"check", &[0, 1, 8, 1, 0, 10, code.len() as u8]].concat();
    format!("check {}", lines::to_hex(&[&b"\0asm\x01\0\0\0"[..], &types, &names, &code].concat()))
}

/// As many programs as a block may have, each of which takes all the steps there are.
#[test]
#[ignore = "a measurement"]
fn check_cost() {
    let mut ledger = deals::Ledger::new(lines::Text::Memory(String::new()));
    let (mut most, mut over) = (1, 10_000_000);
    while over - most > 1 {
        let middle = (most + over) / 2;
        *(if ledger.add(0, &counting(middle)).is_ok() { &mut most } else { &mut over }) = middle;
    }
    let dir = Sandbox(env::temp_dir().join(format!("wtn-chain-cost-check-{}", std::process::id())));
    let dir = &dir.0;
    fs::create_dir_all(dir.join("market")).unwrap();
    let market = |name: &str| dir.join("market").join(name).to_str().unwrap().to_string();
    Store::<deals::Ledger>::with_fixture_keys(&market("market.deals"), dir.join("keys")).key("ann").unwrap();
    Store::<needs::Document>::with_fixture_keys(&market("market.needs"), dir.join("keys")).key("ann").unwrap();
    let chain = |words: &str, input: &str| call(archive::artifact("archive_chain"), dir, words, input);
    let nodes = ["a", "b", "c"];
    let key = |node| chain(&format!("{node} key"), "").parse::<Value>().unwrap()["key"].as_str().unwrap().to_string();
    let words = format!("init market {}", nodes.map(key).join(" "));
    let said = nodes.map(|node| chain(&format!("{node} {words}"), "").parse::<Value>().unwrap());
    let sign = |block: String| nodes.iter().fold(block, |block, node| chain(&format!("{node} vote"), &block));
    let commit = |block: String| nodes.iter().for_each(|node| _ = chain(&format!("{node} commit"), &block));
    commit(sign(chain("a propose market", "")));
    let start = chain("a start", "");
    let line = counting(most);
    add::<deals::Ledger>(dir, "market.deals", &vec![line.as_str(); 300].join("\n"));
    let block = chain("a propose market", "");
    let count = block.matches("check ").count();
    size("chain.check.line", line.len() as u64);
    println!("measured chain.check.lines {count}");
    time("chain.check.propose", || _ = chain("a propose market", ""));
    time("chain.check.vote", || _ = chain("a vote", &block));
    let block = sign(block);
    commit(block);
    time("chain.check.replay", || {
        fs::remove_dir_all(dir.join("a/work")).unwrap();
        chain("a status", "");
    });
    let input = format!("{start}\n{}", chain("a next 2", ""));
    let words = format!("- follow {}", said[0]["genesis"].as_str().unwrap());
    time("chain.check.follow", || _ = chain(&words, &input));
}

#[test]
#[ignore = "a measurement"]
fn chain_cost() {
    let before = env::var("WTN_CHAIN_BEFORE").ok();
    for version in ["v1", "v2", "v3"] {
        let has_rounds = version == "v3";
        let dir = Sandbox(env::temp_dir().join(format!("wtn-chain-cost-{version}-{}", std::process::id())));
        let dir = &dir.0;
        fs::create_dir_all(dir.join("market")).unwrap();
        let chain = |words: &str, input: &str| call(archive::artifact("archive_chain"), dir, words, input);
        let mut ledger = Store::<deals::Ledger>::with_fixture_keys(
            dir.join("market/market.deals").to_str().unwrap(),
            dir.join("keys"),
        );
        for who in ["ann", "bob"] {
            let (key, is_there) = ledger.key(who).unwrap();
            if !is_there {
                ledger.add(&key).unwrap();
            }
        }
        ledger.add("deposit ann 1000000000\ndeposit bob 1000").unwrap();
        let needs = dir.join("market/market.needs");
        Store::<needs::Document>::with_fixture_keys(needs.to_str().unwrap(), dir.join("keys")).key("ann").unwrap();
        let nodes = ["a", "b", "c"];
        let key = |node: &str| {
            let said: Value = chain(&format!("{node} key"), "").parse().unwrap();
            said["key"].as_str().unwrap().to_string()
        };
        let keys = nodes.map(key);
        let rounds = if has_rounds { " --rounds" } else { "" };
        let said: Value = chain(&format!("b init{rounds} market {}", keys.join(" ")), "").parse().unwrap();
        let pin = said["genesis"].as_str().unwrap();
        if version == "v1" {
            let mut genesis: Value = fs::read_to_string(dir.join("b/genesis")).unwrap().parse().unwrap();
            genesis.as_object_mut().unwrap().remove("state");
            fs::write(dir.join("b/genesis"), genesis.to_string()).unwrap();
        }
        // One folder has the chain, and each validator signs there in turn: its own at last.
        let private = |from: &str, to: &str| fs::copy(dir.join(from), dir.join(to)).unwrap();
        private("b/validator.private", "a/own");
        let secrets = ["a/validator.private", "a/own", "c/validator.private"];
        let mut proposers: Vec<_> = keys.iter().zip(secrets).collect();
        proposers.sort();
        let forget = |height: u64| {
            let _ = fs::remove_file(dir.join(format!("b/{height}.vote")));
            let _ = fs::remove_dir_all(dir.join(format!("b/{height}.rounds")));
        };
        // Of the validator whose turn it is, which without rounds is any of them.
        let propose = |height: u64| {
            forget(height);
            private(proposers[(height % 3) as usize].1, "b/validator.private");
            chain("b propose market", "")
        };
        let sign = |height: u64, words: &str, block: String| {
            secrets.iter().fold(block, |block, key| {
                forget(height);
                private(key, "b/validator.private");
                chain(words, &block)
            })
        };
        let mut height = 0;
        for count in SIZES {
            while height < count {
                grow(dir, height);
                let mut block = propose(height + 1);
                if has_rounds {
                    block = sign(height + 1, "b prepare", block);
                }
                chain("b commit", &sign(height + 1, "b vote", block));
                height += 1;
            }
            let of = format!("chain.{version}.{count}");
            // One more line each time, so that this height is voted for only once and another height is next.
            grow(dir, 1_000_000 + count);
            let mut next = propose(count + 1);
            if has_rounds {
                let proposed = next.clone();
                next = sign(count + 1, "b prepare", next);
                time(&format!("{of}.prepare"), || {
                    forget(count + 1);
                    chain("b prepare", &proposed);
                });
            }
            let vote = |program: &str| {
                forget(count + 1);
                call(program, dir, "b vote", &next);
            };
            size(&format!("{of}.blocks"), bytes(&dir.join("b"), ".block"));
            if version == "v1"
                && let Some(before) = &before
            {
                let program = fs::canonicalize(before).unwrap().display().to_string();
                assert_eq!(call(&program, dir, "b status", ""), chain("b status", ""));
                time(&format!("{of}.before.status"), || _ = call(&program, dir, "b status", ""));
                time(&format!("{of}.before.vote"), || vote(&program));
            }
            time(&format!("{of}.status"), || _ = chain("b status", ""));
            time(&format!("{of}.vote"), || vote(archive::artifact("archive_chain")));
            propose(count + 1);
            time(&format!("{of}.propose"), || {
                if has_rounds {
                    forget(count + 1);
                }
                chain("b propose market", "");
            });
            time(&format!("{of}.supply"), || _ = chain("b supply ann", ""));
            time(&format!("{of}.replay"), || {
                fs::remove_dir_all(dir.join("b/work")).unwrap();
                chain("b status", "");
            });
            let steps = bytes(&dir.join("b/work"), ".steps");
            size(&format!("{of}.work"), bytes(&dir.join("b/work"), "") - steps);
            if version == "v1" {
                forget(count + 1);
                continue;
            }
            size(&format!("{of}.steps"), steps);
            let from = chain(&format!("b start {}", count - 1), "");
            let block = chain(&format!("b next {count}"), "");
            let words = format!("- follow {pin}");
            let input = format!("{from}\n{block}");
            let said: Value = chain(&words, &input).parse().unwrap();
            assert_eq!(said["start"], chain("b start", "").parse::<Value>().unwrap());
            assert_eq!(said["checked"], json!(1));
            size(&format!("{of}.one.start"), from.len() as u64);
            size(&format!("{of}.one.block"), block.lines().next().unwrap().len() as u64);
            size(&format!("{of}.one.next"), block.len() as u64);
            time(&format!("{of}.one.check"), || _ = chain(&words, &input));
            time(&format!("{of}.one.start_only"), || _ = chain(&words, &from));
            time(&format!("{of}.start"), || _ = chain("b start", ""));
            time(&format!("{of}.start_before"), || _ = chain(&format!("b start {}", count - 1), ""));
            time(&format!("{of}.next"), || _ = chain(&format!("b next {count}"), ""));
            forget(count + 1);
        }
    }
}
