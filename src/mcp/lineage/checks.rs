use super::*;

fn brief(record: &Record) -> Value {
    json!({"id":record.id,"by":record.by,"scope":record.scope,"environment":record.terms.environment,
        "policy":record.terms.policy,"run":record.run})
}

pub(in crate::mcp) fn version_lineage(document: &needs::Document, id: &str, details: bool) -> Result<Value, String> {
    let lineage = Lineage::read(document, id)?;
    let name = |at: usize| lineage.versions[at].0.id.as_str();
    let conditions = lineage.trails().into_iter().map(|((check, input), trail)| {
        let regressions: Vec<_> = trail.steps.iter().filter(|s| s.regressed).map(|s| name(s.version)).collect();
        let step = |s: &Step| {
            if !details {
                return json!([name(s.version), s.state.scope]);
            }
            json!({"version":name(s.version),"scope":s.state.scope,"passes":s.state.passes,
                "records":s.records.iter().map(|r| brief(r)).collect::<Vec<_>>()})
        };
        let label = trail.steps.last().and_then(|s| s.records.last()).map(|r| &r.name);
        json!({"name":label,"check":check,"input":input,"final":trail.end.state.scope,"passes":trail.end.state.passes,
            "regressions":regressions,"history":trail.steps.iter().filter(|s| details || !s.unchanged).map(step).collect::<Vec<_>>()})
    });
    let conditions: Vec<_> = conditions.collect();
    let versions = lineage.versions.iter().map(|(v, _)| {
        if !details {
            return json!(v.id);
        }
        json!({"id":v.id,"by":v.by,"body":v.body,"claim":v.claim,"parents":v.from,"retracted":v.retracted})
    });
    Ok(json!({"id":id,"versions":versions.collect::<Vec<_>>(),"conditions":conditions,"unread":lineage.skipped}))
}

/// The claim whose text is meant, unless a text was handed in.
fn claim_of<'a>(args: &'a Value, version: Option<&'a Version>) -> Option<&'a str> {
    if args["text"].is_string() { None } else { args["claim"].as_str().or_else(|| version?.claim.as_deref()) }
}

/// The text of a version: handed in, or that of a delivered claim.
fn body(ledger: &deals::Ledger, args: &Value, version: Option<&Version>) -> Result<Option<Vec<u8>>, String> {
    if let Some(text) = args["text"].as_str() {
        return if args.get("claim").is_some() { Err("send text or claim".into()) } else { Ok(Some(text.into())) };
    }
    claim_of(args, version).map(|claim| ledger.original_bytes(claim)).transpose()
}

pub(in crate::mcp) fn record_checks(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    let id = args["id"].as_str().unwrap_or_default();
    let conditions = Condition::read_all(args)?;
    let known = Version::find(m.needs.read()?, id).ok().map(|(_, version)| version);
    let claim = claim_of(args, known.as_ref());
    let granted = access::granted(m, Some(who), "", claim)?;
    let ledger = m.deals.read()?;
    if let Some(claim) = claim {
        access::check(ledger, Some(who), &granted, claim)?;
    }
    let text = body(ledger, args, known.as_ref())?.ok_or("send the text or the claim that delivered it")?;
    let text = String::from_utf8(text).map_err(|_| "Text checks require a UTF-8 delivery")?;
    let hash = deals::hash(text.as_bytes());
    let results: Vec<_> = conditions
        .iter()
        .map(|c| match &c.declared {
            Some((scope, run)) => (*scope, run.clone(), None),
            None => match c.run(ledger, &text) {
                Ok((scope, run)) => (scope, run, None),
                Err(why) => ("unverified", NONE.into(), Some(why)),
            },
        })
        .collect();
    let parents: Vec<&str> = args["parents"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut attempts = 0;
    loop {
        let document = m.needs.read()?;
        let mut lines = String::new();
        let is_new = document.get(id, |_, _| ()).is_none();
        if is_new {
            for parent in &parents {
                if Version::find(document, parent)?.1.retracted {
                    return Err(format!("{parent} was retracted"));
                }
            }
            let from = if parents.is_empty() { String::new() } else { format!(" from {}", parents.join(" ")) };
            let claim = args["claim"].as_str().unwrap_or(NONE);
            lines = format!("provenance {id} by {who}{from} \"{} body={hash} claim={claim}\"\n", Version::KIND);
        } else {
            let version = Version::find(document, id)?.1;
            if version.body != hash || version.retracted {
                return Err(format!("{id} is retracted or has another body: record this one under another ID"));
            }
            if args.get("parents").is_some() && version.from != parents {
                return Err(format!("{id} has other parents: {}", version.from.join(" ")));
            }
        }
        let (before, count, _) = records(document, id);
        let mut items = Vec::with_capacity(conditions.len());
        for (at, (condition, (scope, run, why))) in conditions.iter().zip(&results).enumerate() {
            let terms = &condition.terms;
            let key = terms.key(&hash);
            let same =
                before.iter().find(|r| r.by == who && r.terms.key(&hash) == key && r.scope == *scope && r.run == *run);
            let record = same.map_or_else(
                || format!("run-{}", deals::hash(format!("{id} {key} {who} {}", count + at).as_bytes())),
                |r| r.id.clone(),
            );
            if same.is_none() {
                let text = Record::text(condition.name, terms, scope, run);
                lines += &format!("evidence {record} by {who} about {id} level=executed \"{text}\"\n");
            }
            let mut item = json!({"name":condition.name,"key":key,"scope":scope,"passes":terms.passes(scope),
                "record":record,"known":same.is_some()});
            if let Some(why) = why {
                item["not_run"] = json!(why);
            }
            items.push(item);
        }
        attempts += 1;
        match if lines.is_empty() { Ok(0) } else { m.needs.add(&lines) } {
            Ok(_) => return Ok(json!({"id":id,"by":who,"body":hash,"new_version":is_new,"items":items})),
            // Another session of this reviewer may have written the same names meanwhile.
            Err(_) if attempts == 1 => {}
            Err(error) => return Err(error),
        }
    }
}

/// Runs every condition again, whatever is recorded, and compares scope and evidence with each reviewer's.
/// Who may not read the text gets only what a run that somebody recorded has published already.
pub(in crate::mcp) fn replay_checks(m: &mut Market, actor: Option<&str>, args: &Value) -> Result<Value, String> {
    let conditions = Condition::read_all(args)?;
    let document = m.needs.read()?;
    let (_, version) = Version::find(document, args["id"].as_str().unwrap_or_default())?;
    let (records, _, unread) = records(document, &version.id);
    let granted = access::granted(m, actor, "", claim_of(args, Some(&version)))?;
    let ledger = m.deals.read()?;
    let text = body(ledger, args, Some(&version))?;
    let source = match &text {
        None => "missing",
        Some(text) if deals::hash(text) != version.body => "tampered",
        Some(_) => "same",
    };
    let locked = claim_of(args, Some(&version)).and_then(|claim| access::check(ledger, actor, &granted, claim).err());
    let mut items = Vec::new();
    for condition in &conditions {
        let recorded: Vec<_> = records.iter().filter(|r| r.terms.condition() == condition.terms.condition()).collect();
        let is_published = || recorded.iter().any(|r| r.terms.environment == local() && r.run != NONE);
        let run = match &text {
            Some(_) if source == "same" && locked.is_some() && !is_published() => Err("withheld"),
            Some(text) if source == "same" => {
                std::str::from_utf8(text).map_err(|_| "unsupported").and_then(|text| condition.run(ledger, text))
            }
            _ => Err(source),
        };
        let compare = |r: &Record| match &run {
            Err(why) => why,
            Ok(_) if r.terms.environment != local() => "unsupported",
            Ok(_) if r.run == NONE => "not_run",
            Ok((scope, run)) if r.scope == *scope && r.run == *run => "same",
            Ok(_) => "differs",
        };
        let found: Vec<_> = recorded.iter().map(|r| compare(r)).collect();
        let result = match &run {
            Err(why) => why,
            Ok(_) if found.contains(&"differs") => "differs",
            Ok(_) if found.contains(&"same") => "reproduced",
            Ok(_) => "unrecorded",
        };
        let compared = recorded.iter().zip(&found).map(|(record, found)| {
            let mut row = brief(record);
            row["compared"] = json!(found);
            row
        });
        let (scope, run) = run.as_ref().map_or((None, None), |(scope, run)| (Some(scope), Some(run)));
        items.push(json!({"name":condition.name,"key":condition.terms.key(&version.body),"result":result,
            "scope":scope,"policy":condition.terms.policy,"local_passes":scope.map(|s|condition.terms.passes(s)),
            "run":run,"records":compared.collect::<Vec<_>>()}));
    }
    let given: BTreeSet<_> = conditions.iter().map(|c| c.terms.condition()).collect();
    let mut left = BTreeMap::new();
    for record in records.iter().filter(|r| !given.contains(&r.terms.condition())) {
        left.entry(record.terms.condition()).or_insert_with(Vec::new).push(record);
    }
    for records in left.values() {
        items.push(json!({"name":records[0].name,"result":"missing","policy":null,"local_passes":null,"check":records[0].terms.check,
            "input":records[0].terms.input,"records":records.iter().map(|r| brief(r)).collect::<Vec<_>>()}));
    }
    let reproduced = !items.is_empty() && items.iter().all(|item| item["result"] == "reproduced");
    let keys: BTreeSet<_> = records.iter().map(|r| &r.by).collect();
    let is_withheld = items.iter().any(|item| item["result"] == "withheld");
    let mut page = json!({"id":version.id,"retracted":version.retracted,"body":source,"environment":local(),"reproduced":reproduced,"items":items,
        "reviewer_keys":keys.len(),"independent_operators":null,"unread":unread});
    if let Some(why) = locked.filter(|_| is_withheld) {
        page["access"] = why.into();
    }
    Ok(page)
}

/// Which conditions of a body have a result already in the lineage, and else what differs from the closest one.
pub(in crate::mcp) fn reuse_checks(m: &mut Market, args: &Value) -> Result<Value, String> {
    let conditions = Condition::read_all(args)?;
    let lineage = Lineage::read(m.needs.read()?, args["id"].as_str().unwrap_or_default())?;
    let (version, _) = lineage.versions.last().ok_or("no version")?;
    let is_given = args.get("text").is_some() || args.get("claim").is_some();
    let text = if is_given { body(m.deals.read()?, args, None)? } else { None };
    let hash = text.map_or_else(|| version.body.clone(), |text| deals::hash(&text));
    let all = lineage.versions.iter().flat_map(|(v, records)| records.iter().map(move |r| (v, r)));
    let ran = all.filter(|(_, r)| matches!(r.scope, "proved" | "tested" | "failed"));
    let requested = (conditions.len() > 1)
        .then(|| conditions.iter().enumerate().map(|(i, c)| (c.terms.condition(), i)).collect::<HashMap<_, _>>());
    let keys: Vec<_> = conditions.iter().map(|c| c.terms.key(&hash)).collect();
    let mut exact: Vec<Option<(&Version, &Record)>> = vec![None; conditions.len()];
    for (v, r) in ran.clone() {
        let index = match &requested {
            Some(map) => map.get(&r.terms.condition()).copied(),
            None if conditions.is_empty() => break,
            None => Some(0),
        };
        if let Some(i) = index
            && r.terms.parts(&v.body) == conditions[i].terms.parts(&hash)
            && (r.name == conditions[i].name || exact[i].is_none_or(|(_, old)| old.name != conditions[i].name))
        {
            exact[i] = Some((v, r));
        }
    }
    let mut scopes: HashMap<_, _> =
        keys.iter().zip(&exact).filter_map(|(key, hit)| hit.map(|(_, r)| (key.as_str(), r.scope))).collect();
    if let Some(&first) = scopes.values().next() {
        let shared = scopes.values().all(|s| *s == first).then_some(first);
        for (v, r) in ran.clone().filter(|(_, r)| Some(r.scope) != shared) {
            if let Some(scope) = scopes.get_mut(r.terms.key(&v.body).as_str())
                && *scope != r.scope
            {
                *scope = "conflict";
            }
        }
    }
    let items = conditions.iter().enumerate().map(|(i, condition)| {
        let key = &keys[i];
        let parts = condition.terms.parts(&hash);
        let closest = exact[i].or_else(|| {
            let mut best = None;
            let mut rank = (usize::MAX, true);
            for (v, r) in ran.clone().rev() {
                let count = parts.iter().zip(r.terms.parts(&v.body)).filter(|(new, old)| *new != old).count();
                let score = (count, r.name != condition.name);
                if score < rank {
                    best = Some((v, r));
                    rank = score;
                    if rank == (1, false) {
                        break;
                    }
                }
            }
            best
        });
        let Some((v, r)) = closest else {
            return json!({"name":condition.name,"key":key,"reuse":false,"changed":["unrecorded"]});
        };
        let mut changed: Vec<_> =
            parts.iter().zip(r.terms.parts(&v.body)).filter_map(|(new, old)| (*new != old).then_some(new.0)).collect();
        if changed.is_empty() && scopes.get(key.as_str()) != Some(&r.scope) {
            changed.push("conflict");
        }
        json!({"name":condition.name,"key":key,"reuse":changed.is_empty(),"changed":changed,
            "closest":{"version":v.id,"record":r.id,"by":r.by,"scope":r.scope}})
    });
    Ok(json!({"id":version.id,"body":hash,"items":items.collect::<Vec<_>>()}))
}
