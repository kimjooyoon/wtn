#[cfg(target_os = "macos")]
#[global_allocator]
static MEMORY: wtn::pages::Pages<{ 32 << 10 }> = wtn::pages::Pages;

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const FILES: [&str; 2] = ["market.needs", "market.deals"];
const LIMIT: u64 = 4 * 1024 * 1024;
const CALLS: [&str; 13] = [
    "key",
    "init MARKET PUBLIC_KEY...",
    "init-fixed MARKET PUBLIC_KEY...",
    "init-agents MARKET RESERVE KEY REWARDS KEY VALIDATOR_KEYS...",
    "supply WHO [EXPECTED_HEAD]",
    "supply-many [--compact] EXPECTED_HEAD WHO...",
    "supply-stream EXPECTED_HEAD",
    "propose MARKET",
    "vote",
    "commit",
    "status [EXPECTED_HEAD]",
    "restore NEW_FOLDER [EXPECTED_HEAD]",
    "export HEIGHT",
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Genesis {
    validators: BTreeSet<String>,
    roots: [String; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fixed: Option<Allocation>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Allocation {
    ledger_hash: String,
    issued: deals::Purse,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agents: Option<[String; 2]>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Block {
    height: u64,
    parent: String,
    events: [String; 2],
    votes: Vec<(String, String)>,
}

const DOMAIN: &str = "wtn-chain-v1";
fn digest(value: impl Serialize) -> Result<String> {
    Ok(wtn::json_digest((DOMAIN, value))?.0)
}

fn bytes<const N: usize>(s: &str) -> Result<[u8; N]> {
    if s.len() != N * 2 || !s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err("not_lowercase_hex".into());
    }
    let mut out = [0; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16)?;
    }
    Ok(out)
}

fn public(id: &str) -> Result<VerifyingKey> {
    let key = VerifyingKey::from_bytes(&bytes(id)?)?;
    if key.is_weak() {
        return Err("bad_validator".into());
    }
    Ok(key)
}

fn bounded(reader: impl Read) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    reader.take(LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err("block_over_4_mib".into());
    }
    Ok(data)
}

fn publish(node: &Path, name: &str, data: &[u8]) -> Result<()> {
    let tmp = node.join(format!(".pending-{}", std::process::id()));
    let mut file = File::options().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        fs::hard_link(&tmp, node.join(name))?;
        File::open(node)?.sync_all()?;
        Ok(())
    })();
    fs::remove_file(tmp)?;
    result
}

fn signing_key(node: &Path) -> Result<SigningKey> {
    let secret: [u8; 32] = fs::read(node.join("validator.private"))?.try_into().map_err(|_| "bad_key_file")?;
    Ok(SigningKey::from_bytes(&secret))
}

impl Block {
    fn check(&self, genesis: &Genesis, height: u64, parent: &str, finalizing: bool) -> Result<String> {
        if self.height != height || self.parent != parent {
            return Err("other_height_or_parent".into());
        }
        if self.events.iter().all(String::is_empty) {
            return Err("empty_block".into());
        }
        for (events, root) in self.events.iter().zip(&genesis.roots) {
            if height == 1 && !events.starts_with(root) {
                return Err("other_market_root".into());
            }
            if !events.is_empty() && !events.ends_with('\n') {
                return Err("incomplete_event".into());
            }
        }
        if height == 1
            && let Some(fixed) = &genesis.fixed
            && deals::hash(self.events[1].as_bytes()) != fixed.ledger_hash
        {
            return Err("other_allocation".into());
        }
        let body = (height, parent, &self.events);
        let (id, encoded) = wtn::json_digest((DOMAIN, body))?;
        let envelope = DOMAIN.len() + br#"["",]"#.len();
        if encoded > LIMIT as usize - 16384 + envelope {
            return Err("split_the_proposal".into());
        }
        let mut seen = BTreeSet::new();
        for (who, signature) in &self.votes {
            if !genesis.validators.contains(who) || !seen.insert(who) {
                return Err("unknown_or_duplicate_voter".into());
            }
            public(who)?.verify_strict(id.as_bytes(), &Signature::from_bytes(&bytes(signature)?))?;
        }
        if finalizing && seen.len() * 3 <= genesis.validators.len() * 2 {
            return Err("two_thirds_missing".into());
        }
        Ok(id)
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let data = serde_json::to_vec(self)?;
        if data.len() as u64 > LIMIT {
            return Err("block_over_4_mib".into());
        }
        Ok(data)
    }
}

struct Scratch {
    dir: PathBuf,
    needs: lines::Store<needs::Document>,
    ledger: lines::Store<deals::Ledger>,
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.dir.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

impl Scratch {
    fn new(node: &Path) -> Result<Self> {
        let tmp = node.join(format!(".replay-{}", std::process::id()));
        let file = |i: usize| tmp.join(FILES[i]).to_str().map(String::from).ok_or("bad_path");
        let needs = lines::Store::with_keys(&file(0)?, tmp.clone());
        let ledger = lines::Store::with_keys(&file(1)?, tmp.clone());
        fs::DirBuilder::new().mode(0o700).create(&tmp)?;
        Ok(Self { dir: tmp, needs, ledger })
    }

    fn append(&self, block: &Block) -> Result<()> {
        for (name, events) in FILES.iter().zip(&block.events) {
            File::options().append(true).create(true).open(self.dir.join(name))?.write_all(events.as_bytes())?;
        }
        Ok(())
    }

    fn validate(&mut self, genesis: &Genesis) -> Result<&deals::Ledger> {
        self.verify(genesis, false)
    }

    fn verify(&mut self, genesis: &Genesis, release: bool) -> Result<&deals::Ledger> {
        self.needs.read()?;
        if release {
            self.needs.reopen();
        }
        let ledger = self.ledger.read()?;
        if genesis.fixed.as_ref().is_some_and(|fixed| fixed.issued != ledger.issued) {
            return Err("additional_issuance".into());
        }
        if release {
            fs::remove_dir_all(&self.dir)?;
            self.dir.clear();
        }
        Ok(ledger)
    }

    fn proposal(&self, market: &Path, height: u64, parent: &str, genesis: &Genesis) -> Result<Block> {
        let delta = |name| self.delta(market, name);
        let block =
            Block { height, parent: parent.into(), events: [delta(FILES[0])?, delta(FILES[1])?], votes: vec![] };
        block.check(genesis, height, parent, false)?;
        self.append(&block)?;
        Ok(block)
    }

    fn delta(&self, market: &Path, name: &str) -> Result<String> {
        let mut source = File::open(market.join(name))?;
        source.lock_shared()?;
        let previous = self.dir.join(name);
        if previous.try_exists()? {
            let mut old = File::open(previous)?;
            let (mut a, mut b) = ([0; 8192], [0; 8192]);
            loop {
                let n = old.read(&mut a)?;
                if n == 0 {
                    break;
                }
                source.read_exact(&mut b[..n])?;
                if a[..n] != b[..n] {
                    return Err("market_diverges".into());
                }
            }
        }
        Ok(String::from_utf8(bounded(source)?)?)
    }
}

fn agent_split(ledger: &deals::Ledger, events: &str, wallets: &[String]) -> Result<[String; 2]> {
    let [reserve, reserve_key, rewards, rewards_key] = wallets else { return Err("no_command".into()) };
    if reserve == rewards || public(reserve_key)? == public(rewards_key)? {
        return Err("same_wallets".into());
    }
    for (name, key) in [(reserve, reserve_key), (rewards, rewards_key)] {
        let mut registered = events.lines().filter_map(|line| {
            let mut words = line.split_whitespace();
            (words.next()? == "key" && words.next()? == name).then(|| words.next()).flatten()
        });
        if registered.next() != Some(key.as_str()) || registered.next().is_some() {
            return Err("no_matching_wallet_key".into());
        }
        let balance = ledger.purse(&deals::Place::Person(name.as_str().into()));
        if ledger.issued.free != 0 || balance.earned.checked_mul(2) != Some(ledger.issued.earned) {
            return Err("not_half_each".into());
        }
    }
    Ok([reserve.clone(), rewards.clone()])
}

#[derive(Serialize)]
struct Balance {
    earned: u64,
    free: u64,
}

#[derive(Serialize)]
struct Usage<'a> {
    day: u64,
    gross_rewards: u64,
    last_paid_day: Option<u64>,
    paid_jobs: u64,
    payer: &'a str,
}

#[derive(Serialize)]
struct Wallet<'a> {
    available: Balance,
    first_block_available: Balance,
    usage: Usage<'a>,
    who: &'a str,
}

impl<'a> Wallet<'a> {
    fn read(ledger: &deals::Ledger, who: &'a str, first: Option<&deals::Purse>) -> Self {
        let (paid_jobs, gross_rewards, last_paid_day, free, earned) = ledger.activity(who);
        let initial = first.copied().unwrap_or(deals::Purse { free, earned });
        Self {
            who,
            available: Balance { free, earned },
            first_block_available: Balance { free: initial.free, earned: initial.earned },
            usage: Usage { day: ledger.day, payer: who, paid_jobs, gross_rewards, last_paid_day },
        }
    }

    fn compact(self) -> impl Serialize + 'a {
        (
            self.who,
            self.first_block_available.free,
            self.first_block_available.earned,
            self.available.free,
            self.available.earned,
            self.usage.paid_jobs,
            self.usage.gross_rewards,
            self.usage.last_paid_day,
        )
    }
}

fn page(
    summary: &lines::Value,
    items: impl Iterator<Item = impl Serialize> + Clone,
    capacity: usize,
) -> Result<String> {
    let mut bytes = Vec::with_capacity(capacity);
    serde_json::to_writer(&mut bytes, &SupplyPage { summary, items })?;
    Ok(String::from_utf8(bytes)?)
}

#[derive(Serialize)]
struct SupplyPage<'a, I: Iterator + Clone>
where
    I::Item: Serialize,
{
    #[serde(flatten)]
    summary: &'a lines::Value,
    #[serde(serialize_with = "serialize_rows")]
    items: I,
}

fn serialize_rows<I: Iterator + Clone, S: serde::Serializer>(
    rows: &I,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    I::Item: Serialize,
{
    serializer.collect_seq(rows.clone())
}

fn check_names(names: &[impl AsRef<str>]) -> Result<()> {
    if !(1..=256).contains(&names.len()) {
        return Err("needs_checkpoint_and_1_to_256_wallets".into());
    }
    let mut seen = BTreeSet::new();
    for name in names {
        let name = name.as_ref();
        lines::events::name(name, lines::events::NAME)?;
        if name.is_empty() || (names.len() > 1 && !seen.insert(name)) {
            return Err("wallets_not_distinct".into());
        }
    }
    Ok(())
}

fn stream_pages(
    summary: &lines::Value,
    ledger: &deals::Ledger,
    opening: &HashMap<lines::Name, deals::Purse>,
    multiple: bool,
) -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut line = Vec::new();
    let mut response = Vec::new();
    let mut names = Vec::<lines::Name>::new();
    loop {
        line.clear();
        if input.by_ref().take(65537).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.len() > 65536 {
            return Err("request_over_64_kib".into());
        }
        let mut decoder = serde_json::Deserializer::from_slice(&line);
        if Deserialize::deserialize_in_place(&mut decoder, &mut names).is_ok()
            && decoder.end().is_ok()
            && check_names(&names).is_ok()
        {
            let zero = deals::Purse::default();
            let items = names.iter().map(|who| {
                let first = multiple.then(|| opening.get(who.as_str()).unwrap_or(&zero));
                Wallet::read(ledger, who, first).compact()
            });
            response.clear();
            serde_json::to_writer(&mut response, &SupplyPage { summary, items })?;
            response.push(b'\n');
            output.write_all(&response)?;
        } else {
            names = Vec::new();
            writeln!(output, r#"{{"error":"invalid_wallets"}}"#)?;
        }
        output.flush()?;
    }
}

fn run(node: &Path, args: &[String]) -> Result<String> {
    let command = args.first().ok_or("no_command")?.as_str();
    if command == "key" && args.len() == 1 {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(node)?;
        if !node.join("validator.private").try_exists()? {
            let mut secret = [0; 32];
            File::open("/dev/urandom")?.read_exact(&mut secret)?;
            publish(node, "validator.private", &secret)?;
        }
        return Ok(lines::json!({"key":lines::to_hex(signing_key(node)?.verifying_key().as_bytes())}).to_string());
    }
    let first = if command == "init-agents" { 6 } else { 2 };
    if matches!(command, "init" | "init-fixed" | "init-agents") && args.len() >= first + 3 {
        let validators: BTreeSet<_> = args[first..].iter().cloned().collect();
        if validators.len() != args.len() - first || validators.len() > 64 {
            return Err("needs_3_to_64_distinct_validators".into());
        }
        for id in &validators {
            public(id)?;
        }
        let root = |name: &str| -> Result<String> {
            let mut line = String::new();
            BufReader::new(File::open(Path::new(&args[1]).join(name))?).take(1024).read_line(&mut line)?;
            if !line.starts_with("key ") || !line.ends_with('\n') {
                return Err("market_not_signed".into());
            }
            Ok(line)
        };
        let mut genesis = Genesis { validators, roots: [root(FILES[0])?, root(FILES[1])?], fixed: None };
        fs::DirBuilder::new().recursive(true).mode(0o700).create(node)?;
        if command != "init" {
            let mut scratch = Scratch::new(node)?;
            let block = scratch.proposal(Path::new(&args[1]), 1, &digest(&genesis)?, &genesis)?;
            if !block.events[1]
                .lines()
                .all(|line| matches!(line.split_whitespace().next(), Some("key" | "grant" | "deposit")))
            {
                return Err("only_keys_grants_deposits".into());
            }
            let ledger = scratch.validate(&genesis)?;
            let issued = ledger.issued;
            if issued.sum() == 0 {
                return Err("empty_allocation".into());
            }
            let agents = (command == "init-agents")
                .then(|| agent_split(ledger, &block.events[1], &args[2..first]))
                .transpose()?;
            genesis.fixed = Some(Allocation { ledger_hash: deals::hash(block.events[1].as_bytes()), issued, agents });
        }
        publish(node, "genesis", &serde_json::to_vec(&genesis)?)?;
        return Ok(lines::json!({"genesis":digest(&genesis)?}).to_string());
    }
    let stream = command == "supply-stream";
    let compact = command == "supply-many" && args.get(1).is_some_and(|arg| arg == "--compact");
    let inputs = &args[1 + usize::from(compact)..];
    let (wallets, expected) = match (command, inputs) {
        ("supply-stream", [head]) => (&[][..], Some(head)),
        ("supply-stream", _) => return Err("needs_checkpoint".into()),
        ("supply", [who] | [who, _]) => (std::slice::from_ref(who), inputs.get(1)),
        ("supply-many", [head, names @ ..]) => {
            check_names(names)?;
            (names, Some(head))
        }
        ("supply-many", _) => return Err("needs_checkpoint_and_1_to_256_wallets".into()),
        _ => (&[][..], None),
    };
    let balance = |ledger: &deals::Ledger, who: &str| ledger.purse(&deals::Place::Person(who.into()));
    let input = matches!(command, "vote" | "commit").then(|| bounded(io::stdin().lock())).transpose()?;
    let lock = File::open(node.join("genesis"))?;
    lock.lock()?;
    let genesis: Genesis = serde_json::from_slice(&bounded(&lock)?)?;
    let mut parent = digest(&genesis)?;
    let mut scratch = Scratch::new(node)?;
    let mut opening = HashMap::new();
    let mut initial = Vec::new();
    let mut height = 1;
    let mut exported = None;
    let count = fs::read_dir(node)?.try_fold(0u64, |n, file| -> io::Result<u64> {
        Ok(n + u64::from(file?.path().extension().is_some_and(|e| e == "block")))
    })?;
    while height <= count {
        let block: Block = serde_json::from_slice(&bounded(File::open(node.join(format!("{height}.block")))?)?)?;
        parent = block.check(&genesis, height, &parent, true)?;
        scratch.append(&block)?;
        if height == 1 && count > 1 && (stream || !wallets.is_empty()) {
            let ledger = scratch.validate(&genesis)?;
            if stream {
                for (place, purse) in ledger.places() {
                    if let deals::Place::Person(name) = place {
                        opening.insert(name, purse);
                    }
                }
            }
            initial = wallets.iter().map(|who| balance(ledger, who)).collect();
        }
        if command == "export" && args.get(1) == Some(&height.to_string()) {
            exported = Some(block.encode()?);
        }
        height += 1;
    }
    match (command, &args[1..]) {
        ("supply" | "supply-many" | "supply-stream", _) if stream || !wallets.is_empty() => {
            let batch = command == "supply-many";
            if expected.is_some_and(|id| id != &parent) {
                return Err("other_head".into());
            }
            if count == 0 {
                return Err("nothing_finalized".into());
            }
            let ledger = scratch.verify(&genesis, true)?;
            let mut summary = lines::json!({"height":count,"head":parent,"fixed":genesis.fixed.is_some(),
                "reserve_rewards":genesis.fixed.as_ref().and_then(|f| f.agents.as_ref()),
                "issued":ledger.issued,"expired":ledger.expired,"withdrawn":ledger.withdrawn,"fees":ledger.fees});
            let mut rows = wallets.iter().enumerate().map(|(i, who)| Wallet::read(ledger, who, initial.get(i)));
            if compact || stream {
                summary["day"] = ledger.day.into();
                summary["columns"] = lines::json!([
                    "who",
                    "first_free",
                    "first_earned",
                    "free",
                    "earned",
                    "paid_jobs",
                    "gross_rewards",
                    "last_paid_day"
                ]);
                if stream {
                    drop(lock);
                    stream_pages(&summary, ledger, &opening, count > 1)?;
                    return Ok(String::new());
                }
                return page(&summary, rows.map(Wallet::compact), 512 + wallets.len() * 40);
            }
            if batch {
                return page(&summary, rows, 384 + wallets.len() * 200);
            }
            if let lines::Value::Object(fields) = serde_json::to_value(rows.next().unwrap())? {
                summary.as_object_mut().unwrap().extend(fields);
            }
            Ok(summary.to_string())
        }
        ("status", [] | [_]) | ("export", [_]) | ("restore", [_] | [_, _]) => {
            let expected = args.get(if command == "restore" { 2 } else { 1 });
            if command != "export" && expected.is_some_and(|id| id != &parent) {
                return Err("other_head".into());
            }
            if height > 1 {
                scratch.validate(&genesis)?;
            }
            if command == "export" {
                return Ok(String::from_utf8(exported.ok_or("unknown_block")?)?);
            }
            if command == "restore" {
                if height == 1 {
                    return Err("nothing_finalized".into());
                }
                fs::DirBuilder::new().mode(0o700).create(&args[1])?;
                for name in FILES {
                    fs::copy(scratch.dir.join(name), Path::new(&args[1]).join(name))?;
                }
            }
            Ok(lines::json!({"height":height-1,"head":parent}).to_string())
        }
        ("propose", [folder]) => {
            let block = scratch.proposal(Path::new(folder), height, &parent, &genesis)?;
            scratch.validate(&genesis)?;
            Ok(String::from_utf8(block.encode()?)?)
        }
        ("vote" | "commit", []) => {
            let mut block: Block = serde_json::from_slice(&input.ok_or("missing_block")?)?;
            let id = block.check(&genesis, height, &parent, command == "commit")?;
            scratch.append(&block)?;
            scratch.validate(&genesis)?;
            if command == "commit" {
                publish(node, &format!("{height}.block"), &block.encode()?)?;
                return Ok(lines::json!({"height":height,"head":id}).to_string());
            }
            let key = signing_key(node)?;
            let who = lines::to_hex(key.verifying_key().as_bytes());
            if !genesis.validators.contains(&who) {
                return Err("not_a_validator".into());
            }
            let name = format!("{height}.vote");
            if !node.join(&name).try_exists()? {
                publish(node, &name, id.as_bytes())?;
            }
            if fs::read_to_string(node.join(name))? != id {
                return Err("voted_for_another_block".into());
            }
            if !block.votes.iter().any(|(v, _)| v == &who) {
                block.votes.push((who, lines::to_hex(&key.sign(id.as_bytes()).to_bytes())));
            }
            Ok(String::from_utf8(block.encode()?)?)
        }
        _ => Err("no_command".into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let node = args.first().ok_or("no_command".into());
    match node.and_then(|node| run(Path::new(node), &args[1..])) {
        Ok(output) => {
            if !output.is_empty() {
                println!("{output}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", fault(&*error));
            ExitCode::FAILURE
        }
    }
}

// Its own errors are codes, those of the market are refusals, and the system's are in `said`.
fn fault(error: &(dyn std::error::Error + 'static)) -> lines::Value {
    let text = error.to_string();
    let is_code = text.bytes().all(|b| b == b'_' || b.is_ascii_lowercase() || b.is_ascii_digit());
    if text == "no_command" {
        lines::json!({"error":text,"argv":["wtn-chain", "NODE", "COMMAND"],"commands":CALLS})
    } else if is_code {
        lines::json!({"error":text})
    } else if error.is::<io::Error>() {
        lines::json!({"error":"io","said":text})
    } else if error.is::<serde_json::Error>() {
        lines::json!({"error":"json","said":text})
    } else {
        lines::fault(&text)
    }
}

#[test]
fn v1_body_limit_counts_encoded_bytes() {
    let genesis = Genesis { validators: BTreeSet::new(), roots: Default::default(), fixed: None };
    let parent = "a".repeat(64);
    let mut block =
        Block { height: 2, parent: parent.clone(), events: ["한글 \"\\\n".into(), String::new()], votes: vec![] };
    let size = serde_json::to_vec(&(2u64, &parent, &block.events)).unwrap().len();
    block.events[0].insert_str(0, &"x".repeat(LIMIT as usize - 16384 - size));
    let bytes = serde_json::to_vec(&("wtn-chain-v1", (2u64, &parent, &block.events))).unwrap();
    assert_eq!(block.check(&genesis, 2, &parent, false).unwrap(), deals::hash(&bytes));
    block.events[0].insert(0, 'x');
    assert!(block.check(&genesis, 2, &parent, false).unwrap_err().to_string().contains("split"));
}
