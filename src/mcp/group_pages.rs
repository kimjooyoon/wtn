use super::{Market, Session, Value, json_bytes, ticket_hash};
use sha2::Digest as _;

/// A group preview that is handed out in parts: the rows of one `prepare_group`, at one revision.
pub(super) struct GroupPages {
    token: String,
    revision: String,
    // The fields that every part repeats.
    head: Value,
    field: &'static str,
    rows: Vec<Value>,
    // Comes with the last part only, so that whoever settles with it was given every row.
    group_ticket: Option<String>,
    // What each slot holds as long as the preview stands.
    tickets: Vec<(u8, Box<str>)>,
}

impl GroupPages {
    pub(super) fn new(
        head: Value,
        field: &'static str,
        rows: Vec<Value>,
        group_ticket: Option<String>,
        tickets: Vec<(u8, Box<str>)>,
    ) -> Self {
        let revision = head["revision"].as_str().unwrap_or_default().to_owned();
        // Of this preview alone: a new one ends the cursors of the one before, also if it reads the same.
        let mut token = lines::to_hex(&ticket_hash(b"wtn group parts v1").finalize());
        token.truncate(32);
        Self { token, revision, head, field, rows, group_ticket, tickets }
    }

    /// The part that begins at `start` and has no more than `max_bytes` of compact JSON.
    pub(super) fn part(&self, start: usize, max_bytes: usize) -> Result<Value, String> {
        let mut part = self.head.clone();
        part[self.field] = Value::Array(Vec::new());
        part["next_cursor"] = Value::Null;
        let empty = json_bytes(&part);
        // What the end of a part adds: the cursor of the next one, or the ticket after the last row.
        let cursor = |at: usize| format!("{}:{at}", self.token);
        let ticket = self.group_ticket.as_ref().map_or(0, |key| r#","group_ticket":"""#.len() + key.len());
        let more = |end: usize| match end < self.rows.len() {
            true => cursor(end).len() + 2 - "null".len(),
            false => ticket,
        };
        // Every row has to fit a part of its own, so that no later part gets stuck.
        let longest = self.rows.iter().map(json_bytes).max().unwrap_or(0);
        let needed = empty + longest + ticket.max(cursor(self.rows.len()).len());
        if needed > max_bytes {
            return Err(format!("A part needs {needed} bytes. Increase max_bytes."));
        }
        let (mut bytes, mut end) = (empty, start);
        for (at, row) in self.rows.iter().enumerate().skip(start) {
            bytes += json_bytes(row) + usize::from(at > start);
            if bytes > max_bytes {
                break;
            }
            if bytes + more(at + 1) <= max_bytes {
                end = at + 1;
            }
        }
        part[self.field] = self.rows[start..end].into();
        if end < self.rows.len() {
            part["next_cursor"] = cursor(end).into();
        } else if let Some(key) = &self.group_ticket {
            part["group_ticket"] = key.as_str().into();
        }
        Ok(part)
    }
}

/// The part that `cursor` names, if the preview it belongs to still stands.
pub(super) fn go_on(
    m: &mut Market,
    sessions: &[Session],
    pages: Option<&GroupPages>,
    args: &Value,
) -> Result<Value, String> {
    let expired = "preview_expired: discard all parts and prepare_group again";
    let (token, start) = args["cursor"].as_str().and_then(|cursor| cursor.split_once(':')).ok_or(expired)?;
    let pages = pages.filter(|pages| pages.token == token).ok_or(expired)?;
    let start = start.parse().ok().filter(|&start| start < pages.rows.len()).ok_or(expired)?;
    if m.deals.read_versioned()?.1 != pages.revision {
        return Err("ledger_changed: discard all parts and prepare_group again".into());
    }
    let holds = |(slot, ticket): &(u8, Box<str>)| {
        let pending = sessions.get(usize::from(*slot)).and_then(|session| session.pending.as_ref());
        pending.is_some_and(|batch| batch.ticket == *ticket)
    };
    if !pages.tickets.iter().all(holds) {
        return Err(expired.into());
    }
    pages.part(start, args["max_bytes"].as_u64().map_or(usize::MAX, |n| n as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parts_hold_every_row_once_and_no_part_exceeds_its_limit() {
        let rows: Vec<Value> = (0..40).map(|i| json!(["x".repeat(1 + i * 7 % 90), i])).collect();
        let head = json!({"revision":"r","columns":["a","b"]});
        let tickets = vec![(0, "t".into())];
        let pages = GroupPages::new(head, "rows", rows.clone(), Some("k".repeat(64)), tickets);
        let needed: usize =
            pages.part(0, 1).unwrap_err().split(' ').find_map(|word| word.parse().ok()).expect("a size");
        for max in needed..needed + 600 {
            let (mut start, mut seen) = (0, Vec::new());
            loop {
                let part = pages.part(start, max).unwrap();
                assert!(json_bytes(&part) <= max, "{max} {part}");
                let got = part["rows"].as_array().unwrap();
                assert!(!got.is_empty());
                seen.extend(got.iter().cloned());
                let Some(next) = part["next_cursor"].as_str() else {
                    assert_eq!(part["group_ticket"], "k".repeat(64));
                    break;
                };
                assert!(part["group_ticket"].is_null());
                start = next.split_once(':').unwrap().1.parse().unwrap();
            }
            assert_eq!(seen, rows);
        }
    }
}
