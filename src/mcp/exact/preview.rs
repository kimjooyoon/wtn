use super::*;

impl Plan<'_> {
    pub(super) fn preview(
        &self,
        orders: Box<dyn Iterator<Item = ExactOrder<'_>> + '_>,
        scanned: usize,
        costs: Option<Vec<Value>>,
        layout: Layout<'_>,
    ) -> Result<Preview, String> {
        let Self { ledger, who, args, ref revision, prepare, limit, budget, unit, minimum, floor, reusable, .. } =
            *self;
        let Layout { prefix, packed, row, slot, review } = layout;
        let range = args["range_ids"] == true;
        let commit = args["commit_revision"].as_str();
        let day = ledger.day;
        let group_ranges = review.is_some();
        let from_events = group_ranges || (range && (prepare || commit.is_some()));
        let total = orders.size_hint().1.unwrap_or(limit);
        let mut totals = if costs.is_some() { Vec::with_capacity(total) } else { Vec::new() };
        let mut count = 0usize;
        let summary = args["summary"] == true;
        let compact = args["compact"] == true;
        let mut event_bytes = 0;
        let mut last_reward = 0;
        let mut ranked_bytes = 0;
        let mut next_event_bytes = None;
        let mut events = String::new();
        let (mut ids, mut sources) = (Vec::new(), Vec::new());
        let mut shared: Option<lines::Name> = None;
        let (mut id_text, mut source_text) = (String::new(), String::new());
        let (mut gross, mut fee, mut earned) = (0u64, 0u64, 0u64);
        let mut buffer = lines::Name::default();
        let mut paid_sources = ledger.paid_sources(who);
        let mut prefixes =
            (reusable && total >= 32 && scanned <= total * 4).then(|| Box::new(PrefixIndex::new(revision)));
        for (i, order) in orders.enumerate() {
            let (id, source, reward, amount, position) = match order {
                ExactOrder::Ranked((source, id, reward, amount, position)) => {
                    (Cow::Owned(id), Cow::Owned(source), reward, amount, position)
                }
                ExactOrder::Retained(key) => {
                    let id = key.resolve(&mut buffer);
                    let claim = proof_job(ledger, id, who)?;
                    let reward = claim.reward.split_fee().1.earned;
                    if reward <= floor {
                        break;
                    }
                    let source = paid_sources.lookup(claim.proof).ok_or("Retained proof unavailable")?;
                    (Cow::Borrowed(id), Cow::Borrowed(source), reward, claim.amount, 0)
                }
            };
            if costs.is_none() && reward <= unit {
                break;
            }
            let line_bytes = "reuse   \n".len() + id.len() + who.len() + source.len();
            if let Some(max) = budget {
                if ranked_bytes + line_bytes > max {
                    if reward > unit {
                        next_event_bytes = Some(line_bytes);
                    }
                    break;
                }
                ranked_bytes += line_bytes;
            }
            if costs.is_some() {
                totals.push(totals.last().copied().unwrap_or(0u64) + reward);
                if reward <= unit {
                    continue;
                }
            }
            count += 1;
            gross += amount;
            fee += deals::fee(amount);
            if let Some(index) = prefixes.as_mut() {
                index.record(i, position, amount, reward, line_bytes);
            }
            earned += reward;
            last_reward = reward;
            event_bytes += line_bytes;
            if event_bytes > LIMIT {
                return Err(format!("Reuse events exceed 1 MiB. Nothing published. Preview again with limit {}.", i));
            }
            if commit.is_some() || prepare {
                reserve_record(&mut events, line_bytes, i, total);
                events.push_str("reuse ");
                events.push_str(&id);
                events.push(' ');
                events.push_str(who);
                events.push(' ');
                events.push_str(&source);
                events.push('\n');
            }
            if summary {
                continue;
            }
            if compact || packed || range {
                if !from_events {
                    let suffix = &id[prefix.len()..];
                    reserve_record(&mut id_text, suffix.len() + 1, i, total);
                    if i != 0 {
                        id_text.push(' ');
                    }
                    id_text.push_str(suffix);
                }
                if (packed || range) && i == 0 {
                    shared = Some(source.into_owned());
                    continue;
                }
                if let Some(first) = &shared {
                    if first == source.as_ref() {
                        continue;
                    }
                    source_text.reserve_exact(i * (first.len() + 1));
                    for _ in 0..i {
                        source_text.push_str(first);
                        source_text.push(' ');
                    }
                    shared = None;
                } else if i != 0 {
                    source_text.push(' ');
                }
                reserve_record(&mut source_text, source.len() + 1, i, total);
                source_text.push_str(&source);
            } else {
                ids.push(Value::String(id.into_owned().into_string()));
                sources.push(Value::String(source.into_owned().into_string()));
            }
        }
        let facts = BatchTotals {
            count,
            scanned,
            gross,
            fee,
            earned,
            event_bytes: budget.map(|_| event_bytes),
            next_event_bytes,
        };
        let (mut result, cost, margin, eligible) = facts.render(row, who, revision, day, unit, minimum);
        let mut stored_range = None;
        let group_ids = group_ranges.then(|| {
            if let Some(ids) = ordered_range(published_ids(&events)) {
                if event_bytes >= 4096
                    && let Some(source) = &shared
                {
                    stored_range = Some(Box::new(RangeEvents {
                        review: review.filter(|_| count == scanned).map(|(maker, position)| RangeReview {
                            maker: maker.clone(),
                            position,
                            facts,
                            lowest: last_reward,
                        }),
                        ids: ids.clone(),
                        source: source.to_string(),
                    }));
                }
                return ids;
            }
            let mut ids = json!({"prefix":prefix});
            ids["suffixes"] = joined_ids(published_ids(&events).map(|id| &id[prefix.len()..]));
            ids
        });
        if let Value::Array(fields) = &mut result {
            fields.extend([scanned.into(), slot.unwrap().into()]);
            if let Some(ids) = group_ids {
                fields.push(ids);
            } else {
                fields.extend([prefix.into(), id_text.into()]);
            }
            if let Some(source) = shared {
                fields.extend([source.into_string().into(), Value::Null]);
            } else {
                fields.extend([Value::Null, source_text.into()]);
            }
        } else if summary {
            result["count"] = json!(count);
        } else if packed || range {
            if let Some(ids) = group_ids {
                result["ids"] = ids;
            } else if packed {
                result["prefix"] = Value::String(prefix);
                result["suffixes"] = Value::String(id_text);
            } else if from_events {
                result["ids"] = published_names(&events, true);
            } else {
                result["ids"] = ordered_range(id_text.split(' ')).unwrap_or(Value::String(id_text));
            }
            if let Some(source) = shared {
                result["source"] = Value::String(source.into_string());
            } else {
                result["sources"] = Value::String(source_text);
            }
        } else if compact {
            result["ids"] = Value::String(id_text);
            result["sources"] = Value::String(source_text);
        } else {
            result["ids"] = Value::Array(ids);
            result["sources"] = Value::Array(sources);
        }
        if let Some(costs) = costs {
            let mut comparison = json!({"limit":limit,"min_margin":minimum});
            compare_costs(Some(&mut comparison), costs, &totals, |_| minimum);
            result["comparison"] = comparison;
        }
        Ok(Preview { result, facts, cost, margin, eligible, events, event_bytes, last_reward, stored_range, prefixes })
    }
}
