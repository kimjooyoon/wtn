use super::{
    ALGORITHM, BTreeSet, CHAIN, Deserialize, Digest, GENESIS, LIMIT, POLICY, Packet, Purpose, Read, Result, Scope,
    Serialize, Sha256, Value, authenticate, canonical, digest, hash, json,
};
use super::{Suite, suite};
use std::io::BufRead;

#[path = "floor.rs"]
pub(crate) mod floor;
#[path = "gates.rs"]
mod gates;
#[path = "proposal.rs"]
pub(crate) mod proposal;

#[cfg(test)]
#[path = "transition_tests.rs"]
mod tests;

const DOMAIN: &str = "wtn.native.pq-transition.1";
const N: usize = 9;
const ENVELOPE: u64 = 2 * N as u64 * LIMIT;
const ARTIFACT: u64 = 256 << 20;
pub(super) const ROLES: [Purpose; N] = [
    Purpose::Prepare,
    Purpose::Vote,
    Purpose::Transfer,
    Purpose::Credit,
    Purpose::Receipt,
    Purpose::Checkpoint,
    Purpose::Recovery,
    Purpose::Release,
    Purpose::Update,
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: String,
    chain: String,
    genesis: String,
    policy: String,
    height: u64,
    head: String,
    release: u64,
    artifact_sha256: String,
    trust: [String; N],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    previous_sha256: String,
    next: State,
    artifact_bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    prior: State,
    plan: Plan,
    retiring: [Packet; N],
    incoming: [Packet; N],
}

fn validate(state: &State) -> Result<()> {
    if state.version != DOMAIN || state.chain != CHAIN || state.genesis != GENESIS || state.policy != POLICY {
        return Err("pq_identity");
    }
    if state.height == 0
        || !hash(&state.head)
        || (state.height == 1) != (state.head == super::super::HEAD)
        || !hash(&state.artifact_sha256)
        || !state.trust.iter().all(|pin| hash(pin))
        || state.trust.iter().collect::<BTreeSet<_>>().len() != N
    {
        return Err("pq_state");
    }
    Ok(())
}

fn link(e: &Evidence, prior: &str, plan: &str) -> Result<()> {
    let next = &e.plan.next;
    if digest(&canonical(&e.prior)?) != prior || e.plan.previous_sha256 != prior || digest(&canonical(&e.plan)?) != plan
    {
        return Err("pq_anchor");
    }
    validate(&e.prior)?;
    validate(next)?;
    if !gates::successor([e.prior.height, e.prior.release, next.height, next.release])
        || next.head == e.prior.head
        || next.artifact_sha256 == e.prior.artifact_sha256
        || !(1..=ARTIFACT).contains(&e.plan.artifact_bytes)
    {
        return Err("pq_sequence");
    }
    Ok(())
}

fn message(phase: &str, pin: &str, scope: &Scope) -> Result<Vec<u8>> {
    canonical(&(DOMAIN, phase, CHAIN, GENESIS, POLICY, pin, scope))
}

fn authorize(e: &Evidence, plan: &str) -> Result<[[u32; N]; 2]> {
    let mut counts = [[0; N]; 2];
    visit(e, plan, Event::Release, |side, i, packet, pin, scope, data| {
        counts[side][i] = authenticate(packet, pin, &digest(&canonical(scope)?), data)?;
        Ok(())
    })?;
    Ok(counts)
}

#[derive(Clone, Copy)]
enum Event {
    Release,
    Rekey,
}

impl Event {
    fn phase(self, side: usize) -> &'static str {
        match self {
            Self::Release => ["retiring", "incoming"][side],
            Self::Rekey => ["rekey_retiring", "rekey_incoming"][side],
        }
    }
}

fn visit(
    e: &Evidence,
    plan: &str,
    event: Event,
    mut check: impl FnMut(usize, usize, &Packet, &str, &Scope, &[u8]) -> Result<()>,
) -> Result<()> {
    let old = Suite::from(&e.retiring[0].trust)?;
    let new = Suite::from(&e.incoming[0].trust)?;
    if matches!(event, Event::Rekey) && (old != Suite::Category5 || new != old) {
        return Err("pq_rekey_suite");
    }
    if old == Suite::Category5 && new != old {
        return Err("pq_downgrade");
    }
    for (cohort, kind) in [(&e.retiring, old), (&e.incoming, new)] {
        for p in cohort {
            if Suite::from(&p.trust)? != kind {
                return Err("pq_mixed_suite");
            }
        }
    }
    let mut used = BTreeSet::new();
    for (side, (packets, roots)) in
        [(&e.retiring, &e.prior.trust), (&e.incoming, &e.plan.next.trust)].into_iter().enumerate()
    {
        let validators = &packets[0].trust;
        for (i, &purpose) in ROLES.iter().enumerate() {
            let packet = &packets[i];
            let trust = &packet.trust;
            let scope = Scope {
                purpose,
                height: e.plan.next.height,
                parent: e.prior.head.clone(),
                subject_sha256: plan.to_owned(),
            };
            let data = message(event.phase(side), &roots[i], &scope)?;
            check(side, i, packet, &roots[i], &scope, &data)?;
            if side == 1 {
                let old = &e.retiring[i].trust;
                if trust.end <= scope.height {
                    return Err("pq_expiring");
                }
                if trust.keys.len() != old.keys.len() || trust.threshold != old.threshold {
                    return Err("pq_quorum_change");
                }
            }
            if matches!(purpose, Purpose::Vote | Purpose::Checkpoint) {
                if trust.keys != validators.keys || trust.threshold != validators.threshold {
                    return Err("pq_roster");
                }
            } else if !trust.keys.iter().all(|key| used.insert(key)) {
                return Err("pq_key_overlap");
            }
        }
    }
    Ok(())
}

fn artifact(mut input: impl Read, plan: &Plan) -> Result<()> {
    let mut bytes = plan.artifact_bytes;
    let mut buf = [0; 16384];
    let mut hash = Sha256::new();
    while bytes > 0 {
        let take = bytes.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..take]).map_err(|_| "pq_artifact_extent")?;
        hash.update(&buf[..take]);
        bytes -= take as u64;
    }
    if input.read(&mut buf[..1]).map_err(|_| "pq_input")? != 0 {
        return Err("pq_artifact_extent");
    }
    if lines::to_hex(&hash.finalize()) != plan.next.artifact_sha256 {
        return Err("pq_artifact_digest");
    }
    Ok(())
}

fn frame<T: serde::de::DeserializeOwned>(input: &mut impl BufRead, limit: u64) -> Result<T> {
    let mut line = Vec::new();
    let size = input.take(limit + 1).read_until(b'\n', &mut line).map_err(|_| "pq_input")?;
    if size as u64 > limit || line.pop() != Some(b'\n') {
        return Err("pq_extent");
    }
    serde_json::from_slice(&line).map_err(|_| "pq_format")
}

fn rehearse(mut input: impl BufRead, prior: &str, plan: &str) -> Result<(Evidence, [[u32; N]; 2])> {
    if !hash(prior) || !hash(plan) {
        return Err("pq_pins");
    }
    let evidence: Evidence = frame(&mut input, ENVELOPE)?;
    link(&evidence, prior, plan)?;
    let counts = authorize(&evidence, plan)?;
    artifact(input, &evidence.plan)?;
    Ok((evidence, counts))
}

pub(crate) fn check(input: impl BufRead, prior: &str, plan: &str) -> Result<String> {
    let (evidence, counts) = rehearse(input, prior, plan)?;
    let next = &evidence.plan.next;
    Ok(json!({
        "id":DOMAIN,"algorithm":evidence.incoming[0].trust.algorithm,"basis":"caller_pinned_offline_rehearsal",
        "previous_sha256":prior,"plan_sha256":plan,"next_sha256":digest(&canonical(next)?),
        "next":next,"roles":ROLES,"retiring":counts[0],"incoming":counts[1],"artifact_checked":true,
        "current":null,"independent_control":null,"settlement":null,"activation":false,
        "sign":false,"install":false,"authority":[],"retry":false
    })
    .to_string())
}

pub(super) fn profile() -> Value {
    json!({
        "id":DOMAIN,"argv":["wtn-asset","pq-rehearse","PRIOR_SHA256","PLAN_SHA256"],
        "proposal":proposal::profile(),
        "stdin":["evidence","LF","raw_artifact","EOF"],"envelope_limit_B":ENVELOPE,"artifact_limit_B":ARTIFACT,
        "evidence":["prior","plan","retiring","incoming"],"plan":["previous_sha256","next","artifact_bytes"],
        "prior_and_next":["version","chain","genesis","policy","height","head","release","artifact_sha256","trust"],
        "version":DOMAIN,"pins":"sha256(ordered compact object)","trust":"trust_sha256 in role order",
        "cohorts":[[ALGORITHM,ALGORITHM],[ALGORITHM,suite::DSA],[suite::DSA,suite::DSA]],
        "role_order":ROLES,"phases":["retiring","incoming"],"packets":"one per role per phase",
        "scope":["role","next.height","prior.head","PLAN_SHA256"],
        "message":[DOMAIN,"phase",CHAIN,GENESIS,POLICY,"TRUST_SHA256","scope_object"],
        "requires":["external_latest_prior_pin","independent_plan_pin","height_and_release_plus_one",
            "same_prepare_vote_checkpoint_roster","recovery_quorum","unchanged_quorum_sizes","separate_role_keys","full_rotation",
            "incoming_valid_through_next_height_plus_one","exact_artifact"],
        "floor":floor::profile(),
        "operator_count":1,"independent_consensus":false,"third_party_required":false,
        "missing":["live_activation","independently_authenticated_latest_pin","rollback_resistant_external_storage"],
        "writes":false,"authority":[],"retry":false
    })
}
