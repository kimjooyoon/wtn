use super::{Market, Value, json};
use lines::Document as _;

// A refusal that an agent can act on: the ledger starts it with a code.
fn refuse(m: &mut Market, fund: &str, error: String) -> Result<Value, String> {
    let is_code = |code: &str| !code.is_empty() && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    let Some((code, message)) = error.split_once(": ").filter(|(code, _)| is_code(code)) else { return Err(error) };
    let mut result = json!({"refusal":code,"message":message,"fund":fund});
    let ledger = m.deals.read()?;
    if let Some(there) = ledger.fund(fund) {
        let counted = there.right.as_ref().map_or_else(|| ledger.raised(fund).1, |right| right.counted);
        result["state"] = there.state(ledger.day).into();
        result["counted"] = counted.into();
        result["target"] = there.target.into();
    }
    Ok(result)
}

pub(super) fn show(m: &mut Market, args: &Value) -> Result<Value, String> {
    let (name, cursor) = (args["fund"].as_str(), args["cursor"].as_str().unwrap_or_default());
    let question = if name.is_some() { "fund" } else { "funds" };
    let question = deals::TOOL.questions.iter().find(|q| q.name == question).ok_or("unknown ledger question")?;
    let argument = name.map_or(cursor.to_owned(), |name| format!("{name} {cursor}"));
    let mut page = match (question.answer)(m.deals.read()?, &argument) {
        Ok(page) => page,
        Err(error) => return refuse(m, name.unwrap_or_default(), error),
    };
    let more = match page.as_array_mut() {
        Some(rows) => rows.pop_if(|row| row.get("more").is_some()).map(|mut row| row["more"].take()),
        None => page.as_object_mut().and_then(|page| page.remove("more")),
    };
    if page.is_array() {
        page = json!({"funds":page});
    }
    page["next_cursor"] =
        json!(more.as_ref().and_then(Value::as_str).and_then(|more| more.rsplit_once(' ')).map(|(start, last)| {
            match name {
                Some(_) => last.to_owned(),
                None => format!("{} {last}", start.trim_start_matches("funds ")),
            }
        }));
    Ok(page)
}

pub(super) fn join(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    let (id, fund) = (args["id"].as_str().unwrap(), args["fund"].as_str().unwrap());
    let (ledger, revision) = m.deals.read_versioned()?;
    let earned = ledger.find(id).map_or(0, |order| order.reward.earned);
    let [target, closes, due] = ["target", "closes", "due"].map(|key| &args[key]);
    let line = format!("join {id} {who} {fund} {target} {closes} {due} {earned}");
    let order = match ledger.check(&line) {
        Ok(()) => ledger.find(id).ok_or("the order is gone")?,
        Err(error) => return refuse(m, fund, error),
    };
    let (orders, counted) = ledger.raised(fund);
    let mut result = json!({"status":"preview","id":id,"payer":who,"fund":fund,"proof":order.proof,
        "rules":ledger.rules(&order.proof),"for":(!order.by.is_empty()).then_some(&order.by),"amount":order.amount,
        "free":order.reward.free,"earned":earned,"counted":deals::counted(order.reward),"target":target,"closes":closes,
        "due":due,"today":ledger.day,"others":{"orders":orders,"counted":counted},"revision":revision});
    if let Some(reviewed) = args["commit_revision"].as_str() {
        match m.deals.add_at(&line, reviewed) {
            Ok(next) => {
                result["status"] = "joined".into();
                result["next_revision"] = next.into();
            }
            Err(error) => return refuse(m, fund, error),
        }
    }
    Ok(result)
}

pub(super) fn leave(m: &mut Market, who: &str, id: &str) -> Result<Value, String> {
    let ledger = m.deals.read()?;
    let Some(fund) = ledger.fund_of(id) else {
        return refuse(m, "", format!("not_joined: {id} is in no fund"));
    };
    let reward = ledger.find(id).map(|order| order.reward).unwrap_or_default();
    let left = m.deals.add_if(&format!("cancel {id} {who}"), |ledger| match ledger.find(id) {
        Some(order) if order.payer != who => Err(format!("not_payer: {} pays for {id}", order.payer)),
        Some(order) if order.phase.is_over() => Err(format!("order_over: {id} is {}", order.phase_name())),
        _ => Ok(()),
    });
    match left {
        Ok(_) => {
            Ok(json!({"status":"left","id":id,"fund":fund,"returned":{"free":reward.free,"earned":reward.earned}}))
        }
        Err(error) => refuse(m, &fund, error),
    }
}

pub(super) fn reserve(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    let (name, request) = (args["fund"].as_str().unwrap(), args["request"].as_str().unwrap());
    if let Err(error) = m.deals.add(&format!("reserve {name} {who} {request}"))
        && !error.starts_with("done: ")
    {
        return refuse(m, name, error);
    }
    // The same for a retry, whatever became of the orders since.
    let there = m.deals.read()?.fund(name).ok_or("the fund is gone")?;
    let right = there.right.ok_or("the reservation is gone")?;
    Ok(json!({"status":"reserved","fund":name,"maker":right.maker,"request":right.request,"day":right.day,
        "due":there.due,"proof":there.proof,"target":there.target,"counted":right.counted,"orders":right.orders}))
}
