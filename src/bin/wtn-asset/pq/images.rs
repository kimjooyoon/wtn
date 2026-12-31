use super::{CHAIN, GENESIS, POLICY, Path, Result, Value, canonical, digest, json};
use sha2::{Digest, Sha256};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

const ID: &str = "wtn.native.pq-images.1";
const LIMIT: u64 = 256 << 20;
const FILES: [(&str, &str); 4] =
    [("wallet", "wtn"), ("validator", "wtn-chain"), ("award", "wtn-credit"), ("recovery_verifier", "wtn-asset")];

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

fn scan(dir: &Path) -> Result<Inventory> {
    let dir_meta = metadata(dir).map_err(|_| "pq_image_dir")?;
    if !dir_meta.is_dir() || dir_meta.mode() & 0o022 != 0 {
        return Err("pq_image_dir");
    }
    let images = FILES.map(|(_, name)| read_image(&dir.join(name)));
    let mut rows = Vec::with_capacity(FILES.len());
    let mut records = Vec::with_capacity(FILES.len());
    for ((role, name), image) in FILES.into_iter().zip(images) {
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
    let artifact = (records.len() == FILES.len()).then(|| json!([ID, CHAIN, GENESIS, POLICY, records]));
    let sha256 = artifact.as_ref().map(canonical).transpose()?.map(|b| digest(&b));
    Ok(Inventory { rows: Value::Array(rows), artifact, sha256 })
}

pub(crate) fn report(dir: &Path) -> Result<String> {
    let inventory = scan(dir)?;
    Ok(json!({
        "id":ID,"images":inventory.rows,"artifact":inventory.artifact,"artifact_sha256":inventory.sha256,
        "complete":inventory.sha256.is_some(),"basis":"local_files_only","reviewed":null,
        "runtime":null,"current":null,"issuer_authorized":null,"activation":false,"authority":[],"retry":false
    })
    .to_string())
}

pub(in crate::pq::transition) fn verify(dir: &Path, reviewed: &str, artifact: &str) -> Result<Value> {
    if reviewed != artifact {
        return Err("pq_image_pin");
    }
    let inventory = scan(dir)?;
    match inventory.sha256.as_deref() {
        None => Err("pq_images_incomplete"),
        Some(s) if s != reviewed => Err("pq_images_mismatch"),
        _ => Ok(inventory.rows),
    }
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
