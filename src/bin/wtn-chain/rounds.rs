//! The rounds of a height, by the rules of `Follows` in spec/lean/Chain.lean. A validator prepares the block of a round's
//! proposer. More than two thirds of these signatures are a certificate, and who has one may vote for the block. What a
//! validator has signed at a height, and the certificates that it has seen, are in NODE/HEIGHT.rounds: each is there
//! before what follows from it is signed, and what may be signed next is read from there alone.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signer, SigningKey};
use lines::{Value, json};
use serde::{Deserialize, Serialize};

use crate::light::Evidence;
use crate::work::{Work, remove};
use crate::{
    Block, Certificate, Chain, Genesis, Result, Rounded, V3, Votes, block_at, bounded, digest, encode, judged, number,
    proposed, publish, sync, validator,
};

/// What is signed for a block that more than two thirds have prepared in this round.
pub fn vote(chain: &Chain, height: u64, round: u32, block: &str) -> Result<String> {
    digest(V3, ("vote", &chain.id, height, round, block))
}

/// What is signed for the block of this round's proposer. `since`: the earlier round in which so many prepared it.
pub fn prepare(chain: &Chain, height: u64, round: u32, block: &str, since: Option<u32>) -> Result<String> {
    digest(V3, ("prepare", &chain.id, height, round, block, since))
}

/// Whether somebody left the block for which they voted: this must never be so of two signatures, whichever came first.
pub fn left((voted, x): (u32, &str), (prepared, y, since): (u32, &str, Option<u32>)) -> bool {
    voted < prepared && x != y && since.is_none_or(|since| since < voted)
}

/// More than two thirds prepared this block in this round, and all of them said the same of an earlier one.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub round: u32,
    pub block: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u32>,
    pub votes: Votes,
}

impl Ready {
    fn check(&self, chain: &Chain, height: u64) -> Result<()> {
        chain.genesis.check_votes(&self.votes, &prepare(chain, height, self.round, &self.block, self.since)?)?;
        if !chain.genesis.is_enough(&self.votes) {
            return Err("two_thirds_missing".into());
        }
        if self.since.is_some_and(|since| since >= self.round) {
            return Err("since_a_later_round".into());
        }
        Ok(())
    }
}

/// What goes from one validator to the next: a block in a round, and who signed what for it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sheet {
    pub round: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u32>,
    /// That of the round which `since` names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<Ready>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepares: Votes,
    pub block: Block,
}

impl Sheet {
    fn read(given: &[u8]) -> Result<Self> {
        let mut sheet: Self = serde_json::from_slice(given)?;
        sheet.block.round = Some(sheet.round);
        Ok(sheet)
    }

    /// Everything that is there has to be right, also what isn't needed yet.
    fn check(&self, at: &At, finalizing: bool) -> Result<String> {
        let height = at.count + 1;
        let id = self.block.check(at.chain, height, at.head, finalizing)?;
        at.chain.genesis.check_votes(&self.prepares, &prepare(at.chain, height, self.round, &id, self.since)?)?;
        if self.since.is_some_and(|since| since >= self.round) {
            return Err("since_a_later_round".into());
        }
        if let Some(proof) = &self.proof {
            if self.since != Some(proof.round) || proof.block != id {
                return Err("other_certificate".into());
            }
            proof.check(at.chain, height)?;
        }
        Ok(id)
    }

    /// Its certificate, once it was checked and if enough have prepared.
    fn ready(&self, chain: &Chain, id: &str) -> Option<Ready> {
        let votes = || self.prepares.clone();
        let is_enough = chain.genesis.is_enough(&self.prepares);
        is_enough.then(|| Ready { round: self.round, block: id.into(), since: self.since, votes: votes() })
    }

    fn encode(&self) -> Result<String> {
        Ok(String::from_utf8(encode(self)?)?)
    }
}

/// The files of one height: all that this node has signed there, and the certificates that it has seen.
pub struct Bound {
    folder: PathBuf,
    pub round: u32,
    pub prepared: BTreeMap<u32, (String, Option<u32>)>,
    pub voted: BTreeMap<u32, String>,
    pub ready: BTreeMap<u32, Ready>,
}

impl Bound {
    pub fn read(node: &Path, chain: &Chain, height: u64) -> Result<Self> {
        Self::read_files(node.join(format!("{height}.rounds")), chain, height).map_err(|_| "damaged_rounds".into())
    }

    fn read_files(folder: PathBuf, chain: &Chain, height: u64) -> Result<Self> {
        let (prepared, voted, ready) = Default::default();
        let mut all = Self { folder, round: 0, prepared, voted, ready };
        match fs::symlink_metadata(&all.folder) {
            Err(why) if why.kind() == ErrorKind::NotFound => return Ok(all),
            Ok(about) if about.is_dir() => {}
            _ => return Err("other_folder".into()),
        }
        for file in fs::read_dir(&all.folder)? {
            let file = file?;
            let name = file.file_name().into_string().map_err(|_| "other_name")?;
            let Some((round, kind)) = name.split_once('.') else { continue };
            if round.is_empty() || !matches!(kind, "round" | "prepared" | "voted" | "ready") {
                continue;
            }
            let round = round_of(round)?;
            let data = bounded(File::open(file.path())?)?;
            all.round = all.round.max(round);
            match kind {
                "prepared" => {
                    let (signed, block, since): (String, String, _) = serde_json::from_slice(&data)?;
                    if signed != prepare(chain, height, round, &block, since)? {
                        return Err("other_signature".into());
                    }
                    all.prepared.insert(round, (block, since));
                }
                "voted" => {
                    let (signed, block): (String, String) = serde_json::from_slice(&data)?;
                    if signed != vote(chain, height, round, &block)? {
                        return Err("other_signature".into());
                    }
                    all.voted.insert(round, block);
                }
                "ready" => {
                    let ready: Ready = serde_json::from_slice(&data)?;
                    ready.check(chain, height)?;
                    if ready.round != round {
                        return Err("other_round".into());
                    }
                    all.ready.insert(round, ready);
                }
                _ => {}
            }
        }
        // Nothing was signed without its certificate, so none of them is gone.
        let named = all.prepared.values().filter_map(|(block, since)| Some((since.as_ref()?, block)));
        if !named.chain(&all.voted).all(|(round, block)| all.is_ready(*round, block)) {
            return Err("missing_certificate".into());
        }
        Ok(all)
    }

    fn is_ready(&self, round: u32, block: &str) -> bool {
        self.ready.get(&round).is_some_and(|ready| ready.block == block)
    }

    /// `once`, `since` and `bound` of the proof.
    pub fn may_prepare(&self, round: u32, block: &str, since: Option<u32>) -> Result<()> {
        if self.prepared.get(&round).is_some_and(|(x, s)| (x.as_str(), *s) != (block, since)) {
            return Err("prepared_another_block".into());
        }
        if since.is_some_and(|since| since >= round || !self.is_ready(since, block)) {
            return Err("no_certificate".into());
        }
        if self.voted.iter().any(|(r, x)| left((*r, x), (round, block, since))) {
            return Err("voted_for_another_block".into());
        }
        Ok(())
    }

    /// `seen` of the proof, and `bound` too: a vote that comes late counts for the rounds after its own.
    pub fn may_vote(&self, round: u32, block: &str) -> Result<()> {
        if !self.is_ready(round, block) {
            return Err("no_certificate".into());
        }
        if self.prepared.iter().any(|(q, (y, since))| left((round, block), (*q, y, *since))) {
            return Err("prepared_another_block_since".into());
        }
        Ok(())
    }

    /// Puts it on the disk, if it isn't there. Whoever wrote it before may have been ended before it was.
    fn keep(&self, name: &str, data: &[u8]) -> Result<()> {
        if self.folder.join(name).try_exists()? {
            sync(&File::open(self.folder.join(name))?)?;
            return sync(&File::open(&self.folder)?);
        }
        if fs::read_dir(&self.folder).map_or(true, |mut files| files.next().is_none()) {
            mark!();
            fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.folder)?;
            mark!();
            sync(&File::open(self.folder.parent().ok_or("bad_path")?)?)?;
        }
        publish(&self.folder, name, data)
    }

    fn keep_ready(&self, round: u32) -> Result<()> {
        self.keep(&format!("{round}.ready"), &encode(self.ready.get(&round).ok_or("no_certificate")?)?)
    }

    fn keep_block(&self, id: &str, block: &Block) -> Result<()> {
        self.keep(&format!("{id}.proposed"), &encode(&Block { votes: vec![], ..block.clone() })?)
    }

    fn block(&self, id: &str) -> Result<Block> {
        let file = File::open(self.folder.join(format!("{id}.proposed"))).map_err(|_| "missing_data")?;
        let block: Block = serde_json::from_slice(&bounded(file)?).map_err(|_| "damaged_rounds")?;
        let block = Block { round: Some(self.round), ..block };
        if block.certificate()?.id()? == id { Ok(block) } else { Err("damaged_rounds".into()) }
    }

    /// The first certificate of a round stays. Another block with one needs more than a third who prepared both.
    fn take_in(&mut self, ready: &Ready, block: &Block) -> Result<()> {
        if let Some(there) = self.ready.get(&ready.round) {
            return if there.block == ready.block { Ok(()) } else { Err("other_certificate".into()) };
        }
        self.keep_block(&ready.block, block)?;
        self.ready.insert(ready.round, ready.clone());
        self.keep_ready(ready.round)
    }

    fn sign_prepare(&self, at: &At, block: &str, since: Option<u32>, key: &SigningKey) -> Result<String> {
        let round = self.round;
        self.may_prepare(round, block, since)?;
        since.map_or(Ok(()), |since| self.keep_ready(since))?;
        let signed = prepare(at.chain, at.count + 1, round, block, since)?;
        self.keep(&format!("{round}.prepared"), &encode(&(&signed, block, since))?)?;
        Ok(lines::to_hex(&key.sign(signed.as_bytes()).to_bytes()))
    }

    fn sign_vote(&self, at: &At, round: u32, block: &str, key: &SigningKey) -> Result<String> {
        self.may_vote(round, block)?;
        self.keep_ready(round)?;
        let signed = vote(at.chain, at.count + 1, round, block)?;
        self.keep(&format!("{round}.voted"), &encode(&(&signed, block))?)?;
        Ok(lines::to_hex(&key.sign(signed.as_bytes()).to_bytes()))
    }
}

fn round_of(word: &str) -> Result<u32> {
    Ok(word.parse().ok().filter(|round: &u32| round.to_string() == word).ok_or("no_round")?)
}

fn add(votes: &mut Votes, who: &str, signature: String) {
    if !votes.iter().any(|(voter, _)| voter == who) {
        votes.push((who.into(), signature));
    }
}

/// A node, and the last block that is finalized there.
pub struct At<'a> {
    pub node: &'a Path,
    pub chain: &'a Chain,
    pub count: u64,
    pub head: &'a str,
}

impl At<'_> {
    fn bound(&self) -> Result<Bound> {
        Bound::read(self.node, self.chain, self.count + 1)
    }

    /// Whose block it is. Only progress depends on it.
    fn proposer(&self, round: u32) -> &str {
        let validators = &self.chain.genesis.validators;
        let n = validators.len() as u64;
        let nth = ((self.count + 1) % n + u64::from(round) % n) % n;
        validators.iter().nth(nth as usize).map_or("", String::as_str)
    }

    /// None: it is the same as without rounds.
    pub fn run(
        &self,
        call: (&str, &[String]),
        given: &[u8],
        work: Option<&mut Work>,
        faults: &[Value],
    ) -> Result<Option<String>> {
        crate::require_archival_read(call.0)?;
        let said = match (call, work) {
            (("status", [] | [_]), _) if call.1.first().is_none_or(|head| head == self.head) => {
                self.status(&self.bound()?, faults)?
            }
            (("round", [] | [_]), _) => self.go_on(call.1.first())?,
            (("highest", []), _) => self.highest()?.encode()?,
            (("learn", []), _) => self.learn(&Sheet::read(given)?)?,
            (("trail", [height]), _) => serde_json::to_string(&self.trail(number(height)?)?)?,
            (("accuse", []), _) => self.accuse(given)?.to_string(),
            (("evidence", [height]), _) => self.evidence(number(height)?)?,
            (("propose", [market]), Some(work)) => self.propose(work, market)?,
            (("prepare", []), Some(work)) => self.prepare(work, Sheet::read(given)?)?,
            (("vote", []), Some(work)) => self.vote(work, Sheet::read(given)?)?,
            (("commit", []), Some(work)) => self.commit(work, &Sheet::read(given)?)?,
            _ => return Ok(None),
        };
        Ok(Some(said))
    }

    fn status(&self, bound: &Bound, faults: &[Value]) -> Result<String> {
        let (round, highest) = (bound.round, bound.ready.last_key_value().map(|(_, ready)| ready));
        let mut status = json!({"height":self.count,"head":self.head,"round":round,"proposer":self.proposer(round)});
        if let Some((block, since)) = bound.prepared.get(&round) {
            status["prepared"] = json!({"block":block,"since":since});
        }
        if let Some((round, block)) = bound.voted.last_key_value() {
            status["bound"] = json!({"round":round,"block":block});
        }
        if let Some(Ready { round, block, since, .. }) = highest {
            status["certificate"] = json!({"round":round,"block":block,"since":since});
        }
        if !faults.is_empty() {
            status["faults"] = faults.into();
            status["next"] = json!(["accuse", "evidence HEIGHT", "trail HEIGHT"]);
            return Ok(status.to_string());
        }
        let mut next = Vec::new();
        if let Ok((_, who)) = validator(self.node, self.chain) {
            let may_vote =
                |it: &&Ready| bound.may_vote(it.round, &it.block).is_ok() && !bound.voted.contains_key(&it.round);
            if highest.filter(may_vote).is_some() {
                next.push("vote");
            }
            if !bound.ready.contains_key(&round) && self.proposer(round) == who {
                next.push("propose MARKET");
            } else if !bound.ready.contains_key(&round) && !bound.prepared.contains_key(&round) {
                next.push("prepare");
            }
        }
        next.extend(["commit", "learn", "round"]);
        status["next"] = json!(next);
        Ok(status.to_string())
    }

    /// Only who calls says that a round is over. No message does.
    fn go_on(&self, to: Option<&String>) -> Result<String> {
        let mut bound = self.bound()?;
        let to = to.map_or_else(|| Ok(bound.round.checked_add(1).ok_or("no_round")?), |to| round_of(to))?;
        if to < bound.round {
            return Err("passed_round".into());
        }
        if to > bound.round {
            bound.keep(&format!("{to}.round"), b"")?;
            bound.round = to;
        }
        self.status(&bound, &[])
    }

    /// The last block that more than two thirds have prepared, for all who don't know of it.
    fn highest(&self) -> Result<Sheet> {
        let bound = self.bound()?;
        let (&round, ready) = bound.ready.last_key_value().ok_or("no_certificate")?;
        let Ready { block, since, votes, .. } = ready.clone();
        let proof = since.and_then(|since| bound.ready.get(&since)).filter(|proof| proof.block == block).cloned();
        Ok(Sheet { round, since, proof, prepares: votes, block: bound.block(&block)? })
    }

    fn learn(&self, sheet: &Sheet) -> Result<String> {
        let id = sheet.check(self, false)?;
        let ready = sheet.ready(self.chain, &id).ok_or("two_thirds_missing")?;
        let mut bound = self.bound()?;
        for ready in sheet.proof.iter().chain([&ready]) {
            bound.take_in(ready, &sheet.block)?;
        }
        bound.round = bound.round.max(sheet.round);
        self.status(&bound, &[])
    }

    fn propose(&self, work: &mut Work, market: &str) -> Result<String> {
        let (key, who) = validator(self.node, self.chain)?;
        let bound = self.bound()?;
        let round = bound.round;
        if self.proposer(round) != who {
            return Err("not_the_proposer".into());
        }
        let (block, id, since) = if let Some((id, since)) = bound.prepared.get(&round) {
            (bound.block(id)?, id.clone(), *since)
        } else if let Some((&since, ready)) = bound.ready.last_key_value() {
            if since == round {
                return Err("round_has_a_certificate".into());
            }
            let block = bound.block(&ready.block)?;
            judged(work, &block, &ready.block)?;
            (block, ready.block.clone(), Some(since))
        } else {
            let block = proposed(work, self.chain, market)?;
            let id = block.certificate()?.id()?;
            (block, id, None)
        };
        bound.keep_block(&id, &block)?;
        let signature = bound.sign_prepare(self, &id, since, &key)?;
        let proof = since.and_then(|since| bound.ready.get(&since)).cloned();
        Sheet { round, since, proof, prepares: vec![(who, signature)], block }.encode()
    }

    fn prepare(&self, work: &mut Work, mut sheet: Sheet) -> Result<String> {
        let id = sheet.check(self, false)?;
        let (key, who) = validator(self.node, self.chain)?;
        let mut bound = self.bound()?;
        if sheet.round != bound.round {
            return Err(if sheet.round < bound.round { "passed_round" } else { "later_round" }.into());
        }
        if !sheet.prepares.iter().any(|(who, _)| who == self.proposer(sheet.round)) {
            return Err("not_proposed".into());
        }
        judged(work, &sheet.block, &id)?;
        if let Some(proof) = &sheet.proof {
            bound.take_in(proof, &sheet.block)?;
        }
        let signature = bound.sign_prepare(self, &id, sheet.since, &key)?;
        add(&mut sheet.prepares, &who, signature);
        sheet.encode()
    }

    fn vote(&self, work: &mut Work, mut sheet: Sheet) -> Result<String> {
        let id = sheet.check(self, false)?;
        let (key, who) = validator(self.node, self.chain)?;
        let ready = sheet.ready(self.chain, &id).ok_or("two_thirds_missing")?;
        judged(work, &sheet.block, &id)?;
        let mut bound = self.bound()?;
        for ready in sheet.proof.iter().chain([&ready]) {
            bound.take_in(ready, &sheet.block)?;
        }
        let signature = bound.sign_vote(self, sheet.round, &id, &key)?;
        add(&mut sheet.block.votes, &who, signature);
        sheet.encode()
    }

    fn commit(&self, work: &mut Work, sheet: &Sheet) -> Result<String> {
        let height = sheet.block.height;
        if (1..=self.count).contains(&height) {
            let other = Trail::of(sheet, self.chain)?;
            let fork = Fork { genesis: self.chain.genesis.clone(), trails: [self.trail(height)?, other] };
            if fork.judge(&self.chain.id).is_ok() {
                self.keep_fork(fork)?;
                return Err("two_finalized_heads".into());
            }
        }
        let id = sheet.check(self, true)?;
        let bytes = sheet.block.encode()?;
        work.extend(&sheet.block, id.clone(), &bytes)?;
        work.judge()?;
        // Whatever this node has signed, the block is finalized: damaged files only stop it from signing.
        if let Ok(mut bound) = self.bound() {
            let ready = sheet.ready(self.chain, &id);
            for ready in sheet.proof.iter().chain(&ready) {
                if !bound.ready.contains_key(&ready.round) {
                    bound.take_in(ready, &sheet.block)?;
                }
            }
        }
        publish(self.node, &format!("{height}.block"), &bytes)?;
        // The next command makes it anew, and nobody needs the other proposals any more.
        let _ = work.keep();
        let files = fs::read_dir(self.node.join(format!("{height}.rounds"))).into_iter().flatten().flatten();
        let proposals =
            files.map(|file| file.path()).filter(|path| path.extension().is_some_and(|end| end == "proposed"));
        proposals.for_each(|path| _ = remove(&path));
        Ok(json!({"height":height,"head":id}).to_string())
    }

    fn trail(&self, height: u64) -> Result<Trail> {
        let block = block_at(self.node, self.chain, height, self.count)?;
        let prepared = Bound::read(self.node, self.chain, height)?.ready.into_values().collect();
        Ok(Trail {
            certificate: Rounded { round: block.round.ok_or("other_format")?, block: block.certificate()? },
            prepared,
        })
    }

    fn accuse(&self, given: &[u8]) -> Result<Value> {
        let fork = serde_json::from_slice(given).or_else(|_| -> Result<_> {
            let other: Trail = serde_json::from_slice(given)?;
            let own = self.trail(other.certificate.block.height)?;
            Ok(Fork { genesis: self.chain.genesis.clone(), trails: [own, other] })
        })?;
        self.keep_fork(fork)
    }

    fn fork(&self, height: u64) -> Result<Option<Fork>> {
        match File::open(self.node.join(format!("{height}.fault"))) {
            Ok(file) => Ok(Some(serde_json::from_slice(&bounded(file)?)?)),
            Err(why) if why.kind() == ErrorKind::NotFound => Ok(None),
            Err(why) => Err(why.into()),
        }
    }

    /// Keeps the first two heads of each height, and of them whatever names the most.
    fn keep_fork(&self, mut fork: Fork) -> Result<Value> {
        let mut said = fork.judge(&self.chain.id)?.0;
        let height = fork.trails[0].certificate.block.height;
        let kept = self.fork(height)?;
        let own = Bound::read(self.node, self.chain, height)?.ready.into_values();
        let of_kept = kept.iter().flat_map(|kept| kept.trails.iter().flat_map(|trail| trail.prepared.iter().cloned()));
        let [one, two] = &mut fork.trails;
        for ready in own.chain(of_kept) {
            let is_there = |it: &Ready| (it.round, &it.block, it.since) == (ready.round, &ready.block, ready.since);
            if !one.prepared.iter().chain(&two.prepared).any(is_there) {
                one.prepared.push(ready);
            }
        }
        said = fork.judge(&self.chain.id).map_or(said, |(said, _)| said);
        let name = format!("{height}.fault");
        let Some(kept) = kept else {
            publish(self.node, &name, &encode(&fork)?)?;
            return Ok(said);
        };
        let (before, _) = kept.judge(&self.chain.id).map_err(|_| "damaged_evidence")?;
        let count = |said: &Value| said["named"].as_array().map_or(0, Vec::len);
        let heads = |said: &Value| said["heads"].as_array().map(|heads| heads.iter().map(Value::to_string).collect());
        let is_same = heads(&before) == heads(&said) as Option<BTreeSet<_>>;
        if is_same && count(&said) > count(&before) {
            let new = format!("{name}.{}", std::process::id());
            remove(&self.node.join(&new))?;
            publish(self.node, &new, &encode(&fork)?)?;
            fs::rename(self.node.join(new), self.node.join(name))?;
            sync(&File::open(self.node)?)?;
        }
        Ok(said)
    }

    /// Against each who is named, two signatures, for `judge`.
    fn evidence(&self, height: u64) -> Result<String> {
        let fork = self.fork(height)?.ok_or("no_evidence")?;
        let (_, broke) = fork.judge(&self.chain.id).map_err(|_| "damaged_evidence")?;
        if broke.is_empty() {
            return Err("missing_certificate".into());
        }
        Ok(serde_json::to_string(&Accusation { genesis: fork.genesis, height, broke })?)
    }
}

/// A finalized block, and the certificates of its height that somebody has seen.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trail {
    pub certificate: Rounded<Certificate>,
    #[serde(default)]
    prepared: Vec<Ready>,
}

impl Trail {
    fn of(sheet: &Sheet, chain: &Chain) -> Result<Self> {
        let block = sheet.block.certificate()?;
        let ready = sheet.ready(chain, &block.id()?);
        let prepared = sheet.proof.iter().cloned().chain(ready).collect();
        Ok(Self { certificate: Rounded { round: sheet.round, block }, prepared })
    }
}

/// Two finalized blocks at one height.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fork {
    pub genesis: Genesis,
    pub trails: [Trail; 2],
}

impl Fork {
    /// `caught` of the proof: with the certificates that `since` leads to, more than a third are named.
    pub fn judge(&self, pin: &str) -> Result<(Value, Vec<(String, Broke)>)> {
        let chain = Chain::pinned(self.genesis.clone(), pin)?;
        let final_of = |trail: &Trail| -> Result<_> {
            let certificate = Certificate::from(trail.certificate.clone());
            let id = certificate.check(&chain)?;
            Ok((trail.certificate.round, id, certificate))
        };
        let mut finals = [final_of(&self.trails[0])?, final_of(&self.trails[1])?];
        let height = finals[0].2.height;
        if height != finals[1].2.height {
            return Err("other_height".into());
        }
        if finals[0].1 == finals[1].1 {
            return Err("same_head".into());
        }
        let heads = [&finals[0].1, &finals[1].1].map(|id| json!(id));
        let prepared: Vec<_> = self.trails.iter().flat_map(|trail| &trail.prepared).collect();
        prepared.iter().try_for_each(|ready| ready.check(&chain, height))?;
        let votes: Vec<_> = finals.iter().map(|(round, id, it)| (*round, id.as_str(), &it.votes)).collect();
        let prepares: Vec<_> = prepared.iter().map(|it| ((it.round, it.block.as_str(), it.since), &it.votes)).collect();
        let broke = find(&votes, &prepares);
        let named: Vec<_> = broke.iter().map(|(who, _)| who).collect();
        let mut said = json!({"height":height,"heads":heads,"named":named});
        finals.sort_by_key(|(round, ..)| *round);
        let [(r, x, _), (q, y, _)] = &finals;
        if let Some((round, block)) = missing((*r, x), (*q, y), &prepared) {
            said["missing"] = json!({"round":round,"block":block});
        }
        Ok((said, broke))
    }
}

/// The way of the proof of `caught`, from the later block down: the first certificate on it that isn't here.
fn missing<'a>(x: (u32, &'a str), y: (u32, &'a str), prepared: &[&Ready]) -> Option<(u32, &'a str)> {
    let find = |(round, block): (u32, &str)| prepared.iter().find(|it| it.round == round && it.block == block);
    let mut at = y;
    loop {
        let Some(ready) = find(at) else { return Some(at) };
        if at.0 == x.0 {
            return find(x).is_none().then_some(x);
        }
        match ready.since {
            Some(since) if since >= x.0 => at.0 = since,
            _ => return None,
        }
    }
}

/// Two signatures of one validator that nobody has who follows the rules: `Broke` of the proof.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
pub enum Broke {
    Twice(Prepared, Prepared),
    Left(Voted, Prepared),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepared {
    pub round: u32,
    pub block: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u32>,
    pub signature: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Voted {
    pub round: u32,
    pub block: String,
    pub signature: String,
}

impl Broke {
    fn is_so(&self) -> bool {
        match self {
            Self::Twice(one, two) => one.round == two.round && one.block != two.block,
            Self::Left(voted, it) => left((voted.round, &voted.block), (it.round, &it.block, it.since)),
        }
    }

    /// What was signed, and the signatures.
    fn signed(&self, chain: &Chain, height: u64) -> Result<[(String, &str); 2]> {
        let of = |it: &Prepared| prepare(chain, height, it.round, &it.block, it.since);
        Ok(match self {
            Self::Twice(one, two) => [(of(one)?, &one.signature), (of(two)?, &two.signature)],
            Self::Left(it, two) => {
                [(vote(chain, height, it.round, &it.block)?, &it.signature), (of(two)?, &two.signature)]
            }
        })
    }
}

type Said<'a, T> = (T, &'a Votes);

/// Against each validator the first two of these signatures that show something. All of them were checked.
pub fn find(votes: &[(u32, &str, &Votes)], prepares: &[Said<(u32, &str, Option<u32>)>]) -> Vec<(String, Broke)> {
    let mut of = BTreeMap::<&str, (Vec<Voted>, Vec<Prepared>)>::new();
    for (round, block, votes) in votes {
        for (who, signature) in *votes {
            let voted = Voted { round: *round, block: block.to_string(), signature: signature.clone() };
            of.entry(who).or_default().0.push(voted);
        }
    }
    for ((round, block, since), votes) in prepares {
        for (who, signature) in *votes {
            let (block, signature) = (block.to_string(), signature.clone());
            of.entry(who).or_default().1.push(Prepared { round: *round, block, since: *since, signature });
        }
    }
    let broke = |(who, (votes, mut prepares)): (&str, (Vec<Voted>, Vec<Prepared>))| {
        prepares.sort_by_key(|it| it.round);
        // Two blocks of one round are somewhere beside each other.
        let twice = prepares.windows(2).map(|two| Broke::Twice(two[0].clone(), two[1].clone()));
        let left = votes.iter().flat_map(|it| prepares.iter().map(|two| Broke::Left(it.clone(), two.clone())));
        Some((who.to_string(), twice.chain(left).find(Broke::is_so)?))
    };
    of.into_iter().filter_map(broke).collect()
}

/// For anybody who has the digest of the genesis.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accusation {
    pub genesis: Genesis,
    pub height: u64,
    pub broke: Vec<(String, Broke)>,
}

impl Accusation {
    pub fn judge(&self, pin: &str) -> Result<Value> {
        let chain = Chain::pinned(self.genesis.clone(), pin)?;
        if !chain.has_rounds() {
            return Err("other_format".into());
        }
        let mut named = BTreeMap::new();
        for (who, broke) in &self.broke {
            for (signed, signature) in broke.signed(&chain, self.height)? {
                chain.genesis.check_votes(&vec![(who.clone(), signature.into())], &signed)?;
            }
            if !broke.is_so() {
                return Err("no_fault".into());
            }
            named.insert(who, if matches!(broke, Broke::Twice(..)) { "twice" } else { "left" });
        }
        if named.is_empty() {
            return Err("no_evidence".into());
        }
        Ok(json!({"height":self.height,"named":named}))
    }
}

/// Evidence of either form, and if it has none of them, why it isn't the one without rounds.
pub fn judge(given: &[u8], pin: &str) -> Result<Value> {
    match serde_json::from_slice::<Evidence>(given) {
        Ok(evidence) => evidence.judge(pin),
        Err(why) => serde_json::from_slice::<Accusation>(given).map_err(|_| why)?.judge(pin),
    }
}
