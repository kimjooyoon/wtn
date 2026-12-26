//! Drafts of the next work, derived on each call from the lineage of a version: one for each condition that doesn't
//! pass. Nothing is stored before a sponsor approves one, and then only a need with hashes, without money.
use super::*;

pub(in crate::mcp) const FOLLOW_UPS: Tool = Tool(
    "follow_ups",
    "Draft follow-up work from the checks a version doesn't pass, one per defect however often it was reported: failed, conflict, unverified (also a check this version missed) or assumed. Names an approved need, its orders and an earlier reward instead of asking again. Writes nothing.",
    &[
        ("id", Name),
        ("out_of_scope", Flag("Also list conditions declared out of scope. They can't be approved.")),
        ("limit", Limit(64)),
    ],
    false,
);
pub(in crate::mcp) const APPROVE_FOLLOW_UP: Tool = Tool(
    "approve_follow_up",
    "Publish one reviewed follow_ups draft as a public need with hashes only. A defect that has a need is linked to it and publishes nothing. No reward, order or budget.",
    &[("id", Name), ("key", Name), ("review_id", Name)],
    true,
);

/// Approved needs of one line of versions that may be open at once, so splitting a defect again and again ends.
const OPEN: usize = 16;

struct Draft {
    key: String,
    kind: &'static str,
    review: String,
    value: Value,
}

struct Drafts {
    open: Vec<Draft>,
    solved: Vec<String>,
    outside: usize,
    retracted: bool,
}

fn need_id(key: &str) -> String {
    format!("fix-{key}")
}

/// Author, text and whether it was retracted.
fn need(document: &needs::Document, key: &str) -> Option<(String, String, bool)> {
    let look = |s: &needs::Statement, _| (s.kind == "need").then(|| (s.by.into(), s.text.into(), s.retracted));
    document.get(&need_id(key), look).flatten()
}

impl Drafts {
    fn read(document: &needs::Document, id: &str, outside: bool) -> Result<Self, String> {
        let lineage = Lineage::read(document, id)?;
        let name = |at: usize| lineage.versions[at].0.id.as_str();
        // Versions made from the same first one share their defects, so a defect that returns keeps its key.
        let mut first = lineage.versions.len() - 1;
        let retracted = lineage.versions[first].0.retracted;
        while let Some(parent) = lineage.parents[first].first() {
            first = *parent;
        }
        let mut drafts = Self { open: Vec::new(), solved: Vec::new(), outside: 0, retracted };
        for ((check, input), trail) in lineage.trails() {
            let key = deals::hash(format!("wtn-follow-up-v1 {} {check} {input}", name(first)).as_bytes());
            let Known { state, repaired, .. } = trail.end;
            if state.passes {
                if repaired {
                    drafts.solved.push(key);
                }
                continue;
            }
            let kind = match state.scope {
                "proved" | "tested" => "unverified",
                scope => scope,
            };
            if kind == "out_of_scope" {
                drafts.outside += 1;
                if !outside {
                    continue;
                }
            }
            let is_broken = matches!(kind, "failed" | "conflict");
            let told = trail.steps.iter().flat_map(|s| s.records.iter().map(|r| (s.version, *r)));
            let told = told.filter(|(_, r)| if is_broken { r.scope == "failed" } else { r.scope == state.scope });
            // The last report of each reviewer.
            let sources: BTreeMap<_, _> =
                told.map(|(at, r)| (r.by.as_str(), json!([r.by, r.id, name(at), r.terms.environment]))).collect();
            let sources: Vec<_> = sources.into_values().collect();
            let label = trail.steps.last().and_then(|s| s.records.last()).map(|r| &r.name);
            let changes = trail.steps.iter().filter(|s| !s.unchanged).map(|s| json!([name(s.version), s.state.scope]));
            let review = deals::hash(json!([id, key, kind, sources]).to_string().as_bytes());
            let value = json!({"key":key,"kind":kind,"name":label,"check":check,"input":input,"sources":sources,
                "history":changes.collect::<Vec<_>>(),"recurred":is_broken && repaired});
            drafts.open.push(Draft { key, kind, review, value });
        }
        let urgency = |kind| State { scope: kind, passes: false }.urgency();
        drafts.open.sort_by(|a, b| urgency(b.kind).cmp(&urgency(a.kind)).then_with(|| a.key.cmp(&b.key)));
        Ok(drafts)
    }
}

/// The need of a defect with what was ordered and paid for it before.
fn linked(ledger: &deals::Ledger, key: &str, (by, text, retracted): (String, String, bool)) -> Value {
    let id = need_id(key);
    let mut phase = ledger.phase_labels();
    let orders: Vec<_> = ledger.called(&id).take(16).map(|(order, _)| json!([order, phase(&order)])).collect();
    json!({"id":id,"by":by,"retracted":retracted,"orders":orders,"rewarded":ledger.has(&demand_receipt(&text))})
}

pub(in crate::mcp) fn follow_ups(m: &mut Market, args: &Value) -> Result<Value, String> {
    let id = args["id"].as_str().unwrap_or_default();
    let document = m.needs.read()?;
    let drafts = Drafts::read(document, id, args["out_of_scope"] == true)?;
    let ledger = m.deals.read()?;
    let limit = args["limit"].as_u64().unwrap_or(64) as usize;
    let omitted = drafts.open.len().saturating_sub(limit);
    let items = drafts.open.into_iter().take(limit).map(|draft| {
        let mut value = draft.value;
        value["rules"] = json!(ledger.rules(value["check"].as_str().unwrap_or_default()));
        value["need"] = need(document, &draft.key).map_or(Value::Null, |need| linked(ledger, &draft.key, need));
        if !drafts.retracted && value["need"].is_null() && draft.kind != "out_of_scope" {
            value["next"] = json!({"name":"approve_follow_up",
                "arguments":{"id":id,"key":draft.key,"review_id":draft.review}});
        }
        value
    });
    let mut page = json!({"id":id,"items":items.collect::<Vec<_>>(),"omitted":omitted,"solved":drafts.solved,
        "out_of_scope":drafts.outside});
    if drafts.retracted {
        page["retracted"] = true.into();
    }
    Ok(page)
}

pub(in crate::mcp) fn approve_follow_up(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    let [id, key, review] = ["id", "key", "review_id"].map(|field| args[field].as_str().unwrap_or_default());
    if !watch_token(key) {
        return Err("expected the full key of a draft".into());
    }
    let answer = |m: &mut Market, status: &str| -> Result<Option<Value>, String> {
        let found = need(m.needs.read()?, key);
        let ledger = m.deals.read()?;
        Ok(found.map(|need| json!({"status":status,"key":key,"need":linked(ledger, key, need)})))
    };
    if let Some(known) = answer(m, "linked")? {
        return Ok(known);
    }
    let line = format!(
        "need {} by {who} from {id} wants pass-{key} \"Follow-up {key}: record a next version of {id} that passes this condition, see follow_ups\"",
        need_id(key)
    );
    // Checked again under the lock of the append, so of many approvals at once one publishes.
    let added = m.needs.add_if(&line, |document| {
        let drafts = Drafts::read(document, id, false)?;
        if drafts.retracted {
            return Err("version_retracted".into());
        }
        let draft = drafts.open.iter().find(|draft| draft.key == key).ok_or("no open draft has this key")?;
        if draft.review != review {
            return Err("the draft changed, review follow_ups again".into());
        }
        let is_open = |draft: &&Draft| need(document, &draft.key).is_some_and(|(.., retracted)| !retracted);
        if drafts.open.iter().filter(is_open).count() >= OPEN {
            return Err(format!("{OPEN} approved follow-ups of {id} are open: solve or retract one first"));
        }
        Ok(())
    });
    let status = if added.is_ok() { "published" } else { "linked" };
    match answer(m, status)? {
        Some(known) => Ok(known),
        None => Err(added.err().unwrap_or_else(|| "the need wasn't kept".into())),
    }
}
