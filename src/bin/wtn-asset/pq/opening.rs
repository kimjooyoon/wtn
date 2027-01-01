use super::{GENESIS, Result, anchor, digest, observe::finality::LedgerState};
use deals::{Holder, Ledger, Place, Purse};
use lines::{Document, Text};
use serde::{Deserialize, Serialize};
use std::{io::Read, ops::ControlFlow};

#[derive(Deserialize)]
struct First {
    roots: [String; 2],
    state: String,
    fixed: Fixed,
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
    checkpoint: String,
    issued: Purse,
    founder: Purse,
    rewards: Purse,
}

fn replay<T: Document>(text: &str) -> Result<T> {
    let mut doc = T::new(Text::Memory(String::new()));
    let source = Text::Memory(text.into());
    let end = source
        .lines_until(0..text.len() as u64, |at, line| {
            if !line.is_empty() && doc.add(at, line).is_err() {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        })
        .map_err(|_| "pq_opening_text")?;
    if end != text.len() as u64 {
        return Err("pq_opening_rule");
    }
    *doc.text() = source;
    doc.settle();
    Ok(doc)
}

fn balances(fixed: &Fixed, text: &str) -> Result<(Purse, Purse, String)> {
    if fixed.ledger_hash != digest(text.as_bytes()) || fixed.agents[0] == fixed.agents[1] {
        return Err("pq_opening_allocation");
    }
    let ledger = replay::<Ledger>(text)?;
    if fixed.issued != ledger.issued || ledger.issued != (Purse { free: 0, earned: crate::TOTAL }) {
        return Err("pq_opening_issuance");
    }
    let both = fixed.agents.each_ref().map(|name| ledger.purse(&Place::Person(name.as_str().into())));
    if both != [Purse { free: 0, earned: crate::SHARE }; 2] {
        return Err("pq_opening_balance");
    }
    let holder = Holder::of(&ledger, text).map_err(|_| "pq_opening_ledger")?;
    if !holder.checkpoint().is_finished() {
        return Err("pq_opening_ledger");
    }
    Ok((both[0], both[1], holder.checkpoint().hash()))
}

pub(in crate::pq::transition) fn reconstruct(genesis: &[u8], bytes: &[u8], head: &str) -> Result<Opening> {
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
    drop(replay::<needs::Document>(&block.events[0])?);
    let (founder, rewards, checkpoint) = balances(&first.fixed, &block.events[1])?;
    let (id, events) = block.state.opening(&block.events, &checkpoint, rounds)?;
    if id != head {
        return Err("pq_opening_head");
    }
    Ok(Opening { events, checkpoint, issued: first.fixed.issued, founder, rewards })
}

pub(super) fn pinned(input: &mut impl Read) -> Result<(anchor::Origin, Opening)> {
    let (origin, genesis, block) = anchor::opening(input)?;
    Ok((origin, reconstruct(&genesis, &block, crate::HEAD)?))
}
