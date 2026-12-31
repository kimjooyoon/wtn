//! What was checked on each version of a deliverable, read from signed statements of the needs document:
//! `provenance VERSION by WHO from PARENTS` holds the hash of a body and `evidence RUN by WHO about VERSION` one
//! result. A parent has to be defined above its child, so a missing parent or a cycle can't be written. Only hashes
//! are published, never a body, an input or a log.
pub(super) mod follow_ups;
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod checks;
mod schema;

pub(super) use self::schema::{
    RECORD_CHECKS, REPLAY_CHECKS, REUSE_CHECKS, VERSION_LINEAGE, conditions_schema, valid_conditions,
};
pub(super) use checks::{record_checks, replay_checks, reuse_checks, version_lineage};
const VERSIONS: usize = 256;
const RECORDS: usize = 4096;
/// From strongest to weakest. A policy is the weakest of the first three that still passes.
const SCOPES: [&str; 6] = ["proved", "tested", "assumed", "out_of_scope", "unverified", "failed"];
const POLICIES: usize = 3;
const NONE: &str = "-";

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
