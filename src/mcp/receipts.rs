use super::*;

pub(super) fn page(
    m: &mut Market,
    args: &mut Value,
    session: &mut Session,
    peers: (&[Session], &[Session]),
    revision: &mut Option<String>,
) -> Result<Value, String> {
    let arg = |key: &str| args[key].as_str().unwrap_or_default();
    let budget = args["max_bytes"].as_u64();
    let expected = if budget.is_some() && arg("revision").is_empty() { "snapshot" } else { arg("revision") };
    let ledger = snapshot(m, expected, revision)?;
    let options = budget.map(|n| (n as usize, arg("cursor").parse().unwrap_or(0), revision.take().unwrap()));
    let mut candidate = None;
    let saved = if let Some(token) = args["ids"]["resume"].as_str() {
        Some(
            session
                .receipt_ids
                .as_deref()
                .filter(|s| s.token == token && s.revision == expected)
                .ok_or("receipt_ids_expired: restart with original ids")?,
        )
    } else if args["retain"] == true {
        let revision = &options.as_ref().unwrap().2;
        let ids = ReceiptIds::new(session.slot, revision, args["ids"].take());
        let used: usize = peers.0.iter().chain(peers.1).filter_map(|s| s.receipt_ids.as_ref()).map(|s| s.bytes).sum();
        if used + ids.bytes > 8 * 1024 * 1024 {
            return Err("receipt table full: retry without retain".into());
        }
        candidate = Some(Box::new(ids));
        candidate.as_deref()
    } else {
        None
    };
    let page = receipts(ledger, args, options, saved)?;
    if candidate.is_some() {
        session.receipt_ids = candidate;
    }
    Ok(page)
}

pub(super) struct ReceiptIds {
    token: String,
    revision: String,
    ids: Value,
    offsets: Box<[u32]>,
    count: usize,
    bytes: usize,
}

impl ReceiptIds {
    const BLOCK: usize = 128;

    fn new(slot: Option<u8>, revision: &str, mut ids: Value) -> Self {
        if let Some(names) = ids.as_array() {
            ids = joined_ids(names.iter().map(|v| v.as_str().unwrap()));
            if let Value::String(text) = &mut ids {
                text.shrink_to_fit();
            }
        }
        let (token, mut bytes) = wtn::json_digest(("receipts", slot, revision, &ids)).unwrap();
        let mut offsets = Vec::new();
        let mut count = 0;
        if let Some((prefix, text)) = compact_ids(&ids) {
            if let Some(mut range) = ordered_range(text.split(' ')) {
                if !prefix.is_empty() {
                    range["prefix"] = format!("{prefix}{}", range["prefix"].as_str().unwrap()).into();
                }
                bytes = json_bytes(&("receipts", slot, revision, &range));
                ids = range;
            } else {
                count = 1;
                offsets.push(0);
                for (i, _) in text.match_indices(' ') {
                    if count % Self::BLOCK == 0 {
                        offsets.push((i + 1) as u32);
                    }
                    count += 1;
                }
                bytes += std::mem::size_of_val(offsets.as_slice());
            }
        }
        Self { token, revision: revision.to_owned(), ids, offsets: offsets.into_boxed_slice(), count, bytes }
    }

    fn words(&self, start: usize) -> Result<impl Iterator<Item = &str>, String> {
        if start >= self.count {
            return Err("cursor outside receipt IDs".into());
        }
        let offset = self.offsets[start / Self::BLOCK] as usize;
        let text = compact_ids(&self.ids).unwrap().1;
        Ok(text[offset..].split(' ').skip(start % Self::BLOCK))
    }
}

#[test]
fn retained_receipt_blocks_preserve_bindings_and_positions() {
    let names = (0..32768).map(|i| format!("주문-{:06}", i * 3)).collect::<Vec<_>>();
    let text = names.join(" ");
    let original = serde_json::to_vec(&("receipts", Some(2), "rev", &text)).unwrap();
    let saved = ReceiptIds::new(Some(2), "rev", json!(names));
    assert_eq!(saved.token, deals::hash(&original));
    assert!(saved.bytes < 256 && saved.offsets.is_empty());
    let (_, mut jobs) = compact_jobs(&saved.ids).unwrap();
    for name in &names {
        assert_eq!(jobs.next(), Some(name.as_str()));
    }
    assert!(jobs.next().is_none());
    let prefixed = ReceiptIds::new(None, "rev", json!({"prefix":"x","suffixes":text}));
    let (_, mut jobs) = compact_jobs(&prefixed.ids).unwrap();
    for name in &names {
        assert_eq!(jobs.next().unwrap(), format!("x{name}"));
    }
    let mut names = names;
    names[32767] = names[0].clone();
    let saved = ReceiptIds::new(None, "rev", json!(names));
    assert_eq!(saved.offsets.len(), 256);
    for i in [0, 1, 127, 128, 129, 255, 256, 32511, 32767] {
        assert!(saved.words(i).unwrap().take(3).eq(names[i..].iter().take(3).map(String::as_str)));
    }
    assert!(saved.words(32768).is_err());
}

#[test]
fn receipt_lookahead_preserves_exact_cursor_budgets() {
    let ledger = deals::Ledger::default();
    let revision = "a".repeat(64);
    for count in [1usize, 2, 9, 10, 11, 99, 100, 101, 1001, 10001, 32768] {
        let mut args = json!({"ids":vec!["한";count].join(" ")});
        let mut query = |start, limit| receipts(&ledger, &mut args, Some((limit, start, revision.clone())), None);
        for start in [count.saturating_sub(2), count - 1] {
            let end = query(start, 1024).unwrap();
            let size = json_bytes(&end);
            assert_eq!(end["next_cursor"], Value::Null);
            assert_eq!(end["positions"].as_array().unwrap().len(), count - start);
            assert_eq!(query(start, size).unwrap(), end);
            let smaller = query(start, size - 1);
            if start + 1 == count {
                assert!(smaller.unwrap_err().contains(&format!("{size} bytes")));
            } else {
                let page = smaller.unwrap();
                assert_eq!(page["next_cursor"], (count - 1).to_string());
                assert_eq!(page["positions"], json!([null]));
                let exact = json_bytes(&page);
                assert_eq!(query(start, exact).unwrap(), page);
                assert!(query(start, exact - 1).is_err());
            }
        }
        assert_eq!(query(count, 1024).unwrap_err(), "cursor outside receipt IDs");
    }
}

#[test]
fn receipt_runs_charge_exact_bytes_at_decimal_boundaries() {
    let ledger = deals::Ledger::default();
    for count in [2, 3, 9, 10, 99, 100, 999, 1000, 9999, 10000, 32768] {
        let mut args = json!({"ids":{"prefix":"j","first":"00000","count":count},"runs":true});
        let mut read = |limit| receipts(&ledger, &mut args, Some((limit, 0, "r".repeat(64))), None).unwrap();
        let full = read(1024);
        assert_eq!(full["positions"], json!([[null, count]]));
        let size = json_bytes(&full);
        assert_eq!(read(size), full);
        let part = read(size - 1);
        assert!(json_bytes(&part) < size);
        let n = part["next_cursor"].as_str().unwrap().parse::<usize>().unwrap();
        assert!(n < count);
        assert_eq!(part["positions"], if n == 1 { json!([null]) } else { json!([[null, n]]) });
    }
}

fn receipt_repeat(positions: &[Value], value: &Value) -> usize {
    match positions.last() {
        Some(Value::Array(pair)) if pair[0] == *value => pair[1].as_u64().unwrap() as usize + 1,
        Some(last) if last == value => 2,
        _ => 1,
    }
}

fn push_receipt(positions: &mut Vec<Value>, value: Value, count: usize) {
    match count {
        1 => positions.push(value),
        2 => *positions.last_mut().unwrap() = Value::Array(vec![value, 2.into()]),
        _ => positions.last_mut().unwrap()[1] = count.into(),
    }
}

pub(super) fn receipts(
    ledger: &deals::Ledger,
    args: &mut Value,
    options: Option<(usize, usize, String)>,
    saved: Option<&ReceiptIds>,
) -> Result<Value, String> {
    let mut claim = ledger.claim_views();
    let mut indices = std::collections::HashMap::new();
    let mut rows = Vec::new();
    let mut position = |id: &str, rows: &mut Vec<Value>| {
        let Some(c) = claim(id) else { return Value::Null };
        let Some(net) = c.payout() else { return Value::from(c.phase_name()) };
        let index = indices.entry((c.amount, net.free, c.since)).or_insert_with(|| {
            rows.push(json!([c.amount, deals::fee(c.amount), net.sum(), net.free, net.earned, c.since]));
            rows.len() - 1
        });
        Value::from(*index)
    };
    let mut page =
        json!({"day":ledger.day,"columns":["gross","fee","net","free","earned","day"],"rows":[],"positions":[]});
    let runs = args["runs"] == true;
    if !runs && options.is_none() && args["ids"].is_array() && args.get("purchase").is_none() {
        let mut ids = args["ids"].take();
        for item in ids.as_array_mut().unwrap() {
            *item = position(item.as_str().unwrap(), &mut rows);
        }
        page["positions"] = ids;
    } else {
        let ids = saved.map_or(&args["ids"], |s| &s.ids);
        let (prefix, mut jobs) = if let Some(items) = ids.as_array() {
            ("", JobIds::Borrowed(Box::new(items.iter().map(|v| v.as_str().unwrap()))))
        } else {
            compact_jobs(ids).unwrap()
        };
        let mut buffer = prefix.to_owned();
        let mut positions = Vec::new();
        if let Some((limit, start, revision)) = options {
            match &mut jobs {
                JobIds::Borrowed(words) if let Some(saved) = saved => {
                    *words = Box::new(saved.words(start)?);
                }
                JobIds::Borrowed(words) if start > 0 => {
                    words.nth(start - 1);
                }
                JobIds::Sequence { numbers, .. } if start > 0 => {
                    numbers.nth(start - 1);
                }
                _ => {}
            }
            let mut id = jobs.next().ok_or("cursor outside receipt IDs")?;
            page["revision"] = revision.into();
            page["next_cursor"] = Value::Null;
            if let Some(saved) = saved {
                page["resume"] = saved.token.as_str().into();
            }
            let mut bytes = json_bytes(&page) - 4;
            let mut next = start;
            let mut fallback = None;
            loop {
                let old = rows.len();
                let value = position(lookup_id(&mut buffer, prefix, id), &mut rows);
                next += 1;
                let count = if runs { receipt_repeat(&positions, &value) } else { 1 };
                bytes += match count {
                    1 => json_bytes(&value) + usize::from(!positions.is_empty()),
                    2 => 4,
                    _ => usize::from(count.ilog10() != (count - 1).ilog10()),
                };
                if old < rows.len() {
                    bytes += json_bytes(&rows[old]) + usize::from(old > 0);
                }
                let following = jobs.next();
                let needed = bytes + if following.is_none() { 4 } else { 3 + next.ilog10() as usize };
                if needed > limit {
                    if runs && bytes + 4 <= limit {
                        fallback
                            .get_or_insert_with(|| (positions.len(), positions.last().cloned(), old, next - 1, needed));
                    } else {
                        let (cursor, keep, required) = if let Some((len, last, keep, cursor, required)) = fallback {
                            positions.truncate(len);
                            if let Some(last) = last {
                                positions[len - 1] = last;
                            }
                            (cursor, keep, required)
                        } else {
                            (next - 1, old, needed)
                        };
                        if positions.is_empty() {
                            return Err(format!("First receipt needs {required} bytes. Increase max_bytes."));
                        }
                        rows.truncate(keep);
                        page["next_cursor"] = cursor.to_string().into();
                        break;
                    }
                }
                push_receipt(&mut positions, value, count);
                let Some(following) = following else { break };
                id = following;
            }
        } else {
            while let Some(id) = jobs.next() {
                let value = position(lookup_id(&mut buffer, prefix, id), &mut rows);
                let count = if runs { receipt_repeat(&positions, &value) } else { 1 };
                push_receipt(&mut positions, value, count);
            }
        }
        page["positions"] = Value::Array(positions);
    }
    page["rows"] = Value::Array(rows);
    Ok(page)
}
