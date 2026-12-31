use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::{Engine, prelude::BASE64_STANDARD};
use ed25519_dalek::Signer;
use lines::{Document, Store, Value, json};

use super::*;

#[path = "roundtests.rs"]
mod rounded;

thread_local! {
    static MARKS: Cell<u64> = const { Cell::new(0) };
    /// At which place a call of this thread ends as if the process had, for tests with many calls.
    static KILL_AT: Cell<u64> = const { Cell::new(0) };
    /// Whether nothing is put on the disk here, which would take most of the time of such tests.
    static IN_MEMORY: Cell<bool> = const { Cell::new(false) };
}
const END_AT: &str = "WTN_CHAIN_END_AT";
const ENDED: i32 = 77;

/// Counts the places where the disk changes. A process that was started for it ends at one of them.
pub fn mark() {
    let n = MARKS.get() + 1;
    MARKS.set(n);
    if std::env::var(END_AT).is_ok_and(|at| at == n.to_string()) {
        std::process::exit(ENDED);
    }
    if KILL_AT.get() == n {
        std::panic::resume_unwind(Box::new(ENDED));
    }
}

thread_local! { static SYNCED: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) }; }

/// Counts what is put on the disk. Whether that can be left out.
pub fn synced(file: &File) -> bool {
    SYNCED.with_borrow_mut(|all| all.push(std::os::unix::fs::MetadataExt::ino(&file.metadata().unwrap())));
    IN_MEMORY.get()
}

struct Net {
    dir: PathBuf,
    nodes: Vec<PathBuf>,
}

impl Drop for Net {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

type Said = std::result::Result<String, Value>;

fn call(node: impl AsRef<Path>, words: &str, input: &str) -> Said {
    let args: Vec<String> = words.split_whitespace().map(String::from).collect();
    let mut output = Vec::new();
    let said = run(node.as_ref(), &args, (&mut input.as_bytes(), &mut output)).map_err(|error| fault(&*error))?;
    Ok(String::from_utf8(output).unwrap() + &said)
}

fn code(said: Said) -> String {
    said.expect_err("it was refused")["error"].as_str().unwrap().into()
}

fn value(said: Said) -> Value {
    said.unwrap().parse().unwrap()
}

fn files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { found.extend(files(&path)) } else { found.push(path) }
    }
    found.sort();
    found
}

fn copy(from: &Path, to: &Path) {
    let _ = fs::remove_dir_all(to);
    for file in files(from) {
        let target = to.join(file.strip_prefix(from).unwrap());
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(file, target).unwrap();
    }
}

const PEOPLE: [&str; 7] = ["ann", "bob", "cy", "pat", "jo", "jil", "jan"];

impl Net {
    fn empty(name: &str, count: usize) -> Self {
        let dir = std::env::temp_dir().join(format!("wtn-chain-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("market")).unwrap();
        let nodes = (0..count).map(|i| dir.join(format!("n{i}"))).collect();
        Self { dir, nodes }
    }

    fn market(&self) -> PathBuf {
        self.dir.join("market")
    }

    fn store<D: Document>(&self, name: &str) -> Store<D> {
        Store::with_fixture_keys(self.market().join(name).to_str().unwrap(), self.dir.join("keys"))
    }

    fn deal(&self, statements: &str) {
        self.store::<deals::Ledger>(FILES[1]).add(statements).unwrap_or_else(|why| panic!("{statements}: {why}"));
    }

    fn key(&self, who: &str) {
        let mut store = self.store::<deals::Ledger>(FILES[1]);
        let (statement, is_there) = store.key(who).unwrap();
        if !is_there {
            store.add(&statement).unwrap();
        }
    }

    fn need(&self, statements: &str) {
        self.store::<needs::Document>(FILES[0]).add(statements).unwrap_or_else(|why| panic!("{statements}: {why}"));
    }

    fn init(&self, command: &str) -> String {
        let keys: Vec<_> =
            self.nodes.iter().map(|node| value(call(node, "key", ""))["key"].as_str().unwrap().to_string()).collect();
        let words = format!("{command} {}", keys.join(" "));
        let ids: BTreeSet<_> = self
            .nodes
            .iter()
            .map(|node| value(call(node, &words, ""))["genesis"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ids.len(), 1);
        ids.into_iter().next().unwrap()
    }

    /// Three validators, and a market with keys and tokens in it.
    fn new(name: &str) -> (Self, String) {
        let net = Self::empty(name, 3);
        net.open();
        let pin = net.init(&format!("init {}", net.market().display()));
        (net, pin)
    }

    fn open(&self) {
        for who in PEOPLE {
            self.key(who);
        }
        self.store::<needs::Document>(FILES[0]).key("ann").unwrap();
        self.deal("deposit ann 10000\ndeposit pat 1000\ndeposit bob 2000\ngrant cy 400");
    }

    fn propose(&self) -> Said {
        let status = value(call(&self.nodes[0], "status", ""));
        let is_next = |node: &&PathBuf| call(node, "key", "").unwrap().contains(status["proposer"].as_str().unwrap());
        let node = if status["proposer"].is_null() { &self.nodes[0] } else { self.nodes.iter().find(is_next).unwrap() };
        call(node, &format!("propose {}", self.market().display()), "")
    }

    fn sign(&self, block: String) -> String {
        let all =
            |word: &str, block: String| self.nodes.iter().fold(block, |block, node| call(node, word, &block).unwrap());
        all("vote", if self.chain().has_rounds() { all("prepare", block) } else { block })
    }

    fn commit(&self, block: &str) {
        self.nodes.iter().for_each(|node| _ = call(node, "commit", block).unwrap());
    }

    fn block(&self) {
        self.commit(&self.sign(self.propose().unwrap()));
    }

    /// All validators sign whatever it is, as if they had come together to do so.
    fn collude(&self, mut block: Block) -> String {
        let chain = self.chain();
        block.votes.clear();
        let id = match chain.genesis.state {
            Some(_) => block.certificate().unwrap().id().unwrap(),
            None => digest(V1, (block.height, &block.parent, &block.events)).unwrap(),
        };
        for node in &self.nodes {
            let key = signing_key(node).unwrap();
            block.votes.push((
                lines::to_hex(key.verifying_key().as_bytes()),
                lines::to_hex(&key.sign(id.as_bytes()).to_bytes()),
            ));
        }
        serde_json::to_string(&block).unwrap()
    }

    fn chain(&self) -> Chain {
        Chain::new(serde_json::from_slice(&fs::read(self.nodes[0].join("genesis")).unwrap()).unwrap()).unwrap()
    }
}

fn parsed(block: &str) -> Block {
    serde_json::from_str(block).unwrap()
}

fn hex(text: &str) -> String {
    lines::to_hex(text.as_bytes())
}

/// Every event there is, one block for each part. Nothing is issued after the first.
fn story() -> Vec<String> {
    let proof = format!("sha256-{}", deals::hash(b"1"));
    let check = format!("check-{}", deals::hash(b"has 1"));
    let days = |n: usize| vec!["day"; n].join("\n");
    vec![
        "judge jo\njudge jil\njudge jan\npay ann bob 50 p1\npay ann cy 20\nwithdraw ann 10 w1".into(),
        "offer o1 ann 50 bob\nclaim o1 bob\noffer o2 ann 50\noffer lost ann 30 cy".into(),
        "dispute o1 ann\nclear o1 jo\naccept o1 ann\nclaim o2 cy 31".into(),
        "offer o3 ann 50 bob\nclaim o3 bob\ndispute o3 ann\nrefute o3 jo".into(),
        "refute o3 jil\noffer o5 ann 20\ncancel o5 ann".into(),
        format!("check {}\noffer x1 ann 50 {proof}\noffer x2 ann 50 {proof}\noffer x3 ann 60 {check}", hex("has 1")),
        "prove x1 bob 31\nreuse x2 bob x1\nprove x3 cy 31".into(),
        format!(
            "offer g1 ann 40 {proof}\noffer g2 pat 40 {proof}\noffer g3 pat 40 {proof}\njoin g1 ann fu 60 3 9 40\njoin g2 pat fu 60 3 9 40"
        ),
        format!("join g3 pat other 900 2 5 40\noffer g4 ann 40 {proof}"),
        "reserve fu bob r1\nprove g1 bob 31".into(),
        days(2),
        "offer o6 cy 30\noffer o7 cy 100 bob\nclaim o7 bob\npay cy pat 40".into(),
        "season".into(),
        "offer o8 ann 50 bob\nclaim o8 bob\ndispute o8 ann".into(),
        days(8),
        days(7),
        "pay ann bob 5\n# what somebody else writes here\npay bob ann 5".into(),
        days(9),
        "pay ann bob 7 p2".into(),
    ]
}

const VERBS: [&str; 19] = [
    "grant", "deposit", "pay", "withdraw", "offer", "cancel", "claim", "check", "prove", "reuse", "join", "reserve",
    "judge", "dispute", "clear", "refute", "accept", "day", "season",
];

fn every_start_leads_to_every_later_state(name: &str, init: &str) {
    let net = Net::empty(name, 3);
    if init == "init-agents" {
        for who in PEOPLE {
            net.key(who);
        }
        net.store::<needs::Document>(FILES[0]).key("ann").unwrap();
        net.deal("deposit ann 10000\ndeposit bob 10000");
    } else {
        net.open();
    }
    let text = fs::read_to_string(net.market().join(FILES[1])).unwrap();
    let key =
        |who: &str| text.lines().find_map(|line| line.strip_prefix(&format!("key {who} "))?.split(' ').next()).unwrap();
    let wallets = if init == "init-agents" { format!("ann {} bob {}", key("ann"), key("bob")) } else { String::new() };
    let pin = net.init(&format!("{init} {} {wallets}", net.market().display()));
    net.block();
    if init == "init-agents" {
        net.deal("pay ann pat 1000\npay ann cy 1000");
        net.block();
        let node = &net.nodes[0];
        reserve::tests::synthetic(
            &pin,
            &fs::read(node.join("genesis")).unwrap(),
            &block_bytes(node, 1).unwrap(),
            &block_bytes(node, 2).unwrap(),
            &value(call(node, "supply ann", "")),
        );
    }
    for (i, part) in story().iter().enumerate() {
        // Free tokens are only in a market that granted some.
        net.deal(part);
        if i % 3 == 0 {
            net.need(&format!("need n{i} by ann wants x"));
        }
        net.block();
        if i % 5 == 0 {
            net.need(&format!("need m{i} by ann wants y"));
            net.block();
        }
    }
    let text = fs::read_to_string(net.market().join(FILES[1])).unwrap();
    let is_there = |verb: &&str| text.lines().any(|line| line.split(' ').next() == Some(*verb));
    let left: Vec<_> = VERBS.iter().filter(|verb| !is_there(verb)).collect();
    assert!(left.is_empty() || init == "init-agents" && left == [&"grant"], "{left:?}");
    assert_eq!(VERBS.len(), deals::EVENTS.len());

    let node = &net.nodes[1];
    let count = value(call(node, "status", ""))["height"].as_u64().unwrap();
    // Each is made by a replay from the first block, but the last.
    let starts: Vec<_> = (1..=count).map(|height| call(node, &format!("start {height}"), "").unwrap()).collect();
    let all = call(node, &format!("next 1 {count}"), "").unwrap();
    let mut blocks: Vec<String> = Vec::new();
    for line in all.lines() {
        if line.starts_with('{') {
            blocks.push(line.into())
        } else {
            *blocks.last_mut().unwrap() += &format!("\n{line}")
        }
    }
    let kinds: BTreeSet<&str> = all.lines().filter_map(|line| line.strip_prefix("[\"")?.split('"').next()).collect();
    let wanted: &[&str] = if init == "init-agents" {
        &["assign", "line", "settle"]
    } else {
        &["assign", "line", "order", "person", "settle"]
    };
    assert_eq!(kinds, wanted.iter().copied().collect());
    assert_eq!(blocks.len() as u64, count);
    for from in 0..starts.len() {
        let mut at: Value = starts[from].parse().unwrap();
        for later in from + 1..starts.len() {
            let said = value(call("-", &format!("follow {pin}"), &format!("{at}\n{}\n", blocks[later])));
            assert_eq!(said["height"], later + 1);
            at = said["start"].clone();
            assert_eq!(at, starts[later].parse::<Value>().unwrap(), "from {from} to {later}");
        }
        let rest = format!("{}\n{}", starts[from], blocks[from + 1..].join("\n"));
        let said = value(call("-", &format!("follow {pin}"), &rest));
        assert_eq!(said["start"], at);
        assert_eq!(said["trusted"], json!({"through":from + 1,"signed":3,"of":3}));
        assert_eq!(said["checked"], count as usize - from - 1);
        assert_eq!(said["unknown"], json!(["held_back_data", "two_thirds_colluding", "today", "needs"]));
    }
    // What was kept is what a replay gives.
    fs::remove_dir_all(node.join("work")).unwrap();
    assert_eq!(call(node, &format!("next 1 {count}"), "").unwrap(), all);
    assert_eq!(call(node, "start", "").unwrap(), *starts.last().unwrap());
    fs::remove_dir_all(node.join("work")).unwrap();
    call(node, "status", "").unwrap();
    for file in files(&node.join("work")).iter().filter(|path| path.extension().is_some_and(|end| end == "steps")) {
        fs::write(file, "[]\n").unwrap();
    }
    assert_eq!(call(node, &format!("next 1 {count}"), "").unwrap(), all, "steps that were changed are made again");
}

#[test]
fn every_start_leads_to_every_later_state_of_a_plain_chain() {
    every_start_leads_to_every_later_state("plain", "init");
}

#[test]
fn every_start_leads_to_every_later_state_of_a_chain_with_rounds() {
    every_start_leads_to_every_later_state("rounds", "init --rounds");
}

#[test]
fn every_start_leads_to_every_later_state_of_a_fixed_chain() {
    every_start_leads_to_every_later_state("fixed", "init-fixed");
}

#[test]
fn every_start_leads_to_every_later_state_of_a_chain_for_agents() {
    every_start_leads_to_every_later_state("agents", "init-agents");
}

#[test]
fn a_validator_votes_only_for_the_state_that_it_found_itself() {
    let (net, _) = Net::new("votes");
    let good = parsed(&net.propose().unwrap());
    let vote = |block: &Block| call(&net.nodes[0], "vote", &serde_json::to_string(block).unwrap());
    let with = |change: &dyn Fn(&mut Block)| {
        let mut block = good.clone();
        change(&mut block);
        code(vote(&block))
    };
    let zeros = "0".repeat(64);
    assert_eq!(with(&|b| b.state.as_mut().unwrap().deals = zeros.clone()), "other_state");
    assert_eq!(with(&|b| b.state.as_mut().unwrap().needs.1 = zeros.clone()), "other_state");
    assert_eq!(with(&|b| b.state.as_mut().unwrap().needs.0 += 1), "other_state");
    assert_eq!(with(&|b| b.state.as_mut().unwrap().genesis = zeros.clone()), "other_chain");
    assert_eq!(with(&|b| b.state = None), "other_format");
    assert_eq!(with(&|b| b.parent = zeros.clone()), "other_height_or_parent");
    let (broken, unsigned) = ("offer z ann 0\n", "pay ann bob 5\n");
    assert_eq!(with(&|b| b.events[1] += unsigned), "invalid_signature");
    assert_eq!(with(&|b| b.events[1] = b.events[1].replace("grant cy 400", "grant cy 401")), "invalid_signature");
    assert_eq!(with(&|b| b.events[0] += "need x by ann wants y\n"), "other_state");
    assert_eq!(with(&|b| b.events[1] += broken), "invalid_signature");
    assert_eq!(with(&|b| b.events[1] += &"\n".repeat(LINES)), "split_the_proposal");
    let mut bad = good.clone();
    bad.votes = parsed(&net.collude(good.clone())).votes;
    bad.votes[1].1 = bad.votes[0].1.clone();
    assert_eq!(code(vote(&bad)), "invalid_vote");
    assert!(!net.nodes[0].join("1.vote").exists(), "a vote for what was refused");
    let outsider = SigningKey::from_bytes(&[7; 32]);
    let signature = outsider.sign(good.certificate().unwrap().id().unwrap().as_bytes());
    let who = lines::to_hex(outsider.verifying_key().as_bytes());
    assert_eq!(
        with(&|b| b.votes = vec![(who.clone(), lines::to_hex(&signature.to_bytes()))]),
        "unknown_or_duplicate_voter"
    );
    // Left by an ended process that had the number of this one.
    fs::write(net.nodes[0].join(format!(".pending-{}", std::process::id())), "").unwrap();
    let voted = parsed(&vote(&good).unwrap());
    assert_eq!(voted.votes.len(), 1);
    assert_eq!(fs::read_to_string(net.nodes[0].join("1.vote")).unwrap(), good.certificate().unwrap().id().unwrap());
    // One vote for each height, also after what would be a better block.
    net.deal("pay ann bob 5");
    assert_eq!(code(vote(&parsed(&net.propose().unwrap()))), "voted_for_another_block");
}

#[test]
fn what_validators_sign_names_every_part_of_a_block() {
    let (net, _) = Net::new("signed");
    let chain = net.chain();
    let good = parsed(&net.collude(parsed(&net.propose().unwrap()))).certificate().unwrap();
    good.check(&chain).unwrap();
    let zeros = "0".repeat(64);
    let changes: [&dyn Fn(&mut Certificate); 6] = [
        &|it| it.height += 1,
        &|it| it.parent = zeros.clone(),
        &|it| it.events = zeros.clone(),
        &|it| it.state.as_mut().unwrap().needs.0 += 1,
        &|it| it.state.as_mut().unwrap().needs.1 = zeros.clone(),
        &|it| it.state.as_mut().unwrap().deals = zeros.clone(),
    ];
    for (i, change) in changes.iter().enumerate() {
        let mut other = good.clone();
        change(&mut other);
        assert_eq!(other.check(&chain).unwrap_err().to_string(), "invalid_vote", "{i}");
    }
}

#[test]
fn a_fault_names_only_who_signed_both() {
    let net = Net::empty("four", 4);
    net.open();
    let pin = net.init(&format!("init {}", net.market().display()));
    let block = parsed(&net.propose().unwrap());
    let mut other = block.clone();
    other.events[0] += "# another\n";
    let mut certificates = [block, other].map(|block| parsed(&net.collude(block)).certificate().unwrap());
    certificates[0].votes.remove(0);
    certificates[1].votes.remove(3);
    let both: Vec<_> = certificates[0].votes[..2].iter().map(|(who, _)| who.clone()).collect();
    let evidence = Evidence { genesis: net.chain().genesis, certificates };
    assert_eq!(evidence.judge(&pin).unwrap()["both"], json!(both));
}

/// A block whose state is right, whoever may not want its lines.
fn stated(net: &Net, mut block: Block) -> Block {
    let chain = net.chain();
    let mut work = Work::beside(&net.nodes[0], &chain).unwrap();
    (1..block.height).for_each(|height| _ = work.take(height).unwrap());
    work.append(&block).unwrap();
    let holder = work.whole().unwrap();
    block.state = Some(work.state(&holder).unwrap());
    block
}

#[test]
fn nobody_can_issue_more_than_the_genesis_says_with_the_right_state() {
    let net = Net::empty("issue", 3);
    net.open();
    let pin = net.init(&format!("init-fixed {}", net.market().display()));
    net.block();
    let start = call(&net.nodes[0], "start", "").unwrap();
    let height = |node: &Path| value(call(node, "status", ""))["height"].as_u64().unwrap();
    let head = value(call(&net.nodes[0], "status", ""))["head"].as_str().unwrap().to_string();
    let length = fs::read_to_string(net.market().join(FILES[1])).unwrap().len();
    net.deal("deposit ann 5");
    assert_eq!(code(net.propose()), "additional_issuance");
    let events = fs::read_to_string(net.market().join(FILES[1])).unwrap()[length..].to_string();
    let block =
        Block { height: 2, parent: head, state: None, events: [String::new(), events], votes: vec![], round: None };
    let block = stated(&net, block);
    assert_eq!(code(call(&net.nodes[1], "vote", &serde_json::to_string(&block).unwrap())), "additional_issuance");
    assert!(!net.nodes[1].join("2.vote").exists());
    // Not even if all validators sign it: neither for a node nor for a reader.
    let forced = net.collude(block.clone());
    assert_eq!(code(call(&net.nodes[1], "commit", &forced)), "additional_issuance");
    assert_eq!(height(&net.nodes[1]), 1);
    let chain = net.chain();
    let mut work = Work::beside(&net.nodes[0], &chain).unwrap();
    work.take(1).unwrap();
    work.extend(&block, String::new(), b"").unwrap();
    let steps = fs::read_to_string(work.last_steps().unwrap()).unwrap();
    assert_eq!(
        code(call("-", &format!("follow {pin}"), &format!("{start}\n{forced}\n{steps}"))),
        "additional_issuance"
    );
}

/// What a node says to each question. The height comes from `status`.
fn answers(node: &Path, market: &Path) -> Vec<Said> {
    let ask = |words: &str| call(node, words, "");
    let Ok(status) = ask("status") else { return vec![ask("status")] };
    let status: Value = status.parse().unwrap();
    let (height, head) = (status["height"].as_u64().unwrap(), status["head"].as_str().unwrap());
    let copy = node.with_extension("restored");
    let _ = fs::remove_dir_all(&copy);
    let restored = ask(&format!("restore {}", copy.display()));
    let texts = FILES.map(|name| Ok(fs::read_to_string(copy.join(name)).unwrap_or_default()));
    let mut said = vec![
        ask("supply ann"),
        ask(&format!("supply-many --compact {head} bob cy none")),
        call(node, &format!("supply-stream {head}"), "[\"ann\",\"pat\"]\n"),
        ask("start"),
        ask("start 1"),
        ask(&format!("next 2 {height}")),
        ask(&format!("export {height}")),
        ask(&format!("propose {}", market.display())),
        restored,
        ask("status"),
    ];
    said.extend(texts);
    said
}

/// A chain whose ledger is long enough for a snapshot, with one more block in its market.
fn long(name: &str) -> (Net, String) {
    let (net, pin) = Net::new(name);
    net.block();
    let pays: Vec<_> = (0..1100).map(|i| format!("pay ann bob 2 many{i}")).collect();
    net.deal(&pays.join("\n"));
    net.block();
    net.deal("offer o1 ann 50 bob\nclaim o1 bob");
    net.need("need n by ann wants x");
    net.block();
    net.deal("day");
    (net, pin)
}

#[test]
fn a_finalized_block_is_not_replayed_and_a_changed_one_is_noticed() {
    let (net, _) = long("replay");
    let node = &net.nodes[1];
    let marks = |words: &str, input: &str| {
        let before = MARKS.get();
        call(node, words, input).unwrap();
        MARKS.get() - before
    };
    let propose = format!("propose {}", net.market().display());
    // Three for the lines of the one new block, nothing for those before. If the machine is slow, the store keeps what it
    // has read, and that is written down with three more. A replay of these blocks has more than nine.
    assert_eq!(marks("status", ""), 0);
    for (words, least) in [("supply ann", 0), (propose.as_str(), 3), ("next 1 3", 0)] {
        let marks = marks(words, "");
        assert!(marks == least || marks == least + 3, "{words}: {marks}");
    }
    assert!(files(&node.join("work/cache")).iter().any(|path| path.extension().is_some_and(|end| end == "lines")));
    let work = || -> Vec<_> {
        let is_blocks = |path: &PathBuf| !path.ends_with("checked") && !path.starts_with(node.join("work/cache"));
        let all = files(&node.join("work")).into_iter().filter(is_blocks);
        all.map(|path| (fs::read(&path).unwrap(), path)).collect()
    };
    let record = work();
    let right = answers(node, &net.market());
    assert!(right.iter().all(|said| said.is_ok()), "{right:?}");
    call(node, "vote", &net.propose().unwrap()).unwrap();
    assert!(work() == record, "only a finalized block changes it");
    // It is the work of these rules, this genesis and these blocks.
    fs::remove_dir_all(node.join("work")).unwrap();
    assert!(marks("status", "") > 9);
    let damaged = net.dir.join("damaged");
    let commands = ["status", "supply ann", &propose, "start", "next 1", "export 1", "certificate 1", "restore x"];
    for height in 1..=3 {
        let name = format!("{height}.block");
        let block = fs::read_to_string(node.join(&name)).unwrap();
        let mut signature = parsed(&block);
        signature.votes[0].1 = signature.votes[1].1.clone();
        let digit = |text: &str| text.replacen("\"votes\":[[\"", "\"votes\":[[\"0", 1);
        for wrong in [
            None,
            Some(String::new()),
            Some(block[..block.len() / 2].into()),
            Some(digit(&block)),
            Some(serde_json::to_string(&signature).unwrap()),
        ] {
            for command in commands {
                copy(node, &damaged);
                match &wrong {
                    Some(wrong) => fs::write(damaged.join(&name), wrong).unwrap(),
                    None => fs::remove_file(damaged.join(&name)).unwrap(),
                }
                let refused = code(call(&damaged, command, ""));
                assert_eq!(refused == "missing_data", wrong.is_none(), "{name} {command} {wrong:?}: {refused}");
            }
        }
    }
    assert!(!Path::new("x").exists());
}

#[test]
fn a_damaged_stale_or_foreign_cache_never_leads_to_another_answer() {
    let (net, _) = long("cache");
    let (other, _) = long("foreign");
    let node = &net.nodes[1];
    // Of the same chain, but one block behind; and of an earlier start of the same blocks.
    let stale = net.dir.join("stale");
    copy(node, &stale);
    let ahead = net.dir.join("ahead");
    net.block();
    copy(node, &ahead);
    let mine = net.dir.join("mine");
    net.deal("day");
    let right = answers(node, &net.market());
    assert!(right.iter().all(|said| said.is_ok()), "{right:?}");
    let check = |what: &str| assert_eq!(answers(&mine, &net.market()), right, "{what}");
    let work = files(&node.join("work"));
    assert!(work.len() > 6, "{work:?}");
    for file in &work {
        let name = file.strip_prefix(node).unwrap();
        let bytes = fs::read(file).unwrap();
        let mut flipped = bytes.clone();
        flipped[bytes.len() / 2] ^= 1;
        let longer = [&bytes[..], b"day\n"].concat();
        for wrong in [None, Some(vec![]), Some(bytes[..bytes.len() / 2].to_vec()), Some(flipped), Some(longer)] {
            copy(node, &mine);
            match &wrong {
                Some(wrong) => fs::write(mine.join(name), wrong).unwrap(),
                None => fs::remove_file(mine.join(name)).unwrap(),
            }
            check(&format!("{} {:?}", name.display(), wrong.as_ref().map(Vec::len)));
            if name.extension().is_some_and(|end| end == "lines") && wrong.is_some() {
                assert_ne!(fs::read(mine.join(name)).ok(), wrong, "a snapshot that nobody checked");
            }
        }
        for from in [&stale, &other.nodes[1]] {
            copy(node, &mine);
            if let Ok(foreign) = fs::read(from.join(name)) {
                fs::write(mine.join(name), foreign).unwrap();
                check(&format!("{} of {}", name.display(), from.display()));
            }
        }
    }
    // Without the record nothing is known of the snapshots.
    for file in work.iter().filter(|path| path.extension().is_some_and(|end| end == "lines")) {
        copy(node, &mine);
        fs::remove_file(mine.join("work/checked")).unwrap();
        let mut bytes = fs::read(file).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        let file = mine.join(file.strip_prefix(node).unwrap());
        fs::write(&file, &bytes).unwrap();
        check("a snapshot without a record");
        assert_ne!(fs::read(&file).ok(), Some(bytes));
    }
    for from in [&stale, &other.nodes[1]] {
        copy(node, &mine);
        copy(&from.join("work"), &mine.join("work"));
        check(&format!("all of {}", from.display()));
    }
    // A record that was signed anew by who can write here still names other bytes.
    copy(node, &mine);
    let (_, mut record): (String, Value) =
        serde_json::from_slice(&fs::read(mine.join("work/checked")).unwrap()).unwrap();
    record["head"] = json!("0".repeat(64));
    fs::write(mine.join("work/checked"), json!(["0".repeat(64), record]).to_string()).unwrap();
    check("a changed record");
    // It is bound to the rules, the genesis and each block.
    let genesis = deals::hash(&fs::read(node.join("genesis")).unwrap());
    let start = digest("wtn-checked-1", (work::RULES, genesis)).unwrap();
    let blocks = (1..=4).fold(start, |blocks, height| {
        let block = deals::hash(&fs::read(node.join(format!("{height}.block"))).unwrap());
        deals::hash(format!("{blocks}{block}").as_bytes())
    });
    let kept: Value = serde_json::from_slice(&fs::read(node.join("work/checked")).unwrap()).unwrap();
    assert_eq!(kept[1]["blocks"], blocks);
    copy(node, &mine);
    fs::copy(other.nodes[1].join("genesis"), mine.join("genesis")).unwrap();
    assert_eq!(code(call(&mine, "status", "")), "other_chain");
    // Another chain may be longer.
    for _ in 0..2 {
        other.deal("day");
        other.block();
    }
    copy(node, &mine);
    copy(&other.nodes[1].join("work"), &mine.join("work"));
    check("all of a longer chain");
    // It knows of a block that isn't here.
    copy(&stale, &mine);
    copy(&ahead.join("work"), &mine.join("work"));
    assert_eq!(code(call(&mine, "status", "")), "missing_data");
    copy(node, &mine);
    fs::remove_dir_all(mine.join("work")).unwrap();
    fs::remove_file(mine.join("2.block")).unwrap();
    assert_eq!(code(call(&mine, "status", "")), "missing_data");
}

const ROLE: &str = "WTN_CHAIN_ROLE";

/// Whether this process was started by the one below, and has done what it was for.
fn has_played() -> bool {
    let role = std::env::var(ROLE).map(|role| serde_json::from_str::<Vec<String>>(&role).unwrap());
    role.is_ok_and(|role| call(&role[0], &role[1], &role[2]).is_ok())
}

/// Whether a process of its own, which does this in the given test, ended at this place.
fn is_ended(test: &str, (node, words, input): (&Path, &str, &str), at: u64) -> bool {
    let mut again = Command::new(std::env::current_exe().unwrap());
    again.args(["--exact", test, "--nocapture"]).env(ROLE, json!([node, words, input]).to_string());
    let ended = again.env(END_AT, at.to_string()).output().unwrap();
    assert!(ended.status.success() || ended.status.code() == Some(ENDED), "{ended:?}");
    !ended.status.success()
}

#[test]
fn a_process_that_ends_at_any_write_leaves_a_node_that_works() {
    const TEST: &str = "tests::a_process_that_ends_at_any_write_leaves_a_node_that_works";
    if has_played() {
        return;
    }
    let (net, _) = long("ended");
    let (node, mine) = (&net.nodes[0], net.dir.join("mine"));
    let head = |said: Said| value(said)["head"].clone();
    let old = head(call(node, "status", ""));
    let propose = net.propose().unwrap();
    let voted = call(node, "vote", &propose).unwrap();
    fs::remove_file(node.join("4.vote")).unwrap();
    let signed = net.sign(propose.clone());
    let new = json!(parsed(&signed).certificate().unwrap().id().unwrap());
    fs::remove_file(node.join("4.vote")).unwrap();
    let anew = net.dir.join("anew");
    copy(node, &anew);
    fs::remove_dir_all(anew.join("work")).unwrap();
    for (from, words, input) in [(node, "vote", &propose), (node, "commit", &signed), (&anew, "status", &String::new())]
    {
        let mut at = 1;
        loop {
            copy(from, &mine);
            if !is_ended(TEST, (&mine, words, input), at) {
                break;
            }
            let what = format!("{words} at {at}");
            let now = head(call(&mine, "status", ""));
            assert!(now == old || words == "commit" && now == new, "{what}");
            if now == old {
                assert_eq!(call(&mine, "vote", &propose), Ok(voted.clone()), "{what}");
                assert_eq!(head(call(&mine, "commit", &signed)), new, "{what}");
            }
            assert_eq!(answers(&mine, &net.market()).len(), 12, "{what}");
            let left: Vec<_> =
                files(&mine).into_iter().filter(|path| path.display().to_string().contains(".replay-")).collect();
            assert!(left.is_empty(), "{what}: {left:?}");
            at += 1;
        }
        assert!(at > 5, "{words} has {at} places");
    }
}

#[test]
fn two_finalized_heads_stay_as_evidence_and_end_the_votes() {
    let (net, pin) = Net::new("fault");
    net.block();
    let market = net.dir.join("market");
    let before = net.dir.join("before");
    copy(&market, &before);
    let version = |statement: &str| {
        let _ = fs::remove_dir_all(&market);
        copy(&before, &market);
        net.deal(statement);
        // Their record of the vote is rolled back.
        net.nodes.iter().for_each(|node| _ = fs::remove_file(node.join("2.vote")));
        net.sign(net.propose().unwrap())
    };
    let [one, two, three] = ["pay ann bob 5", "pay ann bob 6", "pay ann bob 7"].map(version);
    net.commit(&one);
    let node = &net.nodes[2];
    let status = call(node, "status", "").unwrap();
    assert!(!status.contains("faults"));
    // The same block is no fault, and neither is one that too few signed.
    assert_eq!(code(call(node, "commit", &one)), "other_height_or_parent");
    let mut few = parsed(&two);
    few.votes.pop();
    assert_eq!(code(call(node, "commit", &serde_json::to_string(&few).unwrap())), "other_height_or_parent");
    assert_eq!(call(node, "status", "").unwrap(), status);
    assert_eq!(code(call(node, "evidence 2", "")), "no_evidence");

    assert_eq!(code(call(node, "commit", &two)), "two_finalized_heads");
    let certificates = [parsed(&one), parsed(&two)].map(|block| block.certificate().unwrap());
    let heads = certificates.each_ref().map(|one| one.id().unwrap());
    let all: BTreeSet<_> = parsed(&one).votes.iter().map(|(who, _)| who.clone()).collect();
    let is_told = |fault: &Value| {
        let both: BTreeSet<String> = serde_json::from_value(fault["both"].clone()).unwrap();
        assert_eq!((&fault["height"], &fault["heads"], &both), (&json!(2), &json!(heads), &all));
    };
    let told = value(call(node, "status", ""));
    assert_eq!(told["faults"].as_array().unwrap().len(), 1);
    is_told(&told["faults"][0]);
    assert_eq!(told["head"], json!(heads[0]));
    let evidence = call(node, "evidence 2", "").unwrap();
    // A third one changes nothing of it, however it comes.
    assert_eq!(code(call(node, "commit", &three)), "two_finalized_heads");
    call(node, "accuse", &serde_json::to_string(&parsed(&three).certificate().unwrap()).unwrap()).unwrap();
    assert_eq!(call(node, "evidence 2", "").unwrap(), evidence);
    net.deal("day");
    for (words, input) in
        [(format!("propose {}", market.display()), ""), ("vote".into(), two.as_str()), ("commit".into(), &two)]
    {
        assert_eq!(code(call(node, &words, input)), "two_finalized_heads", "{words}");
    }
    call(node, "supply ann", "").unwrap();

    // Whoever has the digest of the genesis can check it, and another node takes it.
    is_told(&value(call("-", &format!("judge {pin}"), &evidence)));
    assert_eq!(code(call("-", &format!("judge {}", "0".repeat(64)), &evidence)), "other_chain");
    let other = &net.nodes[1];
    is_told(&value(call(other, "accuse", &evidence)));
    assert!(value(call(other, "status", ""))["faults"].is_array());
    let certificate = call(&net.nodes[0], "certificate 2", "").unwrap();
    assert_eq!(certificate, serde_json::to_string(&certificates[0]).unwrap());
    assert_eq!(code(call(&net.nodes[0], "accuse", &certificate)), "same_head");
    let judged = |change: &dyn Fn(&mut Evidence)| {
        let mut evidence: Evidence = serde_json::from_str(&evidence).unwrap();
        change(&mut evidence);
        let evidence = serde_json::to_string(&evidence).unwrap();
        let said = code(call(&net.nodes[0], "accuse", &evidence));
        assert_eq!(code(call("-", &format!("judge {pin}"), &evidence)), said);
        said
    };
    assert_eq!(judged(&|e| e.certificates[1] = e.certificates[0].clone()), "same_head");
    assert_eq!(judged(&|e| e.certificates[1].events = "0".repeat(64)), "invalid_vote");
    assert_eq!(judged(&|e| _ = e.certificates[1].votes.pop()), "two_thirds_missing");
    assert_eq!(
        judged(&|e| e.certificates[1].votes[1] = e.certificates[1].votes[0].clone()),
        "unknown_or_duplicate_voter"
    );
    let first: Certificate = serde_json::from_str(&call(&net.nodes[0], "certificate 1", "").unwrap()).unwrap();
    assert_eq!(judged(&|e| e.certificates[1] = first.clone()), "other_height");
    assert!(!call(&net.nodes[0], "status", "").unwrap().contains("faults"));
    fs::write(node.join("2.fault"), &evidence[..evidence.len() / 2]).unwrap();
    assert_eq!(code(call(node, "status", "")), "damaged_evidence");
}

#[test]
fn a_block_that_was_finalized_on_another_head_says_that_there_is_one() {
    let (net, pin) = Net::new("fork");
    net.block();
    let (node, start) = (&net.nodes[0], call(&net.nodes[0], "start", "").unwrap());
    net.deal("day");
    let good = parsed(&net.propose().unwrap());
    let said = |block: &str| {
        let read = call("-", &format!("follow {pin}"), &format!("{start}\n{block}\n"));
        [call(node, "commit", block), call(node, "vote", block), read].map(code)
    };
    let mut other = good.clone();
    other.parent = "0".repeat(64);
    let mut forked = parsed(&net.collude(other));
    assert_eq!(said(&serde_json::to_string(&forked).unwrap()), ["finalized_on_other_head"; 3]);
    // Anybody can write a parent there.
    forked.votes.pop();
    assert_eq!(said(&serde_json::to_string(&forked).unwrap()), ["other_height_or_parent"; 3]);
    // A node that is behind sees no fork.
    let mut later = good.clone();
    later.height += 1;
    assert_eq!(said(&net.collude(later)), ["other_height_or_parent"; 3]);
    assert!(!node.join("2.vote").exists());
    net.commit(&net.sign(serde_json::to_string(&good).unwrap()));
}

#[test]
fn a_certificate_of_another_chain_of_the_same_validators_is_no_fault() {
    let (net, _) = Net::new("twice");
    net.block();
    // The same keys, another market.
    let other = Net::empty("twin", 3);
    other.open();
    for (mine, theirs) in net.nodes.iter().zip(&other.nodes) {
        fs::create_dir_all(theirs).unwrap();
        fs::copy(mine.join("validator.private"), theirs.join("validator.private")).unwrap();
    }
    let pin = other.init(&format!("init {}", other.market().display()));
    other.block();
    let certificate = call(&other.nodes[0], "certificate 1", "").unwrap();
    assert_eq!(code(call(&net.nodes[0], "accuse", &certificate)), "other_chain");
    assert_eq!(code(call(&net.nodes[0], "vote", &call(&other.nodes[0], "export 1", "").unwrap())), "other_chain");
    let mut start: Value = value(call(&net.nodes[0], "start", ""));
    start["certificate"] = certificate.parse().unwrap();
    assert_eq!(code(call("-", &format!("follow {}", net.chain().id), &start.to_string())), "other_chain");
    assert_eq!(code(call("-", &format!("follow {pin}"), &start.to_string())), "other_chain");
}

#[test]
fn a_reader_tells_what_is_missing_from_what_is_wrong() {
    let (net, pin) = Net::new("reader");
    net.block();
    let start = call(&net.nodes[0], "start", "").unwrap();
    let length = fs::read_to_string(net.market().join(FILES[1])).unwrap().len();
    // A witness of this very state, for another line.
    let saved = net.dir.join("saved");
    copy(&net.market(), &saved);
    net.deal(&format!("check {}", hex("has 1")));
    let line = fs::read_to_string(net.market().join(FILES[1])).unwrap()[length..].trim_end().to_string();
    copy(&saved, &net.market());
    let shown = {
        let chain = net.chain();
        let mut work = Work::beside(&net.nodes[0], &chain).unwrap();
        work.take(1).unwrap();
        BASE64_STANDARD.encode(work.whole().unwrap().step(&deals::Step::Line(line)).unwrap())
    };
    net.deal("offer o1 ann 50 bob\nclaim o1 bob\nday\nday\nday\nday\nday\nday\nday\npay ann bob 5");
    net.need("need n by ann wants x");
    net.block();
    net.deal("pay ann bob 6");
    net.block();
    let next = call(&net.nodes[0], "next 2", "").unwrap();
    let follow = |input: String| call("-", &format!("follow {pin}"), &input);
    let good = value(follow(format!("{start}\n{next}")));
    assert_eq!((&good["height"], &good["day"], &good["checked"]), (&json!(2), &json!(7), &json!(1)));
    let lines: Vec<&str> = next.lines().collect();
    assert_eq!(lines.iter().position(|line| line.starts_with("[\"settle")), Some(10));
    let with = |change: &dyn Fn(&mut Vec<String>)| {
        let mut lines: Vec<String> =
            [&[start.as_str()][..], &lines].concat().iter().map(|line| line.to_string()).collect();
        change(&mut lines);
        let said = follow(lines.join("\n")).unwrap_err();
        (said["error"].as_str().unwrap().to_string(), said["height"].as_u64())
    };
    let at = |code: &str| (code.to_string(), Some(2));
    for end in 2..lines.len() {
        assert_eq!(with(&|all| all.truncate(end + 1)), at("missing_witness"), "{end}");
    }
    assert_eq!(with(&|all| _ = all.remove(11)), at("witness_of_other_state"));
    assert_eq!(with(&|all| all[4] = all[3].clone()), at("witness_of_other_state"));
    assert_eq!(with(&|all| all[3] = json!(["line", "", ""]).to_string()), at("missing_witness"));
    assert_eq!(with(&|all| all[3] = json!(["line", "", "AAAA"]).to_string()), at("malformed"));
    assert_eq!(with(&|all| all[2] = json!(["line", "", shown]).to_string()), at("missing_witness"), "it shows others");
    assert_eq!(with(&|all| all[3] = json!(["other", "", ""]).to_string()), at("no_such_step"));
    assert_eq!(with(&|all| all[3] = json!(["settle", "o1", ""]).to_string()).1, Some(2));
    assert_eq!(with(&|all| all[3] = " ".repeat(deals::WITNESS_BYTES * 2)), at("too_large"));
    assert_eq!(with(&|all| all[0] = " ".repeat(light::START as usize + 1)), ("too_large".into(), None));
    assert_eq!(with(&|all| all[1] = " ".repeat(LIMIT as usize + 2)), ("too_large".into(), None));
    assert_eq!(with(&|all| all.clear()), ("missing_start".into(), None));
    let third = call(&net.nodes[0], "next 3", "").unwrap();
    assert_eq!(with(&|all| all[1] = third.lines().next().unwrap().into()), at("other_height_or_parent"));

    // The start has to be the state that was signed.
    let started = |change: &dyn Fn(&mut Value)| {
        let mut start: Value = start.parse().unwrap();
        change(&mut start);
        code(follow(start.to_string()))
    };
    let later = value(call(&net.nodes[0], "start 2", ""));
    for part in ["checkpoint", "needs"] {
        assert_eq!(started(&|start| start[part] = later[part].clone()), "other_state", "{part}");
        assert_eq!(started(&|start| start[part] = json!("AAAA")), "malformed", "{part}");
    }
    assert_eq!(started(&|start| start["certificate"]["events"] = json!("0")), "invalid_vote");
    assert_eq!(started(&|start| _ = start["certificate"]["votes"].as_array_mut().unwrap().pop()), "two_thirds_missing");
    assert_eq!(started(&|start| start["certificate"]["state"] = Value::Null), "other_format");
    assert_eq!(started(&|start| start["genesis"]["roots"][0] = json!("key x")), "other_chain");
    assert_eq!(started(&|start| start["genesis"]["state"] = json!("later")), "unknown_state_form");
    // A checkpoint in the middle of a day, signed by all.
    let text = fs::read_to_string(net.market().join(FILES[1])).unwrap();
    let mut middle: Value = start.parse().unwrap();
    let mut at =
        deals::Checkpoint::read(&BASE64_STANDARD.decode(middle["checkpoint"].as_str().unwrap()).unwrap()).unwrap();
    for (line, step) in text[length..].lines().zip(&lines[1..]).take(9) {
        let (_, _, witness): (String, String, String) = serde_json::from_str(step).unwrap();
        at = at.check(&deals::Step::Line(line.into()), &BASE64_STANDARD.decode(witness).unwrap()).unwrap();
    }
    assert!(!at.is_finished());
    let mut block = parsed(&call(&net.nodes[0], "export 1", "").unwrap());
    block.state.as_mut().unwrap().deals = at.hash();
    middle["certificate"] = json!(parsed(&net.collude(block)).certificate().unwrap());
    middle["checkpoint"] = json!(BASE64_STANDARD.encode(at.bytes()));
    assert_eq!(code(follow(middle.to_string())), "unfinished");
    // And nobody who is honest would say such a state.
    let chain = net.chain();
    let mut work = Work::beside(&net.nodes[0], &chain).unwrap();
    work.take(1).unwrap();
    let mut holder = work.whole().unwrap();
    for line in text[length..].lines().take(9) {
        holder.step(&deals::Step::Line(line.into())).unwrap();
    }
    assert_eq!(work.state(&holder).err().unwrap().to_string(), "unfinished");
}

#[test]
fn after_the_start_a_reader_does_not_believe_the_validators() {
    let (net, pin) = Net::new("colluding");
    net.block();
    let start = call(&net.nodes[0], "start", "").unwrap();
    net.deal("pay ann bob 5");
    let good = parsed(&net.propose().unwrap());
    let next = |block: Block| {
        let chain = net.chain();
        let mut work = Work::beside(&net.nodes[0], &chain).unwrap();
        work.take(1).unwrap();
        let mut honest = good.clone();
        honest.votes.clear();
        work.extend(&honest, String::new(), b"").unwrap();
        let steps = fs::read_to_string(work.last_steps().unwrap()).unwrap();
        drop(work);
        let forced = net.collude(block);
        // No node takes it either, and goes on as before.
        let node = net.dir.join("other");
        copy(&net.nodes[0], &node);
        let refused = call(&node, "commit", &forced).map_err(|fault| fault["error"].as_str().unwrap().to_string());
        assert_eq!(value(call(&node, "status", ""))["height"], if refused.is_ok() { 2 } else { 1 });
        let read = call("-", &format!("follow {pin}"), &format!("{start}\n{forced}\n{steps}"));
        (refused.err(), read.err().map(|fault| fault["error"].as_str().unwrap().to_string()))
    };
    let both = |code: &str| (Some(code.to_string()), Some(code.to_string()));
    assert_eq!(next(good.clone()), (None, None));
    let chain = net.chain();
    let mut few = parsed(&net.collude(good.clone()));
    few.votes.pop();
    let few = serde_json::to_string(&few).unwrap();
    assert_eq!(code(call("-", &format!("follow {pin}"), &format!("{start}\n{few}\n"))), "two_thirds_missing");
    // Nor does a node believe the files that it finds in its folder.
    let found = |block: &str| {
        let node = net.dir.join("found");
        copy(&net.nodes[0], &node);
        fs::write(node.join("2.block"), block).unwrap();
        code(call(&node, "status", ""))
    };
    assert_eq!(found(&few), "two_thirds_missing");
    let with = |change: &dyn Fn(&mut Block)| {
        let mut block = good.clone();
        change(&mut block);
        next(block)
    };
    assert_eq!(with(&|b| b.state.as_mut().unwrap().deals = "0".repeat(64)), both("other_state"));
    assert_eq!(with(&|b| b.state.as_mut().unwrap().needs.0 += 1), both("other_state"));
    assert_eq!(with(&|b| b.state.as_mut().unwrap().needs.1 = "0".repeat(64)), both("other_state"));
    assert_eq!(with(&|b| b.events[1] = "pay ann bob 5\n".into()), both("invalid_signature"));
    assert_eq!(with(&|b| b.events[1] = b.events[1].replace(" 5 ", " 6 ")), both("invalid_signature"));
    // Of needs a reader knows only that the text is the one that was signed.
    let mut block = good.clone();
    block.events[0] = "nonsense\n".into();
    let mut work = Work::beside(&net.nodes[0], &chain).unwrap();
    work.take(1).unwrap();
    work.append(&block).unwrap();
    let holder = work.whole().unwrap();
    block.state = Some(work.state(&holder).unwrap());
    drop((holder, work));
    assert_eq!(found(&net.collude(block.clone())), "broken_rule");
    assert_eq!(next(block), (Some("broken_rule".into()), None));
}

#[test]
fn what_a_step_cannot_cover_is_said_and_needs_the_whole() {
    let (net, pin) = Net::new("cover");
    net.block();
    let start = call(&net.nodes[0], "start", "").unwrap();
    // The store adds no such line, so somebody else has written it.
    let long = format!("# {}\n", "x".repeat(deals::LINE_BYTES));
    File::options().append(true).open(net.market().join(FILES[1])).unwrap().write_all(long.as_bytes()).unwrap();
    net.deal("pay ann bob 5");
    net.block();
    net.deal("pay ann bob 6");
    net.block();
    for node in &net.nodes[..2] {
        assert_eq!(code(call(node, "next 2", "")), "not_covered");
        let from = call(node, "start 2", "").unwrap();
        let said = call("-", &format!("follow {pin}"), &format!("{from}\n{}", call(node, "next 3", "").unwrap()));
        assert_eq!(value(said)["height"], 3);
        fs::remove_dir_all(node.join("work")).unwrap();
    }
    let block = call(&net.nodes[0], "export 2", "").unwrap();
    let said = call("-", &format!("follow {pin}"), &format!("{start}\n{block}\n[\"line\",\"\",\"\"]\n"));
    assert_eq!(code(said), "not_covered");
}

#[test]
fn only_as_many_steps_are_kept_as_there_is_room_for() {
    let (net, _) = Net::new("room");
    net.block();
    for _ in 0..66 {
        net.deal("pay ann bob 5");
        net.block();
    }
    let node = &net.nodes[0];
    let kept = |node: &Path| {
        files(&node.join("work")).iter().filter(|path| path.extension().is_some_and(|end| end == "steps")).count()
    };
    assert_eq!(kept(node), 64);
    let next = call(node, "next 1 67", "").unwrap();
    fs::remove_dir_all(node.join("work")).unwrap();
    assert_eq!(call(node, "next 1 67", "").unwrap(), next);
    assert_eq!(kept(node), 64);
    // All the room is for the last one.
    let last = files(&node.join("work")).into_iter().rfind(|path| path.display().to_string().ends_with("67.steps"));
    File::options().write(true).open(last.unwrap()).unwrap().set_len(64 << 20).unwrap();
    net.deal("pay ann bob 5");
    net.block();
    assert_eq!(kept(node), 1);
}

#[test]
fn the_largest_roster_fits_and_versions_do_not_mix() {
    let net = Net::empty("roster", 64);
    net.open();
    let pin = net.init(&format!("init {}", net.market().display()));
    net.block();
    let start = call(&net.nodes[0], "start", "").unwrap();
    assert!((start.len() as u64) < light::START / 3, "{}", start.len());
    let said = value(call("-", &format!("follow {pin}"), &start));
    assert_eq!(said["trusted"], json!({"through":1,"signed":64,"of":64}));

    let genesis: Value = serde_json::from_slice(&fs::read(net.nodes[0].join("genesis")).unwrap()).unwrap();
    assert_eq!(genesis["state"], STATE);
    let parsed: Genesis = serde_json::from_value(genesis.clone()).unwrap();
    assert_eq!(digest("wtn-chain-v2", parsed).unwrap(), pin, "a digest of its own domain");
    assert!(deals::Checkpoint::default().bytes().starts_with(b"Cdeals 1\n"), "STATE needs another name");
    let (old, new) = (net.dir.join("old"), &net.nodes[0]);
    let block = call(new, "export 1", "").unwrap();
    fs::create_dir(&old).unwrap();
    let write = |state: Option<&str>| {
        let mut genesis = genesis.clone();
        match state {
            Some(state) => genesis["state"] = json!(state),
            None => _ = genesis.as_object_mut().unwrap().remove("state"),
        }
        fs::write(old.join("genesis"), genesis.to_string()).unwrap();
    };
    write(Some("deals-2"));
    assert_eq!(code(call(&old, "status", "")), "unknown_state_form");
    write(None);
    assert_eq!(code(call(&old, "commit", &block)), "other_format");
    for words in ["start", "next 1", "certificate 1", "evidence 1", "accuse"] {
        assert_eq!(code(call(&old, words, "")), "only_in_v2", "{words}");
    }
    let mut start: Value = start.parse().unwrap();
    start["genesis"].as_object_mut().unwrap().remove("state");
    let id = value(call(&old, "status", ""))["head"].as_str().unwrap().to_string();
    assert_eq!(code(call("-", &format!("follow {id}"), &start.to_string())), "only_in_v2");
}

#[test]
fn v1_body_limit_counts_encoded_bytes() {
    let genesis = Genesis { validators: BTreeSet::new(), roots: Default::default(), fixed: None, state: None };
    let chain = Chain::new(genesis).unwrap();
    let parent = "a".repeat(64);
    let events = ["한글 \"\\\n".into(), String::new()];
    let mut block = Block { height: 2, parent: parent.clone(), state: None, events, votes: vec![], round: None };
    let size = serde_json::to_vec(&(2u64, &parent, &block.events)).unwrap().len();
    block.events[0].insert_str(0, &"x".repeat(LIMIT as usize - 16384 - size));
    let bytes = serde_json::to_vec(&("wtn-chain-v1", (2u64, &parent, &block.events))).unwrap();
    assert_eq!(block.check(&chain, 2, &parent, false).unwrap(), deals::hash(&bytes));
    block.events[0].insert(0, 'x');
    assert!(block.check(&chain, 2, &parent, false).unwrap_err().to_string().contains("split"));
}

#[test]
fn work_that_somebody_else_has_too_is_not_used_and_not_changed() {
    use std::os::unix::fs::{MetadataExt, symlink};
    let (net, _) = long("shared");
    let (node, other, mine) = (&net.nodes[1], net.dir.join("other"), net.dir.join("mine"));
    let work = mine.join("work");
    let signed = net.sign(net.propose().unwrap());
    let right = answers(node, &net.market());
    let link = |folder: &Path| {
        for file in files(folder) {
            let to = work.join(file.strip_prefix(other.join("work")).unwrap());
            fs::remove_file(&to).unwrap();
            fs::hard_link(file, to).unwrap();
        }
    };
    let instead = |name: &str, put: &dyn Fn(&Path)| {
        let path = mine.join(name);
        if path.is_dir() {
            fs::remove_dir_all(&path).unwrap()
        } else {
            let _ = fs::remove_file(&path);
        }
        put(&path);
    };
    let theirs = |name: &str| symlink(other.join(name), mine.join(name)).unwrap();
    let cases: [&dyn Fn(); 13] = [
        &|| link(&other.join("work")),
        &|| link(&other.join("work/cache")),
        &|| instead("work", &|_| theirs("work")),
        &|| instead("work/cache", &|_| theirs("work/cache")),
        &|| instead("work/market.deals", &|_| theirs("work/market.deals")),
        &|| instead("work", &|path| symlink("nowhere", path).unwrap()),
        &|| instead("work", &|path| fs::write(path, "x").unwrap()),
        &|| instead("work/cache", &|path| fs::write(path, "x").unwrap()),
        &|| fs::create_dir_all(work.join("cache/cache/x")).unwrap(),
        &|| fs::create_dir_all(work.join("checked.new")).unwrap(),
        &|| instead("work/first", &|path| fs::create_dir(path).unwrap()),
        &|| symlink(other.join("work"), mine.join(".replay-1")).unwrap(),
        &|| fs::write(mine.join(".replay-1"), "x").unwrap(),
    ];
    let all =
        |node: &Path| -> Vec<_> { files(node).into_iter().map(|file| (fs::read(&file).unwrap(), file)).collect() };
    for (i, case) in cases.iter().enumerate() {
        for words in ["commit", "status"] {
            copy(node, &other);
            copy(node, &mine);
            case();
            let before = all(&other);
            call(&mine, words, &signed).unwrap_or_else(|why| panic!("{i} {words}: {why}"));
            if words == "status" {
                assert_eq!(answers(&mine, &net.market()), right, "{i}");
            }
            assert!(all(&other) == before, "{i} {words}");
            let is_mine = |path: &PathBuf| fs::symlink_metadata(path).is_ok_and(|about| about.nlink() == 1);
            assert!(files(&mine).iter().all(is_mine) && !work.is_symlink(), "{i} {words}");
        }
    }
}

#[test]
fn a_hash_that_has_counted_too_much_is_another_state() {
    let (net, pin) = Net::new("counted");
    net.block();
    let start = value(call(&net.nodes[0], "start", ""));
    let needs = BASE64_STANDARD.decode(start["needs"].as_str().unwrap()).unwrap();
    for (at, byte) in [(39, 255), (38, 128), (32, needs[32] + 1)] {
        let (mut start, mut needs) = (start.clone(), needs.clone());
        needs[at] = byte;
        start["needs"] = json!(BASE64_STANDARD.encode(needs));
        assert_eq!(code(call("-", &format!("follow {pin}"), &start.to_string())), "other_state");
    }
}

/// Somebody who takes an answer, and looks each time whether the node is free.
struct Slow<'a>(&'a Path, usize);

impl Write for Slow<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        File::open(self.0.join("genesis"))?.try_lock().expect("the node is free");
        assert!(!files(self.0).iter().any(|path| path.display().to_string().contains(work::OWN)));
        self.1 += data.len();
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn who_reads_slowly_holds_up_nobody() {
    let (net, _) = long("slow");
    let node = &net.nodes[0];
    for _ in 0..2 {
        let mut slow = Slow(node, 0);
        run(node, &["next".into(), "1".into(), "3".into()], (&mut io::empty(), &mut slow)).unwrap();
        assert_eq!(slow.1, call(node, "next 1 3", "").unwrap().len());
        // The second time it is a replay.
        files(&node.join("work"))
            .iter()
            .filter(|path| path.extension().is_some_and(|end| end == "steps"))
            .for_each(|path| fs::write(path, "").unwrap());
    }
}

#[test]
fn steps_are_not_read_into_memory() {
    const NODE: &str = "WTN_CHAIN_STEPS";
    const SIZE: u64 = 192 << 20;
    if let Some(node) = std::env::var_os(NODE) {
        let mut slow = Slow(Path::new(&node), 0);
        run(Path::new(&node), &["next".into(), "1".into()], (&mut io::empty(), &mut slow)).unwrap();
        assert!(slow.1 as u64 > SIZE);
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: it fills in what it is given.
        let most = unsafe {
            assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
            usage.assume_init().ru_maxrss as u64
        };
        let most = if cfg!(target_os = "macos") { most } else { most << 10 };
        assert!(most < SIZE / 2, "{most} bytes");
        return;
    }
    let (net, _) = Net::new("large");
    net.block();
    let node = &net.nodes[0];
    let name = format!("{:020}.steps", 1);
    File::options().write(true).open(node.join("work").join(&name)).unwrap().set_len(SIZE).unwrap();
    // As if they had been written so: the checksum has no key.
    let kept = fs::read(node.join("work/checked")).unwrap();
    let (_, mut record): (String, Value) = serde_json::from_slice(&kept).unwrap();
    let mut hash = sha2::Sha256::default();
    let mut file = File::open(node.join("work").join(&name)).unwrap();
    let mut part = vec![0; 1 << 20];
    while let n @ 1.. = file.read(&mut part).unwrap() {
        sha2::Digest::update(&mut hash, &part[..n]);
    }
    record["files"][&name] = json!(lines::to_hex(&sha2::Digest::finalize(hash)));
    let record: Checked = serde_json::from_value(record).unwrap();
    let kept = serde_json::to_vec(&(digest("wtn-checked-1", &record).unwrap(), &record)).unwrap();
    fs::write(node.join("work/checked"), kept).unwrap();
    let mut again = Command::new(std::env::current_exe().unwrap());
    let ended = again.args(["--exact", "tests::steps_are_not_read_into_memory"]).env(NODE, node).output().unwrap();
    assert!(ended.status.success(), "{ended:?}");
}

#[test]
fn a_proposal_takes_as_many_lines_as_fit_and_the_next_one_the_rest() {
    let (net, _) = Net::new("many");
    let market = net.market();
    let text = |name: &str| fs::read_to_string(market.join(name)).unwrap();
    net.deal(&vec!["# x"; LINES].join("\n"));
    assert_eq!(
        code(call(net.dir.join("d"), &format!("init-fixed {} a b c", market.display()), "")),
        "not_lowercase_hex"
    );
    let keys: Vec<_> = net.chain().genesis.validators.into_iter().collect();
    let fixed = format!("init-fixed {} {}", market.display(), keys.join(" "));
    assert_eq!(code(call(net.dir.join("d"), &fixed, "")), "split_the_proposal");
    net.need("need n by ann wants x");
    // A line that isn't written to its end is no line yet.
    let mut deals = File::options().append(true).open(market.join(FILES[1])).unwrap();
    deals.write_all(b"# y").unwrap();
    let mut all = [String::new(), String::new()];
    for height in 1..=2 {
        let block = net.propose().unwrap();
        let events = parsed(&block).events;
        assert_eq!(events[1].lines().count() == LINES, height == 1);
        all.iter_mut().zip(&events).for_each(|(all, events)| *all += events);
        net.commit(&net.sign(block));
    }
    assert_eq!([&all[0], &(all[1].clone() + "# y")], [&text(FILES[0]), &text(FILES[1])]);
    assert_eq!(code(net.propose()), "empty_block");
}

#[test]
fn proposal_prefixes_match_the_serialized_block_budget() {
    let parent = "0".repeat(64);
    let size = |a: &str, b: &str| serde_json::to_vec(&(V1, (7, &parent, [a, b]))).unwrap().len();
    let base = size("", "");
    let needs = "서울\n\"a\\b\"\r\n\t\u{1}\n";
    let deals = "a\ncheck job # x\n\\\t\n";
    let prefixes = |text: &'static str| {
        std::iter::once("").chain(text.match_indices('\n').map(|(i, _)| &text[..=i])).collect::<Vec<_>>()
    };
    let (left, right) = (prefixes(needs), prefixes(deals));
    assert_eq!(json_length(needs).unwrap(), size(needs, "") - base);
    for room in 0..=size(needs, deals) - base {
        let cap = base + room;
        let held = (size(needs, "") - base).min(room / 2);
        let b = right.iter().rev().find(|b| size("", b) <= cap - held).unwrap();
        let a = left.iter().rev().find(|a| size(a, b) <= cap).unwrap();
        let actual = cut(7, &parent, cap, [needs.into(), deals.into()]);
        if a.is_empty() && b.is_empty() {
            assert_eq!(actual.unwrap_err().to_string(), "split_the_proposal");
        } else {
            assert_eq!(actual.unwrap(), [*a, *b], "{room}");
        }
    }
    for cap in [MOST, MOST - 2 * VOTES] {
        let tail = "x".repeat(cap - base - 2) + "\n";
        let events = cut(7, &parent, cap, [tail.clone() + "\n", String::new()]).unwrap();
        assert_eq!(events, [tail, String::new()]);
        assert_eq!(size(&events[0], &events[1]), cap);
        for (line, limit) in [("a\n", LINES), ("  check name\n", CHECKS)] {
            let events = cut(7, &parent, cap, [String::new(), line.repeat(limit + 1)]).unwrap();
            assert_eq!(events[1], line.repeat(limit));
        }
    }
}

#[test]
fn a_proposal_is_cut_where_its_json_ends() {
    let parent = "0".repeat(64);
    let lines = |line: &str, n: usize| format!("{line}\n").repeat(n);
    let encoded = |events: &[String; 2]| wtn::json_digest((V1, (7, &parent, events))).unwrap().1;
    let (quotes, plain) = ("\"".repeat(9_999), "x".repeat(9_999));
    let few = lines(&plain, 3);
    for (needs, deals, is_even) in [
        (lines(&quotes, 400), lines(&plain, 600), true),
        (few.clone(), lines(&quotes, 400), false),
        (lines(&quotes, 400), few.clone(), false),
        (lines(&plain, 600), String::new(), false),
    ] {
        let events = cut(7, &parent, MOST, [needs.clone(), deals.clone()]).unwrap();
        assert!(needs.starts_with(&events[0]) && deals.starts_with(&events[1]));
        assert!(events.iter().all(|events| events.is_empty() || events.ends_with('\n')));
        let size = encoded(&events);
        assert!(size <= MOST && size + 20_001 > MOST, "{size}");
        if is_even {
            assert!(events.iter().all(|events| json_length(events).unwrap().abs_diff(MOST / 2) < 20_001));
        } else {
            assert!(events.contains(&few) || events[1].is_empty());
        }
    }
    assert_eq!(cut(7, &parent, MOST, [String::new(), String::new()]).unwrap(), ["", ""]);
}

#[test]
fn only_a_height_names_evidence() {
    let (net, _) = Net::new("names");
    net.block();
    let node = &net.nodes[0];
    let status = call(node, "status", "").unwrap();
    for name in ["._2.fault", "02.fault", "+2.fault", "x.fault", ".fault", "2.fault~"] {
        fs::write(node.join(name), "").unwrap();
    }
    assert_eq!(call(node, "status", "").unwrap(), status);
    fs::write(node.join("2.fault"), "").unwrap();
    assert_eq!(code(call(node, "status", "")), "damaged_evidence");
}

/// As the nodes of the first version were made.
fn first_version(net: &Net) {
    for node in &net.nodes {
        let mut genesis: Value = fs::read_to_string(node.join("genesis")).unwrap().parse().unwrap();
        genesis.as_object_mut().unwrap().remove("state").unwrap();
        fs::write(node.join("genesis"), genesis.to_string()).unwrap();
    }
}

#[test]
fn a_vote_is_on_the_disk_before_each_signature() {
    use std::os::unix::fs::MetadataExt;
    for is_first in [true, false] {
        let (net, _) = Net::new("synced");
        if is_first {
            first_version(&net);
        }
        let (node, block) = (&net.nodes[1], net.propose().unwrap());
        for _ in 0..2 {
            SYNCED.take();
            call(node, "vote", &block).unwrap();
            // The first time the vote has another name until it is written. A link has the same number.
            let wanted = [node.join("1.vote"), node.clone()].map(|path| fs::metadata(path).unwrap().ino());
            assert!(SYNCED.take().ends_with(&wanted), "{is_first}");
        }
    }
}

#[test]
fn a_block_has_only_so_many_programs_to_try() {
    let program = hex("has 1");
    let forms = [format!("check {program}"), format!("check\t{program}#"), format!("check\u{2003}{program} # check")];
    for is_first in [true, false] {
        let (net, _) = Net::new("programs");
        if is_first {
            first_version(&net);
        }
        net.block();
        net.deal(&format!("# check {program}\npay ann check 2\n{}", forms.join("\n")));
        let more: Vec<_> = (0..CHECKS).map(|i| forms[i % 3].as_str()).collect();
        net.deal(&more.join("\n"));
        let block = net.propose().unwrap();
        let count = |block: &str| parsed(block).events[1].lines().filter(|line| is_check(line)).count();
        if is_first {
            assert_eq!(count(&block), CHECKS + 3);
            continue;
        }
        assert_eq!((count(&block), parsed(&block).events[1].lines().count()), (CHECKS, CHECKS + 2));
        let mut long = parsed(&block);
        long.events[1] += &format!("check {program}\n");
        assert_eq!(code(call(&net.nodes[1], "vote", &serde_json::to_string(&long).unwrap())), "split_the_proposal");
        net.commit(&net.sign(block));
        let rest = net.propose().unwrap();
        assert_eq!(count(&rest), 3);
        net.commit(&net.sign(rest));
        assert_eq!(code(net.propose()), "empty_block");
    }
}
