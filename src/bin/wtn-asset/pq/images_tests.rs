use super::*;
use floor::images;
use std::os::unix::fs::PermissionsExt;

const FILES: [&str; 4] = ["wtn", "wtn-chain", "wtn-credit", "wtn-asset"];

fn write(dir: &Temp, i: usize, bytes: &[u8]) {
    let path = dir.0.join(FILES[i]);
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o500)).unwrap();
}

fn images(dir: &Temp) -> (Vec<u8>, String) {
    let mut rows = Vec::new();
    for (i, role) in ["wallet", "validator", "award", "recovery_verifier"].iter().enumerate() {
        let bytes = [0x41 + i as u8; 32769];
        write(dir, i, &bytes);
        rows.push((*role, FILES[i], bytes.len(), digest(&bytes)));
    }
    let raw = canonical(&("wtn.native.pq-images.1", CHAIN, GENESIS, POLICY, rows)).unwrap();
    let reviewed = digest(&raw);
    let v: Value = serde_json::from_str(&images::report(&dir.0).unwrap()).unwrap();
    assert_eq!(canonical(&v["artifact"]).unwrap(), raw);
    assert_eq!(v["artifact_sha256"], reviewed);
    assert!(v["reviewed"].is_null() && v["runtime"].is_null() && v["current"].is_null());
    (raw, reviewed)
}

fn bind(raw: &[u8]) -> Case {
    let mut e = current(1);
    e.plan.next.artifact_sha256 = digest(raw);
    e.plan.artifact_bytes = raw.len() as u64;
    sign(&mut e, 1, 2);
    Case::with_artifact(e, crate::HEAD, raw)
}

#[test]
fn only_the_reviewed_role_order_at_the_challenged_floor_matches() {
    let dir = Temp::new("images");
    let floor = Temp::new("checked-images");
    let (raw, pin) = images(&dir);
    let case = bind(&raw);
    let trust = pins(&case);
    let read = |reviewed: &str, elapsed| {
        let (req, t) = begin(&trust);
        let req = req.installed(&dir.0, reviewed)?;
        assert_eq!(json!(&req)["reviewed_images_sha256"], reviewed);
        assert!(!json!(&req).to_string().contains(dir.0.to_str().unwrap()));
        let frame = answer(&case, &req, Purpose::Release, t, t + 30);
        req.finish(frame.as_slice(), &floor.0, || Ok((t, elapsed)))
    };
    assert_eq!(read(&pin, 1), Err("pq_floor_missing"));
    case.call("init", &floor).unwrap();
    let stored = fs::read(floor.file()).unwrap();
    let result: Value = serde_json::from_str(&read(&pin, 1).unwrap()).unwrap();
    assert_eq!(result["images_match"], true);
    assert_eq!(result["artifact_sha256"], pin);
    assert_eq!(result["images"][1][0], "validator");
    assert_eq!(result["authority"], json!([]));
    assert_eq!(result["activation"], false);
    for key in ["current", "runtime", "independent_control", "issuer_authorized"] {
        assert_eq!(result.get(key), Some(&Value::Null));
    }
    assert_eq!(read(&digest(b"unreviewed"), 1), Err("pq_image_pin"));
    assert_eq!(read(&pin, 30), Err("pq_window"));
    let (req, t) = begin(&trust);
    let old = answer(&case, &req, Purpose::Release, t, t + 30);
    let req = req.installed(&dir.0, &pin).unwrap();
    assert_eq!(req.finish(old.as_slice(), &floor.0, || Ok((t, 1))), Err("pq_scope"));
    let a = dir.0.join(FILES[0]);
    let b = dir.0.join(FILES[1]);
    let tmp = dir.0.join("prior");
    fs::rename(&a, &tmp).unwrap();
    fs::rename(&b, &a).unwrap();
    fs::rename(&tmp, &b).unwrap();
    assert_eq!(read(&pin, 1), Err("pq_images_mismatch"));
    fs::remove_file(&a).unwrap();
    assert_eq!(read(&pin, 1), Err("pq_images_incomplete"));
    assert_eq!(fs::read(floor.file()).unwrap(), stored);
}

#[test]
fn incomplete_unstable_or_untrusted_images_never_stand_in_for_release_bytes() {
    let dir = Temp::new("unknown-images");
    let (_, pin) = images(&dir);
    let check = || assert_eq!(images::verify(&dir.0, &pin, &pin), Err("pq_images_incomplete"));
    for (i, name) in FILES.iter().enumerate() {
        let path = dir.0.join(name);
        fs::remove_file(&path).unwrap();
        check();
        write(&dir, i, &[0x51 + i as u8; 32769]);
        assert_eq!(images::verify(&dir.0, &pin, &pin), Err("pq_images_mismatch"));
        fs::remove_file(&path).unwrap();
        write(&dir, i, &[0x41 + i as u8; 32769]);
    }
    let path = dir.0.join(FILES[2]);
    let other = dir.0.join("copy");
    fs::rename(&path, &other).unwrap();
    symlink(&other, &path).unwrap();
    check();
    fs::remove_file(&path).unwrap();
    fs::hard_link(&other, &path).unwrap();
    check();
    fs::remove_file(&other).unwrap();
    for mode in [0o400, 0o502, 0o520, 0o4500] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        check();
    }
    fs::remove_file(&path).unwrap();
    write(&dir, 2, &[]);
    check();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    check();
    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o770)).unwrap();
    assert_eq!(images::report(&dir.0), Err("pq_image_dir"));
}
