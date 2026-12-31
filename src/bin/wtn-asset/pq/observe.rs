use super::super::gates::{WINDOW, window};
use super::{
    BufRead, CHAIN, Checkpoint, Deserialize, GENESIS, LIMIT, POLICY, Packet, Path, Purpose, ROLES, Result, Scope,
    Serialize, Value, Write, authenticate, canonical, certify, compare, digest, hash, json, verify_release,
};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const ID: &str = "wtn.native.pq-observe.1";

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

fn now() -> Result<u64> {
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

    fn verify(&self, r: &Reply, c: &Checkpoint) -> Result<u32> {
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
        let msg = canonical(&(ID, CHAIN, GENESIS, POLICY, pin, &scope))?;
        authenticate(&r.proof, pin, &digest(&canonical(&scope)?), &msg)
    }

    pub(in crate::pq::transition) fn finish(
        self,
        mut input: impl BufRead,
        dir: &Path,
        clock: impl FnOnce() -> Result<(u64, u64)>,
    ) -> Result<String> {
        let r: Reply = super::super::frame(&mut input, LIMIT)?;
        let (c, count) = certify(&mut input, self.checkpoint_trust_sha256, self.checkpoint_sha256)?;
        let release = self.verify(&r, &c)?;
        verify_release(input, &c)?;
        let images = match (self.image_dir, self.reviewed_images_sha256) {
            (None, None) => None,
            (Some(bin), Some(pin)) => Some(super::images::verify(bin, pin, &c.state.artifact_sha256)?),
            _ => return Err("pq_image_pin"),
        };
        compare(dir, "read", &c)?;
        let (checked, elapsed) = clock()?;
        window([self.opened_at, r.issued_at, r.expires_at, checked, elapsed])?;
        let mut report = json!({
            "id":ID,"basis":"offline_challenged_release_observation","request_sha256":digest(&canonical(&self)?),
            "checkpoint_sha256":self.checkpoint_sha256,"checkpoint_trust_sha256":self.checkpoint_trust_sha256,
            "release_trust_sha256":self.release_trust_sha256,"release_signatures":release,"checkpoint_signatures":count,
            "issued_at":r.issued_at,"checked_at":checked,"expires_at":r.expires_at,"height":c.state.height,
            "head":c.state.head,"release":c.state.release,"artifact_sha256":c.state.artifact_sha256,
            "challenge_verified":true,"artifact_checked":true,"matches_checkpoint":true,"local_write":false,
            "operator_model":"single","independent_control":null,"external_pin_authenticated":null,
            "issuer_authorized":null,"chain_certificate_checked":false,"current":null,"settlement":null,
            "activation":false,"sign":false,"install":false,"authority":[],"retry":false
        });
        if let Some(rows) = images {
            report["images"] = rows;
            report["images_match"] = json!(true);
            report["reviewed_images_sha256"] = json!(self.reviewed_images_sha256);
            report["runtime"] = Value::Null;
        }
        Ok(report.to_string())
    }
}

pub(crate) fn run(
    input: impl BufRead,
    mut out: impl Write,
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
    let frame = canonical(&request)?;
    out.write_all(&frame).and_then(|_| out.write_all(b"\n")).and_then(|_| out.flush()).map_err(|_| "pq_output")?;
    request.finish(input, dir, || Ok((now()?, start.elapsed().as_secs())))
}

pub(super) fn profile() -> Value {
    json!({
        "id":ID,"argv":["wtn-asset","pq-observe","PRIVATE_DIR","CHECKPOINT_TRUST_SHA256","RELEASE_TRUST_SHA256","LATEST_SHA256"],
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
        "installed":super::images::profile(),"network":false,"authority":[],"current":null,"retry":false
    })
}
