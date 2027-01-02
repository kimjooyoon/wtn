use super::{GENESIS, Result, anchor, digest, observe::finality::LedgerState};
use crate::{CHAIN, POLICY, SHARE, TOTAL};
use deals::{Holder, Ledger, Place, Purse};
use lines::{Document, Text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Read;

#[derive(Deserialize)]
struct First {
    roots: [String; 2],
    state: String,
    fixed: Option<Fixed>,
}

#[derive(Deserialize)]
struct Fixed {
    issued: Purse,
    agents: [String; 2],
    ledger_hash: String,
}

#[derive(Deserialize)]
struct Block {
    parent: String,
    height: u64,
    state: LedgerState,
    events: [String; 2],
}

#[derive(Deserialize)]
struct Rounded {
    #[serde(rename = "round")]
    _round: u32,
    block: Block,
}

#[derive(Clone, Serialize)]
pub(in crate::pq::transition) struct Opening {
    events: String,
    pub(in crate::pq::transition) checkpoint: String,
    #[serde(skip)]
    pub(in crate::pq::transition) archive: [String; 2],
    issued: Purse,
    founder: Purse,
    rewards: Purse,
}

const ACCOUNTS: [&str; 2] = ["reserve", "rewards"];
const ISSUED: Purse = Purse { free: 0, earned: TOTAL };

fn allocation(policy: &Value, claim: &Value, head: &str) -> Result<()> {
    let rows = policy["genesis"]["allocations"].as_array().ok_or("pq_opening_policy")?;
    if policy["chain"] != CHAIN
        || policy["format"] != "wtn-chain-v2"
        || policy["schema"] != "wtn.mainnet.genesis-policy.v1"
        || policy["trust"]["operator_count"] != 1
        || policy["trust"]["independent_consensus"] != false
        || policy["genesis"]["total"] != TOTAL
        || rows.len() != ACCOUNTS.len()
        || rows.iter().enumerate().any(|(i, row)| {
            row["role"] != super::BENEFICIARIES[i]
                || row["wallet"] != ACCOUNTS[i]
                || row["amount"] != SHARE
                || row["share_bps"] != 5000
        })
    {
        return Err("pq_opening_policy");
    }
    if claim != &json!({"head":head,"height":1,"issued":TOTAL,"founder":SHARE,"agent_reward_pool":SHARE}) {
        return Err("pq_opening_allocation");
    }
    Ok(())
}

fn historical(roots: &[String; 2], events: &[String; 2], policy: &Value) -> Result<[u8; 32]> {
    let [needs, deals] = events;
    let mut keys = needs.split_inclusive('\n');
    let mut owner = [0; 32];
    for i in [1, 0] {
        let raw = keys.next().ok_or("pq_opening_key")?;
        let (statement, _) = lines::split_signature(raw);
        let (name, key) = lines::key_of(statement).map_err(|_| "pq_opening_key")?;
        if name != ACCOUNTS[i] || policy["genesis"]["allocations"][i]["public_key"] != lines::to_hex(&key) {
            return Err("pq_opening_key");
        }
        if i == 1 {
            if roots[0] != raw || roots[1] != raw || statement.split_whitespace().last() != Some(POLICY) {
                return Err("pq_opening_root");
            }
            owner = key;
        } else if key == owner {
            return Err("pq_opening_key");
        }
    }
    if keys.next().is_some() || !needs.ends_with('\n') || !deals.starts_with(needs) {
        return Err("pq_opening_key");
    }
    Ok(owner)
}

fn replay<T: Document>(text: &str, owner: Option<&[u8; 32]>) -> Result<T> {
    let mut doc = T::new(Text::Memory(String::new()));
    let mut above = Sha256::new();
    let mut at = 0;
    for (row, raw) in text.split_inclusive('\n').enumerate() {
        if !raw.ends_with('\n') {
            return Err("pq_opening_text");
        }
        let (line, signature) = lines::split_signature(raw);
        if let Some(key) = owner {
            if !signature.is_some_and(|s| lines::is_signed(key, &above, line, s)) {
                return Err("pq_opening_signature");
            }
            above.update(raw);
            if row >= 2 && (!line.starts_with("deposit ") || !matches!(doc.signer(line), lines::Signer::Admin)) {
                return Err("pq_opening_rule");
            }
        } else if signature.is_some() {
            return Err("pq_opening_signature");
        }
        if (owner.is_none() || row >= 2) && !line.is_empty() {
            doc.add(at, line).map_err(|_| "pq_opening_rule")?;
        }
        at += raw.len() as u64;
    }
    *doc.text() = Text::Memory(text.into());
    doc.settle();
    Ok(doc)
}

fn balances(agents: [&str; 2], text: &str, owner: Option<&[u8; 32]>) -> Result<(Purse, Purse, String)> {
    let ledger = replay::<Ledger>(text, owner)?;
    if ledger.issued != ISSUED {
        return Err("pq_opening_issuance");
    }
    let both = agents.map(|name| ledger.purse(&Place::Person(name.into())));
    if both != [Purse { free: 0, earned: SHARE }; 2] {
        return Err("pq_opening_balance");
    }
    let holder = Holder::of(&ledger, text).map_err(|_| "pq_opening_ledger")?;
    if !holder.checkpoint().is_finished() {
        return Err("pq_opening_ledger");
    }
    Ok((both[0], both[1], holder.checkpoint().hash()))
}

pub(in crate::pq::transition) fn reconstruct(
    genesis: &[u8],
    bytes: &[u8],
    head: &str,
    archive: Option<(&Value, &Value)>,
) -> Result<Opening> {
    let first: First = serde_json::from_slice(genesis).map_err(|_| "pq_opening_genesis")?;
    let (block, rounds) = match first.state.as_str() {
        "deals-1 needs-sha256" => (serde_json::from_slice(bytes).map_err(|_| "pq_opening_block")?, false),
        "deals-1 needs-sha256 rounds-1" => {
            let b: Rounded = serde_json::from_slice(bytes).map_err(|_| "pq_opening_block")?;
            (b.block, true)
        }
        _ => return Err("pq_opening_genesis"),
    };
    if block.height != 1
        || block.parent != GENESIS
        || !block.events.iter().zip(&first.roots).all(|(s, root)| s.starts_with(root))
    {
        return Err("pq_opening_parent");
    }
    let (agents, owner) = match (&first.fixed, archive) {
        (Some(fixed), None) => {
            if fixed.ledger_hash != digest(block.events[1].as_bytes()) || fixed.agents[0] == fixed.agents[1] {
                return Err("pq_opening_allocation");
            }
            if fixed.issued != ISSUED {
                return Err("pq_opening_issuance");
            }
            (fixed.agents.each_ref().map(String::as_str), None)
        }
        (None, Some((policy, claim))) if !rounds => {
            allocation(policy, claim, head)?;
            (ACCOUNTS, Some(historical(&first.roots, &block.events, policy)?))
        }
        _ => return Err("pq_opening_genesis"),
    };
    drop(replay::<needs::Document>(&block.events[0], owner.as_ref())?);
    let (founder, rewards, checkpoint) = balances(agents, &block.events[1], owner.as_ref())?;
    let (id, events) = block.state.opening(&block.events, &checkpoint, rounds)?;
    if id != head {
        return Err("pq_opening_head");
    }
    Ok(Opening { events, checkpoint, archive: block.events, issued: ISSUED, founder, rewards })
}

pub(in crate::pq::transition::floor::handover) fn pinned(input: &mut impl Read) -> Result<(anchor::Origin, Opening)> {
    let a = anchor::opening(input)?;
    Ok((a.origin, reconstruct(&a.genesis, &a.block, crate::HEAD, Some((&a.policy, &a.allocation)))?))
}
