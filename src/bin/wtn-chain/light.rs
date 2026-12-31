//! For who doesn't have the history: a certificate that is checked without the events, a start from a finalized state,
//! the steps from there on, and two certificates that show a fault. All of it may come from anybody.

use std::io::{BufRead, Read};

use base64::{Engine, prelude::BASE64_STANDARD};
use deals::{Checkpoint, Code, Key, LINE_BYTES, Refusal, Step, WITNESS_BYTES};
use lines::{Value, json};
use serde::{Deserialize, Serialize};
use sha2::digest::common::hazmat::SerializableState;
use sha2::{Digest, Sha256};

use crate::{Block, Certificate, Chain, Error, Genesis, LIMIT, Result, Rounded, State, Written, fault};

/// A genesis with 64 validators, their votes and a checkpoint take less than a third.
pub const START: u64 = 1 << 16;
/// A step in base64, with its name.
const STEP: u64 = WITNESS_BYTES as u64 / 3 * 4 + 4096;

pub fn refused(refusal: &Refusal) -> Error {
    let code = match refusal.code {
        Code::Rule => "broken_rule",
        Code::Signature => "invalid_signature",
        Code::NotCovered => "not_covered",
        Code::Unfinished => "unfinished",
        Code::OtherState => "witness_of_other_state",
        Code::Missing => "missing_witness",
        Code::Malformed => "malformed",
        Code::TooLarge => "too_large",
        Code::Collision => "collision",
        Code::Unbalanced => "unbalanced",
    };
    json!({"error":code,"because":refusal.why}).to_string().into()
}

type Shown<'a> = (&'a str, &'a str, String);

/// What kind of step, whom it is about, and its witness. A line is in the block.
pub fn shown<'a>(step: &'a Step, witness: &[u8]) -> Shown<'a> {
    let (kind, name) = match step {
        Step::Line(_) => ("line", ""),
        Step::Settle(id) => ("settle", id.as_str()),
        Step::Assign(id) => ("assign", id.as_str()),
        Step::Expire(Key::Order(id)) => ("order", id.as_str()),
        Step::Expire(Key::Person(who)) => ("person", who.as_str()),
        // Nothing else holds free tokens.
        Step::Expire(_) => ("", ""),
    };
    (kind, name, BASE64_STANDARD.encode(witness))
}

fn decoded(text: &str) -> Result<Vec<u8>> {
    BASE64_STANDARD.decode(text).map_err(|_| "malformed".into())
}

fn next<T: for<'a> Deserialize<'a>>(input: &mut impl BufRead, limit: u64) -> Result<Option<T>> {
    Ok(line(input, limit)?.map(|line| serde_json::from_slice(&line)).transpose()?)
}

pub(super) fn line(input: &mut impl BufRead, limit: u64) -> Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    input.by_ref().take(limit + 1).read_until(b'\n', &mut line)?;
    if line.len() as u64 > limit {
        return Err("too_large".into());
    }
    Ok(Some(line).filter(|line| !line.is_empty()))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start<C = Certificate> {
    genesis: Genesis,
    certificate: C,
    /// `deals::Checkpoint` after the block, in base64.
    checkpoint: String,
    /// The state of SHA-256 after the text of needs, in base64: so the hash after the next lines can be compared too.
    needs: String,
}

impl Start {
    /// Of either form, and if it has none of them, why it isn't the one without rounds.
    fn read(line: &[u8]) -> Result<Self> {
        serde_json::from_slice(line).or_else(|why| {
            let Ok(start) = serde_json::from_slice::<Start<Rounded<Certificate>>>(line) else { return Err(why.into()) };
            let Start { genesis, certificate, checkpoint, needs } = start;
            Ok(Start { genesis, certificate: certificate.into(), checkpoint, needs })
        })
    }
}

impl<'a> Start<Written<&'a Certificate>> {
    pub fn new(chain: &Chain, certificate: &'a Certificate, checkpoint: &Checkpoint, needs: &Sha256) -> Self {
        let (checkpoint, needs) = (checkpoint.bytes(), needs.serialize());
        let [checkpoint, needs] = [&checkpoint[..], &needs[..]].map(|bytes| BASE64_STANDARD.encode(bytes));
        Self { genesis: chain.genesis.clone(), certificate: certificate.written(), checkpoint, needs }
    }
}

/// Where a reader is: everything that is needed to check the next block.
struct Reader {
    chain: Chain,
    certificate: Certificate,
    head: String,
    at: Checkpoint,
    needs: Sha256,
}

impl Reader {
    fn new(start: Start, pin: &str) -> Result<Self> {
        let chain = Chain::pinned(start.genesis, pin)?;
        let head = start.certificate.check(&chain)?;
        let at = Checkpoint::read(&decoded(&start.checkpoint)?).map_err(|refusal| refused(&refusal))?;
        let needs = decoded(&start.needs)?;
        let state = needs[..].try_into().map_err(|_| "malformed")?;
        let state = Sha256::deserialize(state).map_err(|_| "malformed")?;
        let reader = Self { chain, certificate: start.certificate, head, at, needs: state };
        let length = reader.state()?.needs.0;
        // How many blocks it has taken in, after its eight words. To finalize it with too many would panic.
        if needs[32..40] != (length / 64).to_le_bytes() {
            return Err("other_state".into());
        }
        reader.compare(length)?;
        Ok(reader)
    }

    fn state(&self) -> Result<&State> {
        Ok(self.certificate.state.as_ref().ok_or("other_format")?)
    }

    /// Whether the state here is the one that was signed. How long the text of needs is, is only added up.
    fn compare(&self, length: u64) -> Result<()> {
        if !self.at.is_finished() {
            return Err("unfinished".into());
        }
        let needs = (length, lines::to_hex(&self.needs.clone().finalize()));
        if *self.state()? != (State { genesis: self.chain.id.clone(), needs, deals: self.at.hash() }) {
            return Err("other_state".into());
        }
        if self.chain.genesis.fixed.as_ref().is_some_and(|fixed| fixed.issued != self.at.issued) {
            return Err("additional_issuance".into());
        }
        Ok(())
    }

    fn step(&mut self, line: &str, input: &mut impl BufRead) -> Result<bool> {
        let (kind, name, witness): (String, lines::Name, String) = next(input, STEP)?.ok_or("missing_witness")?;
        let step = match kind.as_str() {
            "line" => Step::Line(line.into()),
            "settle" => Step::Settle(name),
            "assign" => Step::Assign(name),
            "order" => Step::Expire(Key::Order(name)),
            "person" => Step::Expire(Key::Person(name)),
            _ => return Err("no_such_step".into()),
        };
        if witness.is_empty() {
            return Err("missing_witness".into());
        }
        self.at = self.at.check(&step, &decoded(&witness)?).map_err(|refusal| refused(&refusal))?;
        Ok(kind == "line")
    }

    fn block(&mut self, block: &Block, input: &mut impl BufRead) -> Result<()> {
        let height = self.certificate.height.checked_add(1).ok_or("too_large")?;
        self.head = block.check(&self.chain, height, &self.head, true)?;
        if block.events[1].lines().any(|line| line.len() > LINE_BYTES) {
            return Err("not_covered".into());
        }
        for line in block.events[1].split_inclusive('\n') {
            while !self.step(line.trim_end_matches('\n'), input)? {}
        }
        while !self.at.is_finished() {
            self.step("", input)?;
        }
        let length = self.state()?.needs.0.checked_add(block.events[0].len() as u64).ok_or("too_large")?;
        self.needs.update(&block.events[0]);
        self.certificate = block.certificate()?;
        self.compare(length)
    }
}

/// Reads what `start` said, and then what `next` said of any number of blocks. The answer has another start.
pub fn follow(pin: &str, mut input: &mut dyn BufRead) -> Result<Value> {
    let mut reader = Reader::new(Start::read(&line(&mut input, START)?.ok_or("missing_start")?)?, pin)?;
    let from = reader.certificate.height;
    let signed = reader.certificate.votes.len();
    while let Some(block) = line(&mut input, LIMIT + 1)? {
        let block = Block::read(&reader.chain, &block)?;
        let height = reader.certificate.height.saturating_add(1);
        reader.block(&block, &mut input).map_err(|error| -> Error {
            let mut fault = fault(&*error);
            fault["height"] = height.into();
            fault.to_string().into()
        })?;
    }
    let Reader { chain, certificate, head, at, needs } = reader;
    let (height, of) = (certificate.height, chain.genesis.validators.len());
    Ok(json!({"height":height,"head":head,"day":at.day,
        "trusted":{"through":from,"signed":signed,"of":of},"checked":height - from,
        "unknown":["held_back_data","two_thirds_colluding","today","needs"],
        "start":Start::new(&chain, &certificate, &at, &needs)}))
}

/// Two finalized heads at one height. Whoever has the digest of the genesis can check it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub genesis: Genesis,
    pub certificates: [Certificate; 2],
}

impl Evidence {
    /// The validators who signed both: more than a third of all.
    pub fn judge(&self, pin: &str) -> Result<Value> {
        let chain = Chain::pinned(self.genesis.clone(), pin)?;
        let [one, two] = &self.certificates;
        let heads = [one.check(&chain)?, two.check(&chain)?];
        if one.height != two.height {
            return Err("other_height".into());
        }
        if heads[0] == heads[1] {
            return Err("same_head".into());
        }
        let both: Vec<_> =
            one.votes.iter().map(|(who, _)| who).filter(|who| two.votes.iter().any(|(w, _)| w == *who)).collect();
        Ok(json!({"height":one.height,"heads":heads,"both":both}))
    }
}
