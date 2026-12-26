use super::*;
use serde::Deserialize;

#[derive(Default)]
pub struct Totals<'a> {
    pub paid_id: Option<&'a str>,
    pub orders: usize,
    pub paid: usize,
    pub spent: u64,
    pub locked: u64,
    pub left: usize,
}

#[derive(Deserialize)]
struct Response {
    id: u64,
    error: Option<Value>,
    result: Answer,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    #[serde(default)]
    is_error: bool,
    structured_content: Page,
}

#[derive(Deserialize)]
struct Page {
    revision: String,
    items: Vec<Row>,
    next_index: Value,
}

#[derive(Deserialize)]
struct Row {
    claim: String,
    payer: String,
    phase: String,
    reward: Value,
    paid: Option<Payment>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Payment {
    gross: u64,
}

fn page(answer: &str, orders: &[(&str, &str)], revision: &str) -> Result<Page> {
    let Response { id, error, result } = serde_json::from_str(answer)?;
    let page = result.structured_content;
    let n = page.items.len();
    if id != 1
        || error.is_some()
        || result.is_error
        || n == 0
        || n > orders.len()
        || page.revision.is_empty()
        || page.revision == "latest"
        || (revision != "latest" && revision != page.revision)
        || (n == orders.len() && !page.next_index.is_null())
        || (n < orders.len() && page.next_index.as_u64() != Some(n as u64))
    {
        return Err("invalid pooled claims page".into());
    }
    for (row, &(id, payer)) in page.items.iter().zip(orders) {
        if row.error.is_some() || row.claim != id || row.payer != payer || row.paid.is_some() != (row.phase == "paid") {
            return Err("inconsistent pooled claim".into());
        }
    }
    Ok(page)
}

fn collect<'a>(
    ledger: &'a str,
    roles: &[String],
    mut ask: impl FnMut(&str) -> Result<String>,
) -> Result<(BTreeMap<String, Totals<'a>>, Vec<&'a str>)> {
    let mut totals: BTreeMap<_, _> = roles.iter().map(|who| (who.clone(), Totals::default())).collect();
    let mut offers = ledger.lines().filter_map(|line| {
        let mut words = line.strip_prefix("offer ")?.split(' ');
        let (id, payer) = (words.next()?, words.next()?);
        roles.iter().any(|who| who == payer).then_some((id, payer))
    });
    let mut paid = Vec::new();
    let mut revision = String::from("latest");
    let mut orders = Vec::new();
    loop {
        orders.extend(offers.by_ref().take(256 - orders.len()));
        if orders.is_empty() {
            return Ok((totals, paid));
        }
        let ids = orders.iter().map(|&(id, _)| id).collect::<Vec<_>>();
        let query = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"claims","arguments":{"ids":ids,"max_bytes":1048576,"revision":revision},
            "_meta":{"io.github.kimjooyoon/structuredOnly":true}
        }});
        let page = page(&ask(&query.to_string())?, &orders, &revision)?;
        revision = page.revision;
        let mut cancelled = BTreeMap::new();
        let n = page.items.len();
        for (row, (id, payer)) in page.items.into_iter().zip(orders.drain(..n)) {
            let seat = totals.get_mut(payer).ok_or("unknown payer")?;
            seat.orders += 1;
            if let Some(payment) = row.paid {
                lines::events::name(id, lines::events::NAME)?;
                paid.push(id);
                seat.paid_id = Some(id);
                seat.paid += 1;
                seat.spent = seat.spent.checked_add(payment.gross).ok_or("spent overflow")?;
            } else {
                match row.phase.as_str() {
                    "offered" | "funding" | "open" | "disputed" => {
                        seat.locked =
                            seat.locked.checked_add(row.reward.as_u64().unwrap_or(0)).ok_or("locked overflow")?;
                    }
                    "cancelled" | "ignored" => {
                        cancelled.insert(id, payer);
                    }
                    "lapsed" | "refuted" | "doubted" => {}
                    _ => return Err("unexpected pooled phase".into()),
                }
            }
        }
        if !cancelled.is_empty() {
            for (id, who) in ledger.lines().filter_map(|line| line.strip_prefix("cancel ")?.split_once(' ')) {
                if cancelled.remove(id) == Some(who) {
                    totals.get_mut(who).ok_or("unknown cancellation")?.left += 1;
                }
            }
        }
    }
}

fn texts(mut output: impl BufRead, expected: usize) -> Result<()> {
    let mut line = String::new();
    for _ in 0..expected {
        line.clear();
        if output.read_line(&mut line)? == 0 || serde_json::from_str::<String>(&line).is_err() {
            return Err("missing pooled delivery".into());
        }
    }
    if !output.fill_buf()?.is_empty() {
        return Err("extra pooled delivery".into());
    }
    Ok(())
}

fn verify(mut child: Child, ids: &[&str]) -> Result<()> {
    let result = std::thread::scope(|scope| -> Result<()> {
        let mut input = std::io::BufWriter::new(child.stdin.take().ok_or("no input")?);
        let output = BufReader::new(child.stdout.take().ok_or("no output")?);
        let writing = std::thread::Builder::new().spawn_scoped(scope, move || {
            for id in ids {
                writeln!(input, "read {id}")?;
            }
            input.flush()
        })?;
        let checked = texts(output, ids.len());
        if checked.is_err() {
            let _ = child.kill();
        }
        writing.join().map_err(|_| "snapshot writer failed")??;
        checked
    });
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err("pooled snapshot failed".into());
    }
    Ok(())
}

pub fn totals<'a>(ledger: &'a str, roles: &[String], reader: &mut Server) -> Result<BTreeMap<String, Totals<'a>>> {
    let (totals, paid) = collect(ledger, roles, |query| reader.ask(query))?;
    if !paid.is_empty() {
        verify(reader.snapshot()?, &paid)?;
    }
    Ok(totals)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(items: Value, next: Value) -> Value {
        json!({"id":1,"result":{"structuredContent":{"items":items,"revision":"v1","next_index":next}}})
    }

    fn paid(id: &str) -> Value {
        json!({"claim":id,"payer":"op1","reward":null,"phase":"paid","paid":{"gross":60}})
    }

    #[test]
    fn partial_pages_never_skip_orders_or_mix_seats() {
        let mut ledger = String::from("offer n other 3\n");
        for i in 0..259 {
            ledger.push_str(&format!("offer id{i} op1 60\n"));
        }
        ledger.push_str("offer wait op2 30\noffer old op2 10\ncancel old op2\n");
        let mut pages = Vec::new();
        let (totals, ids) = collect(&ledger, &["op1".into(), "op2".into()], |query| {
            let msg: Value = serde_json::from_str(query)?;
            let args = &msg["params"]["arguments"];
            assert_eq!(msg["params"]["_meta"]["io.github.kimjooyoon/structuredOnly"], true);
            assert!(args.get("include_text").is_none());
            assert_eq!(args["revision"], if pages.is_empty() { "latest" } else { "v1" });
            let ids = args["ids"].as_array().unwrap();
            pages.push(ids.len());
            let n = if pages.len() == 1 { 3 } else { ids.len() };
            let rows = ids
                .iter()
                .take(n)
                .map(|id| match id.as_str().unwrap() {
                    "old" => json!({"claim":id,"payer":"op2","phase":"cancelled","reward":null}),
                    "wait" => json!({"claim":id,"payer":"op2","phase":"funding","reward":30}),
                    other => paid(other),
                })
                .collect();
            Ok(response(Value::Array(rows), json!((n < ids.len()).then_some(n))).to_string())
        })
        .unwrap();
        assert_eq!(pages, [256, 256, 2]);
        assert_eq!((ids.len(), ids[0], ids[258]), (259, "id0", "id258"));
        assert_eq!((totals["op1"].spent, totals["op1"].paid), (60 * 259, 259));
        assert_eq!((totals["op2"].left, totals["op2"].locked, totals["op2"].orders), (1, 30, 2));
    }

    #[test]
    fn reject_changed_incomplete_or_misattributed_claims() {
        let orders = [("a", "op1"), ("b", "op1")];
        let reply = response(json!([paid("a"), paid("b")]), Value::Null);
        assert!(page(&reply.to_string(), &orders, "v2").is_err());
        for (path, bad) in [
            ("/id", json!(2)),
            ("/result/structuredContent/next_index", json!(2)),
            ("/result/structuredContent/items/0/claim", json!("b")),
            ("/result/structuredContent/items/0/payer", json!("op2")),
            ("/result/structuredContent/items/0/phase", json!("open")),
            ("/result/structuredContent/items/0/paid", Value::Null),
            ("/result/structuredContent/items/1", json!({"error":"unknown"})),
        ] {
            let mut invalid = reply.clone();
            *invalid.pointer_mut(path).unwrap() = bad;
            assert!(page(&invalid.to_string(), &orders, "v1").is_err(), "{path}");
        }
        for next in [json!(0), json!(2), Value::Null] {
            assert!(page(&response(json!([paid("a")]), next).to_string(), &orders, "v1").is_err());
        }
        assert!(page(&response(json!([]), json!(0)).to_string(), &orders, "v1").is_err());
    }

    #[test]
    fn exactly_one_delivered_string_per_payment() {
        let output = b"\"a\\nb\"\n\"c\"\n";
        assert!(texts(output.as_slice(), 2).is_ok());
        assert!(texts(output.as_slice(), 1).is_err());
        assert!(texts(output.as_slice(), 3).is_err());
        assert!(texts(b"null\n".as_slice(), 1).is_err());
        assert!(texts(b"{}\n".as_slice(), 1).is_err());
        assert!(texts(b"\"cut".as_slice(), 1).is_err());
    }
}
