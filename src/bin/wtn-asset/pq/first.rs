use super::*;
use crate::pq::transition::{DOMAIN, Plan, floor, frame};
use custody::opening::{self, Opening};
use observe::finality;

const ID: &str = "wtn.native.pq-first.1";
const RECORDS: &str = "wtn.native.pq-records.1";
const SUBDIR: &str = "wtn.pq-active.1";
const STATIC: [usize; 3] = [9, 4, 5];

fn pins(args: &[OsString]) -> Result<Vec<&str>> {
    let rows = args.iter().map(|s| s.to_str().unwrap_or_default()).collect::<Vec<_>>();
    if rows.iter().any(|s| !hash(s)) || rows.iter().collect::<BTreeSet<_>>().len() != rows.len() {
        return Err("pq_pins");
    }
    Ok(rows)
}

pub(crate) fn records(mut input: impl BufRead, args: &[OsString]) -> Result<String> {
    let [_, _] = args else { return Err("pq_pins") };
    let roots = pins(args)?;
    let (_, opening) = opening::pinned(&mut input)?;
    let (mut report, _) = wtn::records::detached(input, roots[0], roots[1], &opening.archive)?;
    report["id"] = json!(RECORDS);
    report["base"] = json!([1, crate::HEAD]);
    report["current"] = Value::Null;
    report["canonical_claims"] = Value::Null;
    report["issuer_authorized"] = Value::Null;
    report["retry"] = json!(false);
    Ok(report.to_string())
}

struct Candidate {
    checkpoint: Checkpoint,
    latest: String,
    state: finality::LedgerState,
    events: String,
}

impl Candidate {
    fn build(p: &Policy, opening: &Opening, input: &mut impl BufRead, roots: &[&str], size: u64) -> Result<Self> {
        let mut packet = Vec::new();
        let n = input.take(LIMIT + 1).read_until(b'\n', &mut packet).map_err(|_| "pq_input")?;
        if n as u64 > LIMIT || packet.last() != Some(&b'\n') {
            return Err("pq_extent");
        }
        let (_, event) = wtn::records::detached(&packet[..], roots[6], roots[7], &opening.archive)?;
        let line = event.ok_or("pq_first_event")?;
        let (state, events) = finality::LedgerState::extend(&opening.archive[0], &line, &opening.checkpoint)?;
        let next = State {
            version: DOMAIN.into(),
            chain: CHAIN.into(),
            genesis: GENESIS.into(),
            policy: POLICY.into(),
            height: 2,
            head: state.head(2, crate::HEAD, &events)?,
            release: 1,
            artifact_sha256: p.expected[4].clone(),
            trust: std::array::from_fn(|i| p.pins[i + 4].clone()),
        };
        let plan = Plan { previous_sha256: p.expected[5].clone(), next, artifact_bytes: size };
        let plan_sha256 = digest(&canonical(&(ID, &roots[..8], &plan))?);
        let checkpoint = Checkpoint {
            version: floor::ID.into(),
            previous_checkpoint_sha256: crate::HEAD.into(),
            previous_sha256: plan.previous_sha256,
            parent: crate::HEAD.into(),
            plan_sha256,
            state: plan.next,
        };
        floor::statement(&checkpoint)?;
        let latest = digest(&canonical(&checkpoint)?);
        if roots.len() == 10 && (roots[8] != checkpoint.plan_sha256 || roots[9] != latest) {
            return Err("pq_first_pins");
        }
        Ok(Self { checkpoint, latest, state, events })
    }

    fn message(&self, p: &Policy, i: usize, live: Option<&str>) -> Result<(Scope, Vec<u8>)> {
        let (domain, subject) = match live {
            Some(binding) => (ID, digest(&canonical(&(ID, ROLES_BOUND[i], binding))?)),
            None if i == 9 => (floor::ID, self.latest.clone()),
            None if i == 4 || i == 5 => (finality::DOMAIN, finality::subject(&self.checkpoint)?),
            _ => return Err("pq_first_role"),
        };
        let trust = &p.groups[i];
        if Suite::from(trust)? != Suite::Category5 {
            return Err("pq_first_suite");
        }
        let s = scope(trust, subject);
        let msg = floor::proof_message(domain, &p.pins[i], &s)?;
        Ok((s, msg))
    }

    fn requests(&self, p: &Policy, indices: &[usize], live: Option<&str>) -> Result<Vec<(&'static str, String)>> {
        indices
            .iter()
            .map(|&i| {
                let (_, bytes) = self.message(p, i, live)?;
                Ok((ROLES_BOUND[i], STANDARD.encode(bytes)))
            })
            .collect()
    }

    fn signatures<const N: usize>(
        &self,
        p: &Policy,
        input: &mut impl BufRead,
        ids: [usize; N],
        live: Option<&str>,
    ) -> Result<[u32; N]> {
        let mut counts = [0; N];
        for (n, i) in ids.into_iter().enumerate() {
            let (s, data) = self.message(p, i, live)?;
            let list: Signatures = frame(input, LIMIT)?;
            counts[n] = verify_signed(&p.groups[i], &s, &list, &p.pins[i], &digest(&canonical(&s)?), &data)?;
        }
        Ok(counts)
    }
}

const LIVE: [usize; 15] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

fn precheck(dir: &Path, p: &Policy, op: &str, c: &Checkpoint) -> Result<()> {
    let _parent = check_record(dir, false, &p.state)?;
    let target = dir.join(SUBDIR);
    let _child = exclusive(&target)?;
    if record_bytes(&target.join(RECORD))?.is_some() {
        return Err("pq_floor_conflict");
    }
    let old = stored(&target.join(floor::RECORD))?;
    let check = match (op, old) {
        ("read", Some(old)) => rule::Check::Read(Some(canonical(&old)? == canonical(c)?)),
        ("read", None) => rule::Check::Read(None),
        (_, old) => rule::Check::Init(old.is_some()),
    };
    rule::compare(check)
}

pub(crate) fn run(mut input: impl BufRead, out: impl Write, args: &[OsString]) -> Result<String> {
    frames(&mut input, out, args, None, opening::pinned, |start| Ok((observe::now()?, start.elapsed().as_secs())))
}

pub(in crate::pq::transition) fn frames<R: BufRead>(
    input: &mut R,
    mut out: impl Write,
    args: &[OsString],
    mandate: Option<&str>,
    history: impl FnOnce(&mut R) -> Result<(anchor::Origin, Opening)>,
    clock: impl FnOnce(Instant) -> Result<(u64, u64)>,
) -> Result<String> {
    let [op, bin, dir, tail @ ..] = args else { return Err("pq_pins") };
    let op = match op.to_str() {
        Some("plan") if matches!(tail.len(), 8 | 10) => "plan",
        Some(mode @ ("init" | "read")) if tail.len() == 10 => mode,
        _ => return Err("pq_pins"),
    };
    if op == "init" && mandate.is_none() {
        return Err("pq_succession_required");
    }
    let (bin, dir, roots) = (Path::new(bin), Path::new(dir), pins(tail)?);
    let (origin, opening) = history(input)?;
    let manifest = images::manifest(bin)?;
    let p = Policy::load(input, origin, digest(&manifest), mandate)?;
    if roots[..6] != p.expected {
        return Err("pq_handover_pins");
    }
    let archived = p.archive(input)?;
    let c = Candidate::build(&p, &opening, input, &roots, manifest.len() as u64)?;
    let matched = roots.len() == 10;
    let mut report = json!({"id":ID,"op":op,"suite":suite::NEXT,"height":2,"release":1,
        "plan_sha256":c.checkpoint.plan_sha256,"checkpoint_sha256":c.latest,"head":c.checkpoint.state.head,
        "checkpoint_trust_sha256":p.pins[9],"release_trust_sha256":p.pins[11],"images_sha256":roots[4],
        "handover_sha256":roots[5],"archived":archived,"pins_matched":matched,"events_replayed":true,
        "needs_records":1,"deals_records":0,"balance_delta":0,"mint":0,"chain_write":false,
        "current":null,"canonical_claims":null,"independent_control":null,"operator_count":1,
        "external_pins_authenticated":null,"issuer_authorized":null,"local_write":false,
        "activation":false,"install":false,"authority":[],"approved":false,"sign":false,"retry":false});
    if op == "plan" {
        eof(input)?;
        precheck(dir, &p, op, &c.checkpoint)?;
        images::verify_full(bin, roots[4], &c.checkpoint.state.artifact_sha256)?;
        report["checkpoint_base64"] = json!(STANDARD.encode(canonical(&c.checkpoint)?));
        let header = c.state.first_header(&c.events)?;
        if digest(&header) != c.checkpoint.state.head {
            return Err("pq_finality_head");
        }
        report["header_base64"] = json!(STANDARD.encode(header));
        if matched {
            report["messages"] = json!(c.requests(&p, &STATIC, None)?);
        }
        return Ok(report.to_string());
    }
    let (_, certified) = certify(input, &p.pins[9], &c.latest)?;
    let votes = c.signatures(&p, input, [4, 5], None)?;
    precheck(dir, &p, op, &c.checkpoint)?;
    let start = Instant::now();
    let opened = observe::now()?;
    let expires = opened.checked_add(PERIOD).ok_or("pq_clock")?;
    let mut nonce = [0; 32];
    aws_lc_rs::rand::fill(&mut nonce).map_err(|_| "pq_random")?;
    let challenge = canonical(&(ID, op, &roots, 2, &c.checkpoint.state.head, lines::to_hex(&nonce), opened, expires))?;
    let binding = digest(&challenge);
    let messages = c.requests(&p, &LIVE, Some(&binding))?;
    let prompt = json!({"id":ID,"challenge":STANDARD.encode(challenge),"messages":messages,
        "sign":false,"retry":false,"authority":[]});
    writeln!(out, "{prompt}").and_then(|_| out.flush()).map_err(|_| "pq_output")?;
    let live = c.signatures(&p, input, LIVE, Some(&binding))?;
    eof(input)?;
    let _parent = check_record(dir, false, &p.state)?;
    let target = dir.join(SUBDIR);
    let checked_at = checked(&target, op, &c.checkpoint, || {
        if record_bytes(&target.join(RECORD))?.is_some() {
            return Err("pq_floor_conflict");
        }
        images::verify_full(bin, roots[4], &c.checkpoint.state.artifact_sha256)?;
        let (checked, elapsed) = clock(start)?;
        gates::window([opened, opened, expires, checked, elapsed])?;
        Ok(checked)
    })?;
    report["verification"] = json!({"checkpoint":certified,"prepare":votes[0],"vote":votes[1],
        "challenge_sha256":binding,"counts":live,"checked_at":checked_at,"expires_at":expires});
    report["local_write"] = json!(op == "init");
    report["next"] = match mandate {
        Some(pin) => json!(["wtn-asset", "pq-succession", pin, "first", "read"]),
        None => json!(["wtn-asset", "pq-first", "read"]),
    };
    Ok(report.to_string())
}

pub(in crate::pq::transition) fn profile() -> Value {
    json!({"id":ID,"argv":["wtn-asset","pq-first","MODE","BIN_DIR","HANDOVER_DIR"],
        "suite":suite::NEXT,"modes":["plan","read"],"base":"historical detached handover",
        "pins":["policy_root","founder_root","pool_root","latest_root","images","handover","record_trust","record_scope","plan","checkpoint"],
        "plan_only":"last two optional, messages require all ten external pins",
        "prefix":["proof.parts","handover.proposal","handover.signatures[0..15)","detached_packet"],
        "event":"one externally approved ML-DSA-87 needs statement, no deals",
        "records":{"id":RECORDS,"argv":["wtn-asset","pq-records","TRUST","SCOPE"],
            "stdin":["proof.parts","detached_packet","EOF"],"packet":"wtn --records-check with empty archive and exact historical archive hash",
            "limit_B":LIMIT,"eligible":["demand","identity","paid_claim"],"writes":false},
        "plan_sha256":"sha256(compact([id,pins[0..8),transition.plan]))",
        "bytes":{"checkpoint_base64":"sha256 -> checkpoint_sha256","header_base64":"sha256 -> head"},
        "previous_sha256":"detached handover digest","order":["checkpoint","prepare","vote"],
        "append_init_read":["floor.certificate","prepare","vote","await_challenge","15_signature_lists","EOF"],
        "frames":"LF","signature_list":["key_index","base64"],"challenge":"base64(compact([id,mode,pins,2,head,nonce,opened,expires]))",
        "subject_sha256":"sha256(compact([id,role,sha256(decoded challenge)]))","live_order":LIVE.map(|i| ROLES_BOUND[i]),
        "domain":ID,"message":"floor.message with first domain, role trust and scope","seconds":PERIOD,
        "floor_subdir":SUBDIR,"requires":["private_existing_child_directory","external_latest_outside_restore_domain","reviewed_external_pins","caller_io_deadline","trusted_clock"],
        "restart":"read with retained prefix, certificate, votes and new challenge","after":"pq-rekey or release against exact floor child",
        "authority":[],"current":null,"activation":false,"exit":{"1":"refused","2":"hold"}})
}
