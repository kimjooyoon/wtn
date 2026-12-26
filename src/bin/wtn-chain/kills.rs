//! Ends the program at every place where it writes, and once more in the command after it, and damages every file. Then it
//! asks for everything that could go against what was signed before.

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::panic::{AssertUnwindSafe, catch_unwind};

use super::{Key, Lab};
use crate::tests::*;

/// What left the node.
#[derive(Default, Clone, Debug)]
struct Signed {
    prepared: Vec<Key>,
    voted: Vec<(u32, usize)>,
}

impl Signed {
    fn check(&self, what: &str) {
        for (i, a) in self.prepared.iter().enumerate() {
            for b in &self.prepared[..i] {
                assert!(a.0 != b.0 || a == b, "{what}: {self:?}");
            }
            for (r, x) in &self.voted {
                assert!(*r >= a.0 || *x == a.1 || a.2.is_some_and(|p| p >= *r), "{what}: {self:?}");
            }
        }
    }
}

struct Site<'a> {
    lab: &'a Lab,
    node: PathBuf,
    signed: Signed,
    had_folder: bool,
    synced: Vec<u64>,
}

type Asked = (String, Value);

impl<'a> Site<'a> {
    fn new(lab: &'a Lab, from: &Path, signed: &Signed) -> Self {
        let node = lab.net.dir.join("site");
        copy(from, &node);
        SYNCED.take();
        let had_folder = node.join("2.rounds").exists();
        Self { lab, node, signed: signed.clone(), had_folder, synced: vec![] }
    }

    /// None: it was ended at this place.
    fn ask(&mut self, (words, given): &Asked, end_at: u64, what: &str) -> Option<Said> {
        KILL_AT.set(if end_at > 0 { MARKS.get() + end_at } else { 0 });
        let given = given.to_string();
        let said = catch_unwind(AssertUnwindSafe(|| call(&self.node, words, &given)));
        KILL_AT.set(0);
        self.synced.extend(SYNCED.take());
        let Ok(said) = said else {
            // The next process has another number.
            for folder in [self.node.clone(), self.node.join("2.rounds")] {
                let old = folder.join(format!(".pending-{}", std::process::id()));
                if old.exists() {
                    fs::rename(&old, folder.join(format!(".pending-{end_at}"))).unwrap();
                }
            }
            return None;
        };
        if let Ok(said) = &said
            && ["prepare", "vote", "propose"].iter().any(|word| words.starts_with(word))
        {
            self.note(&said.parse().unwrap(), words == "vote", what);
        }
        Some(said)
    }

    fn note(&mut self, said: &Value, is_vote: bool, what: &str) {
        let round = said["round"].as_u64().unwrap() as u32;
        let since = said["since"].as_u64().map(|it| it as u32);
        let block = self.lab.blocks.iter().position(|it| it["events"] == said["block"]["events"]).unwrap();
        let mut names = vec![];
        if is_vote {
            self.signed.voted.push((round, block));
            names.extend([format!("{round}.voted"), format!("{round}.ready")]);
        } else {
            self.signed.prepared.push((round, block, since));
            names.push(format!("{round}.prepared"));
            names.extend(since.map(|since| format!("{since}.ready")));
        }
        // All of it was put on the disk, by whichever process, and the names after it.
        let folder = self.node.join("2.rounds");
        let ino = |path: &Path| fs::metadata(path).unwrap().ino();
        let last = |ino: u64| self.synced.iter().rposition(|it| *it == ino);
        for name in names {
            let file = last(ino(&folder.join(&name)));
            assert!(file.is_some() || self.had_folder, "{what}: {name}");
            assert!(last(ino(&folder)) > file, "{what}: {name}");
        }
        assert!(self.had_folder || last(ino(&self.node)).is_some(), "{what}: the folder itself");
        self.signed.check(what);
    }
}

struct Script {
    lab: Lab,
    by: Vec<usize>,
}

impl Script {
    /// Node 0 is asked everything; it proposes in one of the rounds 0..4.
    fn new(name: &str) -> Self {
        let lab = Lab::new(name, 4, 2);
        let by = (0..5).map(|round| lab.proposer(2, round)).collect();
        Self { lab, by }
    }

    fn sheet(&self, key: Key, prepares: &[usize], votes: &[usize]) -> Value {
        let proof = key.2.map(|since| self.lab.ready((since, key.1, None), &[1, 2, 3]));
        self.lab.sheet(key, prepares, votes, proof)
    }

    fn prepare(&self, key: Key) -> Asked {
        ("prepare".into(), self.sheet(key, &[self.by[key.0 as usize]], &[]))
    }

    fn vote(&self, key: Key) -> Asked {
        ("vote".into(), self.sheet(key, &[1, 2, 3], &[]))
    }

    fn propose(&self, block: usize) -> Asked {
        (format!("propose {}", self.lab.net.dir.join(format!("m{block}")).display()), json!(0))
    }

    /// Everything that could be signed in the rounds 0..5 for both blocks, first for one and then for the other.
    fn probe(&self, site: &mut Site, first: usize, what: &str) {
        for round in 0..5 {
            site.ask(&(format!("round {round}"), json!(0)), 0, what);
            for block in [first, 1 - first] {
                site.ask(&self.propose(block), 0, what);
                for since in std::iter::once(None).chain((0..round).map(Some)) {
                    site.ask(&self.prepare((round, block, since)), 0, what);
                }
                for round in 0..=round {
                    // Not in the round where the other one has its certificate: that takes more than a third.
                    site.ask(&self.vote((round, block, None)), 0, what);
                }
            }
        }
    }
}

#[test]
#[ignore = "long"]
fn held_two_ends_at_any_writes_never_let_it_sign_against_itself() {
    IN_MEMORY.set(true);
    let script = Script::new("kills");
    let lab = &script.lab;
    let own = script.by.iter().position(|by| *by == 0).unwrap() as u32;
    let round = |round: u32| (format!("round {round}"), json!(0));
    let base = &lab.net.nodes[0];
    let mut bases = vec![(base.clone(), Signed::default())];
    // After a vote in round 0, and in a round of its own.
    for (i, asked) in [vec![round(0), script.vote((0, 0, None))], vec![round(own)], vec![script.vote((0, 0, None)), round(own)]]
        .iter()
        .enumerate()
    {
        let mut site = Site::new(lab, base, &Signed::default());
        asked.iter().for_each(|asked| _ = site.ask(asked, 0, "base").unwrap().unwrap());
        let folder = lab.net.dir.join(format!("base{i}"));
        copy(&site.node, &folder);
        bases.push((folder, site.signed));
    }
    let r = if own == 1 { 2 } else { 1 };
    let commands = [
        round(r),
        script.propose(0),
        script.propose(1),
        script.prepare((r, 0, None)),
        script.prepare((r, 1, None)),
        script.prepare((r, 0, Some(0))),
        script.vote((0, 0, None)),
        script.vote((r, 0, Some(0))),
        script.vote((r, 1, None)),
        ("learn".into(), script.sheet((r, 0, Some(0)), &[1, 2, 3], &[])),
    ];
    let done = ("commit".to_string(), script.sheet((r, 0, Some(0)), &[1, 2, 3], &[1, 2, 3]));
    let (mut ends, mut pairs, mut heights) = (0, 0, 0);
    let part = std::env::var("BREAK_PART").map_or(0, |n| n.parse::<usize>().unwrap());
    let parts = std::env::var("BREAK_PARTS").map_or(8, |n| n.parse::<usize>().unwrap());
    for (b, (base, signed)) in bases.iter().enumerate() {
        for (i, one) in commands.iter().chain([&done]).enumerate() {
            for end in 1.. {
                let mut site = Site::new(lab, base, signed);
                if site.ask(one, end, "first").is_some() {
                    break;
                }
                ends += 1;
                let half = lab.net.dir.join("half");
                copy(&site.node, &half);
                let status = value(call(&half, "status", ""));
                heights += usize::from(status["height"] == 2);
                if (ends + b) % parts != part {
                    continue;
                }
                for (j, two) in commands.iter().chain([&done]).enumerate() {
                    for then in 1.. {
                        let what = format!("base {b}, {i} ended at {end}, {j} at {then}");
                        let mut site = Site::new(lab, &half, signed);
                        // What the first one put on the disk isn't known here: only the second one is measured.
                        site.had_folder = true;
                        let is_over = site.ask(two, then, &what).is_some();
                        script.probe(&mut site, then as usize % 2, &what);
                        let status = value(call(&site.node, "status", ""));
                        assert!(status["height"] == 2 || status["round"] == 4, "{what}: {status}");
                        let said = site.ask(&done, 0, &what).unwrap();
                        assert!(said.is_ok() || status["height"] == 2, "{what}: {said:?}");
                        pairs += 1;
                        if is_over {
                            break;
                        }
                    }
                }
            }
        }
    }
    println!("{ends} places, {pairs} pairs of them, {heights} after which the block was there");
    // What is left behind for good.
    let mut site = Site::new(lab, base, &Signed::default());
    for end in 1..12 {
        site.ask(&script.vote((0, 0, None)), end, "left");
    }
    site.ask(&done, 0, "left").unwrap().unwrap();
    let left: BTreeMap<_, _> = files(&site.node)
        .into_iter()
        .filter(|path| path.to_str().unwrap().contains(".pending") || path.extension().is_some_and(|it| it == "proposed"))
        .map(|path| (path.strip_prefix(&site.node).unwrap().to_path_buf(), fs::metadata(&path).unwrap().len()))
        .collect();
    println!("left after the height is over: {left:?}");
}

/// Each file cut, emptied, exchanged, moved or made something else.
#[test]
#[ignore = "long"]
fn held_no_damage_lets_it_sign_against_itself() {
    IN_MEMORY.set(true);
    let script = Script::new("damages");
    let lab = &script.lab;
    let own = script.by.iter().position(|by| *by == 0).unwrap() as u32;
    let mut site = Site::new(lab, &lab.net.nodes[0], &Signed::default());
    site.had_folder = true;
    for asked in [script.vote((0, 0, None)), (format!("round {}", own.max(1)), json!(0))] {
        site.ask(&asked, 0, "base").unwrap().unwrap();
    }
    if own == 0 {
        site.ask(&script.prepare((1, 0, Some(0))), 0, "base").unwrap().unwrap();
    } else {
        site.ask(&script.propose(1), 0, "base").unwrap().unwrap();
    }
    let base = lab.net.dir.join("base");
    copy(&site.node, &base);
    let signed = site.signed.clone();
    let names: Vec<String> = files(&base.join("2.rounds"))
        .iter()
        .map(|path| path.file_name().unwrap().to_str().unwrap().to_string())
        .collect();
    println!("{names:?} {signed:?}");
    let mut kinds = BTreeMap::<String, usize>::new();
    let mut attempt = |what: &str, change: &dyn Fn(&Path)| {
        let mut site = Site::new(lab, &base, &signed);
        site.had_folder = true;
        change(&site.node.join("2.rounds"));
        let before = call(&site.node, "status", "");
        let said = catch_unwind(AssertUnwindSafe(|| {
            script.probe(&mut site, 1, what);
            site.signed.prepared.len() + site.signed.voted.len() - 2
        }));
        let kind = match (before, said) {
            (_, Err(_)) => "SIGNED AGAINST ITSELF",
            (Err(why), Ok(0)) if why["error"] == "damaged_rounds" => "damaged_rounds",
            (Err(_), _) => "another error",
            (Ok(_), Ok(_)) => "goes on by the rules",
        };
        println!("{what}: {kind}");
        *kinds.entry(kind.into()).or_default() += 1;
    };
    for name in &names {
        let bytes = fs::read(base.join("2.rounds").join(name)).unwrap();
        for length in (0..bytes.len()).step_by((bytes.len() / 12).max(1)) {
            attempt(&format!("{name} cut to {length}"), &|folder| fs::write(folder.join(name), &bytes[..length]).unwrap());
        }
        for other in &names {
            attempt(&format!("{name} has what {other} has"), &|folder| {
                _ = fs::copy(folder.join(other), folder.join(name)).unwrap()
            });
        }
        attempt(&format!("{name} is a folder"), &|folder| {
            fs::remove_file(folder.join(name)).unwrap();
            fs::create_dir(folder.join(name)).unwrap();
        });
        attempt(&format!("{name} is a link to nothing"), &|folder| {
            fs::remove_file(folder.join(name)).unwrap();
            std::os::unix::fs::symlink("nothing", folder.join(name)).unwrap();
        });
        let (round, kind) = name.split_once('.').unwrap();
        for new in [
            format!("0{round}.{kind}"),
            format!("+{round}.{kind}"),
            format!(" {round}.{kind}"),
            format!("{round} .{kind}"),
            format!("{round}.{kind} "),
            format!("{round}.{kind}.old"),
            format!("{round}.{}", kind.to_uppercase()),
            format!("7.{kind}"),
        ] {
            attempt(&format!("{name} is called {new:?}"), &|folder| {
                fs::rename(folder.join(name), folder.join(&new)).unwrap()
            });
        }
    }
    println!("{kinds:?}");
}

/// The real program (BREAK_EXE), killed from outside after some microseconds, twice in a row, on a real disk.
#[test]
#[ignore = "long"]
fn held_killed_processes_never_sign_against_themselves() {
    use std::io::{Read, Write};
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let exe = std::env::var("BREAK_EXE").unwrap();
    let script = Script::new("really");
    let lab = &script.lab;
    let r = if script.by[1] == 0 { 2 } else { 1 };
    let commands = [
        (format!("round {r}"), json!(0)),
        script.propose(0),
        script.prepare((0, 0, None)),
        script.prepare((r, 1, None)),
        script.prepare((r, 0, Some(0))),
        script.vote((0, 0, None)),
        script.vote((r, 1, None)),
        ("learn".into(), script.sheet((r, 0, Some(0)), &[1, 2, 3], &[])),
        ("commit".to_string(), script.sheet((r, 0, Some(0)), &[1, 2, 3], &[1, 2, 3])),
    ];
    let seconds = std::env::var("BREAK_SECONDS").map_or(60, |n| n.parse::<u64>().unwrap());
    let (start, mut n, mut killed, mut signed, mut both) = (Instant::now(), 0u64, 0, 0, 0);
    while start.elapsed().as_secs() < seconds {
        let mut dice = lines::dice::Dice::for_round(n);
        n += 1;
        let mut site = Site::new(lab, &lab.net.nodes[0], &Signed::default());
        site.had_folder = true;
        let mut kills = 0;
        for _ in 0..3 {
            let (words, given) = &commands[dice.roll(commands.len() as u64) as usize];
            let mut child = Command::new(&exe)
                .arg(&site.node)
                .args(words.split(' '))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let _ = child.stdin.take().unwrap().write_all(given.to_string().as_bytes());
            std::thread::sleep(Duration::from_micros(dice.roll(30_000)));
            let _ = child.kill();
            let mut said = String::new();
            child.stdout.take().unwrap().read_to_string(&mut said).unwrap();
            kills += usize::from(child.wait().unwrap().code().is_none());
            if ["prepare", "vote", "propose"].iter().any(|word| words.starts_with(word))
                && let Ok(said) = said.parse::<Value>()
            {
                // Whether it was put on the disk isn't seen from here, only what it says.
                let round = said["round"].as_u64().unwrap() as u32;
                let block = lab.blocks.iter().position(|it| it["events"] == said["block"]["events"]).unwrap();
                match words.as_str() {
                    "vote" => site.signed.voted.push((round, block)),
                    _ => site.signed.prepared.push((round, block, said["since"].as_u64().map(|it| it as u32))),
                }
                signed += 1;
            }
        }
        killed += kills;
        both += usize::from(kills > 1);
        let what = format!("play {n}");
        site.signed.check(&what);
        IN_MEMORY.set(true);
        SYNCED.take();
        let status = call(&site.node, "status", "");
        assert!(status.is_ok(), "{what}: {status:?}");
        for (round, asked) in [(0, script.prepare((0, 1, None))), (r, script.prepare((r, 1, None))), (r, script.prepare((r, 0, None)))] {
            let _ = call(&site.node, &format!("round {round}"), "");
            if let Ok(said) = call(&site.node, &asked.0, &asked.1.to_string()) {
                let said: Value = said.parse().unwrap();
                let block = lab.blocks.iter().position(|it| it["events"] == said["block"]["events"]).unwrap();
                site.signed.prepared.push((round, block, None));
                site.signed.check(&what);
            }
        }
        for asked in [script.vote((0, 0, None)), script.vote((r, 1, None))] {
            if call(&site.node, "vote", &asked.1.to_string()).is_ok() {
                site.signed.voted.push(if asked.1["round"] == 0 { (0, 0) } else { (r, 1) });
                site.signed.check(&what);
            }
        }
        IN_MEMORY.set(false);
    }
    println!("{n} plays, {killed} killed, {both} with more than one kill, {signed} signatures came out before");
}
