//! What was checked on each version of a deliverable, read from signed statements of the needs document:
//! `provenance VERSION by WHO from PARENTS` holds the hash of a body and `evidence RUN by WHO about VERSION` one
//! result. A parent has to be defined above its child, so a missing parent or a cycle can't be written. Only hashes
//! are published, never a body, an input or a log.
pub(super) mod follow_ups;
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) const VERSION_LINEAGE: Tool = Tool(
    "version_lineage",
    "Per condition the final state of a recorded version and its history through the parents only, with regressions. passes follows the recorded policies. conflict=reviewers disagree. history has [version,state] where the state differs from the parents'. Records are claims of their signers until replay_checks.",
    &[
        ("id", Name),
        ("details", Flag("Return every version with body, author and parents, and every record behind each state.")),
    ],
    false,
);
pub(super) const REPLAY_CHECKS: Tool = Tool(
    "replay_checks",
    "Replay a version against its text or claim. Omit both if the version names a claim. reproduced includes repeated failure. Each local_passes compares this run with the requested policy, null without a run. Text rules reach tested. A private unpublished run is withheld. retracted applies only to this version at read time. Reviewer keys may share an operator.",
    &[("id", Name), ("conditions", Conditions), ("text", Cursor), ("claim", OptionalName)],
    false,
);
pub(super) const REUSE_CHECKS: Tool = Tool(
    "reuse_checks",
    "Before checking a next version: which conditions already have a result in the lineage of id for this text (default its own), and what changed for the rest: body, input, checker, environment or policy. Runs nothing.",
    &[("id", Name), ("conditions", Conditions), ("text", Cursor), ("claim", OptionalName)],
    false,
);
pub(super) const RECORD_CHECKS: Tool = Tool(
    "record_checks",
    "Run text checks on a version and publish the results with hashes only, never text or inputs. Send text or claim. A new id is recorded with its parents, which must be recorded versions. Repeats add nothing. What can't run here is unverified unless declared.",
    &[("id", Name), ("conditions", Conditions), ("text", Cursor), ("claim", OptionalName), ("parents", SomeNames(16))],
    true,
);

const CONDITIONS: usize = 64;
const VERSIONS: usize = 256;
const RECORDS: usize = 4096;
/// From strongest to weakest. A policy is the weakest of the first three that still passes.
const SCOPES: [&str; 6] = ["proved", "tested", "assumed", "out_of_scope", "unverified", "failed"];
const POLICIES: usize = 3;
const NONE: &str = "-";

pub(super) fn conditions_schema() -> Value {
    json!({"type":"array","maxItems":CONDITIONS,"items":{"type":"object","additionalProperties":false,"required":["name","check"],"properties":{
        "name":{"type":"string","minLength":1,"description":"Display name, not part of the check key."},
        "check":{"type":"string","minLength":1,"description":"Text rules, or a full check- or sha256- proof ID. Programs never run here."},
        "input":{"type":"string","minLength":1,"description":"Judge only the OUTPUT of the body's line `case INPUT => OUTPUT`. JSON inputs compare by value. Omit to judge the whole body."},
        "policy":{"enum":SCOPES[..POLICIES],"default":"tested","description":"Weakest scope that passes."},
        "environment":{"type":"string","minLength":1,"description":"Where a check ran that this server can't run. Omit for its own text rules."},
        "scope":{"enum":SCOPES,"description":"Declare assumed, out_of_scope or unverified. proved, tested and failed only with another environment and evidence."},
        "evidence":{"type":"string","pattern":"^[0-9a-f]{64}$","description":"SHA-256 of the kept log of that run."}}}})
}

pub(super) fn valid_conditions(value: &Value) -> bool {
    let valid = |(key, v): (&String, &Value)| {
        v.as_str().is_some_and(|s| match key.as_str() {
            "name" | "environment" => name(s),
            "check" | "input" => !s.is_empty(),
            "policy" => SCOPES[..POLICIES].contains(&s),
            "scope" => SCOPES.contains(&s),
            "evidence" => watch_token(s),
            _ => false,
        })
    };
    value.as_array().is_some_and(|all| {
        all.len() <= CONDITIONS
            && all.iter().all(|c| {
                c.as_object().is_some_and(|c| c.contains_key("name") && c.contains_key("check") && c.iter().all(valid))
            })
    })
}

/// The environment of the checks that run here: the grammar of the text rules, which depend on nothing else.
fn local() -> String {
    format!("text-{}", deals::hash(deals::RULES.as_bytes()))
}

fn is_proof(word: &str) -> bool {
    word.strip_prefix("check-").or_else(|| word.strip_prefix("sha256-")).is_some_and(watch_token)
}

fn normal(input: &str) -> String {
    serde_json::from_str::<Value>(input).map_or_else(|_| input.trim().to_string(), |value| value.to_string())
}

fn rank(scope: &str) -> usize {
    SCOPES.iter().position(|s| *s == scope).unwrap_or(SCOPES.len())
}

/// All that decides a result besides the body.
#[derive(Clone)]
struct Terms {
    check: String,
    input: String,
    environment: String,
    policy: &'static str,
}

impl Terms {
    fn parts<'a>(&'a self, body: &'a str) -> [(&'static str, &'a str); 5] {
        [
            ("body", body),
            ("input", &self.input),
            ("checker", &self.check),
            ("environment", &self.environment),
            ("policy", self.policy),
        ]
    }

    fn key(&self, body: &str) -> String {
        deals::hash(format!("wtn-check-v1 {:?}", self.parts(body)).as_bytes())
    }

    fn passes(&self, scope: &str) -> bool {
        rank(scope) <= rank(self.policy)
    }

    fn condition(&self) -> (&str, &str) {
        (&self.check, &self.input)
    }
}

struct Condition<'a> {
    name: &'a str,
    check: &'a str,
    input: Option<String>,
    terms: Terms,
    declared: Option<(&'static str, String)>,
}

impl<'a> Condition<'a> {
    fn read_all(args: &'a Value) -> Result<Vec<Self>, String> {
        let mut seen = BTreeSet::new();
        let read = |c: &'a Value| {
            let field = |key: &str| c[key].as_str();
            let (name, check) = (field("name").unwrap_or_default(), field("check").unwrap_or_default());
            let proof = if is_proof(check) {
                check.to_string()
            } else {
                deals::rules_accept_dot(check).map_err(|e| format!("{name}: {e}"))?;
                format!("check-{}", deals::hash(check.as_bytes()))
            };
            let input = field("input").map(normal);
            let hash = input.as_ref().map_or(NONE.into(), |input| deals::hash(input.as_bytes()));
            if !seen.insert((proof.clone(), hash.clone())) {
                return Err(format!("{name}: the same check and input twice"));
            }
            let environment = field("environment").map_or_else(local, str::to_string);
            let is_local = environment == local();
            let declared = field("scope").map(|scope| (SCOPES[rank(scope)], field("evidence").unwrap_or(NONE).into()));
            if let Some((scope, evidence)) = &declared
                && matches!(*scope, "proved" | "tested" | "failed")
                && (is_local || evidence == NONE)
            {
                return Err(format!("{name}: only another environment's run is declared {scope}, with its evidence"));
            }
            let policy = SCOPES[rank(field("policy").unwrap_or("tested"))];
            Ok(Self { name, check, input, terms: Terms { check: proof, input: hash, environment, policy }, declared })
        };
        args["conditions"].as_array().into_iter().flatten().map(read).collect()
    }

    /// Scope and evidence of a run made now. A text that keeps the rules is tested, never proved.
    fn run(&self, ledger: &deals::Ledger, body: &str) -> Result<(&'static str, String), &'static str> {
        if self.terms.environment != local() {
            return Err("unsupported");
        }
        let judged = match &self.input {
            None => body,
            Some(input) => body
                .lines()
                .find_map(|line| {
                    let case = line.strip_prefix("case ")?;
                    let found = case.match_indices(" => ").find(|(at, _)| normal(&case[..*at]) == *input);
                    found.map(|(at, sign)| &case[at + sign.len()..])
                })
                .ok_or("missing")?,
        };
        let mut own = deals::Ledger::default();
        let ledger = if is_proof(self.check) {
            ledger.proof(self.check).map_err(|_| "missing")?;
            ledger
        } else {
            own.add(0, &format!("check {}", market::hex(self.check))).map_err(|_| "unsupported")?;
            &own
        };
        let passes = ledger.draft(judged).ok().and_then(|mut draft| draft(&self.terms.check)).ok_or("unsupported")?;
        let scope = if passes { "tested" } else { "failed" };
        let (check, input) = self.terms.condition();
        let run = format!("wtn-run-v1 {check} {input} {scope} {}", deals::hash(judged.as_bytes()));
        Ok((scope, deals::hash(run.as_bytes())))
    }
}

#[derive(Clone)]
struct Record {
    id: String,
    by: String,
    name: String,
    terms: Terms,
    scope: &'static str,
    run: String,
}

fn fields<'a, const N: usize>(text: &'a str, kind: &str, names: [&str; N]) -> Option<[&'a str; N]> {
    let mut words = text.split(' ');
    let mut found = [""; N];
    words.next().filter(|word| *word == kind)?;
    for (value, name) in found.iter_mut().zip(names) {
        *value = words.next()?.strip_prefix(name)?.strip_prefix('=')?;
    }
    words.next().is_none().then_some(found)
}

impl Record {
    const KIND: &str = "wtn-check";

    fn text(name: &str, terms: &Terms, scope: &str, run: &str) -> String {
        let Terms { check, input, environment, policy } = terms;
        let kind = Self::KIND;
        format!(
            "{kind} name={name} check={check} input={input} env={environment} policy={policy} scope={scope} run={run}"
        )
    }

    fn read(s: &needs::Statement) -> Option<Self> {
        let names = ["name", "check", "input", "env", "policy", "scope", "run"];
        let [name, check, input, environment, policy, scope, run] = fields(s.text, Self::KIND, names)?;
        let is_hash = |word| word == NONE || watch_token(word);
        let valid = is_proof(check) && is_hash(input) && is_hash(run) && rank(policy) < POLICIES;
        let scope = *SCOPES.get(rank(scope)).filter(|_| valid)?;
        let (check, input, environment) = (check.into(), input.into(), environment.into());
        let terms = Terms { check, input, environment, policy: SCOPES[rank(policy)] };
        Some(Self { id: s.name.into(), by: s.by.into(), name: name.into(), terms, scope, run: run.into() })
    }
}

struct Version {
    id: String,
    by: String,
    body: String,
    claim: Option<String>,
    from: Vec<String>,
    retracted: bool,
}

impl Version {
    const KIND: &str = "wtn-version";

    fn find(document: &needs::Document, id: &str) -> Result<(u64, Self), String> {
        let read = |s: &needs::Statement, at| {
            let [body, claim] = fields(s.text, Self::KIND, ["body", "claim"])?;
            (s.kind == "provenance" && watch_token(body)).then(|| {
                let version = Self {
                    id: s.name.into(),
                    by: s.by.into(),
                    body: body.into(),
                    claim: Some(claim.to_string()).filter(|claim| claim != NONE),
                    from: s.from.iter().map(|id| id.to_string()).collect(),
                    retracted: s.retracted,
                };
                (at, version)
            })
        };
        document.get(id, read).flatten().ok_or_else(|| format!("{id} isn't a recorded version, by its full ID"))
    }
}

/// The last word of each reviewer on each condition and environment, how many statements there are about the version,
/// and how many of them can't be read or weren't looked at.
fn records(document: &needs::Document, id: &str) -> (Vec<Record>, usize, usize) {
    let (count, all) = document.about(id, RECORDS, |s| {
        (s.kind == "evidence" && !s.retracted && s.text.starts_with(Record::KIND)).then(|| Record::read(s))
    });
    let mut skipped = count.saturating_sub(RECORDS);
    let mut last = BTreeMap::new();
    for (at, record) in all.into_iter().enumerate().filter_map(|(at, record)| Some((at, record?))) {
        let Some(record) = record else {
            skipped += 1;
            continue;
        };
        let terms = record.terms.clone();
        last.insert((terms.check, terms.input, terms.environment, record.by.clone()), (at, record));
    }
    let mut last: Vec<_> = last.into_values().collect();
    last.sort_by_key(|(at, _)| *at);
    (last.into_iter().map(|(_, record)| record).collect(), count, skipped)
}

#[derive(Clone, Copy)]
struct State {
    scope: &'static str,
    passes: bool,
}

impl State {
    /// A failure and a pass are a conflict, and the strictest policy decides what passes.
    fn of(records: &[&Record]) -> Option<Self> {
        let failed = records.iter().filter(|r| r.scope == "failed").count();
        if failed > 0 {
            let is_split = records.iter().any(|r| rank(r.scope) < POLICIES);
            return Some(Self { scope: if is_split { "conflict" } else { "failed" }, passes: false });
        }
        let scope = records.iter().map(|r| r.scope).min_by_key(|scope| rank(scope))?;
        Some(Self { scope, passes: records.iter().all(|r| r.terms.passes(scope)) })
    }

    fn urgency(&self) -> usize {
        ["out_of_scope", "assumed", "unverified", "conflict", "failed"]
            .iter()
            .position(|scope| *scope == self.scope)
            .unwrap_or(2)
    }
}

/// What a version and those before it tell of one condition. `repaired`: it failed and passed later.
#[derive(Clone, Copy)]
struct Known {
    state: State,
    passed: bool,
    failed: bool,
    repaired: bool,
}

struct Step<'a> {
    version: usize,
    state: State,
    regressed: bool,
    /// Every parent was in the same state.
    unchanged: bool,
    records: Vec<&'a Record>,
}

struct Trail<'a> {
    steps: Vec<Step<'a>>,
    end: Known,
}

/// A version and all it was made from, parents first.
struct Lineage {
    versions: Vec<(Version, Vec<Record>)>,
    parents: Vec<Vec<usize>>,
    skipped: usize,
}

impl Lineage {
    fn read(document: &needs::Document, head: &str) -> Result<Self, String> {
        let mut found = BTreeMap::new();
        let mut places = HashMap::new();
        let mut open = vec![head.to_string()];
        while let Some(id) = open.pop() {
            if places.contains_key(&id) {
                continue;
            }
            if found.len() == VERSIONS {
                return Err(format!("{head} has more than {VERSIONS} versions behind it"));
            }
            let (at, version) = Version::find(document, &id)?;
            open.extend(version.from.iter().cloned());
            places.insert(id, at);
            found.insert(at, version);
        }
        let order: Vec<u64> = found.keys().copied().collect();
        let index = |id: &String| order.binary_search(&places[id]).expect("every parent was found");
        let parents = found.values().map(|version| version.from.iter().map(index).collect()).collect();
        let mut skipped = 0;
        let versions = found.into_values().map(|version| {
            let (records, _, unread) = records(document, &version.id);
            skipped += unread;
            (version, records)
        });
        Ok(Self { versions: versions.collect(), parents, skipped })
    }

    fn trails(&self) -> BTreeMap<(&str, &str), Trail<'_>> {
        let all = self.versions.iter().flat_map(|(_, records)| records);
        let conditions: BTreeSet<_> = all.map(|record| record.terms.condition()).collect();
        conditions.into_iter().filter_map(|condition| Some((condition, self.trail(condition)?))).collect()
    }

    /// Follows only the links between versions, so a sibling branch never counts.
    fn trail(&self, condition: (&str, &str)) -> Option<Trail<'_>> {
        let mut known: Vec<Option<Known>> = Vec::with_capacity(self.versions.len());
        let mut steps = Vec::new();
        for (version, (_, records)) in self.versions.iter().enumerate() {
            let before = self.parents[version].iter().filter_map(|parent| known[*parent]).map(|mut parent| {
                if parent.state.passes {
                    parent.state = State { scope: "unverified", passes: false };
                }
                parent
            });
            let before = before.reduce(|a, b| Known {
                state: if a.state.urgency() >= b.state.urgency() { a.state } else { b.state },
                passed: a.passed || b.passed,
                failed: a.failed || b.failed,
                repaired: a.repaired || b.repaired,
            });
            let records: Vec<_> = records.iter().filter(|r| r.terms.condition() == condition).collect();
            let Some(state) = State::of(&records) else {
                known.push(before);
                continue;
            };
            let failed = state.scope == "failed";
            let was = |look: fn(&Known) -> bool| before.as_ref().is_some_and(look);
            let parents = &self.parents[version];
            let unchanged = !parents.is_empty()
                && parents.iter().all(|parent| known[*parent].is_some_and(|k| k.state.scope == state.scope));
            steps.push(Step { version, state, regressed: failed && was(|b| b.passed), unchanged, records });
            known.push(Some(Known {
                state,
                passed: state.passes || (!failed && was(|b| b.passed)),
                failed: failed || (!state.passes && was(|b| b.failed)),
                repaired: was(|b| b.repaired) || (state.passes && was(|b| b.failed)),
            }));
        }
        Some(Trail { steps, end: known.pop()?? })
    }
}

fn brief(record: &Record) -> Value {
    json!({"id":record.id,"by":record.by,"scope":record.scope,"environment":record.terms.environment,
        "policy":record.terms.policy,"run":record.run})
}

pub(super) fn version_lineage(document: &needs::Document, id: &str, details: bool) -> Result<Value, String> {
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
fn body(ledger: &deals::Ledger, args: &Value, version: Option<&Version>) -> Result<Option<String>, String> {
    if let Some(text) = args["text"].as_str() {
        return if args.get("claim").is_some() { Err("send text or claim".into()) } else { Ok(Some(text.into())) };
    }
    claim_of(args, version).map(|claim| ledger.content(claim)).transpose()
}

pub(super) fn record_checks(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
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
pub(super) fn replay_checks(m: &mut Market, actor: Option<&str>, args: &Value) -> Result<Value, String> {
    let conditions = Condition::read_all(args)?;
    let document = m.needs.read()?;
    let (_, version) = Version::find(document, args["id"].as_str().unwrap_or_default())?;
    let (records, _, unread) = records(document, &version.id);
    let granted = access::granted(m, actor, "", claim_of(args, Some(&version)))?;
    let ledger = m.deals.read()?;
    let text = body(ledger, args, Some(&version))?;
    let source = match &text {
        None => "missing",
        Some(text) if deals::hash(text.as_bytes()) != version.body => "tampered",
        Some(_) => "same",
    };
    let locked = claim_of(args, Some(&version)).and_then(|claim| access::check(ledger, actor, &granted, claim).err());
    let mut items = Vec::new();
    for condition in &conditions {
        let recorded: Vec<_> = records.iter().filter(|r| r.terms.condition() == condition.terms.condition()).collect();
        let is_published = || recorded.iter().any(|r| r.terms.environment == local() && r.run != NONE);
        let run = match &text {
            Some(_) if source == "same" && locked.is_some() && !is_published() => Err("withheld"),
            Some(text) if source == "same" => condition.run(ledger, text),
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
pub(super) fn reuse_checks(m: &mut Market, args: &Value) -> Result<Value, String> {
    let conditions = Condition::read_all(args)?;
    let lineage = Lineage::read(m.needs.read()?, args["id"].as_str().unwrap_or_default())?;
    let (version, _) = lineage.versions.last().ok_or("no version")?;
    let is_given = args.get("text").is_some() || args.get("claim").is_some();
    let text = if is_given { body(m.deals.read()?, args, None)? } else { None };
    let hash = text.map_or_else(|| version.body.clone(), |text| deals::hash(text.as_bytes()));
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
