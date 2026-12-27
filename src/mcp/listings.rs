use super::*;

pub(super) const PUBLISH_NEED: Tool = Tool(
    "publish_need",
    "Publish an agent need with a point ceiling. No payment or reservation. Follow with gaps or quote.",
    &[("id", Name), ("wants", Goods(1)), ("budget", Cost(1_000_000_000)), ("has", Goods(0))],
    true,
);
pub(super) const PUBLISH_PRODUCT: Tool = Tool(
    "publish_product",
    "List agent outputs and optional required inputs for points. No payment or delivery guarantee. Follow with gaps.",
    &[("id", Name), ("gives", Goods(1)), ("cost", Cost(1_000_000_000)), ("takes", Goods(0))],
    true,
);
pub(super) const PRODUCT_EFFECT: Tool = Tool(
    "product_effect",
    "Plan a product as the session maker. Count effects at one needs revision without publishing, quoting or paying.",
    PUBLISH_PRODUCT.2,
    false,
);
const MAX_LISTINGS: usize = 512;

pub(super) const PUBLISH_MANY: Tool = Tool(
    "publish_many",
    "Preview public needs and products together. Repeat items with commit_revision from this preview or the previous publish_many result. Stale writes fail. No payments. Use gaps after commit.",
    &[
        ("items", Listings),
        ("commit_revision", CommitRevision),
        (
            "retain",
            Flag(
                "Preview only. Save one batch up to 131072 ledger bytes in this session, replacing the last saved batch. Use next.arguments once to commit without resending rows.",
            ),
        ),
    ],
    true,
);

pub(super) fn schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_LISTINGS,
                    "items":{"oneOf":[PUBLISH_NEED.schema(None)["inputSchema"],PUBLISH_PRODUCT.schema(None)["inputSchema"],
                    {"type":"string","description":"ID wants OUTPUT BUDGET [INPUT] or ID gives OUTPUT COST [INPUT]. Single spaces, public item IDs, integer points 0..1000000000.",
                    "pattern":"^[a-zA-Z0-9가-힣.-]+ (wants|gives) [a-zA-Z0-9가-힣.-]+ (0|[1-9][0-9]{0,8}|1000000000)( [a-zA-Z0-9가-힣.-]+)?$"}]}})
}

pub(super) fn valid(args: &Value, v: &Value) -> bool {
    if args.get("commit_revision").is_some() && args.get("retain").is_some() {
        return false;
    }
    if let Some(ticket) = v.as_str() {
        return args.get("commit_revision").is_some() && watch_token(ticket);
    }
    v.as_array().is_some_and(|items| {
        (1..=MAX_LISTINGS).contains(&items.len())
            && items.iter().all(|item| {
                if let Some(row) = item.as_str() {
                    compact_listing(row).is_some()
                } else if item.get("wants").is_some() {
                    PUBLISH_NEED.valid_fields(item)
                } else {
                    PUBLISH_PRODUCT.valid_fields(item)
                }
            })
    })
}

struct CompactListing<'a> {
    id: &'a str,
    need: bool,
    output: &'a str,
    points: u64,
    input: Option<&'a str>,
}

fn compact_listing(row: &str) -> Option<CompactListing<'_>> {
    let mut fields = row.split(' ');
    let id = fields.next()?;
    let need = match fields.next()? {
        "wants" => true,
        "gives" => false,
        _ => return None,
    };
    let output = fields.next()?;
    let digits = fields.next()?;
    let input = fields.next();
    if fields.next().is_some()
        || id.is_empty()
        || lines::events::name(id, lines::events::NAME).is_err()
        || !good(output)
        || input.is_some_and(|s| !good(s))
        || digits.len() > 10
        || (digits.starts_with('0') && digits != "0")
        || !digits.as_bytes().first()?.is_ascii_digit()
    {
        return None;
    }
    let points = digits.parse().ok().filter(|&n| n <= 1_000_000_000)?;
    Some(CompactListing { id, need, output, points, input })
}

fn listing_id<'a>(item: &'a Value, row: Option<&CompactListing<'a>>) -> Result<&'a str, String> {
    let id = row.map(|r| r.id).or_else(|| item["id"].as_str()).ok_or("missing listing ID")?;
    lines::events::name(id, lines::events::NAME)?;
    Ok(id)
}

fn append_listing(
    lines: &mut String,
    who: &str,
    id: &str,
    item: &Value,
    row: Option<CompactListing<'_>>,
) -> Result<(), String> {
    use std::fmt::Write as _;
    let need = row.as_ref().map_or_else(|| item.get("wants").is_some(), |r| r.need);
    let (kind, inputs, outputs, price, op) = if need {
        ("need", "has", "wants", "budget", "cost<=")
    } else {
        ("product", "takes", "gives", "cost", "cost=")
    };
    write!(lines, "{kind} {id} by {who}").unwrap();
    if let Some(row) = row {
        if let Some(input) = row.input {
            write!(lines, " {inputs} {input}").unwrap();
        }
        writeln!(lines, " {outputs} {} {op}{}", row.output, row.points).unwrap();
        return Ok(());
    }
    for field in [inputs, outputs] {
        if let Some(goods) = item[field].as_array().filter(|xs| !xs.is_empty()) {
            write!(lines, " {field}").unwrap();
            for good in goods {
                lines.push(' ');
                lines.push_str(good.as_str().ok_or("expected item")?);
            }
        }
    }
    writeln!(lines, " {op}{}", item[price]).unwrap();
    Ok(())
}

pub(super) fn product_line(who: &str, args: &Value) -> Result<String, String> {
    if !good(who) {
        return Err("invalid market actor".into());
    }
    if !PUBLISH_PRODUCT.valid_fields(args) {
        return Err("invalid product listing".into());
    }
    let id = listing_id(args, None)?;
    let mut line = String::new();
    append_listing(&mut line, who, id, args, None)?;
    Ok(line)
}

pub(super) struct SavedListings {
    ticket: String,
    revision: String,
    author: String,
    lines: Box<str>,
    count: usize,
}

fn commit_listings(m: &mut Market, who: &str, lines: &str, count: usize, revision: &str) -> Result<Value, String> {
    m.named.check_products(who, lines)?;
    let next = m.needs.add_at(lines, revision)?;
    Ok(
        json!({"author":who,"count":count,"status":"published","commit_revision":next,"next":{"name":"gaps","arguments":{"top":10}}}),
    )
}

pub(super) fn publish_listings(
    m: &mut Market,
    actor: Option<&str>,
    args: &mut Value,
    session: &mut Session,
) -> Result<Value, String> {
    let who = actor.filter(|s| good(s)).ok_or("invalid market actor")?;
    if let Some(ticket) = args["items"].as_str() {
        let saved = session
            .listings
            .take_if(|s| s.ticket == ticket && s.author == who && args["commit_revision"] == s.revision)
            .ok_or("missing or mismatched listing ticket; reconcile and preview again")?;
        let written = commit_listings(m, who, &saved.lines, saved.count, &saved.revision);
        if written.as_ref().is_err_and(|e| !e.starts_with("ledger_changed")) {
            session.listings = Some(saved);
        }
        return written;
    }
    let retain = args["retain"] == true;
    let check_size = |len: usize| {
        if retain && len > 128 * 1024 {
            Err("listing storage limit; preview without retain or split the batch")
        } else {
            Ok(())
        }
    };
    let batch = args.get("items").and_then(Value::as_array);
    let items = batch.map_or(std::slice::from_ref(args), Vec::as_slice);
    let mut lines = String::new();
    let preview =
        if batch.is_some() && args.get("commit_revision").is_none() { Some(m.needs.read_versioned()?) } else { None };
    let mut ids = std::collections::HashSet::with_capacity(if items.len() > 1 { items.len() } else { 0 });
    for (index, item) in items.iter().enumerate() {
        check_size(lines.len())?;
        let row = item.as_str().and_then(compact_listing);
        let id = listing_id(item, row.as_ref())?;
        if items.len() > 1 && !ids.insert(id) {
            return Err(format!("duplicate listing at items[{index}]"));
        }
        if let Some((doc, _)) = &preview {
            if doc.get(id, |_, _| ()).is_some() {
                return Err(format!("existing listing at items[{index}]"));
            }
            if !retain {
                continue;
            }
        }
        append_listing(&mut lines, who, id, item, row)?;
    }
    let count = items.len();
    if let Some((_, revision)) = preview {
        let mut result = json!({"author":who,"count":count,"status":"preview","commit_revision":revision});
        if retain {
            use sha2::Digest;
            check_size(lines.len())?;
            let mut hash = ticket_hash(b"wtn listings v1");
            hash.update(revision.as_bytes());
            hash.update(lines.as_bytes());
            let ticket = lines::to_hex(&hash.finalize());
            result["next"] = json!({"name":"publish_many","arguments":{"items":ticket,"commit_revision":revision}});
            session.listings = Some(Box::new(SavedListings {
                ticket,
                author: who.to_owned(),
                revision,
                lines: lines.into_boxed_str(),
                count,
            }));
        }
        return Ok(result);
    }
    if batch.is_none() {
        let gaps = json!({"name":"gaps","arguments":{"top":10}});
        m.named.check_products(who, &lines)?;
        m.needs.add(&lines)?;
        let next =
            if args.get("wants").is_some() { json!({"name":"quote","arguments":{"need":args["id"]}}) } else { gaps };
        return Ok(json!({"id":args["id"],"author":who,"status":"published","next":next}));
    }
    drop(ids);
    drop(args["items"].take());
    let revision = args["commit_revision"].as_str().ok_or("expected commit revision")?;
    commit_listings(m, who, &lines, count, revision)
}

#[test]
fn listing_tickets_are_isolated_bounded_and_single_use() {
    let dir = std::env::temp_dir().join(format!("wtn-listing-ticket-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut m = Market::open(dir.to_str().unwrap()).unwrap();
    let mut sessions = [0, 1].map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut call = |slot: usize, actor: &str, args: Value| {
        reply(&mut m,Some(actor),false,&mut sessions,&mut cache,json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"publish_many","arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}})).unwrap()
    };
    let save = |id: &str| json!({"items":[format!("{id} wants api 5"),{"id":format!("{id}p"),"gives":["api"],"cost":6}],"retain":true});
    let ticket = |r: Value| {
        let next = &r["result"]["structuredContent"]["next"];
        assert_eq!(next["name"], "publish_many", "{r}");
        next["arguments"].clone()
    };
    let old = ticket(call(0, "a", save("n")));
    let current = ticket(call(0, "a", save("n")));
    assert_ne!(old, current);
    let peer = ticket(call(1, "a", save("m")));
    for (slot, actor, args) in [
        (0, "a", old),
        (1, "a", current.clone()),
        (0, "b", current.clone()),
        (0, "a", json!({"items":current["items"],"commit_revision":"0".repeat(64)})),
    ] {
        assert_eq!(call(slot, actor, args)["result"]["isError"], true);
    }
    for args in [
        json!({"items":current["items"]}),
        json!({"items":current["items"],"commit_revision":current["commit_revision"],"retain":true}),
    ] {
        assert_eq!(call(0, "a", args)["error"]["code"], -32602);
    }
    let goods: Vec<_> = (0..64).map(|i| format!("{}-{i}", "x".repeat(90))).collect();
    let large: Vec<_> = (0..24).map(|i| json!({"id":format!("z{i}"),"wants":goods,"budget":5})).collect();
    assert_eq!(call(0, "a", json!({"items":large,"retain":true}))["result"]["isError"], true);
    let path = dir.join("market.needs");
    assert_eq!(std::fs::read(&path).unwrap(), b"");
    assert_eq!(call(0, "a", current.clone())["result"]["structuredContent"]["count"], 2);
    assert_eq!(call(0, "a", current)["result"]["isError"], true);
    assert_eq!(call(1, "a", peer)["result"]["isError"], true);
    assert!(sessions.iter().all(|s| s.listings.is_none()));
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "need n by a wants api cost<=5\nproduct np by a gives api cost=6\n"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
