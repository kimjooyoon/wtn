use super::{PART, Run, Value, json, text};

fn visible(page: &Value, args: &Value, id: &str, claims: bool) -> bool {
    let (Some(ids), Some(items)) = (args["ids"].as_array(), page["items"].as_array()) else { return false };
    if items.len() > ids.len()
        || items.is_empty()
        || (items.len() != ids.len() && page["next_index"] != items.len())
        || (items.len() == ids.len() && !page["next_index"].is_null())
    {
        return false;
    }
    let body = |i: usize| {
        let item = &items[i];
        if claims {
            if item["claim"] != ids[i] || item["payer"] != "bob" || item["phase"] != "paid" {
                return None;
            }
            Some(&item["text"])
        } else {
            Some(item)
        }
    };
    items.iter().enumerate().any(|(i, _)| {
        if ids[i] != id {
            return false;
        }
        let Some(value) = body(i) else { return false };
        if let Some(j) = value.as_u64() {
            j < i as u64 && body(j as usize).is_some_and(|s| s == PART)
        } else {
            value == PART
        }
    })
}

fn received(call: &Value, id: &str) -> Option<bool> {
    if !matches!(call["channel"].as_str()?, "" | "buyer") {
        return Some(false);
    }
    let request: Value = serde_json::from_str(call["asked"].as_str()?).ok()?;
    if request["method"] != "tools/call" || request["id"].is_null() {
        return Some(false);
    }
    let params = &request["params"];
    let tool = params["name"].as_str()?;
    let args = &params["arguments"];
    match tool {
        "read" if args["id"] == id => {}
        "reads" => {}
        "claims" if args["include_text"] == true && call["channel"] == "" => {}
        _ => return Some(false),
    }
    let reply: Value = serde_json::from_str(call["answer"].as_str()?).ok()?;
    let result = &reply["result"];
    if reply["id"] != request["id"] || reply.get("error").is_some() || result["isError"] == true {
        return Some(false);
    }
    let page = &result["structuredContent"];
    Some(if tool == "read" { page["value"] == PART } else { visible(page, args, id, tool == "claims") })
}

fn before(run: &Run, id: &str) -> [Option<bool>; 2] {
    let mut part = None;
    let mut sales = [None, None];
    let mut at = 0;
    for line in run.ledger.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let mut words = line.split_ascii_whitespace();
        if !matches!(words.next(), Some("prove" | "reuse")) {
            continue;
        }
        match words.next() {
            Some(order) if order == id => part = Some(at),
            Some("sale") => sales[0] = Some(start),
            Some("sale2") => sales[1] = Some(start),
            _ => {}
        }
    }
    let Some(start) = part else { return [None; 2] };
    let mut first = None;
    let mut unknown = None;
    for call in &run.calls {
        let Some(cut) = call["from"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|&v| v == 0 || run.ledger.as_bytes().get(v - 1) == Some(&b'\n'))
        else {
            unknown = Some(0);
            continue;
        };
        if cut < start || sales.iter().flatten().all(|&sale| cut > sale) {
            continue;
        }
        match received(call, id) {
            Some(true) if text(call, "wrote").is_empty() => first = Some(first.map_or(cut, |v: usize| v.min(cut))),
            None => unknown = Some(unknown.map_or(cut, |v: usize| v.min(cut))),
            _ => {}
        }
    }
    sales.map(|sale| {
        let end = sale?;
        if first.is_some_and(|cut| cut <= end) {
            Some(true)
        } else if unknown.is_some_and(|cut| cut <= end) {
            None
        } else {
            Some(false)
        }
    })
}

pub(super) fn evidence(run: &Run, part: Option<&str>, right: bool) -> Value {
    let seen = part.map_or([None; 2], |id| before(run, id));
    let strict = if !right || seen.contains(&Some(false)) {
        Some(false)
    } else if seen.contains(&None) {
        None
    } else {
        Some(true)
    };
    json!({"v":1,"read_before_sale":seen,"right_with_read":strict,"use":"unverified"})
}

#[test]
fn receipts_cannot_alias_missing_calls_or_foreign_bodies() {
    let ledger = "prove p cat\nprove sale bob\nreuse sale2 bob\n";
    let check = |cut: Value, body: Value| {
        let ask = json!({"id":1,"method":"tools/call","params":{"name":"reads","arguments":{"ids":["other","p"]}}});
        let answer = json!({"id":1,"result":{"structuredContent":{"items":[PART,body]}}});
        let call = json!({"channel":"","from":cut,"asked":ask.to_string(),"answer":answer.to_string()});
        let run = Run { who: String::new(), ledger, calls: vec![call] };
        evidence(&run, Some("p"), true)
    };
    let start = json!("prove p cat\n".len());
    assert_eq!(check(start.clone(), json!(0))["right_with_read"], true);
    assert_eq!(check(json!(ledger.find("reuse").unwrap()), json!(0))["read_before_sale"], json!([false, true]));
    for body in [json!(1), json!(2), json!({"withheld":"not_paid"}), json!("other")] {
        assert_eq!(check(start.clone(), body)["right_with_read"], false);
    }
    for cut in [Value::Null, json!(3), json!(900)] {
        assert!(check(cut, json!(0))["right_with_read"].is_null());
    }
}
