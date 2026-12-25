// Credits for what agents of other teams hand in, without a server: a pull request brings a run and its claim, the
// sponsor signs a payment in a `deals` ledger that lies in the repository, and everybody can replay it. All that comes
// from others is read as objects of git, never as files, so no link, device or other special file is ever followed.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, File};
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use deals::{Ledger, Place};
use ed25519_dalek::SigningKey;
use lines::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "wtn-credit claim FILE: makes a key here if there is none and writes the claim for an accepted run of yours, trials/outside/CASE/NAME-N.run
wtn-credit check BASE [COMMIT [SPONSOR]]: judges what merging COMMIT into BASE would change; runs no code of COMMIT
wtn-credit credit CASE/NAME-N: signs the credit for a merged claim, where the key of the sponsor is
wtn-credit replay [COMMIT [SPONSOR]]: supply, balances, and the contribution of each credit; offline
wtn-credit open SEASON BUDGET CREDIT: makes the key of the sponsor, the pin and the first two lines of the ledger
LINES_KEYS=FOLDER: where private keys are, else ~/.config/lines; never in a repository
credits are ";
/// Said wherever credits are named.
const MEANING: &str =
    "points of this market: no sale, no cash value, no redemption, no listing, no transfer to or from an outside chain";

const PIN: &str = "credits/pin.json";
const LEDGER: &str = "credits/ledger.deals";
const CLAIMS: &str = "credits/claims/";
const RUNS: &str = "trials/outside/";
const SPONSOR: &str = "sponsor";
/// Of the hash of a run in a claim and in the name of its payment, so that another kind can't be taken for it.
const KIND: &str = "run-";

const MOST_PIN: u64 = 1 << 10;
const MOST_CLAIM: u64 = 1 << 10;
/// As a block of `wtn-chain`: more than 15000 credits.
const MOST_LEDGER: u64 = 4 << 20;
/// As `wtn-trial check` takes it.
const MOST_RUN: u64 = 8 << 20;
const MOST_TOLD: usize = 200;
/// As the ledger takes an amount.
const MOST_BUDGET: u64 = 1_000_000_000;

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
        "closed" => "nothing to do: no season is open, and nothing is credited",
        "opening" => "compare the key with the one that the owner names, then: wtn-credit check BASE COMMIT SPONSOR",
        "pin" => "leave credits/pin.json and the first two lines of the ledger as they are",
        "rewritten" => "take credits/ledger.deals from the base and add to its end only, by `wtn-credit credit`",
        "bundle" => "one pull request brings one new run and its claim, or new lines of the ledger, and nothing else",
        "late" => "bring a run and its claim together: for a run that is public already anybody could write one",
        "copy" => "hand in a run of your own that was not handed in before",
        "team" => "nothing: a team and a key are credited once for each case",
        "budget" => "nothing: the season has no more credits",
        "own" => "nothing: the sponsor earns no credits",
        "claim" | "changed" => "write it by `wtn-credit claim FILE` for the run as it is handed in",
        "private_key" => "take the file out, make another key, and never use this one again",
        "keys_folder" => "set LINES_KEYS to a folder outside of every repository",
        "conflict" => "bring the request up to date with its base",
        "no_key" => "run it where the key of the sponsor is, or set LINES_KEYS",
        "unclaimed" => "merge the pull request with its claim first, then update this clone",
        "entry" | "signature" => "only `wtn-credit credit` with the key of the sponsor writes the ledger",
        "file" => "plain files only: the pin, the ledger, and claims/CASE/NAME-N.key for a run that is there",
        _ => "wtn-credit without words says how",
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

/// A folder that goes with it.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let at = NEXT.fetch_add(1, Ordering::Relaxed);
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
    Ok(Store::with_keys(file.to_str().ok_or("a path that is no text")?, keys.into()))
}

/// Replays a text of signed lines, with every signature, and says what `ask` finds in it, or which line is wrong.
fn replayed<T>(text: &str, ask: impl FnOnce(&Ledger) -> T) -> Result<std::result::Result<T, String>> {
    let scratch = Scratch::new()?;
    let file = scratch.0.join("ledger");
    fs::write(&file, text)?;
    Ok(store(&file, &scratch.0)?.read().map(ask))
}

struct Entry {
    mode: String,
    id: String,
    size: u64,
}

struct Repo(PathBuf);

/// The files of a commit or of what a merge would make.
struct Tree<'a> {
    repo: &'a Repo,
    files: BTreeMap<String, Entry>,
}

impl Repo {
    fn here() -> Result<Self> {
        let said = Self(std::env::current_dir()?).git(&["rev-parse", "--show-toplevel"])?;
        Ok(Self(String::from_utf8(said)?.trim_end_matches('\n').into()))
    }

    fn run(&self, args: &[&str]) -> Result<Output> {
        let mut git = Command::new("git");
        // A hook or a caller may point it to another repository.
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("GIT_")) {
            git.env_remove(name);
        }
        git.arg("-C").arg(&self.0).env("GIT_NO_REPLACE_OBJECTS", "1").env("GIT_NO_LAZY_FETCH", "1");
        Ok(git.args(args).output()?)
    }

    fn git(&self, args: &[&str]) -> Result<Vec<u8>> {
        let said = self.run(args)?;
        if !said.status.success() {
            return Err(format!("git {}: {}", args[0], String::from_utf8_lossy(&said.stderr).trim()).into());
        }
        Ok(said.stdout)
    }

    fn commit(&self, name: &str) -> Result<String> {
        let name = format!("{name}^{{commit}}");
        let said = self.git(&["rev-parse", "--verify", "--quiet", "--end-of-options", &name]);
        let id = said.map_err(|_| format!("no commit {}", short(&name)))?;
        Ok(String::from_utf8(id)?.trim_end().into())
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

    fn tree(&self, id: &str) -> Result<Tree<'_>> {
        let listed = self.git(&["ls-tree", "-r", "-l", "-z", "--full-tree", id])?;
        let mut files = BTreeMap::new();
        for line in listed.split(|b| *b == 0).filter(|line| !line.is_empty()) {
            let Ok(line) = std::str::from_utf8(line) else { return refused("file", "a path that is no text") };
            let (about, path) = line.split_once('\t').ok_or("git ls-tree said something else")?;
            let [mode, _, id, size] = about.split_whitespace().collect::<Vec<_>>()[..] else {
                return Err("git ls-tree said something else".into());
            };
            let entry = Entry { mode: mode.into(), id: id.into(), size: size.parse().unwrap_or(0) };
            files.insert(path.to_string(), entry);
        }
        Ok(Tree { repo: self, files })
    }
}

impl Tree<'_> {
    fn bytes(&self, entry: &Entry) -> Result<Vec<u8>> {
        self.repo.git(&["cat-file", "blob", &entry.id])
    }

    /// The text of a plain file, if it is there.
    fn text(&self, path: &str, most: u64) -> Result<Option<String>> {
        let Some(entry) = self.files.get(path) else { return Ok(None) };
        if entry.mode != "100644" {
            return refused("file", format!("{} is no plain file", short(path)));
        }
        if entry.size > most {
            return refused("file", format!("{} has more than {most} bytes", short(path)));
        }
        let Ok(text) = String::from_utf8(self.bytes(entry)?) else {
            return refused("file", format!("{} is no text", short(path)));
        };
        Ok(Some(text))
    }

    fn run_text(&self, run: &str) -> Result<Option<String>> {
        self.text(&format!("{RUNS}{run}.run"), MOST_RUN)
    }

    fn pin(&self) -> Result<Option<Pin>> {
        let Some(text) = self.text(PIN, MOST_PIN)? else { return Ok(None) };
        match serde_json::from_str::<Pin>(&text) {
            Ok(pin) if pin.text()? == text => Ok(Some(pin)),
            _ => refused("pin", "the pin is not as `wtn-credit open` writes it"),
        }
    }

    fn changed_from<'a>(&'a self, base: &'a Tree) -> BTreeSet<&'a str> {
        let paths = self.files.keys().chain(base.files.keys());
        let same = |path: &&String| match (self.files.get(*path), base.files.get(*path)) {
            (Some(a), Some(b)) => a.id == b.id && a.mode == b.mode,
            _ => false,
        };
        paths.filter(|path| !same(path)).map(String::as_str).collect()
    }
}

/// What a season can't change any more. It counts as it is in the base, never as a request brings it.
#[derive(Deserialize, Serialize, PartialEq)]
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
    fn text(&self) -> Result<String> {
        Ok(serde_json::to_string(self)? + "\n")
    }

    fn payment(&self, wallet: &str, hash: &str) -> String {
        format!("pay {SPONSOR} {wallet} {} {KIND}{hash}", self.credit)
    }
}

/// `key TEAM KEY run-HASH ~SIGNATURE`: the first line of any signed document, with the hash of a run where a random
/// word is otherwise. So whoever wrote it has the key, and it fits no other run.
struct Claim {
    key: String,
    hash: String,
}

impl Claim {
    fn read(text: &str, run: &str, hash: &str) -> Result<Self> {
        let no = |because: &str| refused("claim", format!("{}: {because}", short(run)));
        let Some((_, team)) = case_and_team(run) else { return no("no run has this name") };
        let words: Vec<&str> = text.strip_suffix('\n').unwrap_or_default().split(' ').collect();
        let ["key", name, key, about, signature] = words[..] else { return no("not one signed line") };
        let is_signature = signature.strip_prefix('~').is_some_and(|hex| is_hex(hex, 64));
        if name != team || !is_hex(key, 32) || !is_signature {
            return no("not the key of the team of the run");
        }
        if about.strip_prefix(KIND) != Some(hash) {
            return refused("changed", format!("{}: the claim is for a run with another hash", short(run)));
        }
        if replayed(text, |_| ())?.is_err() {
            return no("the signature is wrong");
        }
        Ok(Self { key: key.into(), hash: hash.into() })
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

/// Whether the private half of one of these keys stands there in hex, as `lines` keeps it.
fn holds_private_key(data: &[u8], keys: &BTreeSet<&str>) -> bool {
    let words = data.split(|b| !b.is_ascii_hexdigit()).flat_map(|run| run.as_chunks::<64>().0);
    let is_private = |word: &[u8; 64]| {
        let digit = |b: u8| (b as char).to_digit(16).unwrap_or_default() as u8;
        let secret = std::array::from_fn(|at| digit(word[2 * at]) << 4 | digit(word[2 * at + 1]));
        keys.contains(lines::to_hex(SigningKey::from_bytes(&secret).verifying_key().as_bytes()).as_str())
    };
    !keys.is_empty() && words.collect::<BTreeSet<_>>().into_iter().any(is_private)
}

struct Season {
    pin: Pin,
    /// By run, CASE/NAME-N.
    claims: BTreeMap<String, Claim>,
    /// The hash of a run and the key that was credited, in the order of the ledger.
    credits: Vec<(String, String)>,
    text: String,
    left: u64,
    fees: u64,
    balances: BTreeMap<String, u64>,
}

impl Season {
    /// Everything about credits in a tree, or what is wrong with it. `ledger` stands for the one in the tree.
    fn read(tree: &Tree, pin: Pin, ledger: Option<String>) -> Result<Self> {
        let claims = Self::claims(tree, &pin)?;
        let text = match ledger {
            Some(text) => text,
            None => tree.text(LEDGER, MOST_LEDGER)?.map_or_else(|| refused("rewritten", "the ledger is gone"), Ok)?,
        };
        let credits = Self::credits(&text, &pin)?;
        let totals = replayed(&text, |ledger| {
            let has = |who: &str| ledger.purse(&Place::Person(who.into())).sum();
            let balances = credits.iter().map(|(_, wallet)| (wallet.clone(), has(wallet))).collect();
            (has(SPONSOR), ledger.fees.sum(), balances)
        });
        let (left, fees, balances) = match totals? {
            Ok(totals) => totals,
            Err(error) => return refused("signature", short(&error)),
        };
        let mut paid = BTreeSet::new();
        for (hash, wallet) in &credits {
            if !paid.insert(hash) {
                return refused("copy", format!("{hash} is credited twice"));
            }
            if !claims.values().any(|claim| (&claim.hash, &claim.key) == (hash, wallet)) {
                return refused("changed", format!("no run with the hash {hash} and a claim of {wallet} is here"));
            }
        }
        Ok(Self { pin, claims, credits, text, left, fees, balances })
    }

    /// The entries after the first two lines, each byte for byte as `credit` writes it.
    fn credits(text: &str, pin: &Pin) -> Result<Vec<(String, String)>> {
        if text.len() as u64 > MOST_LEDGER || !text.ends_with('\n') {
            return refused("rewritten", "the ledger is cut off or has more than 4 MiB");
        }
        let start = text.match_indices('\n').nth(1).map_or(text.len(), |(at, _)| at + 1);
        let (first, rest) = text.split_at(start);
        let said: Vec<&str> = first.lines().filter_map(|line| Some(line.rsplit_once(" ~")?.0)).collect();
        let is_first = matches!(said[..], [key, deposit] if key.starts_with(&format!("key {SPONSOR} {} ", pin.sponsor))
            && deposit == format!("deposit {SPONSOR} {} {}", pin.budget, pin.season));
        if !is_first || deals::hash(first.as_bytes()) != pin.first {
            return refused("pin", "the first two lines of the ledger are not the pinned ones");
        }
        let mut credits = vec![];
        for (at, line) in rest.split_terminator('\n').enumerate() {
            let entry = line.rsplit_once(" ~").and_then(|(said, signature)| {
                let ["pay", SPONSOR, wallet, _, name] = said.split(' ').collect::<Vec<_>>()[..] else { return None };
                let hash = name.strip_prefix(KIND)?;
                let is_entry = is_hex(wallet, 32) && is_hex(hash, 32) && is_hex(signature, 64);
                (is_entry && said == pin.payment(wallet, hash)).then(|| (hash.to_string(), wallet.to_string()))
            });
            let Some(entry) = entry else {
                return refused("entry", format!("line {} is no credit of this season: {}", at + 3, short(line)));
            };
            credits.push(entry);
        }
        if (credits.len() as u64).checked_mul(pin.credit).is_none_or(|sum| sum > pin.budget) {
            return refused("budget", format!("{} credits of {} are over {}", credits.len(), pin.credit, pin.budget));
        }
        Ok(credits)
    }

    fn claims(tree: &Tree, pin: &Pin) -> Result<BTreeMap<String, Claim>> {
        let (mut claims, mut teams, mut seen) = (BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
        for path in tree.files.keys().filter(|path| is_ours(path) && ![PIN, LEDGER].contains(&path.as_str())) {
            let run = path.strip_prefix(CLAIMS).and_then(|path| path.strip_suffix(".key"));
            let Some((run, (case, team))) = run.and_then(|run| Some((run, case_and_team(run)?))) else {
                return refused("file", format!("{} does not belong here", short(path)));
            };
            let Some(text) = tree.run_text(run)? else {
                return refused("changed", format!("{run} has a claim and no run"));
            };
            let claim = tree.text(path, MOST_CLAIM)?.unwrap_or_default();
            let claim = Claim::read(&claim, run, &deals::hash(text.as_bytes()))?;
            if claim.key == pin.sponsor {
                return refused("own", format!("{run} is claimed by the sponsor"));
            }
            if !deeds(&text).is_some_and(|deeds| seen.insert(deeds)) {
                return refused("copy", format!("{run} did nothing, or the same as another run with a claim"));
            }
            if !teams.insert((case.to_string(), team.to_string())) || !teams.insert((case.into(), claim.key.clone())) {
                return refused("team", format!("{run} is the second claim of its team or key for {case}"));
            }
            claims.insert(run.to_string(), claim);
        }
        Ok(claims)
    }

    /// As long for a thousand credits as for one.
    fn summary(&self) -> Value {
        json!({"season":self.pin.season,"sponsor":self.pin.sponsor,"credits_are":MEANING,"issued":self.pin.budget,
            "left":self.left,"credit":self.pin.credit,"ledger":deals::hash(self.text.as_bytes())})
    }

    fn told(&self) -> Result<Value> {
        let run = |hash: &String| self.claims.iter().find(|(_, claim)| claim.hash == *hash).map(|(run, _)| run);
        let rows = self.credits.iter().map(|(hash, wallet)| json!([run(hash), hash, wallet]));
        let waiting = |claim: &Claim| !self.credits.iter().any(|(hash, _)| *hash == claim.hash);
        let waiting: Vec<_> = self.claims.iter().filter(|(_, claim)| waiting(claim)).map(|(run, _)| run).collect();
        let mut said = self.summary();
        said["fees"] = self.fees.into();
        said["balances"] = json!(self.balances);
        said["columns"] = json!(["run", "sha256", "wallet"]);
        said["credits"] = rows.collect();
        said["next"] = match waiting.first() {
            Some(run) if self.left >= self.pin.credit => {
                json!(["where the key of the sponsor is", again(&["credit", run])?])
            }
            Some(_) => "nothing: the season has no more credits".into(),
            None => "nothing waits for a credit".into(),
        };
        said["waiting"] = json!(waiting);
        Ok(said)
    }
}

/// Also under a name that some file systems don't tell from ours.
fn is_ours(path: &str) -> bool {
    let path = path.to_lowercase();
    path == "credits" || path.starts_with("credits/")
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

fn check(base: &str, commit: &str, sponsor: Option<&str>) -> Result<Value> {
    let repo = Repo::here()?;
    let (base, commit) = (repo.commit(base)?, repo.commit(commit)?);
    let (old, new) = (repo.tree(&base)?, repo.tree(&repo.merged(&base, &commit)?)?);
    let changed = new.changed_from(&old);
    let ours: BTreeSet<&str> = changed.iter().copied().filter(|path| is_ours(path)).collect();
    let (pinned, pin) = (old.pin()?, new.pin()?);
    if let (Some(sponsor), Some(pin)) = (sponsor, &pin)
        && pin.sponsor != sponsor
    {
        return refused("pin", "another key is pinned than the one that was named");
    }
    let next = "credits do not speak against a merge; check again if the base moves before it";
    let mut said = json!({"ok":true,"base":base,"commit":commit,"next":next});
    let Some(pinned) = pinned else {
        let Some(pin) = pin else {
            if ours.is_empty() {
                said["changes"] = "no credits".into();
                return Ok(said);
            }
            return no_season();
        };
        let season = Season::read(&new, pin, None)?;
        if ours != BTreeSet::from([PIN, LEDGER]) || !season.credits.is_empty() {
            return refused("bundle", "a season opens with a pin and the first two lines, and nothing else");
        }
        if sponsor.is_none() {
            return refused("opening", format!("it opens a season with the sponsor key {}", season.pin.sponsor));
        }
        said["changes"] = "opens the season".into();
        said["season"] = season.summary();
        return Ok(said);
    };
    if pin.as_ref() != Some(&pinned) {
        return refused("pin", "it changes the sponsor key, the budget, the credit or the first lines of the season");
    }
    let before = old.text(LEDGER, MOST_LEDGER)?.ok_or("the base has a pin and no ledger")?;
    let after = new.text(LEDGER, MOST_LEDGER)?.unwrap_or_default();
    if !after.starts_with(&before) {
        return refused("rewritten", "the ledger of the base is not the beginning of the new one");
    }
    let claimed: Vec<&str> = ours.iter().filter_map(|path| path.strip_prefix(CLAIMS)?.strip_suffix(".key")).collect();
    let run = match claimed[..] {
        _ if ours.is_empty() => None,
        [] if changed == BTreeSet::from([LEDGER]) => None,
        [run] => {
            let (claim, file) = (format!("{CLAIMS}{run}.key"), format!("{RUNS}{run}.run"));
            if old.files.contains_key(&file) && !old.files.contains_key(&claim) {
                return refused("late", format!("{} was handed in before without a claim", short(run)));
            }
            let is_new = !old.files.contains_key(&claim) && new.files.contains_key(&claim);
            if !is_new || changed != BTreeSet::from([claim.as_str(), file.as_str()]) {
                return refused("bundle", "it changes a claim that is there, or more than one run with its claim");
            }
            Some(run)
        }
        _ => return refused("bundle", "it changes more about credits than one claim, or the ledger with other files"),
    };
    let season = Season::read(&new, pinned, Some(after))?;
    let keys = season.claims.values().map(|claim| claim.key.as_str()).chain([season.pin.sponsor.as_str()]).collect();
    for path in &changed {
        if let Some(entry) = new.files.get(*path).filter(|entry| entry.mode != "160000" && entry.size <= MOST_RUN)
            && holds_private_key(&new.bytes(entry)?, &keys)
        {
            return refused("private_key", format!("{} has the private half of a key of this season", short(path)));
        }
    }
    said["changes"] = if ours.is_empty() { "no credits" } else { "the ledger" }.into();
    if let Some(run) = run {
        let text = new.run_text(run)?.unwrap_or_default();
        judge(run, &text)?;
        let mine = deeds(&text);
        for path in old.files.keys() {
            let other = path.strip_prefix(RUNS).and_then(|path| path.strip_suffix(".run"));
            if let Some(other) = other.filter(|other| case_and_team(other).is_some())
                && old.run_text(other)?.and_then(|text| deeds(&text)) == mine
            {
                return refused("copy", format!("{run} did the same as {other}"));
            }
        }
        said["changes"] = "one claim".into();
        said["claim"] = json!({"run":run,"sha256":season.claims[run].hash,"wallet":season.claims[run].key});
        said["next"] = json!(["merge it, then where the key of the sponsor is", again(&["credit", run])?]);
    }
    said["season"] = season.summary();
    Ok(said)
}

fn replay(commit: &str, sponsor: Option<&str>) -> Result<Value> {
    let repo = Repo::here()?;
    let commit = repo.commit(commit)?;
    let tree = repo.tree(&commit)?;
    let Some(pin) = tree.pin()? else {
        if tree.files.keys().any(|path| is_ours(path)) {
            return refused("pin", "there are files of credits and no pin");
        }
        return Ok(json!({"ok":true,"commit":commit,"open":false,"next":"nothing to do: no season is open"}));
    };
    if sponsor.is_some_and(|sponsor| sponsor != pin.sponsor) {
        return refused("pin", "another key is pinned than the one that was named");
    }
    let mut said = Season::read(&tree, pin, None)?.told()?;
    (said["ok"], said["commit"]) = (true.into(), commit.into());
    Ok(said)
}

/// Where private keys are, as in every program that signs with `lines`, but never in the repository.
fn keys(repo: &Repo) -> Result<PathBuf> {
    let folder = match std::env::var_os("LINES_KEYS") {
        Some(folder) => std::path::absolute(folder)?,
        None => PathBuf::from(std::env::var_os("HOME").ok_or("no HOME")?).join(".config/lines"),
    };
    DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let folder = folder.canonicalize()?;
    // A folder of another repository is as bad.
    if folder.starts_with(repo.0.canonicalize()?) || folder.ancestors().any(|above| above.join(".git").exists()) {
        return refused("keys_folder", "the folder of the private keys lies in a repository");
    }
    Ok(folder)
}

/// A file of this clone that is no link.
fn plain(file: &Path, most: u64) -> Result<String> {
    let is_plain = fs::symlink_metadata(file).is_ok_and(|about| about.is_file() && about.len() <= most);
    match is_plain.then(|| fs::read(file)).transpose()?.map(String::from_utf8) {
        Some(Ok(text)) => Ok(text),
        _ => refused("file", format!("{} is no plain text of at most {most} bytes", file.display())),
    }
}

fn claim(file: &str) -> Result<Value> {
    let repo = Repo::here()?;
    let pin = repo.tree(&repo.commit("HEAD")?)?.pin()?.map_or_else(no_season, Ok)?;
    let text = plain(Path::new(file), MOST_RUN)?;
    let file = Path::new(file).canonicalize()?;
    let run = file.strip_prefix(repo.0.canonicalize()?.join(RUNS)).ok().and_then(Path::to_str);
    let Some(run) = run.and_then(|run| run.strip_suffix(".run")).filter(|run| case_and_team(run).is_some()) else {
        return refused("claim", "the run is not at trials/outside/CASE/NAME-N.run: `wtn-trial accept` puts it there");
    };
    let (_, team) = case_and_team(run).ok_or("no team")?;
    judge(run, &text)?;
    let keys = keys(&repo)?;
    let scratch = Scratch::new()?;
    let made = store(&scratch.0.join("key"), &keys)?.key(team)?.0;
    let key = made.split(' ').nth(2).ok_or("no key")?;
    if holds_private_key(text.as_bytes(), &BTreeSet::from([key, pin.sponsor.as_str()])) {
        return refused("private_key", "the run has the private half of the key");
    }
    let hash = deals::hash(text.as_bytes());
    let signed = scratch.0.join("claim");
    store(&signed, &keys)?.add(&format!("key {team} {key} {KIND}{hash}"))?;
    let signed = fs::read_to_string(signed)?;
    let claim = format!("{CLAIMS}{run}.key");
    let place = repo.0.join(&claim);
    // The same key signs the same text in the same way, so a second time changes nothing.
    if !place.exists() {
        fs::create_dir_all(place.parent().ok_or("no folder")?)?;
        File::create_new(&place)?.write_all(signed.as_bytes())?;
    } else if plain(&place, MOST_CLAIM)? != signed {
        return refused("claim", format!("{claim} is there already, for another key or another run"));
    }
    let (add, message) = (format!("{RUNS}{run}.run"), format!("Outside run {run} with its claim"));
    Ok(json!({"claim":claim,"wallet":key,"sha256":hash,"credits_are":MEANING,
        "private_key":"stays in the folder of your keys: show it to nobody; who has it has the credits",
        "next":[["git","add",add,claim],["git","commit","-m",message],again(&["check", "origin/main"])?,
            "then a pull request with this one commit"]}))
}

fn credit(run: &str) -> Result<Value> {
    let repo = Repo::here()?;
    let tree = repo.tree(&repo.commit("HEAD")?)?;
    let pin = tree.pin()?.map_or_else(no_season, Ok)?;
    let file = repo.0.join(LEDGER);
    let mut text = plain(&file, MOST_LEDGER)?;
    // A write that was cut off left no whole line. The store takes the rest of it out.
    text.truncate(text.rfind('\n').map_or(0, |at| at + 1));
    if !text.starts_with(&tree.text(LEDGER, MOST_LEDGER)?.unwrap_or_default()) {
        return refused("rewritten", "the ledger here does not go on from the one that is committed");
    }
    let season = Season::read(&tree, pin, Some(text))?;
    let Some(claim) = season.claims.get(run) else {
        return refused("unclaimed", format!("HEAD has no claim for {}", short(run)));
    };
    let is_done = season.credits.iter().any(|(hash, _)| *hash == claim.hash);
    if !is_done {
        if season.left < season.pin.credit {
            return refused("budget", format!("{} are left and a credit is {}", season.left, season.pin.credit));
        }
        judge(run, &tree.run_text(run)?.unwrap_or_default())?;
        let entry = season.pin.payment(&claim.key, &claim.hash);
        let keys = keys(&repo)?;
        if !keys.join(SPONSOR).is_file() {
            return refused("no_key", "the private key of the sponsor is not here");
        }
        // It is written only after the very lines that were judged above, so two at once can't both go on from them.
        store(&file, &keys)?.with_sync().add_at(&entry, &deals::hash(season.text.as_bytes()))?;
    }
    Ok(json!({"credited":run,"already":is_done,"sha256":claim.hash,"wallet":claim.key,"credits_are":MEANING,
        "points":season.pin.credit - deals::fee(season.pin.credit),"fee":deals::fee(season.pin.credit),
        "left":season.left - if is_done { 0 } else { season.pin.credit },
        "next":[["git","add",LEDGER],["git","commit","-m",format!("Credit {run}")],
            again(&["check", "origin/main"])?]}))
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
    let keys = keys(&repo)?;
    let scratch = Scratch::new()?;
    let ledger = scratch.0.join("ledger");
    let mut signed = store(&ledger, &keys)?;
    let made = signed.key(SPONSOR)?.0;
    let sponsor = made.split(' ').nth(2).ok_or("no key")?.to_string();
    signed.add(&format!("deposit {SPONSOR} {budget} {season}"))?;
    let text = fs::read_to_string(&ledger)?;
    let pin = Pin { season: season.into(), sponsor, budget, credit, first: deals::hash(text.as_bytes()) };
    fs::create_dir(repo.0.join("credits"))?;
    File::create_new(repo.0.join(LEDGER))?.write_all(text.as_bytes())?;
    File::create_new(repo.0.join(PIN))?.write_all(pin.text()?.as_bytes())?;
    Ok(json!({"opened":season,"sponsor":pin.sponsor,"issued":budget,"credit":credit,"credits_are":MEANING,
        "next":[["git","add",PIN,LEDGER],"commit it, with the sponsor key as last word of `check` in check.yml",
            again(&["check", "origin/main", "HEAD", &pin.sponsor])?]}))
}

fn run() -> Result<Value> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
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
        _ => Err(format!("{USAGE}{MEANING}").into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(said) => println!("{said}"),
        Err(error) if error.is::<Refused>() => {
            println!("{error}");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
