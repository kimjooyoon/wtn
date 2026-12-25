// #65: a season of credits with throwaway keys in a repository of its own. What others bring is made as objects of git,
// as a pull request brings it, so that it can be anything that git takes.
use super::outside::{act, answers, code, packed};
use super::*;
use std::sync::OnceLock;

const PIN: &str = "credits/pin.json";
const LEDGER: &str = "credits/ledger.deals";
const PLAIN: &str = "100644";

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
        let season = Self(std::env::temp_dir().join(format!("wtn-credit-test-{name}-{}.noindex", std::process::id())));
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_wtn-credit"));
        command.args(args).current_dir(self.0.join("repo")).env("LINES_KEYS", self.keys(who));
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
        for (mode, path, data) in changes {
            let Some(data) = data else {
                self.git(&["update-index", "--force-remove", "--", path], b"");
                continue;
            };
            let id = match *mode {
                "160000" => self.git(&["rev-parse", "main"], b""),
                _ => self.git(&["hash-object", "-w", "--stdin"], data),
            };
            let line = format!("{mode} {id}\t{path}\0");
            self.git(&["update-index", "-z", "--index-info"], line.as_bytes());
        }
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

    /// What a contributor brings for a run: the program writes its claim in the clone, which is then as before.
    fn claim(&self, who: &str, (run, text): &(String, String)) -> [Change<'static>; 2] {
        let file = format!("trials/outside/{run}.run");
        let place = self.0.join("repo").join(&file);
        fs::create_dir_all(place.parent().unwrap()).unwrap();
        fs::write(&place, text).unwrap();
        let said = self.ok(who, &["claim", &file]);
        let claim = said["claim"].as_str().unwrap().to_string();
        assert_eq!(claim, format!("credits/claims/{run}.key"));
        let changes = [put(file, text), put(claim.clone(), self.file(&claim))];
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
        let mut store = lines::Store::<deals::Ledger>::with_keys(file.to_str().unwrap(), self.keys(who));
        store.add(line).unwrap();
        fs::read_to_string(file).unwrap()
    }
}

/// The wallet of a claim.
fn wallet(claim: &Change) -> String {
    String::from_utf8(claim.2.clone().unwrap()).unwrap().split(' ').nth(2).unwrap().into()
}

fn pay(wallet: &str, points: &str, run: &str) -> String {
    format!("pay sponsor {wallet} {points} run-{}", hash(run))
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
    let all = json!([200, 100, 5, {ann.clone():95}, [[run.0, hash(&run.1), ann]], [], sponsor]);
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
    season.handed_in("ann", second);
    let before = season.file(LEDGER);
    season.ok("sponsor", &["credit", &first.0]);
    let after = season.file(LEDGER);
    season.commit();
    let ann = season.ok("nobody", &["replay"])["credits"][0][2].as_str().unwrap().to_string();
    let (line, signature) = after.strip_prefix(&before).unwrap().trim_end().rsplit_once(" ~").unwrap();
    let ledger = |more: &str| season.refuses(&[put(LEDGER, format!("{after}{more}\n"))]);
    let other = pay(&ann, "100", &second.1);
    // The signature of the first credit, one of zeros, the first line again, and one of another key.
    assert_eq!(ledger(&format!("{other} ~{signature}")), "signature");
    assert_eq!(ledger(&format!("{other} ~{}", "0".repeat(128))), "signature");
    assert_eq!(ledger(&format!("{line} ~{signature}")), "signature");
    assert_eq!(ledger(&other), "entry");
    let key = lines::Store::<deals::Ledger>::with_keys(season.0.join("own").to_str().unwrap(), season.keys("eve"))
        .key("sponsor")
        .unwrap();
    let own = season.signed("eve", "", &key.0);
    let theirs = season.signed("eve", &own, "deposit sponsor 1000 season-1");
    let theirs = season.signed("eve", &theirs, &other);
    assert_eq!(ledger(theirs.lines().last().unwrap()), "signature");

    // A claim with the key of another, with the signature of another claim, and one that was for another run.
    let claim = season.claim("bob", &runs()[2]);
    let text = String::from_utf8(claim[1].2.clone().unwrap()).unwrap();
    let with = |text: String| season.refuses(&[claim[0].clone(), put(claim[1].1.clone(), text)]);
    assert_eq!(with(text.replace(&wallet(&claim[1]), &ann)), "claim");
    assert_eq!(with(text.replace(&text[text.len() - 129..], &format!("{signature}\n"))), "claim");
    assert_eq!(with(text.replace(&hash(&runs()[2].1), &hash(&first.1))), "changed");
    assert_eq!(with(text.to_uppercase()), "claim");
    assert_eq!(with(format!("{text}{text}")), "claim");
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
    let ann = season.ok("nobody", &["replay"])["credits"][0][2].as_str().unwrap().to_string();
    let other = season.signed("sponsor", &lines[..2].concat(), &pay(&ann, "100", &runs()[1].1));
    for wrong in cut.into_iter().chain([swapped, other, text.replacen("100", "900", 1)]) {
        assert_eq!(season.refuses(&[put(LEDGER, &wrong)]), "rewritten", "{wrong}");
    }
    assert_eq!(season.refuses(&[(PLAIN, LEDGER.into(), None)]), "rewritten");
    // What a credit is for has to stay as well, though such a request says nothing of credits.
    let (run, said) = &runs()[0];
    let file = format!("trials/outside/{run}.run");
    assert_eq!(season.refuses(&[put(file.clone(), format!("{said}\n"))]), "changed");
    assert_eq!(season.refuses(&[(PLAIN, file, None)]), "changed");
    assert_eq!(season.refuses(&[(PLAIN, format!("credits/claims/{run}.key"), None)]), "bundle");
    // The sponsor goes on from no other ledger than the committed one.
    fs::write(season.0.join("repo").join(LEDGER), lines[..3].concat()).unwrap();
    assert_eq!(code(&season.run("sponsor", &["credit", run])), "rewritten");
}

#[test]
fn an_entry_that_the_sponsor_did_not_write_as_a_credit_is_refused() {
    let season = Season::open("entries", 1000);
    season.handed_in("ann", &runs()[0]);
    let text = season.file(LEDGER);
    let ann = season.file(&format!("credits/claims/{}.key", runs()[0].0)).split(' ').nth(2).unwrap().to_string();
    let entry = |line: &str| season.refuses(&[put(LEDGER, format!("{text}{line}\n"))]);
    let signature = "0".repeat(128);
    for line in ["grant ann 100", "deposit sponsor 100 more", "withdraw sponsor 100", "day", "season", "# a note", ""] {
        assert_eq!(entry(line), "entry", "{line}");
        assert_eq!(entry(&format!("{line} ~{signature}")), "entry", "{line}");
    }
    // Nothing else counts even with the signature of the sponsor.
    let good = pay(&ann, "100", &runs()[0].1);
    for line in [
        "deposit sponsor 100 more".to_string(),
        "withdraw sponsor 100".into(),
        format!("key eve {ann} 0011223344556677"),
        pay(&ann, "99", &runs()[0].1),
        pay("ann", "100", &runs()[0].1),
        good.replace("run-", "review-"),
        good.replace(" 100 ", "  100 "),
        good.replace(" 100 ", " +100 "),
        format!("pay sponsor {ann} 100"),
    ] {
        let signed = season.signed("sponsor", &text, &line);
        assert_eq!(season.refuses(&[put(LEDGER, signed)]), "entry", "{line}");
    }
    // A contribution that nobody handed in, and the right one for another wallet.
    let unknown = season.signed("sponsor", &text, &pay(&ann, "100", "nothing"));
    assert_eq!(season.refuses(&[put(LEDGER, unknown)]), "changed");
    let another = season.signed("sponsor", &text, &pay(&"ab".repeat(32), "100", &runs()[0].1));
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
        let wrong = put(claim[1].1.clone(), text.replacen(old, new, 1));
        assert_eq!(season.refuses(&[claim[0].clone(), wrong]), "claim", "{new:?}");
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
    let [run, claim] = season.claim("ann", &runs()[0]);
    let link = |path: &str, to: &str| ("120000", path.to_string(), Some(to.as_bytes().to_vec()));
    let secret = season.keys("sponsor").join("sponsor");
    assert!(secret.is_file());
    assert_eq!(season.refuses(&[link(&run.1, "/dev/zero"), claim.clone()]), "file");
    assert_eq!(season.refuses(&[run.clone(), link(&claim.1, secret.to_str().unwrap())]), "file");
    assert_eq!(season.refuses(&[("100755", run.1.clone(), run.2.clone()), claim.clone()]), "file");
    assert_eq!(season.refuses(&[("160000", run.1.clone(), Some(vec![])), claim.clone()]), "file");
    assert_eq!(season.refuses(&[link(LEDGER, "/dev/zero")]), "file");
    assert_eq!(season.refuses(&[link(PIN, "/dev/zero")]), "file");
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
    let [run, claim] = season.claim("ann", &runs()[0]);
    let deep = format!("{}{}", "[".repeat(200_000), "]".repeat(200_000));
    assert_eq!(season.refuses(&[run.clone(), put(claim.1.clone(), "k".repeat(1025))]), "file");
    assert_eq!(season.refuses(&[put(run.1.clone(), vec![b'x'; (8 << 20) + 1]), claim.clone()]), "file");
    let ledger = season.file(LEDGER);
    assert_eq!(season.refuses(&[put(LEDGER, ledger.clone() + &"x".repeat(4 << 20))]), "file");
    assert_eq!(season.refuses(&[put(LEDGER, ledger + &"[".repeat(1 << 20) + "\n")]), "entry");
    assert_eq!(season.refuses(&[put(PIN, &deep[..1000])]), "pin");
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
    season.handed_in("ann", &runs()[1]);
    season.ok("sponsor", &["credit", &runs()[0].0]);
    season.commit();
    assert_eq!(code(&season.run("sponsor", &["credit", &runs()[1].0])), "budget");
    let text = season.file(LEDGER);
    let ann = season.ok("nobody", &["replay"])["credits"][0][2].as_str().unwrap().to_string();
    let signature = "0".repeat(128);
    for amount in ["18446744073709551615", "18446744073709551616", "-1", "0", "1e3", &"9".repeat(500)] {
        let line = format!("{} ~{signature}\n", pay(&ann, amount, &runs()[1].1));
        assert_eq!(season.refuses(&[put(LEDGER, format!("{text}{line}"))]), "entry", "{amount}");
    }
    let line = format!("{} ~{signature}\n", pay(&ann, "100", &runs()[1].1));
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
    let paid = format!("{} ~{signature}\n", pay(&ann, &most, "x"));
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
    let same = season.request(&theirs);
    for request in [&mine, &same] {
        season.ok("nobody", &["check", "main", request]);
    }
    season.merge(&mine);
    assert_eq!(code(&season.run("nobody", &["check", "main", &same])), "conflict");
    // The same under another name and another key, and with other answers and times.
    assert_eq!(season.refuses(&copy), "copy");
    let later = runs()[3].1.replace("cheaper than our own suite", "we like it");
    let later = later.replace("\"at\":0", "\"at\":7");
    assert_ne!(later, runs()[3].1);
    assert_eq!(season.refuses(&season.claim("eve", &(runs()[3].0.clone(), later))), "copy");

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
    assert_eq!(season.refuses(&[put(LEDGER, format!("{after}{line}"))]), "signature");
    let file = season.0.join("twice");
    fs::write(&file, &after).unwrap();
    let mut store = lines::Store::<deals::Ledger>::with_keys(file.to_str().unwrap(), season.keys("sponsor"));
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
    assert_eq!(season.refuses(&[put(claim[0].1.clone(), &because), put(claim[1].1.clone(), signed)]), "private_key");
    assert_eq!(season.refuses(&[claim[0].clone(), claim[1].clone(), put("acme", &secret)]), "bundle");
    assert_eq!(season.refuses(&[claim[0].clone(), put(claim[1].1.clone(), &secret)]), "claim");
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
    assert_eq!(season.refuses(&[claim[0].clone(), claim[1].clone(), put("src/fix.rs", "")]), "bundle");
    let credit = put(LEDGER, season.file(LEDGER) + "x\n");
    assert_eq!(season.refuses(&[claim[0].clone(), claim[1].clone(), credit]), "bundle");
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
    assert_eq!(season.refuses(&season.claim("eve", &idle)), "copy");
    assert!(season.run("nobody", &["check", "main", &season.request(&season.claim("ann", &again))]).status.success());
    season.merge(&season.request(&claim));
    assert_eq!(season.refuses(&season.claim("ann", &again)), "team");
    // A run that lies there without a claim belongs to nobody any more, also under another name.
    season.merge(&season.request(&second[..1]));
    assert_eq!(season.refuses(&second[1..]), "late");
    let (_, text) = &runs()[1];
    let stolen = ("reorder/eve-1".to_string(), text.replace("reorder/outside/acme-1", "reorder/outside/eve-1"));
    assert_eq!(season.refuses(&season.claim("eve", &stolen)), "copy");
    // One that the judge of the trial refuses.
    let (run, text) = &runs()[2];
    let forged = text.replacen("\"read_past\":false", "\"read_past\":true", 1);
    let place = season.0.join("repo").join(format!("trials/outside/{run}.run"));
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::write(&place, &forged).unwrap();
    assert_eq!(code(&season.run("bob", &["claim", place.to_str().unwrap()])), "looked");
    season.git(&["clean", "-fdq"], b"");
    let bob = wallet(&season.claim("bob", &runs()[2])[1]);
    let signed = season.signed("bob", "", &format!("key beta {bob} run-{}", hash(&forged)));
    let request = [put(format!("trials/outside/{run}.run"), forged), put(format!("credits/claims/{run}.key"), signed)];
    assert_eq!(season.refuses(&request), "looked");
}
