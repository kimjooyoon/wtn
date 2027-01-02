use super::*;
use crate::pq::{
    Trust,
    transition::{ENVELOPE, Event, Evidence, N, Plan, floor, frame, proposal, validate, visit},
    verify_signed,
};
use std::{collections::BTreeSet, ffi::OsString};

const ID: &str = "wtn.native.pq-rekey.1";
const READ: &str = "wtn.native.pq-rekey-read.1";
const ADVANCE: &str = "wtn.native.pq-rekey-advance.1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    state: finality::LedgerState,
    events_sha256: String,
    retiring: [Trust; N],
    incoming: [Trust; N],
}

struct Candidate {
    evidence: Evidence,
    checkpoint: Checkpoint,
    pins: [String; 6],
}

impl Candidate {
    fn build(prior: &Checkpoint, input: Input, manifest: &[u8]) -> Result<Self> {
        let old = &prior.state;
        let prior_id = digest(&canonical(prior)?);
        let image = digest(manifest);
        if image != old.artifact_sha256 {
            return Err("pq_image_pin");
        }
        let mut next = old.clone();
        next.height = old.height.checked_add(1).ok_or("pq_sequence")?;
        next.release = old.release.checked_add(1).ok_or("pq_sequence")?;
        next.trust = proposal::roots(&input.incoming)?;
        let empty = wtn::json_digest(("wtn-chain-v2", ["", ""])).map_err(|_| "pq_format")?.0;
        if input.events_sha256 == empty
            || input.retiring.iter().any(|t| t.start > old.height)
            || input.incoming.iter().any(|t| t.start != next.height)
        {
            return Err("pq_rekey_scope");
        }
        next.head = input.state.head(next.height, &old.head, &input.events_sha256)?;
        validate(&next)?;
        let previous = digest(&canonical(old)?);
        let plan =
            Plan { previous_sha256: previous.clone(), next: next.clone(), artifact_bytes: manifest.len() as u64 };
        let proposed = digest(&canonical(&(ID, &prior_id, &plan))?);
        let checkpoint = Checkpoint {
            version: floor::ID.into(),
            previous_checkpoint_sha256: prior_id,
            previous_sha256: previous.clone(),
            parent: old.head.clone(),
            plan_sha256: proposed.clone(),
            state: next,
        };
        floor::statement(&checkpoint)?;
        let latest = digest(&canonical(&checkpoint)?);
        let state = &checkpoint.state;
        let role_pin = |role| {
            let i = ROLES.iter().position(|&r| r == role).ok_or("pq_trust")?;
            Ok(state.trust[i].clone())
        };
        let pins = [role_pin(Purpose::Checkpoint)?, role_pin(Purpose::Release)?, latest, image, previous, proposed];
        let evidence = Evidence {
            prior: old.clone(),
            plan,
            retiring: proposal::packets(input.retiring, &pins[5], state.height, &old.head),
            incoming: proposal::packets(input.incoming, &pins[5], state.height, &old.head),
        };
        Ok(Self { evidence, checkpoint, pins })
    }

    fn approvals(&self, input: &mut impl BufRead) -> Result<[[u32; N]; 2]> {
        let mut counts = [[0; N]; 2];
        visit(&self.evidence, &self.pins[5], Event::Rekey, |side, i, packet, pin, scope, data| {
            let signatures: Vec<(usize, String)> = frame(input, LIMIT)?;
            if side == 1 && signatures.len() != packet.trust.keys.len() {
                return Err("pq_possession");
            }
            counts[side][i] = verify_signed(&packet.trust, scope, &signatures, pin, &digest(&canonical(scope)?), data)?;
            Ok(())
        })?;
        let (c, _) = certify(input, &self.pins[0], &self.pins[2])?;
        if canonical(&c)? != canonical(&self.checkpoint)? {
            return Err("pq_floor_scope");
        }
        Ok(counts)
    }

    fn challenge(&self, advance: bool) -> Result<Request<'_>> {
        let [checkpoint, release, latest, image, _, plan] = &self.pins;
        let mut req = Request::new(checkpoint, release, latest)?;
        req.id = if advance { ADVANCE } else { READ };
        req.reviewed_images_sha256 = Some(image);
        req.action = Some(finality::Action::parse("recovery", plan)?);
        Ok(req)
    }

    fn receive(
        &self,
        req: Request<'_>,
        input: &mut impl BufRead,
        bin: &Path,
        dir: &Path,
        clock: impl FnOnce() -> Result<(u64, u64)>,
    ) -> Result<Value> {
        let advance = req.id == ADVANCE;
        let reply: Reply = frame(input, LIMIT)?;
        let release = req.verify(&reply, &self.checkpoint)?;
        let proof: finality::Proof = frame(input, LIMIT)?;
        eof(input)?;
        let finality =
            proof.verify(&self.checkpoint, &self.evidence, req.action.as_ref(), &reply.proof.scope.subject_sha256)?;
        let mode = if advance { "advance" } else { "read" };
        let checked = floor::checked(dir, mode, &self.checkpoint, || {
            if !advance && floor::record_bytes(&dir.join(floor::handover::RECORD))?.is_some() {
                return Err("pq_floor_conflict");
            }
            floor::images::verify_full(bin, &self.pins[3], &self.checkpoint.state.artifact_sha256)?;
            let (time, elapsed) = clock()?;
            window([req.opened_at, reply.issued_at, reply.expires_at, time, elapsed])?;
            Ok(time)
        })?;
        Ok(json!({"challenge_verified":true,"release_signatures":release,"finality":finality,
            "request_sha256":digest(&canonical(&req)?),"checked_at":checked,"expires_at":reply.expires_at}))
    }
}

fn eof(input: &mut impl BufRead) -> Result<()> {
    if input.fill_buf().map_err(|_| "pq_input")?.is_empty() { Ok(()) } else { Err("pq_extent") }
}

pub(crate) fn run(mut input: impl BufRead, mut out: impl Write, args: &[OsString]) -> Result<String> {
    let [op, bin, tail @ ..] = args else { return Err("asset_args") };
    let (op, dir, tail) = match (op.to_str(), tail) {
        (Some("plan"), rest) if matches!(rest.len(), 2 | 8) => ("plan", None, rest),
        (Some(mode @ ("read" | "advance")), [dir, rest @ ..]) if rest.len() == 8 => (mode, Some(Path::new(dir)), rest),
        _ => return Err("pq_pins"),
    };
    let bin = Path::new(bin);
    let pins = tail.iter().map(|x| x.to_str().unwrap_or("")).collect::<Vec<_>>();
    if !pins.iter().all(|p| hash(p)) || pins.iter().collect::<BTreeSet<_>>().len() != pins.len() {
        return Err("pq_pins");
    }
    let (prior, _) = certify(&mut input, pins[0], pins[1])?;
    let proposal = frame(&mut input, ENVELOPE)?;
    let manifest = floor::images::manifest(bin)?;
    let c = Candidate::build(&prior, proposal, &manifest)?;
    let matched = pins.len() == 8;
    if matched && pins[2..] != c.pins {
        return Err("pq_proposal_pins");
    }
    let mut report = json!({"id":ID,"op":op,"candidate":c.pins,"pins_matched":matched,
        "previous_checkpoint_sha256":pins[1],"checkpoint_sha256":c.pins[2],"artifact_sha256":c.pins[3],
        "plan_sha256":c.pins[5],"height":c.checkpoint.state.height,"release":c.checkpoint.state.release,
        "suite":suite::NEXT,"operator_count":1,"independent_consensus":false,"third_party_required":false,
        "rollback_floor_only":true,"current":null,"external_pin_authenticated":null,"issuer_authorized":null,
        "runtime":null,"approved":false,"authority":[],"retry":false,"sign":false,"activation":false,
        "install":false,"ready":false,"local_write":false,"chain_write":false,"events_replayed":false,
        "balance_delta":0,"lost_quorum_recovery":false});
    if let Some(dir) = dir {
        let advance = op == "advance";
        let counts = c.approvals(&mut input)?;
        floor::checked(dir, "read", if advance { &prior } else { &c.checkpoint }, || {
            if floor::record_bytes(&dir.join(floor::handover::RECORD))?.is_some() {
                return Err("pq_floor_conflict");
            }
            floor::images::verify_full(bin, &c.pins[3], &prior.state.artifact_sha256)?;
            Ok(())
        })?;
        let start = Instant::now();
        let request = c.challenge(advance)?;
        out.write_all(&canonical(&request)?)
            .and_then(|_| out.write_all(b"\n"))
            .and_then(|_| out.flush())
            .map_err(|_| "pq_output")?;
        report["verification"] =
            c.receive(request, &mut input, bin, dir, || Ok((now()?, start.elapsed().as_secs())))?;
        report["retiring"] = json!(counts[0]);
        report["incoming"] = json!(counts[1]);
        report["local_write"] = json!(advance);
        report["next"] = json!(["wtn-asset", "pq-rekey", "read"]);
        report["retain"] =
            json!(["previous_certificate", "proposal", "18_signature_lists", "next_certificate", "external_pins"]);
        report["reuse_reply"] = json!(false);
    } else {
        eof(&mut input)?;
        report["requests"] = json!(proposal::requests(&c.evidence, &c.pins[5], Event::Rekey, matched)?);
        report["checkpoint"] = json!(&c.checkpoint);
        if floor::images::manifest(bin)? != manifest {
            return Err("pq_images_changed");
        }
    }
    Ok(report.to_string())
}

pub(super) fn profile() -> Value {
    json!({"id":ID,"argv":["wtn-asset","pq-rekey","MODE","BIN_DIR"],"suite":suite::NEXT,
        "modes":{"plan":"append PREVIOUS_TRUST PREVIOUS_CHECKPOINT [SIX_PINS]",
            "advance":"append PRIVATE_DIR PREVIOUS_TRUST PREVIOUS_CHECKPOINT SIX_PINS",
            "read":"as_advance_no_write"},
        "six_pins":["checkpoint_trust","release_trust","latest_checkpoint","reviewed_images","previous_state","plan"],
        "stdin":["previous_certificate","proposal"],"proposal":["state","events_sha256","retiring","incoming"],
        "append_read_advance":["18_signature_lists","next_certificate","await_challenge","release_reply","finality","EOF"],
        "restart":"pq-rekey read with retained prefix and fresh challenge",
        "next_release":"distinct images from exact replacement checkpoint",
        "frames":"LF","phases":["rekey_retiring","rekey_incoming"],"message":"transition.message",
        "plan_sha256":"sha256(ordered_compact([id,previous_checkpoint_sha256,transition.plan]))",
        "request_id":{"advance":ADVANCE,"read":READ},"release_reply":"observe with request.id",
        "finality":"cutover.finality with recovery action over challenged release subject",
        "requires":["trusted_previous_and_latest_outside_restore_domain","exact_existing_floor",
            "next_height_and_release","same_nine_images","retiring_quorums","all_incoming_keys",
            "incoming_start_next_height","trusted_clock","caller_io_deadline"],
        "recovery_without_quorum":false,"third_party_required":false,"activation":false,"authority":[],
        "effect":"advance_local_rollback_floor_only","exit":{"1":"refused","2":"hold"}})
}
