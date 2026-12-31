#[cfg(target_os = "macos")]
#[global_allocator]
static MEMORY: wtn::pages::Pages<{ 32 << 10 }> = wtn::pages::Pages;

/// Where a test ends the process, to see what a crash at this point leaves.
macro_rules! mark {
    () => {
        #[cfg(test)]
        crate::tests::mark();
    };
}

#[path = "wtn-chain/light.rs"]
mod light;
#[path = "wtn-asset/origin.rs"]
mod origin;
#[path = "wtn-chain/reserve.rs"]
mod reserve;
#[path = "wtn-chain/rounds.rs"]
mod rounds;
#[cfg(test)]
#[path = "wtn-chain/tests.rs"]
mod tests;
#[path = "wtn-chain/work.rs"]
mod work;

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::process::ExitCode;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use light::{Evidence, Start};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use work::{Checked, Work, block_bytes};

type Io<'a> = (&'a mut dyn BufRead, &'a mut dyn Write);
type Error = Box<dyn std::error::Error>;
type Result<T> = std::result::Result<T, Error>;
const FILES: [&str; 2] = ["market.needs", "market.deals"];
const LIMIT: u64 = 4 * 1024 * 1024;
/// Each line of the ledger is a step with a witness, also if it is empty: more than its bytes cost.
const LINES: usize = 1 << 14;
/// As many programs to try, which needs no signature and takes more than a thousand other lines do.
const CHECKS: usize = 1 << 8;
const CALLS: [&str; 14] = [
    "supply WHO [EXPECTED_HEAD]",
    "supply-many [--compact] EXPECTED_HEAD WHO...",
    "supply-stream EXPECTED_HEAD",
    "status [EXPECTED_HEAD]",
    "export HEIGHT",
    "certificate HEIGHT",
    "start [HEIGHT]",
    "next HEIGHT [LAST]",
    "evidence HEIGHT",
    "highest",
    "trail HEIGHT",
    "follow GENESIS",
    "reserve-at HEIGHT EXPECTED_HEAD",
    "judge GENESIS",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Genesis {
    validators: BTreeSet<String>,
    roots: [String; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fixed: Option<Allocation>,
    /// What each block says of the state after it. Without it this is a chain of the first version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Allocation {
    ledger_hash: String,
    issued: deals::Purse,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agents: Option<[String; 2]>,
}

/// The state after a block, and whose block it is: validators may have more than one chain.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    genesis: String,
    /// The length of the text and its SHA-256. No part of it can be checked by itself.
    needs: (u64, String),
    /// `deals::Checkpoint::hash`.
    deals: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Block<Events = [String; 2]> {
    height: u64,
    parent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<State>,
    events: Events,
    votes: Votes,
    /// In which round the votes are, on a chain with rounds. It is written beside the block, which is the same in each.
    #[serde(skip)]
    round: Option<u32>,
}

/// Who, and the signature.
type Votes = Vec<(String, String)>;

/// A block with the digest of its events in place of them. That is what validators sign.
type Certificate = Block<String>;

const V1: &str = "wtn-chain-v1";
const V2: &str = "wtn-chain-v2";
const V3: &str = "wtn-chain-v3";
/// `deals::Checkpoint` of the form 1, and the length and SHA-256 of the text of needs.
const STATE: &str = "deals-1 needs-sha256";
/// The same, and each height has rounds.
const ROUNDS: &str = "deals-1 needs-sha256 rounds-1";
/// Of the JSON that a block without votes is, as a block of the first version. The votes have 16 KiB.
const MOST: usize = LIMIT as usize - VOTES + V1.len() + br#"["",]"#.len();
const VOTES: usize = 16384;

fn digest(domain: &str, value: impl Serialize) -> Result<String> {
    Ok(wtn::json_digest((domain, value))?.0)
}

struct Chain {
    genesis: Genesis,
    id: String,
}

impl Chain {
    fn new(genesis: Genesis) -> Result<Self> {
        let domain = match genesis.state.as_deref() {
            None => V1,
            Some(STATE) => V2,
            Some(ROUNDS) => V3,
            Some(_) => return Err("unknown_state_form".into()),
        };
        Ok(Self { id: digest(domain, &genesis)?, genesis })
    }

    /// From somebody else, for who knows its digest.
    fn pinned(genesis: Genesis, pin: &str) -> Result<Self> {
        let chain = Self::new(genesis)?;
        if chain.id != pin {
            return Err("other_chain".into());
        }
        chain.has_states()?;
        Ok(chain)
    }

    fn has_rounds(&self) -> bool {
        self.genesis.state.as_deref() == Some(ROUNDS)
    }

    /// With rounds a proposal has two certificates beside its votes.
    fn most(&self) -> usize {
        if self.has_rounds() { MOST - 2 * VOTES } else { MOST }
    }

    fn has_states(&self) -> Result<()> {
        if self.genesis.state.is_some() { Ok(()) } else { Err("only_in_v2".into()) }
    }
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

/// Puts it on the disk.
fn sync(file: &File) -> Result<()> {
    #[cfg(test)]
    if tests::synced(file) {
        return Ok(());
    }
    Ok(file.sync_all()?)
}

fn publish(node: &Path, name: &str, data: &[u8]) -> Result<()> {
    let tmp = node.join(format!(".pending-{}", std::process::id()));
    // Of an earlier process with this number, which was ended.
    let _ = fs::remove_file(&tmp);
    let mut file = File::options().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = (|| -> Result<()> {
        mark!();
        file.write_all(data)?;
        mark!();
        sync(&file)?;
        fs::hard_link(&tmp, node.join(name))?;
        mark!();
        sync(&File::open(node)?)?;
        mark!();
        Ok(())
    })();
    fs::remove_file(tmp)?;
    result
}

#[cfg(not(test))]
fn signing_key(_: &Path) -> Result<SigningKey> {
    Err("pqc_activation_required".into())
}

#[cfg(test)]
fn signing_key(node: &Path) -> Result<SigningKey> {
    let secret: [u8; 32] = fs::read(node.join("validator.private"))?.try_into().map_err(|_| "bad_key_file")?;
    Ok(SigningKey::from_bytes(&secret))
}

impl Genesis {
    /// Whether each of these signed this, all are validators, and nobody is there twice.
    fn check_votes(&self, votes: &Votes, signed: &str) -> Result<()> {
        let mut seen = BTreeSet::new();
        for (who, signature) in votes {
            if !self.validators.contains(who) || !seen.insert(who) {
                return Err("unknown_or_duplicate_voter".into());
            }
            let is_right = public(who)?.verify_strict(signed.as_bytes(), &Signature::from_bytes(&bytes(signature)?));
            is_right.map_err(|why| if self.state.is_some() { Error::from("invalid_vote") } else { why.into() })?;
        }
        Ok(())
    }

    /// Whether they are more than two thirds.
    fn is_enough(&self, votes: &Votes) -> bool {
        votes.len() * 3 > self.validators.len() * 2
    }
}

/// How a chain with rounds writes a block, or a certificate of it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rounded<T> {
    round: u32,
    block: T,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Written<T> {
    Rounded(Rounded<T>),
    Plain(T),
}

impl<Events: DeserializeOwned> Block<Events> {
    fn read(chain: &Chain, bytes: &[u8]) -> Result<Self> {
        if chain.has_rounds() {
            Ok(serde_json::from_slice::<Rounded<_>>(bytes)?.into())
        } else {
            Ok(serde_json::from_slice(bytes)?)
        }
    }
}

impl<Events> From<Rounded<Block<Events>>> for Block<Events> {
    fn from(Rounded { round, block }: Rounded<Self>) -> Self {
        Self { round: Some(round), ..block }
    }
}

impl<Events> Block<Events> {
    fn written(&self) -> Written<&Self> {
        match self.round {
            Some(round) => Written::Rounded(Rounded { round, block: self }),
            None => Written::Plain(self),
        }
    }

    fn domain(&self) -> &'static str {
        if self.round.is_some() { V3 } else { V2 }
    }

    fn check_votes(&self, chain: &Chain, id: &str, finalizing: bool) -> Result<()> {
        let signed = match self.round {
            Some(round) => rounds::vote(chain, self.height, round, id)?,
            None => id.into(),
        };
        chain.genesis.check_votes(&self.votes, &signed)?;
        if finalizing && !chain.genesis.is_enough(&self.votes) {
            return Err("two_thirds_missing".into());
        }
        Ok(())
    }

    fn check_chain(&self, chain: &Chain) -> Result<()> {
        if self.state.is_some() != chain.genesis.state.is_some() || self.round.is_some() != chain.has_rounds() {
            return Err("other_format".into());
        }
        if self.state.as_ref().is_some_and(|state| state.genesis != chain.id) {
            return Err("other_chain".into());
        }
        Ok(())
    }
}

impl Certificate {
    fn id(&self) -> Result<String> {
        digest(self.domain(), (self.height, &self.parent, &self.state, &self.events))
    }

    /// Whether more than two thirds of the validators signed it, for this chain.
    fn check(&self, chain: &Chain) -> Result<String> {
        self.check_chain(chain)?;
        let id = self.id()?;
        self.check_votes(chain, &id, true)?;
        Ok(id)
    }
}

impl Block {
    fn certificate(&self) -> Result<Certificate> {
        let events = digest(self.domain(), &self.events)?;
        let (parent, state, votes) = (self.parent.clone(), self.state.clone(), self.votes.clone());
        Ok(Block { height: self.height, parent, state, events, votes, round: self.round })
    }

    fn check(&self, chain: &Chain, height: u64, parent: &str, finalizing: bool) -> Result<String> {
        self.check_chain(chain)?;
        let genesis = &chain.genesis;
        if self.height != height || self.parent != parent {
            // Two thirds went on from another head: below this block, one height has two that are finalized.
            let is_fork = self.height == height && self.certificate()?.check(chain).is_ok();
            return Err(if is_fork { "finalized_on_other_head" } else { "other_height_or_parent" }.into());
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
        let (id, encoded) = wtn::json_digest((V1, (height, parent, &self.events)))?;
        let is_long = |deals: &str| {
            deals.matches('\n').count() > LINES || deals.lines().filter(|line| is_check(line)).count() > CHECKS
        };
        if encoded > chain.most() || self.state.is_some() && is_long(&self.events[1]) {
            return Err("split_the_proposal".into());
        }
        let id = if self.state.is_some() { self.certificate()?.id()? } else { id };
        self.check_votes(chain, &id, finalizing)?;
        Ok(id)
    }

    fn encode(&self) -> Result<Vec<u8>> {
        encode(&self.written())
    }
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    let data = serde_json::to_vec(value)?;
    if data.len() as u64 > LIMIT {
        return Err("block_over_4_mib".into());
    }
    Ok(data)
}

/// What a market has beyond the finalized blocks, or with states only as many whole lines as a block may ever have.
fn delta(work: &Work, market: &Path, name: &str, is_cut: bool) -> Result<String> {
    let mut source = File::open(market.join(name))?;
    source.lock_shared()?;
    let mut old = File::open(work.text(name))?;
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
    if !is_cut {
        return Ok(String::from_utf8(bounded(source)?)?);
    }
    let mut data = Vec::new();
    source.take(LIMIT).read_to_end(&mut data)?;
    data.truncate(data.iter().rposition(|byte| *byte == b'\n').map_or(0, |last| last + 1));
    Ok(String::from_utf8(data)?)
}

/// What a text takes inside of JSON.
fn json_length(text: &str) -> Result<usize> {
    Ok(wtn::json_size(text)? - 2)
}

/// Whether deals reads this line as a program.
fn is_check(line: &str) -> bool {
    line.split('#').next().and_then(|words| words.split_whitespace().next()) == Some("check")
}

/// The first lines, as many as fit.
fn fitting(events: &mut String, bytes: usize, [lines, checks]: [usize; 2]) -> Result<usize> {
    let (mut end, mut left) = (0, (bytes, checks));
    for line in events.split_inclusive('\n').take(lines) {
        let rest = (left.0.checked_sub(json_length(line)?), left.1.checked_sub(is_check(line).into()));
        let (Some(bytes), Some(checks)) = rest else { break };
        (end, left) = (end + line.len(), (bytes, checks));
    }
    events.truncate(end);
    Ok(bytes - left.0)
}

/// The first lines of both that make a block. Half of the room is for needs, and what one leaves the other has.
fn cut(height: u64, parent: &str, most: usize, mut events: [String; 2]) -> Result<[String; 2]> {
    let [needs, deals] = &mut events;
    let empty = needs.is_empty() && deals.is_empty();
    let room = most.checked_sub(wtn::json_size((V1, (height, parent, ["", ""])))?).ok_or("split_the_proposal")?;
    let needed = if needs.len() > room { needs.len() } else { json_length(needs)? };
    let spent = fitting(deals, room - needed.min(room / 2), [LINES, CHECKS])?;
    if needed > room - spent {
        fitting(needs, room - spent, [usize::MAX; 2])?;
    }
    if !empty && needs.is_empty() && deals.is_empty() {
        return Err("split_the_proposal".into());
    }
    for event in &mut events {
        event.shrink_to_fit();
    }
    Ok(events)
}

/// The next block, whose lines are in `work` from here on.
fn proposal(work: &mut Work, chain: &Chain, market: &Path) -> Result<Block> {
    let state = chain.genesis.state.is_some().then(|| State { genesis: chain.id.clone(), ..State::default() });
    let (height, parent) = (work.height() + 1, work.head().to_string());
    let is_cut = state.is_some();
    let mut events = [delta(work, market, FILES[0], is_cut)?, delta(work, market, FILES[1], is_cut)?];
    if is_cut {
        events = cut(height, &parent, chain.most(), events)?;
    }
    let round = chain.has_rounds().then_some(0);
    let block = Block { height, parent, state, events, votes: vec![], round };
    block.check(chain, height, &block.parent, false)?;
    work.append(&block)?;
    Ok(block)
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

/// What people had after the first block.
type Opening = HashMap<lines::Name, deals::Purse>;

#[derive(Serialize)]
struct Wallet<'a> {
    available: Balance,
    first_block_available: Balance,
    usage: Usage<'a>,
    who: &'a str,
}

impl<'a> Wallet<'a> {
    fn read(ledger: &deals::Ledger, who: &'a str, opening: &Opening) -> Self {
        let (paid_jobs, gross_rewards, last_paid_day, free, earned) = ledger.activity(who);
        let initial = opening.get(who).copied().unwrap_or_default();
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

fn stream_pages((input, output): Io, summary: &lines::Value, ledger: &deals::Ledger, opening: &Opening) -> Result<()> {
    let mut line = Vec::new();
    let mut response = Vec::new();
    let mut names = Vec::<lines::Name>::new();
    loop {
        line.clear();
        if input.take(65537).read_until(b'\n', &mut line)? == 0 {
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
            let items = names.iter().map(|who| Wallet::read(ledger, who, opening).compact());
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

fn number(word: &str) -> Result<u64> {
    word.parse().map_err(|_| "no_height".into())
}

/// The heights at which this node has seen two finalized heads, and who signed both.
fn faults(node: &Path, chain: &Chain) -> Result<Vec<lines::Value>> {
    let mut faults = Vec::new();
    for file in fs::read_dir(node)? {
        let path = file?.path();
        let height = path.file_name().and_then(|name| name.to_str()?.strip_suffix(".fault"));
        if height.is_some_and(|height| height.parse().is_ok_and(|n: u64| n.to_string() == height)) {
            let judged = bounded(File::open(path)?).and_then(|text| match chain.has_rounds() {
                true => Ok(serde_json::from_slice::<rounds::Fork>(&text)?.judge(&chain.id)?.0),
                false => serde_json::from_slice::<Evidence>(&text)?.judge(&chain.id),
            });
            faults.push(judged.map_err(|_| "damaged_evidence")?);
        }
    }
    faults.sort_by_key(|fault| fault["height"].as_u64());
    Ok(faults)
}

fn block_at(node: &Path, chain: &Chain, height: u64, count: u64) -> Result<Block> {
    if !(1..=count).contains(&height) {
        return Err("unknown_block".into());
    }
    Block::read(chain, &block_bytes(node, height)?)
}

/// Keeps the first evidence for each height, once it is checked.
fn accuse(node: &Path, chain: &Chain, evidence: &Evidence) -> Result<lines::Value> {
    let fault = evidence.judge(&chain.id)?;
    let name = format!("{}.fault", evidence.certificates[0].height);
    if !node.join(&name).try_exists()? {
        publish(node, &name, &serde_json::to_vec(evidence)?)?;
    }
    Ok(fault)
}

/// What the next block would be, with the state after it.
fn proposed(work: &mut Work, chain: &Chain, market: &str) -> Result<Block> {
    work.detach()?;
    let mut block = proposal(work, chain, Path::new(market))?;
    work.judge()?;
    if block.state.is_some() {
        let holder = work.whole()?;
        block.state = Some(work.state(&holder)?);
    }
    Ok(block)
}

/// Whether this node finds the block right that it may sign, from all it holds.
fn judged(work: &mut Work, block: &Block, id: &str) -> Result<()> {
    work.detach()?;
    work.extend(block, id.into(), &[])?;
    work.judge()?;
    if block.state.is_some() {
        // The steps led to this state, and so does the ledger as a whole.
        let holder = work.whole()?;
        if block.state != Some(work.state(&holder)?) {
            return Err("other_state".into());
        }
    }
    Ok(())
}

/// The key of this node, if it is one of the validators.
fn validator(node: &Path, chain: &Chain) -> Result<(SigningKey, String)> {
    let key = signing_key(node)?;
    let who = lines::to_hex(key.verifying_key().as_bytes());
    if !chain.genesis.validators.contains(&who) {
        return Err("not_a_validator".into());
    }
    Ok((key, who))
}

/// A replay up to the block before `from`, for what isn't kept, and then the blocks with their steps. In a file that has
/// no name any more: who reads it may be slow, and the node doesn't wait for that.
fn write_next(node: &Path, chain: &Chain, work: &Work, from: u64, last: u64) -> Result<File> {
    let path = node.join(format!("{}{}-next", work::OWN, std::process::id()));
    let mut output = File::options().read(true).write(true).create_new(true).mode(0o600).open(&path)?;
    fs::remove_file(path)?;
    let mut write = |block: &Block, steps: &mut File| -> Result<()> {
        output.write_all(&block.encode()?)?;
        output.write_all(b"\n")?;
        io::copy(steps, &mut output)?;
        Ok(())
    };
    let mut height = from;
    while height <= last
        && let Some(mut steps) = work.steps(height)
    {
        write(&block_at(node, chain, height, last)?, &mut steps)?;
        height += 1;
    }
    if height <= last {
        let mut again = Work::beside(node, chain)?;
        for at in 1..=last {
            let block = again.take(at)?;
            if at >= height {
                let steps = again.last_steps().ok_or("not_covered")?;
                write(&block, &mut File::open(steps)?)?;
            }
        }
    }
    output.rewind()?;
    Ok(output)
}

/// `state` says of which version the chain is.
fn init(node: &Path, args: &[String], state: &str) -> Result<String> {
    let command = args[0].as_str();
    let first = if command == "init-agents" { 6 } else { 2 };
    if args.len() < first + 3 {
        return Err("no_command".into());
    }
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
    let roots = [root(FILES[0])?, root(FILES[1])?];
    let mut chain = Chain::new(Genesis { validators, roots, fixed: None, state: Some(state.into()) })?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(node)?;
    if command != "init" {
        let mut work = Work::beside(node, &chain)?;
        let block = proposal(&mut work, &chain, Path::new(&args[1]))?;
        // What the genesis pins is all that there is.
        for (name, events) in FILES.iter().zip(&block.events) {
            if fs::metadata(Path::new(&args[1]).join(name))?.len() != events.len() as u64 {
                return Err("split_the_proposal".into());
            }
        }
        if !block.events[1]
            .lines()
            .all(|line| matches!(line.split_whitespace().next(), Some("key" | "grant" | "deposit")))
        {
            return Err("only_keys_grants_deposits".into());
        }
        let ledger = work.judge()?;
        let issued = ledger.issued;
        if issued.sum() == 0 {
            return Err("empty_allocation".into());
        }
        let agents =
            (command == "init-agents").then(|| agent_split(ledger, &block.events[1], &args[2..first])).transpose()?;
        let ledger_hash = deals::hash(block.events[1].as_bytes());
        drop(work);
        chain.genesis.fixed = Some(Allocation { ledger_hash, issued, agents });
        chain = Chain::new(chain.genesis)?;
    }
    publish(node, "genesis", &serde_json::to_vec(&chain.genesis)?)?;
    let format = if chain.has_rounds() { V3 } else { V2 };
    Ok(lines::json!({"genesis":chain.id,"format":format}).to_string())
}

fn require_archival_read(command: &str) -> Result<()> {
    if !cfg!(test) && !CALLS.iter().any(|shape| shape.split_ascii_whitespace().next() == Some(command)) {
        return Err("pqc_activation_required".into());
    }
    Ok(())
}

fn run(node: &Path, args: &[String], (input, output): Io) -> Result<String> {
    let command = args.first().ok_or("no_command")?.as_str();
    require_archival_read(command)?;
    if command.starts_with("init") && args.get(1).is_some_and(|arg| arg == "--rounds") {
        return init(node, &[&args[..1], &args[2..]].concat(), ROUNDS);
    }
    if node == Path::new("-") {
        return match args {
            [_, pin] if command == "follow" => Ok(light::follow(pin, input)?.to_string()),
            [_, height, head] if command == "reserve-at" => reserve::read(height, head, input),
            [_, pin] if command == "judge" => Ok(rounds::judge(&bounded(input)?, pin)?.to_string()),
            _ => Err("no_command".into()),
        };
    }
    if command == "reserve-at" {
        return Err("reserve_stdin_only".into());
    }
    #[cfg(test)]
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
        return init(node, args, STATE);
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
    let is_given = matches!(command, "vote" | "commit" | "accuse" | "prepare" | "learn");
    let mut given = if is_given { bounded(&mut *input) } else { Ok(vec![]) };
    if !matches!(command, "prepare" | "learn") {
        given = Ok(given?);
    }
    let lock = File::open(node.join("genesis"))?;
    lock.lock()?;
    let genesis = bounded(&lock)?;
    let chain = Chain::new(serde_json::from_slice(&genesis)?)?;
    let mut count = 0;
    for file in fs::read_dir(node)? {
        let path = file?.path();
        count += u64::from(path.extension().is_some_and(|end| end == "block"));
        // Left by a process that was ended: who has the lock is alone here.
        if path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(work::OWN)) {
            work::remove(&path)?;
        }
    }
    let checked = Checked::read(node, &chain, &genesis)?;
    if matches!(command, "certificate" | "start" | "next" | "accuse" | "evidence") {
        chain.has_states()?;
    }
    // What says nothing of the market needs no market.
    let is_light = matches!(command, "status" | "export" | "certificate" | "accuse" | "evidence")
        || chain.has_rounds() && matches!(command, "round" | "highest" | "learn" | "trail");
    let (mut work, head) = if is_light && checked.height == count {
        (None, checked.head)
    } else {
        let work = Work::open(node, &chain, checked, count)?;
        let head = work.head().to_string();
        (Some(work), head)
    };
    let faults = if chain.genesis.state.is_some() { faults(node, &chain)? } else { vec![] };
    // More than a third signed both: what the others finalize here says nothing any more, and a vote would help one side.
    let is_step = matches!(command, "propose" | "vote" | "commit")
        || chain.has_rounds() && matches!(command, "prepare" | "learn" | "round");
    if is_step && !faults.is_empty() {
        return Err("two_finalized_heads".into());
    }
    // Without rounds there are no such commands, whatever is given to them.
    let given = if chain.has_rounds() || given.is_ok() { given? } else { vec![] };
    if chain.has_rounds() {
        let at = rounds::At { node, chain: &chain, count, head: &head };
        if let Some(said) = at.run((command, &args[1..]), &given, work.as_mut(), &faults)? {
            return Ok(said);
        }
    }
    match (command, &args[1..]) {
        ("status", [] | [_]) | ("restore", [_] | [_, _]) => {
            let expected = args.get(if command == "restore" { 2 } else { 1 });
            if expected.is_some_and(|id| id != &head) {
                return Err("other_head".into());
            }
            if command == "restore" {
                let work = work.filter(|_| count > 0).ok_or("nothing_finalized")?;
                fs::DirBuilder::new().mode(0o700).create(&args[1])?;
                for name in FILES {
                    fs::copy(work.text(name), Path::new(&args[1]).join(name))?;
                }
            }
            let mut status = lines::json!({"height":count,"head":head});
            if !faults.is_empty() {
                status["faults"] = faults.into();
            }
            return Ok(status.to_string());
        }
        ("export", [height]) => {
            let height = height.parse().ok().filter(|n: &u64| n.to_string() == *height).ok_or("unknown_block")?;
            return Ok(String::from_utf8(block_at(node, &chain, height, count)?.encode()?)?);
        }
        ("certificate", [height]) => {
            return Ok(serde_json::to_string(
                &block_at(node, &chain, number(height)?, count)?.certificate()?.written(),
            )?);
        }
        ("evidence", [height]) => {
            let name = format!("{}.fault", number(height)?);
            return Ok(String::from_utf8(bounded(File::open(node.join(name)).map_err(|_| "no_evidence")?)?)?);
        }
        ("accuse", []) => {
            let evidence = match serde_json::from_slice(&given) {
                Ok(evidence) => evidence,
                Err(_) => {
                    let other: Certificate = serde_json::from_slice(&given)?;
                    let own = block_at(node, &chain, other.height, count)?.certificate()?;
                    Evidence { genesis: chain.genesis.clone(), certificates: [own, other] }
                }
            };
            return Ok(accuse(node, &chain, &evidence)?.to_string());
        }
        ("next", [from] | [from, _]) => {
            let from = number(from)?;
            let last = args.get(2).map_or(Ok(from), |last| number(last))?;
            if from == 0 || from > last || last > count {
                return Err("unknown_block".into());
            }
            let work = work.ok_or("no_command")?;
            let mut answer = write_next(node, &chain, &work, from, last)?;
            drop((work, lock));
            io::copy(&mut answer, output)?;
            return Ok(String::new());
        }
        _ => {}
    }
    let work = work.as_mut().ok_or("no_command")?;
    match (command, &args[1..]) {
        ("supply" | "supply-many" | "supply-stream", _) if stream || !wallets.is_empty() => {
            let batch = command == "supply-many";
            if expected.is_some_and(|id| id != &head) {
                return Err("other_head".into());
            }
            if count == 0 {
                return Err("nothing_finalized".into());
            }
            let opening = work.first()?;
            let ledger = work.release()?;
            let mut summary = lines::json!({"height":count,"head":head,"fixed":chain.genesis.fixed.is_some(),
                "reserve_rewards":chain.genesis.fixed.as_ref().and_then(|f| f.agents.as_ref()),
                "issued":ledger.issued,"expired":ledger.expired,"withdrawn":ledger.withdrawn,"fees":ledger.fees});
            let mut rows = wallets.iter().map(|who| Wallet::read(ledger, who, &opening));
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
                    stream_pages((input, output), &summary, ledger, &opening)?;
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
        ("start", [] | [_]) => {
            let height = args.get(1).map_or(Ok(count), |height| number(height))?;
            let certificate = block_at(node, &chain, height, count)?.certificate()?;
            let mut before = (height < count).then(|| Work::beside(node, &chain)).transpose()?;
            if let Some(before) = &mut before {
                (1..=height).try_for_each(|at| before.take(at).map(|_| ()))?;
            }
            let work = before.as_mut().unwrap_or(work);
            let holder = work.whole()?;
            Ok(serde_json::to_string(&Start::new(&chain, &certificate, holder.checkpoint(), work.needs_text()))?)
        }
        ("propose", [folder]) => Ok(String::from_utf8(proposed(work, &chain, folder)?.encode()?)?),
        ("commit", []) => {
            let block: Block = serde_json::from_slice(&given)?;
            if chain.genesis.state.is_some() && (1..=count).contains(&block.height) {
                let certificates = [block_at(node, &chain, block.height, count)?.certificate()?, block.certificate()?];
                let evidence = Evidence { genesis: chain.genesis.clone(), certificates };
                if evidence.judge(&chain.id).is_ok() {
                    accuse(node, &chain, &evidence)?;
                    return Err("two_finalized_heads".into());
                }
            }
            let height = count + 1;
            let id = block.check(&chain, height, &head, true)?;
            let bytes = block.encode()?;
            work.extend(&block, id.clone(), &bytes)?;
            work.judge()?;
            publish(node, &format!("{height}.block"), &bytes)?;
            // The block is finalized, whatever becomes of this: the next command makes it anew.
            let _ = work.keep();
            Ok(lines::json!({"height":height,"head":id}).to_string())
        }
        ("vote", []) => {
            let mut block: Block = serde_json::from_slice(&given)?;
            let height = count + 1;
            let id = block.check(&chain, height, &head, false)?;
            judged(work, &block, &id)?;
            let (key, who) = validator(node, &chain)?;
            let name = format!("{height}.vote");
            if !node.join(&name).try_exists()? {
                publish(node, &name, id.as_bytes())?;
            } else {
                // Whoever wrote it may have been ended before it was on the disk.
                sync(&File::open(node.join(&name))?)?;
                sync(&File::open(node)?)?;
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
    if cfg!(test) && args.first().is_none_or(|a| a.starts_with("--")) {
        return ExitCode::SUCCESS;
    }
    let node = args.first().ok_or("no_command".into());
    match node.and_then(|node| run(Path::new(node), &args[1..], (&mut io::stdin().lock(), &mut io::stdout().lock()))) {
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
        lines::json!({"error":text,"argv":["wtn-chain", "NODE", "COMMAND"],"commands":CALLS,"ed25519":"archive_only","activation":false,"authority":[]})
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
