//! Waits for somebody until there is something new to do.
//!
//! An agent that asks again and again pays for all that it has in mind each time, also if nothing happened. A program that
//! waits for it costs nothing, and its end is what wakes the agent. So an agent costs as much as what happens, and not
//! as much as the time that passes (Gavrilov, arXiv:2612.25264).

use std::collections::BTreeSet;
use std::os::unix::process::parent_id;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::market::{Market, SHOWN};

/// It rests this many times as long as it took to look at the documents, so many who wait cost little in a busy market.
const REST: u32 = 30;

/// The longest rest after one look.
const LONGEST: Duration = Duration::from_secs(1);

/// So much rest can be saved up. What comes after a quiet time is seen at once, and only what never ends is seen later.
const SAVED: Duration = Duration::from_secs(10);

/// How often it asks whether the files changed, which takes a few microseconds.
const PAUSE: Duration = Duration::from_millis(5);

/// How many things of each kind are looked at for something new. Who has more than this to do isn't woken for the rest.
const LOOKED_AT: usize = 1000;

/// What a line says to do, without the reason, which may change. Nothing, if it is only a remark.
fn deed(line: &str) -> Option<&str> {
    let line = if line.starts_with("# add ") || line.starts_with("# give ") { &line[2..] } else { line };
    line.split(" #").next().filter(|deed| !deed.starts_with('#') && !deed.is_empty())
}

fn unseen<'a>(answer: &'a str, told: &mut BTreeSet<&str>) -> Vec<&'a str> {
    let there: BTreeSet<&str> = answer.lines().filter_map(deed).collect();
    told.retain(|deed| there.contains(deed));
    let is_new = |line: &&str| deed(line).is_some_and(|deed| !told.contains(deed));
    answer.lines().filter(is_new).take(SHOWN).collect()
}

impl Market {
    /// One coordinator checks its agents after a document change. A quiet agent costs no write.
    pub fn poll(&mut self, names: &str) -> Result<String, String> {
        let names: BTreeSet<_> = names.split_whitespace().collect();
        if names.is_empty() {
            return Err("poll needs at least one name".into());
        }
        let mut ready = std::collections::BTreeMap::new();
        let mut updates = Vec::new();
        // Bound the number of delivery histories held while borrowing both documents.
        let mut names = names.into_iter();
        while names.len() != 0 {
            let notes: Vec<_> = names.by_ref().take(64).map(|who| (who, self.deals.remembered(who))).collect();
            let deals = self.deals.read()?;
            let needs = self.needs.ready(["gaps"])?;
            for (who, remembered) in notes {
                let mut told = remembered.lines().collect();
                let answer = Self::actions(deals, needs, who, LOOKED_AT).join("\n");
                let new = unseen(&answer, &mut told);
                if !new.is_empty() {
                    ready.insert(who, new.join("\n"));
                    updates.push((
                        who,
                        told.into_iter().chain(new.into_iter().filter_map(deed)).collect::<Vec<_>>().join("\n"),
                    ));
                } else if told.len() != remembered.lines().count() {
                    updates.push((who, told.into_iter().collect::<Vec<_>>().join("\n")));
                }
            }
        }
        // Do not consume notifications if a later lookup fails.
        for (who, note) in updates {
            self.deals.remember(who, &note);
        }
        Ok(lines::json!(ready).to_string())
    }

    /// Remembers what somebody was told to do, so that nobody wakes them for it again.
    pub fn tell<'a>(&mut self, who: &str, told: impl Iterator<Item = &'a str>) {
        self.deals.remember(who, &told.filter_map(deed).collect::<Vec<_>>().join("\n"));
    }

    /// `WHO`, or `WHO SECONDS` to wait no longer than that.
    pub fn wait(&mut self, argument: &str) -> Result<String, String> {
        let (who, seconds) = argument.split_once(' ').unwrap_or((argument, ""));
        let seconds = Some(seconds.trim()).filter(|seconds| !seconds.is_empty());
        let seconds = seconds.map(|s| s.parse().map_err(|_| format!("{s} isn't a number of seconds"))).transpose()?;
        let end = seconds
            .map(|seconds| Instant::now().checked_add(Duration::from_secs(seconds)).ok_or("too many seconds"))
            .transpose()?;
        let parent = parent_id();
        let remembered = self.deals.remembered(who);
        let mut told: BTreeSet<&str> = remembered.lines().collect();
        let mut rested = Instant::now().checked_sub(SAVED).unwrap_or_else(Instant::now);
        loop {
            // (from before the documents are read, so that what is written meanwhile isn't missed)
            let stamps = (self.needs.stamp()?, self.deals.stamp()?);
            let start = Instant::now();
            if who.is_empty() {
                return Err("next needs a name".into());
            }
            let answer = Self::actions(self.deals.read()?, self.needs.ready(["gaps"])?, who, LOOKED_AT).join("\n");
            rested = rested.max(start.checked_sub(SAVED).unwrap_or(start)) + (start.elapsed() * REST).min(LONGEST);
            let new = unseen(&answer, &mut told);
            if !new.is_empty() {
                self.tell(who, told.into_iter().chain(new.iter().copied()));
                return Ok(new.join("\n"));
            }
            // A sleeping agent needs only the stamps and the deeds it has seen.
            drop(answer);
            self.needs.reopen();
            self.deals.reopen();
            loop {
                let now = Instant::now();
                if end.is_some_and(|end| now >= end) {
                    self.tell(who, told.into_iter());
                    return Ok(format!("# nothing new for {who}"));
                }
                if parent_id() != parent {
                    return Err("who asked is gone".into());
                }
                if now >= rested && (self.needs.stamp()?, self.deals.stamp()?) != stamps {
                    break;
                }
                let pause = rested.saturating_duration_since(now).max(PAUSE);
                sleep(end.map_or(pause, |end| pause.min(end - now)));
            }
        }
    }
}
