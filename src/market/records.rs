use base64::{Engine, engine::general_purpose::STANDARD};
use lines::records::{Pins, RecordDocument, Records};
use lines::{Signer, Value, json};
use serde::{Deserialize, Serialize};
use std::io::Read;

const VERSION: &str = "wtn.records.1";
const LIMIT: u64 = 512 << 10;

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Trust {
    domain: String,
    // A null name denotes only the bank. Named signers cannot enroll themselves.
    keys: Vec<(Option<String>, String)>,
    stream: String,
    suite: String,
    version: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum Subject {
    Demand { author: String, need: String },
    Identity { author: String, statement: String },
    PaidClaim { amount: u64, claim: String, content_sha256: String, maker: String, payer: String },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    archive_sha256: String,
    subject: Subject,
    tip: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    trust: Trust,
    scope: Scope,
    archive: String,
    records: Vec<(String, String)>,
}

fn hash(s: &str) -> Result<[u8; 32]> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err("record_pin");
    }
    let mut bytes = [0; 32];
    for (at, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * at..2 * at + 2], 16).map_err(|_| "record_pin")?;
    }
    if bytes == [0; 32] {
        return Err("record_pin");
    }
    Ok(bytes)
}

fn pinned(value: &impl Serialize, expected: &str) -> bool {
    serde_json::to_vec(value).is_ok_and(|bytes| deals::hash(&bytes) == expected)
}

impl Packet {
    fn replay<D: RecordDocument>(&self) -> Result<D> {
        let trust = &self.trust;
        if trust.version != VERSION || trust.domain != D::DOMAIN || trust.suite != Records::<D>::SUITE {
            return Err("record_policy");
        }
        let keys = trust
            .keys
            .iter()
            .map(|(name, key)| {
                let role = name.as_deref().map_or(Signer::Admin, Signer::Name);
                if role == Signer::Admin && D::DOMAIN != deals::Ledger::DOMAIN {
                    return Err("record_role");
                }
                Ok((role, STANDARD.decode(key).map_err(|_| "record_key")?))
            })
            .collect::<Result<Vec<_>>>()?;
        let roles: Vec<_> = keys.iter().map(|(role, key)| (*role, key.as_slice())).collect();
        let pins = Pins { stream: hash(&trust.stream)?, archive: hash(&self.scope.archive_sha256)?, keys: &roles };
        let mut records = Records::<D>::new(pins, &self.archive).map_err(|_| "record_input")?;
        for (line, signature) in &self.records {
            let signature = STANDARD.decode(signature).map_err(|_| "record_signature")?;
            records = records.verify(line, &signature).map_err(|_| "record_verify")?;
        }
        records.finish(hash(&self.scope.tip)?).map_err(|_| "record_tip")
    }

    // Only an author of a new, still active statement can satisfy this check.
    fn author(&self, id: &str, author: &str, need: bool) -> Result<()> {
        let document: needs::Document = self.replay()?;
        let valid = document.get(id, |statement, at| {
            at >= self.archive.len() as u64
                && !statement.retracted
                && statement.by == author
                && (!need || statement.kind == "need")
        });
        if valid != Some(true) {
            return Err("record_author");
        }
        Ok(())
    }

    fn paid(&self, id: &str, payer: &str, maker: &str, amount: u64, content: &str) -> Result<()> {
        let ledger: deals::Ledger = self.replay()?;
        let job = ledger.find(id).ok_or("record_claim")?;
        if payer == maker
            || &*job.payer != payer
            || &*job.by != maker
            || job.amount != amount
            || job.phase != deals::Phase::Paid
            || job.is_doubted
            || job.paid_free != 0
            || !job.disputed_by.is_empty()
            || !job.judged_by.is_empty()
            || amount <= deals::fee(amount)
        {
            return Err("record_claim");
        }
        // Both parties must have signed this order after cutover. An inherited
        // delivery offset or a different order with the same content is insufficient.
        let mut offered = false;
        let mut at = self.archive.len() as u64;
        for (line, _) in &self.records {
            let mut fields = [""; 8];
            let words = lines::events::words_in(&deals::EVENTS, line, &mut fields).map_err(|_| "record_claim")?;
            match words.as_ref() {
                ["offer", order, who, ..] if *order == id && *who == payer => offered = true,
                ["claim" | "prove", order, who, _]
                    if offered && *order == id && *who == maker && job.content == Some(at) =>
                {
                    let bytes = ledger.original_bytes(id).map_err(|_| "record_claim")?;
                    if !bytes.is_empty() && deals::hash(&bytes) == content {
                        return Ok(());
                    }
                }
                _ => {}
            }
            at += line.len() as u64 + 1;
        }
        Err("record_claim")
    }
}

fn parse(input: impl Read, trust: &str, scope: &str) -> Result<Packet> {
    hash(trust)?;
    hash(scope)?;
    let mut raw = Vec::new();
    input.take(LIMIT + 1).read_to_end(&mut raw).map_err(|_| "record_input")?;
    if raw.is_empty() || raw.len() > LIMIT as usize {
        return Err("record_extent");
    }
    let packet: Packet = serde_json::from_slice(&raw).map_err(|_| "record_format")?;
    if !pinned(&packet.trust, trust) || !pinned(&packet.scope, scope) {
        return Err("record_pin");
    }
    Ok(packet)
}

fn verify(packet: &Packet, trust: &str, scope: &str) -> Result<Value> {
    let checked = match &packet.scope.subject {
        Subject::Demand { author, need } => {
            packet.author(need, author, true)?;
            "need_statement"
        }
        Subject::Identity { author, statement } => {
            packet.author(statement, author, false)?;
            "statement_author"
        }
        Subject::PaidClaim { amount, claim, content_sha256, maker, payer } => {
            packet.paid(claim, payer, maker, *amount, content_sha256)?;
            "paid_claim"
        }
    };
    Ok(json!({"version":VERSION,"suite":packet.trust.suite,"domain":packet.trust.domain,
        "trust_sha256":trust,"scope_sha256":scope,"archive_sha256":packet.scope.archive_sha256,"tip":packet.scope.tip,
        "checked":checked,"verified_records":packet.records.len(),"verified":true,
        "evidence":"pinned_records_only","identity_attributed":false,"independent_buyers_verified":false,
        "external_settlement_verified":false,"reward_authorized":false,
        "writes":false,"activation":false,"payment_authorized":false,"authority":[]}))
}

pub fn check(mut args: impl Iterator<Item = String>, input: impl Read) -> Result<Value> {
    match (args.next(), args.next(), args.next()) {
        (Some(trust), Some(scope), None) => verify(&parse(input, &trust, &scope)?, &trust, &scope),
        _ => Err("record_pins"),
    }
}

pub fn detached(input: impl Read, trust: &str, scope: &str, archive: &[String; 2]) -> Result<(Value, Option<String>)> {
    let mut packet = parse(input, trust, scope)?;
    if !packet.archive.is_empty() {
        return Err("record_embedded_archive");
    }
    let paid = matches!(packet.scope.subject, Subject::PaidClaim { .. });
    let prefix = &archive[usize::from(paid)];
    if prefix.is_empty() || deals::hash(prefix.as_bytes()) != packet.scope.archive_sha256 {
        return Err("record_archive");
    }
    packet.archive.clone_from(prefix);
    let checked = verify(&packet, trust, scope)?;
    let event = if !paid && packet.records.len() == 1 {
        let (mut statement, _) = packet.records.pop().ok_or("record_extent")?;
        statement.push('\n');
        Some(statement)
    } else {
        None
    };
    Ok((checked, event))
}
