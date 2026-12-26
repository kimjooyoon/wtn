use super::*;

fn pending<'a>(peers: (&'a [Session], &'a [Session])) -> impl Iterator<Item = &'a Prepared> {
    peers.0.iter().chain(peers.1).filter_map(|s| s.pending.as_deref())
}

impl Plan<'_> {
    pub(super) fn share(
        &mut self,
        session: &mut Session,
        peers: (&[Session], &[Session]),
        previous: Option<&Prepared>,
        declined: Option<&Rc<BatchSummary>>,
        saved: Option<&SavedPolicy>,
    ) -> Option<Value> {
        let Self {
            ledger, who, ref revision, groupable, rank_limit, budget, unit, minimum, reuse_range, reusable, ..
        } = *self;
        let batches = || previous.into_iter().chain(pending(peers));
        if reuse_range {
            for batch in batches() {
                let (Some(selection), Some(summary)) = (&batch.events.range, &batch.summary) else { continue };
                if batch.revision != *revision
                    || summary.limit != rank_limit
                    || summary.budget != budget
                    || summary.unit != unit
                {
                    continue;
                }
                let (mut result, cost, _, eligible) = summary.totals.preview(who, revision, ledger.day, unit, minimum);
                result["ids"] = selection.ids.clone();
                result["source"] = json!(selection.source);
                if eligible {
                    let ticket = exact_ticket(revision, unit, minimum, &batch.events.hash, session, groupable);
                    result["ticket"] = json!(ticket);
                    session.pending = Some(Box::new(Prepared {
                        count: batch.count,
                        groupable,
                        group: None,
                        settlement: Settlement::review(ledger, who, &summary.totals),
                        retained: None,
                        ticket: ticket.into_boxed_str(),
                        revision: std::mem::take(&mut self.revision),
                        cost: cost as i64,
                        end: batch.end,
                        events: batch.events.clone(),
                        summary: Some(summary.clone()),
                    }));
                }
                return Some(result);
            }
        }
        if reusable {
            let mut prepare_summary = |events: Rc<BatchEvents>, summary: Rc<BatchSummary>, end: usize, terms: Terms| {
                let (_, price, required) = terms;
                let mut result = summary.render(who, ledger.day, terms, saved.is_some());
                if result["eligible"] != true {
                    session.declined = Some(summary);
                    return result;
                }
                let ticket = exact_ticket(revision, price, required, &events.digest(end), session, groupable);
                result["ticket"] = json!(ticket);
                session.pending = Some(Box::new(Prepared {
                    count: summary.totals.count.try_into().expect("bounded preview count"),
                    groupable,
                    group: None,
                    settlement: Settlement::review(ledger, who, &summary.totals),
                    retained: None,
                    ticket: ticket.into_boxed_str(),
                    revision: revision.clone(),
                    cost: result["cost"].as_i64().unwrap(),
                    events,
                    end,
                    summary: Some(summary),
                }));
                result
            };
            let mut rising = 0usize;
            for batch in batches() {
                if batch.revision != *revision || batch.events.range.is_some() {
                    continue;
                }
                let Some(summary) = &batch.summary else { continue };
                if summary.budget == budget
                    && summary.limit < rank_limit
                    && summary.limit + 256 >= rank_limit
                    && summary.totals.count == summary.limit
                    && summary.totals.scanned <= summary.limit * 4
                    && summary.totals.earned == summary.totals.gross - summary.totals.fee
                    && batch.end == batch.events.text.len()
                {
                    rising += 1;
                    continue;
                }
                let (summary, end, terms) = if summary.covers(rank_limit, budget) {
                    let Some(terms) = summary.reprice(unit, minimum, saved) else { continue };
                    (summary.clone(), batch.end, terms)
                } else if saved.is_none()
                    && summary.budget == budget
                    && summary.totals.count >= 32
                    && summary.totals.scanned <= summary.totals.count * 4
                    && (rank_limit < summary.totals.count || batch.end < batch.events.text.len())
                    && let Some((shorter, end)) = batch.events.prefix(revision, rank_limit, budget, (unit, minimum))
                {
                    (shorter, end, (0, unit, minimum))
                } else {
                    continue;
                };
                return Some(prepare_summary(batch.events.clone(), summary, end, terms));
            }
            for summary in declined.into_iter().chain(peers.0.iter().chain(peers.1).filter_map(|s| s.declined.as_ref()))
            {
                if summary.covers(rank_limit, budget)
                    && summary.revision == *revision
                    && let Some(terms) = summary.reprice(unit, minimum, saved)
                {
                    let result = summary.render(who, ledger.day, terms, saved.is_some());
                    if result["eligible"] == true {
                        break;
                    }
                    session.declined = Some(summary.clone());
                    return Some(result);
                }
            }
            if rising >= 2
                && rising.is_power_of_two()
                && saved.is_none()
                && (32..32768).contains(&rank_limit)
                && let Some(events) = BatchEvents::ahead(ledger, who, revision, unit, rank_limit, budget)
                && let Some((summary, end)) = events.prefix(revision, rank_limit, budget, (unit, minimum))
            {
                return Some(prepare_summary(Rc::new(events), summary, end, (0, unit, minimum)));
            }
        }

        None
    }

    pub(super) fn prepare(
        self,
        session: &mut Session,
        peers: (&[Session], &[Session]),
        preview: Preview,
        selection: Option<usize>,
        from_retained: bool,
    ) -> Result<Value, String> {
        let Self {
            ledger,
            who,
            args,
            revision,
            groupable,
            limit,
            rank_limit,
            budget,
            unit,
            minimum,
            reuse_range,
            reusable,
            ..
        } = self;
        let Preview {
            mut result,
            facts,
            eligible,
            cost,
            mut events,
            event_bytes,
            last_reward,
            stored_range,
            prefixes,
            ..
        } = preview;
        let count = facts.count;
        let range = args["range_ids"] == true;
        let settlement = if eligible { Settlement::review(ledger, who, &facts) } else { None };
        (session.pending, session.declined) = (None, None);
        let compress =
            range && eligible && event_bytes >= 4096 && result["ids"].is_object() && result["source"].is_string();
        let summary = (reusable || (reuse_range && compress)).then(|| {
            Rc::new(BatchSummary {
                limit: rank_limit,
                budget,
                policy: args["policy"].as_str().map(|token| (token.to_owned(), selection.unwrap())),
                totals: facts,
                revision: revision.clone(),
                unit,
                minimum,
                last_reward,
            })
        });
        if !eligible {
            session.declined = summary;
            return Ok(result);
        }
        let hash = deals::hash(events.as_bytes());
        let ticket = exact_ticket(&revision, unit, minimum, &hash, session, groupable);
        debug_assert_eq!(events.len(), event_bytes);
        let range = stored_range.or_else(|| {
            compress.then(|| {
                events = String::new();
                Box::new(RangeEvents {
                    review: None,
                    ids: result["ids"].clone(),
                    source: result["source"].as_str().unwrap().to_owned(),
                })
            })
        });
        let events = pending(peers)
            .find(|b| b.events.hash == hash && b.events.range == range && b.events.text == events)
            .map(|b| b.events.clone())
            .unwrap_or_else(|| Rc::new(BatchEvents { text: events, range, hash, prefixes }));
        if let Value::Array(fields) = &mut result {
            fields.push(Value::String(ticket.clone()));
        } else {
            result["ticket"] = Value::String(ticket.clone());
        }
        session.pending = Some(Box::new(Prepared {
            count: count.try_into().map_err(|_| "Preview count out of range")?,
            groupable,
            group: None,
            settlement,
            retained: if from_retained {
                Some(RetainedBatch {
                    unit,
                    minimum,
                    limit: u16::try_from(limit)
                        .ok()
                        .and_then(std::num::NonZeroU16::new)
                        .ok_or("Invalid retained limit")?,
                    budget: budget
                        .map(|n| {
                            u32::try_from(n)
                                .ok()
                                .and_then(std::num::NonZeroU32::new)
                                .ok_or("Invalid retained event budget")
                        })
                        .transpose()?,
                })
            } else {
                None
            },
            ticket: ticket.into_boxed_str(),
            revision,
            events,
            end: event_bytes,
            summary,
            cost: cost as i64,
        }));
        if args["range_groups"] == true
            && let Some(groups) = result["ids"].as_str().and_then(ordered_groups)
        {
            result["ids"] = groups;
        }
        Ok(result)
    }
}
