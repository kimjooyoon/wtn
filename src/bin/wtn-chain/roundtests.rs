//! The rules of rounds, on the disk and among validators of whom some follow no rule.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use lines::dice::{Dice, replay, rounds as play_rounds};

use super::rounds::{Accusation, Bound, Broke, Fork, Prepared, Ready, Sheet, Voted, find, judge, prepare, vote};
use super::*;

type Signed<K> = BTreeMap<K, BTreeMap<usize, String>>;
/// Round, block and the earlier round, as in the proof.
type Key = (u32, usize, Option<u32>);

impl Net {
    /// With one finalized block. `init` takes no fewer than three.
    fn rounded(name: &str, count: usize) -> (Self, String) {
        let net = Self::empty(name, count);
        // Always the same keys, and so the same order of proposers: a play can be repeated by its number.
        for (i, node) in net.nodes.iter().enumerate() {
            fs::create_dir_all(node).unwrap();
            fs::write(node.join("validator.private"), [i as u8 + 1; 32]).unwrap();
        }
        net.open();
        let pin = if count < 3 {
            let key = |node| value(call(node, "key", ""))["key"].as_str().unwrap().to_string();
            let root = |name| {
                fs::read_to_string(net.market().join(name)).unwrap().split_inclusive('\n').next().unwrap().into()
            };
            let (validators, roots) = (net.nodes.iter().map(key).collect(), FILES.map(root));
            let genesis = Genesis { validators, roots, fixed: None, state: Some(ROUNDS.into()) };
            net.nodes.iter().for_each(|node| fs::write(node.join("genesis"), json!(genesis).to_string()).unwrap());
            net.chain().id
        } else {
            net.init(&format!("init --rounds {}", net.market().display()))
        };
        net.block();
        (net, pin)
    }

    fn who(&self, node: usize) -> String {
        lines::to_hex(signing_key(&self.nodes[node]).unwrap().verifying_key().as_bytes())
    }

    fn status(&self, node: usize) -> Value {
        value(call(&self.nodes[node], "status", ""))
    }

    /// The place of whoever proposes in this round of the next height.
    fn proposer(&self, height: u64, round: u32) -> usize {
        let mut all: Vec<_> = (0..self.nodes.len()).map(|node| (self.who(node), node)).collect();
        all.sort();
        all[((u128::from(height) + u128::from(round)) % all.len() as u128) as usize].1
    }
}

fn sheet(said: &str) -> Sheet {
    let mut sheet: Sheet = serde_json::from_str(said).unwrap();
    sheet.block.round = Some(sheet.round);
    sheet
}

fn id(block: &Block) -> String {
    block.certificate().unwrap().id().unwrap()
}

/// Some validators at the second height, of whom the honest ones have a node, and three blocks that may be next.
struct Start {
    net: Net,
    keys: Vec<SigningKey>,
    who: Vec<String>,
    chain: Chain,
    blocks: Vec<Block>,
    ids: Vec<String>,
}

impl Start {
    fn new(name: &str, count: usize) -> Self {
        let (net, _) = Net::rounded(name, count);
        let chain = net.chain();
        let mut blocks: Vec<Block> = (0..3)
            .map(|i| {
                let market = net.dir.join(format!("m{i}"));
                copy(&net.market(), &market);
                let mut store = Store::<deals::Ledger>::with_fixture_keys(
                    market.join(FILES[1]).to_str().unwrap(),
                    net.dir.join("keys"),
                );
                store.add(&format!("pay ann bob {}", 5 + i)).unwrap();
                let mut work = Work::beside(&net.nodes[0], &chain).unwrap();
                work.take(1).unwrap();
                proposed(&mut work, &chain, market.to_str().unwrap()).unwrap()
            })
            .collect();
        // And one whose state is wrong.
        let mut wrong = blocks[0].clone();
        wrong.state.as_mut().unwrap().needs.0 += 1;
        blocks.push(wrong);
        let keys = net.nodes.iter().map(|node| signing_key(node).unwrap()).collect();
        let who = (0..count).map(|node| net.who(node)).collect();
        Self { ids: blocks.iter().map(id).collect(), net, keys, who, chain, blocks }
    }

    fn prepare(&self, node: usize, (round, block, since): Key) -> String {
        let text = prepare(&self.chain, 2, round, &self.ids[block], since).unwrap();
        lines::to_hex(&self.keys[node].sign(text.as_bytes()).to_bytes())
    }

    fn vote(&self, node: usize, (round, block): (u32, usize)) -> String {
        let text = vote(&self.chain, 2, round, &self.ids[block]).unwrap();
        lines::to_hex(&self.keys[node].sign(text.as_bytes()).to_bytes())
    }

    /// Of these validators, whatever they have signed before.
    fn ready(&self, key: Key, nodes: &[usize]) -> Ready {
        let votes = nodes.iter().map(|&node| (self.who[node].clone(), self.prepare(node, key))).collect();
        Ready { round: key.0, block: self.ids[key.1].clone(), since: key.2, votes }
    }

    fn sheet(&self, key: Key, prepares: &[usize], votes: &[usize], proof: Option<Ready>) -> Sheet {
        let (round, block, since) = key;
        let votes = votes.iter().map(|&node| (self.who[node].clone(), self.vote(node, (round, block)))).collect();
        let block = Block { votes, round: Some(round), ..self.blocks[block].clone() };
        Sheet { round, since, proof, prepares: self.ready(key, prepares).votes, block }
    }

    fn call(&self, node: usize, words: &str, sheet: &Sheet) -> Said {
        call(&self.net.nodes[node], words, &serde_json::to_string(sheet).unwrap())
    }

    fn go(&self, node: usize, round: u32) {
        call(&self.net.nodes[node], &format!("round {round}"), "").unwrap();
    }
}

fn is_many(count: usize, all: usize) -> bool {
    3 * count > 2 * all
}

/// What `Follows` says of all that somebody signed, written down once more. `is_ready`: whether a certificate could be there.
fn follows(prepared: &[Key], voted: &[(u32, usize)], is_ready: &dyn Fn(u32, usize) -> bool) -> bool {
    let once = prepared.iter().all(|a| prepared.iter().all(|b| a.0 != b.0 || a == b));
    let since = prepared.iter().all(|&(r, x, s)| s.is_none_or(|p| p < r && is_ready(p, x)));
    let seen = voted.iter().all(|&(r, x)| is_ready(r, x));
    let kept = |(r, x): (u32, usize), (q, y, s): Key| r >= q || x == y || s.is_some_and(|p| p >= r);
    once && since && seen && voted.iter().all(|&v| prepared.iter().all(|&p| kept(v, p)))
}

#[test]
fn a_validator_may_sign_exactly_what_the_proof_allows() {
    let (net, _) = Net::rounded("rules", 1);
    let blocks = ["x", "y"];
    let made = play_rounds(20_000, |_, dice| {
        let mut bound = Bound::read(&net.nodes[0], &net.chain(), 2).unwrap();
        let (mut prepared, mut voted) = (Vec::<Key>::new(), Vec::<(u32, usize)>::new());
        let mut count = [0; 2];
        for _ in 0..12 {
            let (round, block, since) = (dice.roll(4) as u32, dice.roll(2) as usize, dice.roll(5).checked_sub(1));
            let since = since.map(|since| since as u32);
            let ready = Ready { round, block: blocks[block].into(), since: None, votes: vec![] };
            let has = |bound: &Bound, round, block: usize| {
                bound.ready.get(&round).is_some_and(|ready| ready.block == blocks[block])
            };
            match dice.roll(3) {
                0 => _ = bound.ready.entry(round).or_insert(ready),
                1 => {
                    let next = [&prepared[..], &[(round, block, since)]].concat();
                    let is_right = follows(&next, &voted, &|r, x| has(&bound, r, x));
                    assert_eq!(bound.may_prepare(round, blocks[block], since).is_ok(), is_right, "{next:?} {voted:?}");
                    if is_right {
                        bound.prepared.insert(round, (blocks[block].into(), since));
                        prepared = next;
                    }
                    count[usize::from(is_right)] += 1;
                }
                _ => {
                    let next = [&voted[..], &[(round, block)]].concat();
                    let is_right = follows(&prepared, &next, &|r, x| has(&bound, r, x));
                    assert_eq!(bound.may_vote(round, blocks[block]).is_ok(), is_right, "{prepared:?} {next:?}");
                    if is_right {
                        bound.voted.insert(round, blocks[block].into());
                        voted = next;
                    }
                    count[usize::from(is_right)] += 1;
                }
            }
        }
        count
    });
    assert!(made.iter().all(|count| *count > 20_000), "{made:?}");
}

/// Everything that is under way or was, and what nobody may see: whatever honest nodes have ever signed.
struct Play<'a> {
    start: &'a Start,
    dir: PathBuf,
    honest: usize,
    group: Vec<u64>,
    prepares: Signed<Key>,
    votes: Signed<(u32, usize)>,
    ever: (Signed<Key>, Signed<(u32, usize)>),
    finalized: Vec<Option<usize>>,
    kills: u64,
}

impl Drop for Play<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        IN_MEMORY.set(false);
    }
}

impl<'a> Play<'a> {
    fn new(start: &'a Start, seed: u64, honest: usize) -> Self {
        let dir = start.net.dir.join(format!("play{seed}"));
        (0..honest).for_each(|node| copy(&start.net.nodes[node], &dir.join(node.to_string())));
        IN_MEMORY.set(true);
        let (all, none) = (start.keys.len(), Default::default());
        let finalized = vec![None; honest];
        Self {
            start,
            dir,
            honest,
            group: vec![0; all],
            prepares: none,
            votes: Default::default(),
            ever: Default::default(),
            finalized,
            kills: 0,
        }
    }

    fn node(&self, node: usize) -> PathBuf {
        self.dir.join(node.to_string())
    }

    fn status(&self, node: usize) -> Value {
        value(call(self.node(node), "status", ""))
    }

    fn proposer(&self, round: u32) -> usize {
        let who = {
            let validators = &self.start.chain.genesis.validators;
            validators.iter().nth((2 + round as usize) % validators.len()).unwrap()
        };
        self.start.who.iter().position(|it| it == who).unwrap()
    }

    /// The signatures that reach this node, of whom some are lost. The dishonest sign whatever they are asked to.
    fn some<K: Ord>(
        &self,
        dice: &mut Dice,
        of: &Signed<K>,
        key: &K,
        to: usize,
        sign: &dyn Fn(usize) -> String,
    ) -> Votes {
        let losses = [0, 0, 1, 4][dice.roll(4) as usize];
        let honest = of.get(key).into_iter().flatten().filter(|(node, _)| self.group[**node] == self.group[to]);
        let all = honest.map(|(node, signature)| (*node, signature.clone()));
        let all = all.chain((self.honest..self.start.keys.len()).map(|node| (node, sign(node))));
        let mut some: Vec<_> = all.filter(|_| dice.roll(10) >= losses).collect();
        if !some.is_empty() {
            let first = dice.roll(some.len() as u64) as usize;
            some.rotate_left(first);
        }
        some.into_iter().map(|(node, signature)| (self.start.who[node].clone(), signature)).collect()
    }

    fn ready(&self, dice: &mut Dice, round: u32, block: usize, to: usize) -> Option<Ready> {
        let sinces: Vec<_> =
            self.prepares.keys().filter(|key| (key.0, key.1) == (round, block)).map(|key| key.2).collect();
        let since = *sinces.get(dice.roll(sinces.len().max(1) as u64) as usize)?;
        let key = (round, block, since);
        let votes = self.some(dice, &self.prepares, &key, to, &|node| self.start.prepare(node, key));
        Some(Ready { round, block: self.start.ids[block].clone(), since, votes })
    }

    fn sheet(&self, dice: &mut Dice, key: Key, to: usize) -> Sheet {
        let (round, block, since) = key;
        let prepares = self.some(dice, &self.prepares, &key, to, &|node| self.start.prepare(node, key));
        let votes = self.some(dice, &self.votes, &(round, block), to, &|node| self.start.vote(node, (round, block)));
        let proof = since.filter(|_| dice.roll(8) > 0).and_then(|since| self.ready(dice, since, block, to));
        Sheet {
            round,
            since,
            proof,
            prepares,
            block: Block { votes, round: Some(round), ..self.start.blocks[block].clone() },
        }
    }

    /// Calls the node, which may end at any write, and what it says may be lost.
    fn call(&mut self, dice: &mut Dice, node: usize, words: &str, given: &str) -> Option<Said> {
        let is_killed = dice.roll(4) == 0;
        KILL_AT.set(if is_killed { MARKS.get() + 1 + dice.roll(16) } else { 0 });
        let path = self.node(node);
        let said = catch_unwind(AssertUnwindSafe(|| call(&path, words, given)));
        KILL_AT.set(0);
        let said = match said {
            Ok(said) => said,
            Err(why) if why.is::<i32>() => {
                self.kills += 1;
                return None;
            }
            Err(why) => std::panic::resume_unwind(why),
        };
        if let Err(why) = &said {
            let codes =
                ["damaged_rounds", "damaged_evidence", "two_finalized_heads", "io", "json", "missing_certificate"];
            assert!(!codes.contains(&why["error"].as_str().unwrap()), "{words}: {why}");
        }
        if let Ok(said) = &said
            && ["propose", "prepare", "vote"].iter().any(|word| words.starts_with(word))
        {
            self.signed(node, &sheet(said), words == "vote", dice.roll(6) == 0);
        }
        Some(said)
    }

    fn signed(&mut self, node: usize, sheet: &Sheet, is_vote: bool, is_lost: bool) {
        let block = self.start.ids.iter().position(|it| *it == id(&sheet.block)).unwrap();
        assert_ne!(block, 3, "a block with another state was signed");
        let of = |votes: &Votes| votes.iter().find(|(who, _)| *who == self.start.who[node]).unwrap().1.clone();
        if is_vote {
            let key = (sheet.round, block);
            self.ever.1.entry(key).or_default().insert(node, of(&sheet.block.votes));
            if !is_lost {
                self.votes.entry(key).or_default().insert(node, of(&sheet.block.votes));
            }
        } else {
            let key = (sheet.round, block, sheet.since);
            self.ever.0.entry(key).or_default().insert(node, of(&sheet.prepares));
            if !is_lost {
                self.prepares.entry(key).or_default().insert(node, of(&sheet.prepares));
            }
        }
    }

    /// One thing that happens somewhere.
    fn step(&mut self, dice: &mut Dice) {
        let node = dice.roll(self.honest as u64) as usize;
        if dice.roll(16) == 0 {
            let groups = [1, 1, 2, 3][dice.roll(4) as usize];
            self.group.iter_mut().for_each(|group| *group = dice.roll(groups));
        }
        let status = self.status(node);
        let is_over = status["height"] == 2;
        let round = status["round"].as_u64().unwrap() as u32;
        match dice.roll(24) {
            0 | 1 if !is_over => {
                let last = self.prepares.keys().map(|key| key.0).max().unwrap_or(0);
                let to = match dice.roll(8) {
                    0 => round + dice.roll(4) as u32,
                    1 | 2 => round + 1,
                    _ if last > round => last,
                    _ if dice.roll(3) == 0 => round + 1,
                    _ => return,
                };
                let to = format!("round {to}");
                self.call(dice, node, &to, "");
            }
            2..=5 if !is_over => {
                let by = self.proposer(round);
                let node = if by < self.honest && self.status(by)["round"] == round { by } else { node };
                let market = self.start.net.dir.join(format!("m{}", dice.roll(3)));
                self.call(dice, node, &format!("propose {}", market.display()), "");
            }
            6..=13 if !is_over => {
                // Of this round, if there is one: the proposal of an honest node, or whatever a dishonest one says.
                let known: Vec<Key> = self.prepares.keys().filter(|key| key.0 == round).copied().collect();
                let key = if self.proposer(round) >= self.honest || known.is_empty() || dice.roll(10) == 0 {
                    let since = dice.roll(2).checked_sub(1).and(round.checked_sub(1 + dice.roll(3) as u32));
                    let blocks = if dice.roll(8) == 0 { 4 } else { 3 };
                    (round, dice.roll(blocks) as usize, since)
                } else {
                    known[dice.roll(known.len() as u64) as usize]
                };
                let sheet = self.sheet(dice, key, node);
                self.call(dice, node, "prepare", &json!(sheet).to_string());
            }
            _ => {
                let known: Vec<Key> = self.prepares.keys().copied().collect();
                if known.is_empty() {
                    return;
                }
                // Mostly what many have prepared, but anything can come late.
                let mut some = [0; 3].map(|_| known[dice.roll(known.len() as u64) as usize]);
                some.sort_by_key(|key| self.prepares[key].len());
                let key = some[if dice.roll(4) == 0 { 0 } else { 2 }];
                let sheet = self.sheet(dice, key, node);
                let word = ["vote", "vote", "learn", "learn", "learn", "commit"][dice.roll(6) as usize];
                let said = self.call(dice, node, word, &json!(sheet).to_string());
                if word == "commit" && !is_over && self.status(node)["height"] == 2 {
                    self.finalized[node] = Some(key.1);
                    assert!(self.finalized.iter().flatten().all(|block| *block == key.1), "{:?}", self.finalized);
                } else if is_over && word != "commit" {
                    assert!(said.is_none_or(|said| said.is_err()));
                }
            }
        }
    }

    /// Nothing that honest nodes ever signed, together with all that anybody could add, breaks a rule or names them.
    fn check(&self) {
        let (prepares, votes) = &self.ever;
        let all = self.start.keys.len();
        let is_ready = |round, block| {
            let of = |key: &&Key| (key.0, key.1) == (round, block);
            prepares.keys().filter(of).any(|key| is_many(prepares[key].len() + all - self.honest, all))
        };
        for node in 0..self.honest {
            let prepared: Vec<_> =
                prepares.iter().filter(|(_, by)| by.contains_key(&node)).map(|(key, _)| *key).collect();
            let voted: Vec<_> = votes.iter().filter(|(_, by)| by.contains_key(&node)).map(|(key, _)| *key).collect();
            assert!(follows(&prepared, &voted, &is_ready), "{prepared:?} {voted:?}");
        }
        let named = |by: &BTreeMap<usize, String>| -> Votes {
            by.iter().map(|(node, signature)| (self.start.who[*node].clone(), signature.clone())).collect()
        };
        let votes: Vec<_> = votes.iter().map(|(key, by)| (key.0, &*self.start.ids[key.1], named(by))).collect();
        let prepares: Vec<_> =
            prepares.iter().map(|(key, by)| ((key.0, &*self.start.ids[key.1], key.2), named(by))).collect();
        let votes: Vec<_> = votes.iter().map(|(round, block, by)| (*round, *block, by)).collect();
        let prepares: Vec<_> = prepares.iter().map(|(key, by)| (*key, by)).collect();
        assert!(find(&votes, &prepares).is_empty());
    }

    /// One round with an honest proposer who has heard of all certificates, and without the dishonest.
    fn finish(&mut self) {
        let calm = |node: usize, words: &str, given: &str| call(self.node(node), words, given);
        let honest = 0..self.honest;
        if let Some(done) = honest.clone().find(|node| self.status(*node)["height"] == 2) {
            let block = calm(done, "export 2", "").unwrap();
            for node in honest.filter(|node| self.status(*node)["height"] == 1) {
                calm(node, "commit", &block).unwrap();
            }
        } else {
            let last = honest.clone().map(|node| self.status(node)["round"].as_u64().unwrap()).max().unwrap();
            let round = (last as u32 + 1..).find(|round| self.proposer(*round) < self.honest).unwrap();
            let proposer = self.proposer(round);
            for node in honest.clone() {
                match calm(node, "highest", "") {
                    Ok(highest) => _ = calm(proposer, "learn", &highest).unwrap(),
                    Err(why) => assert_eq!(why["error"], "no_certificate"),
                }
            }
            honest.clone().for_each(|node| _ = calm(node, &format!("round {round}"), "").unwrap());
            let market = self.start.net.dir.join("m0");
            let mut block = calm(proposer, &format!("propose {}", market.display()), "").unwrap();
            for word in ["prepare", "vote"] {
                block = honest.clone().fold(block, |block, node| calm(node, word, &block).unwrap());
            }
            honest.for_each(|node| _ = calm(node, "commit", &block).unwrap());
        }
        let heads: BTreeSet<_> = (0..self.honest).map(|node| self.status(node)["head"].to_string()).collect();
        assert_eq!(heads.len(), 1);
        let known = self.finalized.iter().flatten().next();
        assert!(known.is_none_or(|block| heads.contains(&json!(self.start.ids[*block]).to_string())));
    }
}

const PLAY: &str = "WTN_CHAIN_PLAY";
const PLAYS: &str = "WTN_CHAIN_PLAYS";

/// Whatever is lost, late, repeated or killed, and whatever up to a third sign: no height has two blocks, no honest node
/// is named, and one good round ends it. PLAY=N repeats one of them, and PLAYS says how many.
#[test]
fn no_schedule_leads_to_two_blocks_or_to_no_block() {
    static STARTS: OnceLock<Vec<Start>> = OnceLock::new();
    let starts = STARTS.get_or_init(|| [1, 3, 4, 7].map(|count| Start::new(&format!("play{count}"), count)).into());
    let count = std::env::var(PLAYS).map_or(150, |count| count.parse().unwrap());
    let one = |seed: u64, dice: &mut Dice| {
        let start = &starts[[0, 1, 2, 2, 2, 3, 3, 3][dice.roll(8) as usize]];
        let all = start.keys.len();
        let dishonest = (all / 3).min(dice.roll(4) as usize);
        let mut play = Play::new(start, seed, all - dishonest);
        for _ in 0..30 + dice.roll(120) {
            play.step(dice);
        }
        play.check();
        let was_final = play.finalized.iter().any(Option::is_some);
        let has_voted = !play.ever.1.is_empty();
        let has_moved = play.ever.0.keys().any(|key| key.2.is_some());
        let can_end = is_many(play.honest, all);
        if can_end {
            play.finish();
        }
        [1, was_final.into(), has_voted.into(), has_moved.into(), can_end.into(), play.kills]
    };
    replay(PLAY, u64::MAX, one);
    let [runs, finals, voted, moved, ended, kills] = play_rounds(count, one);
    println!("measured chain.plays {runs} finalized={finals} voted={voted} since={moved} ended={ended} kills={kills}");
    assert!([finals, voted - finals, moved, ended, kills].iter().all(|many| many * 20 > runs), "too few of a kind");
}

#[test]
fn a_validator_prepares_one_message_in_a_round() {
    let start = Start::new("once", 4);
    let first = start.sheet((0, 0, None), &[start.net.proposer(2, 0)], &[], None);
    let said = start.call(0, "prepare", &first).unwrap();
    assert!(sheet(&said).prepares.contains(&(start.who[0].clone(), start.prepare(0, (0, 0, None)))));
    assert_eq!(start.call(0, "prepare", &first).unwrap(), said);
    let other = start.sheet((0, 1, None), &[start.net.proposer(2, 0)], &[], None);
    assert_eq!(code(start.call(0, "prepare", &other)), "prepared_another_block");
    // Also the same block only once: with another earlier round it is another message.
    start.go(0, 1);
    let by = start.net.proposer(2, 1);
    start.call(0, "prepare", &start.sheet((1, 0, None), &[by], &[], None)).unwrap();
    let again = start.sheet((1, 0, Some(0)), &[by], &[], Some(start.ready((0, 0, None), &[1, 2, 3])));
    assert_eq!(code(start.call(0, "prepare", &again)), "prepared_another_block");
    let status = start.net.status(0);
    assert_eq!(status["prepared"], json!({"block":start.ids[0],"since":null}));
    assert_eq!((&status["round"], &status["proposer"]), (&json!(1), &json!(start.who[by])));
    // A state that isn't the right one.
    let by = start.net.proposer(2, 0);
    assert_eq!(code(start.call(1, "prepare", &start.sheet((0, 3, None), &[by], &[], None))), "other_state");
    let ready = start.sheet((0, 3, None), &[1, 2, 3], &[], None);
    assert_eq!(code(start.call(1, "vote", &ready)), "other_state");
}

#[test]
fn an_earlier_round_needs_its_certificate() {
    let start = Start::new("since", 4);
    start.go(0, 2);
    let by = start.net.proposer(2, 2);
    let ask = |since, proof| code(start.call(0, "prepare", &start.sheet((2, 0, Some(since)), &[by], &[], proof)));
    let three = |key| Some(start.ready(key, &[1, 2, 3]));
    assert_eq!(ask(0, None), "no_certificate");
    assert_eq!(ask(0, Some(start.ready((0, 0, None), &[1, 2]))), "two_thirds_missing");
    assert_eq!(ask(0, three((0, 1, None))), "other_certificate");
    assert_eq!(ask(1, three((0, 0, None))), "other_certificate");
    assert_eq!(ask(2, three((2, 0, None))), "since_a_later_round");
    assert_eq!(ask(3, three((3, 0, None))), "since_a_later_round");
    assert_eq!(ask(1, three((1, 0, Some(1)))), "since_a_later_round");
    // All of them have to say the same of an earlier round.
    let mut mixed = start.ready((1, 0, None), &[1, 2, 3]);
    mixed.votes[2].1 = start.prepare(3, (1, 0, Some(0)));
    assert_eq!(ask(1, Some(mixed)), "invalid_vote");
    let mut twice = start.ready((1, 0, None), &[1, 2]);
    twice.votes.push(twice.votes[0].clone());
    assert_eq!(ask(1, Some(twice)), "unknown_or_duplicate_voter");
    start.call(0, "prepare", &start.sheet((2, 0, Some(1)), &[by], &[], three((1, 0, None)))).unwrap();
    // Now it is known, and needs no second proof.
    start.go(0, 3);
    start.call(0, "prepare", &start.sheet((3, 0, Some(1)), &[start.net.proposer(2, 3)], &[], None)).unwrap();
}

#[test]
fn a_vote_needs_a_certificate_and_binds_the_later_rounds() {
    let start = Start::new("bound", 4);
    let by = |round| start.net.proposer(2, round);
    let vote = |key: Key, nodes: &[usize]| start.call(0, "vote", &start.sheet(key, nodes, &[], None));
    assert_eq!(code(vote((1, 0, None), &[1, 2])), "two_thirds_missing");
    let said = vote((1, 0, None), &[1, 2, 3]).unwrap();
    assert_eq!(sheet(&said).block.votes, [(start.who[0].clone(), start.vote(0, (1, 0)))]);
    let trail = |node: usize| start.net.nodes[node].join("2.rounds/1.ready");
    assert!(trail(0).exists(), "its certificate is kept");
    assert_eq!(vote((1, 0, None), &[1, 2, 3]).unwrap(), said);
    start.go(0, 3);
    let ask = |key: Key, proof| start.call(0, "prepare", &start.sheet(key, &[by(key.0)], &[], proof));
    let three = |key| Some(start.ready(key, &[1, 2, 3]));
    assert_eq!(code(ask((3, 1, None), None)), "voted_for_another_block");
    assert_eq!(code(ask((3, 1, Some(0)), three((0, 1, None)))), "voted_for_another_block");
    // The same block, or one that so many have prepared since then.
    ask((3, 0, None), None).unwrap();
    start.go(0, 4);
    ask((4, 1, Some(2)), three((2, 1, None))).unwrap();
}

#[test]
fn a_late_vote_does_not_break_what_was_prepared_since() {
    let start = Start::new("late", 4);
    let vote = |node, key: Key| start.call(node, "vote", &start.sheet(key, &[1, 2, 3], &[], None));
    let prepare = |node, key: Key, proof| {
        start.go(node, key.0);
        start.call(node, "prepare", &start.sheet(key, &[start.net.proposer(2, key.0)], &[], proof)).unwrap();
    };
    prepare(0, (2, 1, None), None);
    for round in [0, 1] {
        assert_eq!(code(vote(0, (round, 0, None))), "prepared_another_block_since");
        assert!(!start.net.nodes[0].join(format!("2.rounds/{round}.voted")).exists());
    }
    // For the block of the later round it may still vote, also in an earlier one.
    prepare(1, (2, 0, None), None);
    vote(1, (0, 0, None)).unwrap();
    // And below the round which the later one names.
    prepare(2, (2, 1, Some(1)), Some(start.ready((1, 1, None), &[0, 1, 3])));
    vote(2, (0, 0, None)).unwrap();
}

#[test]
fn a_round_is_a_number_that_costs_nothing() {
    let start = Start::new("numbers", 4);
    let (node, most) = (&start.net.nodes[0], u32::MAX);
    for bad in ["01", "-1", "+1", "1.0", "x", "4294967296", "99999999999999999999999"] {
        assert_eq!(code(call(node, &format!("round {bad}"), "")), "no_round", "{bad}");
    }
    for round in [0, 1, 2, 3, 4, 1000, most - 1, most] {
        let status = value(call(node, &format!("round {round}"), ""));
        assert_eq!(status["round"], round);
        assert_eq!(status["proposer"], start.who[start.net.proposer(2, round)].as_str());
    }
    assert_eq!(files(&node.join("2.rounds")).len(), 7);
    assert_eq!(code(call(node, "round", "")), "no_round");
    assert_eq!(code(call(node, "round 5", "")), "passed_round");
    let by = start.net.proposer(2, most);
    let last = start.sheet((most, 0, Some(most - 1)), &[by], &[], Some(start.ready((most - 1, 0, None), &[1, 2, 3])));
    start.call(0, "prepare", &last).unwrap();
    assert_eq!(
        code(start.call(0, "prepare", &start.sheet((3, 0, None), &[start.net.proposer(2, 3)], &[], None))),
        "passed_round"
    );
    assert_eq!(code(start.call(1, "prepare", &last)), "later_round");
    let mut far: Value = json!(last);
    far["round"] = json!(u64::from(most) + 1);
    assert_eq!(code(call(node, "prepare", &far.to_string())), "json");
}

#[test]
fn only_one_validator_proposes_in_a_round() {
    let start = Start::new("proposer", 4);
    let market = format!("propose {}", start.net.dir.join("m0").display());
    for round in 0..5 {
        let by = start.net.proposer(2, round);
        for node in 0..4 {
            start.go(node, round);
            let said = call(&start.net.nodes[node], &market, "");
            let next = start.net.status(node)["next"].to_string();
            assert_eq!(next.contains("propose"), node == by);
            if node == by {
                let made = said.unwrap();
                let other = market.replace("m0", "m1");
                assert_eq!(call(&start.net.nodes[node], &other, "").unwrap(), made, "it was asked before");
                assert_eq!(sheet(&made).prepares[0].0, start.who[by]);
            } else {
                assert_eq!(code(said), "not_the_proposer");
            }
        }
        let other = start.sheet((round, 0, None), &[(by + 1) % 4], &[], None);
        assert_eq!(code(start.call((by + 2) % 4, "prepare", &other)), "not_proposed");
    }
}

/// wtn#68: two prepared one block and two another, of a proposer who signed both. One round later there is a block.
#[test]
fn a_height_whose_votes_were_split_goes_on() {
    let start = Start::new("split", 4);
    let by = start.net.proposer(2, 0);
    let honest: Vec<_> = (0..4).filter(|node| *node != by).collect();
    for (node, block) in honest.iter().zip([0, 1, 1]) {
        start.call(*node, "prepare", &start.sheet((0, block, None), &[by], &[], None)).unwrap();
        assert_eq!(code(call(&start.net.nodes[*node], "highest", "")), "no_certificate");
    }
    let nodes: Vec<_> = honest.iter().map(|node| &start.net.nodes[*node]).collect();
    nodes.iter().for_each(|node| _ = call(node, "round", "").unwrap());
    let next = &start.net.nodes[start.net.proposer(2, 1)];
    let block = call(next, &format!("propose {}", start.net.dir.join("m2").display()), "").unwrap();
    let all = |block, word: &str| nodes.iter().fold(block, |block: String, node| call(node, word, &block).unwrap());
    let block = all(all(block, "prepare"), "vote");
    nodes.iter().for_each(|node| _ = call(node, "commit", &block).unwrap());
    assert_eq!(start.net.status(honest[0])["head"], start.ids[2].as_str());
}

/// A block that some have voted for is proposed again, by whoever has heard of its certificate.
#[test]
fn the_highest_certificate_is_told_and_proposed_again() {
    let start = Start::new("again", 4);
    let nodes = &start.net.nodes;
    start.call(3, "vote", &start.sheet((0, 0, None), &[0, 1, 3], &[], None)).unwrap();
    let told = call(&nodes[3], "highest", "").unwrap();
    let by = start.net.proposer(2, 1);
    let status = value(call(&nodes[by], "learn", &told));
    assert_eq!(status["certificate"], json!({"round":0,"block":start.ids[0],"since":null}));
    let short = start.sheet((0, 0, None), &[0, 1], &[], None);
    assert_eq!(code(start.call(by, "learn", &short)), "two_thirds_missing");
    start.go(by, 1);
    let made = call(&nodes[by], &format!("propose {}", start.net.dir.join("m2").display()), "").unwrap();
    let made = sheet(&made);
    assert_eq!((id(&made.block), made.since), (start.ids[0].clone(), Some(0)));
    let mut all = made;
    for node in 0..4 {
        start.go(node, 1);
        all = sheet(&start.call(node, "prepare", &all).unwrap());
    }
    (0..4).for_each(|node| all = sheet(&start.call(node, "vote", &all).unwrap()));
    // The certificate comes with that of the earlier round.
    let told = sheet(&call(&nodes[2], "highest", "").unwrap());
    assert_eq!((told.round, told.since, told.proof.unwrap().round), (1, Some(0), 0));
    start.call(0, "commit", &all).unwrap();
    // The plain block without what led to it is enough for the others.
    let block = call(&nodes[0], "export 2", "").unwrap();
    assert!(!block.contains("prepares"));
    call(&nodes[1], "commit", &block).unwrap();
    let trail: Value = value(call(&nodes[0], "trail 2", ""));
    assert_eq!(trail["prepared"].as_array().unwrap().len(), 2);
    assert_eq!(start.net.status(0)["round"], 0);
    assert!(files(&nodes[0].join("2.rounds")).iter().all(|path| path.extension().unwrap() != "proposed"));
}

#[test]
fn a_vote_of_one_kind_round_height_or_chain_is_none_of_another() {
    let start = Start::new("tags", 4);
    let mut texts = BTreeSet::new();
    let mut chain = start.net.chain();
    let other = "f".repeat(64);
    for genesis in [chain.id.clone(), other.clone()] {
        chain.id = genesis;
        for (height, round, block) in
            [(2, 0, &start.ids[0]), (3, 0, &start.ids[0]), (2, 1, &start.ids[0]), (2, 0, &other)]
        {
            texts.insert(vote(&chain, height, round, block).unwrap());
            for since in [None, Some(0), Some(1)] {
                texts.insert(prepare(&chain, height, round, block, since).unwrap());
            }
        }
    }
    assert_eq!(texts.len(), 32);
    assert_eq!(digest("wtn-chain-v3", &start.chain.genesis).unwrap(), start.chain.id);
    // What is signed is part of the format, and is the same in every program.
    let known = |tag: &str, more: Value| {
        let mut all = vec![json!(tag), json!(start.chain.id), json!(2), json!(1), json!(start.ids[0])];
        all.extend(more.as_array().unwrap().clone());
        digest("wtn-chain-v3", json!(all)).unwrap()
    };
    assert_eq!(vote(&start.chain, 2, 1, &start.ids[0]).unwrap(), known("vote", json!([])));
    assert_eq!(prepare(&start.chain, 2, 1, &start.ids[0], Some(0)).unwrap(), known("prepare", json!([0])));
    let Block { parent, state, events, .. } = &start.blocks[0];
    let events = digest("wtn-chain-v3", events).unwrap();
    assert_eq!(start.ids[0], digest("wtn-chain-v3", (2, parent, state, events)).unwrap(), "nothing of the round");
    // Neither counts as the other, and neither in another round.
    let mut mixed = start.sheet((0, 0, None), &[0, 1, 2], &[0, 1, 2], None);
    std::mem::swap(&mut mixed.prepares, &mut mixed.block.votes);
    assert_eq!(code(start.call(3, "vote", &mixed)), "invalid_vote");
    let mut forged = start.sheet((0, 0, None), &[0, 1, start.net.proposer(2, 0)], &[], None);
    forged.prepares.sort();
    forged.prepares.dedup();
    forged.prepares[0].1 = start.vote(0, (0, 0));
    for words in ["prepare", "vote", "learn"] {
        assert_eq!(code(start.call(3, words, &forged)), "invalid_vote");
    }
    let mut later = start.sheet((0, 0, None), &[], &[0, 1, 2], None);
    later.round = 1;
    assert_eq!(code(start.call(3, "commit", &later)), "invalid_vote");
    // Exactly two thirds aren't more.
    let three = Start::new("thirds", 3);
    assert_eq!(code(three.call(0, "vote", &three.sheet((0, 0, None), &[1, 2], &[], None))), "two_thirds_missing");
    assert_eq!(code(three.call(0, "commit", &three.sheet((0, 0, None), &[], &[1, 2], None))), "two_thirds_missing");
    three.call(0, "commit", &three.sheet((0, 0, None), &[0, 1, 2], &[0, 1, 2], None)).unwrap();
    // Whoever finalizes keeps what a later accusation needs.
    let trail = value(call(&three.net.nodes[0], "trail 2", ""));
    assert_eq!(trail["prepared"][0]["block"], three.ids[0].as_str());
}

#[test]
fn what_binds_is_on_the_disk_before_each_signature() {
    use std::os::unix::fs::MetadataExt;
    let start = Start::new("synced", 4);
    let node = &start.net.nodes[0];
    let folder = node.join("2.rounds");
    let proof = || Some(start.ready((0, 0, None), &[1, 2, 3]));
    let by = |round| start.net.proposer(2, round);
    let round = (0..4).find(|round| by(*round) == 0).unwrap() + 4;
    let prepared = start.sheet((1, 0, Some(0)), &[by(1)], &[], proof());
    let voted = start.sheet((1, 0, Some(0)), &[1, 2, 3], &[], proof());
    let market = format!("propose {}", start.net.dir.join("m0").display());
    for (to, words, given, names) in [
        (1, "prepare", json!(prepared).to_string(), ["0.ready", "1.prepared"].map(String::from)),
        (1, "vote", json!(voted).to_string(), ["1.ready", "1.voted"].map(String::from)),
        (round, &market, String::new(), ["1.ready".into(), format!("{round}.prepared")]),
    ] {
        let is_new = !folder.exists();
        SYNCED.take();
        start.go(0, to);
        if is_new {
            assert_eq!(SYNCED.take()[0], fs::metadata(node).unwrap().ino(), "the folder is in that of the node");
        }
        for _ in 0..2 {
            SYNCED.take();
            call(node, words, &given).unwrap();
            let number = |path: PathBuf| fs::metadata(path).unwrap().ino();
            let wanted: Vec<_> =
                names.iter().flat_map(|name| [number(folder.join(name)), number(folder.clone())]).collect();
            assert!(SYNCED.take().ends_with(&wanted), "{words}");
        }
    }
}

#[test]
fn a_process_that_ends_at_any_write_of_a_round_can_go_on() {
    const TEST: &str = "tests::rounded::a_process_that_ends_at_any_write_of_a_round_can_go_on";
    if has_played() {
        return;
    }
    let start = Start::new("killed", 4);
    let mine = start.net.dir.join("mine");
    let by = start.net.proposer(2, 1);
    let proof = || Some(start.ready((0, 0, None), &[0, 1, 2, 3]));
    let known = start.sheet((0, 0, None), &[0, 1, 2, 3], &[], None);
    let asked = start.sheet((1, 0, Some(0)), &[by], &[], proof());
    let ready = start.sheet((1, 0, Some(0)), &[0, 1, 2, 3], &[], proof());
    let done = start.sheet((1, 0, Some(0)), &[0, 1, 2, 3], &[0, 1, 2, 3], proof());
    let market = format!("propose {}", start.net.dir.join("m0").display());
    let [known, asked, ready, done] = [known, asked, ready, done].map(|sheet| json!(sheet).to_string());
    let other = json!(start.sheet((1, 1, None), &[by], &[], None)).to_string();
    let fresh = &start.net.nodes[by];
    let moved = start.net.dir.join("moved");
    copy(fresh, &moved);
    call(&moved, "round 1", "").unwrap();
    for (from, words, given) in [
        (fresh, "round 1", ""),
        (fresh, "learn", &known),
        (&moved, &market, ""),
        (&moved, "prepare", &asked),
        (&moved, "vote", &ready),
        (&moved, "commit", &done),
    ] {
        copy(from, &mine);
        let whole = call(&mine, words, given);
        let mut at = 1;
        loop {
            copy(from, &mine);
            if !is_ended(TEST, (&mine, words, given), at) {
                break;
            }
            let what = format!("{words} at {at}");
            let status = value(call(&mine, "status", ""));
            if status["height"] == 1 {
                assert_eq!(call(&mine, words, given), whole, "{what}");
            } else {
                assert_eq!(status["head"], start.ids[0].as_str(), "{what}");
            }
            if words == "prepare" {
                assert_eq!(code(call(&mine, "prepare", &other)), "prepared_another_block", "{what}");
            }
            if status["height"] == 1 && words != "commit" {
                for (words, given) in [("vote", &ready), ("commit", &done)] {
                    call(&mine, words, given).unwrap();
                }
            }
            assert_eq!(value(call(&mine, "status", ""))["height"], 2, "{what}");
            at += 1;
        }
        assert!(at > 4, "{words} has {at} places");
    }
}

#[test]
fn damaged_files_of_a_round_are_refused_and_stay() {
    let start = Start::new("damaged", 4);
    let (node, folder) = (&start.net.nodes[0], start.net.nodes[0].join("2.rounds"));
    let proof = || Some(start.ready((0, 0, None), &[1, 2, 3]));
    let voted = start.sheet((1, 0, Some(0)), &[1, 2, 3], &[], proof());
    start.go(0, 1);
    let asked = start.sheet((1, 0, Some(0)), &[start.net.proposer(2, 1)], &[], proof());
    start.call(0, "prepare", &asked).unwrap();
    start.call(0, "vote", &voted).unwrap();
    let is_refused = |what: &str| {
        let before = files(&folder);
        for (words, sheet) in [("status", &asked), ("prepare", &asked), ("vote", &voted), ("round", &asked)] {
            assert_eq!(code(start.call(0, words, sheet)), "damaged_rounds", "{what}: {words}");
        }
        assert_eq!(files(&folder), before, "{what}");
    };
    let text = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
    for name in ["0.ready", "1.ready", "1.prepared", "1.voted"] {
        let whole = text(name);
        let other = if name == "1.ready" { "0.ready" } else { "1.ready" };
        let changed =
            [String::new(), whole[..whole.len() - 1].into(), whole.replace(&start.ids[0], &start.ids[1]), text(other)];
        for (i, text) in changed.iter().enumerate() {
            fs::write(folder.join(name), text).unwrap();
            is_refused(&format!("{name} {i}"));
        }
        fs::write(folder.join(name), &whole).unwrap();
        // As if it were of another round.
        let round = if name.starts_with('0') { 1 } else { 0 };
        let moved = folder.join(format!("{}{}", round + 7, &name[1..]));
        fs::write(&moved, &whole).unwrap();
        is_refused(&format!("{name} moved"));
        fs::remove_file(moved).unwrap();
    }
    for name in ["0.ready", "1.ready"] {
        let whole = text(name);
        let mut forged: Ready = serde_json::from_str(&whole).unwrap();
        forged.votes[0].1 = forged.votes[1].1.clone();
        fs::write(folder.join(name), json!(forged).to_string()).unwrap();
        is_refused(&format!("{name} forged"));
        fs::remove_file(folder.join(name)).unwrap();
        is_refused(&format!("{name} gone"));
        fs::write(folder.join(name), whole).unwrap();
    }
    for (name, more) in [("1.prepared", json!([start.ids[0], 0])), ("1.voted", json!([start.ids[0]]))] {
        let whole = text(name);
        let signed = [json!(["0".repeat(64)]), more].map(|part| part.as_array().unwrap().clone()).concat();
        fs::write(folder.join(name), json!(signed).to_string()).unwrap();
        is_refused(&format!("{name} of another text"));
        fs::write(folder.join(name), whole).unwrap();
    }
    for name in ["01.round", "x.voted", "4294967296.round", "-1.prepared"] {
        fs::write(folder.join(name), "").unwrap();
        is_refused(name);
        fs::remove_file(folder.join(name)).unwrap();
    }
    // What another program leaves there says nothing.
    fs::write(folder.join(".DS_Store"), "").unwrap();
    fs::write(folder.join(".pending-1"), "").unwrap();
    start.call(0, "vote", &voted).unwrap();
    let elsewhere = start.net.dir.join("elsewhere");
    fs::rename(&folder, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &folder).unwrap();
    is_refused("a link");
    fs::remove_file(&folder).unwrap();
    fs::write(&folder, "").unwrap();
    assert_eq!(code(call(node, "status", "")), "damaged_rounds");
    // What the others finalize doesn't depend on it.
    let done = start.sheet((1, 0, Some(0)), &[], &[1, 2, 3], None);
    start.call(0, "commit", &done).unwrap();
    assert_eq!(start.net.status(0)["height"], 2);
}

/// Of a body as long as may be, with 64 validators in each certificate.
#[test]
fn the_longest_proposal_goes_through_a_round() {
    let net = Net::empty("longest", 64);
    net.open();
    net.init(&format!("init --rounds {}", net.market().display()));
    net.block();
    let line = format!("# {}", "\"".repeat(9_000));
    net.deal(&vec![line.as_str(); 250].join("\n"));
    let chain = net.chain();
    let by = net.proposer(2, 0);
    let made = sheet(&call(&net.nodes[by], &format!("propose {}", net.market().display()), "").unwrap());
    let length = made.block.encode().unwrap().len();
    assert!(length + 200_000 > MOST && made.block.events[1].len() < 250 * line.len(), "{length}");
    let block = id(&made.block);
    let sign = |text: String| -> Votes {
        let one = |node: &PathBuf| {
            let key = signing_key(node).unwrap();
            (lines::to_hex(key.verifying_key().as_bytes()), lines::to_hex(&key.sign(text.as_bytes()).to_bytes()))
        };
        net.nodes.iter().map(one).collect()
    };
    let earlier = u32::MAX - 1;
    let proof = Ready {
        round: earlier,
        block: block.clone(),
        since: None,
        votes: sign(prepare(&chain, 2, earlier, &block, None).unwrap()),
    };
    let (round, since) = (u32::MAX, Some(earlier));
    let prepares = sign(prepare(&chain, 2, round, &block, since).unwrap());
    let votes = sign(vote(&chain, 2, round, &block).unwrap());
    let sheet = Sheet { round, since, proof: Some(proof), prepares, block: Block { votes, ..made.block } };
    let given = json!(sheet).to_string();
    assert!(given.len() as u64 <= LIMIT, "{}", given.len());
    let node = &net.nodes[(by + 1) % 64];
    call(node, &format!("round {round}"), "").unwrap();
    for words in ["prepare", "vote", "commit"] {
        call(node, words, &given).unwrap();
    }
    let trail = call(node, "trail 2", "").unwrap();
    assert!((trail.len() as u64) < LIMIT / 2);
}

/// Everything that was signed for two blocks of a height, of which one was finalized in each of two rounds.
fn fork(start: &Start, dice: &mut Dice) -> (Fork, bool) {
    let all = start.keys.len();
    let many = |dice: &mut Dice| -> Vec<usize> {
        let mut nodes: Vec<_> = (0..all).collect();
        while is_many(nodes.len() - 1, all) && dice.roll(5) > 0 {
            nodes.remove(dice.roll(nodes.len() as u64) as usize);
        }
        nodes
    };
    let r = dice.roll(3) as u32;
    let mut rounds = vec![r + dice.roll(3) as u32];
    while rounds[0] > 0 && dice.roll(3) > 0 {
        rounds.insert(0, dice.roll(u64::from(rounds[0])) as u32);
    }
    let sinces: Vec<_> = [None].into_iter().chain(rounds.iter().copied().map(Some)).collect();
    let mut prepared: Vec<_> =
        rounds.iter().zip(sinces).map(|(round, since)| start.ready((*round, 1, since), &many(dice))).collect();
    prepared.push(start.ready((r, 0, None), &many(dice)));
    let is_whole = dice.roll(2) == 0;
    if !is_whole {
        prepared.remove(dice.roll(prepared.len() as u64) as usize);
    }
    let mut trail = |key, prepared| {
        let votes = many(dice);
        let block = start.sheet(key, &[], &votes, None).block.certificate().unwrap();
        serde_json::from_value(json!({"certificate":block.written(),"prepared":prepared})).unwrap()
    };
    let last = *rounds.last().unwrap();
    let trails = [trail((r, 0, None), json!([])), trail((last, 1, None), json!(prepared))];
    (Fork { genesis: start.chain.genesis.clone(), trails }, is_whole)
}

/// `caught` of the proof.
#[test]
fn two_finalized_blocks_name_more_than_a_third() {
    let starts = [1, 3, 4, 7].map(|count| Start::new(&format!("caught{count}"), count));
    let made = play_rounds(3000, |_, dice| {
        let start = &starts[dice.roll(4) as usize];
        let (fork, is_whole) = fork(start, dice);
        let (said, broke) = fork.judge(&start.chain.id).unwrap();
        let named = said["named"].as_array().unwrap().len();
        assert_eq!(named, broke.len());
        let is_caught = named * 3 > start.keys.len();
        assert!(is_caught || !is_whole && said["missing"].is_object(), "{said}");
        assert!(!is_whole || said["missing"].is_null(), "{said}");
        let first = u64::from(fork.trails[0].certificate.round);
        assert!(
            said["missing"]["round"].as_u64().is_none_or(|round| round >= first),
            "nothing below shows more: {said}"
        );
        // Nobody is named by what they did not sign.
        let (mut forged, mut trail) = (json!(fork), json!(fork.trails[1]));
        if let Some(signature) = trail.pointer_mut("/prepared/0/votes/0/1") {
            *signature = json!("0".repeat(128));
            forged["trails"][1] = trail;
            let forged: Fork = serde_json::from_value(forged).unwrap();
            assert_eq!(forged.judge(&start.chain.id).err().unwrap().to_string(), "invalid_vote");
        }
        let mut kinds = [0, 0];
        if named > 0 {
            let genesis = start.chain.genesis.clone();
            let accusation = Accusation { genesis, height: 2, broke };
            let judged = judge(json!(accusation).to_string().as_bytes(), &start.chain.id).unwrap();
            assert_eq!(judged["named"].as_object().unwrap().len(), named);
            let has = |kind: &str| u64::from(judged["named"].to_string().contains(kind));
            kinds = [has("twice"), has("left")];
        }
        [u64::from(is_whole), u64::from(said["missing"].is_object()), kinds[0], kinds[1]]
    });
    assert!(made.iter().all(|count| *count > 300), "{made:?}");
}

/// Half of four sign everything, and each of the others follows the rules on its own side.
#[test]
fn a_fork_names_its_makers_and_nobody_else() {
    for name in ["same", "later", "since"] {
        let start = Start::new(&format!("fork-{name}"), 4);
        let (a, b, x, y) = (0, 1, 2, 3);
        // In which round the second block is finalized, and in which others it was prepared.
        let (last, since) = [("same", (0, None)), ("later", (1, None)), ("since", (2, Some(1)))]
            .into_iter()
            .find_map(|(it, rounds)| (it == name).then_some(rounds))
            .unwrap();
        let follow = |node: usize, (round, block, since): Key, proof: Option<Ready>| {
            start.go(node, round);
            // The proposer may be one who isn't in the certificate.
            let by = start.net.proposer(2, round);
            let asked = start.sheet((round, block, since), &[by], &[], proof.clone());
            start.call(node, "prepare", &asked).unwrap();
            start.call(node, "vote", &start.sheet((round, block, since), &[a, b, node], &[], proof)).unwrap();
        };
        follow(x, (0, 0, None), None);
        let one = start.sheet((0, 0, None), &[a, b, x], &[a, b, x], None);
        start.call(x, "commit", &one).unwrap();
        let proof = since.map(|round| {
            follow(y, (round, 1, None), None);
            start.ready((round, 1, None), &[a, b, y])
        });
        follow(y, (last, 1, since), proof);
        let two = start.sheet((last, 1, since), &[a, b, y], &[a, b, y], None);
        start.call(y, "commit", &two).unwrap();
        let named: BTreeSet<_> = [a, b].map(|node| start.who[node].clone()).into();
        let of = |said: &Value| -> BTreeSet<String> { serde_json::from_value(said["named"].clone()).unwrap() };
        // Whoever gets the other block says so, and does nothing more at any height.
        let block = call(&start.net.nodes[y], "export 2", "").unwrap();
        assert_eq!(code(call(&start.net.nodes[x], "commit", &block)), "two_finalized_heads");
        for words in ["propose x", "prepare", "vote", "learn", "round", "commit"] {
            assert_eq!(code(call(&start.net.nodes[x], words, &block)), "two_finalized_heads", "{words}");
        }
        let faults = start.net.status(x)["faults"].clone();
        assert!(faults[0]["named"].as_array().unwrap().is_empty(), "{faults}");
        assert_eq!(faults[0]["missing"], json!({"round":last,"block":start.ids[1]}));
        assert_eq!(code(call(&start.net.nodes[x], "evidence 2", "")), "missing_certificate");
        // With the certificates of the other side it says who it was.
        let trail = call(&start.net.nodes[y], "trail 2", "").unwrap();
        let said = value(call(&start.net.nodes[x], "accuse", &trail));
        assert_eq!((of(&said), said.get("missing")), (named.clone(), None), "{name}");
        assert_eq!(of(&start.net.status(x)["faults"][0]), named);
        let evidence = call(&start.net.nodes[x], "evidence 2", "").unwrap();
        let judged = value(call("-", &format!("judge {}", start.chain.id), &evidence));
        let kind = if name == "same" { "twice" } else { "left" };
        assert_eq!(judged["named"], json!({&start.who[a]:kind,&start.who[b]:kind}));
        let [first, second] = ["trail 1", "trail 2"].map(|words| value(call(&start.net.nodes[y], words, "")));
        let heights = json!({"genesis":start.chain.genesis,"trails":[first,second]}).to_string();
        assert_eq!(code(call(&start.net.nodes[x], "accuse", &heights)), "other_height");
        // Less evidence takes nothing away.
        assert_eq!(code(call(&start.net.nodes[x], "commit", &block)), "two_finalized_heads");
        assert_eq!(of(&start.net.status(x)["faults"][0]), named);
        // And a third block doesn't take the place of the second.
        let third = start.sheet((last, 2, None), &[a, b, x, y], &[a, b, x, y], None);
        let ready = start.ready((last, 2, None), &[a, b, x, y]);
        let trail = json!({"certificate":third.block.certificate().unwrap().written(),"prepared":[ready]}).to_string();
        let other = value(call(&start.net.nodes[x], "accuse", &trail));
        assert!(of(&other).len() > named.len() && other["heads"] != said["heads"], "{other}");
        assert_eq!(start.net.status(x)["faults"][0]["heads"], said["heads"]);
        fs::write(start.net.nodes[x].join("2.fault"), "{}").unwrap();
        assert_eq!(code(call(&start.net.nodes[x], "status", "")), "damaged_evidence");
    }
}

#[test]
fn evidence_has_two_forms_and_no_other() {
    let start = Start::new("forms", 4);
    let pin = start.chain.id.clone();
    let prepared = |node, key: Key| Prepared {
        round: key.0,
        block: start.ids[key.1].clone(),
        since: key.2,
        signature: start.prepare(node, key),
    };
    let voted = |node, key: (u32, usize)| Voted {
        round: key.0,
        block: start.ids[key.1].clone(),
        signature: start.vote(node, key),
    };
    let say = |who: usize, height, broke: Broke| {
        let genesis = start.chain.genesis.clone();
        let given = json!(Accusation { genesis, height, broke: vec![(start.who[who].clone(), broke)] });
        call("-", &format!("judge {pin}"), &given.to_string())
    };
    let twice = |one, two| say(0, 2, Broke::Twice(prepared(0, one), prepared(0, two)));
    let left = |one, two| say(0, 2, Broke::Left(voted(0, one), prepared(0, two)));
    let named = |said: Said, kind: &str| assert_eq!(value(said), json!({"height":2,"named":{&start.who[0]:kind}}));
    named(twice((1, 0, None), (1, 1, None)), "twice");
    named(twice((1, 0, None), (1, 1, Some(0))), "twice");
    named(left((1, 0), (2, 1, None)), "left");
    named(left((1, 0), (3, 1, Some(0))), "left");
    // The same block with another earlier round is against the rules, but it isn't what the proof says can be shown.
    for said in [
        twice((1, 0, None), (1, 0, None)),
        twice((1, 0, None), (1, 0, Some(0))),
        twice((1, 0, None), (2, 1, None)),
        left((1, 0), (2, 0, None)),
        left((1, 0), (1, 1, None)),
        left((2, 0), (1, 1, None)),
        left((1, 0), (3, 1, Some(1))),
        left((1, 0), (3, 1, Some(2))),
    ] {
        assert_eq!(code(said), "no_fault");
    }
    let good = || Broke::Twice(prepared(0, (1, 0, None)), prepared(0, (1, 1, None)));
    assert_eq!(code(say(1, 2, good())), "invalid_vote", "of somebody else");
    assert_eq!(code(say(0, 3, good())), "invalid_vote", "of another height");
    assert_eq!(code(say(0, 2, Broke::Twice(prepared(0, (1, 0, None)), prepared(1, (1, 1, None))))), "invalid_vote");
    let vote = voted(0, (1, 1));
    let vote = Prepared { round: 1, block: vote.block, since: None, signature: vote.signature };
    assert_eq!(code(say(0, 2, Broke::Twice(prepared(0, (1, 0, None)), vote))), "invalid_vote", "of another kind");
    // Without anybody, with another chain, with other forms, and a chain without rounds.
    let given = |genesis, broke: Value| json!({"genesis":genesis,"height":2,"broke":broke}).to_string();
    let genesis = &start.chain.genesis;
    let judge = |given: String, pin: &str| code(call("-", &format!("judge {pin}"), &given));
    assert_eq!(judge(given(genesis, json!([])), &pin), "no_evidence");
    let one = json!([[start.who[0], good()]]);
    assert_eq!(judge(given(genesis, one.clone()), &start.ids[0]), "other_chain");
    assert_eq!(judge(given(genesis, json!([[start.who[0], {"voted":[]}]])), &pin), "json");
    let plain = Genesis { state: Some(STATE.into()), ..genesis.clone() };
    let plain_pin = Chain::new(plain.clone()).unwrap().id;
    assert_eq!(judge(given(&plain, one), &plain_pin), "other_format");
    let certificates = [0, 1].map(|block| {
        let block = start.sheet((0, block, None), &[], &[0, 1, 2], None).block;
        Block { round: None, ..block.certificate().unwrap() }
    });
    assert_eq!(judge(json!({"genesis":genesis,"certificates":certificates}).to_string(), &pin), "other_format");
}
