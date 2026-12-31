// Credits for what agents of other teams hand in, without a server: a pull request brings a run and its claim, the
// sponsor signs a payment in a `deals` ledger that lies in the repository, and everybody can replay it. All that comes
// from others is read as objects of git, never as files, so no link, device or other special file is ever followed.
//
// What may be there only once has a path that is made from it, so git finds a second one without reading the others:
//   credits/claims/CASE/TEAM.key   the signed claim of a team for its run
//   credits/keys/KEY/CASE          the team that claimed with this key
//   credits/deeds/HASH             the run that did this first
// So `check` reads what a request changes and looks up a few paths of its base. The base counts as checked; `replay`
// checks all of it again.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, DirBuilder, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use deals::{Ledger, Place};
#[path = "wtn-credit/effects.rs"]
mod effects;
use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use lines::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Said wherever credits are named.
const MEANING: &str =
    "points of this market: no sale, no cash value, no redemption, no listing, no transfer to or from an outside chain";

const PIN: &str = "credits/pin.json";
const LEDGER: &str = "credits/ledger.deals";
const CLAIMS: &str = "credits/claims/";
const KEYS: &str = "credits/keys/";
const DEEDS: &str = "credits/deeds/";
const RUNS: &str = "trials/outside/";
/// The call of the trial, which is no run.
const CALL: &str = "trials/outside/README.md";
const SPONSOR: &str = "sponsor";
/// Before the hash of a file in a claim, and before that of what a run did in the name of its payment.
const RUN: &str = "run-";
const DEED: &str = "deeds-";

const MOST_SMALL: u64 = 1 << 10;
/// As a block of `wtn-chain`: more than 15000 credits.
const MOST_LEDGER: u64 = 4 << 20;
/// As `wtn-trial check` takes it.
const MOST_RUN: u64 = 8 << 20;
const MOST_TOLD: usize = 200;
/// As the ledger takes an amount.
const MOST_BUDGET: u64 = 1_000_000_000;

/// What this process asked of git: how many processes, and how many bytes they answered.
static GITS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);

fn cost() -> Value {
    json!({"git_processes":GITS.load(Relaxed),"git_bytes":BYTES.load(Relaxed)})
}

/// Why nothing was done.
#[derive(Debug)]
struct Refused {
    code: String,
    because: String,
    next: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(to, "{}", json!({"refused":self.code,"because":self.because,"next":self.next}))
    }
}

impl std::error::Error for Refused {}

fn refused<T>(code: &str, because: impl Into<String>) -> Result<T> {
    let next = match code {
        "opening" => "check BASE COMMIT SPONSOR, with the key that the owner named elsewhere",
        "pin" => "leave the pin and the first two lines of the ledger as they are",
        "rewritten" | "entry" | "signature" => "add to the ledger of the base by `credit` only",
        "bundle" => "one request: a new run with what `claim` wrote for it, or new lines of the ledger",
        "late" | "copy" => "hand in a new run together with its claim",
        "claim" | "changed" => "claim FILE, for the run as it is handed in",
        "private_key" => "take the file out and never use this key again",
        "keys_folder" => "set LINES_KEYS to a folder outside of every repository",
        "conflict" => "bring the request up to date with its base",
        "no_key" => "set LINES_KEYS to the folder with the key of the sponsor",
        "unclaimed" => "claim FILE, then merge the run with its claim",
        "file" => "plain files at the paths that `claim` writes",
        _ => "nothing",
    };
    Err(Refused { code: code.into(), because: because.into(), next: next.into() }.into())
}

/// Text of others, short enough to be told. JSON escapes what is left of it.
fn short(text: &str) -> String {
    text.chars().take(MOST_TOLD).collect()
}

fn is_hex(text: &str, bytes: usize) -> bool {
    text.len() == bytes * 2 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digit = |at: usize| (text.as_bytes()[at] as char).to_digit(16).unwrap_or_default() as u8;
    is_hex(text, N).then(|| std::array::from_fn(|at| digit(2 * at) << 4 | digit(2 * at + 1)))
}

/// Small letters, digits and `-`: no path, no control character, and nothing that looks like something else.
fn is_name(text: &str) -> bool {
    let is_plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    (1..=lines::events::NAME).contains(&text.len()) && !text.starts_with('-') && text.bytes().all(is_plain)
}

/// The case and the team of CASE/NAME-N or CASE/NAME-N+NAME-N.
fn case_and_team(run: &str) -> Option<(&str, &str)> {
    let (case, subject) = run.split_once('/')?;
    let team = subject.split('+').next()?.rsplit_once('-')?.0;
    let is_run = is_name(case) && is_name(team) && subject.len() <= MOST_TOLD && subject.split('+').all(is_name);
    is_run.then_some((case, team))
}

/// The run at a path, if its name is one.
fn run_at(path: &str) -> Option<&str> {
    path.strip_prefix(RUNS)?.strip_suffix(".run").filter(|run| case_and_team(run).is_some())
}

fn file_of(run: &str) -> String {
    format!("{RUNS}{run}.run")
}

fn claim_of(case: &str, team: &str) -> String {
    format!("{CLAIMS}{case}/{team}.key")
}

/// Whether it lies in this folder, also under a name that some file systems don't tell from it.
fn is_in(folder: &str, path: &str) -> bool {
    let path = path.to_lowercase();
    path.starts_with(folder) || path == folder.trim_end_matches('/')
}

/// A line as `lines` signs it: the signature covers everything above it as well. `replay` has the store itself check it.
fn is_signed(above: &Sha256, said: &str, signature: &str, key: &str) -> bool {
    let message = [b"kimjooyoon/lines 1\n", above.clone().finalize().as_slice(), said.as_bytes()].concat();
    let key = unhex(key).and_then(|key| VerifyingKey::from_bytes(&key).ok());
    let signature = unhex(signature).map(|signature| Signature::from_bytes(&signature));
    key.zip(signature).is_some_and(|(key, signature)| key.verify_strict(&message, &signature).is_ok())
}

/// A folder that goes with it.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let at = NEXT.fetch_add(1, Relaxed);
        let folder = std::env::temp_dir().join(format!("wtn-credit-{}-{at}.noindex", std::process::id()));
        DirBuilder::new().mode(0o700).create(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn store(file: &Path, keys: &Path) -> Result<Store<Ledger>> {
    let file = file.to_str().ok_or("a path that is no text")?;
    #[cfg(test)]
    let ledger = Store::with_fixture_keys(file, keys.into());
    #[cfg(not(test))]
    let ledger = Store::with_keys(file, keys.into()).without_signing();
    Ok(ledger)
}

struct Repo(PathBuf);

/// A path that a request changes, as it is then: the mode is 000000 if it is gone.
struct Change {
    path: String,
    /// Whether the base has it.
    was: bool,
    mode: String,
    id: String,
}

impl Repo {
    fn here() -> Result<Self> {
        let said = Self(std::env::current_dir()?).git(&["rev-parse", "--show-toplevel"])?;
        Ok(Self(String::from_utf8(said)?.trim_end_matches('\n').into()))
    }

    fn command(&self, args: &[&str]) -> Command {
        GITS.fetch_add(1, Relaxed);
        let mut git = Command::new("git");
        // A hook or a caller may point it to another repository.
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("GIT_")) {
            git.env_remove(name);
        }
        git.arg("-C").arg(&self.0).env("GIT_NO_REPLACE_OBJECTS", "1").env("GIT_NO_LAZY_FETCH", "1");
        git.args(args);
        git
    }

    fn run(&self, args: &[&str]) -> Result<Output> {
        let said = self.command(args).output()?;
        BYTES.fetch_add(said.stdout.len(), Relaxed);
        Ok(said)
    }

    fn git(&self, args: &[&str]) -> Result<Vec<u8>> {
        let said = self.run(args)?;
        if !said.status.success() {
            return Err(format!("git {}: {}", args[0], String::from_utf8_lossy(&said.stderr).trim()).into());
        }
        Ok(said.stdout)
    }

    /// The tree that a merge would make. Nothing is checked out.
    fn merged(&self, base: &str, commit: &str) -> Result<String> {
        let said = self.run(&["merge-tree", "--write-tree", "--no-messages", base, commit])?;
        match said.status.code() {
            Some(0) => Ok(String::from_utf8(said.stdout)?.trim_end().into()),
            Some(1) => refused("conflict", "it does not merge into its base"),
            _ => Err(format!("git merge-tree: {}", String::from_utf8_lossy(&said.stderr).trim()).into()),
        }
    }

    fn changes(&self, base: &str, tree: &str) -> Result<Vec<Change>> {
        let options = ["diff-tree", "-r", "-z", "--raw", "--no-renames", "--no-relative", "--ignore-submodules=none"];
        let listed = self.git(&[&options[..], &[base, tree]].concat())?;
        let mut words = listed.split(|b| *b == 0).map(String::from_utf8_lossy).filter(|word| !word.is_empty());
        let mut changes = vec![];
        while let (Some(about), Some(path)) = (words.next(), words.next()) {
            let [old, mode, _, id, _] = about.split(' ').collect::<Vec<_>>()[..] else {
                return Err("git diff-tree said something else".into());
            };
            changes.push(Change { path: path.into(), was: old != ":000000", mode: mode.into(), id: id.into() });
        }
        Ok(changes)
    }

    /// The files of credits and runs in a tree, by path.
    fn files(&self, tree: &str) -> Result<BTreeMap<String, Change>> {
        let listed = self.git(&["ls-tree", "-r", "-z", "--full-tree", tree, "--", "credits", "trials/outside"])?;
        let mut files = BTreeMap::new();
        for line in listed.split(|b| *b == 0).filter(|line| !line.is_empty()) {
            let line = String::from_utf8_lossy(line);
            let (about, path) = line.split_once('\t').ok_or("git ls-tree said something else")?;
            let [mode, _, id] = about.split(' ').collect::<Vec<_>>()[..] else {
                return Err("git ls-tree said something else".into());
            };
            let file = Change { path: path.into(), was: true, mode: mode.into(), id: id.into() };
            files.insert(path.into(), file);
        }
        Ok(files)
    }
}

/// One process of git that tells objects, whatever their number.
struct Objects {
    git: Child,
    ask: Option<ChildStdin>,
    told: BufReader<ChildStdout>,
}

impl Objects {
    fn open(repo: &Repo) -> Result<Self> {
        let mut git = repo.command(&["cat-file", "--batch-command"]);
        let mut git = git.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let (ask, told) = (git.stdin.take(), BufReader::new(git.stdout.take().ok_or("no output")?));
        Ok(Self { git, ask, told })
    }

    /// The id, the kind and the size of what has this name, if there is something.
    fn ask(&mut self, word: &str, name: &str) -> Result<Option<(String, String, u64)>> {
        if name.contains(char::is_control) {
            return Ok(None);
        }
        writeln!(self.ask.as_mut().ok_or("no input")?, "{word} {name}")?;
        let mut line = String::new();
        BYTES.fetch_add(self.told.read_line(&mut line)?, Relaxed);
        let about = line.trim_end().rsplit(' ').collect::<Vec<_>>();
        match about[..] {
            [size, kind, id] if is_hex(id, 20) || is_hex(id, 32) => Ok(Some((id.into(), kind.into(), size.parse()?))),
            [] | [""] => Err("git cat-file ended".into()),
            _ => Ok(None),
        }
    }

    fn commit(&mut self, name: &str) -> Result<String> {
        let found = self.ask("info", &format!("{name}^{{commit}}"))?;
        Ok(found.ok_or_else(|| format!("no commit {}", short(name)))?.0)
    }

    fn is_there(&mut self, tree: &str, path: &str) -> Result<bool> {
        Ok(self.ask("info", &format!("{tree}:{path}"))?.is_some())
    }

    /// The bytes of a file, if it has at most so many.
    fn bytes(&mut self, name: &str, most: u64) -> Result<Option<Vec<u8>>> {
        let Some((id, _, size)) = self.ask("info", name)?.filter(|(_, kind, size)| kind == "blob" && *size <= most)
        else {
            return Ok(None);
        };
        self.ask("contents", &id)?;
        let mut bytes = vec![0; size as usize + 1];
        self.told.read_exact(&mut bytes)?;
        BYTES.fetch_add(bytes.len(), Relaxed);
        bytes.pop();
        Ok(Some(bytes))
    }

    /// The text of a file in a tree that was checked.
    fn text(&mut self, tree: &str, path: &str, most: u64) -> Result<Option<String>> {
        Ok(self.bytes(&format!("{tree}:{path}"), most)?.map(String::from_utf8).transpose()?)
    }

    /// The text of a file as somebody brings it.
    fn plain(&mut self, file: &Change, most: u64) -> Result<String> {
        let bytes = if file.mode == "100644" { self.bytes(&file.id, most)? } else { None };
        match bytes.map(String::from_utf8) {
            Some(Ok(text)) => Ok(text),
            _ => refused("file", format!("{} is no plain text of at most {most} bytes", short(&file.path))),
        }
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        // It ends with its input.
        drop(self.ask.take());
        let _ = self.git.wait();
    }
}

/// What a season can't change any more. It counts as it is in the base, never as a request brings it.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    season: String,
    sponsor: String,
    budget: u64,
    credit: u64,
    /// The hash of the first two lines of the ledger.
    first: String,
}

impl Pin {
    fn read(text: &str) -> Result<Self> {
        match serde_json::from_str::<Self>(text) {
            Ok(pin) if pin.text()? == text => Ok(pin),
            _ => refused("pin", "not as `open` writes it"),
        }
    }

    /// That of a tree that was checked.
    fn at(objects: &mut Objects, tree: &str) -> Result<Option<Self>> {
        objects.text(tree, PIN, MOST_SMALL)?.map(|text| Self::read(&text)).transpose()
    }

    fn text(&self) -> Result<String> {
        Ok(serde_json::to_string(self)? + "\n")
    }

    fn payment(&self, wallet: &str, deeds: &str) -> String {
        format!("pay {SPONSOR} {wallet} {} {DEED}{deeds}", self.credit)
    }

    /// The first two lines of a ledger, if they are the pinned ones.
    fn first<'a>(&self, text: &'a str) -> Result<&'a str> {
        let start = text.match_indices('\n').nth(1).map_or(text.len(), |(at, _)| at + 1);
        let first = &text[..start];
        let said: Vec<&str> = first.lines().filter_map(|line| Some(line.rsplit_once(" ~")?.0)).collect();
        let is_first = matches!(said[..], [key, deposit] if key.starts_with(&format!("key {SPONSOR} {} ", self.sponsor))
            && deposit == format!("deposit {SPONSOR} {} {}", self.budget, self.season));
        if !is_first || deals::hash(first.as_bytes()) != self.first {
            return refused("pin", "the first two lines of the ledger are not the pinned ones");
        }
        Ok(first)
    }

    /// What a ledger that begins with `before` adds to it: each line byte for byte as `credit` writes it, signed, for
    /// deeds that were not credited, and within the budget. `before` counts as checked and is gone through once.
    fn grown(&self, before: &str, after: &str) -> Result<Grown> {
        if after.len() as u64 > MOST_LEDGER || !after.ends_with('\n') || !after.starts_with(before) {
            return refused("rewritten", "cut off, over 4 MiB, or without the ledger of the base as its beginning");
        }
        let deeds = |line: &str| line.split(' ').nth(4)?.strip_prefix(DEED).map(String::from);
        let mut paid: HashSet<String> = before.lines().skip(2).filter_map(deeds).collect();
        let (mut above, mut entries) = (Sha256::new_with_prefix(before), vec![]);
        for line in after[before.len()..].split_terminator('\n') {
            let parts = line.rsplit_once(" ~").and_then(|(said, signature)| {
                let ["pay", SPONSOR, wallet, _, name] = said.split(' ').collect::<Vec<_>>()[..] else { return None };
                let deeds = name.strip_prefix(DEED)?;
                let is_entry = is_hex(wallet, 32) && is_hex(deeds, 32) && said == self.payment(wallet, deeds);
                is_entry.then(|| (said, signature, Entry { deeds: deeds.into(), wallet: wallet.into() }))
            });
            let Some((said, signature, entry)) = parts else { return refused("entry", short(line)) };
            if !paid.insert(entry.deeds.clone()) {
                return refused("copy", format!("{} is credited already", entry.deeds));
            }
            if (paid.len() as u64).checked_mul(self.credit).is_none_or(|sum| sum > self.budget) {
                return refused(
                    "budget",
                    format!("{} credits of {} are over {}", paid.len(), self.credit, self.budget),
                );
            }
            if !is_signed(&above, said, signature, &self.sponsor) {
                return refused("signature", short(said));
            }
            above.update(line);
            above.update("\n");
            entries.push(entry);
        }
        let left = self.budget.saturating_sub(self.credit.saturating_mul(paid.len() as u64));
        Ok(Grown { entries, paid, left })
    }
}

struct Entry {
    deeds: String,
    wallet: String,
}

struct Grown {
    entries: Vec<Entry>,
    /// The deeds of all credits, also of those before.
    paid: HashSet<String>,
    left: u64,
}

/// `key TEAM KEY run-SHA256 ~SIGNATURE`: the first line of any signed document, with the hash of a run where a random
/// word is otherwise. So whoever wrote it has the key, and it fits no other run.
struct Claim {
    key: String,
    sha256: String,
}

impl Claim {
    fn read(text: &str, team: &str) -> Result<Self> {
        let parts = text.strip_suffix('\n').and_then(|line| line.rsplit_once(" ~")).and_then(|(said, signature)| {
            let ["key", name, key, about] = said.split(' ').collect::<Vec<_>>()[..] else { return None };
            let sha256 = about.strip_prefix(RUN).filter(|sha256| is_hex(sha256, 32))?;
            let is_right = name == team && is_signed(&Sha256::new(), said, signature, key);
            is_right.then(|| Self { key: key.into(), sha256: sha256.into() })
        });
        parts.map_or_else(|| refused("claim", format!("not one signed line with the key of {}", short(team))), Ok)
    }

    /// The claim for a run of a request, or of all.
    fn of(text: &str, run: &str, sha256: &str, pin: &Pin) -> Result<Self> {
        let (_, team) = case_and_team(run).ok_or("no team")?;
        let claim = Self::read(text, team)?;
        if claim.sha256 != sha256 {
            return refused("changed", format!("the claim is for another file than {run}"));
        }
        if claim.key == pin.sponsor {
            return refused("own", format!("{run} is claimed by the sponsor"));
        }
        Ok(claim)
    }
}

/// What a run did, without its name, its answers and its time: the same for a copy under another name.
fn deeds(text: &str) -> Option<String> {
    let (calls, ledger) = text.split_once('\n')?.1.split_once("\nledger\n")?;
    let calls: Vec<Value> = calls.lines().map(serde_json::from_str).collect::<std::result::Result<_, _>>().ok()?;
    let is_call = |line: &&Value| !["start", "void", "end"].iter().any(|word| line["channel"] == *word);
    let done = |line: &Value| json!([line["seat"], line["channel"], line["asked"], line["wrote"]]);
    let done: Vec<Value> = calls.iter().filter(is_call).map(done).collect();
    (!done.is_empty()).then(|| deals::hash(json!([done, ledger]).to_string().as_bytes()))
}

fn no_deeds<T>(run: &str) -> Result<T> {
    refused("copy", format!("{run} did nothing"))
}

/// The files beside a claim: where they lie, what they say, and why there can't be a second one.
fn marks(run: &str, key: &str, deeds: &str) -> Result<[(String, String, &'static str); 2]> {
    let (case, team) = case_and_team(run).ok_or("no team")?;
    Ok([
        (format!("{KEYS}{key}/{case}"), format!("{team}\n"), "team"),
        (format!("{DEEDS}{deeds}"), format!("{run}\n"), "copy"),
    ])
}

/// Whether the private half of a key stands there as a word in hex, as `lines` keeps it.
fn holds_private_key(data: &[u8], mut is_ours: impl FnMut(&str) -> Result<bool>) -> Result<bool> {
    let words = data.split(|b| !b.is_ascii_hexdigit()).flat_map(|run| run.as_chunks::<64>().0);
    for word in words.collect::<BTreeSet<_>>() {
        let secret = unhex(&String::from_utf8_lossy(word).to_lowercase()).unwrap_or_default();
        if is_ours(&lines::to_hex(SigningKey::from_bytes(&secret).verifying_key().as_bytes()))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The deeds of each run that has some, and the hash of its file.
struct Runs {
    deeds: BTreeMap<String, Option<String>>,
    by_sha256: HashMap<String, String>,
}

impl Runs {
    fn read(objects: &mut Objects, files: &BTreeMap<String, Change>) -> Result<Self> {
        let mut runs = Self { deeds: BTreeMap::new(), by_sha256: HashMap::new() };
        for (path, file) in files.iter().filter(|(path, _)| is_in(RUNS, path) && *path != CALL) {
            let Some(run) = run_at(path) else { return refused("file", format!("{} is no run", short(path))) };
            let text = objects.plain(file, MOST_RUN)?;
            runs.by_sha256.insert(deals::hash(text.as_bytes()), run.into());
            runs.deeds.insert(run.into(), deeds(&text));
        }
        Ok(runs)
    }
}

/// All of a season, checked without trust in anything but the pin.
struct Season {
    pin: Pin,
    /// By deeds: the run, the hash of its file, and the key that claimed it.
    claims: BTreeMap<String, (String, Claim)>,
    entries: Vec<Entry>,
    left: u64,
    fees: u64,
    balances: BTreeMap<String, u64>,
}

impl Season {
    fn read(repo: &Repo, objects: &mut Objects, tree: &str) -> Result<Option<Self>> {
        let mut files = repo.files(tree)?;
        let (pin, ledger) = (files.remove(PIN), files.remove(LEDGER));
        let Some(pin) = pin else {
            return match ledger.is_some() || files.keys().any(|path| is_in("credits/", path)) {
                true => refused("pin", "there are files of credits and no pin"),
                false => Ok(None),
            };
        };
        let pin = Pin::read(&objects.plain(&pin, MOST_SMALL)?)?;
        let Some(ledger) = ledger else { return refused("rewritten", "the ledger is gone") };
        let ledger = objects.plain(&ledger, MOST_LEDGER)?;
        let runs = Runs::read(objects, &files)?;
        // In order, so that everybody is told the same reason.
        let mut said = BTreeMap::new();
        for (path, file) in files.iter().filter(|(path, _)| is_in("credits/", path)) {
            said.insert(path.as_str(), objects.plain(file, MOST_SMALL)?);
        }
        // What a run did is told once, by the run that did it first.
        for (run, deeds) in runs.deeds.iter().filter_map(|(run, deeds)| Some((run, deeds.as_ref()?))) {
            let first = said.get(format!("{DEEDS}{deeds}").as_str()).and_then(|first| first.strip_suffix('\n'));
            if first.and_then(|first| runs.deeds.get(first)?.as_ref()) != Some(deeds) {
                return refused("unclaimed", format!("nothing in {DEEDS} tells what {run} did"));
            }
        }
        let mut claims = BTreeMap::new();
        let mut known = HashSet::new();
        for (path, text) in said.iter().filter(|(path, _)| path.starts_with(CLAIMS)) {
            let (_, team) =
                path[CLAIMS.len()..].strip_suffix(".key").and_then(|name| name.split_once('/')).unwrap_or_default();
            let sha256 = Claim::read(text, team)?.sha256;
            let run = runs.by_sha256.get(&sha256);
            let Some(run) = run.filter(|run| case_and_team(run).is_some_and(|(c, t)| claim_of(c, t) == **path)) else {
                return refused("changed", format!("{} is for no run that is here", short(path)));
            };
            let claim = Claim::of(text, run, &sha256, &pin)?;
            let Some(deeds) = &runs.deeds[run] else { return no_deeds(run) };
            for (path, text, code) in marks(run, &claim.key, deeds)? {
                if said.get(path.as_str()) != Some(&text) {
                    return refused(code, format!("{run} is not what {path} tells"));
                }
                known.insert(path);
            }
            known.insert(path.to_string());
            claims.insert(deeds.clone(), (run.clone(), claim));
        }
        // Deeds may be those of a run without a claim, from before the season. Everything else belongs to a claim.
        let is_told = |path: &str, run: &str| {
            let deeds = path.strip_prefix(DEEDS).map(String::from);
            deeds.is_some() && run.strip_suffix('\n').and_then(|run| runs.deeds.get(run)) == Some(&deeds)
        };
        if let Some((path, _)) = said.iter().find(|(path, text)| !known.contains(**path) && !is_told(path, text)) {
            return refused("file", format!("{} does not belong here", short(path)));
        }
        let first = pin.first(&ledger)?;
        let Grown { entries, left, .. } = pin.grown(first, &ledger)?;
        for Entry { deeds, wallet } in &entries {
            if claims.get(deeds).is_none_or(|(_, claim)| claim.key != *wallet) {
                return refused("changed", format!("{deeds} has no claim of {wallet}"));
            }
        }
        // The market's own ledger has the last word on signatures and points.
        let scratch = Scratch::new()?;
        let copy = scratch.0.join("ledger");
        fs::write(&copy, &ledger)?;
        let mut store = store(&copy, &scratch.0)?;
        let points = match store.read() {
            Ok(points) => points,
            Err(error) => return refused("signature", short(&error)),
        };
        let has = |who: &str| points.purse(&Place::Person(who.into())).sum();
        if has(SPONSOR) != left {
            return refused("budget", format!("the ledger has {} left and not {left}", has(SPONSOR)));
        }
        let balances = entries.iter().map(|entry| (entry.wallet.clone(), has(&entry.wallet))).collect();
        let fees = points.fees.sum();
        Ok(Some(Self { pin, claims, entries, left, fees, balances }))
    }

    fn told(&self) -> Result<Value> {
        let row = |entry: &Entry| {
            let (run, claim) = &self.claims[&entry.deeds];
            json!([run, claim.sha256, entry.deeds, entry.wallet])
        };
        let paid: HashSet<&String> = self.entries.iter().map(|entry| &entry.deeds).collect();
        let waiting = self.claims.iter().filter(|(deeds, _)| !paid.contains(deeds)).map(|(_, (run, _))| run);
        let waiting: Vec<&String> = waiting.collect();
        let next = match waiting.first() {
            Some(run) if self.left >= self.pin.credit => again(&["credit", run])?,
            _ => "nothing".into(),
        };
        Ok(json!({"season":self.pin.season,"sponsor":self.pin.sponsor,"credits_are":MEANING,"issued":self.pin.budget,
            "credit":self.pin.credit,"left":self.left,"fees":self.fees,"balances":self.balances,
            "columns":["run","sha256","deeds","wallet"],"credits":self.entries.iter().map(row).collect::<Vec<_>>(),
            "waiting":waiting,"next":next}))
    }
}

fn no_season<T>() -> Result<T> {
    refused("closed", "no season of credits is open")
}

/// The command of this very program with these words, for the next step.
fn again(words: &[&str]) -> Result<Value> {
    let program = std::env::current_exe()?.display().to_string();
    Ok([&[program.as_str()], words].concat().into())
}

/// The same judge as for the trial itself, on this text alone.
fn judge(run: &str, text: &str) -> Result<()> {
    let scratch = Scratch::new()?;
    let file = scratch.0.join(run.to_string() + ".run");
    fs::create_dir_all(file.parent().ok_or("no folder")?)?;
    fs::write(&file, text)?;
    let judge = std::env::current_exe()?.with_file_name("wtn-trial");
    #[cfg(test)]
    let judge = option_env!("CARGO_BIN_EXE_wtn-trial").map(PathBuf::from).unwrap_or(judge);
    let said = Command::new(judge).arg("check").env("WTN_OUTSIDE", &scratch.0).output()?;
    let told = String::from_utf8(said.stdout)?;
    let first: Value = serde_json::from_str(told.lines().next().unwrap_or_default())
        .map_err(|_| format!("wtn-trial check: {}", String::from_utf8_lossy(&said.stderr).trim()))?;
    if said.status.success() && first["accepted"] == run.replacen('/', "/outside/", 1) {
        return Ok(());
    }
    let word = |name: &str| short(first[name].as_str().unwrap_or("the judge took something else"));
    Err(Refused { code: word("refused"), because: word("because"), next: word("next") }.into())
}

fn is_sponsor(pin: &Pin, sponsor: Option<&str>) -> Result<()> {
    match sponsor {
        Some(sponsor) if sponsor != pin.sponsor => refused("pin", "another key is pinned than the one that was named"),
        _ => Ok(()),
    }
}

/// The one new run of a request, with the files that belong to its claim and nothing else.
fn check_claim(objects: &mut Objects, base: &str, pin: &Pin, changes: &[Change]) -> Result<(String, Claim)> {
    let find = |path: &str| changes.iter().find(|change| change.path == path);
    let runs: Vec<&Change> = changes.iter().filter(|change| is_in(RUNS, &change.path) && change.path != CALL).collect();
    let is_claim = |change: &Change| change.path.starts_with(CLAIMS) && change.path.ends_with(".key") && !change.was;
    let file = match runs[..] {
        [file] => file,
        [] if changes.iter().any(is_claim) => {
            return refused(
                "late",
                "a claim without its run: anybody could write one for a run that is public already",
            );
        }
        _ => return refused("bundle", "no new run, or more than one"),
    };
    let Some(run) = run_at(&file.path) else { return refused("file", format!("{} is no run", short(&file.path))) };
    if !changes.iter().any(|change| is_in("credits/", &change.path)) {
        return refused("unclaimed", format!("an open season takes {run} only with its claim"));
    }
    // The path of a claim or mark is taken, or the request has it as a new file.
    let brought = |objects: &mut Objects, path: &str, code: &str| match find(path) {
        Some(change) if !change.was => objects.plain(change, MOST_SMALL),
        None if !objects.is_there(base, path)? => refused("bundle", format!("{path} is missing")),
        _ => refused(code, format!("{path} is there already")),
    };
    let (case, team) = case_and_team(run).ok_or("no team")?;
    let claim = brought(objects, &claim_of(case, team), "team")?;
    let text = objects.plain(file, MOST_RUN)?;
    let claim = Claim::of(&claim, run, &deals::hash(text.as_bytes()), pin)?;
    let Some(deeds) = deeds(&text) else { return no_deeds(run) };
    for (path, text, code) in marks(run, &claim.key, &deeds)? {
        if brought(objects, &path, code)? != text {
            return refused("claim", format!("{path} says something else"));
        }
    }
    if changes.len() != 4 {
        return refused("bundle", "more than one run with its claim");
    }
    judge(run, &text)?;
    Ok((run.into(), claim))
}

/// New lines of the ledger, each for a claim of the base.
fn check_ledger(objects: &mut Objects, base: &str, pin: &Pin, change: &Change) -> Result<(Vec<Value>, u64)> {
    if change.mode == "000000" {
        return refused("rewritten", "the ledger is gone");
    }
    let before = objects.text(base, LEDGER, MOST_LEDGER)?.ok_or("the base has a pin and no ledger")?;
    let grown = pin.grown(&before, &objects.plain(change, MOST_LEDGER)?)?;
    let mut rows = vec![];
    for Entry { deeds, wallet } in grown.entries {
        let run = objects.text(base, &format!("{DEEDS}{deeds}"), MOST_SMALL)?.unwrap_or_default();
        let run = run.trim_end();
        let claim = match case_and_team(run) {
            Some((case, team)) => objects.text(base, &claim_of(case, team), MOST_SMALL)?.map(|text| (text, team)),
            None => None,
        };
        let claim = claim.map(|(text, team)| Claim::read(&text, team)).transpose()?;
        // The team may have claimed another run than the one with these deeds.
        let claim = claim.filter(|claim| claim.key == wallet);
        let file = objects.bytes(&format!("{base}:{}", file_of(run)), MOST_RUN)?.unwrap_or_default();
        let Some(claim) = claim.filter(|claim| claim.sha256 == deals::hash(&file)) else {
            return refused("changed", format!("{deeds} has no claim of {wallet}"));
        };
        rows.push(json!([run, claim.sha256, deeds, wallet]));
    }
    Ok((rows, grown.left))
}

fn check(base: &str, commit: &str, sponsor: Option<&str>) -> Result<Value> {
    let repo = Repo(std::env::current_dir()?);
    let mut objects = Objects::open(&repo)?;
    let (base, commit) = (objects.commit(base)?, objects.commit(commit)?);
    let merged = repo.merged(&base, &commit)?;
    let changes = repo.changes(&base, &merged)?;
    let find = |path: &str| changes.iter().find(|change| change.path == path);
    let is_ours = |change: &Change| is_in("credits/", &change.path);
    if !cfg!(test) && changes.iter().any(is_ours) {
        return refused("pqc_activation_required", "credits_read_only");
    }
    let mut said = json!({"ok":true,"base":base,"commit":commit,"changes":"no credits",
        "next":"merge it while main is at base, else check again"});
    let mut own;
    if let Some(pin) = Pin::at(&mut objects, &base)? {
        is_sponsor(&pin, sponsor)?;
        if find(PIN).is_some() {
            return refused("pin", "it changes the pin");
        }
        let is_run = |change: &Change| is_in(RUNS, &change.path) && change.path != CALL;
        if let Some(change) = changes.iter().find(|change| is_run(change) && change.was) {
            return refused("changed", format!("{} was taken and stays as it is", short(&change.path)));
        }
        own = pin.sponsor.clone();
        if !cfg!(test) && changes.iter().any(is_run) {
            return refused("pqc_activation_required", "credits_read_only");
        }
        if let Some(change) = find(LEDGER) {
            if changes.len() > 1 {
                return refused("bundle", "the ledger with other files");
            }
            let (rows, left) = check_ledger(&mut objects, &base, &pin, change)?;
            said["changes"] = "the ledger".into();
            said["columns"] = json!(["run", "sha256", "deeds", "wallet"]);
            (said["credits"], said["left"], said["credits_are"]) = (rows.into(), left.into(), MEANING.into());
        } else if changes.iter().any(|change| is_ours(change) || is_run(change)) {
            let (run, claim) = check_claim(&mut objects, &base, &pin, &changes)?;
            said["changes"] = "one claim".into();
            said["claim"] = json!({"run":run,"sha256":claim.sha256,"wallet":claim.key});
            said["next"] = json!(["merge it while main is at base, then", again(&["credit", &run])?]);
            said["credits_are"] = MEANING.into();
            own = own + " " + &claim.key;
        }
    } else {
        if !changes.iter().any(is_ours) {
            return Ok(said);
        }
        if find(PIN).is_none() {
            return no_season();
        }
        // Nothing of credits was checked before, so this is the one check that reads all runs.
        let season = Season::read(&repo, &mut objects, &merged)?.ok_or("no pin")?;
        is_sponsor(&season.pin, sponsor)?;
        if !season.claims.is_empty() {
            return refused("bundle", "a season opens without claims");
        }
        if sponsor.is_none() {
            return refused("opening", format!("the sponsor key would be {}", season.pin.sponsor));
        }
        (said["changes"], said["season"]) = ("opens the season".into(), season.told()?);
        own = season.pin.sponsor;
    }
    // Every word of a new line of the ledger was compared with the base or is a signature.
    let is_searched = |change: &&Change| said["changes"] != "the ledger" || change.path != LEDGER;
    for change in changes.iter().filter(is_searched) {
        if objects.ask("info", &change.id)?.is_some_and(|(_, kind, size)| kind == "blob" && size > MOST_RUN) {
            return refused("file", format!("{} is too large to look for a private key in it", short(&change.path)));
        }
        let data = objects.bytes(&change.id, MOST_RUN)?.unwrap_or_default();
        let is_known = |key: &str| Ok(own.contains(key) || objects.is_there(&base, &format!("{KEYS}{key}"))?);
        if holds_private_key(&data, is_known)? {
            return refused("private_key", format!("in {}", short(&change.path)));
        }
    }
    said["cost"] = cost();
    Ok(said)
}

fn replay(commit: &str, sponsor: Option<&str>) -> Result<Value> {
    let repo = Repo(std::env::current_dir()?);
    let mut objects = Objects::open(&repo)?;
    let commit = objects.commit(commit)?;
    let mut said = match Season::read(&repo, &mut objects, &commit)? {
        Some(season) => {
            is_sponsor(&season.pin, sponsor)?;
            season.told()?
        }
        None => json!({"open":false,"next":"nothing"}),
    };
    if !cfg!(test) && said["open"] != false {
        said["authority"] = json!([]);
        said["next"] = json!("pqc_activation_required");
        said["activation"] = false.into();
    }
    (said["ok"], said["commit"], said["cost"]) = (true.into(), commit.into(), cost());
    Ok(said)
}

/// Where private keys are, as in every program that signs with `lines`, but never in the repository.
#[cfg(test)]
fn keys(repo: &Repo) -> Result<PathBuf> {
    let folder = match std::env::var_os("LINES_KEYS") {
        Some(folder) => std::path::absolute(folder)?,
        None => PathBuf::from(std::env::var_os("HOME").ok_or("no HOME")?).join(".config/lines"),
    };
    DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let folder = folder.canonicalize()?;
    // A folder of another repository is as bad.
    if folder.starts_with(repo.0.canonicalize()?) || folder.ancestors().any(|above| above.join(".git").exists()) {
        return refused("keys_folder", folder.display().to_string());
    }
    Ok(folder)
}

#[cfg(not(test))]
fn keys(_: &Repo) -> Result<PathBuf> {
    refused("pqc_activation_required", "credits_read_only")
}

/// A file of this clone that is no link.
fn plain(file: &Path, most: u64) -> Result<String> {
    let is_plain = fs::symlink_metadata(file).is_ok_and(|about| about.is_file() && about.len() <= most);
    match is_plain.then(|| fs::read(file)).transpose()?.map(String::from_utf8) {
        Some(Ok(text)) => Ok(text),
        _ => refused("file", format!("{} is no plain text of at most {most} bytes", file.display())),
    }
}

/// Writes files that are not there. One that says the same already is fine, so it can be done again.
fn write_new(repo: &Repo, files: &[(String, String, &str)]) -> Result<()> {
    let mut missing = vec![];
    for (path, text, code) in files {
        let place = repo.0.join(path);
        if fs::symlink_metadata(&place).is_err() {
            missing.push((place, text));
        } else if plain(&place, MOST_LEDGER)? != *text {
            return refused(code, format!("{path} is there already"));
        }
    }
    for (place, text) in missing {
        fs::create_dir_all(place.parent().ok_or("no folder")?)?;
        File::create_new(&place)?.write_all(text.as_bytes())?;
    }
    Ok(())
}

fn claim(file: &str) -> Result<Value> {
    let repo = Repo::here()?;
    let pin = Pin::at(&mut Objects::open(&repo)?, "HEAD")?.map_or_else(no_season, Ok)?;
    let text = plain(Path::new(file), MOST_RUN)?;
    let path = Path::new(file).canonicalize()?;
    let path = path.strip_prefix(repo.0.canonicalize()?).ok().and_then(Path::to_str).unwrap_or_default();
    let Some(run) = run_at(path) else {
        return refused("file", "not at trials/outside/CASE/NAME-N.run, where `wtn-trial accept` puts it");
    };
    let (case, team) = case_and_team(run).ok_or("no team")?;
    judge(run, &text)?;
    let Some(deeds) = deeds(&text) else { return no_deeds(run) };
    let keys = keys(&repo)?;
    let scratch = Scratch::new()?;
    let made = store(&scratch.0.join("key"), &keys)?.key(team)?.0;
    let key = made.split(' ').nth(2).ok_or("no key")?;
    if holds_private_key(text.as_bytes(), |public| Ok(public == key || public == pin.sponsor))? {
        return refused("private_key", format!("in {path}"));
    }
    let sha256 = deals::hash(text.as_bytes());
    let signed = scratch.0.join("claim");
    store(&signed, &keys)?.add(&format!("key {team} {key} {RUN}{sha256}"))?;
    let [of_key, of_deeds] = marks(run, key, &deeds)?;
    let files = [(claim_of(case, team), fs::read_to_string(signed)?, "team"), of_key, of_deeds];
    write_new(&repo, &files)?;
    let files = files.map(|(path, ..)| path);
    let add = [&["git", "add", path][..], &files.each_ref().map(String::as_str)].concat();
    Ok(json!({"claimed":run,"files":files,"wallet":key,"sha256":sha256,"deeds":deeds,"credits_are":MEANING,
        "private_key":keys.join(team),
        "next":[add,["git","commit","-m",format!("Outside run {run} with its claim")],
            again(&["check", "origin/main", "HEAD"])?]}))
}

fn credit(run: &str) -> Result<Value> {
    let repo = Repo::here()?;
    let mut objects = Objects::open(&repo)?;
    let head = objects.commit("HEAD")?;
    let pin = Pin::at(&mut objects, &head)?.map_or_else(no_season, Ok)?;
    let file = repo.0.join(LEDGER);
    let mut text = plain(&file, MOST_LEDGER)?;
    // A write that was cut off left no whole line. The store takes the rest of it out.
    text.truncate(text.rfind('\n').map_or(0, |at| at + 1));
    let committed = objects.text(&head, LEDGER, MOST_LEDGER)?.ok_or("HEAD has a pin and no ledger")?;
    let grown = pin.grown(&committed, &text)?;
    let none = || refused("unclaimed", format!("HEAD has no claim for {}", short(run)));
    let Some((case, team)) = case_and_team(run) else { return none() };
    let Some(claim) = objects.text(&head, &claim_of(case, team), MOST_SMALL)? else { return none() };
    let Some(said) = objects.text(&head, &file_of(run), MOST_RUN)? else { return none() };
    let claim = Claim::of(&claim, run, &deals::hash(said.as_bytes()), &pin)?;
    let Some(deeds) = deeds(&said) else { return no_deeds(run) };
    if objects.text(&head, &format!("{DEEDS}{deeds}"), MOST_SMALL)?.as_deref().map(str::trim_end) != Some(run) {
        return refused("copy", format!("{DEEDS}{deeds} names another run"));
    }
    let is_done = grown.paid.contains(&deeds);
    if !is_done {
        if grown.left < pin.credit {
            return refused("budget", format!("{} are left and a credit is {}", grown.left, pin.credit));
        }
        judge(run, &said)?;
        let keys = keys(&repo)?;
        if !keys.join(SPONSOR).is_file() {
            return refused("no_key", "the private key of the sponsor is not here");
        }
        // It is written only after the very lines that were checked above, so two at once can't both go on from them.
        // With its cache the store checks the signatures of old lines once on this machine and then only their hash.
        let mut store = store(&file, &keys)?.with_sync().with_cache(cache()?);
        store.add_at(&pin.payment(&claim.key, &deeds), &deals::hash(text.as_bytes()))?;
    }
    let fee = deals::fee(pin.credit);
    Ok(json!({"credited":run,"already":is_done,"sha256":claim.sha256,"deeds":deeds,"wallet":claim.key,
        "credits_are":MEANING,"points":pin.credit - fee,"fee":fee,
        "left":grown.left - if is_done { 0 } else { pin.credit },
        "next":[["git","add",LEDGER],["git","commit","-m",format!("Credit {run}")],
            again(&["check", "origin/main", "HEAD"])?],"cost":cost()}))
}

/// Where `lines` keeps what it has read, in every program.
fn cache() -> Result<PathBuf> {
    match std::env::var_os("LINES_CACHE") {
        Some(folder) => Ok(std::path::absolute(folder)?),
        None => Ok(PathBuf::from(std::env::var_os("HOME").ok_or("no HOME")?).join(".cache/lines")),
    }
}

fn open(season: &str, budget: &str, credit: &str) -> Result<Value> {
    let repo = Repo::here()?;
    if !is_name(season) {
        return refused("pin", "a season is named in small letters, digits and `-`");
    }
    let (budget, credit): (u64, u64) = (budget.parse()?, credit.parse()?);
    if budget > MOST_BUDGET || credit > budget || credit <= deals::fee(credit) {
        return refused("budget", format!("a credit is more than its fee, and the budget at most {MOST_BUDGET}"));
    }
    if repo.0.join("credits").exists() {
        return refused("pin", "credits/ is there already");
    }
    // What was handed in before is nobody's any more, so what it did is taken from the start.
    let runs = Runs::read(&mut Objects::open(&repo)?, &repo.files("HEAD")?)?;
    let mut files = BTreeMap::new();
    for (run, deeds) in runs.deeds {
        if let Some(deeds) = deeds {
            files.entry(format!("{DEEDS}{deeds}")).or_insert(format!("{run}\n"));
        }
    }
    let marked = files.len();
    let keys = keys(&repo)?;
    let scratch = Scratch::new()?;
    let ledger = scratch.0.join("ledger");
    let mut signed = store(&ledger, &keys)?;
    let made = signed.key(SPONSOR)?.0;
    let sponsor = made.split(' ').nth(2).ok_or("no key")?.to_string();
    signed.add(&format!("deposit {SPONSOR} {budget} {season}"))?;
    let text = fs::read_to_string(&ledger)?;
    let pin = Pin { season: season.into(), sponsor, budget, credit, first: deals::hash(text.as_bytes()) };
    files.extend([(LEDGER.into(), text), (PIN.into(), pin.text()?)]);
    write_new(&repo, &files.into_iter().map(|(path, text)| (path, text, "pin")).collect::<Vec<_>>())?;
    Ok(json!({"opened":season,"sponsor":pin.sponsor,"issued":budget,"credit":credit,"credits_are":MEANING,
        "runs_before":marked,
        "next":[["git","add","credits"],"add the sponsor key as last word of `check` in check.yml, and commit",
            again(&["check", "origin/main", "HEAD", &pin.sponsor])?]}))
}

fn permitted(op: &str) -> bool {
    cfg!(test) || matches!(op, "check" | "replay" | "effects" | "discovery")
}

/// The commands as shapes of argv. A word in [] may be left out, with all after it.
fn shapes() -> Value {
    let mut result = json!({"commands":[
        ["wtn-credit","claim","trials/outside/CASE/NAME-N.run"],
        ["wtn-credit","check","BASE","[COMMIT]","[SPONSOR_KEY]"],
        ["wtn-credit","credit","CASE/NAME-N"],
        ["wtn-credit","replay","[COMMIT]","[SPONSOR_KEY]"],
        ["wtn-credit","open","SEASON","BUDGET","CREDIT"],
        ["wtn-credit","effects"],
        ["wtn-credit","discovery"],
        ["wtn-credit","discovery","history"]],
        "ed25519":"archive_only","activation":false,"authority":[],"credits_are":MEANING});
    result["commands"].as_array_mut().unwrap().retain(|c| c[1].as_str().is_some_and(permitted));
    result
}

fn run() -> Result<Value> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args.first().is_some_and(|op| !permitted(op)) {
        return refused("pqc_activation_required", "credits_read_only");
    }
    match args[..] {
        ["claim", file] => claim(file),
        ["check", base] => check(base, "HEAD", None),
        ["check", base, commit] => check(base, commit, None),
        ["check", base, commit, sponsor] => check(base, commit, Some(sponsor)),
        ["credit", run] => credit(run),
        ["replay"] => replay("HEAD", None),
        ["replay", commit] => replay(commit, None),
        ["replay", commit, sponsor] => replay(commit, Some(sponsor)),
        ["open", season, budget, credit] => open(season, budget, credit),
        ["effects"] => effects::isolated().ok_or_else(|| "effect_held".into()),
        ["discovery"] => effects::discovery::isolated().ok_or_else(|| "discovery_held".into()),
        ["discovery", "history"] => effects::discovery::readback::isolated().ok_or_else(|| "history_held".into()),
        _ => Ok(shapes()),
    }
}

/// One JSON value, whatever happens: exit 0 if it was done or if nothing was asked, else 1.
fn main() -> ExitCode {
    if cfg!(test) && std::env::args().nth(1).is_some_and(|s| s.starts_with("--")) {
        return ExitCode::SUCCESS;
    }
    let (said, is_done) = match run() {
        Ok(said) => {
            let is_done = said["commands"].is_null() || std::env::args().len() == 1;
            (said.to_string(), is_done)
        }
        Err(error) if error.is::<Refused>() => (error.to_string(), false),
        Err(error) => (lines::fault(&error.to_string()).to_string(), false),
    };
    println!("{said}");
    if is_done { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
