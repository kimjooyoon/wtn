//! The released program (WTN_OLD) and this one, side by side on chains of both earlier versions: each recorded call, and
//! many more made from it. Every answer, refusal and file has to be the same.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use lines::dice::Dice;
use lines::{Value, json};

const NEW: &str = env!("CARGO_BIN_EXE_wtn-chain");

fn said(dir: &Path, exe: &str, args: &[String], input: &str) -> [String; 3] {
    let mut child = Command::new(exe)
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // One that doesn't read its input may be gone.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output().unwrap();
    let fault = String::from_utf8(out.stderr).unwrap();
    let fault = if fault.contains(r#""error":"no_command""#) { "no_command".into() } else { fault };
    [format!("{:?}", out.status.code()), String::from_utf8(out.stdout).unwrap(), fault]
}

fn files(folder: &Path, root: &Path, all: &mut BTreeMap<String, Vec<u8>>) {
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let name = path.strip_prefix(root).unwrap().to_str().unwrap().to_string();
        if path.is_dir() {
            all.insert(name.clone() + "/", vec![]);
            files(&path, root, all);
        // It names the source of the program.
        } else if !name.ends_with("work/checked") {
            all.insert(name, fs::read(&path).unwrap());
        }
    }
}

struct Pair {
    dirs: [PathBuf; 2],
    exes: [String; 2],
    count: usize,
    other: BTreeMap<String, usize>,
}

impl Pair {
    fn call(&mut self, args: &[String], input: &str) {
        let [old, new] = [0, 1].map(|i| said(&self.dirs[i], &self.exes[i], args, input));
        self.count += 1;
        if old != new {
            let short = |said: &[String; 3]| said.concat().chars().take(150).collect::<String>();
            let what = format!("{:?}: {} | {}", args.iter().take(4).collect::<Vec<_>>(), short(&old), short(&new));
            *self.other.entry(what).or_default() += 1;
        }
    }

    fn compare(&self, when: &str) {
        let all = self.dirs.each_ref().map(|dir| {
            let mut all = BTreeMap::new();
            files(dir, dir, &mut all);
            all
        });
        let names = all[0].keys().chain(all[1].keys());
        let other: Vec<_> = names.filter(|name| all[0].get(*name) != all[1].get(*name)).collect();
        assert!(other.is_empty(), "{when}: {other:?}");
    }
}

fn mutated(dice: &mut Dice, input: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(input) else { return input.chars().rev().collect() };
    match dice.roll(9) {
        0 => return input[..input.len() / 2].into(),
        1 => value["votes"] = json!([]),
        2 => value["round"] = json!(0),
        3 => value = json!({"round":0,"block":value}),
        4 => value["state"] = json!(null),
        5 => value["height"] = json!(dice.roll(5)),
        6 => {
            if let Some(votes) = value["votes"].as_array_mut() {
                votes.pop();
            }
        }
        7 => value["parent"] = json!("0".repeat(64)),
        _ => return format!(" {input} "),
    }
    value.to_string()
}

#[test]
#[ignore = "needs the released program in WTN_OLD"]
fn the_released_program_answers_the_same() {
    let old = std::env::var("WTN_OLD").unwrap();
    let root = std::env::temp_dir().join(format!("wtn-pair-{}", std::process::id()));
    let mut dice = Dice::for_round(7);
    let mut total = (0, BTreeMap::new());
    for file in ["tests/chain/v1.json", "tests/chain/v2.json"] {
        let chains: Vec<Value> = serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
        for chain in &chains {
            let _ = fs::remove_dir_all(&root);
            let dirs = ["old", "new"].map(|name| root.join(name));
            for dir in &dirs {
                fs::create_dir_all(dir.join("market")).unwrap();
                for (node, secret) in chain["secrets"].as_object().unwrap() {
                    fs::create_dir(dir.join(node)).unwrap();
                    let secret: Vec<u8> = serde_json::from_value(secret.clone()).unwrap();
                    fs::write(dir.join(node).join("validator.private"), secret).unwrap();
                    fs::write(dir.join(node).join("genesis"), chain["genesis"].as_str().unwrap()).unwrap();
                }
            }
            let mut pair = Pair { dirs, exes: [old.clone(), NEW.into()], count: 0, other: BTreeMap::new() };
            for call in chain["calls"].as_array().unwrap() {
                for (name, text) in call["market"].as_object().unwrap() {
                    pair.dirs.iter().for_each(|dir| fs::write(dir.join("market").join(name), text.as_str().unwrap()).unwrap());
                }
                let args: Vec<String> = serde_json::from_value(call["args"].clone()).unwrap();
                let input = call["input"].as_str().unwrap();
                for _ in 0..3 {
                    let mut args = args.clone();
                    if dice.roll(3) == 0 && args.len() > 1 {
                        let words = ["prepare", "learn", "round", "highest", "trail", "vote", "commit", "accuse", "status", "evidence", "certificate", "start", "next", "judge", "follow"];
                        args[1] = words[dice.roll(words.len() as u64) as usize].into();
                    }
                    if dice.roll(4) == 0 {
                        args.push(["1", "2", "0", "--rounds", "x"][dice.roll(5) as usize].into());
                    }
                    let input = mutated(&mut dice, input);
                    pair.call(&args, &input);
                }
                pair.call(&args, input);
                let node = &args[0];
                for more in [&["prepare"][..], &["learn"], &["round"], &["round", "3"], &["highest"], &["trail", "1"]] {
                    let args = [&[node.clone()], &more.iter().map(|word| word.to_string()).collect::<Vec<_>>()[..]].concat();
                    pair.call(&args, input);
                }
                pair.compare(&format!("{args:?}"));
            }
            total.0 += pair.count;
            total.1.append(&mut pair.other);
        }
    }
    // What a stranger's reader and judge say to garbage of the new form, and folders with odd names.
    let _ = fs::remove_dir_all(&root);
    println!("{} calls on each side", total.0);
    for (what, count) in &total.1 {
        println!("{count} x {what}");
    }
    assert!(total.1.is_empty(), "{} answers differ", total.1.len());
}
