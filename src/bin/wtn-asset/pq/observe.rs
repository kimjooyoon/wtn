use super::super::gates::{WINDOW, window};
use super::{
    BufRead, CHAIN, Checkpoint, Deserialize, GENESIS, LIMIT, POLICY, Packet, Path, Purpose, ROLES, Result, Scope,
    Serialize, Value, Write, authenticate, canonical, certify, compare, digest, hash, json, verify_release,
};
use crate::pq::anchor;
use crate::pq::{Suite, suite};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[path = "finality.rs"]
pub(in crate::pq::transition) mod finality;
#[path = "rekey.rs"]
pub(crate) mod rekey;

const ID: &str = "wtn.native.pq-observe.1";
const CUTOVER: &str = "wtn.native.pq-cutover.2";
const ADOPT: &str = "wtn.native.pq-adopt.1";

#[derive(Serialize)]
struct First<'a> {
    from: &'static str,
    to: &'static str,
    previous_sha256: &'a str,
    plan_sha256: &'a str,
}

#[derive(Serialize)]
pub(in crate::pq::transition) struct Request<'a> {
    id: &'static str,
    challenge: String,
    opened_at: u64,
    checkpoint_trust_sha256: &'a str,
    release_trust_sha256: &'a str,
    checkpoint_sha256: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reviewed_images_sha256: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first: Option<First<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<finality::Action<'a>>,
    #[serde(skip)]
    image_dir: Option<&'a Path>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    issued_at: u64,
    expires_at: u64,
    proof: Packet,
}

pub(in crate::pq::transition) fn now() -> Result<u64> {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).map_err(|_| "pq_clock")
}

impl<'a> Request<'a> {
    pub(in crate::pq::transition) fn new(checkpoint: &'a str, release: &'a str, latest: &'a str) -> Result<Self> {
        if ![checkpoint, release, latest].into_iter().all(hash) || checkpoint == release {
            return Err("pq_pins");
        }
        let mut challenge = [0; 32];
        aws_lc_rs::rand::fill(&mut challenge).map_err(|_| "pq_random")?;
        Ok(Self {
            id: ID,
            challenge: lines::to_hex(&challenge),
            opened_at: now()?,
            checkpoint_trust_sha256: checkpoint,
            release_trust_sha256: release,
            checkpoint_sha256: latest,
            reviewed_images_sha256: None,
            first: None,
            action: None,
            image_dir: None,
        })
    }

    pub(in crate::pq::transition) fn installed(mut self, dir: &'a Path, reviewed: &'a str) -> Result<Self> {
        if !hash(reviewed) {
            return Err("pq_image_pin");
        }
        self.reviewed_images_sha256 = Some(reviewed);
        self.image_dir = Some(dir);
        Ok(self)
    }

    pub(in crate::pq::transition) fn cutover(
        self,
        dir: &'a Path,
        reviewed: &'a str,
        prior: &'a str,
        plan: &'a str,
    ) -> Result<Self> {
        let mut request = self.installed(dir, reviewed)?;
        let pins = [
            request.checkpoint_trust_sha256,
            request.release_trust_sha256,
            request.checkpoint_sha256,
            reviewed,
            prior,
            plan,
        ];
        if pins.iter().any(|s| !hash(s)) || pins.iter().collect::<std::collections::BTreeSet<_>>().len() != pins.len() {
            return Err("pq_cutover_pins");
        }
        super::images::verify_full(dir, reviewed, reviewed)?;
        request.id = CUTOVER;
        request.first =
            Some(First { from: crate::pq::DOMAIN, to: suite::NEXT, previous_sha256: prior, plan_sha256: plan });
        Ok(request)
    }

    pub(in crate::pq::transition) fn action(mut self, role: &str, subject: &'a str) -> Result<Self> {
        if self.first.is_none() || self.action.is_some() {
            return Err("pq_action_scope");
        }
        self.action = Some(finality::Action::parse(role, subject)?);
        Ok(self)
    }

    pub(in crate::pq::transition) fn adopt(mut self) -> Result<Self> {
        let plan = self.first.as_ref().ok_or("pq_cutover_scope")?.plan_sha256;
        self = self.action("recovery", plan)?;
        self.id = ADOPT;
        Ok(self)
    }

    fn verify(&self, r: &Reply, c: &Checkpoint) -> Result<u32> {
        if Suite::from(&r.proof.trust)? != Suite::Category5 {
            return Err("pq_reply_suite");
        }
        let i = ROLES.iter().position(|&role| role == Purpose::Release).ok_or("pq_trust")?;
        let pin = self.release_trust_sha256;
        if c.state.trust[i] != pin || r.proof.trust.purpose != Purpose::Release {
            return Err("pq_trust");
        }
        let scope = Scope {
            purpose: Purpose::Release,
            height: c.state.height,
            parent: c.parent.clone(),
            subject_sha256: digest(&canonical(&(self, r.issued_at, r.expires_at))?),
        };
        let msg = canonical(&(self.id, CHAIN, GENESIS, POLICY, pin, &scope))?;
        authenticate(&r.proof, pin, &digest(&canonical(&scope)?), &msg)
    }

    pub(in crate::pq::transition) fn finish(
        self,
        input: impl BufRead,
        dir: &Path,
        clock: impl FnOnce() -> Result<(u64, u64)>,
    ) -> Result<String> {
        self.frames(input, dir, clock, anchor::read)
    }

    pub(in crate::pq::transition) fn frames<R: BufRead>(
        self,
        mut input: R,
        dir: &Path,
        clock: impl FnOnce() -> Result<(u64, u64)>,
        read_origin: impl FnOnce(&mut R) -> Result<anchor::Origin>,
    ) -> Result<String> {
        let r: Reply = super::super::frame(&mut input, LIMIT)?;
        let (c, count) = certify(&mut input, self.checkpoint_trust_sha256, self.checkpoint_sha256)?;
        let release = self.verify(&r, &c)?;
        let genesis = if let Some(first) = &self.first {
            if c.state.height != 2
                || c.parent != crate::HEAD
                || first.previous_sha256 != c.previous_sha256
                || first.plan_sha256 != c.plan_sha256
            {
                return Err("pq_cutover_scope");
            }
            Some(read_origin(&mut input)?)
        } else {
            None
        };
        let proof =
            if genesis.is_some() { Some(super::super::frame::<finality::Proof>(&mut input, LIMIT)?) } else { None };
        let e = verify_release(input, &c)?;
        let finality = if let (Some(g), Some(proof)) = (&genesis, proof) {
            check_origin(g, &e)?;
            Some(proof.verify(&c, &e, self.action.as_ref(), &r.proof.scope.subject_sha256)?)
        } else if genesis.is_none() && self.action.is_none() {
            None
        } else {
            return Err("pq_finality_required");
        };
        let images = match (self.image_dir, self.reviewed_images_sha256) {
            (None, None) => None,
            (Some(bin), Some(pin)) if self.first.is_some() => {
                Some(super::images::verify_full(bin, pin, &c.state.artifact_sha256)?)
            }
            (Some(bin), Some(pin)) => Some(super::images::verify(bin, pin, &c.state.artifact_sha256)?),
            _ => return Err("pq_image_pin"),
        };
        let fresh = || {
            let (checked, elapsed) = clock()?;
            window([self.opened_at, r.issued_at, r.expires_at, checked, elapsed])?;
            Ok(checked)
        };
        let adopt = self.id == ADOPT;
        let checked = if adopt {
            let bin = self.image_dir.ok_or("pq_image_pin")?;
            let pin = self.reviewed_images_sha256.ok_or("pq_image_pin")?;
            if self.first.is_none() || finality.is_none() || self.action.is_none() {
                return Err("pq_cutover_scope");
            }
            super::checked(dir, "init", &c, || {
                super::images::verify_full(bin, pin, &c.state.artifact_sha256)?;
                fresh()
            })?
        } else {
            compare(dir, "read", &c)?;
            fresh()?
        };
        let mut report = json!({
            "id":self.id,"basis":"offline_challenged_release_observation","request_sha256":digest(&canonical(&self)?),
            "checkpoint_sha256":self.checkpoint_sha256,"checkpoint_trust_sha256":self.checkpoint_trust_sha256,
            "release_trust_sha256":self.release_trust_sha256,"release_signatures":release,"checkpoint_signatures":count,
            "issued_at":r.issued_at,"checked_at":checked,"expires_at":r.expires_at,"height":c.state.height,
            "head":c.state.head,"release":c.state.release,"artifact_sha256":c.state.artifact_sha256,
            "challenge_verified":true,"artifact_checked":true,"matches_checkpoint":true,"local_write":adopt,
            "operator_model":"single","independent_control":null,"external_pin_authenticated":null,
            "issuer_authorized":null,"chain_certificate_checked":finality.is_some(),"current":null,"settlement":null,
            "activation":false,"sign":false,"install":false,"authority":[],"retry":false
        });
        if let Some(rows) = images {
            report["images"] = rows;
            report["images_match"] = json!(true);
            report["reviewed_images_sha256"] = json!(self.reviewed_images_sha256);
            report["runtime"] = Value::Null;
        }
        if let Some(g) = genesis {
            report["finality"] = finality.ok_or("pq_finality_required")?;
            report["ready"] = json!(false);
            report["cutover"] = json!({"first":self.first,"genesis_head":crate::HEAD,"roster_sha256":g.roster()?,
                "genesis_signatures":3,"retiring_roster_match":true,"floor_match":true,"legacy_disabled":null,
                "verified_roles":ROLES,"ready":false,"remaining":["external_latest_authentication","issuer_approval",
                    "runtime_enforcement","legacy_retirement","ledger_replay"],"authority":[]});
        }
        if adopt {
            report["basis"] = json!("first_challenged_floor");
            report["next"] = json!("pq-cutover");
        }
        Ok(report.to_string())
    }
}

pub(in crate::pq::transition) fn check_origin(origin: &anchor::Origin, e: &super::super::Evidence) -> Result<()> {
    if Suite::from(&e.retiring[0].trust)? != Suite::Archive || Suite::from(&e.incoming[0].trust)? != Suite::Category5 {
        return Err("pq_cutover_suite");
    }
    if e.prior.height != 1 || e.prior.head != crate::HEAD || e.plan.next.height != 2 {
        return Err("pq_cutover_scope");
    }
    for p in &e.retiring {
        if matches!(p.trust.purpose, Purpose::Prepare | Purpose::Vote | Purpose::Checkpoint)
            && (p.trust.threshold != 3 || p.trust.keys != origin.0)
        {
            return Err("pq_genesis_roster");
        }
    }
    Ok(())
}

pub(crate) fn run(
    input: impl BufRead,
    out: impl Write,
    dir: &Path,
    [checkpoint, release, latest]: [&str; 3],
    images: Option<(&Path, &str)>,
) -> Result<String> {
    let start = Instant::now();
    let request = Request::new(checkpoint, release, latest)?;
    let request = match images {
        Some((bin, pin)) => request.installed(bin, pin)?,
        None => request,
    };
    exchange(request, start, input, out, dir)
}

pub(crate) fn preflight<'a>(
    input: impl BufRead,
    out: impl Write,
    bin: &'a Path,
    dir: &Path,
    [checkpoint, release, latest, reviewed, prior, plan]: [&'a str; 6],
    action: Option<(&str, &'a str)>,
    adopt: bool,
) -> Result<String> {
    let start = Instant::now();
    let request = Request::new(checkpoint, release, latest)?.cutover(bin, reviewed, prior, plan)?;
    let request = match action {
        Some((role, subject)) => request.action(role, subject)?,
        None => request,
    };
    let request = if adopt { request.adopt()? } else { request };
    exchange(request, start, input, out, dir)
}

fn exchange(
    request: Request<'_>,
    start: Instant,
    input: impl BufRead,
    mut out: impl Write,
    dir: &Path,
) -> Result<String> {
    let frame = canonical(&request)?;
    out.write_all(&frame).and_then(|_| out.write_all(b"\n")).and_then(|_| out.flush()).map_err(|_| "pq_output")?;
    request.finish(input, dir, || Ok((now()?, start.elapsed().as_secs())))
}

pub(super) fn profile() -> Value {
    let adopt = json!({"id":ADOPT,"argv_replace":["pq-cutover","pq-adopt"],"action":{"purpose":"recovery","payload_sha256":"plan_sha256"},
        "requires":["empty_private_floor","fresh_release_proof","finality","recovery_signatures","rechecked_images"],
        "effect":"initialize_rollback_floor_once","restart":"pq-cutover","exit":2,"activation":false,"authority":[]});
    let mut profile = json!({
        "id":ID,"reply_suite":suite::NEXT,"argv":["wtn-asset","pq-observe","PRIVATE_DIR","CHECKPOINT_TRUST_SHA256","RELEASE_TRUST_SHA256","LATEST_SHA256"],
        "stdout":["request","LF","result","LF"],"request":["id","challenge","opened_at","checkpoint_trust_sha256",
            "release_trust_sha256","checkpoint_sha256"],"challenge":"random_32B_lower_hex_one_process",
        "stdin":["reply","LF","certificate","LF","pq-rehearse stdin"],
        "reply":["issued_at","expires_at","proof"],"reply_limit_B":LIMIT,
        "proof":"pq-check packet with observe message","role":"release","scope":["release","state.height","parent","subject_sha256"],
        "subject_sha256":"sha256(ordered_compact([request,issued_at,expires_at]))",
        "message":[ID,CHAIN,GENESIS,POLICY,"RELEASE_TRUST_SHA256","scope_object"],
        "unix_s":"opened_at<=issued_at<=checked_at<expires_at<=opened_at+max_window_s",
        "max_window_s":WINDOW,"requires":["caller_pinned_trust_and_latest_outside_restore_domain","trusted_clock",
            "fresh_process_per_read","caller_io_deadline","existing_exact_floor","exact_artifact","issuer_authority_separate"],
        "installed":super::images::profile(),"network":false,"authority":[],"current":null,"retry":false,
        "cutover":{"id":CUTOVER,"images":super::images::full_profile(),
            "argv":["wtn-asset","pq-cutover","BIN_DIR","PRIVATE_DIR","CHECKPOINT_TRUST_SHA256","RELEASE_TRUST_SHA256",
              "LATEST_SHA256","REVIEWED_IMAGES_SHA256","PRIOR_SHA256","PLAN_SHA256"],
            "request_append":["reviewed_images_sha256",{"first":["from","to","previous_sha256","plan_sha256"]}],
            "from":crate::pq::DOMAIN,"to":suite::NEXT,
            "message":[CUTOVER,CHAIN,GENESIS,POLICY,"RELEASE_TRUST_SHA256","scope_object"],
            "stdin":["reply","LF","certificate","LF","pq-anchor stdin","finality","LF","pq-rehearse stdin"],
            "adopt":adopt,
            "finality":finality::profile(),
            "external":["trusted_clock","trust_roots","latest_outside_restore_domain","image_review","prior_state","plan"],
            "height":[1,2],"legacy_new_authority":false,"exit":{"1":"refused","2":"hold"},
            "runtime":null,"activation":false,"retry":false,"authority":[]}
    });
    profile["rekey"] = rekey::profile();
    profile
}
