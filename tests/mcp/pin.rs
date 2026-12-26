use super::*;
#[path = "payment.rs"]
mod payment;
use std::fs::File;
use std::os::{
    fd::AsRawFd,
    unix::{fs::symlink, process::CommandExt},
};

const FILES: [&str; 2] = ["market.needs", "market.deals"];
const AUTHOR: &[&str] = &["--as", "mina"];
const SPONSOR: &[&str] = &["--sponsor", "pool"];
const MISSING: &str = "market_missing";
const MISMATCH: &str = "market_mismatch";

struct Host([File; 2]);
impl Host {
    fn open(dir: &Path) -> Self {
        Self(FILES.map(|name| File::open(dir.join(name)).unwrap()))
    }
    fn run(&self, dir: &Path, peer: Option<&Path>, role: &[&str], slot: Option<usize>) -> Command {
        let fds = self.0.each_ref().map(AsRawFd::as_raw_fd);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wtn"));
        cmd.arg(dir).args(["mcp", "--market-fds"]).args(fds.map(|n| n.to_string()));
        if let Some(peer) = peer {
            cmd.arg("--market-peer").arg(peer);
        }
        if slot.is_some() {
            cmd.args(["--sessions", "3"]);
        }
        unsafe {
            cmd.pre_exec(move || {
                for fd in fds {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        cmd.args(role)
            .env("LINES_CACHE", dir.join("cache"))
            .env("LINES_KEYS", dir.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        cmd
    }
    fn client(&self, dir: &Path, peer: Option<&Path>, role: &[&str], modern: bool, slot: Option<usize>) -> Peer {
        let child = self.run(dir, peer, role, slot).spawn().unwrap();
        Peer::start(child, modern, slot, true)
    }
    fn refuse(&self, dir: &Path, peer: Option<&Path>, role: &[&str], slot: Option<usize>, code: &str) {
        let out = self.run(dir, peer, role, slot).output().unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        let value: Value = serde_json::from_slice(&out.stderr).unwrap();
        check_recovery(&value, code, role.first().is_some_and(|s| matches!(*s, "--buyer" | "--ledger-buyer")));
    }
}
fn refusal(value: &Value, code: &str) {
    check_recovery(value, code, false);
}
fn check_recovery(value: &Value, code: &str, buyer: bool) {
    assert_eq!(value["error"], code, "{value}");
    assert_eq!(value["retry_payment"], false);
    let back = &value["_links"]["reconnect"];
    assert_eq!(back["by"], "host");
    assert_eq!(back["sessions"], 1);
    assert_eq!(back["before"], if buyer { "quote" } else { "review" });
    assert_eq!(back["then"]["role"], if buyer { "buyer" } else { "author" });
    assert_eq!(back["then"]["method"], "tools/list");
    assert_eq!(
        back["then"]["params"]["_meta"]["io.github.kimjooyoon/toolNames"],
        if buyer { json!(["receipts", "read"]) } else { json!(["reward_status"]) }
    );
    let serialized = value.to_string();
    for secret in ["wtn-first-", "market.deals", "market.needs", "inode", "device", "review_id"] {
        assert!(!serialized.contains(secret), "{value}");
    }
}
fn replace(path: &Path, old: &Path) {
    let next = old.with_extension("next");
    fs::hard_link(path, old).unwrap();
    fs::copy(path, &next).unwrap();
    fs::rename(next, path).unwrap();
}
fn snapshot(dir: &Path) -> [Option<Vec<u8>>; 2] {
    FILES.map(|name| fs::read(dir.join(name)).ok())
}
fn assert_received(author: &mut Peer, status: &Value) {
    let r = author.visit(status, Value::Null);
    assert_eq!(r["structuredContent"]["net"], 95, "{r}");
    let funds = author.visit(&links(&r)["balance"], Value::Null);
    assert_eq!(funds["structuredContent"]["has"], 95, "{funds}");
}

fn layout(mode: &str, modern: bool, slot: Option<usize>) {
    let market = market("pair");
    let original = &market.0;
    let link = original.join("alias");
    let host = Host::open(original);
    match mode {
        "shared" => {}
        "alias" | "split_after" | "reviewer_copy" => symlink(original, &link).unwrap(),
        _ => {
            fs::create_dir(&link).unwrap();
            for (n, name) in FILES.iter().enumerate() {
                let from = original.join(name);
                let to = link.join(name);
                match (mode, n) {
                    ("empty", _) | ("partial", 0) => {}
                    ("hardpair", _) | ("shared_deals", 1) | ("shared_needs", 0) => fs::hard_link(from, to).unwrap(),
                    _ => {
                        fs::copy(from, to).unwrap();
                    }
                }
            }
        }
    }
    let (a, b) = match mode {
        "shared" => (original, original),
        "reviewer_copy" => (original, &link),
        _ => (&link, original),
    };
    let both = || [snapshot(a), snapshot(b)];
    if matches!(mode, "empty" | "partial" | "shared_deals" | "shared_needs" | "copied") {
        let before = both();
        let code = if matches!(mode, "empty" | "partial") { MISSING } else { MISMATCH };
        host.refuse(a, Some(b), AUTHOR, slot, code);
        assert_eq!(both(), before);
        assert!(!a.join("cache").exists());
        return;
    }
    let mut author = host.client(a, Some(b), AUTHOR, modern, slot);
    let status = publish(&mut author, "tax", "Read Tax");
    drop(author);
    if matches!(mode, "split_after" | "reviewer_copy") {
        fs::remove_file(&link).unwrap();
        fs::create_dir(&link).unwrap();
        for name in FILES {
            fs::copy(original.join(name), link.join(name)).unwrap();
        }
        let before = both();
        host.refuse(b, Some(a), SPONSOR, slot, MISMATCH);
        assert_eq!(both(), before);
        return;
    }
    let mut reviewer = host.client(b, Some(a), SPONSOR, modern, slot);
    let approval = review(&mut reviewer, "tax");
    let paid = reviewer.visit(&approval, Value::Null);
    assert_eq!(paid["structuredContent"]["status"], "paid", "{paid}");
    assert_eq!(reviewer.visit(&approval, Value::Null)["isError"], true);
    drop(reviewer);
    for dir in [a, b] {
        let mut reopened = host.client(dir, None, AUTHOR, modern, slot);
        assert_received(&mut reopened, &status);
        assert_eq!(
            fs::read_to_string(dir.join(FILES[1])).unwrap().lines().filter(|s| s.starts_with("pay ")).count(),
            1
        );
    }
}

#[test]
fn two_live_handles_distinguish_shared_files_from_copies() {
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for mode in [
                "shared",
                "alias",
                "hardpair",
                "empty",
                "partial",
                "shared_deals",
                "copied",
                "shared_needs",
                "split_after",
                "reviewer_copy",
            ] {
                layout(mode, modern, slot);
            }
        }
    }
}

#[test]
fn pin_refuses_closed_reversed_and_aliased_descriptors() {
    let dir = market("reversed");
    let root = &dir.0;
    let mut host = Host::open(root);
    let before = snapshot(root);
    host.0.swap(0, 1);
    for role in [AUTHOR, SPONSOR, &[], &["--buyer", "mina", "100"], &["--ledger-buyer", "mina", "100"]] {
        host.refuse(root, None, role, None, MISMATCH);
    }
    host.0[1] = host.0[0].try_clone().unwrap();
    host.refuse(root, None, AUTHOR, None, MISMATCH);
    let out = Command::new(env!("CARGO_BIN_EXE_wtn"))
        .arg(root)
        .args(["mcp", "--market-fds", "2000000", "2000001"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    refusal(&serde_json::from_slice(&out.stderr).unwrap(), MISSING);
    assert_eq!(snapshot(root), before);
}

#[test]
fn replacement_requires_reconnecting_and_a_new_review() {
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for name in FILES {
                for copied in [false, true] {
                    let dir = market("replaced");
                    let root = &dir.0;
                    let host = Host::open(root);
                    let mut author = host.client(root, None, AUTHOR, modern, slot);
                    let status = publish(&mut author, "tax", "Read Tax");
                    let mut pool = host.client(root, None, SPONSOR, modern, slot);
                    let approval = review(&mut pool, "tax");
                    let path = root.join(name);
                    let old = root.join("prior");
                    let prior = fs::read(&path).unwrap();
                    if copied {
                        replace(&path, &old);
                    } else {
                        fs::rename(&path, &old).unwrap();
                    }
                    let before = snapshot(root);
                    let code = if copied { MISMATCH } else { MISSING };
                    let answer = pool.visit(&approval, Value::Null);
                    refusal(&answer["error"]["data"], code);
                    refusal(&author.visit(&status, Value::Null)["error"]["data"], code);
                    assert_eq!(snapshot(root), before);
                    assert_eq!(fs::read(&old).unwrap(), prior);
                    if !copied {
                        fs::rename(&old, &path).unwrap();
                    }
                    refusal(&pool.visit(&approval, Value::Null)["error"]["data"], code);
                    if copied {
                        host.refuse(root, None, SPONSOR, slot, MISMATCH);
                    }
                    let fresh = Host::open(root);
                    let mut mina = fresh.client(root, None, AUTHOR, modern, slot);
                    assert_eq!(mina.visit(&status, Value::Null)["structuredContent"]["status"], "pending");
                    let mut sponsor = fresh.client(root, None, SPONSOR, modern, slot);
                    assert_eq!(sponsor.visit(&approval, Value::Null)["isError"], true);
                    let next = review(&mut sponsor, "tax");
                    assert_ne!(approval, next);
                    assert_eq!(sponsor.visit(&next, Value::Null)["structuredContent"]["status"], "paid");
                    assert_received(&mut mina, &status);
                    let compact = root.join("compact");
                    fs::copy(&path, &compact).unwrap();
                    fs::rename(&compact, &path).unwrap();
                    fresh.refuse(root, None, SPONSOR, slot, MISMATCH);
                    let compacted = Host::open(root);
                    let mut reader = compacted.client(root, None, AUTHOR, modern, slot);
                    assert_received(&mut reader, &status);
                    let mut inspector = compacted.client(root, None, SPONSOR, modern, slot);
                    let queue = inspector.root["queue"].clone();
                    assert_eq!(inspector.visit(&queue, Value::Null)["structuredContent"]["items"], json!([]));
                    assert_eq!(
                        fs::read_to_string(root.join(FILES[1]))
                            .unwrap()
                            .lines()
                            .filter(|s| s.starts_with("pay "))
                            .count(),
                        1
                    );
                }
            }
        }
    }
}

#[test]
fn ledger_buyer_cannot_recover_more_allowance_by_reopening_a_copy() {
    let dir = market("allowance");
    let root = &dir.0;
    let host = Host::open(root);
    let mut author = host.client(root, None, AUTHOR, true, None);
    let status = publish(&mut author, "tax", "Read Tax");
    let mut sponsor = host.client(root, None, SPONSOR, true, None);
    let approved = review(&mut sponsor, "tax");
    assert_eq!(sponsor.visit(&approved, Value::Null)["structuredContent"]["net"], 95);
    assert_received(&mut author, &status);
    let copy = root.join("copy");
    fs::create_dir(&copy).unwrap();
    for name in FILES {
        fs::copy(root.join(name), copy.join(name)).unwrap();
    }
    let mut ledger = fs::OpenOptions::new().append(true).open(root.join(FILES[1])).unwrap();
    writeln!(ledger, "offer reserved mina 40\ncancel reserved mina").unwrap();
    ledger.sync_data().unwrap();
    assert_received(&mut author, &status);
    let both = || [snapshot(root), snapshot(&copy)];
    let before = both();
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            let mut link =
                json!({"method":"tools/call","params":{"name":"quote","arguments":{"need":"n"},"_meta":{LINKS:true}}});
            if let Some(key) = slot {
                link["params"]["_meta"][SLOT] = key.into();
            }
            for (limit, left, allowed) in [("119", 39, false), ("120", 40, true)] {
                let role = &["--ledger-buyer", "mina", limit];
                let mut buyer = host.client(root, None, role, modern, slot);
                assert_eq!(buyer.allowance, Some(left));
                let q = buyer.visit(&link, Value::Null);
                assert_eq!(q["structuredContent"]["quote_id"].is_string(), allowed, "{q}");
                assert_eq!(links(&q)["review"].is_object(), allowed, "{q}");
                host.refuse(&copy, None, role, slot, MISMATCH);
                host.refuse(root, Some(&copy), role, slot, MISMATCH);
                host.refuse(&copy, None, &["--buyer", "mina", limit], slot, MISMATCH);
            }
        }
    }
    assert_eq!(both(), before);
}

#[test]
fn buyer_reconnects_without_spending_authority() {
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for flag in ["--buyer", "--ledger-buyer"] {
                let dir = market("recover");
                let root = &dir.0;
                let host = Host::open(root);
                let before = snapshot(root);
                let role = &[flag, "mina", "0"];
                let mut buyer = host.client(root, None, role, modern, slot);
                let request = buyer.root["start"].clone();
                let path = root.join(FILES[1]);
                let old = root.join("original");
                replace(&path, &old);
                let answer = buyer.visit(&request, Value::Null);
                assert_eq!(answer["error"]["code"], -32031);
                let data = &answer["error"]["data"];
                check_recovery(data, MISMATCH, true);
                assert_eq!(snapshot(root), before);
                fs::rename(&old, &path).unwrap();
                let mut new = host.client(root, None, role, modern, None);
                assert_eq!(new.allowance, Some(0));
                let catalog = new.visit(&data["_links"]["reconnect"]["then"], Value::Null);
                let mut names: Vec<_> =
                    catalog["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
                names.sort_unstable();
                assert_eq!(names, ["read", "receipts"]);
                assert_eq!(snapshot(root), before);
            }
        }
    }
}
