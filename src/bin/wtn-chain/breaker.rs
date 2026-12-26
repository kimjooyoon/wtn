//! Attacks on the rounds. The messages are made here from their text alone, with nothing of rounds.rs, and given to `run`.
//! `broken_*` shows a fault: it passes as long as the fault is there. `held_*` looked for one and found none.

use std::time::Instant;

use sha2::{Digest, Sha256};

use super::*;

pub type Key = (u32, usize, Option<u32>);

/// The keys of all validators, one finalized block, and some blocks that may be the second.
pub struct Lab {
    pub net: Net,
    pub pin: String,
    pub keys: Vec<SigningKey>,
    pub who: Vec<String>,
    pub blocks: Vec<Value>,
    pub ids: Vec<String>,
}

pub fn text(value: &Value) -> String {
    lines::to_hex(&Sha256::digest(value.to_string()))
}

fn sign(key: &SigningKey, text: &str) -> String {
    lines::to_hex(&key.sign(text.as_bytes()).to_bytes())
}

impl Lab {
    pub fn new(name: &str, count: usize, blocks: usize) -> Self {
        let net = Net::empty(name, count);
        for (i, node) in net.nodes.iter().enumerate() {
            fs::create_dir_all(node).unwrap();
            fs::write(node.join("validator.private"), [i as u8 + 101; 32]).unwrap();
        }
        net.open();
        let pin = net.init(&format!("init --rounds {}", net.market().display()));
        net.block();
        let keys: Vec<_> = (0..count).map(|i| SigningKey::from_bytes(&[i as u8 + 101; 32])).collect();
        let who = keys.iter().map(|key| lines::to_hex(key.verifying_key().as_bytes())).collect();
        let mut lab = Self { net, pin, keys, who, blocks: vec![], ids: vec![] };
        for i in 0..blocks {
            let (market, node) = (lab.net.dir.join(format!("m{i}")), lab.net.dir.join("maker"));
            copy(&lab.net.market(), &market);
            let keys = lab.net.dir.join("keys");
            let mut store = Store::<deals::Ledger>::with_keys(market.join(FILES[1]).to_str().unwrap(), keys);
            store.add(&format!("pay ann bob {}", 5 + i)).unwrap();
            copy(&lab.net.nodes[lab.proposer(2, 0)], &node);
            let said = value(call(&node, &format!("propose {}", market.display()), ""));
            lab.blocks.push(said["block"].clone());
            lab.ids.push(value(call(&node, "status", ""))["prepared"]["block"].as_str().unwrap().into());
        }
        lab
    }

    pub fn proposer(&self, height: usize, round: usize) -> usize {
        let mut all: Vec<_> = self.who.iter().enumerate().map(|(i, who)| (who.clone(), i)).collect();
        all.sort();
        all[(height + round) % all.len()].1
    }

    pub fn prepare_named(&self, by: usize, round: u32, id: &str, since: Option<u32>) -> Value {
        let text = text(&json!(["wtn-chain-v3", ["prepare", self.pin, 2, round, id, since]]));
        json!([self.who[by], sign(&self.keys[by], &text)])
    }

    pub fn prepare(&self, by: usize, (round, block, since): Key) -> Value {
        self.prepare_named(by, round, &self.ids[block], since)
    }

    pub fn vote(&self, by: usize, round: u32, block: usize) -> Value {
        let text = text(&json!(["wtn-chain-v3", ["vote", self.pin, 2, round, self.ids[block]]]));
        json!([self.who[by], sign(&self.keys[by], &text)])
    }

    pub fn ready(&self, key: Key, by: &[usize]) -> Value {
        let votes: Vec<_> = by.iter().map(|&by| self.prepare(by, key)).collect();
        json!({"round":key.0,"block":self.ids[key.1],"since":key.2,"votes":votes})
    }

    pub fn sheet(&self, key: Key, prepares: &[usize], votes: &[usize], proof: Option<Value>) -> Value {
        let mut block = self.blocks[key.1].clone();
        block["votes"] = votes.iter().map(|&by| self.vote(by, key.0, key.1)).collect::<Vec<_>>().into();
        let prepares: Vec<_> = prepares.iter().map(|&by| self.prepare(by, key)).collect();
        let mut sheet = json!({"round":key.0,"since":key.2,"prepares":prepares,"block":block});
        if let Some(proof) = proof {
            sheet["proof"] = proof;
        }
        sheet
    }

    /// The certificate of a finalized block, and those of its height.
    pub fn trail(&self, round: u32, block: usize, votes: &[usize], prepared: &[Value]) -> Value {
        let mut short = self.blocks[block].clone();
        short["events"] = text(&json!(["wtn-chain-v3", short["events"]])).into();
        short["votes"] = votes.iter().map(|&by| self.vote(by, round, block)).collect::<Vec<_>>().into();
        json!({"certificate":{"round":round,"block":short},"prepared":prepared})
    }

    pub fn genesis(&self) -> Value {
        fs::read_to_string(self.net.nodes[0].join("genesis")).unwrap().parse().unwrap()
    }

    pub fn fork(&self, one: Value, two: Value) -> String {
        json!({"genesis":self.genesis(),"trails":[one, two]}).to_string()
    }

    pub fn call(&self, node: usize, words: &str, given: &Value) -> Said {
        call(&self.net.nodes[node], words, &given.to_string())
    }
}

fn named(said: &Value) -> usize {
    said["named"].as_array().unwrap().len()
}

/// Three of four sign a certificate that names an earlier round in which there was none. The fork names nobody, for ever:
/// `chained`, the assumption of `caught`, is only kept as long as an honest one is in each certificate.
#[test]
#[ignore = "long"]
fn broken_more_than_two_thirds_fork_and_nobody_is_named() {
    let lab = Lab::new("b-chained", 4, 2);
    let bad = [1, 2, 3];
    lab.call(0, "commit", &lab.sheet((0, 0, None), &bad, &bad, None)).unwrap();
    let other = lab.sheet((2, 1, Some(1)), &bad, &bad, None);
    assert_eq!(code(lab.call(0, "commit", &other)), "two_finalized_heads");
    let given = [
        lab.trail(0, 0, &bad, &[lab.ready((0, 0, None), &bad)]),
        lab.trail(2, 1, &bad, &[lab.ready((2, 1, Some(1)), &bad)]),
    ];
    let said = value(call(&lab.net.nodes[0], "accuse", &lab.fork(given[0].clone(), given[1].clone())));
    println!("{said}");
    assert_eq!(named(&said), 0);
    assert_eq!(said["missing"], json!({"round":1,"block":lab.ids[1]}));
    assert_eq!(code(call(&lab.net.nodes[0], "evidence 2", "")), "missing_certificate");
}

/// Four of seven are dishonest, each of the honest ones follows the rules and sees another block. Who hears first of two
/// heads without their certificates keeps that for good: what names three of seven is answered, and then forgotten.
#[test]
#[ignore = "long"]
fn broken_evidence_that_names_nobody_keeps_out_what_names_more_than_a_third() {
    let lab = Lab::new("b-heads", 7, 3);
    let bad = [3, 4, 5, 6];
    for honest in 0..3 {
        let all = [&[honest][..], &bad].concat();
        let by = lab.proposer(2, 0);
        if by == honest {
            call(&lab.net.nodes[by], &format!("propose {}", lab.net.dir.join(format!("m{honest}")).display()), "").unwrap();
        } else if bad.contains(&by) {
            lab.call(honest, "prepare", &lab.sheet((0, honest, None), &bad, &[], None)).unwrap();
        } else {
            // The proposer is honest and has another block: this one is only learned, with its certificate.
        }
        lab.call(honest, "commit", &lab.sheet((0, honest, None), &all, &all, None)).unwrap();
    }
    // Node 0 finalized block 0. Somebody gives it block 2 with nothing but its votes.
    let bare = json!({"round":0,"block":lab.sheet((0, 2, None), &[], &[2, 3, 4, 5, 6], None)["block"]});
    assert_eq!(code(lab.call(0, "commit", &bare)), "two_finalized_heads");
    assert_eq!(code(call(&lab.net.nodes[0], "evidence 2", "")), "missing_certificate");
    // Then it gets everything that node 1 has.
    let trail = call(&lab.net.nodes[1], "trail 2", "").unwrap();
    let said = value(call(&lab.net.nodes[0], "accuse", &trail));
    println!("{said}");
    assert!(named(&said) * 3 > 7);
    assert_eq!(code(call(&lab.net.nodes[0], "evidence 2", "")), "missing_certificate", "it was kept");
    // Who heard it the other way round can show it.
    assert_eq!(value(call(&lab.net.nodes[1], "accuse", &call(&lab.net.nodes[0], "trail 2", "").unwrap()))["named"], said["named"]);
    let shown = call(&lab.net.nodes[1], "evidence 2", "").unwrap();
    assert_eq!(value(call("-", &format!("judge {}", lab.pin), &shown))["named"].as_object().unwrap().len(), 4);
}

/// Evidence just below 4 MiB comes first. With what this node knows, or with what names more, it is over that and is lost.
#[test]
#[ignore = "long"]
fn broken_long_evidence_first_keeps_out_what_names_them() {
    let lab = Lab::new("b-long", 4, 2);
    let bad = [1, 2, 3];
    lab.call(0, "commit", &lab.sheet((0, 0, None), &bad, &bad, None)).unwrap();
    // A certificate of a block whose name is long: nothing says what a name is.
    let name = "z".repeat(4_189_900);
    let votes: Vec<_> = bad.iter().map(|&by| lab.prepare_named(by, 9, &name, Some(8))).collect();
    let junk = json!({"round":9,"block":name,"since":8,"votes":votes});
    let long = lab.fork(lab.trail(0, 0, &bad, &[junk]), lab.trail(0, 1, &bad, &[]));
    println!("{} bytes of {LIMIT}", long.len());
    let said = call(&lab.net.nodes[0], "accuse", &long);
    println!("first: {:?}", said.as_ref().map(|said| named(&said.parse().unwrap())));
    let full = lab.fork(
        lab.trail(0, 0, &bad, &[lab.ready((0, 0, None), &bad)]),
        lab.trail(0, 1, &bad, &[lab.ready((0, 1, None), &bad)]),
    );
    let then = call(&lab.net.nodes[0], "accuse", &full);
    println!("then: {then:?}");
    println!("evidence: {:?}", call(&lab.net.nodes[0], "evidence 2", "").map(|said| said.len()));
    assert_eq!(code(then), "block_over_4_mib");
    assert_eq!(code(call(&lab.net.nodes[0], "evidence 2", "")), "missing_certificate");
}

/// On a disk that doesn't tell 1.prepared from 1.PREPARED, reading leaves it out and writing takes it for what is there.
#[test]
#[ignore = "long"]
fn broken_a_name_in_capitals_lets_a_validator_sign_two_blocks() {
    let lab = Lab::new("b-case", 4, 2);
    let (node, by) = (&lab.net.nodes[0], lab.proposer(2, 0));
    let by = if by == 0 { None } else { Some(by) };
    let round = if by.is_some() { 0 } else { 1 };
    let by = by.unwrap_or_else(|| lab.proposer(2, 1));
    call(node, &format!("round {round}"), "").unwrap();
    let asked = |block| lab.sheet((round, block, None), &[by], &[], None);
    lab.call(0, "prepare", &asked(0)).unwrap();
    assert_eq!(code(lab.call(0, "prepare", &asked(1))), "prepared_another_block");
    let folder = node.join("2.rounds");
    fs::rename(folder.join(format!("{round}.prepared")), folder.join(format!("{round}.PREPARED"))).unwrap();
    let is_one = folder.join(format!("{round}.prepared")).exists();
    let said = lab.call(0, "prepare", &asked(1));
    println!("one name: {is_one}, signed: {}", said.is_ok());
    let again = lab.call(0, "prepare", &asked(0));
    println!("and the first again: {}", again.is_ok());
    if is_one {
        assert!(said.is_ok() && again.is_ok());
    }
}

/// Every word that starts with init is a command now, if --rounds follows; and `-` becomes a folder.
#[test]
#[ignore = "long"]
fn broken_any_word_that_starts_with_init_makes_a_chain() {
    let lab = Lab::new("b-init", 3, 0);
    let words = |word: &str, more: &str| format!("{word} {more} {} {}", lab.net.market().display(), lab.who.join(" "));
    let new = |name: &str| lab.net.dir.join(name);
    println!("{:?}", call(new("i1"), &words("initx", ""), ""));
    println!("{:?}", call(new("i2"), &words("initx", "--rounds"), ""));
    println!("{:?}", call(new("i3"), &words("init", "--rounds"), ""));
    println!("{:?}", call("-", "init a", ""));
}

/// A node whose files of a finalized height are damaged never notes the other head, and goes on to sign.
#[test]
#[ignore = "long"]
fn seen_damage_below_hides_a_fork() {
    let lab = Lab::new("b-damage", 4, 2);
    let all = [0, 1, 2, 3];
    lab.call(0, "commit", &lab.sheet((0, 0, None), &all, &all, None)).unwrap();
    fs::write(lab.net.nodes[0].join("2.rounds/x.voted"), "").unwrap();
    let said = lab.call(0, "commit", &lab.sheet((0, 1, None), &all, &all, None));
    println!("commit: {said:?}");
    println!("status: {:?}", call(&lab.net.nodes[0], "status", ""));
}

/// What a dishonest proposer can have a validator work for, with nothing that is kept.
#[test]
#[ignore = "long"]
fn seen_what_strangers_cost() {
    let lab = Lab::new("b-cost", 4, 2);
    let by = (0..4).find(|round| lab.proposer(2, *round) != 0).unwrap();
    call(&lab.net.nodes[0], &format!("round {by}"), "").unwrap();
    let asked = |block| lab.sheet((by as u32, block, None), &[lab.proposer(2, by)], &[], None);
    lab.call(0, "prepare", &asked(0)).unwrap();
    let start = Instant::now();
    (0..50).for_each(|_| _ = lab.call(0, "status", &json!(0)).unwrap());
    let status = start.elapsed() / 50;
    let start = Instant::now();
    (0..50).for_each(|_| assert_eq!(code(lab.call(0, "prepare", &asked(1))), "prepared_another_block"));
    println!("status {status:?}, refused after judging {:?}", start.elapsed() / 50);
}

#[path = "model.rs"]
mod model;

#[path = "kills.rs"]
mod kills;

#[path = "soup.rs"]
mod soup;
