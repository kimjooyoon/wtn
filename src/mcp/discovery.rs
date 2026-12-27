use super::*;

pub(super) fn visible_tools(
    actor: Option<&str>,
    sponsor: bool,
    multiplex: bool,
    buyer: Option<u64>,
) -> impl Iterator<Item = &'static Tool> + Clone {
    TOOLS
        .iter()
        .filter(move |t| match t.0 {
            name if buyer.is_some() => matches!(
                name,
                "quote"
                    | "quotes"
                    | "buy"
                    | "read"
                    | "reads"
                    | "balance"
                    | "ledger_head"
                    | "activity"
                    | "earnings"
                    | "earnings_changes"
                    | "phases"
                    | "receipts"
            ),
            "phase_alerts" | "window_group" | "earnings_group" | "earnings_fork" => multiplex,
            "prepare_group" | "commit_group" => multiplex && actor.is_some() && !sponsor,
            "reward_queue" | "review_reward" | "reward_demand" | "approve_follow_up" => sponsor,
            "reward_status" | "product_effect" => actor.is_some() && !sponsor,
            _ => !t.3 || (actor.is_some() && !sponsor),
        })
        .map(move |tool| if buyer.is_some() && tool.0 == CURRENT_READS.0 { &CURRENT_READS } else { tool })
}

pub(super) fn initialize(
    sessions: &mut [Session],
    slot: usize,
    all: Option<&Value>,
    cache: &mut RouterCache,
) -> Result<(), (i32, &'static str)> {
    let multiplex = sessions.len() > 1;
    if let Some(count) = all {
        if !multiplex || slot != 0 || count.as_u64() != Some(sessions.len() as u64) {
            return Err((-32602, "Use initializeSlots on slot 0 with the exact --sessions count"));
        }
        if sessions.iter().any(|s| s.ready) {
            return Err((-32602, "initializeSlots requires all slots to be unused"));
        }
        sessions.iter_mut().for_each(Session::open);
    } else {
        let session = &mut sessions[slot];
        let Some(epoch) = session.epoch.checked_add(u32::from(multiplex)) else {
            return Err((-32000, "Session generation exhausted, restart router"));
        };
        if let Some(receipt) = &mut cache.receipt {
            receipt.reset(session.slot);
        }
        *session = Session { ready: true, slot: session.slot, epoch, reset_watches: true, ..Session::default() };
        cache.ungreeted[slot / 64] &= !(1 << (slot % 64));
    }
    Ok(())
}

pub(super) fn selected_tools(
    tools: impl Iterator<Item = &'static Tool> + Clone,
    names: Option<&Value>,
) -> Option<Vec<&'static Tool>> {
    let Some(names) = names else { return Some(tools.collect()) };
    let names = names.as_array().filter(|v| !v.is_empty() && v.len() <= TOOLS.len())?;
    let mut selected = Vec::with_capacity(names.len());
    for (i, name) in names.iter().enumerate() {
        let tool = tools.clone().find(|t| name.as_str() == Some(t.0))?;
        if names[..i].contains(name) {
            return None;
        }
        selected.push(tool);
    }
    Some(selected)
}

#[test]
fn initialize_slots_checks_every_slot_before_changing_any() {
    assert!(std::mem::size_of::<Session>() <= 128);
    assert!(Session::default().draft.is_none());
    assert!(std::mem::size_of::<Option<RetainedBatch>>() <= 24);
    let mut market = Market::connect(".");
    let mut cache = RouterCache::default();
    for count in [1, 2, 3, 256] {
        let fresh = || {
            (0..count)
                .map(|i| Session { slot: (count > 1).then_some(i as u8), ..Session::default() })
                .collect::<Vec<_>>()
        };
        let mut sessions = fresh();
        let mut init = |sessions: &mut [Session], slot: usize, n: Value| {
            let request = json!({"jsonrpc":"2.0","method":"initialize","id":7,"params":{"_meta":{
                "io.github.kimjooyoon/session":slot,"io.github.kimjooyoon/initializeSlots":n,
                "io.github.kimjooyoon/toolNames":true}}});
            reply(&mut market, None, false, sessions, &mut cache, request).unwrap()
        };
        for n in [json!(null), json!(true), json!("2"), json!(-1), json!(count + 1), json!(count - 1), json!(2.0)] {
            assert_eq!(init(&mut sessions, 0, n)["error"]["code"], -32602);
        }
        assert_eq!(init(&mut sessions, 1, json!(count))["error"]["code"], -32602);
        assert!(sessions.iter().all(|s| !s.ready && !s.reset_watches));
        if count == 1 {
            assert_eq!(init(&mut sessions, 0, json!(1))["error"]["code"], -32602);
            continue;
        }
        sessions[count - 1].ready = true;
        assert_eq!(init(&mut sessions, 0, json!(count))["error"]["code"], -32602);
        assert!(sessions[..count - 1].iter().all(|s| !s.ready));
        assert!(!sessions[count - 1].reset_watches);
        let mut sessions = fresh();
        let response = init(&mut sessions, 0, json!(count));
        let meta = &response["result"]["_meta"];
        assert_eq!(meta["io.github.kimjooyoon/initializeSlots"], count);
        assert!(meta["io.github.kimjooyoon/toolNames"].is_array());
        assert!(sessions.iter().enumerate().all(|(i, s)| s.ready && s.reset_watches && s.slot == Some(i as u8)));
        assert_eq!(init(&mut sessions, 0, json!(count))["error"]["code"], -32602);
        assert!(sessions.iter().all(|s| s.epoch == 1));
        sessions[0].epoch = u32::MAX;
        let req =
            json!({"jsonrpc":"2.0","method":"initialize","id":8,"params":{"_meta":{"io.github.kimjooyoon/session":0}}});
        let rejected = reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap();
        assert_eq!(rejected["error"]["code"], -32000);
        assert_eq!(sessions[0].epoch, u32::MAX);
    }
}

#[test]
fn discovery_uses_the_same_authority_and_limits_as_tool_calls() {
    let mut market = Market::connect(".");
    let mut cache = RouterCache::default();
    for (actor, sponsor) in [(None, false), (Some("m"), false), (Some("p"), true)] {
        for count in [1, 2] {
            let mut sessions: Vec<_> = (0..count).map(|_| Session::default()).collect();
            let mut ask = |method: &str, names: Option<Value>| {
                let mut meta = json!({"io.github.kimjooyoon/session":0});
                if let Some(names) = names {
                    meta["io.github.kimjooyoon/toolNames"] = names;
                }
                let request = json!({"jsonrpc":"2.0","method":method,"id":"x","params":{"_meta":meta}});
                reply(&mut market, actor, sponsor, &mut sessions, &mut cache, request).unwrap()
            };
            assert_eq!(ask("tools/list", Some(json!(["work"])))["error"]["code"], -32002);
            let init = ask("initialize", Some(json!(true)));
            let full = ask("tools/list", None);
            let tools = full["result"]["tools"].as_array().unwrap();
            let names: Vec<_> = tools.iter().map(|t| &t["name"]).collect();
            assert_eq!(init["result"]["_meta"]["io.github.kimjooyoon/toolNames"], json!(names));
            let plain = ask("initialize", None);
            let field = |v: &Value| {
                v["result"]["capabilities"]["experimental"][navigation::KEY]["_links"]["catalog"]["fields"][0].clone()
            };
            assert_eq!(field(&plain)["items"]["enum"], json!(names));
            assert_eq!(field(&init)["items"]["optionsFrom"], "/_meta/io.github.kimjooyoon~1toolNames");
            let reverse = names.into_iter().rev().collect::<Vec<_>>();
            let selected = ask("tools/list", Some(json!(reverse)));
            assert!(selected["result"]["tools"].as_array().unwrap().iter().eq(tools.iter().rev()));
            for bad in [
                json!(null),
                json!(true),
                json!([]),
                json!(["work", 1]),
                json!(["work", "work"]),
                json!(["work", "unknown"]),
                json!(vec!["work"; TOOLS.len() + 1]),
            ] {
                assert_eq!(ask("tools/list", Some(bad))["error"]["code"], -32602);
            }
            for name in [
                "prepare_group",
                "commit_exact",
                "review_reward",
                "phase_alerts",
                "window_group",
                "earnings_group",
                "earnings_fork",
            ] {
                let out = ask("tools/list", Some(json!(["work", name])));
                if let Some(tool) = tools.iter().find(|t| t["name"] == name) {
                    assert_eq!(out["result"]["tools"][1], *tool);
                } else {
                    assert_eq!(out["error"]["code"], -32602);
                    assert!(out.get("result").is_none());
                }
            }
            assert_eq!(ask("tools/list", None), full);
            assert!(ask("initialize", None)["result"].get("_meta").is_none());
        }
    }
}

#[test]
fn graph_covers_the_live_tools_and_their_write_scope() {
    let graph: Value = serde_json::from_str(include_str!("../../spec/graph.json")).unwrap();
    let mut expected = std::collections::BTreeMap::new();
    for tool in TOOLS {
        expected.insert(tool.0, if tool.3 { "mcp.write" } else { "mcp.read" });
    }
    let mut closures = std::collections::BTreeMap::<&str, std::collections::BTreeSet<&str>>::new();
    for node in graph["nodes"].as_array().unwrap() {
        let id = node["id"].as_str().unwrap();
        let mut inputs = std::collections::BTreeSet::new();
        if let Some(parents) = node["in"].as_array() {
            for parent in parents {
                let key = parent.as_str().unwrap();
                inputs.insert(key);
                inputs.extend(closures[key].iter().copied());
            }
        }
        if let Some(op) = node["op"].as_str().filter(|s| s.starts_with("mcp.")) {
            assert_eq!(expected.remove(id), Some(op), "{id}");
            assert!(inputs.contains("mcp"), "{id}");
            let anchors = |field: &str| node[field].as_array().into_iter().flatten().filter_map(Value::as_str);
            assert!(
                anchors("src").any(|anchor| anchor.split_once('#').is_some_and(|(path, item)| {
                    path.starts_with("src/mcp/")
                        && !path.starts_with("src/mcp/tools")
                        && !path.ends_with("/schema.rs")
                        && !item.starts_with("const ")
                })),
                "{id} lacks an MCP implementation anchor"
            );
            assert!(anchors("test").any(|anchor| anchor.contains("#fn ")), "{id} lacks a regression test anchor");
            if op == "mcp.write" {
                assert!(inputs.contains("actor") || inputs.contains("sponsor"), "{id}");
            }
            assert!(!(inputs.contains("actor") && inputs.contains("sponsor")), "{id}");
        }
        assert!(closures.insert(id, inputs).is_none());
    }
    assert!(expected.is_empty(), "{expected:?}");
}
#[test]
fn structured_only_applies_to_one_successful_call() {
    let dir = std::env::temp_dir().join(format!("wtn-structured-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("market.deals"), "").unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut session = Session { ready: true, ..Session::default() };
    let mut call = |flag: Value, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,
            "params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/structuredOnly":flag}}});
        reply(&mut market, None, false, std::slice::from_mut(&mut session), &mut RouterCache::default(), request)
            .unwrap()["result"]
            .take()
    };
    let compact = call(json!(true), "ledger_head", json!({}));
    assert_eq!(compact["content"], json!([]));
    assert!(compact["structuredContent"]["revision"].is_string());
    for flag in [json!(false), json!("true"), Value::Null] {
        let full = call(flag, "ledger_head", json!({}));
        assert_eq!(full["structuredContent"], compact["structuredContent"]);
        assert_eq!(full["content"][0]["text"], full["structuredContent"].to_string());
    }
    let error = call(json!(true), "phase_changes", json!({"watch":"0".repeat(64)}));
    assert_eq!(error["isError"], true);
    assert!(error["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
    std::fs::remove_dir_all(dir).unwrap();
}
