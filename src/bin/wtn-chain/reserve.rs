use super::{Block, BufRead, Chain, DirBuilderExt, LIMIT, Result, Work, fs, light, origin};
use lines::{Value, json};
use std::path::PathBuf;

#[cfg(test)]
#[path = "reserve_tests.rs"]
pub(super) mod tests;

const BLOCKS: u64 = 4096;
const BYTES: u64 = 64 << 20;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let mut nonce = [0; 16];
        std::io::Read::read_exact(&mut fs::File::open("/dev/urandom")?, &mut nonce)?;
        let path = std::env::temp_dir().join(format!("wtn-prefix-{}", lines::to_hex(&nonce)));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

struct Prefix<'a> {
    genesis: &'a str,
    first: &'a str,
    pool: &'a str,
}

struct At {
    earned: u64,
    free: u64,
    issued: deals::Purse,
    votes: usize,
    validators: usize,
}

fn frame(input: &mut impl BufRead, left: &mut u64, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = light::line(input, limit.min(*left))?.ok_or("reserve_truncated")?;
    *left -= bytes.len() as u64;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(bytes)
}

fn replay(pin: Prefix<'_>, height: u64, head: &str, mut input: &mut dyn BufRead) -> Result<At> {
    let mut left = BYTES;
    let genesis = frame(&mut input, &mut left, light::START)?;
    let chain = Chain::pinned(serde_json::from_slice(&genesis).map_err(|_| "reserve_genesis")?, pin.genesis)?;
    if serde_json::to_vec(&chain.genesis)? != genesis {
        return Err("reserve_genesis".into());
    }
    let scratch = Scratch::new().map_err(|_| "reserve_scratch")?;
    let mut work = Work::beside(&scratch.0, &chain).map_err(|_| "reserve_scratch")?;
    let mut votes = 0;
    for n in 1..=height {
        let bytes = frame(&mut input, &mut left, LIMIT + 1)?;
        if bytes.len() as u64 > LIMIT {
            return Err("too_large".into());
        }
        let block: Block = Block::read(&chain, &bytes).map_err(|_| "reserve_block")?;
        let id = block.check(&chain, n, work.head(), true).map_err(|_| "reserve_certificate")?;
        if n == 1 && id != pin.first {
            return Err("reserve_first".into());
        }
        if n == height && id != head {
            return Err("reserve_head".into());
        }
        votes = block.votes.len();
        work.extend(&block, id, &bytes).map_err(|_| "reserve_state")?;
        if n == height {
            let holder = work.whole().map_err(|_| "reserve_ledger")?;
            if Some(work.state(&holder).map_err(|_| "reserve_state")?) != block.state {
                return Err("reserve_state".into());
            }
        }
    }
    if !input.fill_buf()?.is_empty() {
        return Err("reserve_trailing".into());
    }
    let ledger = work.judge().map_err(|_| "reserve_ledger")?;
    let (_, _, _, free, earned) = ledger.activity(pin.pool);
    Ok(At { earned, free, issued: ledger.issued, votes, validators: chain.genesis.validators.len() })
}

fn report(height: u64, head: &str, at: At) -> Value {
    json!({
        "chain":origin::CHAIN,"genesis":origin::GENESIS,"policy_sha256":origin::POLICY,
        "basis":"supplied_prefix","height":height,"head":head,
        "certificate":{"checked":height,"votes_at_head":at.votes,"validators":at.validators,
            "operator_count":1,"independent_consensus":false,"issuer_seals_checked":false},
        "issued":at.issued,"rewards_at_head":{"free":at.free,"earned":at.earned},
        "current":null,"distributable":null,"canonical_claims":null,"recipient_net":null,
        "missing":["current_issuer_checkpoint","issuer_seals","approved_independent_evidence",
            "canonical_claim_history","recipient_control","final_net_delta","reversal_coverage"],
        "later_spend":{"required":false,"verified":null},"authority":[],"retry":false
    })
}

pub(super) fn read(height: &str, head: &str, input: &mut dyn BufRead) -> Result<String> {
    let n = super::number(height)?;
    if !(1..=BLOCKS).contains(&n) || height != n.to_string() {
        return Err("reserve_height".into());
    }
    if head.len() != 64 || !head.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err("reserve_head".into());
    }
    let pin = Prefix { genesis: origin::GENESIS, first: origin::HEAD, pool: "rewards" };
    let at = replay(pin, n, head, input)?;
    Ok(report(n, head, at).to_string())
}
