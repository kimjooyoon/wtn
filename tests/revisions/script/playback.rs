use super::*;

fn greetings(slots: usize) -> Vec<Step> {
    let raw = |value: Value| Raw(value.to_string(), true);
    let hello = |id: Value, meta: Value| {
        let client = json!({"name":"test","version":"1"});
        raw(json!({"jsonrpc":"2.0","id":id,"method":"initialize",
            "params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":client,"_meta":meta}}))
    };
    let all = "io.github.kimjooyoon/initializeSlots";
    let mut steps = vec![
        Raw("{".into(), true),
        Raw(format!("\"{}\"", "x".repeat(1 << 20)), true),
        Raw("[]".into(), true),
        raw(json!({"jsonrpc":"1.0","id":1,"method":"ping"})),
        raw(json!({"jsonrpc":"2.0","id":null,"method":"ping"})),
        raw(json!({"jsonrpc":"2.0","id":1})),
        raw(json!({"jsonrpc":"2.0","id":1,"method":"ping"})),
        raw(json!({"jsonrpc":"2.0","id":"early","method":"tools/list","params":{"_meta":{(SLOT):0}}})),
        raw(json!({"jsonrpc":"2.0","id":"early","method":"tools/call","params":{"name":"audit","_meta":{(SLOT):0}}})),
        hello(json!("wrong"), json!({(SLOT):0,(all):slots + 1})),
    ];
    if slots > 1 {
        steps.push(hello(json!("slots"), json!({(SLOT):0,(all):slots,(LINKS):true})));
        steps.push(hello(json!("again"), json!({(SLOT):0,(all):slots})));
        steps.push(hello(json!(2), json!({(SLOT):1,"io.github.kimjooyoon/toolNames":true})));
    } else {
        steps.push(hello(json!("한\n"), json!({"io.github.kimjooyoon/toolNames":true})));
        steps.push(hello(json!(-3), json!({(LINKS):true})));
        steps.push(hello(json!(3), Value::Null));
    }
    steps.push(Raw(json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(), false));
    let cancel = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"none"}});
    steps.push(Raw(cancel.to_string(), false));
    steps
}

fn fill(value: &mut Value, kept: &BTreeMap<&str, Value>) {
    match value {
        Value::String(text) => {
            if let Some(name) = text.strip_prefix('$') {
                *value = kept.get(name).unwrap_or_else(|| panic!("nothing kept as {name}")).clone();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| fill(item, kept)),
        Value::Object(fields) => fields.values_mut().for_each(|field| fill(field, kept)),
        _ => {}
    }
}

fn tickets(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| tickets(item, found)),
        Value::Object(fields) => {
            for (key, field) in fields {
                match field.as_str() {
                    Some(ticket) if key.ends_with("ticket") && ticket.len() == 64 => found.push(ticket.into()),
                    _ => tickets(field, found),
                }
            }
        }
        _ => {}
    }
}

pub(super) fn play(
    dir: &Dir,
    options: &[&str],
    steps: &[Step],
    slots: usize,
    is_stateless: bool,
) -> Vec<Option<String>> {
    let mut wire = Wire::open(dir, options, is_stateless);
    let mut kept = BTreeMap::new();
    let (mut said, mut found) = (Vec::new(), Vec::new());
    let start = greetings(slots);
    for (at, step) in start.iter().chain(steps).enumerate() {
        let line = match step {
            Append(lines) => {
                dir.append(lines);
                None
            }
            Raw(..) | Ask(_, "ping", ..) if is_stateless => None,
            Raw(line, is_answered) => {
                wire.say(line);
                is_answered.then(|| wire.hear())
            }
            Ask(slot, name, args, keep) => {
                let (method, mut params) = if METHODS.contains(name) {
                    (*name, args.clone())
                } else {
                    let mut args = args.clone();
                    fill(&mut args, &kept);
                    ("tools/call", json!({"name":name,"arguments":args}))
                };
                if slots > 1 {
                    params["_meta"][SLOT] = (*slot).into();
                }
                if at % 3 > 0 {
                    params["_meta"][LINKS] = true.into();
                }
                if at % 3 > 1 {
                    params["_meta"][BRIEF] = true.into();
                }
                let line = wire.request(json!(at), method, params);
                wire.say(&line);
                let line = wire.hear();
                let answer: Value = serde_json::from_str(&line).unwrap();
                tickets(&answer, &mut found);
                for (key, place) in *keep {
                    let value = answer["result"]["structuredContent"].pointer(place);
                    let value = value.filter(|v| !v.is_null()).unwrap_or_else(|| panic!("{name} {place}: {line}"));
                    kept.insert(*key, value.clone());
                }
                Some(line)
            }
        };
        said.push(line);
    }
    assert!(wire.close().is_empty());
    if slots > 1 {
        for line in said.iter_mut().flatten() {
            for (number, ticket) in found.iter().enumerate() {
                *line = line.replace(ticket.as_str(), &format!("ticket{number}"));
            }
        }
    }
    said
}
