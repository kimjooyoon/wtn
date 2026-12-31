// #65: a season of credits with throwaway keys in a repository of its own. What others bring is made as objects of git,
// as a pull request brings it, so that it can be anything that git takes.
use super::outside::{act, answers, code, packed};
use super::*;
use std::sync::OnceLock;

const PIN: &str = "credits/pin.json";
const LEDGER: &str = "credits/ledger.deals";
const PLAIN: &str = "100644";

#[path = "../archive/artifact.rs"]
mod archive;

fn hash(text: &str) -> String {
    deals::hash(text.as_bytes())
}

/// Runs as `wtn-trial pack` writes them, made once: CASE/NAME-N and the text. The last did the same as the first.
fn runs() -> &'static [(String, String)] {
    static RUNS: OnceLock<Vec<(String, String)>> = OnceLock::new();
    RUNS.get_or_init(|| {
        let trials = Trials::new("credit-runs");
        let made = [("resale", "acme-1"), ("reorder", "acme-1"), ("format-0", "beta-1"), ("resale", "copy-1")];
        let made = made.map(|(case, name)| {
            let (run, _) = act(&trials, case, name);
            (run.replace("/outside/", "/"), fs::read_to_string(packed(&trials, &run, &answers())).unwrap())
        });
        made.into()
    })
}

struct Season(PathBuf);

impl Drop for Season {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Change<'a> = (&'a str, String, Option<Vec<u8>>);

/// A plain file with this text.
fn put(path: impl Into<String>, text: impl AsRef<[u8]>) -> Change<'static> {
    (PLAIN, path.into(), Some(text.as_ref().into()))
}

impl Season {
    fn closed(name: &str) -> Self {
        // Keys are refused in a repository, and `cargo formal ship` has its scratch folder in this one.
        let scratch = std::env::temp_dir();
        let is_inside = scratch.ancestors().any(|above| above.join(".git").exists());
        let place = if is_inside { "/tmp".into() } else { scratch };
        let season = Self(place.join(format!("wtn-credit-test-{name}-{}.noindex", std::process::id())));
        fs::create_dir_all(season.0.join("repo")).unwrap();
        season.git(&["init", "-q", "-b", "main"], b"");
        fs::write(season.0.join("repo/README.md"), "a market\n").unwrap();
        season.commit();
        season
    }

    fn open(name: &str, budget: u64) -> Self {
        let season = Self::closed(name);
        season.ok("sponsor", &["open", "season-1", &budget.to_string(), "100"]);
        season.commit();
        season
    }

    fn git(&self, args: &[&str], input: &[u8]) -> String {
        let mut git = Command::new("git");
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("GIT_")) {
            git.env_remove(name);
        }
        git.arg("-C").arg(self.0.join("repo"));
        git.args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"]);
        let mut child = git.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let said = child.wait_with_output().unwrap();
        assert!(said.status.success(), "{args:?}");
        String::from_utf8(said.stdout).unwrap().trim().into()
    }

    /// All that lies in the clone, on main.
    fn commit(&self) {
        self.git(&["add", "-A"], b"");
        self.git(&["commit", "-q", "-m", "x"], b"");
    }

    fn command(&self, who: &str, args: &[&str]) -> Command {
        let mut command = Command::new(archive::artifact("archive_credit"));
        command.args(args).current_dir(self.0.join("repo")).env("LINES_KEYS", self.keys(who));
        command.env("LINES_CACHE", self.0.join("cache"));
        command
    }

    fn keys(&self, who: &str) -> PathBuf {
        self.0.join("keys").join(who)
    }

    fn run(&self, who: &str, args: &[&str]) -> Output {
        self.command(who, args).output().unwrap()
    }

    fn ok(&self, who: &str, args: &[&str]) -> Value {
        let said = self.run(who, args);
        let (out, err) = (String::from_utf8(said.stdout).unwrap(), String::from_utf8(said.stderr).unwrap());
        assert!(said.status.success(), "{args:?} {out} {err}");
        serde_json::from_str(&out).unwrap()
    }

    /// A commit on main that changes these files, as a pull request would: nothing of it is checked out.
    fn request(&self, changes: &[Change]) -> String {
        self.git(&["read-tree", "main"], b"");
        let line = |(mode, path, data): &Change| match (*mode, data) {
            (_, None) => format!("0 {}\t{path}\0", "0".repeat(40)),
            ("160000", _) => format!("{mode} {}\t{path}\0", self.git(&["rev-parse", "main"], b"")),
            (_, Some(data)) => format!("{mode} {}\t{path}\0", self.git(&["hash-object", "-w", "--stdin"], data)),
        };
        let lines: String = changes.iter().map(line).collect();
        self.git(&["update-index", "-z", "--index-info"], lines.as_bytes());
        let tree = self.git(&["write-tree"], b"");
        self.git(&["read-tree", "main"], b"");
        self.git(&["commit-tree", &tree, "-p", "main", "-m", "request"], b"")
    }

    /// Why the merging side refuses such a request.
    fn refuses(&self, changes: &[Change]) -> String {
        code(&self.run("nobody", &["check", "main", &self.request(changes)]))
    }

    fn merge(&self, commit: &str) {
        self.git(&["reset", "-q", "--hard"], b"");
        self.git(&["merge", "-q", "--no-edit", commit], b"");
    }

    fn file(&self, path: &str) -> String {
        fs::read_to_string(self.0.join("repo").join(path)).unwrap()
    }

    fn sponsor(&self) -> String {
        serde_json::from_str::<Value>(&self.file(PIN)).unwrap()["sponsor"].as_str().unwrap().into()
    }

    /// What a contributor brings: the run, its claim, and the marks of the key and of the deeds. The program writes them
    /// in the clone, which is then as before.
    fn claim(&self, who: &str, (run, text): &(String, String)) -> [Change<'static>; 4] {
        let file = file_of(run);
        let place = self.0.join("repo").join(&file);
        fs::create_dir_all(place.parent().unwrap()).unwrap();
        fs::write(&place, text).unwrap();
        let said = self.ok(who, &["claim", &file]);
        let written: [String; 3] = serde_json::from_value(said["files"].clone()).unwrap();
        let (case, subject) = run.split_once('/').unwrap();
        let team = subject.rsplit_once('-').unwrap().0;
        let (key, deeds) = (said["wallet"].as_str().unwrap(), said["deeds"].as_str().unwrap());
        assert_eq!(written[0], format!("credits/claims/{case}/{team}.key"));
        assert_eq!(written[1..], [format!("credits/keys/{key}/{case}"), format!("credits/deeds/{deeds}")]);
        let [claim, of_key, of_deeds] = written.map(|path| put(path.clone(), self.file(&path)));
        let changes = [put(file, text), claim, of_key, of_deeds];
        self.git(&["reset", "-q", "--hard"], b"");
        self.git(&["clean", "-fdq"], b"");
        changes
    }

    /// Handed in, checked and merged.
    fn handed_in(&self, who: &str, run: &(String, String)) {
        let request = self.request(&self.claim(who, run));
        assert_eq!(self.ok("nobody", &["check", "main", &request])["claim"]["run"], run.0);
        self.merge(&request);
    }

    /// The ledger with one more line, signed with a key that lies in the folder of WHO.
    fn signed(&self, who: &str, ledger: &str, line: &str) -> String {
        let file = self.0.join("forged");
        fs::write(&file, ledger).unwrap();
        let mut store = lines::Store::<deals::Ledger>::with_fixture_keys(file.to_str().unwrap(), self.keys(who));
        store.add(line).unwrap();
        fs::read_to_string(file).unwrap()
    }
}

/// The wallet of a claim.
fn wallet(claim: &Change) -> String {
    String::from_utf8(claim.2.clone().unwrap()).unwrap().split(' ').nth(2).unwrap().into()
}

fn file_of(run: &str) -> String {
    format!("trials/outside/{run}.run")
}

/// What the run of a claim did, as the path of its mark tells it.
fn deeds(claim: &[Change]) -> String {
    claim[3].1.strip_prefix("credits/deeds/").unwrap().into()
}

/// The same request with another text in one of its files.
fn with(claim: &[Change<'static>], at: usize, text: impl AsRef<[u8]>) -> Vec<Change<'static>> {
    let mut changed = claim.to_vec();
    changed[at] = put(claim[at].1.clone(), text);
    changed
}

fn pay(wallet: &str, points: &str, deeds: &str) -> String {
    format!("pay sponsor {wallet} {points} deeds-{deeds}")
}

#[test]
fn a_run_is_handed_in_credited_and_replayed_with_nothing_but_the_repository() {
    let season = Season::closed("whole");
    assert_eq!(season.ok("nobody", &["replay"])["open"], false);
    assert_eq!(season.ok("nobody", &["check", "main"])["changes"], "no credits");
    let opened = season.ok("sponsor", &["open", "season-1", "200", "100"]);
    let sponsor = opened["sponsor"].as_str().unwrap();
    season.commit();
    // Who merges names the key; the request alone is no reason to trust it.
    assert_eq!(code(&season.run("nobody", &["check", "main^", "main"])), "opening");
    assert_eq!(code(&season.run("nobody", &["check", "main^", "main", &"0".repeat(64)])), "pin");
    assert_eq!(season.ok("nobody", &["check", "main^", "main", sponsor])["changes"], "opens the season");

    let run = &runs()[0];
    let claim = season.claim("ann", run);
    let ann = wallet(&claim[1]);
    let request = season.request(&claim);
    let said = season.ok("nobody", &["check", "main", &request, sponsor]);
    assert_eq!(said["claim"], json!({"run":run.0,"sha256":hash(&run.1),"wallet":ann}));
    assert_eq!(code(&season.run("sponsor", &["credit", &run.0])), "unclaimed");
    season.merge(&request);
    assert_eq!(season.ok("nobody", &["replay"])["waiting"], json!([run.0]));
    assert_eq!(code(&season.run("ann", &["credit", &run.0])), "no_key");
    let said = season.ok("sponsor", &["credit", &run.0]);
    assert_eq!(
        fields(&said, &["already", "points", "fee", "left", "wallet"]),
        fields(
            &json!({"already":false,"points":95,"fee":5,"left":100,"wallet":ann}),
            &["already", "points", "fee", "left", "wallet"]
        )
    );
    season.commit();
    assert_eq!(season.ok("nobody", &["check", "main^"])["changes"], "the ledger");

    // Anybody, with nothing but a clone.
    let said = season.ok("nobody", &["replay", "HEAD", sponsor]);
    let names = ["issued", "left", "fees", "balances", "credits", "waiting", "sponsor"];
    let all = json!([200, 100, 5, {ann.clone():95}, [[run.0, hash(&run.1), deeds(&claim), ann]], [], sponsor]);
    assert_eq!(json!(fields(&said, &names)), all);
    for word in ["no sale", "no cash value", "no redemption", "no listing", "no transfer to or from an outside chain"] {
        assert!(said["credits_are"].as_str().unwrap().contains(word) && opened["credits_are"] == said["credits_are"]);
    }
    assert_eq!(code(&season.run("nobody", &["replay", "HEAD", &ann])), "pin");

    // The budget is for two.
    season.handed_in("ann", &runs()[1]);
    season.ok("sponsor", &["credit", &runs()[1].0]);
    season.commit();
    season.handed_in("bob", &runs()[2]);
    assert_eq!(code(&season.run("sponsor", &["credit", &runs()[2].0])), "budget");
    let said = season.ok("nobody", &["replay"]);
    assert_eq!(json!(fields(&said, &["left", "fees", "waiting"])), json!([0, 10, [runs()[2].0]]));
    assert_eq!(said["balances"][&ann], 190);
}

#[test]
fn a_forged_or_replayed_signature_is_refused() {
    let season = Season::open("forged", 1000);
    let (first, second) = (&runs()[0], &runs()[1]);
    season.handed_in("ann", first);
    let claimed = season.claim("ann", second);
    season.merge(&season.request(&claimed));
    let before = season.file(LEDGER);
    season.ok("sponsor", &["credit", &first.0]);
    let after = season.file(LEDGER);
    season.commit();
    let ann = wallet(&claimed[1]);
    let (line, signature) = after.strip_prefix(&before).unwrap().trim_end().rsplit_once(" ~").unwrap();
    let ledger = |more: &str| season.refuses(&[put(LEDGER, format!("{after}{more}\n"))]);
    let other = pay(&ann, "100", &deeds(&claimed));
    // The signature of the first credit, one of zeros, the first line again, and one of another key.
    assert_eq!(ledger(&format!("{other} ~{signature}")), "signature");
    assert_eq!(ledger(&format!("{other} ~{}", "0".repeat(128))), "signature");
    assert_eq!(ledger(&format!("{line} ~{signature}")), "copy");
    assert_eq!(ledger(&other), "entry");
    let key =
        lines::Store::<deals::Ledger>::with_fixture_keys(season.0.join("own").to_str().unwrap(), season.keys("eve"))
            .key("sponsor")
            .unwrap();
    let own = season.signed("eve", "", &key.0);
    let theirs = season.signed("eve", &own, "deposit sponsor 1000 season-1");
    let theirs = season.signed("eve", &theirs, &other);
    assert_eq!(ledger(theirs.lines().last().unwrap()), "signature");

    // A claim with the key of another, with the signature of another claim, and one that was for another run.
    let claim = season.claim("bob", &runs()[2]);
    let text = String::from_utf8(claim[1].2.clone().unwrap()).unwrap();
    let says = |text: String| season.refuses(&with(&claim, 1, text));
    assert_eq!(says(text.replace(&wallet(&claim[1]), &ann)), "claim");
    assert_eq!(says(text.replace(&text[text.len() - 129..], &format!("{signature}\n"))), "claim");
    assert_eq!(says(text.replace(&hash(&runs()[2].1), &hash(&first.1))), "claim");
    let words = text.rsplit_once(" ~").unwrap().0.replace(&hash(&runs()[2].1), &hash(&first.1));
    assert_eq!(says(season.signed("bob", "", &words)), "changed");
    assert_eq!(says(text.to_uppercase()), "claim");
    assert_eq!(says(format!("{text}{text}")), "claim");
    // Marks of another run, of another key, and none.
    assert_eq!(season.refuses(&with(&claim, 3, &first.0)), "claim");
    assert_eq!(season.refuses(&with(&claim, 2, "acme\n")), "claim");
    assert_eq!(season.refuses(&claim[..3]), "bundle");
    let mut another = claim.clone();
    another[3].1 = format!("credits/deeds/{}", hash("x"));
    assert_eq!(season.refuses(&another), "bundle");
    assert!(season.run("nobody", &["check", "main", &season.request(&claim)]).status.success());
}

#[test]
fn a_ledger_that_is_rewritten_or_cut_is_refused() {
    let season = Season::open("rewritten", 1000);
    for run in &runs()[..2] {
        season.handed_in("ann", run);
        season.ok("sponsor", &["credit", &run.0]);
        season.commit();
    }
    let text = season.file(LEDGER);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let cut = [lines[..3].concat(), lines[..2].concat(), text[..text.len() - 1].into(), String::new()];
    let swapped = [lines[0], lines[1], lines[3], lines[2]].concat();
    // Also where the sponsor itself signs another history.
    let credits = season.ok("nobody", &["replay"])["credits"].take();
    let (ann, second) = (credits[0][3].as_str().unwrap(), credits[1][2].as_str().unwrap());
    let other = season.signed("sponsor", &lines[..2].concat(), &pay(ann, "100", second));
    for wrong in cut.into_iter().chain([swapped, other, text.replacen("100", "900", 1)]) {
        assert_eq!(season.refuses(&[put(LEDGER, &wrong)]), "rewritten", "{wrong}");
    }
    assert_eq!(season.refuses(&[(PLAIN, LEDGER.into(), None)]), "rewritten");
    // What a credit is for has to stay as well, though such a request says nothing of credits.
    let (run, said) = &runs()[0];
    assert_eq!(season.refuses(&[put(file_of(run), format!("{said}\n"))]), "changed");
    assert_eq!(season.refuses(&[(PLAIN, file_of(run), None)]), "changed");
    for path in ["claims/resale/acme.key", &format!("keys/{ann}/resale"), &format!("deeds/{second}")] {
        let path = format!("credits/{path}");
        assert!(season.0.join("repo").join(&path).is_file());
        assert_eq!(season.refuses(&[(PLAIN, path.clone(), None)]), "bundle");
        assert_eq!(season.refuses(&[put(path, "x\n")]), "bundle");
    }
    // The sponsor goes on from no other ledger than the committed one.
    fs::write(season.0.join("repo").join(LEDGER), lines[..3].concat()).unwrap();
    assert_eq!(code(&season.run("sponsor", &["credit", run])), "rewritten");
}

#[test]
fn an_entry_that_the_sponsor_did_not_write_as_a_credit_is_refused() {
    let season = Season::open("entries", 1000);
    let claim = season.claim("ann", &runs()[0]);
    season.merge(&season.request(&claim));
    let text = season.file(LEDGER);
    let (ann, done) = (wallet(&claim[1]), deeds(&claim));
    let entry = |line: &str| season.refuses(&[put(LEDGER, format!("{text}{line}\n"))]);
    let signature = "0".repeat(128);
    for line in ["grant ann 100", "deposit sponsor 100 more", "withdraw sponsor 100", "day", "season", "# a note", ""] {
        assert_eq!(entry(line), "entry", "{line}");
        assert_eq!(entry(&format!("{line} ~{signature}")), "entry", "{line}");
    }
    // Nothing else counts even with the signature of the sponsor.
    let good = pay(&ann, "100", &done);
    for line in [
        "deposit sponsor 100 more".to_string(),
        "withdraw sponsor 100".into(),
        format!("key eve {ann} 0011223344556677"),
        pay(&ann, "99", &done),
        pay("ann", "100", &done),
        good.replace("deeds-", "review-"),
        good.replace(" 100 ", "  100 "),
        good.replace(" 100 ", " +100 "),
        format!("pay sponsor {ann} 100"),
    ] {
        let signed = season.signed("sponsor", &text, &line);
        assert_eq!(season.refuses(&[put(LEDGER, signed)]), "entry", "{line}");
    }
    // A contribution that nobody handed in, and the right one for another wallet.
    let unknown = season.signed("sponsor", &text, &pay(&ann, "100", &hash("nothing")));
    assert_eq!(season.refuses(&[put(LEDGER, unknown)]), "changed");
    let another = season.signed("sponsor", &text, &pay(&"ab".repeat(32), "100", &done));
    assert_eq!(season.refuses(&[put(LEDGER, another)]), "changed");
    let right = season.signed("sponsor", &text, &good);
    // A credit comes alone.
    assert_eq!(season.refuses(&[put(LEDGER, &right), put("src/more.rs", "")]), "bundle");
    assert!(season.run("nobody", &["check", "main", &season.request(&[put(LEDGER, right)])]).status.success());
}

#[test]
fn names_that_are_paths_or_look_like_others_are_refused() {
    let season = Season::open("names", 1000);
    let claim = season.claim("ann", &runs()[0]);
    let text = String::from_utf8(claim[1].2.clone().unwrap()).unwrap();
    let long = format!("resale/{}-1", "a".repeat(180));
    for name in [
        "resale/Acme-1",
        "resale/\u{430}cme-1",
        "resale/acme\u{200b}-1",
        "resale/acme-1\n",
        "resale/\u{1b}[2J-1",
        "resale/acme",
        "resale/-1",
        "resale/a/b-1",
        "acme-1",
        &long,
    ] {
        let run = put(format!("trials/outside/{name}.run"), &runs()[0].1);
        assert_eq!(season.refuses(&[run, put(format!("credits/claims/{name}.key"), &text)]), "file", "{name:?}");
    }
    // The name in the claim and its key.
    let words: Vec<&str> = text.trim_end().split(' ').collect();
    let key = words[2];
    for (old, new) in [
        ("acme", "\u{430}cme"),
        ("acme", "sponsor"),
        ("acme", "../acme"),
        ("acme", "acme\t"),
        (key, &key.to_uppercase()),
        (key, &key[..62]),
        (key, &"0".repeat(64)),
        (key, &"f".repeat(500)),
    ] {
        assert_eq!(season.refuses(&with(&claim, 1, text.replacen(old, new, 1))), "claim", "{new:?}");
    }
    // Marks that some file systems take for ours, beside the right run and claim.
    for (at, old, new) in [(1, "acme", "Acme"), (2, "resale", "Resale"), (3, "credits/deeds/", "credits/Deeds/")] {
        let mut wrong = claim.clone();
        wrong[at].1 = wrong[at].1.replace(old, new);
        assert_eq!(season.refuses(&wrong), "bundle", "{new}");
    }
    // Places that some file systems take for ours.
    for path in ["Credits/ledger.deals", "credits/LEDGER.deals", "credits/claims/x", "credits/more"] {
        assert_eq!(season.refuses(&[put(path, "")]), "bundle", "{path}");
    }
    for run in ["../../etc/x-1", "resale/../acme-1", "", "resale/acme-1\n"] {
        assert_eq!(code(&season.run("sponsor", &["credit", run])), "unclaimed", "{run}");
    }
    // No commit is taken for an option.
    assert!(!season.run("nobody", &["check", "--output=x", "main"]).status.success());
    assert!(!season.0.join("repo/x").exists());
}

#[test]
fn links_and_special_files_are_never_followed() {
    let season = Season::open("links", 1000);
    let [run, claim, of_key, of_deeds] = season.claim("ann", &runs()[0]);
    let link = |path: &str, to: &str| ("120000", path.to_string(), Some(to.as_bytes().to_vec()));
    let secret = season.keys("sponsor").join("sponsor");
    assert!(secret.is_file());
    assert_eq!(season.refuses(&[link(&run.1, "/dev/zero"), claim.clone()]), "file");
    assert_eq!(season.refuses(&[run.clone(), link(&claim.1, secret.to_str().unwrap())]), "file");
    assert_eq!(season.refuses(&[("100755", run.1.clone(), run.2.clone()), claim.clone()]), "file");
    assert_eq!(season.refuses(&[("160000", run.1.clone(), Some(vec![])), claim.clone()]), "file");
    let linked = [run.clone(), claim.clone(), of_key, link(&of_deeds.1, "resale/acme-1\n")];
    assert_eq!(season.refuses(&linked), "file");
    assert_eq!(season.refuses(&[link(LEDGER, "/dev/zero")]), "file");
    assert_eq!(season.refuses(&[link(PIN, "/dev/zero")]), "pin");
    // The whole folder.
    let gone = [PIN, LEDGER].map(|path| (PLAIN, path.to_string(), None));
    assert_eq!(season.refuses(&[&gone[..], &[link("credits", "/tmp")]].concat()), "pin");

    // On the machine of a contributor, and on that of the sponsor.
    let place = season.0.join("repo").join(&run.1);
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::write(season.0.join("elsewhere"), run.2.as_ref().unwrap()).unwrap();
    std::os::unix::fs::symlink(season.0.join("elsewhere"), &place).unwrap();
    assert_eq!(code(&season.run("ann", &["claim", &run.1])), "file");
    fs::remove_file(&place).unwrap();
    assert!(Command::new("mkfifo").arg(&place).status().unwrap().success());
    assert_eq!(code(&season.run("ann", &["claim", &run.1])), "file");
    fs::remove_file(&place).unwrap();
    let ledger = season.0.join("repo").join(LEDGER);
    fs::rename(&ledger, season.0.join("ledger")).unwrap();
    std::os::unix::fs::symlink(season.0.join("ledger"), &ledger).unwrap();
    assert_eq!(code(&season.run("sponsor", &["credit", &runs()[0].0])), "file");
}

#[test]
fn large_and_deeply_nested_files_are_refused() {
    let season = Season::open("large", 1000);
    let [run, claim, ..] = season.claim("ann", &runs()[0]);
    let deep = format!("{}{}", "[".repeat(200_000), "]".repeat(200_000));
    assert_eq!(season.refuses(&[run.clone(), put(claim.1.clone(), "k".repeat(1025))]), "file");
    assert_eq!(season.refuses(&[put(run.1.clone(), vec![b'x'; (8 << 20) + 1]), claim.clone()]), "file");
    let ledger = season.file(LEDGER);
    assert_eq!(season.refuses(&[put(LEDGER, ledger.clone() + &"x".repeat(4 << 20))]), "file");
    assert_eq!(season.refuses(&[put(LEDGER, ledger + &"[".repeat(1 << 20) + "\n")]), "entry");
    assert_eq!(season.refuses(&[put(PIN, &deep[..1000])]), "pin");
    // Also where no key could be looked for in it.
    assert_eq!(season.refuses(&[put("more.bin", vec![0; (8 << 20) + 1])]), "file");
    // The claim is right for this text, which nests deeper than any reader goes.
    let (head, rest) = runs()[0].1.split_once('\n').unwrap();
    let nested = format!("{head}\n{deep}\n{rest}");
    let hash = hash(&nested);
    let words = format!("key acme {} run-{hash}", wallet(&claim));
    let signed = season.signed("ann", "", &words);
    let request = [put(run.1.clone(), nested), put(claim.1.clone(), signed)];
    assert_eq!(season.refuses(&request), "copy");
}

#[test]
fn no_amount_overflows_and_nothing_goes_over_the_budget() {
    let season = Season::open("amounts", 150);
    season.handed_in("ann", &runs()[0]);
    let claim = season.claim("ann", &runs()[1]);
    season.merge(&season.request(&claim));
    let (ann, done) = (wallet(&claim[1]), deeds(&claim));
    season.ok("sponsor", &["credit", &runs()[0].0]);
    season.commit();
    assert_eq!(code(&season.run("sponsor", &["credit", &runs()[1].0])), "budget");
    let text = season.file(LEDGER);
    let signature = "0".repeat(128);
    for amount in ["18446744073709551615", "18446744073709551616", "-1", "0", "1e3", &"9".repeat(500)] {
        let line = format!("{} ~{signature}\n", pay(&ann, amount, &done));
        assert_eq!(season.refuses(&[put(LEDGER, format!("{text}{line}"))]), "entry", "{amount}");
    }
    let line = format!("{} ~{signature}\n", pay(&ann, "100", &done));
    assert_eq!(season.refuses(&[put(LEDGER, format!("{text}{line}"))]), "budget");

    // A season that opens with such a pin.
    let closed = Season::closed("amounts-pin");
    for (budget, credit) in
        [("18446744073709551615", "18446744073709551615"), ("1000000001", "100"), ("10", "1"), ("10", "11")]
    {
        assert!(!closed.run("sponsor", &["open", "season-1", budget, credit]).status.success(), "{budget} {credit}");
        assert!(!closed.0.join("repo/credits").exists());
    }
    closed.ok("sponsor", &["open", "season-1", "200", "100"]);
    let (pin, ledger) = (closed.file(PIN), closed.file(LEDGER));
    let most = u64::MAX.to_string();
    let sponsor = closed.sponsor();
    let paid = format!("{} ~{signature}\n", pay(&ann, &most, &hash("x")));
    let two = [put(PIN, pin.replace(":100,", &format!(":{most},"))), put(LEDGER, ledger + &paid + &paid)];
    let request = closed.request(&two);
    assert_eq!(code(&closed.run("nobody", &["check", "main", &request, &sponsor])), "budget");
}

#[test]
fn one_contribution_is_credited_once() {
    let season = Season::open("once", 1000);
    let (run, text) = &runs()[0];
    // Two requests with the same content are both fine by themselves, and the second is none after the first.
    let mine = season.request(&season.claim("ann", &runs()[0]));
    let theirs = season.claim("eve", &runs()[0]);
    let copy = season.claim("eve", &runs()[3]);
    assert_ne!(runs()[3].1, *text);
    let (same, renamed) = (season.request(&theirs), season.request(&copy));
    for request in [&mine, &same, &renamed] {
        season.ok("nobody", &["check", "main", request]);
    }
    season.merge(&mine);
    for request in [&same, &renamed] {
        assert_eq!(code(&season.run("nobody", &["check", "main", request])), "conflict");
    }
    // The same under another name and another key, and with other answers and times.
    assert_eq!(season.refuses(&copy), "copy");
    let later = runs()[3].1.replace("cheaper than our own suite", "we like it");
    let later = later.replace("\"at\":0", "\"at\":7");
    assert_ne!(later, runs()[3].1);
    let signed = season.signed("eve", "", &format!("key copy {} run-{}", wallet(&copy[1]), hash(&later)));
    assert_eq!(season.refuses(&with(&with(&copy, 0, later), 1, signed)), "copy");

    // Merged without a check it stops everything, until it is taken out.
    let main = season.git(&["rev-parse", "main"], b"");
    season.merge(&season.request(&copy));
    assert_eq!(code(&season.run("nobody", &["replay"])), "copy");
    assert_eq!(code(&season.run("sponsor", &["credit", run])), "copy");
    season.git(&["reset", "-q", "--hard", &main], b"");

    // A write that was cut off, at every kind of place.
    let ledger = season.0.join("repo").join(LEDGER);
    let before = season.file(LEDGER);
    season.ok("sponsor", &["credit", run]);
    let after = season.file(LEDGER);
    for cut in [before.len() + 1, before.len() + 80, after.len() - 1] {
        fs::write(&ledger, &after[..cut]).unwrap();
        assert_eq!(season.ok("sponsor", &["credit", run])["already"], false);
        assert_eq!(season.file(LEDGER), after, "{cut}");
    }
    // Again and again, before and after the commit, and many at once.
    for _ in 0..2 {
        assert_eq!(season.ok("sponsor", &["credit", run])["already"], true);
        season.git(&["add", "-A"], b"");
        season.git(&["commit", "-q", "--allow-empty", "-m", "x"], b"");
    }
    assert_eq!(season.file(LEDGER), after);
    fs::write(&ledger, &before).unwrap();
    season.commit();
    std::thread::scope(|scope| {
        let many = [(); 8].map(|()| scope.spawn(|| season.run("sponsor", &["credit", run]).status.success()));
        assert!(many.map(|one| one.join().unwrap()).contains(&true));
    });
    assert_eq!(season.file(LEDGER), after);
    // The line once more in the ledger. The sponsor can't sign it again either.
    season.commit();
    let line = after.strip_prefix(&before).unwrap();
    assert_eq!(season.refuses(&[put(LEDGER, format!("{after}{line}"))]), "copy");
    let file = season.0.join("twice");
    fs::write(&file, &after).unwrap();
    let mut store = lines::Store::<deals::Ledger>::with_fixture_keys(file.to_str().unwrap(), season.keys("sponsor"));
    assert!(store.add(line.rsplit_once(" ~").unwrap().0).unwrap_err().contains("done already"));
}

#[test]
fn a_request_cannot_change_the_pinned_key_or_open_a_season() {
    let season = Season::open("pinned", 1000);
    // Another sponsor with a ledger that is right in itself.
    let other = Season::open("pinned-other", 1000);
    let (pin, ledger) = (other.file(PIN), other.file(LEDGER));
    assert_eq!(season.refuses(&[put(PIN, &pin), put(LEDGER, &ledger)]), "pin");
    assert_eq!(season.refuses(&[put(PIN, &pin)]), "pin");
    assert_eq!(season.refuses(&[put(LEDGER, &ledger)]), "rewritten");
    assert_eq!(season.refuses(&[put(PIN, season.file(PIN).replace(":100,", ":200,"))]), "pin");
    assert_eq!(season.refuses(&[put(PIN, season.file(PIN) + " ")]), "pin");
    assert_eq!(season.refuses(&[(PLAIN, PIN.into(), None), (PLAIN, LEDGER.into(), None)]), "pin");
    // Taken out in one request and brought anew in the next.
    let closed = Season::closed("pinned-closed");
    assert_eq!(closed.refuses(&[put(PIN, &pin), put(LEDGER, &ledger)]), "opening");
    assert_eq!(closed.refuses(&[put(LEDGER, &ledger)]), "closed");
    let request = closed.request(&[put(PIN, &pin), put(LEDGER, &ledger)]);
    assert_eq!(code(&closed.run("nobody", &["check", "main", &request, &season.sponsor()])), "pin");
    let run = put("trials/outside/resale/acme-1.run", &runs()[0].1);
    assert_eq!(closed.refuses(&[run.clone(), put("credits/claims/resale/acme-1.key", "x")]), "closed");
    // While no season is open a run comes as before, and no key is made.
    closed.merge(&closed.request(&[run]));
    assert_eq!(code(&closed.run("ann", &["claim", "trials/outside/resale/acme-1.run"])), "closed");
    assert!(!closed.keys("ann").exists());
}

#[test]
fn a_private_key_is_never_taken_told_or_kept_in_the_repository() {
    let season = Season::open("private", 1000);
    let run = &runs()[0];
    let claim = season.claim("ann", run);
    let secret = fs::read_to_string(season.keys("ann").join("acme")).unwrap();
    assert_eq!(secret.trim().len(), 64);
    // In the run itself, where the team told it to the market, and as a file beside it.
    let because = run.1.replace("cheaper than our own suite", &format!("key {secret}"));
    let place = season.0.join("repo").join(&claim[0].1);
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::write(&place, &because).unwrap();
    assert_eq!(code(&season.run("ann", &["claim", &claim[0].1])), "private_key");
    assert!(!season.0.join("repo").join(&claim[1].1).exists());
    fs::remove_file(place).unwrap();
    let signed = season.signed("ann", "", &format!("key acme {} run-{}", wallet(&claim[1]), hash(&because)));
    assert_eq!(season.refuses(&with(&with(&claim, 0, &because), 1, signed)), "private_key");
    assert_eq!(season.refuses(&[&claim[..], &[put("acme", &secret)]].concat()), "bundle");
    assert_eq!(season.refuses(&with(&claim, 1, &secret)), "claim");
    season.merge(&season.request(&claim));
    let sponsor = fs::read_to_string(season.keys("sponsor").join("sponsor")).unwrap();
    for secret in [secret.to_uppercase(), format!("x{secret}{}", wallet(&claim[1])), sponsor.clone()] {
        assert_eq!(season.refuses(&[put("notes.txt", format!("it is {secret}"))]), "private_key");
    }
    // No key is kept in a repository, and none is written or told.
    let inside = season.command("ann", &["claim", &claim[0].1]).env("LINES_KEYS", "keys").output().unwrap();
    assert_eq!(code(&inside), "keys_folder");
    fs::remove_dir_all(season.0.join("repo/keys")).unwrap();
    let mut told = String::new();
    for (who, args) in
        [("ann", ["claim", &claim[0].1]), ("sponsor", ["credit", &run.0]), ("nobody", ["replay", "HEAD"])]
    {
        told += &season.ok(who, &args).to_string();
    }
    season.commit();
    told += &season.git(&["log", "-p", "--all"], b"");
    assert!(told.contains(&wallet(&claim[1])) && !told.contains(secret.trim()) && !told.contains(sponsor.trim()));
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(season.keys("ann")), mode(season.keys("ann").join("acme"))), (0o700, 0o600));
}

#[test]
fn own_late_idle_and_bundled_work_earns_nothing() {
    let season = Season::open("nothing", 1000);
    let claim = season.claim("ann", &runs()[0]);
    let second = season.claim("ann", &runs()[1]);
    // More than one run, or anything beside it.
    assert_eq!(season.refuses(&[&claim[..], &second[..]].concat()), "bundle");
    assert_eq!(season.refuses(&[&claim[..], &[put("src/fix.rs", "")]].concat()), "bundle");
    let credit = put(LEDGER, season.file(LEDGER) + "x\n");
    assert_eq!(season.refuses(&[&claim[..], &[credit]].concat()), "bundle");
    // The sponsor by its own key.
    let sponsor = fs::read(season.keys("sponsor").join("sponsor")).unwrap();
    fs::create_dir(season.keys("owner")).unwrap();
    fs::write(season.keys("owner").join("acme"), sponsor).unwrap();
    assert_eq!(season.refuses(&season.claim("owner", &runs()[0])), "own");
    // A second run of a team, and one that did nothing.
    let trials = Trials::new("credit-idle");
    let made = |name: &str, act: &dyn Fn(&Subject)| {
        let subject = trials.subject_of("outside", "resale", name);
        act(&subject);
        let run = subject.run.clone();
        subject.judged();
        (run.replace("/outside/", "/"), fs::read_to_string(packed(&trials, &run, &answers())).unwrap())
    };
    let (again, idle) = (made("acme-2", &earn), made("idle-1", &|_| ()));
    let place = season.0.join("repo").join(file_of(&idle.0));
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::write(&place, &idle.1).unwrap();
    assert_eq!(code(&season.run("eve", &["claim", &file_of(&idle.0)])), "copy");
    season.git(&["clean", "-fdq"], b"");
    let eve = season.keys("eve");
    let key = lines::Store::<deals::Ledger>::with_fixture_keys(season.0.join("own").to_str().unwrap(), eve)
        .key("idle")
        .unwrap();
    let words = key.0.rsplit_once(' ').unwrap().0.to_string();
    let signed = season.signed("eve", "", &format!("{words} run-{}", hash(&idle.1)));
    let request = [put(file_of(&idle.0), &idle.1), put("credits/claims/resale/idle.key", signed)];
    assert_eq!(season.refuses(&request), "copy");
    let again = season.claim("ann", &again);
    assert!(season.run("nobody", &["check", "main", &season.request(&again)]).status.success());
    // The same key under the name of another team.
    fs::copy(season.keys("ann").join("acme"), season.keys("ann").join("copy")).unwrap();
    let other = season.claim("ann", &runs()[3]);
    season.merge(&season.request(&claim));
    assert_eq!(season.refuses(&again), "team");
    assert_eq!(season.refuses(&other), "team");
    assert_eq!(season.refuses(&second[..1]), "unclaimed");
    assert_eq!(season.refuses(&second[1..]), "late");
    // One that the judge of the trial refuses.
    let (run, text) = &runs()[2];
    let forged = text.replacen("\"read_past\":false", "\"read_past\":true", 1);
    let place = season.0.join("repo").join(format!("trials/outside/{run}.run"));
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::write(&place, &forged).unwrap();
    assert_eq!(code(&season.run("bob", &["claim", place.to_str().unwrap()])), "looked");
    season.git(&["clean", "-fdq"], b"");
    let claim = season.claim("bob", &runs()[2]);
    let signed = season.signed("bob", "", &format!("key beta {} run-{}", wallet(&claim[1]), hash(&forged)));
    assert_eq!(season.refuses(&with(&with(&claim, 0, forged), 1, signed)), "looked");
}

#[test]
fn a_run_from_before_the_season_belongs_to_nobody_also_under_another_name() {
    let season = Season::closed("before");
    let (run, text) = &runs()[1];
    for (run, text) in [&runs()[0], &runs()[1], &runs()[3]] {
        season.merge(&season.request(&[put(file_of(run), text)]));
    }
    let opened = season.ok("sponsor", &["open", "season-1", "1000", "100"]);
    // Two of the three did the same.
    assert_eq!(opened["runs_before"], 2);
    season.commit();
    let sponsor = opened["sponsor"].as_str().unwrap();
    assert_eq!(season.ok("nobody", &["check", "main^", "main", sponsor])["season"]["waiting"], json!([]));
    let stolen = ("reorder/eve-1".to_string(), text.replace("reorder/outside/acme-1", "reorder/outside/eve-1"));
    let place = season.0.join("repo").join(file_of(&stolen.0));
    fs::write(&place, &stolen.1).unwrap();
    assert_eq!(code(&season.run("eve", &["claim", &file_of(&stolen.0)])), "copy");
    season.git(&["clean", "-fdq"], b"");
    // Made in a season that does not know it.
    let other = Season::open("before-other", 1000);
    assert_eq!(season.refuses(&other.claim("eve", &stolen)), "copy");
    assert_eq!(season.refuses(&other.claim("ann", &runs()[1])[1..]), "late");
    assert_eq!(code(&season.run("sponsor", &["credit", run])), "unclaimed");
    // An opening that leaves the mark of one out.
    let (left, _) = season
        .git(&["ls-files", "credits/deeds"], b"")
        .split_once('\n')
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap();
    let without = season.request(&[(PLAIN, left, None)]);
    let tree = format!("{without}^{{tree}}");
    let opening = season.git(&["commit-tree", &tree, "-p", "main^", "-m", "x"], b"");
    assert_eq!(code(&season.run("nobody", &["check", "main^", &opening, sponsor])), "unclaimed");
}

/// Small steps in an order that a seed gives.
fn next(seed: &mut u64, below: usize) -> usize {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    (*seed >> 33) as usize % below
}

/// Whatever the local check lets in, one request after the other, the full one takes; and it has the same to tell.
#[test]
fn what_the_local_check_lets_in_replay_takes() {
    let mut seen = std::collections::BTreeSet::new();
    for mut seed in 4..=6 {
        let season = Season::open(&format!("sequence-{seed}"), 200);
        let mut requests: Vec<Vec<Change>> = vec![vec![put("notes.txt", "x")]];
        // One operator is two teams with one key.
        season.claim("ann", &runs()[0]);
        fs::copy(season.keys("ann").join("acme"), season.keys("ann").join("copy")).unwrap();
        for who in ["ann", "eve"] {
            requests.extend(runs().iter().map(|run| season.claim(who, run).to_vec()));
        }
        // Parts and mixtures of right requests.
        for at in 1..requests.len() {
            let (one, other) = (requests[at].clone(), requests[1 + at % 8].clone());
            requests.push([&one[..2], &other[2..]].concat());
            requests.push(one[..1 + at % 3].to_vec());
        }
        let mut merged = vec![];
        while !requests.is_empty() {
            let ledger = season.file(LEDGER);
            let changes = match next(&mut seed, 3) {
                0 if !merged.is_empty() => {
                    let run: &String = &merged[next(&mut seed, merged.len())];
                    let said = season.run("sponsor", &["credit", run]);
                    let text = season.file(LEDGER);
                    season.git(&["reset", "-q", "--hard"], b"");
                    if !said.status.success() {
                        seen.insert(code(&said));
                        continue;
                    }
                    // As it is, twice, or cut.
                    let line = text.strip_prefix(&ledger).unwrap();
                    let texts = [text.clone(), text.clone(), format!("{text}{line}"), text[..text.len() - 2].into()];
                    vec![put(LEDGER, &texts[next(&mut seed, 4)])]
                }
                _ => {
                    let at = next(&mut seed, requests.len());
                    requests.swap_remove(at)
                }
            };
            let request = season.request(&changes);
            let said = season.run("nobody", &["check", "main", &request]);
            if !said.status.success() {
                seen.insert(code(&said));
                continue;
            }
            let said: Value = serde_json::from_slice(&said.stdout).unwrap();
            season.git(&["commit", "-q", "--allow-empty", "-m", "x"], b"");
            season.merge(&request);
            let full = season.ok("nobody", &["replay"]);
            match said["changes"].as_str().unwrap() {
                "one claim" => {
                    let run = said["claim"]["run"].as_str().unwrap().to_string();
                    assert!(full["waiting"].as_array().unwrap().contains(&json!(run)));
                    merged.push(run);
                }
                "the ledger" => {
                    assert_eq!(full["left"], said["left"]);
                    let new = said["credits"].as_array().unwrap();
                    assert!(full["credits"].as_array().unwrap().ends_with(new));
                }
                other => assert_eq!(other, "no credits"),
            }
            seen.insert(said["changes"].as_str().unwrap().into());
        }
        // Two of three cases have a team, and of the same deeds only one was taken.
        assert!((1..=3).contains(&merged.len()), "{merged:?}");
    }
    for word in ["one claim", "the ledger", "no credits", "bundle", "copy", "team"] {
        assert!(seen.contains(word), "{word} {seen:?}");
    }
}

/// Each kind of duplicate or tampering that the full check refuses, brought as a request.
#[test]
fn what_replay_refuses_the_local_check_does_not_let_in() {
    let season = Season::open("tampered", 200);
    let [first, second, third] = [0, 1, 2].map(|at| season.claim("ann", &runs()[at]));
    let copy = season.claim("eve", &runs()[3]);
    fs::copy(season.keys("ann").join("acme"), season.keys("ann").join("copy")).unwrap();
    let same_key = season.claim("ann", &runs()[3]);
    let sponsor = fs::read(season.keys("sponsor").join("sponsor")).unwrap();
    fs::create_dir(season.keys("owner")).unwrap();
    fs::write(season.keys("owner").join("beta"), sponsor).unwrap();
    let own = season.claim("owner", &runs()[2]);
    for claim in [&first, &second] {
        season.merge(&season.request(claim));
    }
    season.ok("sponsor", &["credit", &runs()[0].0]);
    season.commit();
    let ledger = season.file(LEDGER);
    let gone = |path: &str| (PLAIN, path.to_string(), None);
    let paid = |wallet: &str, done: &str| put(LEDGER, season.signed("sponsor", &ledger, &pay(wallet, "100", done)));
    let ann = wallet(&second[1]);
    let twice = ledger.clone() + ledger.lines().last().unwrap() + "\n";
    let unsigned = format!("{ledger}{} ~{}\n", pay(&ann, "100", &deeds(&second)), "0".repeat(128));
    let over = season.signed("sponsor", &ledger, &pay(&ann, "100", &deeds(&second)));
    let over = format!("{over}{} ~{}\n", pay(&ann, "100", &hash("x")), "0".repeat(128));
    let old = &first[0];
    let tampered: Vec<(&str, Vec<Change>)> = vec![
        ("copy", copy.to_vec()),
        ("copy", [&same_key[..2], &same_key[3..]].concat()),
        ("team", same_key[..3].to_vec()),
        ("own", own.to_vec()),
        ("claim", with(&third, 1, "key beta\n")),
        ("changed", vec![put(old.1.clone(), runs()[0].1.replace("cheaper than our own suite", "we like it"))]),
        ("unclaimed", vec![put(old.1.clone(), format!("{}\n", runs()[0].1))]),
        ("changed", vec![gone(&old.1)]),
        ("changed", third[1..].to_vec()),
        ("changed", vec![paid(&ann, &hash("nothing"))]),
        ("changed", vec![paid(&"ab".repeat(32), &deeds(&second))]),
        ("changed", vec![gone(&first[1].1), gone(&first[2].1)]),
        ("unclaimed", vec![gone(&second[1].1), put(second[3].1.clone(), "resale/acme-1\n")]),
        ("unclaimed", third[..1].to_vec()),
        ("unclaimed", vec![gone(&second[3].1)]),
        ("team", vec![gone(&second[2].1)]),
        ("file", vec![put(third[2].1.clone().replace("format-0", "x"), "beta\n")]),
        ("file", vec![put(format!("credits/deeds/{}", hash("x")), "x\n")]),
        ("file", vec![put("trials/outside/resale/Acme-1.run", "x")]),
        ("file", vec![("120000", LEDGER.into(), Some(b"/dev/zero".to_vec()))]),
        ("copy", vec![put(LEDGER, twice)]),
        ("signature", vec![put(LEDGER, unsigned)]),
        ("budget", vec![put(LEDGER, over)]),
        ("entry", vec![put(LEDGER, format!("{ledger}day\n"))]),
        ("rewritten", vec![put(LEDGER, &ledger[..ledger.len() - 1])]),
        ("rewritten", vec![gone(LEDGER)]),
        ("pin", vec![gone(PIN)]),
        ("pin", vec![put(PIN, season.file(PIN).replace(":200,", ":300,"))]),
    ];
    let mut wrong = vec![];
    for (at, (why, changes)) in tampered.iter().enumerate() {
        let request = season.request(changes);
        let full = season.run("nobody", &["replay", &request]);
        let local = season.run("nobody", &["check", "main", &request]);
        let told = if full.status.success() { "taken".into() } else { code(&full) };
        if told != *why || local.status.success() {
            wrong.push((at, why, told, local.status.success()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    season.ok("nobody", &["check", "main", &season.request(&third)]);
}

/// Many made-up claims, half of them credited: nothing but `replay` reads them.
fn crowd(season: &Season, claims: usize) {
    let repo = season.0.join("repo");
    let write = |path: String, text: &str| {
        let place = repo.join(path);
        fs::create_dir_all(place.parent().unwrap()).unwrap();
        fs::write(place, text).unwrap();
    };
    let store =
        |file: PathBuf, who| lines::Store::<deals::Ledger>::with_fixture_keys(file.to_str().unwrap(), season.keys(who));
    let key = store(season.0.join("own"), "crowd").key("made").unwrap().0;
    let wallet = key.split(' ').nth(2).unwrap();
    let mut ledger = store(repo.join(LEDGER), "sponsor");
    for at in 0..claims {
        let call = json!({"seat":"a","channel":"say","asked":at,"wrote":""});
        let text = format!("made-up\n{call}\n\nledger\n{}", "x\n".repeat(500));
        let done = hash(&json!([[["a", "say", at, ""]], "x\n".repeat(500)]).to_string());
        write(format!("trials/outside/case-{at}/made-1.run"), &text);
        let claim = season.signed("crowd", "", &format!("key made {wallet} run-{}", hash(&text)));
        write(format!("credits/claims/case-{at}/made.key"), &claim);
        write(format!("credits/keys/{wallet}/case-{at}"), "made\n");
        write(format!("credits/deeds/{done}"), &format!("case-{at}/made-1\n"));
        if at % 2 == 0 {
            ledger.add(&pay(wallet, "100", &done)).unwrap();
        }
    }
    drop(ledger);
    season.commit();
}

/// Processes of git and the bytes that they answered, for the check of one claim among so many, as it was when each check
/// read the whole season.
const BEFORE: [(usize, u64, u64); 3] = [(10, 45, 360_761), (100, 315, 636_792), (1000, 3015, 3_402_493)];

#[test]
fn one_more_claim_costs_the_same_after_ten_and_after_a_thousand() {
    let mut costs = vec![];
    for (claims, ..) in BEFORE {
        let season = Season::open(&format!("crowd-{claims}"), 1_000_000);
        crowd(&season, claims);
        let cost = |said: Value| {
            let cost = |name: &str| said["cost"][name].as_u64().unwrap();
            (cost("git_processes"), cost("git_bytes"))
        };
        let request = season.request(&season.claim("ann", &runs()[0]));
        let claim = cost(season.ok("nobody", &["check", "main", &request]));
        season.merge(&request);
        let before = season.file(LEDGER).len() as u64;
        let credit = cost(season.ok("sponsor", &["credit", &runs()[0].0]));
        season.commit();
        let after = season.file(LEDGER).len() as u64;
        let ledger = cost(season.ok("nobody", &["check", "main^"]));
        let full = season.ok("nobody", &["replay"]);
        assert_eq!(full["credits"].as_array().unwrap().len(), claims / 2 + 1);
        // The ledger is read once to add to it, and as it was and as it is to check that.
        costs.push((claim, (credit.0, credit.1 - before), (ledger.0, ledger.1 - before - after), cost(full)));
    }
    println!("{costs:?}");
    let near = |a: u64, b: u64| a.abs_diff(b) < 100;
    for ((claim, credit, ledger, full), (_, processes, bytes)) in costs.iter().zip(BEFORE) {
        assert_eq!((claim.0, credit.0, ledger.0, full.0), (3, 2, 3, 2), "{costs:?}");
        assert!(claim.0 < processes && claim.1 < bytes, "{costs:?}");
        assert!(
            near(claim.1, costs[0].0.1) && near(credit.1, costs[0].1.1) && near(ledger.1, costs[0].2.1),
            "{costs:?}"
        );
    }
}

#[test]
fn production_replays_existing_credit_without_accepting_a_new_one() {
    let season = Season::open("archive-pq", 200);
    let before = season.file(LEDGER);
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wtn-credit"))
            .args(args)
            .current_dir(season.0.join("repo"))
            .env("LINES_KEYS", season.keys("sponsor"))
            .output()
            .unwrap()
    };
    let replay = run(&["replay", "HEAD", &season.sponsor()]);
    assert!(replay.status.success(), "{replay:?}");
    let v: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(v["left"], 200);
    assert_eq!(v["activation"], false);
    assert_eq!(v["authority"], json!([]));
    assert_eq!(v["next"], "pqc_activation_required");
    for edit in [put(LEDGER, "new"), put(PIN, "new"), put("trials/outside/case/name-1.run", "new")] {
        let revision = season.request(&[edit]);
        assert_eq!(code(&run(&["check", "main", &revision, &season.sponsor()])), "pqc_activation_required");
    }
    assert_eq!(before, season.file(LEDGER));
}

#[test]
fn without_words_and_with_wrong_ones_it_tells_the_shapes_of_argv() {
    let season = Season::closed("words");
    let shapes = season.ok("nobody", &[]);
    assert_eq!(shapes["commands"][1], json!(["wtn-credit", "check", "BASE", "[COMMIT]", "[SPONSOR_KEY]"]));
    for wrong in [&["help"][..], &["check"], &["credit", "a", "b"], &["open", "season-1", "200"]] {
        let said = season.run("nobody", wrong);
        assert!(!said.status.success() && said.stderr.is_empty(), "{wrong:?}");
        assert_eq!(serde_json::from_slice::<Value>(&said.stdout).unwrap(), shapes);
    }
    for fault in [&["check", "nothing"][..], &["replay", "--all"], &["open", "season-1", "x", "1"]] {
        let said = season.run("sponsor", fault);
        assert!(!said.status.success() && said.stderr.is_empty(), "{fault:?}");
        assert!(serde_json::from_slice::<Value>(&said.stdout).unwrap()["error"].is_string());
    }
}
