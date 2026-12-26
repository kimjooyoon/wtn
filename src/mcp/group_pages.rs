use super::{GroupTicket, Market, Prepared, Session, Value, json_bytes, ticket_hash};
use sha2::Digest as _;
use std::rc::Rc;

enum Members {
    Group(Rc<GroupTicket>),
    Individual(Vec<(u8, Box<str>)>),
}

pub(super) struct GroupPages {
    token: String,
    head: Value,
    field: &'static str,
    rows: Vec<Value>,
    sizes: Box<[usize]>,
    empty: usize,
    longest: usize,
    members: Members,
}

impl GroupPages {
    pub(super) fn new(
        mut head: Value,
        field: &'static str,
        rows: Vec<Value>,
        group: Option<Rc<GroupTicket>>,
        staged: &[(usize, Box<Prepared>)],
    ) -> Self {
        let members = match group {
            Some(group) => Members::Group(group),
            None => Members::Individual(staged.iter().map(|(slot, b)| (*slot as u8, b.ticket.clone())).collect()),
        };
        let mut token = lines::to_hex(&ticket_hash(b"wtn group parts v1").finalize());
        token.truncate(32);
        let sizes: Box<[usize]> = rows.iter().map(json_bytes).collect();
        let longest = sizes.iter().copied().max().unwrap_or_default();
        head[field] = Value::Array(Vec::new());
        head["next_cursor"] = Value::Null;
        let empty = json_bytes(&head);
        Self { token, head, field, rows, sizes, empty, longest, members }
    }

    pub(super) fn first(self, max_bytes: usize) -> Result<(Value, Option<Box<Self>>), String> {
        let (mut part, end) = self.frame(0, max_bytes)?;
        if end == self.rows.len() {
            part[self.field] = Value::Array(self.rows);
            Ok((part, None))
        } else {
            part[self.field] = self.rows[..end].into();
            Ok((part, Some(Box::new(self))))
        }
    }

    fn part(&self, start: usize, max_bytes: usize) -> Result<Value, String> {
        let (mut part, end) = self.frame(start, max_bytes)?;
        part[self.field] = self.rows[start..end].into();
        Ok(part)
    }

    fn frame(&self, start: usize, max_bytes: usize) -> Result<(Value, usize), String> {
        let ticket = match &self.members {
            Members::Group(g) => r#","group_ticket":"""#.len() + g.key.len(),
            Members::Individual(_) => 0,
        };
        let cursor_len = |at: usize| self.token.len() + 2 + at.max(1).ilog10() as usize;
        let more = |end: usize| match end < self.rows.len() {
            true => cursor_len(end) + 2 - "null".len(),
            false => ticket,
        };
        let needed = self.empty + self.longest + ticket.max(cursor_len(self.rows.len()));
        if needed > max_bytes {
            return Err(format!("A part needs {needed} bytes. Increase max_bytes."));
        }
        let (mut bytes, mut end) = (self.empty, start);
        for (at, size) in self.sizes.iter().enumerate().skip(start) {
            bytes += size + usize::from(at > start);
            if bytes > max_bytes {
                break;
            }
            if bytes + more(at + 1) <= max_bytes {
                end = at + 1;
            }
        }
        let mut part = self.head.clone();
        if end < self.rows.len() {
            part["next_cursor"] = format!("{}:{end}", self.token).into();
        } else if let Members::Group(g) = &self.members {
            part["group_ticket"] = g.key.as_str().into();
        }
        Ok((part, end))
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
    if pages.head["revision"] != m.deals.read_versioned()?.1 {
        return Err("ledger_changed: discard all parts and prepare_group again".into());
    }
    let holds = match &pages.members {
        Members::Group(group) => group.holds(sessions),
        Members::Individual(tickets) => tickets.iter().all(|(slot, ticket)| {
            let pending = sessions.get(usize::from(*slot)).and_then(|session| session.pending.as_ref());
            pending.is_some_and(|batch| batch.ticket == *ticket)
        }),
    };
    if !holds {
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
        let group = Rc::new(GroupTicket { key: "k".repeat(64), slots: Box::default() });
        let pages = GroupPages::new(head, "rows", rows.clone(), Some(group), &[]);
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
        let whole = pages.part(0, usize::MAX).unwrap();
        let original = pages.rows.as_ptr();
        let (single, held) = pages.first(json_bytes(&whole)).unwrap();
        assert_eq!(single, whole);
        assert!(held.is_none());
        assert_eq!(single["rows"].as_array().unwrap().as_ptr(), original);
    }
}
