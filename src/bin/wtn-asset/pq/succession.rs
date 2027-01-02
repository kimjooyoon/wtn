use super::*;
use crate::pq::transition::frame;

pub(super) const VERSION: &str = "wtn.native.pq-handover.2";
const ROOT: &str = "wtn.native.pq-succession.1";

pub(crate) fn run(mut input: impl BufRead, out: impl Write, args: &[OsString]) -> Result<String> {
    let [pin, action, rest @ ..] = args else { return Err("pq_pins") };
    let root = pin.to_str().filter(|s| hash(s)).ok_or("pq_succession_pin")?;
    let clock = |start: Instant| Ok((observe::now()?, start.elapsed().as_secs()));
    match action.to_str() {
        Some("handover") => super::frames(&mut input, out, rest, Some(root), anchor::pinned, clock),
        Some("custody") => custody::frames(&mut input, out, rest, Some(root), custody::opening::pinned, clock),
        Some("first") => first::frames(&mut input, out, rest, Some(root), custody::opening::pinned, clock),
        _ => Err("pq_pins"),
    }
}

impl Policy {
    pub(super) fn load(
        input: &mut impl BufRead,
        origin: anchor::Origin,
        artifact: String,
        mandate: Option<&str>,
    ) -> Result<Self> {
        let replacement: Option<Trust> = mandate.map(|_| frame(&mut *input, LIMIT)).transpose()?;
        let proposal: Proposal = frame(input, 15 * LIMIT)?;
        let retiring = match replacement {
            None => Trust {
                version: DOMAIN.into(),
                algorithm: ALGORITHM.into(),
                chain: CHAIN.into(),
                genesis: GENESIS.into(),
                policy: POLICY.into(),
                purpose: Purpose::Checkpoint,
                start: 2,
                end: 2,
                threshold: 3,
                keys: origin.0.into(),
            },
            Some(trust) => {
                if Suite::from(&trust)? != Suite::Category5
                    || trust.purpose != Purpose::Checkpoint
                    || (trust.start, trust.end, trust.threshold, trust.keys.len()) != (2, 2, 3, 3)
                {
                    return Err("pq_retirement");
                }
                let root = digest(&canonical(&(
                    ROOT,
                    suite::NEXT,
                    CHAIN,
                    GENESIS,
                    POLICY,
                    crate::HEAD,
                    crate::PINNED[3].2,
                    origin.roster()?,
                    digest(&canonical(&json!(trust))?),
                    digest(&canonical(&json!(proposal))?),
                    &artifact,
                ))?);
                if mandate != Some(&root) {
                    return Err("pq_succession_pin");
                }
                trust
            }
        };
        Self::bind(retiring, proposal, artifact, mandate)
    }
}

pub(in crate::pq::transition) fn profile() -> Value {
    json!({
        "id":ROOT,"argv":["wtn-asset","pq-succession","MANDATE_SHA256","OP","ARGS..."],
        "suite":suite::NEXT,"handover":VERSION,"modes":{"handover":["plan","stage","read"],"custody":["read_only"],"first":["plan","init","read"]},
        "args":{"handover":["MODE","BIN_DIR","stage_or_read:PRIVATE_DIR+SIX_PINS"],"custody":["BIN_DIR","PRIVATE_DIR","SIX_PINS"],"first":["MODE","BIN_DIR","HANDOVER_DIR","plan:EIGHT_OR_TEN_PINS|init_read:TEN_PINS"]},
        "stdin":["proof.parts","retirement_trust","proposal","remaining_operation_frames"],"frames":"LF",
        "retirement":{"purpose":"checkpoint","start":2,"end":2,"threshold":3,"keys":3,"map":"ordered_pinned_validator_index","disjoint":true},
        "mandate":["sha256",["id","suite","chain","genesis","policy","genesis_head","seal_sha256","validator_roster_sha256",
            "retirement_trust_sha256","proposal_sha256","images_sha256"]],
        "codec":"compact JSON sorted object keys, base64 key arrays in order, no LF in digest",
        "next":"first init|read emits prefix including MANDATE_SHA256, append BIN_DIR HANDOVER_DIR TEN_PINS","order":ROLES_BOUND,"required":["externally_authenticated_mandate","six_independent_pins","fresh_external_latest","caller_io_deadline"],
        "legacy":"pinned_genesis_read_only","old_handover":"plan_read_only","old_first":"plan_read_only",
        "record":RECORD,"separate_from_activation":true,"issuer_authorized":null,"operator_count":1,
        "authority":[],"chain_write":false,"sign":false,"activation":false,"retry":false,"exit":{"1":"refused","2":"hold"}
    })
}
