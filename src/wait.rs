use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::ControlFlow;
use std::os::unix::process::parent_id;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::market::{Actions, Market, SHOWN};

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod signal;

const REST: u32 = 30;

const LONGEST: Duration = Duration::from_secs(1);

const SAVED: Duration = Duration::from_secs(10);

const PAUSE: Duration = Duration::from_millis(5);

const LOOKED_AT: usize = 1000;
const DRAIN_LINES: usize = 1000 * SHOWN;
const DRAIN_BYTES: usize = 2 * 1024 * 1024;

fn deed(line: &str) -> Option<&str> {
    let line = if line.starts_with("# add ") || line.starts_with("# give ") { &line[2..] } else { line };
    line.split(" #").next().filter(|deed| !deed.starts_with('#') && !deed.is_empty())
}

fn history_keys(note: &str) -> Vec<&str> {
    let mut keys: Vec<_> = note.lines().collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

fn unseen(
    actions: &mut Actions<'_>,
    who: &str,
    told: &mut Vec<&str>,
    mut limit: usize,
    mut pack: Option<&mut Packed>,
) -> Vec<lines::Name> {
    let mut live = vec![false; told.len()];
    let mut remaining = told.len();
    let mut new = Vec::<lines::Name>::new();
    let mut earlier = lines::Table::default();
    let mut bytes = 0;
    let _ = actions.for_agent(who, LOOKED_AT, Some(told), |action| {
        for line in action.lines() {
            let Some(key) = deed(line) else { continue };
            if let Ok(i) = told.binary_search(&key) {
                if !std::mem::replace(&mut live[i], true) {
                    remaining -= 1;
                }
            } else if new.len() < limit && earlier.find(key, |i| deed(&new[i as usize]) == Some(key)).is_none() {
                bytes += line.len() + 1;
                if let Some(out) = &mut pack {
                    out.push(line);
                    new.push(key.into());
                } else {
                    new.push(line.into());
                }
                if new.len() < limit && new.len().is_multiple_of(SHOWN) {
                    if limit == DRAIN_LINES && bytes >= DRAIN_BYTES {
                        limit = new.len();
                    } else {
                        for row in &new[new.len() - SHOWN..] {
                            earlier.push(deed(row).unwrap());
                        }
                    }
                }
            }
        }
        if new.len() == limit && remaining == 0 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    });
    if remaining != 0 {
        let mut live = live.into_iter();
        told.retain(|_| live.next().unwrap());
    }
    new
}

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
    let mut rest = note;
    for (i, part) in template.iter().enumerate() {
        if i != 0 {
            let Some(tail) = rest.strip_prefix(who) else { return false };
            rest = tail;
        }
        let Some(tail) = rest.strip_prefix(part.as_str()) else { return false };
        rest = tail;
    }
    rest.is_empty()
}

type Ranges = Vec<[usize; 2]>;
type Groups<'a> = Vec<(Ranges, Vec<&'a str>)>;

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

fn record_page<'a>(told: &mut Vec<&'a str>, new: &'a [lines::Name]) {
    if new.is_empty() {
        return;
    }
    let previous = (new.len() - 1) / SHOWN * SHOWN;
    if previous != 0 {
        told.extend(new[..previous].iter().filter_map(|s| deed(s)));
        told.sort_unstable();
        told.dedup();
    }
    told.extend(new[previous..].iter().filter_map(|line| deed(line)));
}

struct OrderedIds(String);

impl serde::Serialize for OrderedIds {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let ids = self.0.split(' ');
        if let Some(range) = wtn::ordered_range(ids.clone()) {
            return range.serialize(serializer);
        }
        serializer.collect_seq(ids)
    }
}

enum Row {
    Literal(String),
    Run(&'static str, OrderedIds, String),
}

impl serde::Serialize for Row {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Literal(line) => serializer.serialize_str(line),
            Self::Run(prefix, ids, suffix) if !ids.0.contains(' ') => {
                serializer.collect_str(&format_args!("{prefix}{}{suffix}", ids.0))
            }
            Self::Run(prefix, ids, suffix) => (prefix, ids, suffix).serialize(serializer),
        }
    }
}

#[derive(Default)]
struct Packed {
    rows: Vec<Row>,
}

impl Packed {
    fn push(&mut self, line: &str) {
        for prefix in ["# give ", "# add prove ", "read ", "buy ", "why "] {
            if let Some(rest) = line.strip_prefix(prefix) {
                let (id, suffix) = rest.split_at(rest.find(' ').unwrap_or(rest.len()));
                if let Some(Row::Run(head, ids, tail)) = self.rows.last_mut()
                    && *head == prefix
                    && tail == suffix
                {
                    ids.0.push(' ');
                    ids.0.push_str(id);
                } else {
                    self.rows.push(Row::Run(prefix, OrderedIds(id.into()), suffix.into()));
                }
                return;
            }
        }
        self.rows.push(Row::Literal(line.into()));
    }
}

#[derive(Default)]
pub(crate) struct Idle {
    folder: Option<Box<std::path::Path>>,
    keys: Vec<[u8; 32]>,
}

impl Idle {
    pub(crate) fn at(folder: &str) -> Self {
        Self { folder: Some(std::path::Path::new(folder).into()), ..Self::default() }
    }

    fn key(deals: &str, needs: &str, who: &str, history: &str) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for field in [deals, needs, who, history] {
            hash.update(field.len().to_le_bytes());
            hash.update(field.as_bytes());
        }
        hash.finalize().into()
    }

    fn pending<'a>(
        &mut self,
        key: [u8; 32],
        actions: &mut Actions<'_>,
        who: &str,
        remembered: &'a str,
        limit: usize,
        pack: Option<&mut Packed>,
    ) -> Option<(Vec<&'a str>, Vec<lines::Name>)> {
        if self.keys.contains(&key) {
            return None;
        }
        let mut told = history_keys(remembered);
        let new = unseen(actions, who, &mut told, limit, pack);
        if new.is_empty() && told.len() == remembered.lines().count() {
            self.insert(key);
            return None;
        }
        Some((told, new))
    }

    fn insert(&mut self, key: [u8; 32]) {
        if self.keys.len() <= u8::MAX as usize {
            self.keys.push(key);
        } else {
            self.keys[usize::from(key[0])] = key;
        }
    }
}

impl Market {
    pub fn drain(&mut self, who: &str) -> Result<String, String> {
        if !wtn::id_word(who) {
            return Err("poll-drain requires one name".into());
        }
        let remembered = self.deals.remembered(who);
        let (ledger, deals) = self.deals.read_versioned()?;
        let (document, needs) = self.needs.ready_versioned(["gaps"])?;
        let key = Idle::key(&deals, &needs, who, &remembered);
        let mut actions = Actions::new(ledger, document);
        let mut pack = Packed::default();
        let Some((mut told, new)) =
            self.idle.pending(key, &mut actions, who, &remembered, DRAIN_LINES, Some(&mut pack))
        else {
            return Ok("[]".into());
        };
        let answer = serde_json::to_string(&pack.rows).map_err(|e| e.to_string())?;
        drop(pack);
        record_page(&mut told, &new);
        self.deals.remember(who, &told.join("\n"));
        Ok(answer)
    }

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
        let mut output = Vec::new();
        let mut json = serde_json::Serializer::new(&mut output);
        let mut ready = (!grouped).then(|| json.serialize_map(None)).transpose().map_err(|e| e.to_string())?;
        let mut pages = BTreeMap::<_, Vec<&str>>::new();
        let mut notes_by_text = BTreeMap::<_, Vec<&str>>::new();
        let mut response = Index::default();
        let mut history = Index::default();
        let mut updates = Vec::new();
        let read_note = self.deals.note_reader();
        let mut names = names.into_iter();
        while names.len() != 0 {
            let mut notes = Vec::new();
            let mut bytes = 0;
            let mut template = Vec::new();
            let share = grouped && names.len() > 1;
            for who in names.by_ref().take(64) {
                let note = read_note(who);
                let size = note.capacity();
                let first = template.is_empty();
                let repeated = share && size < 128 * 1024 && same_history(&mut template, who, &note);
                if first || !repeated {
                    bytes += size;
                }
                notes.push((who, (!repeated).then_some(note)));
                if bytes >= 128 * 1024 {
                    break;
                }
            }
            let (ledger, deals) = self.deals.read_versioned()?;
            let (document, needs) = self.needs.ready_versioned(["gaps"])?;
            let mut actions = Actions::new(ledger, document);
            let ((fresh, mixed), prior) = if grouped {
                let fresh = notes.iter().filter_map(|(who, note)| (note.as_deref() == Some("")).then_some(*who));
                let prior = notes.iter().filter_map(|(who, note)| note.is_none().then_some(*who));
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
                let key = Idle::key(&deals, &needs, who, &remembered);
                let Some((mut told, new)) = self.idle.pending(key, &mut actions, who, &remembered, limit, None) else {
                    continue;
                };
                if !new.is_empty() {
                    record_page(&mut told, &new);
                    if let Some(ready) = &mut ready {
                        ready.serialize_entry(who, &new.join("\n")).map_err(|e| e.to_string())?;
                    } else if indexed {
                        response.add(parts(who, new.iter().map(lines::Name::as_str)), recipients);
                    } else {
                        pages
                            .entry(parts(who, new.iter().map(lines::Name::as_str)))
                            .or_default()
                            .extend_from_slice(recipients);
                    }
                    if !share {
                        updates.push((who, told.join("\n")));
                    } else if indexed {
                        history.add(parts(who, told.into_iter()), recipients);
                    } else {
                        notes_by_text.entry(parts(who, told.into_iter())).or_default().extend_from_slice(recipients);
                    }
                } else if recipients.len() > 1 {
                    notes_by_text.entry(parts(who, told.into_iter())).or_default().extend_from_slice(recipients);
                } else {
                    updates.push((who, told.join("\n")));
                }
            }
        }
        let answer = if let Some(ready) = ready {
            ready.end().map_err(|e| e.to_string())?;
            String::from_utf8(output).map_err(|e| e.to_string())?
        } else if indexed {
            serde_json::to_string(&response.finish()).map_err(|e| e.to_string())?
        } else {
            for names in pages.values_mut() {
                names.sort_unstable();
            }
            serde_json::to_string(&pages.into_iter().collect::<Vec<_>>()).map_err(|e| e.to_string())?
        };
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

    pub fn recover(&mut self, names: &str) -> Result<String, String> {
        let names: BTreeSet<_> = names.split_whitespace().collect();
        if names.is_empty() {
            return Err("recover needs at least one name".into());
        }
        let mut actions = Actions::new(self.deals.read()?, self.needs.ready(["gaps"])?);
        let mut ready = BTreeMap::new();
        for who in names {
            if !wtn::id_word(who) {
                ready.insert(who, lines::json!({"error":"no_name"}));
                continue;
            }
            let mut lines = Vec::new();
            _ = actions.for_agent(who, SHOWN, None, |line| {
                lines.push(line);
                ControlFlow::Continue(())
            });
            let text = lines.join("\n");
            if text.lines().any(|line| deed(line).is_some()) {
                ready.insert(who, text.into());
            }
        }
        serde_json::to_string(&ready).map_err(|e| e.to_string())
    }

    pub fn tell<'a>(&mut self, who: &str, told: impl Iterator<Item = &'a str>) {
        self.deals.remember(who, &told.filter_map(deed).collect::<Vec<_>>().join("\n"));
    }

    pub fn wait(&mut self, argument: &str) -> Result<String, String> {
        let (who, seconds) = argument.split_once(' ').unwrap_or((argument, ""));
        let seconds = Some(seconds.trim()).filter(|seconds| !seconds.is_empty());
        let seconds = seconds.map(|s| s.parse().map_err(|_| format!("{s} isn't a number of seconds"))).transpose()?;
        let end = seconds
            .map(|seconds| Instant::now().checked_add(Duration::from_secs(seconds)).ok_or("too many seconds"))
            .transpose()?;
        let parent = parent_id();
        let remembered = self.deals.remembered(who);
        let mut told = history_keys(&remembered);
        let mut rested = Instant::now().checked_sub(SAVED).unwrap_or_else(Instant::now);
        loop {
            let stamps = (self.needs.stamp()?, self.deals.stamp()?);
            let start = Instant::now();
            if who.is_empty() {
                return Err("next needs a name".into());
            }
            let new =
                unseen(&mut Actions::new(self.deals.read()?, self.needs.ready(["gaps"])?), who, &mut told, SHOWN, None);
            rested = rested.max(start.checked_sub(SAVED).unwrap_or(start)) + (start.elapsed() * REST).min(LONGEST);
            if !new.is_empty() {
                self.tell(who, told.into_iter().chain(new.iter().map(lines::Name::as_str)));
                return Ok(new.join("\n"));
            }
            self.needs.reopen();
            self.deals.reopen();
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let signal = self
                .idle
                .folder
                .as_deref()
                .filter(|_| end.is_none_or(|deadline| Instant::now() < deadline))
                .and_then(signal::Signal::arm);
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
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if now >= rested
                    && let Some(watch) = &signal
                {
                    match watch.wait(end.map_or(LONGEST, |end| end - now)) {
                        Some(true) if end.is_none_or(|t| Instant::now() < t) && parent_id() == parent => break,
                        Some(_) => continue,
                        None => {}
                    }
                }
                let pause = rested.saturating_duration_since(now).max(PAUSE);
                sleep(end.map_or(pause, |end| pause.min(end - now)));
            }
        }
    }
}

#[test]
fn drain_preserves_literals_duplicates_and_conditions() {
    let mut pack = Packed::default();
    for line in [
        "# give 가나다 ann TEXT # 설명",
        "# give 가나다 ann TEXT # 설명",
        "# give t ann TEXT # 설명",
        "add cancel x",
        "read foo",
    ] {
        pack.push(line);
    }
    assert_eq!(
        serde_json::to_value(pack.rows).unwrap(),
        serde_json::json!([["# give ", ["가나다", "가나다", "t"], " ann TEXT # 설명"], "add cancel x", "read foo"])
    );
}

#[test]
fn drain_keeps_escaped_ids_and_run_boundaries() {
    let mut pack = Packed::default();
    for line in [
        r#"read path\a # "x""#,
        r#"read path\b # "x""#,
        "read 한글 # 조건",
        "why 한글 # 조건",
        "why 나 # 조건",
        "add cancel x",
        "why 다 # 조건",
        "buy a",
        "buy b",
    ] {
        pack.push(line);
    }
    let wire = serde_json::to_string(&pack.rows).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&wire).unwrap(),
        serde_json::json!([
            ["read ", [r"path\a", r"path\b"], r#" # "x""#],
            "read 한글 # 조건",
            ["why ", ["한글", "나"], " # 조건"],
            "add cancel x",
            "why 다 # 조건",
            ["buy ", ["a", "b"], ""]
        ])
    );
}

#[test]
fn idle_drain_bounds_storage_and_checks_the_whole_key() {
    let mut idle = Idle::default();
    for byte in 0..=u8::MAX {
        idle.insert([byte; 32]);
    }
    let mut next = [7; 32];
    next[31] = 8;
    assert!(!idle.keys.contains(&next));
    idle.insert(next);
    assert_eq!(idle.keys.len(), 256);
    assert!(idle.keys.contains(&next));
    assert!(!idle.keys.contains(&[7; 32]));
    assert!(idle.keys.contains(&[8; 32]));
    assert_ne!(Idle::key("d", "n", "ab", "c"), Idle::key("d", "n", "a", "bc"));
}

#[test]
fn shared_history_requires_exact_substitution() {
    let mut template = Vec::new();
    let first = "give ann.task ann TEXT\nadd prove t ann 내용";
    assert!(same_history(&mut template, "ann", first));
    let next = "give ann.task 영 TEXT\nadd prove t 영 내용";
    assert!(same_history(&mut template, "영", next));
    for bad in [
        next.replace("ann.task", "영.task"),
        next.replace("t 영", "t 영희"),
        next.replace("내용", "내역"),
        next.replace("TEXT", "TExT"),
        format!("{next}\n"),
        next.lines().next().unwrap().into(),
    ] {
        assert!(!same_history(&mut template, "영", &bad));
    }
}
