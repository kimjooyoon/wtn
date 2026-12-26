//! Several nodes, a pool of all that was ever signed, dishonest ones that sign whatever is asked for, and readers.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

use super::{Key, Lab, named, sign, text};
use crate::tests::*;
use lines::dice::Dice;

fn number(name: &str, usual: usize) -> usize {
    std::env::var(name).map_or(usual, |n| n.parse().unwrap())
}

#[derive(Default)]
struct Pool {
    prepared: BTreeMap<Key, BTreeSet<usize>>,
    voted: BTreeMap<(u32, usize), BTreeSet<usize>>,
}

struct Soup<'a> {
    lab: &'a Lab,
    dir: PathBuf,
    honest: usize,
    pool: Pool,
    rounds: Vec<u32>,
    last: Vec<Option<usize>>,
    counts: BTreeMap<String, u64>,
}

impl Soup<'_> {
    fn node(&self, node: usize) -> PathBuf {
        self.dir.join(node.to_string())
    }

    fn some(&self, dice: &mut Dice, honest: Option<&BTreeSet<usize>>) -> Vec<usize> {
        let loss = [0, 0, 0, 3][dice.roll(4) as usize];
        let bad = self.honest..self.lab.keys.len();
        let mut all: Vec<_> = honest.into_iter().flatten().copied().chain(bad).filter(|_| dice.roll(10) >= loss).collect();
        if !all.is_empty() {
            let first = dice.roll(all.len() as u64) as usize;
            all.rotate_left(first);
        }
        all
    }

    fn key(&self, dice: &mut Dice) -> Key {
        if !self.pool.prepared.is_empty() && dice.roll(5) > 0 {
            // The most wanted one, or any.
            let mut some: Vec<_> = self.pool.prepared.iter().map(|(key, by)| (by.len(), *key)).collect();
            some.sort();
            let from = if dice.roll(2) == 0 { some.len() - 1 } else { dice.roll(some.len() as u64) as usize };
            return some[from].1;
        }
        let of = |dice: &mut Dice| self.rounds[dice.roll(self.rounds.len() as u64) as usize];
        let since = (dice.roll(2) == 0).then(|| of(dice));
        (of(dice), dice.roll(self.lab.ids.len() as u64) as usize, since)
    }

    fn sheet(&self, dice: &mut Dice, key: Key) -> Value {
        let mut prepares = self.some(dice, self.pool.prepared.get(&key));
        let proposer = self.lab.proposer(2, key.0 as usize % self.lab.keys.len());
        if proposer >= self.honest && !prepares.contains(&proposer) {
            prepares.push(proposer);
        }
        let votes = self.some(dice, self.pool.voted.get(&(key.0, key.1)));
        let proof = key.2.filter(|_| dice.roll(8) > 0).map(|since| {
            let of: Vec<_> = self.pool.prepared.keys().filter(|it| (it.0, it.1) == (since, key.1)).collect();
            let earlier = if of.is_empty() { None } else { of[dice.roll(of.len() as u64) as usize].2 };
            let key = (since, key.1, earlier);
            self.lab.ready(key, &self.some(dice, self.pool.prepared.get(&key)))
        });
        let mut sheet = self.lab.sheet(key, &prepares, &votes, proof);
        if dice.roll(12) == 0 {
            // One signature of another kind, or of somebody else.
            let last = self.lab.keys.len() - 1;
            let mut other = vec![json!([self.lab.who[0], "0".repeat(128)])];
            if last >= self.honest {
                other.extend([self.lab.vote(last, key.0, key.1), self.lab.prepare(last, (key.0, key.1, Some(0)))]);
            }
            let other = other[dice.roll(other.len() as u64) as usize].clone();
            let place = if dice.roll(2) == 0 { &mut sheet["prepares"] } else { &mut sheet["block"]["votes"] };
            place.as_array_mut().unwrap().push(other);
        }
        sheet
    }

    fn call(&mut self, dice: &mut Dice, node: usize, words: &str, given: &Value, may_end: bool) -> Option<Said> {
        let ends = may_end && dice.roll(5) == 0;
        KILL_AT.set(if ends { MARKS.get() + 1 + dice.roll(20) } else { 0 });
        let path = self.node(node);
        let given = given.to_string();
        let said = catch_unwind(AssertUnwindSafe(|| call(&path, words, &given)));
        KILL_AT.set(0);
        let word = words.split(' ').next().unwrap().to_string();
        let what = match &said {
            Err(_) => "ended".into(),
            Ok(Ok(_)) => "ok".into(),
            Ok(Err(why)) => why["error"].as_str().unwrap().to_string(),
        };
        assert!(!["damaged_rounds", "damaged_evidence", "two_finalized_heads", "io"].contains(&&*what), "{words}: {what}");
        *self.counts.entry(format!("{word} {what}")).or_default() += 1;
        let said = said.ok()?;
        if let Ok(said) = &said
            && ["propose", "prepare", "vote"].contains(&&*word)
        {
            let said: Value = said.parse().unwrap();
            let round = said["round"].as_u64().unwrap() as u32;
            let since = said["since"].as_u64().map(|it| it as u32);
            let block = self.lab.blocks.iter().position(|it| it["events"] == said["block"]["events"]).unwrap();
            if word == "vote" {
                assert!(said["block"]["votes"].as_array().unwrap().contains(&self.lab.vote(node, round, block)));
                self.pool.voted.entry((round, block)).or_default().insert(node);
            } else {
                assert!(said["prepares"].as_array().unwrap().contains(&self.lab.prepare(node, (round, block, since))));
                self.pool.prepared.entry((round, block, since)).or_default().insert(node);
            }
        }
        Some(said)
    }

    /// `Follows`, over everything that an honest one has ever signed, whether anybody got it or not.
    fn check(&self) {
        let needed = self.lab.keys.len() * 2 / 3 + 1 - (self.lab.keys.len() - self.honest);
        let is_ready = |r: u32, x: usize| self.pool.prepared.iter().any(|(key, by)| (key.0, key.1) == (r, x) && by.len() >= needed);
        for node in 0..self.honest {
            let prepared: Vec<Key> = self.pool.prepared.iter().filter(|(_, by)| by.contains(&node)).map(|(key, _)| *key).collect();
            let voted: Vec<_> = self.pool.voted.iter().filter(|(_, by)| by.contains(&node)).map(|(key, _)| *key).collect();
            for a in &prepared {
                assert!(prepared.iter().all(|b| a.0 != b.0 || a == b), "{prepared:?}");
                assert!(a.2.is_none_or(|p| p < a.0 && is_ready(p, a.1)), "{prepared:?}");
                assert!(voted.iter().all(|(r, x)| *r >= a.0 || *x == a.1 || a.2.is_some_and(|p| p >= *r)), "{prepared:?} {voted:?}");
            }
            assert!(voted.iter().all(|(r, x)| is_ready(*r, *x)), "{voted:?}");
        }
        let finals: BTreeSet<_> = self.pool.voted.iter().filter(|(_, by)| by.len() >= needed).map(|(key, _)| key.1).collect();
        let taken: BTreeSet<_> = self.last.iter().flatten().copied().collect();
        assert!(finals.len() <= 1 && taken.is_subset(&finals), "{finals:?} {taken:?}");
    }

    fn step(&mut self, dice: &mut Dice) {
        let node = dice.roll(self.honest as u64) as usize;
        if self.last[node].is_some() {
            return;
        }
        let key = self.key(dice);
        match dice.roll(12) {
            0 | 1 => {
                let now = value(call(self.node(node), "status", ""))["round"].as_u64().unwrap() as u32;
                let to = if dice.roll(3) == 0 { self.rounds[dice.roll(self.rounds.len() as u64) as usize] } else { now + u32::from(now + 1 < u32::MAX - 8) };
                self.call(dice, node, &format!("round {to}"), &json!(0), true);
            }
            2 | 3 => {
                let market = self.lab.net.dir.join(format!("m{}", dice.roll(self.lab.ids.len() as u64)));
                self.call(dice, node, &format!("propose {}", market.display()), &json!(0), true);
            }
            4..=6 => {
                let now = value(call(self.node(node), "status", ""))["round"].as_u64().unwrap() as u32;
                let own: Vec<_> = self.pool.prepared.keys().filter(|key| key.0 == now).copied().collect();
                let key = if own.is_empty() || dice.roll(4) == 0 { (now, key.1, key.2) } else { own[dice.roll(own.len() as u64) as usize] };
                let sheet = self.sheet(dice, key);
                self.call(dice, node, "prepare", &sheet, true);
            }
            word => {
                let word = ["vote", "vote", "learn", "commit", "commit"][word as usize - 7];
                let sheet = self.sheet(dice, key);
                self.call(dice, node, word, &sheet, true);
                if value(call(self.node(node), "status", ""))["height"] == 2 {
                    self.last[node] = Some(key.1);
                }
            }
        }
        self.check();
    }

    /// One good round.
    fn finish(&mut self, dice: &mut Dice) {
        let open: Vec<_> = (0..self.honest).filter(|node| self.last[*node].is_none()).collect();
        let now = |soup: &Self, node| value(call(soup.node(node), "status", ""))["round"].as_u64().unwrap() as u32;
        if let Some(done) = (0..self.honest).find(|node| self.last[*node].is_some()) {
            let block: Value = call(self.node(done), "export 2", "").unwrap().parse().unwrap();
            for node in open {
                self.call(dice, node, "commit", &block, false).unwrap().unwrap();
                self.last[node] = self.last[done];
            }
        } else {
            let first = open.iter().map(|node| now(self, *node)).max().unwrap() + 1;
            let round = (first..).find(|round| self.lab.proposer(2, *round as usize % self.lab.keys.len()) < self.honest).unwrap();
            let by = self.lab.proposer(2, round as usize % self.lab.keys.len());
            for node in &open {
                if let Ok(sheet) = call(self.node(*node), "highest", "") {
                    self.call(dice, by, "learn", &sheet.parse().unwrap(), false).unwrap().unwrap();
                }
            }
            open.iter().for_each(|node| _ = self.call(dice, *node, &format!("round {round}"), &json!(0), false).unwrap().unwrap());
            let mut sheet = self.call(dice, by, &format!("propose {}", self.lab.net.dir.join("m0").display()), &json!(0), false).unwrap().unwrap();
            for word in ["prepare", "vote", "commit"] {
                for node in &open {
                    let said = self.call(dice, *node, word, &sheet.parse().unwrap(), false).unwrap().unwrap();
                    if word != "commit" {
                        sheet = said;
                    }
                }
            }
            let sheet: Value = sheet.parse().unwrap();
            let block = self.lab.blocks.iter().position(|it| it["events"] == sheet["block"]["events"]).unwrap();
            open.iter().for_each(|node| self.last[*node] = Some(block));
        }
        self.check();
        let heads: BTreeSet<_> = (0..self.honest).map(|node| value(call(self.node(node), "status", ""))["head"].to_string()).collect();
        assert_eq!(heads.len(), 1);
    }
}

/// Rounds near zero and near the last number there is, with ends of the program at any write.
#[test]
#[ignore = "long"]
fn held_one_good_round_ends_whatever_came_before() {
    IN_MEMORY.set(true);
    std::panic::set_hook(Box::new(|why| {
        if !why.payload().is::<i32>() {
            eprintln!("{why}");
        }
    }));
    let (plays, first, seconds) = (number("BREAK_PLAYS", 200), number("BREAK_FIRST", 0), number("BREAK_SECONDS", 600));
    let labs: Vec<_> = [(4, 3), (7, 5), (3, 3), (5, 4)].map(|(n, honest)| (Lab::new(&format!("soup{n}"), n, 2), honest)).into();
    let mut counts = BTreeMap::<String, u64>::new();
    let (start, mut played, mut early) = (Instant::now(), 0, 0);
    for play in first..first + plays {
        if start.elapsed().as_secs() > seconds as u64 {
            break;
        }
        let mut dice = Dice::for_round(play as u64);
        let (lab, honest) = &labs[[0, 0, 1, 2, 3][play % 5]];
        let dir = lab.net.dir.join(format!("play{play}"));
        (0..*honest).for_each(|node| copy(&lab.net.nodes[node], &dir.join(node.to_string())));
        let high = u32::MAX - 20;
        let rounds = if dice.roll(3) == 0 { vec![0, 1, 2, high, high + 1, high + 2] } else { vec![0, 1, 2, 3, 4] };
        let mut soup = Soup { lab, dir: dir.clone(), honest: *honest, pool: Pool::default(), rounds, last: vec![None; *honest], counts: BTreeMap::new() };
        (0..60).for_each(|_| soup.step(&mut dice));
        early += usize::from(soup.last.iter().any(Option::is_some));
        soup.finish(&mut dice);
        soup.counts.into_iter().for_each(|(what, n)| *counts.entry(what).or_default() += n);
        fs::remove_dir_all(dir).unwrap();
        played += 1;
    }
    println!("{played} plays from {first}, {early} with a final block before the last round, {:?}\n{counts:?}", start.elapsed());
}

/// A reader is given certificates that aren't one: of two rounds, of prepares, of another round, height, chain or version.
#[test]
#[ignore = "long"]
fn held_readers_take_only_votes_of_one_round() {
    let lab = Lab::new("readers", 4, 2);
    let node = &lab.net.nodes[0];
    let all = [0, 1, 2, 3];
    let start: Value = value(call(node, "start 1", ""));
    lab.call(0, "commit", &lab.sheet((3, 0, None), &all, &[1, 2, 3], None)).unwrap();
    let (good, next) = (value(call(node, "start 2", "")), call(node, "next 2", "").unwrap());
    let follow = |start: &Value, next: &str| call("-", &format!("follow {}", lab.pin), &format!("{start}\n{next}"));
    assert_eq!(value(follow(&start, &next))["height"], 2);
    assert_eq!(value(follow(&good, ""))["height"], 2);
    let (line, steps) = next.split_once('\n').unwrap();
    let block: Value = line.parse().unwrap();
    let id = &lab.ids[0];
    let v3 = |value: Value| text(&json!(["wtn-chain-v3", value]));
    let of = |texts: &[String]| -> Value { texts.iter().enumerate().map(|(i, it)| json!([lab.who[i], sign(&lab.keys[i], it)])).collect::<Vec<_>>().into() };
    let vote = |round: Value| v3(json!(["vote", lab.pin, 2, round, id]));
    let same = |text: String| of(&[text.clone(), text.clone(), text.clone(), text]);
    let short = |value: Value, by: usize| Value::from(value.as_array().unwrap()[..by].to_vec());
    let mut bad: Vec<(&str, Value, Value)> = vec![
        ("two rounds", json!(3), of(&[vote(json!(3)), vote(json!(3)), vote(json!(2)), vote(json!(2))])),
        ("another round", json!(2), same(vote(json!(3)))),
        ("round as text", json!("3"), same(vote(json!(3)))),
        ("round is null", json!(null), same(vote(json!(3)))),
        ("round of null", json!(0), same(vote(json!(null)))),
        ("prepares", json!(3), same(v3(json!(["prepare", lab.pin, 2, 3, id, null])))),
        ("prepares without since", json!(3), same(v3(json!(["prepare", lab.pin, 2, 3, id])))),
        ("the plain id", json!(3), same(id.clone())),
        ("of the second version", json!(3), same(text(&json!(["wtn-chain-v2", ["vote", lab.pin, 2, 3, id]])))),
        ("another chain", json!(3), same(v3(json!(["vote", "0".repeat(64), 2, 3, id])))),
        ("another height", json!(3), same(v3(json!(["vote", lab.pin, 3, 3, id])))),
        ("another block", json!(3), same(v3(json!(["vote", lab.pin, 2, 3, lab.ids[1]])))),
        ("too few", json!(3), short(same(vote(json!(3))), 2)),
        ("nobody", json!(3), json!([])),
    ];
    let good_votes = short(same(vote(json!(3))), 3);
    let twice = json!([good_votes[0], good_votes[0], good_votes[1], good_votes[1]]);
    bad.push(("twice the same", json!(3), twice));
    let mut count = 0;
    for (what, round, votes) in &bad {
        let mut other = good.clone();
        (other["certificate"]["round"], other["certificate"]["block"]["votes"]) = (round.clone(), votes.clone());
        let mut body = block.clone();
        (body["round"], body["block"]["votes"]) = (round.clone(), votes.clone());
        let mut plain = good.clone();
        plain["certificate"] = other["certificate"]["block"].clone();
        let answers = [
            follow(&other, ""),
            follow(&plain, ""),
            follow(&start, &format!("{body}\n{steps}")),
            follow(&start, &format!("{}\n{steps}", body["block"])),
            call(&lab.net.nodes[1], "commit", &body.to_string()),
            call(&lab.net.nodes[1], "commit", &body["block"].to_string()),
        ];
        println!("{what}: {:?}", answers.each_ref().map(|said| said.as_ref().map_or_else(|why| why["error"].to_string(), |_| "TAKEN".into())));
        assert!(answers.iter().all(|said| said.is_err()), "{what}");
        count += answers.len();
    }
    println!("{count} refused");
    call(&lab.net.nodes[1], "commit", line).unwrap();
}

/// Every signature of somebody who followed the rules on this chain, on another with the same keys and on one of the second
/// version, under every label that evidence can give it, two at a time.
#[test]
#[ignore = "long"]
fn held_no_label_turns_honest_signatures_into_evidence() {
    let lab = Lab::new("labels", 4, 2);
    let who = &lab.who[0];
    let v3 = |value: Value| text(&json!(["wtn-chain-v3", value]));
    // Kept x in 0, moved on to y by a certificate of round 1, on this chain; the other blocks on others and heights.
    let other = "1".repeat(64);
    let (x, y) = (&lab.ids[0], &lab.ids[1]);
    let mut texts = vec![];
    for (chain, height, x, y) in [(&lab.pin, 2, x, y), (&lab.pin, 3, y, x), (&other, 2, y, x)] {
        texts.extend([
            v3(json!(["prepare", chain, height, 0, x, null])),
            v3(json!(["vote", chain, height, 0, x])),
            v3(json!(["prepare", chain, height, 1, x, 0])),
            v3(json!(["prepare", chain, height, 2, y, 1])),
            v3(json!(["vote", chain, height, 2, y])),
            v3(json!(["prepare", chain, height, 3, y, 2])),
        ]);
    }
    texts.extend([x.clone(), y.clone()]);
    let signatures: Vec<_> = texts.iter().map(|text| sign(&lab.keys[0], text)).collect();
    let judge = format!("judge {}", lab.pin);
    let genesis = lab.genesis();
    let sinces = [json!("absent"), json!(null), json!(0), json!(1), json!(2)];
    let mut labels = vec![];
    for round in 0..4 {
        for block in [x, y] {
            for signature in &signatures {
                for since in &sinces {
                    let mut label = json!({"round":round,"block":block,"signature":signature});
                    if since != "absent" {
                        label["since"] = since.clone();
                    }
                    labels.push(label);
                }
            }
        }
    }
    // First alone: a label that isn't what was signed never gets further. Beside it one that shows a fault if it were.
    let (mut right, mut tried) = (vec![], 0);
    for (i, label) in labels.iter().enumerate() {
        for height in [2, 3] {
            let given = json!({"genesis":genesis,"height":height,"broke":[[who, {"twice":[label, label]}]]});
            tried += 1;
            let why = call("-", &judge, &given.to_string()).unwrap_err();
            match why["error"].as_str().unwrap() {
                "no_fault" => right.push((i, height)),
                "invalid_vote" => {}
                other => panic!("{other} {why}"),
            }
        }
    }
    let votes: Vec<_> = (0..4)
        .flat_map(|round| [x, y].map(|block| (round, block)))
        .flat_map(|(round, block)| signatures.iter().map(move |it| json!({"round":round,"block":block,"signature":it})))
        .collect();
    for (i, height) in &right {
        for (j, other) in &right {
            let at = if tried % 2 == 0 { height } else { other };
            let given = json!({"genesis":genesis,"height":at,"broke":[[who, {"twice":[labels[*i], labels[*j]]}]]});
            assert!(call("-", &judge, &given.to_string()).is_err(), "{given}");
            tried += 1;
        }
        for vote in &votes {
            let given = json!({"genesis":genesis,"height":height,"broke":[[who, {"left":[vote, labels[*i]]}]]});
            assert!(call("-", &judge, &given.to_string()).is_err(), "{given}");
            tried += 1;
        }
    }
    println!("{} labels that fit, {tried} tried", right.len());
}

/// A finalized block of the other side, with one bad signature beside its good votes, isn't noticed as a fork.
#[test]
#[ignore = "long"]
fn seen_a_bad_prepare_beside_good_votes_hides_the_fork() {
    let lab = Lab::new("hides", 4, 2);
    let all = [0, 1, 2, 3];
    lab.call(0, "commit", &lab.sheet((0, 0, None), &all, &all, None)).unwrap();
    let mut sheet = lab.sheet((0, 1, None), &all, &all, None);
    sheet["prepares"][0][1] = "0".repeat(128).into();
    println!("{:?}", lab.call(0, "commit", &sheet));
    println!("faults: {}", value(call(&lab.net.nodes[0], "status", ""))["faults"]);
}

/// How long evidence takes: as many different certificates as fit, and then each command after it.
#[test]
#[ignore = "long"]
fn seen_what_long_evidence_costs() {
    let lab = Lab::new("costs", 4, 2);
    let bad = [1, 2, 3];
    lab.call(0, "commit", &lab.sheet((9, 0, None), &bad, &bad, None)).unwrap();
    let usual = Instant::now();
    call(&lab.net.nodes[0], "status", "").unwrap();
    let usual = usual.elapsed();
    let one = lab.ready((10, 0, None), &bad).to_string().len() + 1;
    let many: Vec<_> = (0..(LIMIT as usize - 20_000) / one).map(|i| lab.ready((10 + i as u32, 0, None), &bad)).collect();
    let fork = lab.fork(lab.trail(9, 0, &bad, &many), lab.trail(9, 1, &bad, &[]));
    let start = Instant::now();
    let said = value(call(&lab.net.nodes[0], "accuse", &fork));
    let accused = start.elapsed();
    let start = Instant::now();
    call(&lab.net.nodes[0], "status", "").unwrap();
    println!("{} certificates, {} bytes, {} named: accuse {accused:?}, then status {:?}, before {usual:?}", many.len(), fork.len(), named(&said), start.elapsed());
}

/// Two at once, with one block each.
#[test]
#[ignore = "long"]
fn held_two_at_once_sign_one_block() {
    let lab = Lab::new("once", 4, 2);
    let node = &lab.net.nodes[0];
    let mut both = 0;
    for round in (0..200).filter(|round| lab.proposer(2, *round) != 0) {
        call(node, &format!("round {round}"), "").unwrap();
        let by = lab.proposer(2, round);
        let given = [0, 1].map(|x| lab.sheet((round as u32, x, None), &[by], &[], None).to_string());
        let said: Vec<_> = std::thread::scope(|scope| {
            let all = given.each_ref().map(|given| {
                scope.spawn(move || {
                    IN_MEMORY.set(true);
                    call(node, "prepare", given).is_ok()
                })
            });
            all.into_iter().map(|it| it.join().unwrap()).collect()
        });
        assert_eq!(said.iter().filter(|it| **it).count(), 1, "{round}");
        both += 1;
    }
    println!("{both} times");
}

/// The last number is a round from which nobody goes on, and a cut proposal is never written again.
#[test]
#[ignore = "long"]
fn seen_what_ends_a_height_for_a_node() {
    let lab = Lab::new("ends", 4, 2);
    let node = &lab.net.nodes[0];
    let known = lab.sheet((0, 0, None), &[1, 2, 3], &[], None);
    lab.call(0, "learn", &known).unwrap();
    let path = node.join(format!("2.rounds/{}.proposed", lab.ids[0]));
    let whole = fs::read(&path).unwrap();
    fs::write(&path, &whole[..9]).unwrap();
    println!("status ok: {}", call(node, "status", "").is_ok());
    println!("highest: {:?}", call(node, "highest", ""));
    println!("learn again ok: {}, then highest: {:?}", lab.call(0, "learn", &known).is_ok(), call(node, "highest", ""));
    let round = (1..5).find(|round| lab.proposer(2, *round) == 0).unwrap();
    call(node, &format!("round {round}"), "").unwrap();
    println!("propose: {:?}", call(node, &format!("propose {}", lab.net.dir.join("m0").display()), ""));
    call(node, "round 4294967295", "").unwrap();
    println!("after the last round: {:?}, and next is {}", call(node, "round", ""), value(call(node, "status", ""))["next"]);
}
