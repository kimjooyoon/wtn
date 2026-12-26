//! Every order in which honest validators can prepare and vote, over all rounds up to a number, while the others sign
//! anything and every message may be held back or come late. What one validator does in a state is asked of the program
//! once; how the states of several go together is counted here. Nothing of rounds.rs is used.

use std::collections::{HashMap, HashSet};

use super::{Key, Lab, named};
use crate::tests::*;

/// All that a validator has on its disk for the height, read back from its files.
#[derive(Clone, Default, PartialEq, Eq, Hash, Debug)]
struct Local {
    round: u32,
    prepared: BTreeMap<u32, (usize, Option<u32>)>,
    voted: BTreeMap<u32, usize>,
    ready: BTreeMap<u32, (usize, Option<u32>)>,
}
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Act {
    /// With the certificate of the earlier round, if there is one.
    Prepare(Key, Option<Key>),
    Vote(Key),
    /// By the node itself, in a round that is its own.
    Propose(u32, usize),
}

type Files = Vec<(String, Vec<u8>)>;

struct Machine<'a> {
    lab: &'a Lab,
    node: usize,
    quorum: Vec<usize>,
    ids: HashMap<Local, u32>,
    states: Vec<(Local, Files)>,
    next: HashMap<(u32, Act), Option<u32>>,
    calls: u64,
}

/// `Follows` of the proof, for one who has these certificates.
fn allowed(at: &Local, act: Act) -> bool {
    match act {
        Act::Prepare((r, x, s), proof) => {
            let known = |p: u32| at.ready.get(&p).is_some_and(|it| it.0 == x);
            let is_shown = |p: u32| proof.is_some_and(|it| (it.0, it.1) == (p, x)) && at.ready.get(&p).is_none_or(|it| it.0 == x);
            r >= at.round
                && at.prepared.get(&r).is_none_or(|it| *it == (x, s))
                && s.is_none_or(|p| p < r && (known(p) || is_shown(p)))
                && at.voted.iter().all(|(v, y)| *v >= r || *y == x || s.is_some_and(|p| p >= *v))
        }
        Act::Vote((r, x, _)) => {
            at.ready.get(&r).is_none_or(|it| it.0 == x)
                && at.prepared.iter().all(|(q, (y, s))| r >= *q || *y == x || s.is_some_and(|p| p >= r))
        }
        Act::Propose(..) => true,
    }
}

impl<'a> Machine<'a> {
    fn new(lab: &'a Lab, node: usize) -> Self {
        let count = lab.keys.len();
        let quorum = (0..count).rev().take(count * 2 / 3 + 1).collect();
        let (ids, states) = (HashMap::from([(Local::default(), 0)]), vec![(Local::default(), vec![])]);
        Self { lab, node, quorum, ids, states, next: HashMap::new(), calls: 0 }
    }

    fn folder(&self) -> PathBuf {
        self.lab.net.nodes[self.node].join("2.rounds")
    }

    fn call(&mut self, words: &str, given: &Value) -> Said {
        self.calls += 1;
        self.lab.call(self.node, words, given)
    }

    fn read(&self) -> (Local, Files) {
        let mut local = Local::default();
        let mut all = Vec::new();
        let Ok(files) = fs::read_dir(self.folder()) else { return (local, all) };
        for file in files {
            let path = file.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_string();
            let bytes = fs::read(&path).unwrap();
            let (round, kind) = name.split_once('.').unwrap();
            let block = |id: &Value| self.lab.ids.iter().position(|it| id == it.as_str()).unwrap();
            let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            if kind != "proposed" {
                let round: u32 = round.parse().unwrap();
                local.round = local.round.max(round);
                let since = |it: &Value| it.as_u64().map(|it| it as u32);
                match kind {
                    "round" => {}
                    "prepared" => _ = local.prepared.insert(round, (block(&value[1]), since(&value[2]))),
                    "voted" => _ = local.voted.insert(round, block(&value[1])),
                    "ready" => _ = local.ready.insert(round, (block(&value["block"]), since(&value["since"]))),
                    _ => panic!("{name}"),
                }
            }
            all.push((name, bytes));
        }
        (local, all)
    }

    fn step(&mut self, from: u32, act: Act) -> Option<u32> {
        if let Some(to) = self.next.get(&(from, act)) {
            return *to;
        }
        let (at, files) = self.states[from as usize].clone();
        let folder = self.folder();
        let _ = fs::remove_dir_all(&folder);
        if !files.is_empty() {
            fs::create_dir(&folder).unwrap();
            files.iter().for_each(|(name, bytes)| fs::write(folder.join(name), bytes).unwrap());
        }
        let quorum = self.quorum.clone();
        let said = match act {
            Act::Prepare(key, proof) => {
                if key.0 > at.round {
                    self.call(&format!("round {}", key.0), &json!(0)).unwrap();
                }
                let by = self.lab.proposer(2, key.0 as usize);
                let mut sheet = self.lab.sheet(key, &[by], &[], proof.map(|key| self.lab.ready(key, &quorum)));
                if by == self.node {
                    // It never signs what it hasn't got from itself: only the rule is asked for here.
                    sheet["prepares"] = json!([self.lab.prepare(by, key)]);
                }
                self.call("prepare", &sheet)
            }
            Act::Vote(key) => self.call("vote", &self.lab.sheet(key, &quorum, &[], None)),
            Act::Propose(round, market) => {
                if round > at.round {
                    self.call(&format!("round {round}"), &json!(0)).unwrap();
                }
                let market = self.lab.net.dir.join(format!("m{market}"));
                self.call(&format!("propose {}", market.display()), &json!(0))
            }
        };
        let (new, files) = self.read();
        let is_right = allowed(&at, act);
        if !matches!(act, Act::Propose(..)) {
            assert_eq!(said.is_ok(), is_right, "{at:?} {act:?} {said:?}");
        }
        // What was signed is that one text, and it is among the files.
        let to = said.ok().map(|said| {
            let said: Value = said.parse().unwrap();
            let has = |votes: &Value, own: Value| votes.as_array().unwrap().contains(&own);
            match act {
                Act::Vote((r, x, _)) => {
                    assert!(has(&said["block"]["votes"], self.lab.vote(self.node, r, x)));
                    assert_eq!(new.voted.get(&r), Some(&x));
                }
                _ => {
                    let (x, s) = new.prepared[&new.round];
                    let key = (new.round, x, s);
                    assert!(has(&said["prepares"], self.lab.prepare(self.node, key)));
                    let named = s.and_then(|p| Some((p, new.ready.get(&p)?.0, new.ready[&p].1)));
                    assert!(allowed(&at, Act::Prepare(key, named)), "{at:?} {act:?} {key:?}");
                    if let Act::Prepare(asked, _) = act {
                        assert_eq!(key, asked);
                    }
                }
            }
            // Nothing that was there before is gone or another.
            assert!(at.prepared.iter().all(|(r, it)| new.prepared[r] == *it), "{at:?} {new:?}");
            assert!(at.voted.iter().all(|(r, it)| new.voted[r] == *it), "{at:?} {new:?}");
            assert!(new.voted.iter().all(|(r, x)| new.ready[r].0 == *x), "{new:?}");
            // `Broke` of the proof can't be shown.
            for (r, x) in &new.voted {
                let left = |(q, (y, s)): (&u32, &(usize, Option<u32>))| r < q && y != x && s.is_none_or(|p| p < *r);
                assert!(!new.prepared.iter().any(left), "{new:?}");
            }
            let id = self.states.len() as u32;
            let id = *self.ids.entry(new.clone()).or_insert(id);
            if id as usize == self.states.len() {
                self.states.push((new, files));
            }
            id
        });
        self.next.insert((from, act), to);
        to
    }
}

struct Found {
    states: usize,
    steps: u64,
    finals: usize,
    forks: Vec<Vec<u32>>,
}

/// Of `honest` among all, with blocks 0 and 1 and the rounds below `rounds`. The proposer may be anybody's friend: each
/// round has a proposal for whatever somebody could want.
fn search(machine: &mut Machine, honest: usize, rounds: u32, most: usize, is_live: bool) -> Found {
    let count = machine.lab.keys.len();
    // As many honest ones as a certificate needs beside all others.
    let needed = count * 2 / 3 + 1 - (count - honest);
    // At most five of them, each with a number below 2^24.
    let pack = |all: &[u32]| all.iter().fold(0u128, |sum, id| sum << 24 | u128::from(*id));
    let unpack = |all: u128| (0..honest).rev().map(|i| (all >> (24 * i)) as u32 & 0xff_ffff).collect::<Vec<u32>>();
    let mut seen: HashSet<u128> = HashSet::from([0]);
    let mut open: Vec<u128> = vec![0];
    let mut found = Found { states: 0, steps: 0, finals: 0, forks: vec![] };
    let own = (0..rounds).find(|round| machine.lab.proposer(2, *round as usize) == machine.node);
    while let Some(all) = open.pop() {
        let all = unpack(all);
        found.states += 1;
        if found.states % 1_000_000 == 0 {
            println!("{} states done, {} open, one validator has {}", found.states, open.len(), machine.states.len());
        }
        if seen.len() > most {
            println!("stopped at {most} states: not all of them");
            break;
        }
        let mut prepared: BTreeMap<Key, usize> = BTreeMap::new();
        let mut voted: BTreeMap<(u32, usize), usize> = BTreeMap::new();
        for id in &all {
            let local = &machine.states[*id as usize].0;
            local.prepared.iter().for_each(|(r, (x, s))| *prepared.entry((*r, *x, *s)).or_default() += 1);
            local.voted.iter().for_each(|(r, x)| *voted.entry((*r, *x)).or_default() += 1);
        }
        let ready: Vec<Key> = prepared.iter().filter(|(_, n)| **n >= needed).map(|(key, _)| *key).collect();
        let finals: BTreeSet<usize> = voted.iter().filter(|(_, n)| **n >= needed).map(|((_, x), _)| *x).collect();
        found.finals += usize::from(!finals.is_empty());
        if finals.len() > 1 {
            found.forks.push(all);
            continue;
        }
        let mut acts: Vec<Act> = ready.iter().map(|key| Act::Vote(*key)).collect();
        for r in 0..rounds {
            acts.extend([0, 1].map(|x| Act::Prepare((r, x, None), None)));
            let earlier = ready.iter().filter(|key| key.0 < r);
            acts.extend(earlier.map(|key| Act::Prepare((r, key.1, Some(key.0)), Some(*key))));
        }
        if let Some(own) = own {
            acts.extend([0, 1].map(|market| Act::Propose(own, market)));
        }
        for (i, id) in all.iter().enumerate() {
            if i > 0 && all[i - 1] == *id {
                continue;
            }
            for act in &acts {
                // What the rules refuse is asked too: `step` compares both answers.
                let round = machine.states[*id as usize].0.round;
                if let Act::Prepare((r, ..), _) | Act::Propose(r, _) = act
                    && *r < round
                {
                    continue;
                }
                let Some(to) = machine.step(*id, *act) else { continue };
                found.steps += 1;
                let mut next = all.clone();
                next[i] = to;
                next.sort();
                assert!(to < 1 << 24);
                if seen.insert(pack(&next)) {
                    open.push(pack(&next));
                }
            }
        }
        if is_live {
            // One good round: its proposer has heard of what the honest ones know.
            let known = all.iter().filter_map(|id| {
                let (round, (block, since)) = machine.states[*id as usize].0.ready.last_key_value()?;
                Some((*round, *block, *since))
            });
            let highest = known.max_by_key(|key| key.0);
            let wanted = highest.map_or(vec![0, 1], |key| vec![key.1]);
            for block in wanted {
                let key = (rounds, block, highest.map(|key| key.0));
                for id in &all {
                    let then = machine.step(*id, Act::Prepare(key, highest)).expect("nobody is stuck");
                    machine.step(then, Act::Vote(key)).expect("and everybody votes");
                }
            }
        }
    }
    found
}

fn number(name: &str, usual: usize) -> usize {
    std::env::var(name).map_or(usual, |n| n.parse().unwrap())
}

#[test]
#[ignore = "long"]
fn held_no_order_leads_to_two_blocks_or_to_nowhere() {
    IN_MEMORY.set(true);
    let (rounds, most) = (number("BREAK_ROUNDS", 3) as u32, number("BREAK_MOST", 3_000_000));
    let only = number("BREAK_COUNT", 0);
    for (count, honest) in [(3, 2), (4, 3), (5, 4), (6, 4), (7, 5)] {
        if only != count && (only != 0 || count > 4) {
            continue;
        }
        let lab = Lab::new(&format!("model{count}"), count, 2);
        // One who proposes in one of these rounds itself.
        let node = lab.proposer(2, 1);
        let mut machine = Machine::new(&lab, node);
        let start = std::time::Instant::now();
        let found = search(&mut machine, honest, rounds, most, true);
        println!(
            "{honest} honest of {count}, rounds 0..{rounds}: {} states, {} steps, {} with a final block, {} forks; one validator: {} states, {} acts, {} calls, {:?}",
            found.states, found.steps, found.finals, found.forks.len(), machine.states.len(), machine.next.len(), machine.calls, start.elapsed()
        );
        assert!(found.forks.is_empty() && found.finals > 0);
    }
}

/// With one more who is dishonest there are forks, so the search would see one. Each names more than a third, and nobody
/// who followed the rules.
#[test]
#[ignore = "long"]
fn held_each_fork_of_two_among_four_names_them() {
    IN_MEMORY.set(true);
    let lab = Lab::new("forks4", 4, 2);
    let node = lab.proposer(2, 1);
    let mut machine = Machine::new(&lab, node);
    let found = search(&mut machine, 2, number("BREAK_ROUNDS", 3) as u32, 3_000_000, false);
    println!("{} states, {} forks", found.states, found.forks.len());
    let bad: Vec<_> = (0..4).filter(|i| *i != 0 && *i != 1).collect();
    let (genesis, observer) = (lab.net.nodes[0].clone(), lab.net.dir.join("observer"));
    let most = number("BREAK_FORKS", 3000);
    let mut kinds = BTreeMap::<usize, usize>::new();
    for all in found.forks.iter().step_by((found.forks.len() / most).max(1)) {
        let locals: Vec<_> = all.iter().map(|id| machine.states[*id as usize].0.clone()).collect();
        let mut keys = BTreeMap::<Key, Vec<usize>>::new();
        let mut votes = BTreeMap::<usize, (u32, Vec<usize>)>::new();
        for (who, local) in locals.iter().enumerate() {
            local.prepared.iter().for_each(|(r, (x, s))| keys.entry((*r, *x, *s)).or_default().push(who));
            // Any of its votes will do, with those of the others.
            local.voted.iter().for_each(|(r, x)| _ = votes.entry(*x).or_insert((*r, vec![who])));
        }
        let ready: Vec<_> = keys.iter().map(|(key, by)| lab.ready(*key, &[&by[..], &bad].concat())).collect();
        let [one, two] = [0, 1].map(|x| {
            let (round, by) = &votes[&x];
            lab.trail(*round, x, &[&by[..], &bad].concat(), if x == 0 { &ready } else { &[] })
        });
        copy(&genesis, &observer);
        let _ = fs::remove_dir_all(observer.join("2.rounds"));
        // Poorer evidence comes first: without certificates, or some of them many times, and the heads the other way round.
        let n = kinds.values().sum::<usize>();
        let some: Vec<_> = ready.iter().skip(n % 3).step_by(1 + n % 2).cycle().take(n % 7 * 5).cloned().collect();
        let bare = |trail: &Value, prepared: &[Value]| json!({"certificate":trail["certificate"],"prepared":prepared});
        call(&observer, "accuse", &lab.fork(bare(&two, &some), bare(&one, &[]))).unwrap();
        let said = value(call(&observer, "accuse", &lab.fork(one, two)));
        let who: Vec<_> = said["named"].as_array().unwrap().iter().map(|who| who.as_str().unwrap()).collect();
        assert!(who.len() * 3 > 4, "{locals:?} {said}");
        assert!(who.iter().all(|who| bad.iter().any(|i| lab.who[*i] == *who)), "{locals:?} {said}");
        assert!(said["missing"].is_null(), "{locals:?} {said}");
        let shown = value(call("-", &format!("judge {}", lab.pin), &call(&observer, "evidence 2", "").unwrap()));
        assert_eq!(shown["named"].as_object().unwrap().len(), who.len());
        *kinds.entry(who.len()).or_default() += 1;
        let _ = named(&said);
    }
    println!("judged, by how many were named: {kinds:?}");
    assert!(!kinds.is_empty());
}
