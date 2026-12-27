use super::*;

pub(in crate::mcp) struct QuoteRow(pub(super) Value, pub(super) Option<Rc<Vec<String>>>);

#[derive(Default)]
pub(super) struct QuoteSize {
    shared: Vec<(Rc<Vec<String>>, usize)>,
}

impl QuoteSize {
    pub(super) fn bytes(&mut self, row: &QuoteRow) -> usize {
        let Some(offers) = &row.1 else { return json_bytes(row) };
        let Some(need) = row.0["need"].as_str() else { return json_bytes(row) };
        let extra = match self.shared.iter().rev().find(|(known, _)| Rc::ptr_eq(known, offers)) {
            Some((_, n)) => *n,
            _ => {
                let n = json_bytes(offers.as_ref()) - 2;
                self.shared.push((offers.clone(), n));
                n
            }
        };
        debug_assert!(row.0["offers"].as_array().is_some_and(Vec::is_empty));
        json_bytes(&row.0) + extra + (json_bytes(&need) - 2) * offers.len()
    }
}

impl From<Value> for QuoteRow {
    fn from(value: Value) -> Self {
        Self(value, None)
    }
}
impl serde::Serialize for QuoteRow {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        enum Lines<'a> {
            Joined(&'a str),
            Shared(&'a str, &'a [String]),
        }
        impl serde::Serialize for Lines<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeSeq;
                match self {
                    Self::Joined(text) => serializer.collect_seq(text.split('\n')),
                    Self::Shared(need, offers) => {
                        let mut seq = serializer.serialize_seq(Some(offers.len()))?;
                        let mut line = format!("offer {need}");
                        let prefix = line.len();
                        for offer in *offers {
                            line.truncate(prefix);
                            line.push_str(&offer["offer ".len()..]);
                            seq.serialize_element(&line)?;
                        }
                        seq.end()
                    }
                }
            }
        }
        let lines = if let Some(offers) = &self.1 {
            Lines::Shared(self.0["need"].as_str().unwrap(), offers)
        } else if let Some(text) = self.0.get("offers").and_then(Value::as_str) {
            Lines::Joined(text)
        } else {
            return self.0.serialize(serializer);
        };
        let fields = self.0.as_object().unwrap();
        let mut map = serializer.serialize_map(Some(fields.len()))?;
        for (key, value) in fields {
            if key == "offers" {
                map.serialize_entry(key, &lines)?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}
pub(super) fn factor_offers(rows: &mut [QuoteRow]) {
    let mut plans = std::collections::HashMap::new();
    let mut links = Vec::new();
    let mut sources = Vec::<(&Rc<Vec<String>>, usize)>::new();
    for (i, QuoteRow(row, shared)) in rows.iter().enumerate() {
        let Some(need) = row["need"].as_str() else { continue };
        if let Some(offers) = shared
            && let Some((_, index)) = sources.iter().rev().find(|(known, _)| Rc::ptr_eq(known, offers))
        {
            links.push((i, *index));
            continue;
        }
        fn suffix<'a>(line: &'a str, need: &str) -> Option<&'a str> {
            line.strip_prefix("offer ")?.strip_prefix(need)?.strip_prefix('.')
        }
        let parts: Option<Vec<&str>> = if let Some(offers) = shared {
            offers.iter().map(|line| line.strip_prefix("offer .")).collect()
        } else if let Some(lines) = row["offers"].as_str() {
            lines.split('\n').map(|s| suffix(s, need)).collect()
        } else {
            row["offers"].as_array().and_then(|lines| lines.iter().map(|s| suffix(s.as_str()?, need)).collect())
        };
        let Some(parts) = parts.filter(|p| !p.is_empty()) else { continue };
        let index = *plans.entry(parts).or_insert(i);
        if let Some(offers) = shared {
            sources.push((offers, index));
        }
        if index != i {
            links.push((i, index));
        }
    }
    for (i, index) in links {
        let QuoteRow(row, shared) = &mut rows[i];
        *shared = None;
        row.as_object_mut().unwrap().remove("offers");
        row["offer_source"] = index.into();
    }
}

pub(super) fn pick_quote(
    items: &[QuoteRow],
    positions: &[u8],
    mut fields: Value,
    policy: &Value,
) -> Result<Payload, String> {
    let payer = policy["payer"].as_str().unwrap();
    let sellers: std::collections::HashSet<_> =
        policy["sellers"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let reserve = policy["reserve"].as_u64().unwrap();
    let max_cost = policy["max_cost"].as_u64().unwrap();
    let max_stake = policy["max_stake"].as_u64().unwrap();
    let approved = |line: &str| {
        !line.starts_with("offer ") || line.split(' ').nth(4).is_some_and(|s| s != payer && sellers.contains(s))
    };
    let mut best = None;
    let mut eligible = 0;
    let mut errors = 0;
    let mut permissions = std::collections::HashMap::new();
    for (index, row) in items.iter().enumerate() {
        let q = &row.0;
        if q.get("error").is_some() {
            errors += 1;
            if fields.get("blocked_input").is_none()
                && let Some((reason @ ("input_pending" | "input_mismatch"), order)) =
                    q["error"].as_str().and_then(|s| s.split_once(' '))
            {
                fields["blocked_input"] = json!({"need":q["id"], "reason":reason, "order":order});
            }
            continue;
        }
        let cost = q["cost"].as_u64().unwrap();
        let stake = q["stake"].as_u64().unwrap();
        if q["payer"] != payer
            || !q["quote_id"].is_string()
            || q["warnings"].as_array().is_none_or(|all| all.iter().any(market::flags_seller))
            || cost > max_cost
            || stake > max_stake
            || q["balance"]
                .as_u64()
                .and_then(|n| n.checked_sub(cost))
                .and_then(|n| n.checked_sub(stake))
                .is_none_or(|n| n < reserve)
        {
            continue;
        }
        let permitted = if let Some(offers) = &row.1 {
            *permissions.entry(Rc::as_ptr(offers)).or_insert_with(|| offers.iter().all(|s| approved(s)))
        } else if let Some(lines) = q["offers"].as_str() {
            lines.split('\n').all(approved)
        } else {
            q["offers"].as_array().is_some_and(|lines| lines.iter().all(|s| s.as_str().is_some_and(approved)))
        };
        if permitted {
            eligible += 1;
            let rank = (cost, stake);
            if best.as_ref().is_none_or(|(price, _, _)| rank < *price) {
                best = Some((rank, index, row));
            }
        }
    }
    fields["eligible"] = eligible.into();
    fields["errors"] = errors.into();
    fields["winner"] = Value::Null;
    if let Some(((cost, stake), index, row)) = best {
        let winner = serde_json::to_value(row).map_err(|e| e.to_string())?;
        let pinned: std::collections::BTreeSet<_> = winner["offers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s.as_str()?.strip_prefix("offer ")?.split(' ').nth(3))
            .collect();
        fields["guard"] = json!({"cost":cost,"stake":stake,"reserve":reserve,"sellers":pinned});
        fields["index"] = positions.iter().position(|&i| i as usize == index).unwrap().into();
        fields["winner"] = winner;
    }
    Ok(Payload::Plain(fields))
}

pub(in crate::mcp) struct OrderedQuotes(pub(super) Vec<QuoteRow>, pub(super) Vec<u8>);

impl serde::Serialize for OrderedQuotes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.1.iter().map(|&i| &self.0[i as usize]))
    }
}

pub(super) fn quote_rows<T: Into<QuoteRow>>(
    ids: &[Value],
    compact: bool,
    fields: Value,
    mut query: impl FnMut(&str) -> Result<T, String>,
) -> Result<Payload, String> {
    let mut distinct = std::collections::HashMap::with_capacity(ids.len());
    let mut items = Vec::new();
    let mut positions = Vec::with_capacity(ids.len());
    let mut sizes = QuoteSize::default();
    let mut bytes = 1;
    for key in ids {
        let id = key.as_str().ok_or("expected a need ID")?;
        let (index, size) = match distinct.get(id).copied() {
            Some((index, size)) => (index, if compact { 0 } else { size }),
            None => {
                let row = query(id).map(Into::into).unwrap_or_else(|error| json!({"id":id,"error":error}).into());
                let entry = (u8::try_from(items.len()).map_err(|_| "too many quotes")?, sizes.bytes(&row) + 1);
                distinct.insert(id, entry);
                items.push(row);
                entry
            }
        };
        bytes += size;
        if bytes > LIMIT + 1 {
            return Err("Combined items exceed 1 MiB. Request fewer IDs or use a single lookup.".into());
        }
        positions.push(index);
    }
    Ok(if compact {
        Payload::CompactQuotes { items, positions, fields }
    } else {
        Payload::Quotes { items: OrderedQuotes(items, positions), fields }
    })
}
