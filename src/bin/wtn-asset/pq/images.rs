use super::{CHAIN, GENESIS, POLICY, Path, Result, Value, canonical, digest, json};
use sha2::{Digest, Sha256};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

const ID: &str = "wtn.native.pq-images.1";
const LIMIT: u64 = 256 << 20;
const FILES: [(&str, &str); 4] =
    [("wallet", "wtn"), ("validator", "wtn-chain"), ("award", "wtn-credit"), ("recovery_verifier", "wtn-asset")];
const FULL_ID: &str = "wtn.native.pq-images.2";
const FULL: [(&str, &str); 9] = [
    FILES[0],
    FILES[1],
    FILES[2],
    FILES[3],
    ("treasury_operator", "wtn-operator"),
    ("reserve_identity", "wtn-reserve-id"),
    ("genesis_verifier", "wtn-verify-signatures"),
    ("annual_policy", "annual"),
    ("audit", "audit"),
];

fn stamp(m: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64, u32, u64) {
    (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec(), m.mode(), m.nlink())
}

fn metadata(path: &Path) -> Result<Metadata> {
    fs::symlink_metadata(path).map_err(|e| if e.kind() == ErrorKind::NotFound { "absent" } else { "unknown" })
}

fn read_image(path: &Path) -> Result<(Metadata, String)> {
    let entry = metadata(path)?;
    if !entry.is_file()
        || entry.nlink() != 1
        || entry.mode() & 0o6022 != 0
        || entry.mode() & 0o111 == 0
        || !(1..=LIMIT).contains(&entry.len())
    {
        return Err("refused");
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "unknown")?;
    let same = || file.metadata().is_ok_and(|m| stamp(&m) == stamp(&entry));
    if !same() {
        return Err("changed");
    }
    let mut h = Sha256::new();
    let mut buf = [0; 32768];
    let mut count = 0;
    let mut input = (&file).take(entry.len() + 1);
    loop {
        let n = input.read(&mut buf).map_err(|_| "unknown")?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        count += n as u64;
    }
    if count != entry.len() || !same() {
        return Err("changed");
    }
    Ok((entry, lines::to_hex(&h.finalize())))
}

struct Inventory {
    rows: Value,
    artifact: Option<Value>,
    sha256: Option<String>,
}

fn scan<const N: usize>(dir: &Path, id: &str, files: [(&str, &str); N]) -> Result<Inventory> {
    let dir_meta = metadata(dir).map_err(|_| "pq_image_dir")?;
    if !dir_meta.is_dir() || dir_meta.mode() & 0o022 != 0 {
        return Err("pq_image_dir");
    }
    if id == FULL_ID {
        for entry in fs::read_dir(dir).map_err(|_| "pq_image_dir")?.take(N + 1) {
            let name = entry.map_err(|_| "pq_image_dir")?.file_name();
            if !files.iter().any(|f| name == f.1) {
                return Err("pq_extra_image");
            }
        }
    }
    let images = files.map(|(_, name)| read_image(&dir.join(name)));
    let mut rows = Vec::with_capacity(N);
    let mut records = Vec::with_capacity(N);
    for ((role, name), image) in files.into_iter().zip(images) {
        match image {
            Ok((m, hash)) => {
                if !metadata(&dir.join(name)).is_ok_and(|x| stamp(&x) == stamp(&m)) {
                    return Err("pq_images_changed");
                }
                rows.push(json!([role, name, "observed", m.len(), hash]));
                records.push((role, name, m.len(), hash));
            }
            Err(status) => rows.push(json!([role, name, status, null, null])),
        }
    }
    if !metadata(dir).is_ok_and(|m| stamp(&m) == stamp(&dir_meta)) {
        return Err("pq_images_changed");
    }
    let artifact = (records.len() == N).then(|| json!([id, CHAIN, GENESIS, POLICY, records]));
    let sha256 = artifact.as_ref().map(canonical).transpose()?.map(|b| digest(&b));
    Ok(Inventory { rows: Value::Array(rows), artifact, sha256 })
}

pub(crate) fn report(dir: &Path) -> Result<String> {
    let inventory = scan(dir, ID, FILES)?;
    Ok(json!({
        "id":ID,"images":inventory.rows,"artifact":inventory.artifact,"artifact_sha256":inventory.sha256,
        "complete":inventory.sha256.is_some(),"basis":"local_files_only","reviewed":null,
        "runtime":null,"current":null,"issuer_authorized":null,"activation":false,"authority":[],"retry":false
    })
    .to_string())
}

pub(in crate::pq::transition) fn verify(dir: &Path, reviewed: &str, artifact: &str) -> Result<Value> {
    verify_scan(dir, reviewed, artifact, ID, FILES)
}

fn verify_scan<const N: usize>(
    dir: &Path,
    reviewed: &str,
    artifact: &str,
    id: &str,
    files: [(&str, &str); N],
) -> Result<Value> {
    if reviewed != artifact {
        return Err("pq_image_pin");
    }
    let inventory = scan(dir, id, files)?;
    match inventory.sha256.as_deref() {
        None => Err("pq_images_incomplete"),
        Some(s) if s != reviewed => Err("pq_images_mismatch"),
        _ => Ok(inventory.rows),
    }
}

pub(super) fn verify_full(dir: &Path, reviewed: &str, artifact: &str) -> Result<Value> {
    verify_scan(dir, reviewed, artifact, FULL_ID, FULL)
}

pub(crate) fn inventory(dir: &Path) -> Result<String> {
    let inventory = scan(dir, FULL_ID, FULL)?;
    let complete = inventory.artifact.is_some();
    let next = if complete { "independent_image_review" } else { "incomplete_image_set" };
    Ok(json!({"id":FULL_ID,"basis":"operator_files_only","images":inventory.rows,
        "artifact":inventory.artifact,"artifact_sha256":inventory.sha256,"complete":complete,
        "next":next,"runtime":null,"legacy_disabled":null,"issuer_authorized":null,"current":null,
        "authority":[],"ready":false,"activation":false,"sign":false,"retry":false})
    .to_string())
}

pub(in crate::pq::transition) fn manifest(dir: &Path) -> Result<Vec<u8>> {
    let snapshot = scan(dir, FULL_ID, FULL)?;
    canonical(&snapshot.artifact.ok_or("pq_images_incomplete")?)
}

pub(super) fn full_profile() -> Value {
    json!({"id":FULL_ID,"files":FULL,"inventory":["wtn-asset","pq-cutover","BIN_DIR"],
        "extra_files":false,"limit_per_file_B":LIMIT,"runtime":null,"authority":[]})
}

pub(super) fn profile() -> Value {
    json!({
        "id":ID,"inventory":["wtn-asset","pq-inventory","BIN_DIR"],"files":FILES,
        "images":["role","file","status","bytes","sha256"],"limit_per_file_B":LIMIT,
        "artifact":"ordered_compact([id,chain,genesis,policy,[[role,file,bytes,sha256],...]]) without LF",
        "argv":["wtn-asset","pq-installed","PRIVATE_DIR","CHECKPOINT_TRUST_SHA256","RELEASE_TRUST_SHA256",
            "LATEST_SHA256","BIN_DIR","REVIEWED_IMAGES_SHA256"],
        "request_append":["reviewed_images_sha256"],"stdin":"pq-observe with exact inventory artifact",
        "requires":["trusted_read_only_bin_dir","independently_reviewed_manifest_pin","pq-observe"],
        "scope":"named_executable_bytes_at_observation","unknown":["runtime","issuer_authorized","current","independent_control"],
        "writes":false,"executes":false,"activation":false,"authority":[],"retry":false
    })
}
