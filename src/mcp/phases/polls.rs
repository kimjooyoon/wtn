use super::*;

pub(super) fn window_token(slot: Option<u8>, version: &str, binding: &str) -> String {
    deals::hash(format!("windows:{slot:?}:{version}:{binding}").as_bytes())
}

fn window_cursor(sessions: &[Session], slots: &[usize]) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"wtn:window_group:v1");
    let mut order = [0u8; 256];
    for (position, &i) in slots.iter().enumerate() {
        let session = sessions.get(i)?;
        if !session.ready {
            return None;
        }
        order[position] = i as u8;
        hash.update([i as u8]);
        hash.update(session.window_poll.as_ref()?.token.as_bytes());
    }
    let mut cursor = lines::to_hex(&hash.finalize());
    cursor.push_str(&lines::to_hex(&order[..slots.len()]));
    Some(cursor)
}

pub(in crate::mcp) fn window_group(
    m: &mut Market,
    sessions: &mut [Session],
    args: &Value,
    cache: &mut RouterCache,
) -> Result<Value, String> {
    let expired = "window_expired: resend original phases windows";
    let cursor = args["polls"].as_str();
    let compact = args["compact"].as_bool().unwrap_or(cursor.is_some());
    let slots: Vec<usize> = if let Some(key) = cursor {
        let slots: Vec<_> =
            (64..key.len()).step_by(2).map(|i| usize::from_str_radix(&key[i..i + 2], 16).unwrap()).collect();
        if window_cursor(sessions, &slots).as_deref() != Some(key) {
            return Err(expired.into());
        }
        slots
    } else {
        let index: std::collections::HashMap<_, _> = sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.ready)
            .filter_map(|(i, s)| Some((s.window_poll.as_ref()?.token.as_str(), i)))
            .collect();
        args["polls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| index.get(v.as_str().unwrap()).copied().ok_or(expired))
            .collect::<Result<_, _>>()?
    };
    let poll = |i: usize| sessions[i].window_poll.as_deref().unwrap();
    let first = poll(slots[0]);
    if !slots.iter().all(|&i| Rc::ptr_eq(&first.plan, &poll(i).plan) && first.repeat == poll(i).repeat) {
        return Err("window_mismatch: group identical phases ranges, windows and repeat".into());
    }
    let (ledger, revision) = m.deals.read_versioned()?;
    let mut result = if slots.iter().all(|&i| poll(i).revision == revision) {
        json!({"day":ledger.day,"unchanged":true})
    } else {
        let changes = if !cache.phases.as_ref().is_some_and(|p| p.version == revision && p.ids == first.plan.ids) {
            let matches = (args["delta"] == true || args["delta"] == "runs")
                && cache.phases.as_ref().is_some_and(|prev| slots.iter().all(|&i| poll(i).revision == prev.version));
            PhasePage::refresh_range(&mut cache.phases, ledger, &revision, &first.plan.ids)?.filter(|_| matches)
        } else {
            None
        };
        let result =
            cache.phases.as_ref().unwrap().poll_rows(ledger.day, first, changes.as_deref(), args["delta"] == "runs");
        for &i in &slots {
            let session = &mut sessions[i];
            let p = session.window_poll.as_mut().unwrap();
            if p.revision != revision {
                p.token = window_token(session.slot, &revision, &p.token);
                p.revision.clone_from(&revision);
                p.marker = Some(ledger.phase_marker());
            }
        }
        result
    };
    result["polls"] = if compact {
        Value::String(window_cursor(sessions, &slots).unwrap())
    } else {
        Value::Array(
            slots.iter().map(|&i| Value::String(sessions[i].window_poll.as_ref().unwrap().token.clone())).collect(),
        )
    };
    result["revision"] = Value::String(revision);
    Ok(result)
}

pub(in crate::mcp) fn phase_alerts(
    m: &mut Market,
    sessions: &[Session],
    args: &Value,
    cache: &mut RouterCache,
) -> Result<Value, String> {
    let (ledger, revision) = m.deals.read_versioned()?;
    let ready = sessions.iter().enumerate().filter(|(_, session)| session.ready);
    let group = |alerts: [Option<bool>; 256], ledger_watch: bool| {
        let mut pending = Vec::new();
        let mut inactive = Vec::new();
        for (slot, session) in ready.clone() {
            match alerts[slot].filter(|_| !ledger_watch || !session.reset_watches) {
                Some(true) => pending.push(slot),
                Some(false) => {}
                None => inactive.push(slot),
            }
        }
        json!({"pending":pending,"inactive":inactive})
    };
    let mut result = group(ledger.phase_alerts(), true);
    if args["with_windows"] == true {
        let mut alerts = [None; 256];
        let affected = args["affected_only"] == true;
        for (i, s) in ready.clone() {
            alerts[i] = s.window_poll.as_ref().map(|p| {
                if p.revision == revision {
                    return false;
                }
                if affected
                    && let Some(marker) = &p.marker
                    && let Some((prefix, width, JobNumbers::Range(numbers))) = job_range(&p.plan.ids)
                {
                    return !ledger.phase_range_unchanged(marker, prefix, width, numbers);
                }
                true
            });
        }
        result["windows"] = group(alerts, false);
    }
    result["day"] = json!(ledger.day);
    result["revision"] = Value::String(revision);
    if args["with_activity"] == true {
        result["activity"] = group(ledger.activity_alerts(), true);
    }
    if args["with_earnings"] == true {
        let mut alerts = [None; 256];
        if let Some(receipt) = cache.receipt.as_mut().filter(|r| !r.watches.is_empty() || !r.bundles.is_empty()) {
            if receipt.refresh(ledger).is_some() {
                for g in &receipt.bundles {
                    for i in members(g.slots) {
                        alerts[i] = Some(g.dirty != [0; 4]);
                    }
                }
                for watch in &receipt.watches {
                    if let Some(slot) = watch.slot {
                        alerts[usize::from(slot)] = Some(watch.dirty != [0; 4]);
                    }
                }
            } else {
                cache.receipt = None;
            }
        }
        result["earnings"] = group(alerts, false);
    }
    if args["with_offers"] == true {
        let alerts = ledger.offer_alerts();
        let mut added = Vec::new();
        let mut removed = Vec::new();
        let mut inactive = Vec::new();
        for (slot, session) in ready {
            if let Some((arrival, departure)) = alerts[slot].filter(|_| !session.reset_watches) {
                if arrival {
                    added.push(slot);
                }
                if departure {
                    removed.push(slot);
                }
            } else {
                inactive.push(slot);
            }
        }
        result["offers"] = json!({"added":added,"removed":removed,"inactive":inactive});
    }
    Ok(result)
}
