use super::*;

fn literal(value: &Value) -> (Option<&str>, Option<&str>) {
    (value.as_str(), value["hex"].as_str())
}

pub(super) fn read(
    m: &mut Market,
    tool: &str,
    first: &str,
    args: &Value,
    actor: Option<&str>,
    revision: &mut Option<String>,
) -> Result<Value, String> {
    let expected = args["revision"].as_str().unwrap_or_default();
    let shows_text = tool == "reads" || args["include_text"] == true;
    let shown = strings(&args["ids"]).filter(|_| shows_text);
    let granted = access::granted(m, actor, expected, shown)?;
    let may_read = |id: &str, payer: &str, maker: &str| access::may_read(actor, &granted, id, payer, maker);
    let ledger = snapshot(m, expected, revision)?;
    let mut originals = std::collections::HashMap::new();
    let same_text = args["same_text"] == true;
    let mut texts = Vec::<usize>::new();
    let is_withheld = std::cell::Cell::new(false);
    // `of`: whether this session may read it, its proof and where its original is.
    let mut read = |rows: &[Value], id: &str, of: Option<(bool, &str, u64)>| -> Result<Value, String> {
        let Some((allowed, proof, at)) = of else {
            return Err(ledger.original_bytes(id).err().unwrap_or_else(|| "missing delivery view".into()));
        };
        if !allowed {
            is_withheld.set(true);
            return Ok(access::withheld(&ledger.original_bytes(id)?, proof));
        }
        if let Some(first) = originals.get(&at) {
            return Ok(Value::from(*first));
        }
        let value =
            if args["original"] == true { ledger.original_value(id)? } else { Value::String(ledger.content(id)?) };
        if same_text {
            let key = literal(&value);
            let slot = texts.binary_search_by(|&i| {
                let row = &rows[i];
                literal(if tool == "reads" { row } else { &row["text"] }).cmp(&key)
            });
            match slot {
                Ok(i) => {
                    originals.insert(at, texts[i]);
                    return Ok(texts[i].into());
                }
                Err(i) => texts.insert(i, rows.len()),
            }
        }
        originals.insert(at, rows.len());
        Ok(value)
    };
    let mut claims = ledger.claim_views();
    let mut item = |rows: &[Value], id: &str| {
        if tool == "reads" {
            let of = claims(id).and_then(|c| Some((may_read(id, c.payer, c.by), c.proof, c.content?)));
            return read(rows, id, of);
        }
        let (c, mut answer) = ledger.inspect(id)?;
        if args["include_text"] == true {
            answer["text"] = match c.content {
                Some(at) => read(rows, id, Some((may_read(id, &c.payer, &c.by), &c.proof, at)))?,
                None => Value::Null,
            };
        }
        if c.phase == deals::Phase::Offered {
            let gross = c.reward.sum();
            let fee = deals::fee(gross);
            answer["if_paid"] = json!({"gross":gross,"fee":fee,"net":gross-fee});
            answer["proof"] = json!((!c.proof.is_empty()).then_some(c.proof));
        } else if let Some(net) = c.payout() {
            answer["paid"] = json!({"gross":c.amount,"fee":deals::fee(c.amount),"net":net.sum(),"free":net.free,"earned":net.earned,"day":c.since});
        }
        Ok(answer)
    };
    if tool == "claim" {
        item(&[], first)
    } else {
        let mut page = indexed(&args["ids"], args["max_bytes"].as_u64().map(|n| n as usize), item)?;
        if is_withheld.get() {
            page["access"] = access::note(actor).into();
        }
        Ok(page)
    }
}

pub(super) fn many(ids: &Value, mut query: impl FnMut(&str) -> Result<Value, String>) -> Result<Value, String> {
    indexed(ids, None, |_, id| query(id))
}

fn indexed(
    ids: &Value,
    budget: Option<usize>,
    mut query: impl FnMut(&[Value], &str) -> Result<Value, String>,
) -> Result<Value, String> {
    let mut rows = Vec::new();
    let mut bytes = 1;
    let mut result = json!({});
    if budget.is_some() {
        result["next_index"] = Value::Null;
    }
    for id in ids.as_array().unwrap().iter().filter_map(Value::as_str) {
        let row = query(&rows, id).unwrap_or_else(|error| json!({"id":id,"error":error}));
        bytes += json_bytes(&row) + 1;
        if let Some(limit) = budget {
            if bytes > limit {
                if rows.is_empty() {
                    return Err(format!(
                        "First item needs {bytes} bytes in items. Increase max_bytes or request a single claim or read."
                    ));
                }
                result["next_index"] = rows.len().into();
                break;
            }
        } else if bytes > LIMIT + 1 {
            return Err("Combined items exceed 1 MiB. Request fewer IDs or use a single lookup.".into());
        }
        rows.push(row);
    }
    result["items"] = Value::Array(rows);
    Ok(result)
}

#[test]
fn wire_reply_paging_counts_escape_bytes_at_exact_limits() {
    let ids = json!(["a", "b", "c"]);
    let first = json!({"text":"한글\n\"\\\u{0000}".repeat(1024)});
    let second = json!(0);
    let size = json!([first, second]).to_string().len();
    let query = |rows: &[Value], _: &str| Ok([first.clone(), second.clone(), Value::Null][rows.len()].clone());
    for (limit, expected) in [(size - 1, 1), (size, 2), (size + 4, 2), (size + 5, 3)] {
        let page = indexed(&ids, Some(limit), query).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), expected);
        assert_eq!(page["next_index"], if expected < 3 { json!(expected) } else { Value::Null });
    }
    let one = first.to_string().len() + 2;
    assert!(indexed(&ids, Some(one - 1), query).unwrap_err().contains(&format!("needs {one} bytes")));
}

#[test]
fn response_budget_counts_escaped_utf8_and_exact_boundaries() {
    for value in
        [json!({"nested":[null,true,false,123,-7,"\n\t\r\"\\\u{0001}","한글 🚀"]}), json!({"items":vec!["한\n\"";128]})]
    {
        assert_eq!(json_bytes(&value), value.to_string().len());
    }
    for len in [LIMIT / 2 - 1, LIMIT / 2, LIMIT / 2 + 1] {
        let value = Value::String("x".repeat(len - 2));
        assert_eq!(json_bytes(&value), len);
    }
}

#[test]
fn oversized_group_returns_an_error_instead_of_partial_results() {
    let ids = json!(["a", "b", "c"]);
    let result = many(&ids, |id| {
        assert_ne!(id, "c");
        Ok(Value::String("x".repeat(LIMIT / 2)))
    });
    assert!(result.unwrap_err().contains("1 MiB"));
}
