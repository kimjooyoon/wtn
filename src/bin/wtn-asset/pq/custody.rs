use super::*;
use crate::pq::transition::frame;

#[path = "opening.rs"]
pub(in crate::pq::transition) mod opening;

const READ: &str = "wtn.native.pq-custody.1";
const LIVE: [usize; 7] = [4, 5, 8, 9, 13, 14, 15];

fn statement(p: &Policy, i: usize, binding: &str) -> Result<(Scope, Vec<u8>)> {
    let trust = &p.groups[i];
    if Suite::from(trust)? != Suite::Category5 {
        return Err("pq_custody_suite");
    }
    let subject = digest(&canonical(&(READ, ROLES_BOUND[i], binding))?);
    let s = scope(trust, subject);
    let bytes = canonical(&(READ, CHAIN, GENESIS, POLICY, &p.pins[i], &s))?;
    Ok((s, bytes))
}

pub(crate) fn run(mut input: impl BufRead, out: impl Write, args: &[OsString]) -> Result<String> {
    if matches!(args, [mode] if mode == "opening") {
        let (_, opening) = opening::pinned(&mut input)?;
        eof(&mut input)?;
        return Ok(json!({"id":READ,"scope":"pinned_opening_only","height":1,"head":crate::HEAD,"opening":opening,
            "ledger_replayed":true,"genesis_signatures":3,"current":null,"canonical_claims":null,
            "issuer_authorized":null,"operator_model":"single","independent_control":null,"distributable":null,
            "balance_delta":0,"mint":0,"chain_write":false,"local_write":false,"activation":false,"authority":[],
            "approved":false,"ready":false,"sign":false,"retry":false})
        .to_string());
    }
    frames(&mut input, out, args, None, opening::pinned, |start| Ok((observe::now()?, start.elapsed().as_secs())))
}

pub(in crate::pq::transition) fn frames<R: BufRead>(
    input: &mut R,
    mut out: impl Write,
    args: &[OsString],
    mandate: Option<&str>,
    history: impl FnOnce(&mut R) -> Result<(anchor::Origin, opening::Opening)>,
    clock: impl FnOnce(Instant) -> Result<(u64, u64)>,
) -> Result<String> {
    let [bin, dir, roots @ ..] = args else { return Err("pq_pins") };
    let (bin, dir, pins) = (Path::new(bin), Path::new(dir), external(roots)?);
    let (origin, opening) = history(input)?;
    let p = Policy::load(input, origin, digest(&images::manifest(bin)?), mandate)?;
    if pins != p.expected.each_ref().map(String::as_str) {
        return Err("pq_handover_pins");
    }
    let archived = p.archive(input)?;
    let unchanged = || {
        if digest(&images::manifest(bin)?) != p.expected[4] {
            return Err("pq_images_changed");
        }
        Ok(())
    };
    commit(dir, false, &p.state, unchanged)?;
    let start = Instant::now();
    let mut nonce = [0; 32];
    aws_lc_rs::rand::fill(&mut nonce).map_err(|_| "pq_random")?;
    let opened = observe::now()?;
    let expires = opened.checked_add(PERIOD).ok_or("pq_clock")?;
    let challenge = (READ, "read_only", &p.expected, 1, crate::HEAD, &opening, lines::to_hex(&nonce), opened, expires);
    let bytes = canonical(&challenge)?;
    let binding = digest(&bytes);
    let mut messages = Vec::with_capacity(LIVE.len());
    for i in LIVE {
        let (_, message) = statement(&p, i, &binding)?;
        messages.push((ROLES_BOUND[i], STANDARD.encode(message)));
    }
    let prompt = json!({"id":READ,"suite":suite::NEXT,"challenge":STANDARD.encode(bytes),"messages":messages,
        "sign":false,"authority":[],"retry":false});
    writeln!(out, "{prompt}").and_then(|_| out.flush()).map_err(|_| "pq_output")?;
    let mut counts = [0; LIVE.len()];
    for (count, i) in counts.iter_mut().zip(LIVE) {
        let (s, msg) = statement(&p, i, &binding)?;
        let rows: Signatures = frame(input, LIMIT)?;
        *count = verify_signed(&p.groups[i], &s, &rows, &p.pins[i], &digest(&canonical(&s)?), &msg)?;
    }
    eof(input)?;
    let checked = commit(dir, false, &p.state, || {
        unchanged()?;
        let (checked, elapsed) = clock(start)?;
        gates::window([opened, opened, expires, checked, elapsed])?;
        Ok(checked)
    })?;
    Ok(json!({"id":READ,"suite":suite::NEXT,"scope":"pinned_opening_only","height":1,"head":crate::HEAD,
        "candidate":p.expected,"opening":opening,"ledger_replayed":true,"genesis_signatures":3,
        "archived":archived,"live_roles":LIVE.map(|i| ROLES_BOUND[i]),"signature_counts":counts,
        "challenge_sha256":binding,"checked_at":checked,"expires_at":expires,
        "operator_model":"single","independent_control":null,"current":null,"canonical_claims":null,
        "distributable":null,"recipient_net":null,"issuer_authorized":null,"external_pins_authenticated":null,
        "balance_delta":0,"mint":0,"chain_write":false,"local_write":false,"activation":false,"authority":[],
        "approved":false,"ready":false,"sign":false,"retry":false})
    .to_string())
}

pub(in crate::pq::transition) fn profile() -> Value {
    json!({"id":READ,"argv":["wtn-asset","pq-custody","BIN_DIR","PRIVATE_DIR","POLICY_ROOT","FOUNDER_ROOT",
       "POOL_ROOT","LATEST_ROOT","IMAGES","CHECKPOINT"],"suite":suite::NEXT,"after":"pq-handover stage",
       "opening_only":{"argv":["wtn-asset","pq-custody","opening"],"input":["proof.parts","EOF"],"authority":[]},
       "input":["proof.parts","handover.proposal","handover.signatures[0..15)"],
       "challenge":"base64(compact([id,read_only,candidate,1,head,opening,nonce,opened,expires]))",
       "role_order":LIVE.map(|i| ROLES_BOUND[i]),"reply":"signature rows per role, LF then EOF",
       "bind":"sha256(decoded challenge)","subject":["id","role","bind"],"domain":READ,"ttl_s":PERIOD,
       "requires":["all_six_independent_pins","external_latest_outside_restore_domain","caller_io_deadline"],
       "ledger_height":1,"scope_height":2,"current":null,"activation":false,"authority":[],"retry":false,
       "exit":{"1":"refused","2":"hold"}})
}
