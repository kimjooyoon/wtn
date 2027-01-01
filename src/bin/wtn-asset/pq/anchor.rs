use super::{
    ALGORITHM, Engine, GENESIS, KEY, POLICY, Read, Result, SIGNATURE, STANDARD, Suite, Value, canonical, digest, json,
};
use crate::{HEAD, PINNED};

pub(super) struct Origin(pub(super) [String; 3]);

#[cfg(test)]
#[path = "anchor_tests.rs"]
mod tests;

fn bytes(input: &mut impl Read, (_, n, expected): (&str, usize, &str)) -> Result<Vec<u8>> {
    let mut bytes = vec![0; n];
    input.read_exact(&mut bytes).map_err(|_| "pq_genesis_extent")?;
    if digest(&bytes) != expected {
        return Err("pq_genesis_digest");
    }
    Ok(bytes)
}

fn part(input: &mut impl Read, entry: (&str, usize, &str)) -> Result<Value> {
    serde_json::from_slice(&bytes(input, entry)?).map_err(|_| "pq_genesis_format")
}

fn message() -> String {
    format!("WTN/mainnet/block/v1\n{GENESIS}\n{POLICY}\n1\n{GENESIS}\n{HEAD}\n-\n")
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != 2 * N || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut value = [0; N];
    for (pair, b) in s.as_bytes().as_chunks::<2>().0.iter().zip(&mut value) {
        *b = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(value)
}

fn fields(policy: &Value, seal: &Value, text: &str) -> Result<Origin> {
    let validators = policy["trust"]["validators"].as_array().ok_or("pq_genesis_validators")?;
    let signatures = seal["signatures"].as_array().ok_or("pq_genesis_seal")?;
    if seal["scheme"] != ALGORITHM || seal["message"] != text || signatures.len() != 3 || validators.len() != 3 {
        return Err("pq_genesis_scope");
    }
    let mut roster = [String::new(), String::new(), String::new()];
    for i in 0..3 {
        let key = validators[i]["ml_dsa_65"].as_str().and_then(unhex::<KEY>).ok_or("pq_genesis_key")?;
        let signature = signatures[i].as_str().and_then(unhex::<SIGNATURE>).ok_or("pq_genesis_signature")?;
        let encoded = STANDARD.encode(key);
        if roster[..i].contains(&encoded) || key.iter().all(|&b| b == 0) {
            return Err("pq_genesis_key");
        }
        Suite::Archive.verify(&key, text.as_bytes(), &signature).map_err(|_| "pq_genesis_signature")?;
        roster[i] = encoded;
    }
    Ok(Origin(roster))
}

pub(super) fn read(input: &mut impl Read) -> Result<Origin> {
    let policy = part(input, PINNED[1])?;
    let seal = part(input, PINNED[3])?;
    fields(&policy, &seal, &message())
}

pub(super) fn pinned(input: &mut impl Read) -> Result<Origin> {
    Ok(opening(input)?.origin)
}

pub(super) struct Archive {
    pub(super) origin: Origin,
    pub(super) genesis: Vec<u8>,
    pub(super) policy: Value,
    pub(super) block: Vec<u8>,
    pub(super) allocation: Value,
}

pub(super) fn opening(input: &mut impl Read) -> Result<Archive> {
    let genesis = bytes(input, PINNED[0])?;
    let policy = part(input, PINNED[1])?;
    let block = bytes(input, PINNED[2])?;
    let seal = part(input, PINNED[3])?;
    let allocation = part(input, PINNED[4])?;
    Ok(Archive { origin: fields(&policy, &seal, &message())?, genesis, policy, block, allocation })
}

impl Origin {
    pub(super) fn roster(&self) -> Result<String> {
        Ok(digest(&canonical(&self.0)?))
    }
}

pub(crate) fn check(mut input: impl Read) -> Result<String> {
    let origin = read(&mut input)?;
    if input.read(&mut [0]).map_err(|_| "pq_input")? != 0 {
        return Err("pq_genesis_extent");
    }
    Ok(json!({"id":"wtn.native.pq-anchor.1","basis":"pinned_genesis_overlay","height":1,"head":HEAD,
        "genesis":GENESIS,"policy":POLICY,"roster_sha256":origin.roster()?,"verified_signatures":3,
        "operator_model":"single","independent_control":null,"current":null,"activation":false,
        "authority":[],"sign":false,"retry":false})
    .to_string())
}

pub(super) fn profile() -> Value {
    json!({"argv":["wtn-asset","pq-anchor"],"stdin":[PINNED[1],PINNED[3]],"encoding":"concatenated_bytes",
        "message":message(),"keys":"policy.trust.validators[].ml_dsa_65","signatures":"1.ml65.signatures",
        "algorithm":ALGORITHM,"required":3,"height":1,"authority":[],"activation":false})
}
