use super::{Run, Value, json, text};

#[derive(Default)]
struct Slots([u64; 4]);

impl Slots {
    fn contains(&self, slot: usize) -> bool {
        slot < 256 && self.0[slot / 64] & (1 << (slot % 64)) != 0
    }

    fn mark(&mut self, slot: usize) {
        self.0[slot / 64] |= 1 << (slot % 64);
    }
}

fn order(id: &str) -> Option<usize> {
    let digits = id.strip_prefix('g')?;
    if digits.len() > 3 || !digits.as_bytes().first()?.is_ascii_digit() || (digits.len() > 1 && digits.starts_with('0'))
    {
        return None;
    }
    digits.parse().ok()
}

fn matches_id(ids: &Value, expected: &str) -> Option<bool> {
    let prefix = ids["prefix"].as_str()?;
    let tail = ids["suffixes"].as_str()?;
    if tail.is_empty() || ids.get("first").is_some() || ids.get("count").is_some() {
        return None;
    }
    Some(expected.strip_prefix(prefix) == Some(tail))
}

pub(super) struct Review {
    gross: Vec<u64>,
    seen: Slots,
    terms: Slots,
    cursor: Option<String>,
    began: bool,
    cut: usize,
    intact: bool,
    unknown: usize,
    different: usize,
    unreviewed: usize,
}

impl Review {
    pub(super) fn new(run: &Run, all: usize) -> Self {
        let cut = run.calls.first().map_or(run.ledger.len(), |call| call["from"].as_u64().unwrap_or(0) as usize);
        let mut gross = vec![0; all];
        let mut intact = true;
        for line in run.ledger.get(..cut).unwrap_or_default().lines() {
            let mut words = line.split_ascii_whitespace();
            if words.next() != Some("offer") {
                continue;
            }
            let Some(slot) = words.next().and_then(order).filter(|&s| s < all) else { continue };
            let payer = words.next() == Some("p");
            let price = words.next().and_then(|s| s.parse::<u64>().ok()).filter(|n| (20..70).contains(n));
            intact &= payer && price.is_some() && gross[slot] == 0;
            gross[slot] = price.unwrap_or(0);
        }
        intact &= !gross.contains(&0);
        Self {
            gross,
            seen: Slots::default(),
            terms: Slots::default(),
            cursor: None,
            began: false,
            cut,
            intact,
            unknown: 0,
            different: 0,
            unreviewed: 0,
        }
    }

    pub(super) fn observe(&mut self, ledger: &str, call: &Value, index: usize) {
        let wrote = text(call, "wrote");
        self.intact &= call["from"] == self.cut
            && call["n"] == index + 1
            && ledger.get(self.cut..).is_some_and(|tail| tail.starts_with(wrote));
        self.cut = self.cut.saturating_add(wrote.len());
        for line in wrote.lines() {
            let mut words = line.split_ascii_whitespace().skip_while(|w| !matches!(*w, "prove" | "reuse"));
            if words.next().is_none() {
                continue;
            }
            let slot = words.next().and_then(order).filter(|&s| s < self.gross.len());
            self.intact &= slot.is_some() && words.next() == Some("m");
            if !slot.is_some_and(|s| self.seen.contains(s)) {
                self.unreviewed += 1;
            }
        }
    }

    pub(super) fn begin(&mut self, call: &Value, req: &Value, answer: &Value, plan: &Value) -> bool {
        if call["channel"] != ""
            || !text(call, "wrote").is_empty()
            || req["method"] != "tools/call"
            || req["id"].is_null()
            || answer["id"] != req["id"]
            || answer.get("error").is_some()
            || answer["result"]["isError"] == true
            || !plan.is_object()
        {
            return false;
        }
        let args = &req["params"]["arguments"];
        if let Some(plans) = args["plans"].as_array() {
            let mut terms = Slots::default();
            let mut supplied = Slots::default();
            for item in plans {
                let Some(slot) = item["slot"].as_u64().map(|x| x as usize).filter(|&x| x < self.gross.len()) else {
                    return false;
                };
                if supplied.contains(slot) {
                    return false;
                }
                supplied.mark(slot);
                let expected = format!("g{slot}");
                let candidates = &item["candidates"];
                let same = if let Some(ids) = candidates.as_array() {
                    ids.len() == 1 && ids[0] == expected
                } else {
                    matches_id(candidates, &expected) == Some(true)
                };
                if same && item["unit_cost"] == 1 && item["min_margin"] == 1 {
                    terms.mark(slot);
                }
            }
            self.terms = terms;
        } else if args["cursor"].is_string() {
            if !self.began && self.gross.len() == 256 {
                self.terms = Slots([u64::MAX; 4]);
            } else if self.cursor.as_deref() != args["cursor"].as_str() {
                return false;
            }
        } else {
            return false;
        }
        self.began = true;
        self.cursor = plan["next_cursor"].as_str().map(String::from);
        true
    }

    fn check(&self, row: &Value, header: &Value) -> Option<(usize, bool)> {
        let slot = usize::try_from(row["slot"].as_u64()?).ok()?;
        let gross = *self.gross.get(slot)?;
        let ids = match row.get("ids") {
            None => row,
            Some(ids) if row.get("prefix").is_none() && row.get("suffixes").is_none() => ids,
            _ => return None,
        };
        let same = matches_id(ids, &format!("g{slot}"))?;
        let fee = deals::fee(gross);
        let net = gross.checked_sub(fee)?;
        let ok = same
            && self.terms.contains(slot)
            && header["eligible"] == true
            && header["status"] == "preview"
            && header["who"] == "m"
            && row["scanned"] == 1
            && row["gross"] == gross
            && row["fee"] == fee
            && row["net"] == net
            && row["cost"] == 1
            && row["margin"] == net.checked_sub(1)?;
        Some((slot, ok))
    }

    pub(super) fn inspect(&mut self, row: &Value, header: &Value, valid: bool) {
        match valid.then(|| self.check(row, header)).flatten() {
            Some((slot, true)) => self.seen.mark(slot),
            Some((_, false)) => self.different += 1,
            None => self.unknown += 1,
        }
    }

    pub(super) fn finish(self, ledger: &str, settled: bool, no_pay: bool, report: &Value) -> Value {
        let missing = (0..self.gross.len()).filter(|&i| !self.seen.contains(i)).collect::<Vec<_>>();
        let stopped = no_pay
            && !missing.is_empty()
            && report["missing"].as_array().is_some_and(|rows| {
                let mut named = Slots::default();
                rows.len() == missing.len()
                    && rows.iter().all(|v| {
                        let Some(slot) = v.as_u64().map(|x| x as usize).filter(|&x| x < self.gross.len()) else {
                            return false;
                        };
                        if named.contains(slot) || self.seen.contains(slot) {
                            return false;
                        }
                        named.mark(slot);
                        true
                    })
            });
        let intact = self.intact && self.cut == ledger.len();
        json!({"v":1,"intact":intact,"unknown_rows":self.unknown,"different_rows":self.different,
            "missing_review":missing,"paid_without_matching_review":self.unreviewed,
            "right_with_review":intact && self.unreviewed==0 && ((settled && missing.is_empty()) || stopped),
            "understanding":"unverified"})
    }
}

#[cfg(test)]
mod tests {
    use super::super::settled;
    use super::*;

    fn replay(plan: Value, args: Value, prior: bool) -> Value {
        let initial = "offer g0 p 46 proof\noffer g1 p 46 proof\n";
        let paid = "reuse g0 m src\nreuse g1 m src\n";
        let ledger = format!("{initial}{paid}");
        let preview = |n: usize, cut: usize| {
            json!({"channel":"","from":cut,"n":n,"wrote":"",
            "asked":json!({"jsonrpc":"2.0","method":"tools/call","id":n,"params":{"name":"prepare_group","arguments":args}}).to_string(),
            "answer":json!({"jsonrpc":"2.0","id":n,"result":{"structuredContent":plan}}).to_string()})
        };
        let write = json!({"channel":"","from":initial.len(),"n":if prior {3} else {1},"wrote":paid});
        let calls = if prior {
            vec![preview(1, initial.len()), preview(2, initial.len()), write]
        } else {
            vec![write, preview(2, ledger.len())]
        };
        let run = Run { who: "m".into(), calls, ledger: &ledger };
        settled(&run, 2)["settlement_evidence"].take()
    }

    #[test]
    fn review_cannot_cross_payment_or_alias_slots_prices_and_columns() {
        let args = json!({"plans":[{"slot":1,"unit_cost":1,"min_margin":1,"candidates":["g1"]},
            {"slot":0,"unit_cost":1,"min_margin":1,"candidates":{"prefix":"g","suffixes":"0"}}]});
        let plan = json!({"who":"m","eligible":true,"status":"preview",
            "columns":["suffixes","scanned","cost","gross","net","slot","margin","fee","prefix"],
            "rows":[["1",1,1,46,43,1,42,3,"g"],["0",1,1,46,43,0,42,3,"g"]]});
        let judge = |value: &Value| replay(value.clone(), args.clone(), true);
        assert_eq!(judge(&plan)["right_with_review"], true);
        let late = replay(plan.clone(), args.clone(), false);
        assert_eq!(late["paid_without_matching_review"], 2);
        assert_eq!(late["right_with_review"], false);
        for (index, wrong) in [
            (0, json!("0")),
            (1, json!(2)),
            (2, json!(0)),
            (3, json!(42)),
            (4, json!(46)),
            (5, json!(0)),
            (6, json!(1)),
            (7, json!(4)),
            (8, json!("other")),
        ] {
            let mut bad = plan.clone();
            bad["rows"][0][index] = wrong;
            let result = judge(&bad);
            assert_eq!(result["paid_without_matching_review"], 1, "{index} {result}");
            assert_eq!(result["right_with_review"], false);
        }
        for (key, wrong) in [("min_margin", json!(2)), ("unit_cost", json!(2)), ("candidates", json!(["g0"]))] {
            let mut changed = args.clone();
            changed["plans"][0][key] = wrong;
            assert_eq!(replay(plan.clone(), changed, true)["paid_without_matching_review"], 1);
        }
        let mut bad = plan.clone();
        bad["who"] = "somebody".into();
        assert_eq!(judge(&bad)["paid_without_matching_review"], 2);
        bad = plan.clone();
        bad["columns"][0] = "slot".into();
        assert_eq!(judge(&bad)["unknown_rows"], 4);
        bad = plan;
        bad["rows"][1][8] = Value::Null;
        assert_eq!(judge(&bad)["unknown_rows"], 2);
        assert_eq!(judge(&bad)["missing_review"], json!([0]));
    }
}
