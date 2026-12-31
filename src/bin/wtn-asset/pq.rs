use super::{CHAIN, GENESIS, POLICY, Read, Result, Sha256, Value, json};
use aws_lc_rs::signature::{ML_DSA_65, UnparsedPublicKey};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::BTreeSet;

#[cfg(test)]
#[path = "pq/tests.rs"]
mod tests;

const DOMAIN: &str = "wtn.native.ml-dsa-65.1";
const ALGORITHM: &str = "ML-DSA-65";
const KEY: usize = 1952;
const SIGNATURE: usize = 3309;
const LIMIT: u64 = 512 << 10;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Purpose {
    Prepare,
    Vote,
    Transfer,
    Credit,
    Receipt,
    Checkpoint,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Trust {
    version: String,
    algorithm: String,
    chain: String,
    genesis: String,
    policy: String,
    purpose: Purpose,
    start: u64,
    end: u64,
    threshold: usize,
    keys: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    purpose: Purpose,
    height: u64,
    parent: String,
    subject_sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    trust: Trust,
    scope: Scope,
    signatures: Vec<(usize, String)>,
}

fn digest(bytes: &[u8]) -> String {
    lines::to_hex(&Sha256::digest(bytes))
}

fn hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|x| x.is_ascii_hexdigit() && !x.is_ascii_uppercase()) && s.bytes().any(|x| x != b'0')
}

fn decode(s: &str, size: usize) -> Result<Vec<u8>> {
    if s.len() != size.div_ceil(3) * 4 {
        return Err("pq_size");
    }
    STANDARD.decode(s).ok().filter(|v| v.len() == size).ok_or("pq_encoding")
}

fn canonical(item: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(item).map_err(|_| "pq_format")
}

fn message(pin: &str, scope: &Scope) -> Result<Vec<u8>> {
    canonical(&(DOMAIN, CHAIN, GENESIS, POLICY, pin, scope))
}

fn verify(input: impl Read, pin: &str, expected: &str) -> Result<Value> {
    if !hash(pin) || !hash(expected) {
        return Err("pq_pins");
    }
    let mut raw = Vec::new();
    input.take(LIMIT + 1).read_to_end(&mut raw).map_err(|_| "pq_input")?;
    if raw.len() > LIMIT as usize {
        return Err("pq_extent");
    }
    let Packet { trust, scope, signatures } = serde_json::from_slice(&raw).map_err(|_| "pq_format")?;
    if trust.version != DOMAIN || trust.algorithm != ALGORITHM {
        return Err("pq_algorithm");
    }
    if trust.chain != CHAIN || trust.genesis != GENESIS || trust.policy != POLICY || digest(&canonical(&trust)?) != pin
    {
        return Err("pq_trust");
    }
    if scope.purpose != trust.purpose
        || !hash(&scope.parent)
        || (scope.height == 2 && scope.parent != super::HEAD)
        || !hash(&scope.subject_sha256)
        || trust.start < 2
        || !(trust.start..=trust.end).contains(&scope.height)
        || digest(&canonical(&scope)?) != expected
    {
        return Err("pq_scope");
    }
    let count = trust.keys.len();
    if !(1..=64).contains(&count)
        || !(1..=count).contains(&trust.threshold)
        || !(trust.threshold..=count).contains(&signatures.len())
        || (matches!(scope.purpose, Purpose::Vote | Purpose::Prepare)
            && (count < 3 || 3 * trust.threshold <= 2 * count))
    {
        return Err("pq_quorum");
    }
    let mut seen = BTreeSet::new();
    let mut keys = Vec::with_capacity(count);
    for k in &trust.keys {
        let key = decode(k, KEY)?;
        if !seen.insert(k) || key.iter().all(|&x| x == 0) {
            return Err("pq_key");
        }
        keys.push(key);
    }
    let data = message(pin, &scope)?;
    let mut used = 0u64;
    for (i, text) in signatures {
        let key = keys.get(i).ok_or("pq_signer")?;
        let bit = 1u64 << i;
        if used & bit != 0 {
            return Err("pq_duplicate");
        }
        let signature = decode(&text, SIGNATURE)?;
        UnparsedPublicKey::new(&ML_DSA_65, key).verify(&data, &signature).map_err(|_| "pq_signature")?;
        used |= bit;
    }
    Ok(json!({"id":DOMAIN,"algorithm":ALGORITHM,"trust_sha256":pin,"scope_sha256":expected,
        "purpose":scope.purpose,"height":scope.height,"verified_signatures":used.count_ones(),
        "basis":"caller_pinned_offline","activation":false,"current":null,
        "independent_control":null,"settlement":null,"authority":[],"retry":false}))
}

pub(super) fn check(input: impl Read, pin: &str, expected: &str) -> Result<String> {
    verify(input, pin, expected).map(|v| v.to_string())
}

pub(super) fn profile() -> Value {
    json!({
        "id":DOMAIN,"algorithm":ALGORITHM,"standard":"FIPS 204","chain":CHAIN,"genesis":GENESIS,"policy":POLICY,
        "activation":false,"accepted_live_suites":[],"legacy":"Ed25519_historical_read_only",
        "required":["independent_trust_pin","independent_scope_pin","issuer_activation","key_rotation","fresh_checkpoint"],
        "offline":["wtn-asset","pq-check","TRUST_SHA256","SCOPE_SHA256"],
        "input":{"trust":["version","algorithm","chain","genesis","policy","purpose","start","end","threshold","keys"],
          "scope":["purpose","height","parent","subject_sha256"],"signatures":[["key_index","base64"]]},
        "purposes":["prepare","vote","transfer","credit","receipt","checkpoint"],
        "encoding":"ordered compact UTF-8 JSON objects, SHA-256 lowercase hex, padded standard base64, zero-based key index",
        "message":[DOMAIN,CHAIN,GENESIS,POLICY,"TRUST_SHA256","scope_object"],
        "limit_B":LIMIT,"public_key_B":KEY,"signature_B":SIGNATURE,"authority":[],"retry":false
    })
}
