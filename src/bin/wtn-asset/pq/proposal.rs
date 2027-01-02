use super::{
    floor::{self, observe},
    *,
};
use crate::pq::{Engine, STANDARD, Trust, anchor, public_keys};
use std::path::Path;

const ID: &str = "wtn.native.pq-plan.1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    prior_release: u64,
    prior_artifact_sha256: String,
    state: observe::finality::LedgerState,
    events_sha256: String,
    retiring: [Trust; N],
    incoming: [Trust; N],
}

pub(super) fn roots(trust: &[Trust; N]) -> Result<[String; N]> {
    let mut pins = std::array::from_fn(|_| String::new());
    for (pin, t) in pins.iter_mut().zip(trust) {
        *pin = digest(&canonical(t)?);
    }
    Ok(pins)
}

pub(super) fn packets(trust: [Trust; N], plan: &str, height: u64, parent: &str) -> [Packet; N] {
    trust.map(|trust| Packet {
        scope: Scope { purpose: trust.purpose, height, parent: parent.into(), subject_sha256: plan.into() },
        trust,
        signatures: vec![],
    })
}

fn prepare(origin: anchor::Origin, input: Input, dir: &Path, pins: Option<[&str; 6]>) -> Result<String> {
    let bytes = floor::images::manifest(dir)?;
    let sha = digest(&bytes);
    let prior = State {
        version: DOMAIN.into(),
        chain: CHAIN.into(),
        genesis: GENESIS.into(),
        policy: POLICY.into(),
        height: 1,
        head: crate::HEAD.into(),
        release: input.prior_release,
        artifact_sha256: input.prior_artifact_sha256,
        trust: roots(&input.retiring)?,
    };
    let previous = digest(&canonical(&prior)?);
    let next = State {
        version: DOMAIN.into(),
        chain: CHAIN.into(),
        genesis: GENESIS.into(),
        policy: POLICY.into(),
        height: 2,
        head: input.state.head(2, crate::HEAD, &input.events_sha256)?,
        release: prior.release.checked_add(1).ok_or("pq_sequence")?,
        artifact_sha256: sha.clone(),
        trust: roots(&input.incoming)?,
    };
    let plan = Plan { previous_sha256: previous.clone(), next, artifact_bytes: bytes.len() as u64 };
    let proposed = digest(&canonical(&plan)?);
    let e = Evidence {
        prior,
        plan,
        retiring: packets(input.retiring, &proposed, 2, crate::HEAD),
        incoming: packets(input.incoming, &proposed, 2, crate::HEAD),
    };
    link(&e, &previous, &proposed)?;
    observe::check_origin(&origin, &e)?;
    let requests = requests(&e, &proposed, Event::Release, pins.is_some())?;
    let checkpoint = floor::Checkpoint {
        version: floor::ID.into(),
        previous_checkpoint_sha256: crate::HEAD.into(),
        previous_sha256: previous.clone(),
        parent: crate::HEAD.into(),
        plan_sha256: proposed.clone(),
        state: e.plan.next,
    };
    floor::statement(&checkpoint)?;
    let lookup =
        |role| ROLES.iter().position(|&p| p == role).map(|i| checkpoint.state.trust[i].as_str()).ok_or("pq_trust");
    let latest = digest(&canonical(&checkpoint)?);
    let expected = [lookup(Purpose::Checkpoint)?, lookup(Purpose::Release)?, &latest, &sha, &previous, &proposed];
    if expected.iter().collect::<BTreeSet<_>>().len() != expected.len() || pins.is_some_and(|seen| seen != expected) {
        return Err("pq_proposal_pins");
    }
    if floor::images::manifest(dir)? != bytes {
        return Err("pq_images_changed");
    }
    Ok(json!({"id":ID,"candidate":expected,"pins_matched":pins.is_some(),"requests":requests,
        "roster_sha256":origin.roster()?,"height":2,"head":checkpoint.state.head,"release":checkpoint.state.release,
        "artifact_bytes":bytes.len(),"events_replayed":false,"issuer_authorized":null,"current":null,
        "verified_signatures":0,"approved":false,"sign":false,"install":false,"activation":false,
        "authority":[],"ready":false,"retry":false})
    .to_string())
}

pub(super) fn requests(e: &Evidence, proposed: &str, event: Event, emit: bool) -> Result<Vec<Value>> {
    let mut requests = Vec::new();
    visit(e, proposed, event, |side, i, p, pin, scope, data| {
        let (suite, keys) = public_keys(&p.trust, scope, pin, &digest(&canonical(scope)?))?;
        let alg = match suite {
            Suite::Archive => &aws_lc_rs::signature::ML_DSA_65,
            Suite::Category5 => &aws_lc_rs::signature::ML_DSA_87,
        };
        for key in keys {
            aws_lc_rs::signature::ParsedPublicKey::new(alg, &key).map_err(|_| "pq_key")?;
        }
        let mut row = json!({"phase":event.phase(side),"purpose":ROLES[i],
            "algorithm":p.trust.algorithm,"trust_sha256":pin,"threshold":p.trust.threshold,
            "keys":p.trust.keys.len(),"message_sha256":digest(data)});
        if emit {
            row["message_base64"] = json!(STANDARD.encode(data));
        }
        requests.push(row);
        Ok(())
    })?;
    Ok(requests)
}

pub(crate) fn run(mut input: impl BufRead, dir: &Path, pins: Option<[&str; 6]>) -> Result<String> {
    let origin = anchor::read(&mut input)?;
    after_origin(origin, input, dir, pins)
}

pub(super) fn after_origin(
    origin: anchor::Origin,
    mut input: impl BufRead,
    dir: &Path,
    pins: Option<[&str; 6]>,
) -> Result<String> {
    if pins.is_some_and(|p| !p.iter().all(|x| hash(x)) || p.iter().collect::<BTreeSet<_>>().len() != 6) {
        return Err("pq_proposal_pins");
    }
    let data = frame(&mut input, ENVELOPE)?;
    if !input.fill_buf().map_err(|_| "pq_input")?.is_empty() {
        return Err("pq_extent");
    }
    prepare(origin, data, dir, pins)
}

pub(super) fn profile() -> Value {
    json!({"id":ID,"argv":["wtn-asset","pq-plan","BIN_DIR"],
        "stdin":["pq-anchor stdin","proposal","LF","EOF"],
        "proposal":["prior_release","prior_artifact_sha256","state","events_sha256","retiring","incoming"],
        "state":"cutover.finality.state","cohorts":"public trust only in role_order",
        "candidate":["checkpoint_trust","release_trust","checkpoint","reviewed_images","previous","plan"],
        "append_all_six_external_sha256":"emit unsigned message_base64 for each role only on match",
        "candidate_is_approval":false,"exit":{"1":"refused","2":"hold"},"authority":[]})
}
