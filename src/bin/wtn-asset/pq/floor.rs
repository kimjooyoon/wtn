use super::{
    BufRead, CHAIN, Deserialize, GENESIS, LIMIT, POLICY, Packet, Purpose, ROLES, Read, Result, Scope, Serialize, State,
    Value, authenticate, canonical, digest, hash, json, rehearse, validate,
};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

#[path = "handover.rs"]
pub(crate) mod handover;
#[path = "images.rs"]
pub(crate) mod images;
#[path = "observe.rs"]
pub(crate) mod observe;
#[path = "floor_rule.rs"]
pub(super) mod rule;

pub(super) const ID: &str = "wtn.native.pq-floor.1";
const RECORD: &str = "wtn.pq-floor.1";
const MAX_RECORD: u64 = 4096;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Checkpoint {
    pub(super) version: String,
    pub(super) previous_checkpoint_sha256: String,
    pub(super) previous_sha256: String,
    pub(super) parent: String,
    pub(super) plan_sha256: String,
    pub(super) state: State,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Certificate {
    pub(super) checkpoint: Checkpoint,
    pub(super) proof: Packet,
}

pub(super) fn statement(c: &Checkpoint) -> Result<()> {
    validate(&c.state)?;
    if c.version != ID
        || c.state.height < 2
        || !hash(&c.previous_checkpoint_sha256)
        || !hash(&c.previous_sha256)
        || !hash(&c.plan_sha256)
        || !hash(&c.parent)
        || c.parent == c.state.head
        || (c.state.height == 2) != (c.parent == crate::HEAD)
        || (c.state.height == 2) != (c.previous_checkpoint_sha256 == crate::HEAD)
    {
        return Err("pq_floor_scope");
    }
    Ok(())
}

fn proof_message(domain: &str, trust: &str, scope: &Scope) -> Result<Vec<u8>> {
    canonical(&(domain, CHAIN, GENESIS, POLICY, trust, scope))
}

fn certify(input: &mut impl BufRead, trust: &str, latest: &str) -> Result<(Checkpoint, u32)> {
    if !hash(trust) || !hash(latest) {
        return Err("pq_pins");
    }
    let Certificate { checkpoint: c, proof } = super::frame(input, LIMIT)?;
    statement(&c)?;
    if digest(&canonical(&c)?) != latest {
        return Err("pq_latest_pin");
    }
    let idx = ROLES.iter().position(|&p| p == Purpose::Checkpoint).ok_or("pq_floor_scope")?;
    if c.state.trust[idx] != trust || proof.trust.purpose != Purpose::Checkpoint {
        return Err("pq_trust");
    }
    let scope = Scope {
        purpose: Purpose::Checkpoint,
        height: c.state.height,
        parent: c.parent.clone(),
        subject_sha256: latest.into(),
    };
    let msg = proof_message(ID, trust, &scope)?;
    let n = authenticate(&proof, trust, &digest(&canonical(&scope)?), &msg)?;
    if proof.trust.keys.len() < 3 || 3 * proof.trust.threshold <= 2 * proof.trust.keys.len() {
        return Err("pq_quorum");
    }
    Ok((c, n))
}

fn record_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("pq_floor_io"),
    };
    let meta = file.metadata().map_err(|_| "pq_floor_io")?;
    if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
        return Err("pq_floor_file");
    }
    let mut raw = Vec::new();
    file.take(MAX_RECORD + 1).read_to_end(&mut raw).map_err(|_| "pq_floor_io")?;
    if raw.len() as u64 > MAX_RECORD {
        return Err("pq_floor_file");
    }
    Ok(Some(raw))
}

fn stored(path: &Path) -> Result<Option<Checkpoint>> {
    let Some(raw) = record_bytes(path)? else { return Ok(None) };
    let c = serde_json::from_slice(&raw).map_err(|_| "pq_floor_file")?;
    statement(&c)?;
    if canonical(&c)? != raw {
        return Err("pq_floor_file");
    }
    Ok(Some(c))
}

fn persist<T>(
    dir: &Path,
    lock: &File,
    name: &str,
    record: &[u8],
    init: bool,
    check: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if record.len() as u64 > MAX_RECORD {
        return Err("pq_floor_file");
    }
    let tmp = dir.join(format!(".{name}.{}", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|_| "pq_floor_io")?;
    let write = || {
        file.write_all(record).and_then(|()| file.sync_all()).map_err(|_| "pq_floor_io")?;
        let checked = check()?;
        let current = fs::symlink_metadata(dir).map_err(|_| "pq_floor_dir")?;
        let meta = lock.metadata().map_err(|_| "pq_floor_dir")?;
        if current.dev() != meta.dev() || current.ino() != meta.ino() || meta.mode() & 0o077 != 0 {
            return Err("pq_floor_dir");
        }
        let entry = fs::symlink_metadata(&tmp).map_err(|_| "pq_floor_file")?;
        let written = file.metadata().map_err(|_| "pq_floor_file")?;
        if entry.dev() != written.dev()
            || entry.ino() != written.ino()
            || written.nlink() != 1
            || written.mode() & 0o077 != 0
        {
            return Err("pq_floor_file");
        }
        let dest = dir.join(name);
        if init {
            fs::hard_link(&tmp, dest).map_err(|e| match e.kind() {
                ErrorKind::AlreadyExists => "pq_floor_exists",
                _ => "pq_floor_io",
            })?;
            fs::remove_file(&tmp).map_err(|_| "pq_floor_recheck")?;
        } else {
            fs::rename(&tmp, dest).map_err(|_| "pq_floor_io")?;
        }
        lock.sync_all().map_err(|_| "pq_floor_recheck")?;
        Ok(checked)
    };
    let result = write();
    if result.is_err()
        && let (Ok(a), Ok(b)) = (fs::symlink_metadata(&tmp), file.metadata())
        && a.dev() == b.dev()
        && a.ino() == b.ino()
    {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn compare(dir: &Path, mode: &str, c: &Checkpoint) -> Result<()> {
    checked(dir, mode, c, || Ok(()))
}

fn exclusive(dir: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)
        .map_err(|_| "pq_floor_dir")?;
    let meta = lock.metadata().map_err(|_| "pq_floor_dir")?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 {
        return Err("pq_floor_dir");
    }
    lock.lock().map_err(|_| "pq_floor_lock")?;
    let current = fs::symlink_metadata(dir).map_err(|_| "pq_floor_dir")?;
    if current.dev() != meta.dev() || current.ino() != meta.ino() {
        return Err("pq_floor_dir");
    }
    Ok(lock)
}

fn checked<T>(dir: &Path, mode: &str, c: &Checkpoint, check: impl FnOnce() -> Result<T>) -> Result<T> {
    let lock = exclusive(dir)?;
    if mode != "read" && record_bytes(&dir.join(handover::RECORD))?.is_some() {
        return Err("pq_floor_conflict");
    }
    let old = stored(&dir.join(RECORD))?;
    use rule::{Check, Predecessor};
    let facts = match (mode, old) {
        ("init", old) => Check::Init(old.is_some()),
        ("read", None) => Check::Read(None),
        ("read", Some(old)) => Check::Read(Some(canonical(&old)? == canonical(c)?)),
        ("advance", None) => Check::Advance(None),
        ("advance", Some(old)) => {
            let checkpoint = digest(&canonical(&old)?) == c.previous_checkpoint_sha256;
            Check::Advance(Some(Predecessor {
                checkpoint,
                state: checkpoint && digest(&canonical(&old.state)?) == c.previous_sha256,
                parent: old.state.head == c.parent,
                counters: [old.state.height, old.state.release, c.state.height, c.state.release],
            }))
        }
        _ => return Err("asset_args"),
    };
    rule::compare(facts)?;
    if mode == "read" {
        return check();
    }
    persist(dir, &lock, RECORD, &canonical(c)?, mode == "init", check)
}

fn verify_release(input: impl BufRead, c: &Checkpoint) -> Result<super::Evidence> {
    let (e, _) = rehearse(input, &c.previous_sha256, &c.plan_sha256)?;
    if canonical(&e.plan.next)? != canonical(&c.state)? || e.prior.head != c.parent {
        return Err("pq_floor_scope");
    }
    Ok(e)
}

pub(crate) fn run(mut input: impl BufRead, mode: &OsStr, dir: &Path, trust: &str, latest: &str) -> Result<String> {
    let mode = mode.to_str().filter(|s| matches!(*s, "init" | "read" | "advance")).ok_or("asset_args")?;
    let (c, n) = certify(&mut input, trust, latest)?;
    if mode == "read" {
        if !input.fill_buf().map_err(|_| "pq_input")?.is_empty() {
            return Err("pq_extent");
        }
    } else {
        let e = verify_release(input, &c)?;
        if !e
            .retiring
            .iter()
            .chain(&e.incoming)
            .all(|p| matches!(crate::pq::Suite::from(&p.trust), Ok(crate::pq::Suite::Category5)))
        {
            return Err("pq_floor_suite");
        }
    }
    compare(dir, mode, &c)?;
    Ok(json!({
        "id":ID,"op":mode,"basis":"offline_caller_pinned_checkpoint","trust_sha256":trust,
        "checkpoint_sha256":latest,"state_sha256":digest(&canonical(&c.state)?),
        "height":c.state.height,"head":c.state.head,"release":c.state.release,
        "plan_sha256":c.plan_sha256,"artifact_sha256":c.state.artifact_sha256,"signatures":n,
        "matches_checkpoint":true,"local_write":mode!="read","artifact_checked":mode!="read",
        "external_pin_authenticated":null,"full_history_checked":false,"chain_certificate_checked":false,
        "independent_control":null,"current":null,"settlement":null,"activation":false,"authority":[],
        "install":false,"sign":false,"retry":false
    })
    .to_string())
}

pub(super) fn profile() -> Value {
    json!({
        "id":ID,"argv":["wtn-asset","pq-floor","MODE","PRIVATE_DIR","CHECKPOINT_TRUST_SHA256","LATEST_SHA256"],
        "modes":{"init":"absent_only","read":"exact_stored_checkpoint","advance":"exact_stored_predecessor"},
        "write_suite":crate::pq::suite::NEXT,"both_cohorts_required":true,"historical_read":[crate::pq::DOMAIN,crate::pq::suite::NEXT],
        "stdin":{"read":["certificate","LF","EOF"],"init_and_advance":["certificate","LF","pq-rehearse stdin"]},
        "certificate":["checkpoint","proof"],"proof":"pq-check packet with floor message",
        "checkpoint":["version","previous_checkpoint_sha256","previous_sha256","parent","plan_sha256","state"],
        "version":ID,"state":"transition.next","height_2_previous_checkpoint_sha256":crate::HEAD,
        "latest":"sha256(ordered compact checkpoint)","trust":"state.trust[checkpoint]",
        "scope":["checkpoint","state.height","parent","LATEST_SHA256"],
        "message":[ID,CHAIN,GENESIS,POLICY,"CHECKPOINT_TRUST_SHA256","scope_object"],
        "local_file":RECORD,"certificate_limit_B":LIMIT,"requires":["host_controlled_private_directory",
        "trusted_current_pin_outside_restore_domain","independently_pinned_checkpoint_trust"],
        "freshness":"external_only","observe":observe::profile(),"handover":handover::profile(),"custody":handover::custody::profile(),
        "first":handover::first::profile(),"succession":handover::succession::profile(),"current":null,"independent_control":null,"authority":[],"retry":false
    })
}
