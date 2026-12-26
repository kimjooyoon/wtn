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
    let mut items = Vec::new();
    let mut next = None;
    let mut inspected = 0;
    let end = doc
        .text
        .lines(start..start + super::LIMIT as u64 + 4096, |at, line| {
            if next.is_some() {
                return;
            }
            if items.len() == 8 || inspected >= 64 || at - start >= 65536 {
                next = Some(at);
                return;
            }
            let mut words = line.split_whitespace();
            if !matches!(words.next(), Some("complaint" | "need")) {
                return;
            }
            let Some(id) = words.next() else { return };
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
        })
        .map_err(|e| e.to_string())?;
    if next.is_none() && !doc.text.line(end).map_err(|e| e.to_string())?.is_empty() {
        if end == start {
            return Err("question row exceeds page bound".into());
        }
        next = Some(end);
    }
    if m.needs.read_versioned()?.1 != version {
        return Err("questions changed, restart the queue".into());
    }
    Ok(json!({"items":items,"next_cursor":next.map(|at| format!("{version}.{at}"))}))
}
