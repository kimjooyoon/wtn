//! Drafts of the next work, derived on each call from the lineage of a version: one for each condition that doesn't
//! pass. Nothing is stored before a sponsor approves one, and then only a need with hashes, without money.
use super::*;

pub(in crate::mcp) const FOLLOW_UPS: Tool = Tool(
    "follow_ups",
    "Read failed, conflict, unverified, assumed or missed conditions. Each check and input follows its own origins through merges. Reuse the linked need, orders and reward. Ambiguous candidates or unread evidence block publication. Writes nothing.",
    &[
        ("id", Name),
        ("out_of_scope", Flag("Also list conditions declared out of scope. They can't be approved.")),
        ("limit", Limit(64)),
    ],
    false,
);
pub(in crate::mcp) const APPROVE_FOLLOW_UP: Tool = Tool(
    "approve_follow_up",
    "Publish one reviewed follow_ups draft as a public need with hashes only. Recheck origins under lock. Reuse a known need. No reward, order or budget.",
    &[("id", Name), ("key", Name), ("review_id", Name)],
    true,
);

/// Approved needs of one line of versions that may be open at once, so splitting a defect again and again ends.
const OPEN: usize = 16;

struct Draft {
    keys: Vec<String>,
    kind: &'static str,
    review: String,
    value: Value,
}

struct Drafts {
    open: Vec<Draft>,
    solved: Vec<String>,
    solved_candidates: Vec<Vec<String>>,
    unread: usize,
    outside: usize,
    retracted: bool,
}

struct Origins {
    root: Vec<Option<usize>>,
    roots: Vec<usize>,
}

impl Origins {
    fn of(lineage: &Lineage) -> Self {
        let mut root = Vec::with_capacity(lineage.versions.len());
        let mut roots = Vec::new();
        for (at, parents) in lineage.parents.iter().enumerate() {
            if parents.is_empty() {
                roots.push(at);
            }
            let origin = parents.iter().map(|&p| root[p]).reduce(|a, b| if a == b { a } else { None });
            root.push(origin.unwrap_or(Some(at)));
        }
        Self { root, roots }
    }

    fn reaches(lineage: &Lineage, from: usize, to: usize) -> bool {
        let mut linked = [false; VERSIONS];
        linked[from] = true;
        for at in from + 1..=to {
            linked[at] = lineage.parents[at].iter().any(|&p| linked[p]);
        }
        linked[to]
    }

    fn keys(
        &self,
        document: &needs::Document,
        lineage: &Lineage,
        trail: &Trail,
        check: &str,
        input: &str,
    ) -> Vec<String> {
        let name = |i: usize| lineage.versions[i].0.id.as_str();
        let key = |at| deals::hash(format!("wtn-follow-up-v1 {} {check} {input}", name(at)).as_bytes());
        if let Some(root) = self.root.last().copied().flatten() {
            return vec![key(root)];
        }
        let mut seen = [false; VERSIONS];
        let mut origins = BTreeSet::new();
        for step in &trail.steps {
            seen[step.version] = true;
        }
        for (at, parents) in lineage.parents.iter().enumerate() {
            if parents.iter().any(|&p| seen[p]) {
                seen[at] = true;
            } else if seen[at] {
                origins.insert(self.root[at].unwrap_or(at));
            }
        }
        let mut keys: Vec<_> = origins.iter().copied().map(key).collect();
        let merges = trail.steps.iter().map(|s| s.version).filter(|&at| self.root[at].is_none());
        for at in self.roots.iter().copied().chain(merges).filter(|at| !origins.contains(at)) {
            let old = key(at);
            let issued = |s: &needs::Statement, _| {
                let [source] = s.from.as_slice() else { return false };
                s.kind == "need"
                    && (at..lineage.versions.len()).any(|v| {
                        self.root[v].is_none() && seen[v] && name(v) == *source && Self::reaches(lineage, at, v)
                    })
            };
            if document.get(&need_id(&old), issued) == Some(true) {
                keys.push(old);
            }
        }
        if origins.len() == 1 && keys.len() > 1 && need(document, &keys[0]).is_none() {
            keys.remove(0);
        }
        keys.sort_unstable();
        keys
    }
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
        let origins = Origins::of(&lineage);
        let retracted = lineage.versions.last().is_some_and(|(v, _)| v.retracted);
        let mut drafts = Self {
            open: Vec::new(),
            solved: Vec::new(),
            solved_candidates: Vec::new(),
            unread: lineage.skipped,
            outside: 0,
            retracted,
        };
        for ((check, input), trail) in lineage.trails() {
            let Known { state, repaired, .. } = trail.end;
            if state.passes {
                if repaired {
                    let mut keys = origins.keys(document, &lineage, &trail, check, input);
                    if keys.len() == 1 && drafts.unread == 0 {
                        drafts.solved.append(&mut keys);
                    } else {
                        drafts.solved_candidates.push(keys);
                    }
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
            let keys = origins.keys(document, &lineage, &trail, check, input);
            let key = match keys.as_slice() {
                [only] => Some(only),
                _ => None,
            };
            let review = deals::hash(json!([id, key, kind, sources]).to_string().as_bytes());
            let value = json!({"key":key,"kind":kind,"name":label,"check":check,"input":input,"sources":sources,
                "history":changes.collect::<Vec<_>>(),"recurred":is_broken && repaired});
            drafts.open.push(Draft { keys, kind, review, value });
        }
        let urgency = |kind| State { scope: kind, passes: false }.urgency();
        drafts.open.sort_by(|a, b| urgency(b.kind).cmp(&urgency(a.kind)).then_with(|| a.keys.cmp(&b.keys)));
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
        let known = |k: &str| need(document, k).map_or(Value::Null, |n| linked(ledger, k, n));
        if let [key] = draft.keys.as_slice() {
            value["need"] = known(key);
            if drafts.unread > 0 {
                value["resolution"] = json!("incomplete");
            } else if !drafts.retracted && value["need"].is_null() && draft.kind != "out_of_scope" {
                value["next"] = json!({"name":"approve_follow_up",
                    "arguments":{"id":id,"key":key,"review_id":draft.review}});
            }
        } else {
            value["need"] = Value::Null;
            value["resolution"] = json!("ambiguous");
            value["candidates"] = Value::Array(draft.keys.iter().map(|k| json!({"key":k,"need":known(k)})).collect());
        }
        value
    });
    let mut page = json!({"id":id,"items":items.collect::<Vec<_>>(),"omitted":omitted,"solved":drafts.solved,
        "out_of_scope":drafts.outside});
    if drafts.retracted {
        page["retracted"] = true.into();
    }
    if drafts.unread > 0 {
        page["unread"] = drafts.unread.into();
    }
    if !drafts.solved_candidates.is_empty() {
        page["solved_candidates"] = json!(drafts.solved_candidates);
    }
    Ok(page)
}

pub(in crate::mcp) fn approve_follow_up(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    let [id, key, review] = ["id", "key", "review_id"].map(|field| args[field].as_str().unwrap_or_default());
    if !watch_token(key) {
        return Err("expected the full key of a draft".into());
    }
    let answer = |m: &mut Market, status: &str| -> Result<Option<Value>, String> {
        let document = m.needs.read()?;
        let Some(found) = need(document, key) else { return Ok(None) };
        if document.get(&need_id(key), |s, _| s.from == [id]) != Some(true) {
            let drafts = Drafts::read(document, id, true)?;
            if !drafts.solved.iter().any(|k| k == key) && !drafts.open.iter().any(|d| d.keys == [key]) {
                return Err("unresolved origin, review follow_ups again".into());
            }
        }
        let ledger = m.deals.read()?;
        Ok(Some(json!({"status":status,"key":key,"need":linked(ledger, key, found)})))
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
        if drafts.unread > 0 {
            return Err("incomplete evidence, review follow_ups again".into());
        }
        let draft = drafts
            .open
            .iter()
            .find(|draft| draft.keys == [key])
            .ok_or("no open draft has this key, review follow_ups again")?;
        if draft.review != review {
            return Err("the draft changed, review follow_ups again".into());
        }
        let is_open = |key: &&String| need(document, key).is_some_and(|(.., retracted)| !retracted);
        if drafts.open.iter().flat_map(|d| &d.keys).filter(is_open).count() >= OPEN {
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
