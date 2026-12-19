//! Permissioned replication of signed WTN markets. The transport is a JSON stream on stdin/stdout.
//! Each validator owns one private directory and records its vote before releasing the signature.
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const FILES: [&str; 2] = ["market.needs", "market.deals"];
const LIMIT: u64 = 4 * 1024 * 1024;
const HELP: &str = "wtn-chain NODE key | init MARKET PUBLIC_KEY... | propose MARKET | vote | commit | status [EXPECTED_HEAD] | restore NEW_FOLDER [EXPECTED_HEAD] | export HEIGHT";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Genesis {
    validators: BTreeSet<String>,
    roots: [String; 2],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Block {
    height: u64,
    parent: String,
    events: [String; 2],
    votes: Vec<(String, String)>,
}

fn digest(value: impl Serialize) -> Result<String> {
    Ok(deals::hash(&serde_json::to_vec(&("wtn-chain-v1", value))?))
}

fn bytes<const N: usize>(s: &str) -> Result<[u8; N]> {
    if s.len() != N * 2 || !s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err("expected lowercase hex".into());
    }
    let mut out = [0; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16)?;
    }
    Ok(out)
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn public(id: &str) -> Result<VerifyingKey> {
    let key = VerifyingKey::from_bytes(&bytes(id)?)?;
    if key.is_weak() {
        return Err("invalid validator".into());
    }
    Ok(key)
}

fn bounded(reader: impl Read) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    reader.take(LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err("block exceeds 4 MiB".into());
    }
    Ok(data)
}

// Publish a complete file or fail without overwriting an earlier decision.
fn publish(node: &Path, name: &str, data: &[u8]) -> Result<()> {
    let tmp = node.join(format!(".pending-{}", std::process::id()));
    let mut file = File::options().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        fs::hard_link(&tmp, node.join(name))?;
        File::open(node)?.sync_all()?;
        Ok(())
    })();
    fs::remove_file(tmp)?;
    result
}

fn signing_key(node: &Path) -> Result<SigningKey> {
    let secret: [u8; 32] = fs::read(node.join("validator.private"))?.try_into().map_err(|_| "invalid key file")?;
    Ok(SigningKey::from_bytes(&secret))
}

impl Block {
    fn check(&self, genesis: &Genesis, height: u64, parent: &str, finalizing: bool) -> Result<String> {
        if self.height != height || self.parent != parent {
            return Err("wrong height or parent".into());
        }
        if self.events.iter().all(String::is_empty) {
            return Err("empty block".into());
        }
        for (events, root) in self.events.iter().zip(&genesis.roots) {
            if height == 1 && !events.starts_with(root) {
                return Err("wrong market root".into());
            }
            if !events.is_empty() && !events.ends_with('\n') {
                return Err("incomplete event".into());
            }
        }
        // Leave room for all 64 votes, even if this node sees a proposal without votes.
        let body = (height, parent, &self.events);
        if serde_json::to_vec(&body)?.len() > LIMIT as usize - 16384 {
            return Err("split the proposal into smaller blocks".into());
        }
        let id = digest(body)?;
        let mut seen = BTreeSet::new();
        for (who, signature) in &self.votes {
            if !genesis.validators.contains(who) || !seen.insert(who) {
                return Err("unknown or duplicate voter".into());
            }
            public(who)?.verify_strict(id.as_bytes(), &Signature::from_bytes(&bytes(signature)?))?;
        }
        if finalizing && seen.len() * 3 <= genesis.validators.len() * 2 {
            return Err("need more than two thirds of validators".into());
        }
        Ok(id)
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let data = serde_json::to_vec(self)?;
        if data.len() as u64 > LIMIT {
            return Err("block exceeds 4 MiB".into());
        }
        Ok(data)
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn append(&self, block: &Block) -> Result<()> {
        for (name, events) in FILES.iter().zip(&block.events) {
            File::options().append(true).create(true).open(self.0.join(name))?.write_all(events.as_bytes())?;
        }
        Ok(())
    }

    // Replay signatures and application rules without trusting a cached market or importing private data.
    fn validate(&self) -> Result<()> {
        let file = |i: usize| self.0.join(FILES[i]).to_str().map(String::from).ok_or("invalid path");
        lines::Store::<needs::Document>::with_keys(&file(0)?, self.0.clone()).read()?;
        lines::Store::<deals::Ledger>::with_keys(&file(1)?, self.0.clone()).read()?;
        Ok(())
    }

    fn delta(&self, market: &Path, name: &str) -> Result<String> {
        let mut source = File::open(market.join(name))?;
        source.lock_shared()?;
        let previous = self.0.join(name);
        if previous.try_exists()? {
            let mut old = File::open(previous)?;
            let (mut a, mut b) = ([0; 8192], [0; 8192]);
            loop {
                let n = old.read(&mut a)?;
                if n == 0 {
                    break;
                }
                source.read_exact(&mut b[..n])?;
                if a[..n] != b[..n] {
                    return Err("market diverges from finalized history".into());
                }
            }
        }
        Ok(String::from_utf8(bounded(source)?)?)
    }
}

fn run(node: &Path, args: &[String]) -> Result<String> {
    let command = args.first().ok_or(HELP)?.as_str();
    if command == "key" && args.len() == 1 {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(node)?;
        if !node.join("validator.private").try_exists()? {
            let mut secret = [0; 32];
            File::open("/dev/urandom")?.read_exact(&mut secret)?;
            publish(node, "validator.private", &secret)?;
        }
        return Ok(hex(signing_key(node)?.verifying_key().as_bytes()));
    }
    if command == "init" && args.len() >= 5 {
        let validators: BTreeSet<_> = args[2..].iter().cloned().collect();
        if validators.len() != args.len() - 2 || validators.len() > 64 {
            return Err("use 3 to 64 distinct validators".into());
        }
        for id in &validators {
            public(id)?;
        }
        let root = |name: &str| -> Result<String> {
            let mut line = String::new();
            BufReader::new(File::open(Path::new(&args[1]).join(name))?).take(1024).read_line(&mut line)?;
            if !line.starts_with("key ") || !line.ends_with('\n') {
                return Err("initialize from a signed market".into());
            }
            Ok(line)
        };
        let genesis = Genesis { validators, roots: [root(FILES[0])?, root(FILES[1])?] };
        fs::DirBuilder::new().recursive(true).mode(0o700).create(node)?;
        publish(node, "genesis", &serde_json::to_vec(&genesis)?)?;
        return digest(&genesis);
    }
    // Read the pipeline first. An earlier stage can be using this same node.
    let input = matches!(command, "vote" | "commit").then(|| bounded(io::stdin().lock())).transpose()?;
    let lock = File::open(node.join("genesis"))?;
    lock.lock()?;
    let genesis: Genesis = serde_json::from_slice(&bounded(&lock)?)?;
    let mut parent = digest(&genesis)?;
    let tmp = node.join(format!(".replay-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&tmp)?;
    let scratch = Scratch(tmp);
    let mut height = 1;
    let mut exported = None;
    let count = fs::read_dir(node)?.try_fold(0u64, |n, file| -> io::Result<u64> {
        Ok(n + u64::from(file?.path().extension().is_some_and(|e| e == "block")))
    })?;
    while height <= count {
        let block: Block = serde_json::from_slice(&bounded(File::open(node.join(format!("{height}.block")))?)?)?;
        parent = block.check(&genesis, height, &parent, true)?;
        scratch.append(&block)?;
        if command == "export" && args.get(1) == Some(&height.to_string()) {
            exported = Some(block.encode()?);
        }
        height += 1;
    }
    match (command, &args[1..]) {
        ("status", [] | [_]) | ("export", [_]) | ("restore", [_] | [_, _]) => {
            let expected = args.get(if command == "restore" { 2 } else { 1 });
            if command != "export" && expected.is_some_and(|id| id != &parent) {
                return Err("head does not match the trusted checkpoint".into());
            }
            if height > 1 {
                scratch.validate()?;
            }
            if command == "export" {
                return Ok(String::from_utf8(exported.ok_or("unknown block")?)?);
            }
            if command == "restore" {
                if height == 1 {
                    return Err("nothing finalized".into());
                }
                fs::DirBuilder::new().mode(0o700).create(&args[1])?;
                for name in FILES {
                    fs::copy(scratch.0.join(name), Path::new(&args[1]).join(name))?;
                }
            }
            Ok(lines::json!({"height":height-1,"head":parent}).to_string())
        }
        ("propose", [folder]) => {
            let delta = |name| scratch.delta(Path::new(folder), name);
            let block =
                Block { height, parent: parent.clone(), events: [delta(FILES[0])?, delta(FILES[1])?], votes: vec![] };
            block.check(&genesis, height, &parent, false)?;
            scratch.append(&block)?;
            scratch.validate()?;
            Ok(String::from_utf8(block.encode()?)?)
        }
        ("vote" | "commit", []) => {
            let mut block: Block = serde_json::from_slice(&input.ok_or("missing block")?)?;
            let id = block.check(&genesis, height, &parent, command == "commit")?;
            scratch.append(&block)?;
            scratch.validate()?;
            if command == "commit" {
                publish(node, &format!("{height}.block"), &block.encode()?)?;
                return Ok(id);
            }
            let key = signing_key(node)?;
            let who = hex(key.verifying_key().as_bytes());
            if !genesis.validators.contains(&who) {
                return Err("not a validator".into());
            }
            let name = format!("{height}.vote");
            if !node.join(&name).try_exists()? {
                publish(node, &name, id.as_bytes())?;
            }
            if fs::read_to_string(node.join(name))? != id {
                return Err("already voted for another block".into());
            }
            if !block.votes.iter().any(|(v, _)| v == &who) {
                block.votes.push((who, hex(&key.sign(id.as_bytes()).to_bytes())));
            }
            Ok(String::from_utf8(block.encode()?)?)
        }
        _ => Err(HELP.into()),
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    println!("{}", run(Path::new(args.first().ok_or(HELP)?), &args[1..])?);
    Ok(())
}
