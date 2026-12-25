//! The adversary of v2: random chains against a replay of the whole ledger, changed streams, changed folders.
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use deals::{EVENTS, Holder, LINE_BYTES, Ledger, Phase};
use lines::dice::{Dice, rounds};
use lines::{Signer as By, Text, events};
use sha2::{Digest, Sha256};

use super::*;
use crate::light::Start;

fn env(name: &str, or: u64) -> u64 {
    std::env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(or)
}

const PEOPLE: [&str; 5] = ["u0", "u1", "u2", "u3", "u4"];

struct World {
    dir: PathBuf,
    node: PathBuf,
    validators: Vec<SigningKey>,
    chain: Chain,
    keys: HashMap<String, SigningKey>,
    ledger: Ledger,
    texts: [String; 2],
    above: Sha256,
    /// Height, head, state, checkpoint and texts after each block; the first is before all.
    after: Vec<(String, State, String, [usize; 2])>,
    blocks: Vec<String>,
    serial: u64,
    /// How a line is written that says the same: its signature in capitals, and one or two `\r` at its end.
    style: u64,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn secret(name: &str) -> SigningKey {
    SigningKey::from_bytes(&Sha256::digest(name).into())
}

fn sign(key: &SigningKey, above: &Sha256, statement: &str) -> String {
    let message = [b"kimjooyoon/lines 1\n", above.clone().finalize().as_slice(), statement.as_bytes()].concat();
    format!("{statement} ~{}", lines::to_hex(&key.sign(&message).to_bytes()))
}

fn public_hex(key: &SigningKey) -> String {
    lines::to_hex(key.verifying_key().as_bytes())
}

/// What a replay of the whole ledger says, with nothing of the chain in it.
fn replayed(dir: &Path, text: &str) -> std::result::Result<(String, String), String> {
    let file = dir.join("whole");
    fs::write(&file, text).unwrap();
    let mut store = Store::<Ledger>::with_keys(file.to_str().unwrap(), dir.join("nokeys"));
    let ledger = store.read()?;
    let holder = Holder::of(ledger, text).map_err(|why| format!("holder: {why:?}"))?;
    let at = holder.checkpoint();
    assert!(at.is_finished(), "a whole ledger that is not finished");
    Ok((at.hash(), BASE64_STANDARD.encode(at.bytes())))
}

impl World {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wtn-break-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let node = dir.join("node");
        fs::create_dir_all(&node).unwrap();
        let validators: Vec<_> = (0..3).map(|i| secret(&format!("validator {i}"))).collect();
        fs::write(node.join("validator.private"), validators[0].to_bytes()).unwrap();
        let keys: HashMap<_, _> = PEOPLE.iter().map(|who| (who.to_string(), secret(who))).collect();
        let first = format!("key u0 {} 00", public_hex(&keys["u0"]));
        let first = sign(&keys["u0"], &Sha256::new(), &first) + "\n";
        let genesis = Genesis {
            validators: validators.iter().map(public_hex).collect(),
            roots: [first.clone(), first.clone()],
            fixed: None,
            state: Some(STATE.into()),
        };
        fs::write(node.join("genesis"), serde_json::to_vec(&genesis).unwrap()).unwrap();
        let chain = Chain::new(genesis).unwrap();
        let ledger = Ledger::new(Text::Memory(String::new()));
        let before = (chain.id.clone(), State::default(), String::new(), [0, 0]);
        let above = Sha256::new_with_prefix(&first);
        let (texts, after) = ([first.clone(), first], vec![before]);
        let mut world =
            Self { dir, node, validators, chain, keys, ledger, texts, above, after, blocks: vec![], serial: 0, style: 0 };
        for who in &PEOPLE[1..] {
            let line = format!("key {who} {} 0", public_hex(&world.keys[*who]));
            assert!(world.add(&line));
        }
        world
    }

    /// The line as whoever has to would sign it here.
    fn signed(&self, statement: &str) -> String {
        let words: Vec<_> = statement.split('#').next().unwrap().split_whitespace().collect();
        let who = match words.first() {
            None => return statement.into(),
            Some(&"key") => "u0".to_string(),
            _ => match events::signer(&EVENTS, statement) {
                By::Nobody => return statement.into(),
                By::Admin => "u0".into(),
                By::Name(name) => name.into(),
            },
        };
        match self.keys.get(&who) {
            Some(key) => sign(key, &self.above, statement),
            None => statement.into(),
        }
    }

    fn write(&mut self, line: &str) {
        self.above.update(line);
        self.above.update("\n");
        self.texts[1] += line;
        self.texts[1] += "\n";
    }

    /// Only what the ledger takes gets in.
    fn add(&mut self, statement: &str) -> bool {
        let line = self.signed(statement);
        if line == statement && lines::split_signature(&line).1.is_some() {
            return false;
        }
        let is_key = statement.split_whitespace().next() == Some("key");
        if !is_key && self.ledger.add(self.texts[1].len() as u64, statement).is_err() {
            return false;
        }
        self.ledger.settle();
        let mut line = line;
        if self.style & 1 > 0 && let Some((statement, signature)) = line.rsplit_once(" ~").filter(|_| lines::split_signature(&line).1.is_some()) {
            line = format!("{statement} ~{}", signature.to_uppercase());
        }
        line += ["", "\r", "\r\r"][(self.style >> 1) as usize % 3];
        self.write(&line);
        true
    }

    fn last(&self) -> &(String, State, String, [usize; 2]) {
        self.after.last().unwrap()
    }

    fn vote(&self, block: &mut Block) -> String {
        let id = block.certificate().unwrap().id().unwrap();
        block.votes = self
            .validators
            .iter()
            .map(|key| (public_hex(key), lines::to_hex(&key.sign(id.as_bytes()).to_bytes())))
            .collect();
        id
    }

    /// What isn't in a block yet, with the state that a replay of all has.
    fn next(&self, texts: &[String; 2]) -> std::result::Result<(Block, String), String> {
        let (head, .., lengths) = self.last();
        let (deals, checkpoint) = replayed(&self.dir, &texts[1])?;
        let needs = (texts[0].len() as u64, lines::to_hex(&Sha256::digest(&texts[0])));
        let state = Some(State { genesis: self.chain.id.clone(), needs, deals });
        let events = [texts[0][lengths[0]..].to_string(), texts[1][lengths[1]..].to_string()];
        let height = self.after.len() as u64;
        Ok((Block { height, parent: head.clone(), state, events, votes: vec![] }, checkpoint))
    }

    fn commit(&mut self) {
        let texts = self.texts.clone();
        let (mut block, checkpoint) = self.next(&texts).unwrap();
        let id = self.vote(&mut block);
        let state = block.state.clone().unwrap();
        let block = serde_json::to_string(&block).unwrap();
        let said = call(&self.node, "commit", &block);
        assert!(said.is_ok(), "{said:?}\n{}", self.texts[1]);
        self.after.push((id, state, checkpoint, texts.each_ref().map(String::len)));
        self.blocks.push(block);
    }

    /// Whether this is the start that a replay leads to at its height.
    fn is_true(&self, start: &Value) -> bool {
        let start: Start = serde_json::from_value(start.clone()).unwrap();
        let start = serde_json::to_value(start).unwrap();
        let height = start["certificate"]["height"].as_u64().unwrap() as usize;
        let Some((id, state, checkpoint, lengths)) = self.after.get(height) else { return false };
        let certificate: Certificate = serde_json::from_value(start["certificate"].clone()).unwrap();
        let needs = Sha256::new_with_prefix(&self.texts[0][..lengths[0]]);
        use sha2::digest::common::hazmat::SerializableState;
        certificate.id().unwrap() == *id
            && certificate.state.as_ref() == Some(state)
            && start["checkpoint"] == json!(checkpoint)
            && start["needs"] == json!(BASE64_STANDARD.encode(needs.serialize()))
    }
}

fn pick<'a, T>(dice: &mut Dice, from: &'a [T]) -> &'a T {
    &from[dice.roll(from.len() as u64) as usize]
}

/// Statements that are often right.
fn statement(dice: &mut Dice, world: &World) -> String {
    let ledger = &world.ledger;
    let known = ledger.claims();
    let ids: Vec<_> = known.iter().collect();
    let (a, b) = (*pick(dice, &PEOPLE), *pick(dice, &PEOPLE));
    let new = format!("c{}", dice.roll(60));
    let n = [1 + dice.roll(60), 1 + dice.roll(60), 1 + dice.roll(2000), 1_000_000_000][dice.roll(4) as usize];
    let proof = match dice.roll(3) {
        0 => format!("check-{}", deals::hash(b"has 1")),
        _ => format!("sha256-{}", deals::hash(b"1")),
    };
    if !ids.is_empty() && dice.roll(3) > 0 {
        let (id, claim) = *pick(dice, &ids);
        let party = |right: &str, dice: &mut Dice| match right.is_empty() || dice.roll(6) == 0 {
            true => pick(dice, &PEOPLE).to_string(),
            false => right.to_string(),
        };
        let (payer, by) = (party(&claim.payer, dice), party(&claim.by, dice));
        let judge = *pick(dice, &PEOPLE[2..]);
        return match (claim.phase, dice.roll(8)) {
            (Phase::Offered, 0) => format!("cancel {id} {payer}"),
            (Phase::Offered, 1) => format!("cancel {id} {by}"),
            (Phase::Offered, 2..=4) if !claim.proof.is_empty() => format!("prove {id} {by} 31"),
            (Phase::Offered, 5..=7) if !claim.proof.is_empty() => {
                let closes = ledger.day + 1 + dice.roll(4);
                let fund = format!("f{}", dice.roll(3));
                let [target, closes, due] = match ledger.fund(&fund) {
                    Some(fund) => [fund.target, fund.closes, fund.due],
                    None => [1 + dice.roll(60), closes, closes + 1 + dice.roll(4)],
                };
                format!("join {id} {} {fund} {target} {closes} {due} {}", claim.payer, claim.reward.earned)
            }
            (Phase::Offered, _) => format!("claim {id} {by}"),
            (Phase::Open, 0..=2) => format!("dispute {id} {payer}"),
            (Phase::Open, 3) => format!("dispute {id} {a}"),
            (Phase::Open, 4) => format!("accept {id} {payer}"),
            (Phase::Disputed, 0..=2) => format!("refute {id} {judge}"),
            (Phase::Disputed, 3..=5) => format!("clear {id} {judge}"),
            (Phase::Disputed, 6) => format!("accept {id} {payer}"),
            (Phase::Funding, 0..=5) => format!("reserve f{} {a} r{}", dice.roll(3), dice.roll(20)),
            (Phase::Funding, _) => format!("cancel {id} {payer}"),
            (Phase::Paid, 0..=3) => {
                let next = ids.iter().find(|(_, c)| c.phase == Phase::Offered && c.proof == claim.proof);
                next.map_or("day".into(), |(next, _)| format!("reuse {next} {} {id}", claim.by))
            }
            _ => "day".into(),
        };
    }
    match dice.roll(24) {
        0..=2 => format!("grant {a} {}", n.min(9000)),
        3..=5 => format!("deposit {a} {n}"),
        6 => format!("deposit {a} {n} {new}"),
        7 => format!("pay {a} {b} {n}"),
        8 => format!("pay {a} {b} {n} {new}"),
        9 => format!("withdraw {a} {n}"),
        10..=12 => format!("offer {new} {a} {n}"),
        13 => format!("offer {new} {a} {n} {b}"),
        14..=17 => format!("offer {new} {a} {n} {proof}"),
        18 => format!("judge {}", pick(dice, &PEOPLE[2..])),
        19 => "season".into(),
        20 => format!("check {}", hex("has 1")),
        21 => format!("offer {new} {a} {n} {b} {proof}"),
        _ => "day".into(),
    }
}

const SPACES: [&str; 10] =
    [" ", "  ", "\t", "\u{2003}", "\u{a0}", "\u{85}", "\u{b}", "\u{3000}", "\u{2028}", "\r"];

/// The same words, or nothing at all, in a way that somebody may read in another way.
fn dressed(dice: &mut Dice, statement: &str) -> String {
    let mut out = String::new();
    if dice.roll(3) == 0 {
        out += *pick(dice, &SPACES);
    }
    for (i, word) in statement.split(' ').enumerate() {
        if i > 0 {
            out += if dice.roll(4) == 0 { *pick(dice, &SPACES) } else { " " };
        }
        out += word;
    }
    match dice.roll(12) {
        0 => out += " # remark",
        1 => out += "#\0\u{feff}가",
        2 => out += *pick(dice, &SPACES),
        3 => out += &" ".repeat((LINE_BYTES - 131).saturating_sub(out.len()) + dice.roll(4) as usize),
        4 => out += &format!("# ~{}", "0".repeat(128)),
        5 => out += &format!("#{}", "~".repeat(20)),
        _ => {}
    }
    out
}

fn nothing(dice: &mut Dice) -> String {
    match dice.roll(9) {
        0 => String::new(),
        1 => "\r".into(),
        2 => " \t\u{2003}".into(),
        3 => "#\0".into(),
        4 => format!("#{}", "x".repeat(LINE_BYTES - 2 + dice.roll(4) as usize)),
        5 => "# key u9 00 00".into(),
        6 => "\u{2028}# season".into(),
        7 => "   # pay u0 u1 5\r\r".into(),
        _ => "#".into(),
    }
}

/// Lines that no ledger takes, whatever came before.
fn wrong(dice: &mut Dice, world: &World) -> String {
    let good = world.signed("deposit u1 5");
    let (statement, signature) = good.rsplit_once(" ~").unwrap();
    match dice.roll(14) {
        0 => format!(" ~{signature}"),
        1 => format!("# x ~{signature}"),
        2 => format!("{statement} ~{signature} "),
        3 => format!("{statement}  ~{signature}"),
        4 => statement.into(),
        5 => format!("{statement}\r ~{signature}"),
        6 => format!("{statement} ~{signature}0"),
        7 => format!("key u1 {} 0", public_hex(&world.keys["u1"])),
        8 => world.signed("key u1 00 0"),
        9 => world.signed("season x"),
        10 => "\0".into(),
        11 => "\u{feff}day".into(),
        12 => world.signed("deposit u1 0"),
        _ => world.signed("pay u1 u1 5"),
    }
}

/// [blocks, lines, long lines, refused blocks, followed streams, not covered, changed streams, taken streams]
fn chain_round(round: u64, dice: &mut Dice) -> [u64; 8] {
    let round = round + env("BREAK_OFFSET", 0);
    if env("BREAK_OFFSET", 0) > 0 {
        *dice = Dice::for_round(round);
    }
    let mut counts = [0; 8];
    let mut world = World::new(&format!("chain{round}"));
    for start in ["deposit u0 5000", "deposit u1 5000", "grant u2 700", "deposit u3 5000", "grant u4 90", "judge u4"] {
        assert!(world.add(start));
    }
    let blocks = 3 + dice.roll(6);
    let mut starts: Vec<String> = Vec::new();
    let mut streams: Vec<String> = Vec::new();
    for _ in 0..blocks {
        let before = world.last().3[1];
        for _ in 0..1 + dice.roll(14) {
            world.style = if dice.roll(3) == 0 { dice.roll(6) } else { 0 };
            let statement = match dice.roll(12) {
                0 => nothing(dice),
                1 => {
                    let who = *pick(dice, &PEOPLE[1..]);
                    world.serial += 1;
                    let key = secret(&format!("{who} {}", world.serial));
                    let line = format!("key {who} {} {}", public_hex(&key), world.serial);
                    let line = dressed(dice, &line).split('#').next().unwrap().to_string();
                    if world.add(&line) {
                        world.keys.insert(who.into(), key);
                    }
                    continue;
                }
                2..=4 => {
                    let line = statement(dice, &world);
                    dressed(dice, &line)
                }
                5 => vec!["day"; 7].join("\n"),
                _ => statement(dice, &world),
            };
            statement.split('\n').for_each(|line| _ = world.add(line));
        }
        world.style = 0;
        if world.texts[1].len() == before {
            assert!(world.add("day"));
        }
        if dice.roll(3) == 0 {
            world.texts[0] += *pick(dice, &["#\n", "\n", "\r\n", "# \0 \u{2028}\n", "   \n"]);
        }
        let ends = world.texts[1].clone();
        let part = &ends[before..];
        counts[0] += 1;
        counts[1] += part.lines().count() as u64;
        let is_long = part.split('\n').any(|line| line.len() > LINE_BYTES);
        counts[2] += u64::from(is_long);

        // A block that no ledger takes, signed by all with the state of the lines before.
        if dice.roll(2) == 0 {
            let mut texts = world.texts.clone();
            let line = wrong(dice, &world);
            texts[1] += &format!("{line}\n");
            assert!(replayed(&world.dir, &texts[1]).is_err(), "{line:?}");
            let (mut block, _) = world.next(&world.texts.clone()).unwrap();
            block.events[1] += &format!("{line}\n");
            world.vote(&mut block);
            let block = serde_json::to_string(&block).unwrap();
            let node = world.dir.join("other");
            copy(&world.node, &node);
            for words in ["vote", "commit"] {
                let said = call(&node, words, &block);
                assert!(said.is_err(), "{words} {line:?}: {said:?}");
            }
            let height = world.after.len() - 1;
            assert_eq!(value(call(&node, "status", ""))["height"], json!(height));
            // The steps of the right lines, and nothing for the last or the last again.
            if height > 0 {
                let chain = Chain::new(world.chain.genesis.clone()).unwrap();
                let mut work = Work::beside(&node, &chain).unwrap();
                (1..=height as u64).for_each(|at| _ = work.take(at).unwrap());
                let good = world.next(&world.texts.clone()).unwrap().0;
                work.extend(&good, String::new(), b"").unwrap();
                if let Some(steps) = work.last_steps() {
                    let steps = fs::read_to_string(steps).unwrap();
                    let last = steps.lines().last().unwrap().to_string();
                    for more in ["".to_string(), last] {
                        let input = format!("{}\n{block}\n{steps}{more}", starts[height - 1]);
                        let said = call("-", &format!("follow {}", world.chain.id), &input);
                        assert!(said.is_err(), "{line:?}: {said:?}");
                    }
                }
            }
            counts[3] += 1;
        }

        // An honest one: a vote, then all.
        let (block, _) = world.next(&world.texts.clone()).unwrap();
        let voted = call(&world.node, "vote", &serde_json::to_string(&block).unwrap());
        assert!(voted.is_ok(), "{voted:?}\n{part:?}");
        world.commit();
        let height = world.after.len() - 1;
        let start = call(&world.node, "start", "").unwrap();
        assert!(world.is_true(&start.parse().unwrap()), "{height}");
        starts.push(start);
        let next = call(&world.node, &format!("next {height}"), "");
        match (&next, is_long) {
            (Ok(next), false) => {
                if height > 1 {
                    let input = format!("{}\n{next}", starts[height - 2]);
                    let said = value(call("-", &format!("follow {}", world.chain.id), &input));
                    assert!(said["height"] == json!(height) && world.is_true(&said["start"]), "{height}");
                    streams.push(input);
                    counts[4] += 1;
                }
            }
            (Err(why), true) => {
                assert_eq!(why["error"], "not_covered", "{height}");
                counts[5] += 1;
            }
            _ => panic!("{height} {is_long}: {:?}", next.err()),
        }
        let supply = value(call(&world.node, "supply u1", ""));
        for (name, purse) in
            [("issued", world.ledger.issued), ("fees", world.ledger.fees), ("expired", world.ledger.expired)]
        {
            assert_eq!(supply[name], json!(purse), "{name}");
        }
    }
    // What was kept is what a replay gives, at every height.
    if dice.roll(3) == 0 {
        fs::remove_dir_all(world.node.join("work")).unwrap();
    }
    for (at, start) in starts.iter().enumerate() {
        assert_eq!(&call(&world.node, &format!("start {}", at + 1), "").unwrap(), start);
    }
    for _ in 0..env("BREAK_CHANGES", 30) {
        let Some(stream) = (!streams.is_empty()).then(|| pick(dice, &streams)) else { break };
        let other = pick(dice, &streams);
        let input = changed(dice, stream, other);
        counts[6] += 1;
        counts[7] += u64::from(is_harmless(&world, &input));
    }
    counts
}

/// Whether a reader takes it. Then it has to be the truth.
fn is_harmless(world: &World, input: &[u8]) -> bool {
    let mut from = input;
    let said = catch_unwind(AssertUnwindSafe(|| light::follow(&world.chain.id, &mut from)));
    let said = match said {
        Ok(said) => said,
        // `a_start_can_end_the_reader` is known.
        Err(why) if why.downcast_ref::<&str>().is_some_and(|why| why.contains("multiply with overflow")) => {
            println!("known overflow");
            return false;
        }
        Err(_) => panic!("a reader panics: {}", String::from_utf8_lossy(input)),
    };
    let Ok(said) = said else { return false };
    assert!(world.is_true(&said["start"]), "{}", String::from_utf8_lossy(input));
    true
}

fn changed(dice: &mut Dice, stream: &str, other: &str) -> Vec<u8> {
    let mut rows: Vec<String> = stream.lines().map(String::from).collect();
    let others: Vec<&str> = other.lines().collect();
    for _ in 0..1 + dice.roll(2) {
        if rows.is_empty() {
            break;
        }
        let (at, to) = (dice.roll(rows.len() as u64) as usize, dice.roll(rows.len() as u64) as usize);
        match dice.roll(11) {
            0 => _ = rows.remove(at),
            1 => rows.swap(at, to),
            2 => rows.insert(to, rows[at].clone()),
            3 => rows[at] = pick(dice, &others).to_string(),
            4 => rows.insert(at, pick(dice, &others).to_string()),
            5 | 6 => {
                // One value of the JSON becomes another.
                if let Ok(mut row) = rows[at].parse::<Value>() {
                    change_value(dice, &mut row);
                    rows[at] = row.to_string();
                }
            }
            7 | 8 => {
                // A byte of what is in base64.
                let mut row = std::mem::take(&mut rows[at]).into_bytes();
                let place = dice.roll(row.len().max(1) as u64) as usize;
                if let Some(byte) = row.get_mut(place) {
                    *byte = *pick(dice, b"ABab01/+=\"\\,:{}[] \0");
                }
                rows[at] = String::from_utf8_lossy(&row).into_owned();
            }
            9 => {
                let mut end = dice.roll(rows[at].len() as u64 + 1) as usize;
                while !rows[at].is_char_boundary(end) {
                    end -= 1;
                }
                rows[at].truncate(end)
            }
            _ => {
                let mut bytes = rows.join("\n").into_bytes();
                for _ in 0..1 + dice.roll(3) {
                    let place = dice.roll(bytes.len() as u64) as usize;
                    bytes[place] ^= 1 << dice.roll(8);
                }
                return bytes;
            }
        }
    }
    rows.join("\n").into_bytes()
}

fn change_value(dice: &mut Dice, value: &mut Value) {
    match value {
        Value::Object(fields) if !fields.is_empty() && dice.roll(12) > 0 => {
            let at = dice.roll(fields.len() as u64) as usize;
            change_value(dice, fields.values_mut().nth(at).unwrap());
        }
        Value::Array(values) if !values.is_empty() && dice.roll(8) > 0 => {
            let at = dice.roll(values.len() as u64) as usize;
            match dice.roll(5) {
                0 => _ = values.remove(at),
                1 => values.push(values[at].clone()),
                _ => change_value(dice, &mut values[at]),
            }
        }
        Value::String(text) if dice.roll(2) == 0 => {
            if let Ok(mut bytes) = BASE64_STANDARD.decode(&*text)
                && !bytes.is_empty()
            {
                for _ in 0..1 + dice.roll(3) {
                    let at = dice.roll(bytes.len() as u64) as usize;
                    bytes[at] = [bytes[at] ^ 1 << dice.roll(8), 0, 255, 127, 128][dice.roll(5) as usize];
                }
                *text = BASE64_STANDARD.encode(bytes);
            }
        }
        _ => {
            *value = [
                json!(0),
                json!(1),
                json!(-1),
                json!(1.0),
                json!(u64::MAX),
                json!(1e300),
                Value::Null,
                json!(""),
                json!([]),
                json!({}),
                json!(true),
                json!("\0"),
            ][dice.roll(12) as usize]
                .clone()
        }
    }
}

#[test]
fn chains() {
    let counts = rounds(env("BREAK_ROUNDS", 6), chain_round);
    println!(
        "blocks={} lines={} with_long={} refused={} followed={} not_covered={} changed={} taken={}",
        counts[0], counts[1], counts[2], counts[3], counts[4], counts[5], counts[6], counts[7]
    );
}

fn ms(run: impl FnOnce()) -> f64 {
    let start = std::time::Instant::now();
    run();
    start.elapsed().as_secs_f64() * 1e3
}

/// The running SHA-256 of needs is read from the start, and how many blocks it has counted is finalized before it is
/// compared.
#[test]
fn a_start_can_end_the_reader() {
    let mut world = World::new("panic");
    world.add("deposit u0 5000");
    world.commit();
    let mut start = value(call(&world.node, "start", ""));
    let mut needs = BASE64_STANDARD.decode(start["needs"].as_str().unwrap()).unwrap();
    needs[39] = 255;
    start["needs"] = json!(BASE64_STANDARD.encode(needs));
    let said = catch_unwind(|| light::follow(&world.chain.id, &mut start.to_string().as_bytes()).map_err(|_| ()));
    println!("found a_start_can_end_the_reader: panics={}", said.is_err());
    // 2^55 blocks more are the same length in bits, modulo 2^64: another start of the same state.
    let mut other = value(call(&world.node, "start", ""));
    let mut needs = BASE64_STANDARD.decode(other["needs"].as_str().unwrap()).unwrap();
    needs[38] |= 128;
    other["needs"] = json!(BASE64_STANDARD.encode(needs));
    let said = catch_unwind(|| light::follow(&world.chain.id, &mut other.to_string().as_bytes()).map_err(|e| e.to_string()));
    println!("found two starts of one state: {said:?}");
}

/// One line of more than LINE_BYTES in each block, which anybody may write without a signature.
#[test]
#[ignore = "a measurement"]
fn long_lines() {
    let people = env("BREAK_PEOPLE", 20000);
    for is_long in [false, true] {
        let mut world = World::new(&format!("long{is_long}"));
        for n in 0..people {
            world.add(&format!("grant p{n} 1"));
            if n % 16000 == 15999 {
                world.commit();
            }
        }
        world.commit();
        for blocks in [10, 20, 40] {
            while world.blocks.len() < blocks {
                world.write(&format!("#{}", "x".repeat(if is_long { LINE_BYTES } else { LINE_BYTES - 1 })));
                world.commit();
            }
            fs::remove_dir_all(world.node.join("work")).unwrap();
            let replay = ms(|| _ = call(&world.node, "status", "").unwrap());
            let start = ms(|| _ = call(&world.node, "start 1", "").unwrap());
            println!("measured long={is_long} people={people} blocks={blocks} replay={replay:.0} ms start1={start:.0} ms");
        }
    }
}

/// 16385 lines of two bytes in the market, and nothing can be proposed any more.
#[test]
fn many_lines_stop_the_proposals() {
    let mut world = World::new("many");
    world.add("deposit u0 5000");
    world.commit();
    let market = world.dir.join("market");
    fs::create_dir_all(&market).unwrap();
    for count in [LINES, LINES + 1] {
        let texts = [world.texts[0].clone(), format!("{}{}", world.texts[1], "#\n".repeat(count))];
        FILES.iter().zip(&texts).for_each(|(name, text)| fs::write(market.join(name), text).unwrap());
        let said = call(&world.node, &format!("propose {}", market.display()), "").map(|block| block.len());
        println!("found propose with {count} lines of 2 bytes: {said:?}");
    }
}

/// One line of the admin ends the free tokens of everybody.
#[test]
#[ignore = "a measurement"]
fn a_season() {
    for people in [1000, 10_000, env("BREAK_PEOPLE", 50_000)] {
        let mut world = World::new(&format!("season{people}"));
        for n in 0..people {
            world.add(&format!("grant p{n} 1"));
            if n % 16000 == 15999 {
                world.commit();
            }
        }
        world.add("day");
        world.commit();
        let before = call(&world.node, "start", "").unwrap();
        world.add("season");
        let (block, _) = world.next(&world.texts.clone()).unwrap();
        let block = serde_json::to_string(&block).unwrap();
        let vote = ms(|| _ = call(&world.node, "vote", &block).unwrap());
        world.commit();
        let height = world.blocks.len();
        let mut next = String::new();
        let took = ms(|| next = call(&world.node, &format!("next {height}"), "").unwrap());
        let steps = next.lines().count() - 1;
        let input = format!("{before}\n{next}");
        let follow = ms(|| _ = call("-", &format!("follow {}", world.chain.id), &input).unwrap());
        println!(
            "measured season people={people} block={} bytes steps={steps} next={} bytes vote={vote:.0} ms next={took:.0} ms follow={follow:.0} ms",
            world.blocks[height - 1].len(),
            next.len()
        );
    }
}

/// The largest steps for 16384 lines that anybody signs.
#[test]
#[ignore = "a measurement"]
fn a_full_block() {
    let mut world = World::new("full");
    for n in 0..env("BREAK_PEOPLE", 50_000) {
        world.add(&format!("grant p{n} 1"));
        if n % 16000 == 15999 {
            world.commit();
        }
    }
    world.add("deposit u1 1000000000");
    world.commit();
    let before = call(&world.node, "start", "").unwrap();
    for n in 0..LINES {
        assert!(world.add(&format!("pay u1 p{n} 2 n{n}")));
    }
    world.commit();
    let height = world.blocks.len();
    let next = call(&world.node, &format!("next {height}"), "").unwrap();
    let input = format!("{before}\n{next}");
    let follow = ms(|| _ = call("-", &format!("follow {}", world.chain.id), &input).unwrap());
    println!("measured full block={} next={} follow={follow:.0} ms", world.blocks[height - 1].len(), next.len());
}

/// Files of a node are changed in any way, some at a time, between commands.
fn folder_round(round: u64, dice: &mut Dice) -> [u64; 6] {
    let round = round + env("BREAK_OFFSET", 0);
    if env("BREAK_OFFSET", 0) > 0 {
        *dice = Dice::for_round(round);
    }
    let mut world = World::new(&format!("folder{round}"));
    let many: Vec<_> = (0..if dice.roll(3) == 0 { 1100 } else { 5 }).map(|n| format!("deposit u{} {}", n % 5, n + 1)).collect();
    many.iter().for_each(|line| assert!(world.add(line)));
    let old = world.dir.join("old");
    let blocks = 3 + dice.roll(4);
    for at in 0..blocks {
        for _ in 0..1 + dice.roll(5) {
            let line = statement(dice, &world);
            world.add(&line);
        }
        world.add("deposit u1 7");
        if dice.roll(4) == 0 {
            world.write(&format!("#{}", "x".repeat(LINE_BYTES)));
        }
        world.commit();
        if at == blocks / 2 {
            copy(&world.node, &old);
        }
    }
    let height = world.blocks.len();
    // The next one is there, signed by all, and not taken yet.
    world.add("deposit u2 9");
    let texts = world.texts.clone();
    let (mut block, _) = world.next(&texts).unwrap();
    world.vote(&mut block);
    let next = serde_json::to_string(&block).unwrap();
    let mut other = World::new(&format!("foreign{round}"));
    other.add("deposit u1 70");
    other.commit();
    let mut counts = [0; 6];
    let mine = world.dir.join("mine");
    for _ in 0..env("BREAK_CHANGES", 30) {
        copy(&world.node, &mine);
        let only_work = dice.roll(2) == 0;
        let mut told = Vec::new();
        for _ in 0..2 {
            for _ in 0..1 + dice.roll(3) {
                let all = files(&mine);
                let all: Vec<_> = all.iter().filter(|path| !only_work || path.starts_with(mine.join("work"))).collect();
                if all.is_empty() {
                    break;
                }
                let (one, two) = (pick(dice, &all).to_path_buf(), pick(dice, &all).to_path_buf());
                if one.ends_with("validator.private") {
                    continue;
                }
                let bytes = fs::read(&one).unwrap_or_default();
                let name = one.strip_prefix(&mine).unwrap().to_path_buf();
                let how = dice.roll(12);
                told.push(format!("{how} {} {}", name.display(), two.display()));
                match how {
                    0 => fs::remove_file(&one).unwrap(),
                    1 => fs::write(&one, &bytes[..dice.roll(bytes.len() as u64 + 1) as usize]).unwrap(),
                    2 | 3 if !bytes.is_empty() => {
                        let mut bytes = bytes;
                        let at = dice.roll(bytes.len() as u64) as usize;
                        bytes[at] ^= 1 << dice.roll(8);
                        fs::write(&one, bytes).unwrap();
                    }
                    4 => fs::write(&one, [&bytes[..], b"#\n"].concat()).unwrap(),
                    5 => {
                        // A link of an earlier change can lead nowhere by now.
                        let _ = fs::copy(&two, &one);
                    }
                    6 => {
                        if let Ok(bytes) = fs::read(old.join(&name)) {
                            fs::write(&one, bytes).unwrap();
                        }
                    }
                    7 => {
                        if let Ok(bytes) = fs::read(other.node.join(&name)) {
                            fs::write(&one, bytes).unwrap();
                        }
                    }
                    8 => {
                        fs::remove_file(&one).unwrap();
                        let linked = world.dir.join("linked");
                        copy(&world.node, &linked);
                        std::os::unix::fs::symlink(linked.join(&name), &one).unwrap();
                    }
                    9 => {
                        let from = if dice.roll(2) == 0 { &old } else { &other.node };
                        copy(&from.join("work"), &mine.join("work"));
                    }
                    10 if only_work => {
                        fs::remove_file(&one).unwrap();
                        fs::create_dir(&one).unwrap();
                    }
                    11 => _ = fs::remove_dir_all(mine.join("work/cache")),
                    _ => {}
                }
            }
            for _ in 0..1 + dice.roll(4) {
                let words = *pick(dice, &["status", "supply u1", "start", "start 1", "next 1", "vote", "commit", "restore"]);
                let copy = world.dir.join("restored");
                let _ = fs::remove_dir_all(&copy);
                let ask = if words == "restore" { format!("restore {}", copy.display()) } else { words.to_string() };
                let said = catch_unwind(|| call(&mine, &ask, if matches!(words, "vote" | "commit") { &next } else { "" }));
                let said = said.unwrap_or_else(|_| panic!("a node panics: {words} {told:?}"));
                counts[0] += 1;
                let is_right = |said: &str| {
                    let end = |height: usize| world.after.get(height).map(|after| after.3).unwrap_or([texts[0].len(), texts[1].len()]);
                    match words {
                        "next 1" => said.starts_with(&call(&world.node, "export 1", "").unwrap()),
                        "vote" => parsed(said).certificate().unwrap().id().unwrap() == block.certificate().unwrap().id().unwrap(),
                        "start" | "start 1" => {
                            let start: Value = said.parse().unwrap();
                            world.is_true(&start) || start["certificate"]["height"] == json!(height + 1)
                        }
                        _ => {
                            let said: Value = said.parse().unwrap();
                            let at = said["height"].as_u64().unwrap() as usize;
                            let head = world.after.get(at).map(|after| after.0.clone());
                            let head = head.unwrap_or_else(|| block.certificate().unwrap().id().unwrap());
                            let end = end(at);
                            let (_, ledger) = whole(&world.dir, &texts[1][..end[1]]);
                            let purse = ledger.purse(&deals::Place::Person("u1".into()));
                            let is_same = said["head"] == json!(head);
                            is_same
                                && (words != "supply u1" || said["available"] == json!({"free":purse.free,"earned":purse.earned}))
                                && (words != "restore"
                                    || FILES.iter().zip(&texts).zip(end).all(|((name, text), end)| {
                                        fs::read_to_string(copy.join(name)).unwrap() == text[..end]
                                    }))
                        }
                    }
                };
                match &said {
                    Ok(said) => {
                        assert!(is_right(said), "{words} {told:?}: {said}");
                        counts[1] += 1;
                    }
                    Err(why) if only_work => {
                        // The second of two commits comes too late.
                        let code = why["error"].as_str().unwrap();
                        if !matches!((words, code), ("commit" | "vote", "other_height_or_parent")) {
                            counts[2] += 1;
                            let told: Vec<_> = told.iter().map(|all| all.split(' ').take(2).collect::<Vec<_>>().join(" ")).collect();
                            println!("refused {words} {} after {told:?}", why.to_string().chars().take(150).collect::<String>());
                        }
                    }
                    Err(_) => counts[3] += 1,
                }
            }
        }
    }
    // Nobody wrote through a link into the node that it was made of.
    let said = value(call(&world.node, "status", ""));
    assert_eq!(said["height"], json!(height));
    counts[4] = 1;
    counts
}

fn whole(dir: &Path, text: &str) -> ((), Ledger) {
    let file = dir.join("whole");
    fs::write(&file, text).unwrap();
    let mut ledger = Ledger::new(Text::Memory(text.into()));
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let (statement, _) = lines::split_signature(line);
        if statement.split_whitespace().next() != Some("key") {
            ledger.add(at, statement).unwrap();
        }
        at += line.len() as u64;
    }
    ledger.settle();
    ((), ledger)
}

#[test]
fn folders() {
    let counts = rounds(env("BREAK_ROUNDS", 6), folder_round);
    println!("commands={} right={} refused_with_only_work_changed={} refused={} rounds={}", counts[0], counts[1], counts[2], counts[3], counts[4]);
}

/// Out of scope for who only changes bytes: this makes the checksum as well.
#[test]
fn who_makes_the_checksum_too() {
    let mut world = World::new("forged");
    for line in ["deposit u0 5000", "deposit u1 100", "pay u0 u2 1000"] {
        world.add(line);
        world.commit();
    }
    // The last payment is taken out of the kept lines.
    let end = world.after[2].3[1];
    let forged = world.texts[1][..end].to_string();
    let work = world.node.join("work");
    let _ = fs::remove_dir_all(work.join("cache"));
    fs::create_dir(work.join("cache")).unwrap();
    fs::write(work.join("market.deals"), &forged).unwrap();
    let (_, mut record): (String, Checked) = serde_json::from_slice(&fs::read(work.join("checked")).unwrap()).unwrap();
    let mut json = serde_json::to_value(&record).unwrap();
    json["files"]["market.deals"] = json!(deals::hash(forged.as_bytes()));
    record = serde_json::from_value(json).unwrap();
    fs::write(work.join("checked"), serde_json::to_vec(&(digest("wtn-checked-1", &record).unwrap(), &record)).unwrap())
        .unwrap();
    let supply = value(call(&world.node, "supply u2", ""));
    println!("found with a new checksum: supply of u2 is {} and was 950", supply["available"]["earned"]);
    let start = call(&world.node, "start", "").unwrap();
    println!("found with a new checksum: a reader says {:?}", call("-", &format!("follow {}", world.chain.id), &start).err());
    let above = Sha256::new_with_prefix(&forged);
    let line = sign(&world.keys["u0"], &above, "pay u0 u3 4000");
    let texts = [world.texts[0].clone(), format!("{forged}{line}\n")];
    let (deals, _) = replayed(&world.dir, &texts[1]).unwrap();
    let needs = (texts[0].len() as u64, lines::to_hex(&Sha256::digest(&texts[0])));
    let state = Some(State { genesis: world.chain.id.clone(), needs, deals });
    let events = [String::new(), format!("{line}\n")];
    let block = Block { height: 4, parent: world.last().0.clone(), state, events, votes: vec![] };
    let said = call(&world.node, "vote", &serde_json::to_string(&block).unwrap());
    println!("found with a new checksum: a vote for a state that does not follow: {}", said.is_ok());
}

/// A cut anywhere in the evidence, and garbage of 4 MiB.
#[test]
fn garbage_for_accuse() {
    let mut world = World::new("garbage");
    world.add("deposit u0 5000");
    world.commit();
    let deep = "[".repeat(LIMIT as usize);
    let votes = format!("{{\"height\":1,\"parent\":\"\",\"state\":null,\"events\":\"\",\"votes\":[{}[\"\",\"\"]]}}", "[\"\",\"\"],".repeat(400_000));
    let key = public_hex(&world.validators[0]);
    let real = parsed(&world.blocks[0]).certificate().unwrap();
    let mut many = real.clone();
    many.votes = vec![(key, "0".repeat(128)); 20_000];
    for (name, input) in [("deep", deep), ("votes", votes), ("same voter", serde_json::to_string(&many).unwrap()), ("zeros", "0".repeat(LIMIT as usize)), ("spaces", " ".repeat(LIMIT as usize))] {
        for (node, words) in [(world.node.clone(), "accuse".to_string()), (PathBuf::from("-"), format!("judge {}", world.chain.id)), (PathBuf::from("-"), format!("follow {}", world.chain.id)), (world.node.clone(), "vote".into())] {
            let mut said = None;
            let took = ms(|| said = Some(call(&node, &words, &input)));
            let said = said.unwrap().expect_err("garbage").to_string();
            println!("measured garbage {name} {} {took:.1} ms {}", words.split(' ').next().unwrap(), said.chars().take(70).collect::<String>());
        }
    }
    assert!(!files(&world.node).iter().any(|path| path.extension().is_some_and(|end| end == "fault")));
}

/// Thousands of orders that end on one day, wait in one fund, or hold free tokens when the season ends.
fn crowd_round(round: u64, dice: &mut Dice) -> [u64; 4] {
    let round = round + env("BREAK_OFFSET", 0);
    *dice = Dice::for_round(round);
    let mut world = World::new(&format!("crowd{round}"));
    for who in PEOPLE {
        world.add(&format!("deposit {who} 1000000000"));
        world.add(&format!("grant {who} {}", 1 + dice.roll(200_000)));
    }
    world.add("judge u4");
    world.commit();
    let mut before = call(&world.node, "start", "").unwrap();
    let proof = format!("sha256-{}", deals::hash(b"1"));
    let count = 200 + dice.roll(env("BREAK_CROWD", 1500));
    let mut counts = [0; 4];
    let mut follow = |world: &mut World| {
        world.commit();
        let height = world.after.len() - 1;
        let next = call(&world.node, &format!("next {height}"), "").unwrap();
        let said = value(call("-", &format!("follow {}", world.chain.id), &format!("{before}\n{next}")));
        assert!(said["height"] == json!(height) && world.is_true(&said["start"]));
        before = said["start"].to_string();
        counts[0] += 1;
        counts[1] += next.lines().count() as u64;
        counts[2] += next.lines().filter(|line| line.starts_with("[\"settle") || line.starts_with("[\"assign")).count() as u64;
        counts[3] += next.lines().filter(|line| line.starts_with("[\"order") || line.starts_with("[\"person")).count() as u64;
    };
    for n in 0..count {
        let (a, b) = (dice.roll(4), dice.roll(4));
        let (a, b) = (format!("u{a}"), format!("u{}", if a == b { 4 } else { b }));
        let amount = 2 + dice.roll(90);
        match dice.roll(6) {
            0 | 1 => {
                world.add(&format!("offer o{n} {a} {amount} {b}"));
                world.add(&format!("claim o{n} {b}"));
                if dice.roll(5) == 0 {
                    world.add(&format!("dispute o{n} {}", if dice.roll(2) == 0 { a } else { "u3".into() }));
                }
            }
            2 => _ = world.add(&format!("offer o{n} {a} {amount}")),
            3..=4 => {
                world.add(&format!("offer o{n} {a} {amount} {proof}"));
                let earned = world.ledger.find(&format!("o{n}")).map_or(0, |claim| claim.reward.earned);
                world.add(&format!("join o{n} {a} fu 60 3 9 {earned}"));
            }
            _ => _ = world.add(&format!("pay {a} {b} {amount}")),
        }
        if dice.roll(400) == 0 {
            follow(&mut world);
        }
    }
    let mut ends = vec!["reserve fu u4 r", "day", "day", "season", "day", "day\nday\nday\nday", "day", "season", "day\nday\nday\nday\nday\nday\nday"];
    let at = dice.roll(ends.len() as u64) as usize;
    ends.swap(0, at);
    for part in ends {
        for line in part.split('\n') {
            world.add(line);
        }
        if dice.roll(2) == 0 && world.last().3[1] < world.texts[1].len() {
            follow(&mut world);
        }
        if dice.roll(3) == 0 {
            world.add(&format!("grant u1 {}", 1 + dice.roll(5000)));
        }
    }
    world.add("pay u1 u2 7");
    follow(&mut world);
    counts
}

#[test]
fn crowds() {
    let counts = rounds(env("BREAK_ROUNDS", 4), crowd_round);
    println!("blocks={} rows={} settled={} expired={}", counts[0], counts[1], counts[2], counts[3]);
}

/// A download that ended early.
#[test]
fn a_stream_that_was_cut() {
    let mut world = World::new("cut");
    for line in ["deposit u0 5000", "pay u0 u1 1000", "pay u0 u1 1000"] {
        world.add(line);
        world.commit();
    }
    let stream = format!("{}\n{}", call(&world.node, "start 1", "").unwrap(), call(&world.node, "next 2 3", "").unwrap());
    let mut codes = std::collections::BTreeMap::<String, usize>::new();
    for end in 0..stream.len() {
        let said = call("-", &format!("follow {}", world.chain.id), &stream[..end]);
        let code = said.map_or_else(|why| why["error"].to_string(), |said| format!("height {}", said.parse::<Value>().unwrap()["height"]));
        *codes.entry(code).or_default() += 1;
    }
    println!("found a stream of {} bytes cut at each byte: {codes:?}", stream.len());
}

/// Things in the folder that nobody made there on purpose. A second try shows whether it goes on by itself.
#[test]
fn odd_folders() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let mut world = World::new("odd");
    for line in ["deposit u0 5000", "pay u0 u1 1000"] {
        world.add(line);
        world.commit();
    }
    world.add("pay u0 u1 50");
    let (block, _) = world.next(&world.texts.clone()).unwrap();
    let block = serde_json::to_string(&block).unwrap();
    let mine = world.dir.join("mine");
    let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    let cases: Vec<(&str, Box<dyn Fn()>)> = vec![
        ("nothing", Box::new(|| {})),
        ("read-only node", Box::new(|| mode(&mine, 0o500))),
        ("read-only work", Box::new(|| mode(&mine.join("work"), 0o500))),
        ("read-only work, changed", Box::new(|| {
            fs::write(mine.join("work/first"), "").unwrap();
            mode(&mine.join("work"), 0o500)
        })),
        ("work is a link to nothing", Box::new(|| {
            fs::remove_dir_all(mine.join("work")).unwrap();
            symlink("/nonexistent/x", mine.join("work")).unwrap()
        })),
        ("work is a file", Box::new(|| {
            fs::remove_dir_all(mine.join("work")).unwrap();
            fs::write(mine.join("work"), "x").unwrap()
        })),
        ("folder in work/cache", Box::new(|| fs::create_dir_all(mine.join("work/cache/x")).unwrap())),
        ("folder work/first", Box::new(|| {
            fs::remove_file(mine.join("work/first")).unwrap();
            fs::create_dir(mine.join("work/first")).unwrap()
        })),
        ("folder work/checked.new", Box::new(|| fs::create_dir(mine.join("work/checked.new")).unwrap())),
        ("file ._2.fault", Box::new(|| fs::write(mine.join("._2.fault"), "").unwrap())),
    ];
    for (name, change) in &cases {
        copy(&world.node, &mine);
        change();
        for _ in 0..2 {
            let said = ["status", "supply u1", "vote", "commit"].map(|words| {
                let input = match words {
                    "vote" => block.as_str(),
                    "commit" => &world.blocks[1],
                    _ => "",
                };
                call(&mine, words, input).map_or_else(|why| why.to_string().chars().take(90).collect(), |_| "ok".to_string())
            });
            println!("found {name}: {said:?}");
        }
        mode(&mine, 0o700);
        let _ = fs::set_permissions(mine.join("work"), fs::Permissions::from_mode(0o700));
    }
}
