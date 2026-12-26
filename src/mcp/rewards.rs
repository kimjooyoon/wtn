use super::{Market, Value, demand_receipt, json};

fn public(s: &needs::Statement) -> bool {
    matches!(s.kind, "complaint" | "need") && !s.text.trim().is_empty() && !s.text.starts_with('~')
}

pub(super) fn question(doc: &needs::Document, id: &str) -> Result<(String, String, bool), String> {
    doc.get(id, |s, _| public(s).then(|| (s.by.to_string(), s.text.to_string(), s.retracted)))
        .flatten()
        .ok_or_else(|| "expected a public complaint or need with text".into())
}

pub(super) fn status(m: &mut Market, who: &str, id: &str) -> Result<Value, String> {
    let (document, version) = m.needs.read_versioned()?;
    let (author, text, retracted) = question(document, id)?;
    if author != who {
        return Err("only the question author can check this receipt".into());
    }
    let receipt = demand_receipt(&text);
    let (ledger, _) = m.deals.read_versioned()?;
    let payment = ledger.find(&receipt);
    if m.needs.read_versioned()?.1 != version {
        return Ok(json!({"id":id,"author":author,"scope":"text","status":"unknown"}));
    }
    let mut result = json!({"id":id,"author":author,"receipt":receipt,"scope":"text","retracted":retracted});
    let status = match payment {
        None if retracted => "retracted",
        None => "pending",
        Some(c)
            if c.phase != deals::Phase::Given
                || c.payer.is_empty()
                || c.by.is_empty()
                || c.payer == c.by
                || c.amount <= deals::fee(c.amount) =>
        {
            "unknown"
        }
        Some(c) if &*c.by != who => "duplicate",
        Some(c) => {
            let fee = deals::fee(c.amount);
            result["sponsor"] = json!(&*c.payer);
            result["gross"] = c.amount.into();
            result["fee"] = fee.into();
            result["net"] = (c.amount - fee).into();
            "received"
        }
    };
    result["status"] = status.into();
    Ok(result)
}

pub(super) fn queue(m: &mut Market, sponsor: &str, cursor: &str) -> Result<Value, String> {
    let (doc, version) = m.needs.read_versioned()?;
    let ledger = m.deals.read()?;
    let start = if cursor.is_empty() {
        0
    } else {
        cursor
            .split_once('.')
            .filter(|(v, _)| *v == version)
            .and_then(|(_, pos)| pos.parse::<u32>().ok())
            .map(u64::from)
            .ok_or("questions changed or invalid cursor, restart the queue")?
    };
    let (items, next) = page(doc, ledger, sponsor, start, None)?;
    if m.needs.read_versioned()?.1 != version {
        return Err("questions changed, restart the queue".into());
    }
    Ok(json!({"items":items,"next_cursor":next.map(|at| format!("{version}.{at}"))}))
}

fn page(
    doc: &needs::Document,
    ledger: &deals::Ledger,
    sponsor: &str,
    start: u64,
    limit: Option<u64>,
) -> Result<(Vec<Value>, Option<u64>), String> {
    let mut items = Vec::new();
    let mut inspected = 0;
    let mut stopped = false;
    let cap = (start + super::LIMIT as u64 + 4096).min(limit.unwrap_or(u64::MAX));
    let end = doc
        .text
        .lines_until(start..cap, |at, line| {
            use std::ops::ControlFlow::{Break, Continue};
            if items.len() == 8 || inspected >= 64 || at - start >= 65536 {
                stopped = true;
                return Break(());
            }
            let mut words = line.split_whitespace();
            if matches!(words.next(), Some("complaint" | "need"))
                && let Some(id) = words.next()
            {
                inspected += 1;
                doc.get(id, |s, offset| {
                    if at != offset || !public(s) || s.retracted || s.by == sponsor {
                        return;
                    }
                    let receipt = demand_receipt(s.text);
                    if ledger.find(&receipt).is_none() {
                        items.push(json!({"id":id,"author":s.by,"receipt":receipt}));
                    }
                });
            }
            Continue(())
        })
        .map_err(|e| e.to_string())?;
    let more = stopped
        || if let Some(stop) = limit { end < stop } else { !doc.text.line(end).map_err(|e| e.to_string())?.is_empty() };
    if more && end == start {
        return Err("question row exceeds page bound".into());
    }
    Ok((items, more.then_some(end)))
}

use crate::market::pin::Pair;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::Arc;

pub(super) const RESTART: &str = "restart_required";

#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn get(file: &File) -> Option<Self> {
        let m = file.metadata().ok()?;
        Some(Self { len: m.len(), modified: (m.mtime(), m.mtime_nsec()), changed: (m.ctime(), m.ctime_nsec()) })
    }
    fn complete(self, file: &File) -> bool {
        let mut tail = [0u8; 1];
        self.len == 0 || (file.read_exact_at(&mut tail, self.len - 1).is_ok() && tail == *b"\n")
    }
}

struct View {
    stamp: Stamp,
    version: String,
}

impl View {
    fn extends<D: lines::Document>(&self, store: &mut lines::Store<D>, file: &File, now: Stamp) -> bool {
        if self.stamp == now {
            return true;
        }
        if self.stamp.len >= now.len {
            return false;
        }
        match store.retained(&self.version) {
            Ok(Some(_)) => return true,
            Err(_) => return false,
            Ok(None) => {}
        }
        let mut bytes = [0; 16384];
        let mut offset = 0;
        let mut hash = Sha256::new();
        while offset < self.stamp.len {
            let n = (self.stamp.len - offset).min(bytes.len() as u64) as usize;
            if file.read_exact_at(&mut bytes[..n], offset).is_err() {
                return false;
            }
            hash.update(&bytes[..n]);
            offset += n as u64;
        }
        self.version == lines::to_hex(&hash.finalize())
    }
}

pub(super) struct Pass {
    pair: Arc<Pair>,
    prior: [View; 2],
    sponsor: Box<str>,
    end: u64,
    position: u64,
    cursor: String,
}

fn stamps(pair: &Pair) -> Option<[Stamp; 2]> {
    pair.current().ok()?;
    let [needs, deals] = &pair.trusted;
    Some([Stamp::get(needs)?, Stamp::get(deals)?])
}

pub(super) fn bounded(
    m: &mut Market,
    sponsor: &str,
    cursor: &str,
    session: &mut super::Session,
    cache: &mut super::RouterCache,
) -> Result<Value, String> {
    let (pair, position, limit, prior) = if cursor.is_empty() {
        session.queue_pass = None;
        let pair = if let Some(pair) = &m.named.pin {
            Arc::clone(pair)
        } else if let Some(shared) = cache.queue_files.upgrade().filter(|p| p.current().is_ok()) {
            shared
        } else {
            let pair = Pair::observe(m.named.file()).map_err(|_| RESTART)?;
            cache.queue_files = Arc::downgrade(&pair);
            pair
        };
        (pair, 0, None, None)
    } else {
        let saved =
            session.queue_pass.as_ref().filter(|s| s.cursor == cursor && &*s.sponsor == sponsor).ok_or(RESTART)?;
        (Arc::clone(&saved.pair), saved.position, Some(saved.end), Some(&saved.prior))
    };
    let [n, d] = stamps(&pair).ok_or(RESTART)?;
    let [needs, deals] = &pair.trusted;
    if !n.complete(needs)
        || !d.complete(deals)
        || prior.is_some_and(|[x, y]| !x.extends(&mut m.needs, needs, n) || !y.extends(&mut m.deals, deals, d))
    {
        return Err(RESTART.into());
    }
    let end = limit.unwrap_or(n.len);
    let (doc, nv) = m.needs.read_versioned().map_err(|_| RESTART)?;
    let (ledger, dv) = m.deals.read_versioned().map_err(|_| RESTART)?;
    let (items, next) = page(doc, ledger, sponsor, position, Some(end)).map_err(|_| RESTART)?;
    if stamps(&pair) != Some([n, d]) {
        return Err(RESTART.into());
    }
    let cursor = next.map(|_| lines::to_hex(&super::ticket_hash(b"wtn review page v1").finalize()[..16]));
    session.queue_pass = next.zip(cursor.as_deref()).map(|(position, token)| {
        Box::new(Pass {
            pair,
            position,
            end,
            sponsor: sponsor.into(),
            cursor: token.to_owned(),
            prior: [View { stamp: n, version: nv }, View { stamp: d, version: dv }],
        })
    });
    Ok(json!({"scan":"bounded","items":items,"next_cursor":cursor}))
}
