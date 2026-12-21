//! Waits for somebody until there is something new to do.
//!
//! An agent that asks again and again pays for all that it has in mind each time, also if nothing happened. A program that
//! waits for it costs nothing, and its end is what wakes the agent. So an agent costs as much as what happens, and not
//! as much as the time that passes (Gavrilov, arXiv:2612.25264).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;
use std::os::unix::process::parent_id;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::market::{Actions, Market, SHOWN};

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

// Only discard a remembered deed after checking the entire window. Once
// every old deed is accounted for and the page is full, the rest cannot affect it.
fn unseen(actions: &mut Actions<'_>, who: &str, told: &mut BTreeSet<&str>, limit: usize) -> Vec<String> {
    let mut retained = BTreeSet::new();
    let mut new = Vec::new();
    let mut earlier = HashSet::new();
    let _ = actions.for_agent(who, LOOKED_AT, told, |action| {
        for line in action.lines() {
            let Some(key) = deed(line) else { continue };
            if let Some(&old) = told.get(key) {
                retained.insert(old);
            } else if new.len() < limit && !earlier.contains(key) {
                new.push(line.to_owned());
                // A separate poll would remember the completed page. Keep
                // duplicates inside one page, but skip them on later pages.
                if new.len() < limit && new.len().is_multiple_of(SHOWN) {
                    earlier.extend(new[new.len() - SHOWN..].iter().filter_map(|s| deed(s).map(str::to_owned)));
                }
            }
        }
        if new.len() == limit && retained.len() == told.len() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    *told = retained;
    new
}

// Split only at the maker argument. Names in IDs, rule text and other
// positions stay literal. Joining with the recipient restores every byte.
fn parts<'a>(who: &str, lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut parts = Vec::new();
    let mut text = String::new();
    for (i, line) in lines.enumerate() {
        if i != 0 {
            text.push('\n');
        }
        let command = line.strip_prefix("# ").unwrap_or(line);
        let job = command.strip_prefix("give ").or_else(|| command.strip_prefix("add prove "));
        if let Some((_, args)) = job.and_then(|s| s.split_once(' '))
            && let Some(rest) = args.strip_prefix(who)
            && rest.starts_with(' ')
        {
            text.push_str(&line[..line.len() - args.len()]);
            parts.push(text);
            text = rest.to_string();
        } else {
            text.push_str(line);
        }
    }
    parts.push(text);
    parts
}

// Keep one exact template per batch. Only maker positions may change.
// A literal line for another maker must never become a match.
fn same_history(template: &mut Vec<String>, who: &str, note: &str) -> bool {
    if note.is_empty() {
        return false;
    }
    if template.is_empty() {
        let candidate = parts(who, note.lines());
        if candidate.len() != note.lines().count() + 1 {
            return false;
        }
        *template = candidate;
    }
    template.join(who) == note
}

type Ranges = Vec<[usize; 2]>;
type Groups<'a> = Vec<(Ranges, Vec<&'a str>)>;

// Keep the original maker boundaries. One private offer often changes
// just a few parts of a long public page.
#[derive(Default)]
struct Index<'a> {
    ids: HashMap<String, usize>,
    groups: BTreeMap<Ranges, Vec<&'a str>>,
}

impl<'a> Index<'a> {
    fn add(&mut self, parts: Vec<String>, names: &[&'a str]) {
        let mut ranges = Ranges::new();
        for part in parts {
            let next = self.ids.len();
            let id = *self.ids.entry(part).or_insert(next);
            if let Some([start, count]) = ranges.last_mut()
                && *start + *count == id
            {
                *count += 1;
            } else {
                ranges.push([id, 1]);
            }
        }
        self.groups.entry(ranges).or_default().extend_from_slice(names);
    }

    fn finish(self) -> (Vec<String>, Groups<'a>) {
        let mut words = vec![String::new(); self.ids.len()];
        for (word, id) in self.ids {
            words[id] = word;
        }
        let groups = self
            .groups
            .into_iter()
            .map(|(ranges, mut names)| {
                names.sort_unstable();
                (ranges, names)
            })
            .collect();
        (words, groups)
    }
}

// Fresh proof orders have unique IDs. Match ranked_proof_offers (assigned
// first on ties) and the exact history order of successive 20-line pages.
fn merge_page(public: &[(u64, String)], assigned: &[(u64, String)], limit: usize) -> (Vec<String>, Vec<String>) {
    let mut open = public.iter().peekable();
    let mut own = assigned.iter().peekable();
    let lines: Vec<_> = std::iter::from_fn(|| match (own.peek(), open.peek()) {
        (Some(a), Some(b)) if a.0 >= b.0 => own.next(),
        (_, Some(_)) => open.next(),
        _ => own.next(),
    })
    .take(limit)
    .map(|(_, line)| line.as_str())
    .collect();
    let mut keys: Vec<_> = lines.iter().filter_map(|line| deed(line)).collect();
    let previous = keys.len().saturating_sub(1) / SHOWN * SHOWN;
    keys[..previous].sort_unstable();
    (parts("", lines.into_iter()), parts("", keys.into_iter()))
}

impl Market {
    /// One coordinator checks its agents after a document change. A quiet agent costs no write.
    pub fn poll(&mut self, tool: &str, argument: &str) -> Result<String, String> {
        let grouped = tool != "poll";
        let indexed = tool == "poll-index";
        let (names, limit) = if indexed || tool == "poll-pages" {
            let usage = || format!("{tool} COUNT WHO ... requires 1 to 50 pages and at least one name");
            let (count, names) = argument.split_once(char::is_whitespace).ok_or_else(usage)?;
            let count =
                count.parse::<usize>().ok().filter(|n| (1..=LOOKED_AT / SHOWN).contains(n)).ok_or_else(usage)?;
            (names, count * SHOWN)
        } else {
            (argument, SHOWN)
        };
        let names: BTreeSet<_> = names.split_whitespace().collect();
        if names.is_empty() {
            return Err("poll needs at least one name".into());
        }
        use serde::ser::{SerializeMap, Serializer};
        // Names are already sorted and unique. Encode each result once.
        let mut output = Vec::new();
        let mut json = serde_json::Serializer::new(&mut output);
        let mut ready = (!grouped).then(|| json.serialize_map(None)).transpose().map_err(|e| e.to_string())?;
        let mut pages = BTreeMap::<_, Vec<&str>>::new();
        let mut notes_by_text = BTreeMap::<_, Vec<&str>>::new();
        // Delivery histories may include private, previously seen deeds.
        // Never put their fragments in the response dictionary.
        let mut response = Index::default();
        let mut history = Index::default();
        let mut updates = Vec::new();
        // Bound the number of delivery histories held while borrowing both documents.
        let read_note = self.deals.note_reader();
        let mut names = names.into_iter();
        while names.len() != 0 {
            // Finish the last history intact even if it exceeds the batch budget.
            let mut notes = Vec::new();
            let mut bytes = 0;
            let mut template = Vec::new();
            for who in names.by_ref().take(64) {
                let note = read_note(who);
                let size = note.capacity();
                let first = template.is_empty();
                let repeated = grouped && size < 128 * 1024 && same_history(&mut template, who, &note);
                if first || !repeated {
                    bytes += size;
                }
                // None can always be reconstructed for an ineligible recipient.
                notes.push((who, (!repeated).then_some(note)));
                if bytes >= 128 * 1024 {
                    break;
                }
            }
            let mut actions = Actions::new(self.deals.read()?, self.needs.ready(["gaps"])?);
            let ((fresh, mixed), prior) = if grouped {
                let fresh = notes.iter().filter_map(|(who, note)| (note.as_deref() == Some("")).then_some(*who));
                let prior = notes.iter().filter_map(|(who, note)| note.is_none().then_some(*who));
                // Known deeds can expose later payers and personal tasks.
                (actions.shared_page(fresh, limit, true), actions.shared_page(prior, LOOKED_AT, false).0)
            } else {
                Default::default()
            };
            let public =
                if indexed && mixed.len() > 1 { actions.proof_templates("", false, limit) } else { Vec::new() };
            for (who, remembered) in notes {
                if !public.is_empty() && mixed.binary_search(&who).is_ok() {
                    let assigned = actions.proof_templates(who, true, limit);
                    let (page, note) = merge_page(&public, &assigned, limit);
                    response.add(page, &[who]);
                    history.add(note, &[who]);
                    continue;
                }
                let shared = if remembered.is_none() { &prior } else { &fresh };
                let recipients = match shared.binary_search(&who) {
                    Ok(0) => shared.as_slice(),
                    Ok(_) => continue,
                    Err(_) => std::slice::from_ref(&who),
                };
                let remembered = remembered.unwrap_or_else(|| template.join(who));
                let mut told = remembered.lines().collect();
                let new = unseen(&mut actions, who, &mut told, limit);
                if !new.is_empty() {
                    let previous = (new.len() - 1) / SHOWN * SHOWN;
                    told.extend(new[..previous].iter().filter_map(|s| deed(s)));
                    let note = told.into_iter().chain(new[previous..].iter().filter_map(|line| deed(line)));
                    if let Some(ready) = &mut ready {
                        ready.serialize_entry(who, &new.join("\n")).map_err(|e| e.to_string())?;
                        updates.push((who, note.collect::<Vec<_>>().join("\n")));
                    } else if indexed {
                        response.add(parts(who, new.iter().map(String::as_str)), recipients);
                        history.add(parts(who, note), recipients);
                    } else {
                        pages
                            .entry(parts(who, new.iter().map(String::as_str)))
                            .or_default()
                            .extend_from_slice(recipients);
                        notes_by_text.entry(parts(who, note)).or_default().extend_from_slice(recipients);
                    }
                } else if told.len() != remembered.lines().count() {
                    if recipients.len() > 1 {
                        notes_by_text.entry(parts(who, told.into_iter())).or_default().extend_from_slice(recipients);
                    } else {
                        updates.push((who, told.into_iter().collect::<Vec<_>>().join("\n")));
                    }
                }
            }
        }
        let answer = if let Some(ready) = ready {
            ready.end().map_err(|e| e.to_string())?;
            String::from_utf8(output).map_err(|e| e.to_string())?
        } else if indexed {
            serde_json::to_string(&response.finish()).map_err(|e| e.to_string())?
        } else {
            // An individual reply can match a shared page between two of its names.
            for names in pages.values_mut() {
                names.sort_unstable();
            }
            serde_json::to_string(&pages.into_iter().collect::<Vec<_>>()).map_err(|e| e.to_string())?
        };
        // Delivery histories can differ even when the new pages are identical.
        // Commit only after every lookup and the complete response succeeded.
        let (words, groups) = history.finish();
        for (ranges, names) in groups {
            let parts: Vec<_> = ranges
                .into_iter()
                .flat_map(|[start, count]| &words[start..start + count])
                .map(String::as_str)
                .collect();
            self.deals.remember_many(names.into_iter().map(|who| (who, parts.join(who))));
        }
        for (parts, names) in notes_by_text {
            self.deals.remember_many(names.into_iter().map(|who| (who, parts.join(who))));
        }
        self.deals.remember_many(updates.into_iter());
        Ok(answer)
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
            let new = unseen(&mut Actions::new(self.deals.read()?, self.needs.ready(["gaps"])?), who, &mut told, SHOWN);
            rested = rested.max(start.checked_sub(SAVED).unwrap_or(start)) + (start.elapsed() * REST).min(LONGEST);
            if !new.is_empty() {
                self.tell(who, told.into_iter().chain(new.iter().map(String::as_str)));
                return Ok(new.join("\n"));
            }
            // A sleeping agent needs only the stamps and the deeds it has seen.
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
