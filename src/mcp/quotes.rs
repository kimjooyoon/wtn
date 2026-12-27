#[cfg(test)]
mod cache;
#[cfg(test)]
mod policy;
mod rows;
#[cfg(test)]
mod sharing;

use super::*;
#[cfg(test)]
use rows::QuoteSize;
pub(super) use rows::{OrderedQuotes, QuoteRow};
use rows::{factor_offers, pick_quote, quote_rows};

type PackedQuote = Result<Box<str>, Box<str>>;

#[derive(Default)]
pub(super) struct Quotes {
    reader: Option<lines::Name>,
    scope: Option<Box<str>>,
    needs: String,
    deals: String,
    entries: std::collections::VecDeque<(Box<str>, PackedQuote, u64)>,
    bytes: usize,
    aliases: Vec<u8>,
    picked: Option<(Box<str>, Box<str>)>,
}

impl Quotes {
    fn make_room(&mut self, size: usize, capacity: usize) -> bool {
        if self.bytes + self.aliases.len() + size <= capacity && self.entries.len() < 256 {
            return false;
        }
        self.aliases.clear();
        while self.bytes + size > capacity || self.entries.len() >= 256 {
            let (key, old, _) = self.entries.pop_front().unwrap();
            self.bytes -= key.len() + old.as_deref().unwrap_or_else(|e| e).len();
        }
        true
    }

    fn unpack(entry: &PackedQuote) -> Result<Cow<'_, str>, String> {
        let text = entry.as_deref().map_err(|e| e.to_string())?;
        if text.starts_with(delivery::PREFIX) {
            delivery::decode(text).map(Cow::Owned)
        } else {
            Ok(Cow::Borrowed(text))
        }
    }

    fn alias(&self, id: &str) -> Option<(usize, Option<&str>)> {
        let mut rows = self.aliases.as_slice();
        while let [index, len, rest @ ..] = rows {
            let (digest, len, rest) = if *len == 0 {
                let (digest, tail) = rest.split_at(64);
                (Some(std::str::from_utf8(digest).ok()?), tail[0], &tail[1..])
            } else {
                (None, *len, rest)
            };
            let (name, tail) = rest.split_at(len as usize);
            if name == id.as_bytes() {
                return Some((*index as usize, digest));
            }
            rows = tail;
        }
        None
    }

    #[cfg(test)]
    fn answer(&mut self, m: &mut Market, args: &Value, slots: usize) -> Result<Value, String> {
        self.payload(m, args, slots, None).map(|v| serde_json::to_value(v).unwrap())
    }

    #[cfg(test)]
    pub(super) fn payload(
        &mut self,
        m: &mut Market,
        args: &Value,
        slots: usize,
        buyer: Option<(&str, &mut u64, Option<u64>)>,
    ) -> Result<Payload, String> {
        self.payload_as(m, args, slots, buyer.as_ref().map(|v| v.0), buyer)
    }

    pub(super) fn payload_as(
        &mut self,
        m: &mut Market,
        args: &Value,
        slots: usize,
        reader: Option<&str>,
        buyer: Option<(&str, &mut u64, Option<u64>)>,
    ) -> Result<Payload, String> {
        let (doc, needs) = m.needs.read_versioned()?;
        let (ledger, deals) = m.deals.read_versioned()?;
        let limit = buyer.as_ref().and_then(|b| b.2);
        let buyer = buyer.map(|(who, remaining, limit)| {
            if let Some(cap) = limit {
                *remaining = cap.saturating_sub(ledger.committed(who));
            }
            (who, *remaining)
        });
        let pick = args.get("pick");
        let approved = pick.filter(|p| p["search_approved"] == true).map(|p| {
            let mut sellers: Vec<String> =
                p["sellers"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect();
            sellers.sort_unstable();
            sellers.dedup();
            market::Approved {
                sellers,
                max_cost: p["max_cost"].as_u64().unwrap(),
                max_stake: p["max_stake"].as_u64().unwrap(),
            }
        });
        let funding = approved.as_ref().map(|approved| market::Funding {
            approved,
            reserve: args["pick"]["reserve"].as_u64().unwrap(),
            allowance: buyer.map(|(_, left)| left),
        });
        let pinned = m.named.pin.is_some();
        let scope = approved.as_ref().map(|_| {
            deals::hash(&serde_json::to_vec(&(buyer, limit, pick, pinned.then(pinned_review))).unwrap())
                .into_boxed_str()
        });
        if self.needs != needs || self.deals != deals || self.scope != scope || self.reader.as_deref() != reader {
            *self = Self { scope, needs, deals, reader: reader.map(Into::into), ..Self::default() };
        }
        let mut fields = Value::Null;
        let check = args["needs"].get("check").and_then(Value::as_str);
        if check.is_some() || args["shared"] == true {
            let snapshot = deals::hash(
                &serde_json::to_vec(&("quote-snapshot-v2", &self.needs, &self.deals, buyer, reader)).unwrap(),
            );
            if let Some(token) = check {
                return Ok(Payload::Plain(if token == snapshot {
                    json!({"valid":true,"snapshot":snapshot})
                } else {
                    json!({"valid":false})
                }));
            }
            fields["snapshot"] = snapshot.into();
        }
        if let Some(since) = args["since"].as_str() {
            let version = if args["factor"] == true { "factored-quotes-v1" } else { "quotes-v1" };
            let key = (version, &self.needs, &self.deals, buyer, reader, &args["needs"], args["compact"] == true);
            let revision = if let Some(scope) = &self.scope {
                deals::hash(&serde_json::to_vec(&("approved-v2", key, scope)).unwrap())
            } else if let Some(pick) = pick {
                deals::hash(&serde_json::to_vec(&("pick-v1", key, pick)).unwrap())
            } else {
                deals::hash(&serde_json::to_vec(&key).unwrap())
            };
            let same = since == revision;
            fields["revision"] = revision.into();
            if same {
                fields["unchanged"] = true.into();
                return Ok(Payload::Plain(fields));
            }
        }
        let pick_key = || deals::hash(&serde_json::to_vec(&(buyer, args)).unwrap());
        if let Some((key, answer)) = &self.picked
            && pick.is_some()
            && **key == pick_key()
        {
            return serde_json::from_str(answer).map(Payload::Plain).map_err(|e| e.to_string());
        }
        self.picked = None;
        let capacity = 8192 * slots.min(16);
        let mut overflow = false;
        let mut pending = false;
        let batch = args["needs"].as_array().is_some_and(|ids| {
            args["compact"] == true || ids.len() == 1 || ids.windows(2).any(|pair| pair[0] != pair[1])
        });
        let share = batch && args["needs"].as_array().is_some_and(|ids| ids.len() > 1);
        type Plans = Vec<(usize, market::QuoteTemplate)>;
        let mut plans = Plans::new();
        let mut sellers = market::SellerChecks::new(ledger);
        sellers.restrict(reader);
        let mut joined = String::new();
        let source = |id: &str, index: usize, q: market::Quote, plans: &mut Plans, joined: &mut String| {
            if !share {
                return QuoteRow::from(q.render(id, batch));
            }
            match q.template(id) {
                Ok(plan) => {
                    let (value, offers) = plan.render(id, None, joined);
                    plans.push((index, plan));
                    QuoteRow(value, Some(offers))
                }
                Err(q) => QuoteRow::from(q.render(id, batch)),
            }
        };
        let mut quote = |id: &str| {
            plans.retain(|(_, plan)| plan.in_page());
            if let Some((index, (_, reply, _))) =
                self.entries.iter().enumerate().rev().find(|(_, (key, _, _))| key.as_ref() == id)
            {
                if let Some((_, plan)) = plans.iter().rev().find(|(i, _)| *i == index) {
                    let (value, offers) = plan.render(id, None, &mut joined);
                    return Ok(QuoteRow(value, Some(offers)));
                }
                let text = Self::unpack(reply)?;
                let saved: market::Quote = serde_json::from_str(&text).map_err(|e| e.to_string())?;
                if self.aliases.is_empty() {
                    return Ok(saved.render(id, batch).into());
                }
                return Ok(source(id, index, saved, &mut plans, &mut joined));
            }
            let mut render =
                |index: usize, next: Option<&needs::Statement>, cached: Option<&str>| -> Option<QuoteRow> {
                    let (old, packed, _) = &self.entries[index];
                    if batch {
                        let slot = plans.iter().rposition(|(i, _)| *i == index).unwrap_or(plans.len());
                        if slot == plans.len() {
                            let q: market::Quote = serde_json::from_str(&Self::unpack(packed).ok()?).ok()?;
                            if let Ok(plan) = q.template(old) {
                                plans.push((index, plan));
                            }
                        }
                        if let Some((_, plan)) = plans.get(slot)
                            && next.is_none_or(|n| plan.accepts(doc, ledger, old, n))
                        {
                            let (value, offers) = plan.render(id, cached, &mut joined);
                            return Some(QuoteRow(value, Some(offers)));
                        }
                    }
                    let text = Self::unpack(packed).ok()?;
                    let q = match next {
                        Some(n) => market::Quote::rebind(doc, ledger, old, n, &text)?,
                        None => market::Quote::renamed(old, id, &text)?,
                    };
                    Some(q.render(id, batch).into())
                };
            if let Some((index, cached)) = self.alias(id)
                && let Some(row) = render(index, None, cached)
            {
                return Ok(row);
            }
            let mut tag = 0;
            let shared = doc.get(id, |n, _| {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut hash = DefaultHasher::new();
                (n.by, &n.has, &n.wants, n.liked, n.every).hash(&mut hash);
                tag = hash.finish();
                let (index, _) =
                    self.entries.iter().enumerate().rev().find(|(_, (_, value, key))| *key == tag && value.is_ok())?;
                Some((index, render(index, Some(n), None)?))
            });
            if let Some(Some((index, q))) = shared {
                let used = self.aliases.len() + id.len() + 2;
                let capacity = capacity.saturating_sub(self.bytes).min(6144);
                if let Ok(len @ 1..) = u8::try_from(id.len())
                    && used <= capacity
                {
                    self.aliases.push(index as u8);
                    if used + 65 <= capacity
                        && q.1.as_ref().is_some_and(|offers| offers.len() >= 64)
                        && let Some(digest) = q.0["quote_id"].as_str().filter(|s| s.len() == 64)
                    {
                        self.aliases.push(0);
                        self.aliases.extend_from_slice(digest.as_bytes());
                    }
                    self.aliases.push(len);
                    self.aliases.extend_from_slice(id.as_bytes());
                }
                return Ok(q);
            }
            let reply = market::Quote::plan_with(doc, &mut sellers, id, funding);
            if let Err(why) = &reply
                && why.starts_with("input_pending ")
            {
                pending = true;
                return Err(why.clone());
            }
            let packed = reply
                .as_ref()
                .map(|q| {
                    let text = serde_json::to_string(q).unwrap();
                    let threshold = if share && slots == 1 { 4096 } else { 8192 };
                    if id.len() + text.len() > threshold
                        && id.len() < 8192
                        && let Ok(smaller) = delivery::encode(&text)
                        && smaller.len() < text.len()
                    {
                        smaller.into_boxed_str()
                    } else {
                        text.into_boxed_str()
                    }
                })
                .map_err(|e| Box::<str>::from(e.as_str()));
            let size = id.len() + packed.as_deref().unwrap_or_else(|e| e).len();
            if size <= 8192 {
                if self.make_room(size, capacity) {
                    plans.clear();
                    overflow = true;
                }
                self.bytes += size;
                self.entries.push_back((id.into(), packed, tag));
                return reply.map(|q| source(id, self.entries.len() - 1, q, &mut plans, &mut joined));
            }
            reply.map(|q| q.render(id, batch).into())
        };
        let mut quote = |id: &str| {
            let mut row = quote(id)?;
            if let Some((who, left)) = buyer {
                let q = &mut row.0;
                if q["payer"] != who {
                    return Err("different buyer".into());
                }
                if q["cost"]
                    .as_u64()
                    .and_then(|cost| left.checked_sub(cost))
                    .and_then(|n| n.checked_sub(q["stake"].as_u64()?))
                    .is_none()
                {
                    q["quote_id"] = Value::Null;
                    q["refused"] = "buyer budget exceeded".into();
                }
            }
            Ok(row)
        };
        if let Some(id) = args["need"].as_str() {
            quote(id).map(|row| Payload::Plain(row.0))
        } else {
            let mut page = quote_rows(
                args["needs"].as_array().unwrap(),
                pick.is_some() || args["compact"] == true,
                fields,
                quote,
            )?;
            if let Some(policy) = pick {
                let Payload::CompactQuotes { items, positions, fields } = page else { unreachable!() };
                if approved.is_some() && items.iter().any(|r| r.0["error"] == market::INCOMPLETE) {
                    let mut fields = fields;
                    fields["incomplete"] = true.into();
                    fields["winner"] = Value::Null;
                    return Ok(Payload::Plain(fields));
                }
                let mut result = pick_quote(&items, &positions, fields, policy)?;
                if let Some(approved) = approved
                    && let Payload::Plain(answer) = &mut result
                    && answer["winner"].is_object()
                {
                    let mut guard: market::BuyGuard =
                        serde_json::from_value(answer["guard"].take()).map_err(|err| err.to_string())?;
                    guard.approved = Some(approved);
                    let winner = &mut answer["winner"];
                    let binding = guard.binding(
                        winner["need"].as_str().unwrap(),
                        winner["payer"].as_str().unwrap(),
                        buyer.map(|(_, left)| (left, limit)),
                        &self.needs,
                        &self.deals,
                        pinned,
                    );
                    winner["quote_id"] = market::scoped_id(&binding, winner["quote_id"].as_str().unwrap()).into();
                    winner["approval"] = binding.into();
                    answer["guard"] = serde_json::to_value(guard).unwrap();
                }
                if (overflow || items.len() >= 32)
                    && !pending
                    && let Payload::Plain(answer) = &result
                {
                    let key = pick_key();
                    let size = key.len() + json_bytes(answer);
                    if size <= 8192 {
                        self.make_room(size, capacity);
                        self.picked = Some((key.into(), serde_json::to_string(answer).unwrap().into()));
                    }
                }
                return Ok(result);
            }
            if args["factor"] == true
                && let Payload::CompactQuotes { items, .. } = &mut page
            {
                factor_offers(items);
            }
            Ok(page)
        }
    }
}
