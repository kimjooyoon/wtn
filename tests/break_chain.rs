//! Processes of wtn-chain that are killed at any time, many at once, on a full disk, and with work that two share.
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use lines::dice::Dice;
use lines::{Document, Store, Value, json};

const CHAIN: &str = env!("CARGO_BIN_EXE_wtn-chain");

fn number(name: &str, or: u64) -> u64 {
    env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(or)
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn start(dir: &Path, words: &str, input: &str) -> Child {
    let mut child = Command::new(CHAIN)
        .current_dir(dir)
        .args(words.split(' '))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut to, input) = (child.stdin.take().unwrap(), input.to_string());
    thread::spawn(move || _ = to.write_all(input.as_bytes()));
    child
}

/// What it said, or why not. Nothing if it was killed.
fn end(child: Child) -> Option<Result<String, String>> {
    let out = child.wait_with_output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap().trim_end().to_string();
    match out.status.code() {
        Some(0) => Some(Ok(text(out.stdout))),
        Some(1) => Some(Err(text(out.stderr))),
        None => None,
        Some(code) => panic!("ended with {code}: {}", text(out.stderr)),
    }
}

fn call(dir: &Path, words: &str, input: &str) -> Result<String, String> {
    end(start(dir, words, input)).expect("nobody killed it")
}

fn add<D: Document>(dir: &Path, market: &str, name: &str, statements: &str) {
    let mut store = Store::<D>::with_keys(dir.join(market).join(name).to_str().unwrap(), dir.join("keys"));
    store.add(statements).unwrap();
}

const NODES: [&str; 3] = ["a", "b", "c"];

/// In a block at height h, ann gets h tokens: so what she has says how many blocks were counted.
fn has(height: u64) -> u64 {
    1000 + height * (height + 1) / 2
}

fn new(name: &str, root: Option<String>) -> (Dir, String) {
    let root = root.map_or_else(env::temp_dir, PathBuf::from);
    let dir = Dir(root.join(format!("wtn-break-{name}-{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir.0);
    fs::create_dir_all(dir.0.join("market")).unwrap();
    let mut store = Store::<deals::Ledger>::with_keys(dir.0.join("market/market.deals").to_str().unwrap(), dir.0.join("keys"));
    let (_, _) = store.key("ann").unwrap();
    store.add("deposit ann 1000").unwrap();
    let needs = dir.0.join("market/market.needs");
    Store::<needs::Document>::with_keys(needs.to_str().unwrap(), dir.0.join("keys")).key("ann").unwrap();
    let key = |node: &&str| {
        let said: Value = call(&dir.0, &format!("{node} key"), "").unwrap().parse().unwrap();
        said["key"].as_str().unwrap().to_string()
    };
    let keys = NODES.iter().map(key).collect::<Vec<_>>().join(" ");
    let mut pin = String::new();
    for node in NODES {
        let said: Value = call(&dir.0, &format!("{node} init market {keys}"), "").unwrap().parse().unwrap();
        pin = said["genesis"].as_str().unwrap().into();
    }
    (dir, pin)
}

fn copy(from: &Path, to: &Path) {
    let _ = fs::remove_dir_all(to);
    fs::create_dir_all(to).unwrap();
    for file in fs::read_dir(from).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), to.join(file.file_name())).unwrap();
    }
}

type Votes = BTreeMap<(String, u64), BTreeSet<String>>;

/// Every signature that ever came out, by who gave it and for which height.
fn collect(votes: &mut Votes, said: &str) -> Value {
    let block: Value = said.parse().unwrap();
    let height = block["height"].as_u64().unwrap();
    let mut body = block.clone();
    body.as_object_mut().unwrap().remove("votes");
    for vote in block["votes"].as_array().unwrap() {
        votes.entry((vote[0].as_str().unwrap().into(), height)).or_default().insert(body.to_string());
    }
    block
}

fn kill_round(round: u64, counts: &mut [u64; 8]) {
    let mut dice = Dice::for_round(round);
    let (dir, pin) = new(&format!("kill{round}"), None);
    let dir = &dir.0;
    let mut votes = Votes::new();
    let most = Duration::from_micros(1 + number("BREAK_MICROS", 30_000));
    for height in 1..=number("BREAK_HEIGHTS", 6) {
        // Two markets that go on in two ways, and a block of each.
        let is_split = dice.roll(3) == 0;
        let mut blocks = Vec::new();
        for (market, extra) in [("one", "# one"), ("two", "# two")] {
            copy(&dir.join("market"), &dir.join(market));
            add::<deals::Ledger>(dir, market, "market.deals", &format!("deposit ann {height}\n{extra}"));
            if height == 3 {
                let many: Vec<_> = (0..1100).map(|n| format!("# {n}")).collect();
                add::<deals::Ledger>(dir, market, "market.deals", &many.join("\n"));
            }
            let block = loop {
                // A round may have left a node behind: it takes what others have.
                let said = call(dir, &format!("a propose {market}"), "");
                match said {
                    Ok(block) => break block,
                    Err(why) => panic!("propose {market} at {height}: {why}"),
                }
            };
            blocks.push(block);
        }
        let mut done: [Option<String>; 2] = [None, None];
        let since = Instant::now();
        while done.iter().all(Option::is_none) {
            if since.elapsed() > Duration::from_secs(3) {
                // Votes for two blocks: no command leads on from here.
                counts[3] += 1;
                break;
            }
            let mut running = Vec::new();
            for node in NODES {
                for _ in 0..1 + dice.roll(3) {
                    let which = if is_split { dice.roll(2) as usize } else { 0 };
                    let words = ["vote", "vote", "vote", "status", "supply ann", "start", "next 1", "commit"][dice.roll(8) as usize];
                    let input = if matches!(words, "vote" | "commit") { blocks[which].as_str() } else { "" };
                    let child = start(dir, &format!("{node} {words}"), input);
                    let after = most.mul_f64(dice.roll(1000) as f64 / 1000.0);
                    running.push((words, which, child, dice.roll(3) > 0, Instant::now() + after));
                }
            }
            while running.iter().any(|run| run.3) {
                for (.., child, is_killed, at) in &mut running {
                    if *is_killed && Instant::now() >= *at {
                        let _ = child.kill();
                        *is_killed = false;
                    }
                }
                thread::sleep(Duration::from_micros(200));
            }
            for (words, which, child, ..) in running {
                counts[0] += 1;
                match end(child) {
                    None => counts[1] += 1,
                    Some(Ok(said)) if words == "vote" => {
                        collect(&mut votes, &said);
                        let mut merged: Value = blocks[which].parse().unwrap();
                        let more: Value = said.parse().unwrap();
                        let list = merged["votes"].as_array_mut().unwrap();
                        for vote in more["votes"].as_array().unwrap() {
                            if !list.iter().any(|there| there[0] == vote[0]) {
                                list.push(vote.clone());
                            }
                        }
                        if list.len() == 3 {
                            done[which] = Some(merged.to_string());
                        }
                        blocks[which] = merged.to_string();
                    }
                    Some(Ok(said)) => check(words, &said, height),
                    Some(Err(why)) => {
                        counts[2] += 1;
                        let code: Value = why.parse().unwrap();
                        let code = code["error"].as_str().unwrap_or_default();
                        let known = ["voted_for_another_block", "two_thirds_missing", "other_height_or_parent", "nothing_finalized", "unknown_block"];
                        assert!(known.contains(&code), "{words}: {why}");
                    }
                }
            }
        }
        assert!(votes.values().all(|bodies| bodies.len() == 1), "somebody signed two blocks of one height");
        assert!(!done.iter().all(Option::is_some));
        let Some(which) = done.iter().position(Option::is_some) else { break };
        let block = done[which].clone().unwrap();
        for node in NODES {
            // Each commit is killed a few times, and then not.
            for _ in 0..dice.roll(6) {
                let mut child = start(dir, &format!("{node} commit"), &block);
                thread::sleep(most.mul_f64(dice.roll(1000) as f64 / 1000.0));
                let _ = child.kill();
                counts[0] += 1;
                counts[1] += u64::from(end(child).is_none());
            }
            let said = call(dir, &format!("{node} commit"), &block);
            let status: Value = call(dir, &format!("{node} status"), "").unwrap().parse().unwrap();
            assert_eq!(status["height"], json!(height), "{said:?}");
            check("supply ann", &call(dir, &format!("{node} supply ann"), "").unwrap(), height + 1);
            counts[4] += 1;
        }
        let states: BTreeSet<_> = NODES.iter().map(|node| call(dir, &format!("{node} start"), "").unwrap()).collect();
        let states: BTreeSet<_> = states
            .iter()
            .map(|start| {
                let mut start: Value = start.parse().unwrap();
                start["certificate"].as_object_mut().unwrap().remove("votes");
                start.to_string()
            })
            .collect();
        assert_eq!(states.len(), 1);
        if height > 1 {
            let before = call(dir, "c start 1", "").unwrap();
            let next = call(dir, &format!("b next 2 {height}"), "").unwrap();
            let said: Value = call(dir, &format!("- follow {pin}"), &format!("{before}\n{next}")).unwrap().parse().unwrap();
            assert_eq!(said["height"], json!(height));
            counts[5] += 1;
        }
        copy(&dir.join(["one", "two"][which]), &dir.join("market"));
        for node in NODES {
            let left: Vec<_> = fs::read_dir(dir.join(node))
                .unwrap()
                .map(|file| file.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".replay-"))
                .collect();
            assert!(left.is_empty(), "{left:?}");
            counts[6] = counts[6].max(
                fs::read_dir(dir.join(node))
                    .unwrap()
                    .filter(|file| file.as_ref().unwrap().file_name().to_string_lossy().starts_with(".pending-"))
                    .count() as u64,
            );
        }
    }
    counts[7] += 1;
}

/// Before the block of `height`, or after it.
fn check(words: &str, said: &str, height: u64) {
    if matches!(words, "supply ann" | "status") {
        let said: Value = said.parse().unwrap();
        let at = said["height"].as_u64().unwrap();
        assert!(at + 1 >= height && at <= height, "{at} at {height}");
        if words == "supply ann" {
            assert_eq!(said["available"]["earned"], json!(has(at)), "{said}");
        }
    }
}

#[test]
fn killed() {
    let mut counts = [0; 8];
    let since = Instant::now();
    let mut round = number("BREAK_OFFSET", 0);
    while since.elapsed() < Duration::from_secs(number("BREAK_SECONDS", 20)) {
        kill_round(round, &mut counts);
        round += 1;
    }
    println!(
        "commands={} killed={} refused={} split={} commits={} followed={} most_pending={} rounds={}",
        counts[0], counts[1], counts[2], counts[3], counts[4], counts[5], counts[6], counts[7]
    );
}

/// A disk with room for a part of what a command writes. BREAK_SMALL is the folder of a small disk.
#[test]
fn full_disk() {
    let Ok(small) = env::var("BREAK_SMALL") else { return println!("no small disk") };
    let (dir, _) = new("small", Some(small));
    let dir = &dir.0;
    let mut dice = Dice::for_round(number("BREAK_OFFSET", 0));
    let (mut refused, mut taken, mut votes) = (BTreeMap::<String, u64>::new(), 0, Votes::new());
    let since = Instant::now();
    let mut height = 0;
    while since.elapsed() < Duration::from_secs(number("BREAK_SECONDS", 20)) {
        height += 1;
        add::<deals::Ledger>(dir, "market", "market.deals", &format!("deposit ann {height}\n# {}", "x".repeat(3000)));
        let mut block = call(dir, "a propose market", "").unwrap();
        for (node, is_voting) in NODES.map(|node| (node, true)).into_iter().chain(NODES.map(|node| (node, false))) {
            let mut is_done = false;
            while !is_done {
                // All but some of what is free is taken.
                let filler = dir.join("filler");
                let mut file = fs::File::create(&filler).unwrap();
                let part = vec![7; 4096];
                while file.write_all(&part).is_ok() {}
                let left = [0, 1, 2, 3, 5, 9, 17, 33, 65, 200][dice.roll(10) as usize] * 4096;
                let size = file.metadata().unwrap().len();
                file.set_len(size.saturating_sub(left)).unwrap();
                drop(file);
                let words = if is_voting { "vote" } else { ["commit", "commit", "status", "supply ann", "next 1", "start"][dice.roll(6) as usize] };
                if dice.roll(20) == 0 {
                    let _ = fs::remove_dir_all(dir.join(node).join("work"));
                }
                if dice.roll(12) == 0 {
                    fs::remove_file(&filler).unwrap();
                }
                let said = call(dir, &format!("{node} {words}"), if matches!(words, "vote" | "commit") { &block } else { "" });
                match said {
                    Ok(said) => {
                        taken += 1;
                        match words {
                            "vote" => {
                                // Each signs what was proposed, and the last has all votes.
                                collect(&mut votes, &said);
                                block = said;
                                is_done = true;
                            }
                            "commit" => is_done = true,
                            words => check(words, &said, height),
                        }
                    }
                    Err(why) => {
                        let why: Value = why.parse().unwrap();
                        let code = why["error"].as_str().unwrap_or_default();
                        *refused.entry(format!("{words} {code}")).or_default() += 1;
                        // A commit may have been done, and only the answer not.
                        if words == "commit" && code == "other_height_or_parent" {
                            is_done = true;
                        }
                    }
                }
                let _ = fs::remove_file(&filler);
            }
            let _ = fs::remove_file(dir.join("filler"));
        }
        let _ = fs::remove_file(dir.join("filler"));
        assert!(votes.values().all(|bodies| bodies.len() == 1));
        for node in NODES {
            let said = call(dir, &format!("{node} commit"), &block);
            let status: Value = call(dir, &format!("{node} status"), "").unwrap().parse().unwrap();
            assert_eq!(status["height"], json!(height), "{said:?}");
            check("supply ann", &call(dir, &format!("{node} supply ann"), "").unwrap(), height + 1);
        }
        if height == 40 {
            break;
        }
    }
    println!("full disk heights={height} taken={taken} refused={refused:?}");
}

/// Two folders of one chain with the same files of work: a link to the folder, or a copy with hard links.
#[test]
fn shared_work() {
    let mut wrong = BTreeMap::<String, u64>::new();
    let mut asked = 0;
    let since = Instant::now();
    let mut round = 0;
    while since.elapsed() < Duration::from_secs(number("BREAK_SECONDS", 20)) {
        round += 1;
        let is_link = round % 2 == 0;
        let (dir, _) = new(&format!("shared{round}"), None);
        let dir = &dir.0;
        let mut blocks = Vec::new();
        for height in 1..=12u64 {
            add::<deals::Ledger>(dir, "market", "market.deals", &format!("deposit ann {height}"));
            let block = call(dir, "a propose market", "").unwrap();
            let block = NODES.iter().fold(block, |block, node| call(dir, &format!("{node} vote"), &block).unwrap());
            NODES.iter().for_each(|node| _ = call(dir, &format!("{node} commit"), &block).unwrap());
            blocks.push(block);
        }
        // Another folder of the same node, at block 6.
        for node in ["x", "y"] {
            fs::create_dir(dir.join(node)).unwrap();
            for height in 1..=6 {
                fs::copy(dir.join(format!("a/{height}.block")), dir.join(format!("{node}/{height}.block"))).unwrap();
            }
            fs::copy(dir.join("a/genesis"), dir.join(node).join("genesis")).unwrap();
        }
        call(dir, "x status", "").unwrap();
        if is_link {
            std::os::unix::fs::symlink("../x/work", dir.join("y/work")).unwrap();
        } else {
            fs::create_dir_all(dir.join("y/work/cache")).unwrap();
            for file in fs::read_dir(dir.join("x/work")).unwrap() {
                let file = file.unwrap();
                if file.file_type().unwrap().is_file() {
                    fs::hard_link(file.path(), dir.join("y/work").join(file.file_name())).unwrap();
                }
            }
        }
        for block in &blocks[6..] {
            let mut running = vec![("commit", start(dir, "x commit", block))];
            for words in ["supply ann", "supply ann", "start", "supply ann"] {
                running.push((words, start(dir, &format!("y {words}"), "")));
            }
            for (words, child) in running {
                let Some(said) = end(child) else { panic!() };
                asked += 1;
                let how = if is_link { "link" } else { "hard links" };
                match said {
                    Ok(said) if words == "supply ann" => {
                        let said: Value = said.parse().unwrap();
                        let at = said["height"].as_u64().unwrap();
                        if said["available"]["earned"] != json!(has(at)) {
                            *wrong.entry(format!("{how}: supply of another height")).or_default() += 1;
                        }
                    }
                    Ok(_) => {}
                    Err(why) => *wrong.entry(format!("{how}: {words} refused {}", why.chars().take(60).collect::<String>())).or_default() += 1,
                }
            }
            let status: Value = call(dir, "x status", "").unwrap().parse().unwrap();
            if status["height"].as_u64().unwrap() < 7 {
                *wrong.entry("x stays behind".into()).or_default() += 1;
            }
        }
    }
    println!("shared work rounds={round} asked={asked} wrong={wrong:?}");
}

fn say(program: &str, dir: &Path, words: &str, input: &str) -> (Option<i32>, String) {
    let mut child = Command::new(program)
        .current_dir(dir)
        .args(words.split(' '))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut to, input) = (child.stdin.take().unwrap(), input.to_string());
    thread::spawn(move || _ = to.write_all(input.as_bytes()));
    let out = child.wait_with_output().unwrap();
    (out.status.code(), String::from_utf8([out.stdout, out.stderr].concat()).unwrap())
}

/// Every answer about a chain of the first version, beside that of the earlier program in WTN_CHAIN_BEFORE.
#[test]
fn first_version() {
    let Ok(before) = env::var("WTN_CHAIN_BEFORE") else { return println!("no earlier program") };
    let before = fs::canonicalize(before).unwrap().display().to_string();
    let (mut asked, mut heights) = (0, 0);
    let mut other = BTreeMap::<String, (u64, String)>::new();
    let since = Instant::now();
    let mut round = number("BREAK_OFFSET", 0);
    while since.elapsed() < Duration::from_secs(number("BREAK_SECONDS", 20)) {
        let mut dice = Dice::for_round(round);
        round += 1;
        let (dir, _) = new(&format!("first{round}"), None);
        let dir = &dir.0;
        for node in NODES {
            let mut genesis: Value = fs::read_to_string(dir.join(node).join("genesis")).unwrap().parse().unwrap();
            genesis.as_object_mut().unwrap().remove("state");
            fs::write(dir.join(node).join("genesis"), genesis.to_string()).unwrap();
        }
        // Each program has its own folder of everything.
        let [new, old] = ["new", "old"].map(|name| dir.join(name));
        for side in [&new, &old] {
            for node in NODES {
                copy(&dir.join(node), &side.join(node));
            }
        }
        for height in 1..=2 + dice.roll(4) {
            let more = ["pay ann bob 5", "season", "day", "# x\u{2028}", "offer o ann 5", "grant cy 7"];
            let statement = more[dice.roll(6) as usize];
            let mut store = Store::<deals::Ledger>::with_keys(dir.join("market/market.deals").to_str().unwrap(), dir.join("keys"));
            let _ = store.add(statement);
            store.add(&format!("deposit ann {height}")).unwrap();
            drop(store);
            let mut ask = |words: &str, input: &str| {
                asked += 1;
                let mine = say(CHAIN, &new, words, input);
                let theirs = say(&before, &old, words, input);
                let is_known = ["\"commands\":", "unknown field `more`"].iter().any(|text| mine.1.contains(text) && theirs.1.contains(text));
                if mine != theirs && !(is_known && mine.0 == theirs.0) {
                    let short = |said: &str| said.chars().take(160).collect::<String>();
                    let entry = other.entry(words.split(' ').nth(1).unwrap_or_default().into()).or_default();
                    entry.0 += 1;
                    if entry.1.is_empty() {
                        entry.1 = format!("{words} <{}>: {:?} {} / {:?} {}", short(input), mine.0, short(&mine.1), theirs.0, short(&theirs.1));
                    }
                }
                theirs.1
            };
            let head: Value = ask("a status", "").parse().unwrap();
            let head = head["head"].as_str().unwrap().to_string();
            for words in [
                "a key".to_string(),
                "a supply ann".into(),
                "a supply nobody".into(),
                format!("a supply ann {head}"),
                format!("a supply ann {}", "0".repeat(64)),
                format!("a supply-many {head} ann bob cy"),
                format!("a supply-many --compact {head} ann bob cy"),
                format!("a supply-many --compact {head}"),
                format!("a status {head}"),
                "a status x".into(),
                "a export 0".into(),
                "a export 1".into(),
                "a export 01".into(),
                "a export 99".into(),
                "a export 18446744073709551616".into(),
                "a nothing".into(),
                "a commit x".into(),
                "a propose ../nowhere".into(),
                format!("a restore back{height}"),
                format!("a restore back{height}"),
                format!("a restore back{height}x {head}"),
            ] {
                ask(&words, "");
            }
            ask(&format!("a supply-stream {head}"), "[\"ann\",\"bob\"]\n[]\nx\n[\"ann\"]");
            let mut block = ask("a propose ../market", "");
            for node in NODES {
                let wrong: Value = block.parse().unwrap();
                for _ in 0..3 {
                    let mut wrong = wrong.clone();
                    match dice.roll(9) {
                        0 => wrong["height"] = json!(height + 1),
                        1 => wrong["parent"] = json!("0"),
                        2 => wrong["events"][1] = json!(""),
                        3 => wrong["events"][1] = json!(format!("{}pay ann bob 5\n", wrong["events"][1].as_str().unwrap())),
                        4 => wrong["events"][0] = json!("need x\n"),
                        5 => wrong["votes"] = json!([["0", "0"]]),
                        6 => wrong["votes"] = json!([[head, "0".repeat(128)]]),
                        7 => wrong["more"] = json!(1),
                        _ => wrong["events"][1] = json!("offer"),
                    }
                    ask(&format!("{node} vote"), &wrong.to_string());
                    ask(&format!("{node} commit"), &wrong.to_string());
                }
                ask(&format!("{node} commit"), &block[..block.len() / 2]);
                ask(&format!("{node} commit"), &block);
                block = ask(&format!("{node} vote"), &block);
            }
            for node in NODES {
                ask(&format!("{node} commit"), &block);
                ask(&format!("{node} commit"), &block);
                ask(&format!("{node} vote"), &block);
            }
            for node in NODES {
                let name = format!("{node}/{height}.block");
                assert_eq!(fs::read(new.join(&name)).unwrap(), fs::read(old.join(&name)).unwrap());
                let name = format!("{node}/{height}.vote");
                assert_eq!(fs::read(new.join(&name)).unwrap(), fs::read(old.join(&name)).unwrap());
            }
            heights += 1;
        }
        // The same damage to both.
        let name = ["1.block", "2.block", "genesis"][dice.roll(3) as usize];
        for side in [&new, &old] {
            let file = side.join("a").join(name);
            let bytes = fs::read(&file).unwrap();
            fs::write(&file, &bytes[..bytes.len() - 9]).unwrap();
        }
        for words in ["a status", "a supply ann", "a export 1", "a propose ../market"] {
            asked += 1;
            let (mine, theirs) = (say(CHAIN, &new, words, ""), say(&before, &old, words, ""));
            assert_eq!(mine.0, theirs.0, "{words}");
        }
    }
    println!("first version asked={asked} heights={heights} rounds={round} other={other:#?}");
}

/// Who asks for the steps of old blocks and doesn't read the answer keeps the lock of the node.
#[test]
fn a_reader_that_stops_reading_stops_the_node() {
    let (dir, _) = new("slow", None);
    let dir = &dir.0;
    add::<deals::Ledger>(dir, "market", "market.deals", &format!("# {}", "x".repeat(200_000)));
    let block = call(dir, "a propose market", "").unwrap();
    let block = NODES.iter().fold(block, |block, node| call(dir, &format!("{node} vote"), &block).unwrap());
    call(dir, "a commit", &block).unwrap();
    add::<deals::Ledger>(dir, "market", "market.deals", &vec!["# y"; 3000].join("\n"));
    let block = call(dir, "a propose market", "").unwrap();
    call(dir, "b commit", &parse_first(dir)).unwrap();
    call(dir, "c commit", &parse_first(dir)).unwrap();
    let block = NODES.iter().fold(block, |block, node| call(dir, &format!("{node} vote"), &block).unwrap());
    call(dir, "a commit", &block).unwrap();
    // Nobody reads what this says.
    let mut next = start(dir, "a next 2", "");
    thread::sleep(Duration::from_millis(500));
    for words in ["a status", "a supply ann", "a vote"] {
        let mut other = start(dir, words, "");
        let since = Instant::now();
        let mut is_done = false;
        while since.elapsed() < Duration::from_secs(5) && !is_done {
            is_done = other.try_wait().unwrap().is_some();
            thread::sleep(Duration::from_millis(5));
        }
        println!("found beside `next` that nobody reads: {words} ended={is_done} after {:?}", since.elapsed());
        let _ = other.kill();
        let _ = other.wait();
    }
    let _ = next.kill();
    let _ = next.wait();
    let since = Instant::now();
    call(dir, "a status", "").unwrap();
    println!("found once that is killed: {:?}", since.elapsed());
}

fn parse_first(dir: &Path) -> String {
    call(dir, "a export 1", "").unwrap()
}
