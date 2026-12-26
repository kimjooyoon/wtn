use super::*;

impl Ranking {
    pub(in crate::mcp) fn page(
        &mut self,
        ledger: &deals::Ledger,
        who: &str,
        args: &Value,
        top: usize,
    ) -> Result<Value, String> {
        self.page_with_alternate(ledger, who, args, top, None, DEMAND_ID_BYTES)
    }

    pub(super) fn curve(
        &self,
        ledger: &deals::Ledger,
        who: &str,
        args: &Value,
        top: usize,
        policy: Option<&DemandPolicy>,
    ) -> Result<Value, String> {
        let cost = args["cost"].as_i64().unwrap();
        let count = |price: i64| self.thresholds.partition_point(|&v| v > price);
        let matched = count(cost);
        let limits = args["limit"].as_array();
        let only = policy.is_some() || args["winner_only"] == true;
        let mut sums = [0i128; DEMAND_LIMIT + 1];
        let cap = if policy.is_some() || limits.is_some() { DEMAND_LIMIT } else { top };
        for (i, &threshold) in self.thresholds.iter().take(cap).enumerate() {
            sums[i + 1] = sums[i] + i128::from(threshold);
        }
        let size = if only { 0 } else { args["costs"].as_array().unwrap().len() };
        let mut counts = Vec::with_capacity(size);
        let mut margins = Vec::with_capacity(size);
        let mut best = 0;
        let mut winner = None;
        let width = policy_size(args, policy);
        let mut winners = Vec::new();
        let saved = policy.into_iter().flat_map(|p| p.choices.iter().map(|c| c.terms()));
        let supplied = policy.is_none().then(|| demand_choices(args)).into_iter().flatten();
        for (i, price, limit) in saved.chain(supplied) {
            let hits = if only {
                let prefix = &self.thresholds[..limit.min(self.thresholds.len())];
                if prefix.last().is_some_and(|&v| v > price) {
                    prefix.len()
                } else {
                    prefix.partition_point(|&v| v > price)
                }
            } else {
                count(price)
            };
            let n = hits.min(limit);
            let margin = u64::try_from(sums[n] - n as i128 * i128::from(price)).map_err(|_| "Margin overflow")?;
            if !only {
                counts.push(hits);
                margins.push(margin);
            } else if margin > best {
                best = margin;
                winner = Some((i, price, limit, n));
            }
            if width.is_some_and(|w| (i + 1).is_multiple_of(w)) {
                winners.push(winner.take().map_or(Value::Null, |(index, _, _, count)| json!([index, count, best])));
                best = 0;
            }
        }
        let mut page = json!({"day":ledger.day,"who":who,"cost":cost,"matched":matched,"groups":self.total,
                "assigned_only":self.assigned_only});
        if width.is_some() {
            page["winners"] = winners.into();
        } else if only {
            page["winner"] = winner.map_or(
                Value::Null,
                |(i, price, limit, n)| json!({"index":i,"cost":price,"limit":limit,"count":n,"margin":best}),
            );
        } else {
            page["limit"] = limits.map_or_else(|| top.into(), |_| args["limit"].clone());
            page["matched_by_cost"] = counts.into();
            page["margin_by_cost"] = margins.into();
        }
        if json_bytes(&page) > LIMIT / 2 {
            return Err("Demand curve too large.".into());
        }
        Ok(page)
    }

    pub(super) fn page_with_alternate(
        &mut self,
        ledger: &deals::Ledger,
        who: &str,
        args: &Value,
        top: usize,
        alternate: Option<&mut Ranking>,
        id_limit: usize,
    ) -> Result<Value, String> {
        if args["curve_only"] == true {
            return self.curve(ledger, who, args, top, None);
        }
        let cost = args["cost"].as_i64().unwrap();
        let include_ids = args["include_ids"] == true;
        let packed = args["packed"] == true;
        let count = |price: i64| self.thresholds.partition_point(|&v| v > price);
        let matched = if self.screened { count(cost) } else { self.total };
        let n = if top == 0 { matched } else { matched.min(top) };
        let mut missing = std::collections::BTreeMap::new();
        let mut room = id_limit;
        if include_ids {
            let max_bytes = if packed { LIMIT } else { LIMIT / 2 };
            let mut bytes = 0;
            let mut remaining = [0, 0];
            let mut most = 0;
            for (i, (proof, g)) in self.rows.iter().take(DEMAND_LIMIT).enumerate() {
                if let Some(ids) = &g.ids {
                    room -= ids.capacity();
                    if i >= n {
                        continue;
                    }
                    bytes += OrderIds::bytes(&ids.assigned, g.assigned_count)
                        + OrderIds::bytes(&ids.open, g.orders - g.assigned_count);
                    if bytes > max_bytes {
                        return Err("Demand IDs too large. Reduce limit or page with plan_work.".into());
                    }
                } else if i < n {
                    missing.insert(proof.clone(), OrderIds::default());
                    remaining[0] += g.orders - g.assigned_count;
                    remaining[1] += g.assigned_count;
                    most = most.max(g.most);
                }
            }
            for (assigned, mut remaining) in [false, true].into_iter().zip(remaining) {
                if remaining == 0 {
                    continue;
                }
                for (id, proof) in ledger.proof_ids(who, assigned, most) {
                    let Some(ids) = missing.get_mut(proof) else { continue };
                    bytes += id.len() + 3;
                    if bytes > max_bytes {
                        return Err("Demand IDs too large. Reduce limit or page with plan_work.".into());
                    }
                    ids.push(&id, assigned);
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
            }
        }
        let mut reserved = if missing.is_empty() { 0 } else { alternate.as_deref().map_or(0, Ranking::id_bytes) };
        let mut evict = alternate.into_iter().flat_map(|other| other.rows.iter_mut().rev());
        let mut items = Vec::with_capacity(n);
        for (proof, g) in &mut self.rows[..n] {
            let rules = ledger.rules(proof).ok_or("Missing text rules")?;
            let mut item = json!({"proof":proof,"rules":rules,"payers":g.accounts,
            "gross":g.gross,"fee":g.fee,"net":g.gross-g.fee,"earned":g.earned,
            "margin":g.earned-cost,"assigned_margin":g.assigned_earned-cost,
            "margin_without_largest_payer":g.earned-g.largest-cost});
            if top == 0 {
                item["earned_by_payer"] = Value::Object(
                    g.payers.map().iter().map(|(name, (value, _))| (name.to_string(), json!(value))).collect(),
                );
            } else {
                item["assigned"] = json!(g.assigned_count);
                item["open"] = json!(g.orders - g.assigned_count);
                item["paying_accounts"] = json!(g.paying);
            }
            if top == 0 || include_ids {
                let mut fresh = missing.remove(proof.as_str());
                if let Some(ids) = &mut fresh {
                    OrderIds::compact(&mut ids.assigned);
                    OrderIds::compact(&mut ids.open);
                }
                let ids = fresh.as_ref().or(g.ids.as_deref()).ok_or("Missing demand IDs")?;
                item["assigned_ids"] = OrderIds::render(&ids.assigned, g.assigned_count, packed)?;
                item["open_ids"] = OrderIds::render(&ids.open, g.orders - g.assigned_count, packed)?;
                if let Some(ids) = fresh
                    && ids.capacity() <= room
                {
                    room -= ids.capacity();
                    while reserved > room {
                        let (_, old) = evict.next().ok_or("Inconsistent demand ID budget")?;
                        if let Some(ids) = old.ids.take() {
                            reserved -= ids.capacity();
                        }
                    }
                    g.ids = Some(Box::new(ids));
                }
            }
            items.push(item);
        }
        let mut page = json!({"day":ledger.day,"who":who,"cost":cost,"scanned":self.scanned,"skipped":self.skipped});
        page["items"] = Value::Array(items);
        if self.assigned_only {
            page["assigned_only"] = json!(true);
        }
        if !self.programs.is_empty() {
            page["programs"] = json!({"groups":self.programs.len(),"orders":self.programs.values().sum::<usize>(),
                "undeclared":["input","environment","verdict_version"]});
        }
        if top == 0 {
            page["next_cursor"] = json!(self.next);
        } else {
            page["groups"] = json!(self.total);
            if self.screened {
                page["matched"] = json!(matched);
                if let Some(costs) = args["costs"].as_array() {
                    page["matched_by_cost"] = costs.iter().map(|c| Value::from(count(c.as_i64().unwrap()))).collect();
                }
            }
        }
        if json_bytes(&page) > LIMIT / 2 {
            return Err(if top == 0 {
                "Plan response too large. Reduce scan."
            } else if include_ids {
                "Demand IDs too large. Reduce limit or page with plan_work."
            } else {
                "Demand response too large. Reduce limit."
            }
            .into());
        }
        Ok(page)
    }
}
