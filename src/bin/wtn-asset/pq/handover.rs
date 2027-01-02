use super::{images, observe, rule, *};
use crate::pq::{
    ALGORITHM, DOMAIN, Engine, STANDARD, Suite, Trust, anchor, public_keys, suite, transition::gates, verify_signed,
};
use std::{collections::BTreeSet, ffi::OsString, time::Instant};

#[path = "custody.rs"]
pub(crate) mod custody;
#[path = "first.rs"]
pub(crate) mod first;
#[path = "succession.rs"]
pub(crate) mod succession;

pub(super) const RECORD: &str = "wtn.pq-handover.1";
const ID: &str = "wtn.native.pq-handover.1";
const PERIOD: u64 = 90;
const INITIAL: [Purpose; 6] =
    [Purpose::Transfer, Purpose::Credit, Purpose::Receipt, Purpose::Recovery, Purpose::Release, Purpose::Update];
const BENEFICIARIES: [&str; 2] = ["founder", "ecosystem_agent_rewards"];
const ROLES_BOUND: [&str; 16] = [
    "retire_validators",
    "original_policy",
    "founder_consent",
    "pool_consent",
    "prepare",
    "vote",
    "transfer",
    "credit",
    "receipt",
    "checkpoint",
    "recovery",
    "release",
    "update",
    "founder_possession",
    "pool_possession",
    "external_latest",
];
type Signatures = Vec<(usize, String)>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    first_appointments: [Purpose; 6],
    approvals: [Trust; 3],
    incoming: [Trust; 9],
    holders: [Trust; 2],
    latest: Trust,
}

struct Policy {
    id: &'static str,
    groups: Vec<Trust>,
    pins: Vec<String>,
    state: Vec<u8>,
    expected: [String; 6],
}

fn scope(t: &Trust, subject_sha256: String) -> Scope {
    Scope { purpose: t.purpose, height: 2, parent: crate::HEAD.into(), subject_sha256 }
}

impl Policy {
    fn bind(retiring: Trust, p: Proposal, artifact: String, mandate: Option<&str>) -> Result<Self> {
        if p.first_appointments != INITIAL || !hash(&artifact) {
            return Err("pq_first_appointments");
        }
        let mut groups = vec![retiring];
        groups.extend(p.approvals);
        groups.extend(p.incoming);
        groups.extend(p.holders);
        groups.push(p.latest);
        let mut pins = Vec::with_capacity(groups.len());
        let mut used = BTreeSet::new();
        for (i, t) in groups.iter().enumerate() {
            let role = match i {
                0 | 15 => Purpose::Checkpoint,
                1..=3 => Purpose::Update,
                4..=12 => ROLES[i - 4],
                _ => Purpose::Transfer,
            };
            let suite = Suite::from(t)?;
            if t.purpose != role || (i == 0 && mandate.is_none()) != (suite == Suite::Archive) || i > 0 && t.end < 3 {
                return Err("pq_handover_scope");
            }
            if matches!(i, 4..=5 | 9) && (t.threshold != 3 || t.keys.len() != 3 || t.keys != groups[4].keys) {
                return Err("pq_roster");
            }
            let pin = digest(&canonical(t)?);
            let s = scope(t, POLICY.into());
            let (_, keys) = public_keys(t, &s, &pin, &digest(&canonical(&s)?))?;
            if i == 15 && (keys.len() < 3 || 3 * t.threshold <= 2 * keys.len()) {
                return Err("pq_quorum");
            }
            if !matches!(i, 5 | 9) {
                for key in keys {
                    let alg = match suite {
                        Suite::Archive => &aws_lc_rs::signature::ML_DSA_65,
                        Suite::Category5 => &aws_lc_rs::signature::ML_DSA_87,
                    };
                    aws_lc_rs::signature::ParsedPublicKey::new(alg, &key).map_err(|_| "pq_key")?;
                    if !used.insert(key) {
                        return Err("pq_key_overlap");
                    }
                }
            }
            pins.push(pin);
        }
        let (id, binding) = match mandate {
            Some(pin) => (succession::VERSION, json!([suite::NEXT, pin])),
            None => (ID, json!(suite::NEXT)),
        };
        let state = canonical(&(
            id,
            CHAIN,
            GENESIS,
            POLICY,
            crate::HEAD,
            crate::PINNED[4].2,
            binding,
            ("key_only", 1, 0, crate::TOTAL, BENEFICIARIES, [crate::SHARE; 2]),
            ("first_appointments", INITIAL),
            &artifact,
            ROLES_BOUND,
            &pins,
        ))?;
        let expected = [pins[1].clone(), pins[2].clone(), pins[3].clone(), pins[15].clone(), artifact, digest(&state)];
        if expected.iter().collect::<BTreeSet<_>>().len() != expected.len() {
            return Err("pq_pins");
        }
        Ok(Self { id, groups, pins, state, expected })
    }

    fn message(&self, i: usize, fresh: &Value) -> Result<(Scope, Vec<u8>)> {
        let name = ROLES_BOUND[i];
        let subject = digest(&canonical(&(self.id, name, &self.expected[5], fresh))?);
        let s = scope(&self.groups[i], subject);
        let msg = canonical(&(self.id, CHAIN, GENESIS, POLICY, &self.pins[i], &s))?;
        Ok((s, msg))
    }

    fn archive(&self, input: &mut impl BufRead) -> Result<[u32; 15]> {
        let mut counts = [0; 15];
        for (i, count) in counts.iter_mut().enumerate() {
            let rows: Signatures = super::super::frame(input, LIMIT)?;
            if (4..=14).contains(&i) && rows.len() != self.groups[i].keys.len() {
                return Err("pq_possession");
            }
            let (s, msg) = self.message(i, &Value::Null)?;
            *count = verify_signed(&self.groups[i], &s, &rows, &self.pins[i], &digest(&canonical(&s)?), &msg)?;
        }
        Ok(counts)
    }

    fn verify(&self, input: &mut impl BufRead, fresh: &Value) -> Result<[u32; 16]> {
        let mut counts = [0; 16];
        counts[..15].copy_from_slice(&self.archive(input)?);
        let (s, msg) = self.message(15, fresh)?;
        let rows: Signatures = super::super::frame(input, LIMIT)?;
        counts[15] = verify_signed(&self.groups[15], &s, &rows, &self.pins[15], &digest(&canonical(&s)?), &msg)?;
        eof(input)?;
        Ok(counts)
    }

    fn report(&self, mode: &str) -> Value {
        json!({"id":self.id,"op":mode,"candidate":self.expected,"suite":suite::NEXT,"height":1,"head":crate::HEAD,
            "scope":"detached_handover_only","ledger_replayed":false,"approved":false,
            "genesis_signatures":3,"issued_period":0,"issued":crate::TOTAL,"mint":0,"balance_delta":0,
            "chain_write":false,"local_write":false,"operator_model":"single","independent_control":null,
            "external_pins_authenticated":null,"issuer_authorized":null,"current":null,"runtime":null,
            "sign":false,"install":false,"activation":false,"authority":[],"ready":false,"retry":false})
    }
}

fn eof(input: &mut impl BufRead) -> Result<()> {
    if !input.fill_buf().map_err(|_| "pq_input")?.is_empty() {
        return Err("pq_extent");
    }
    Ok(())
}

fn check_record(dir: &Path, stage: bool, state: &[u8]) -> Result<File> {
    let lock = exclusive(dir)?;
    if record_bytes(&dir.join(super::RECORD))?.is_some() {
        return Err("pq_floor_conflict");
    }
    let old = record_bytes(&dir.join(RECORD))?;
    if stage {
        rule::compare(rule::Check::Init(old.is_some()))?;
    } else {
        rule::compare(rule::Check::Read(old.as_deref().map(|r| r == state)))?;
    }
    Ok(lock)
}

fn commit<T>(dir: &Path, stage: bool, state: &[u8], check: impl FnOnce() -> Result<T>) -> Result<T> {
    let lock = check_record(dir, stage, state)?;
    if stage { persist(dir, &lock, RECORD, state, true, check) } else { check() }
}

struct Challenge {
    opened: u64,
    expires: u64,
    fresh: Value,
    stage: bool,
}

impl Challenge {
    fn new(stage: bool, opened: u64) -> Result<Self> {
        let mut nonce = [0; 32];
        aws_lc_rs::rand::fill(&mut nonce).map_err(|_| "pq_random")?;
        let expires = opened.checked_add(PERIOD).ok_or("pq_clock")?;
        let fresh = json!([if stage { "stage" } else { "read" }, lines::to_hex(&nonce), opened, expires]);
        Ok(Self { opened, expires, fresh, stage })
    }

    fn receive(
        &self,
        p: &Policy,
        input: &mut impl BufRead,
        bin: &Path,
        dir: &Path,
        clock: impl FnOnce() -> Result<(u64, u64)>,
    ) -> Result<Value> {
        let counts = p.verify(input, &self.fresh)?;
        let checked = commit(dir, self.stage, &p.state, || {
            if digest(&images::manifest(bin)?) != p.expected[4] {
                return Err("pq_images_changed");
            }
            let (checked, elapsed) = clock()?;
            gates::window([self.opened, self.opened, self.expires, checked, elapsed])?;
            Ok(checked)
        })?;
        let mut report = p.report(if self.stage { "stage" } else { "read" });
        report["signature_counts"] = json!(counts);
        report["challenge_verified"] = json!(true);
        report["checked_at"] = json!(checked);
        report["expires_at"] = json!(self.expires);
        report["local_write"] = json!(self.stage);
        report["next"] = json!("read");
        Ok(report)
    }
}

fn external(roots: &[OsString]) -> Result<[&str; 6]> {
    if roots.len() != 6 {
        return Err("pq_pins");
    }
    let pins: [&str; 6] = std::array::from_fn(|i| roots[i].to_str().unwrap_or(""));
    if !pins.iter().all(|s| hash(s)) || pins.iter().collect::<BTreeSet<_>>().len() != 6 {
        return Err("pq_pins");
    }
    Ok(pins)
}

pub(crate) fn run(mut input: impl BufRead, out: impl Write, args: &[OsString]) -> Result<String> {
    frames(&mut input, out, args, None, anchor::pinned, |start| Ok((observe::now()?, start.elapsed().as_secs())))
}

pub(in crate::pq::transition) fn frames<R: BufRead>(
    input: &mut R,
    mut out: impl Write,
    args: &[OsString],
    mandate: Option<&str>,
    origin: impl FnOnce(&mut R) -> Result<anchor::Origin>,
    clock: impl FnOnce(Instant) -> Result<(u64, u64)>,
) -> Result<String> {
    let [mode, bin, tail @ ..] = args else { return Err("pq_pins") };
    let bin = Path::new(bin);
    let supplied = match (mode.to_str(), tail) {
        (Some("plan"), []) => None,
        (Some(op @ ("stage" | "read")), [dir, roots @ ..]) if roots.len() == 6 => {
            Some((op == "stage", Path::new(dir), external(roots)?))
        }
        _ => return Err("pq_pins"),
    };
    if matches!(supplied, Some((true, _, _))) && mandate.is_none() {
        return Err("pq_succession_required");
    }
    let origin = origin(input)?;
    let p = Policy::load(input, origin, digest(&images::manifest(bin)?), mandate)?;
    let Some((stage, dir, pins)) = supplied else {
        eof(input)?;
        let mut plan = p.report("plan");
        plan["statement"] = serde_json::from_slice(&p.state).map_err(|_| "pq_format")?;
        return Ok(plan.to_string());
    };
    if pins != p.expected.each_ref().map(String::as_str) {
        return Err("pq_handover_pins");
    }
    drop(check_record(dir, stage, &p.state)?);
    let start = Instant::now();
    let challenge = Challenge::new(stage, observe::now()?)?;
    let requests: Vec<_> = (if stage { 0..16 } else { 15..16 })
        .map(|i| {
            let (_, msg) = p.message(i, if i == 15 { &challenge.fresh } else { &Value::Null })?;
            Ok(json!([ROLES_BOUND[i], STANDARD.encode(msg)]))
        })
        .collect::<Result<_>>()?;
    let prompt = json!({"id":p.id,"challenge":challenge.fresh,"candidate":p.expected,
        "messages":requests,"authority":[],"sign":false,"retry":false});
    writeln!(out, "{prompt}").and_then(|_| out.flush()).map_err(|_| "pq_output")?;
    Ok(challenge.receive(&p, input, bin, dir, || clock(start))?.to_string())
}

pub(in crate::pq::transition) fn profile() -> Value {
    json!({"id":ID,"argv":["wtn-asset","pq-handover","plan","BIN_DIR"],
        "verified":["read","BIN_DIR","PRIVATE_DIR","POLICY_ROOT","FOUNDER_ROOT","POOL_ROOT","LATEST_ROOT","IMAGES","CHECKPOINT"],
        "stdin":["proof stdin","proposal","LF"],"proposal":["first_appointments","approvals","incoming","holders","latest"],
        "first_appointments":INITIAL,"approvals":["original_policy","founder","pool"],"incoming":ROLES,
        "holders":BENEFICIARIES,"trust":["update","role_order","transfer","checkpoint"],
        "candidate":["policy_root","founder_root","pool_root","latest_root","artifact","checkpoint"],
        "challenge":["op","nonce","opened","expires"],"seconds":PERIOD,"order":ROLES_BOUND,
        "messages":["role","base64"],"reply":"15 historical lists and 1 fresh ML-DSA-87 list, LF then EOF",
        "subject_sha256":["id","role","checkpoint","null except challenge for external_latest"],
        "message":["id","chain","genesis","policy","trust_sha256","scope"],
        "read_reuse":"first 15 archived proofs plus fresh external_latest","external_latest_quorum":"n>=3, 3t>2n",
        "possession":"every incoming and holder key","previous":"pinned genesis validators, retirement only",
        "requires":["all_six_independent_pins","latest_authority_outside_restore_domain","private_directory","caller_io_deadline"],
        "independent_roots_required":true,"no_pin_from_plan":true,
        "scope_height":2,"ledger_height":1,"scope":"detached_first_appointment_and_custody_record_only",
        "on_uncertain_stage":"read","recheck":"fresh_external_latest_every_read","record":RECORD,
        "activation":false,"authority":[],"retry":false,"exit":{"1":"refused","2":"hold"}})
}
