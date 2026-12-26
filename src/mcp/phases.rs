mod polls;
mod storage;
#[cfg(test)]
mod tests;
mod windows;

use super::*;
use phase_codes::{PhaseCodes, pack_phase_runs, phase_result, set_phase, smaller_runs};
use polls::window_token;
pub(super) use polls::{phase_alerts, window_group};

pub(super) struct PhaseBaseline {
    slot: Option<u8>,
    request: Value,
    page: Value,
}

pub(super) struct WindowPlan {
    key: u64,
    ids: Value,
    order: Box<[[u16; 4]]>,
}

pub(super) struct WindowPoll {
    marker: Option<deals::PhaseMarker>,
    pub(super) plan: Rc<WindowPlan>,
    repeat: usize,
    revision: String,
    token: String,
}

fn window_order(items: &[Value], size: u64, sort: bool) -> Box<[[u16; 4]]> {
    let mut order: Box<[_]> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let w = PhaseWindow::parse(item, size).unwrap();
            [i as u16, w.offset as u16, w.count as u16, w.stride as u16]
        })
        .collect();
    if sort {
        order.sort_unstable_by_key(|&[_, offset, count, stride]| (stride, count, offset % stride, offset));
    }
    order
}

pub(super) struct PhasePage {
    stable_from: usize,
    marker: Option<deals::PhaseMarker>,
    version: String,
    ids: Value,
    data: PhaseData,
    counts: Vec<(Option<&'static str>, usize)>,
}

#[derive(Clone, Copy)]
pub(super) struct PhaseWindow {
    offset: usize,
    stride: usize,
    count: usize,
}

impl PhaseWindow {
    pub(super) fn parse(item: &Value, size: u64) -> Option<Self> {
        let fields = item.as_array()?;
        let [offset, count, rest @ ..] = fields.as_slice() else { return None };
        let offset = offset.as_u64()?;
        let count = count.as_u64()?;
        let stride = match rest {
            [] => 1,
            [s] => s.as_u64()?,
            _ => return None,
        };
        if !(1..=32768).contains(&count)
            || !(1..=32768).contains(&stride)
            || offset >= size
            || (count - 1) * stride >= size - offset
        {
            return None;
        }
        Some(Self { offset: offset as usize, count: count as usize, stride: stride as usize })
    }

    fn bits<'a>(&self, bits: &'a PhaseBits) -> impl Iterator<Item = u8> + use<'a> {
        (self.offset..).step_by(self.stride).take(self.count).map(move |i| bits.get(i))
    }
}
struct PhaseBits {
    low: Vec<u64>,
    high: Vec<u64>,
}

enum PhaseData {
    Runs(Vec<(u16, u8)>),
    Bits(PhaseBits),
    Text(String),
}

pub(super) fn watch(
    m: &mut Market,
    args: &mut Value,
    session: &mut Session,
    cache: &mut RouterCache,
) -> Result<Value, String> {
    let (ledger, current) = session.watch_view(m)?;
    let repeat = args["repeat"].as_u64().unwrap_or(1) as usize;
    let totals = args["counts_only"] == true;
    let retain = repeat >= 1024 || args["ids"]["count"].as_u64().is_some_and(|n| n >= 256);
    if retain
        && let Some(saved) = &cache.baseline
        && saved.slot == session.slot
        && saved.request == *args
        && saved.page["revision"] == current
        && let Some(token) = saved.page["watch"].as_str()
        && ledger.phase_counts(token, &current).is_some_and(|(active, _)| active == token)
    {
        return Ok(saved.page.clone());
    }
    let request = retain.then(|| args.clone());
    let finish = |page: Value| {
        cache.baseline =
            request.map(|request| Box::new(PhaseBaseline { slot: session.slot, request, page: page.clone() }));
        Ok(page)
    };
    let mut phases = Vec::new();
    let mut encoded = None;
    let (watch, counts) = if let Some((prefix, digits, numbers)) = job_range(&args["ids"]) {
        encoded = (!totals).then(|| PhaseCodes::new(numbers.len()));
        let emit = |label| {
            if let Some(codes) = &mut encoded {
                codes.push(label);
            }
        };
        match numbers {
            JobNumbers::Range(seq) => ledger.watch_numbered_phases(prefix, digits, seq, &current, repeat, emit),
            gaps => ledger.watch_sparse_phases(prefix, digits, gaps.collect(), &current, repeat, emit),
        }
    } else {
        let (prefix, ids) = id_parts(&args["ids"]);
        ledger.watch_phase_block(prefix, &ids, &current, repeat, (!totals).then_some(&mut phases))
    }
    .ok_or("invalid watch block")?;
    if totals {
        return finish(json!({"day":ledger.day,"revision":current,"watch":watch,"counts":counts}));
    }
    let mut result = json!({"day":ledger.day,"revision":current,"watch":watch});
    if args["with_counts"] == true {
        result["counts"] = json!(counts);
    }
    if !args["ids"].is_array() {
        let mut codes = encoded.unwrap_or_else(|| phase_codes(phases.into_iter()));
        if repeat > 1 {
            codes.codes = codes.codes.repeat(repeat);
        }
        codes.finish(&mut result);
    } else {
        let items = args["ids"].as_array_mut().unwrap();
        for (item, phase) in items.iter_mut().zip(phases) {
            set_phase(item, phase);
        }
        result["phases"] = args["ids"].take();
    }
    finish(result)
}

pub(super) fn read(
    m: &mut Market,
    args: &mut Value,
    session: &mut Session,
    peers: (&[Session], &[Session]),
    cache: &mut RouterCache,
    revision: &mut Option<String>,
) -> Result<Value, String> {
    let runs = args["runs"] == true;
    let expected = args["revision"].as_str().unwrap_or_default();
    let repeat = args["repeat"].as_u64().unwrap_or(1) as usize;
    let poll = args["ids"]["poll"].as_str();
    if poll.is_some() || args["ids"]["count"].as_u64().is_some_and(|n| n >= 256 || args["windows"].is_array()) {
        let retained = if let Some(token) = poll {
            Some(
                session
                    .window_poll
                    .as_deref()
                    .filter(|p| p.token == token)
                    .ok_or("window_expired: resend original phases windows")?,
            )
        } else {
            None
        };
        let mut version = None;
        let ledger = snapshot(m, if expected.is_empty() { "latest" } else { expected }, &mut version)?;
        let version = version.unwrap();
        if let Some(saved) = retained
            && saved.revision == version
        {
            return Ok(json!({"day":ledger.day,"revision":version,"poll":saved.token,"unchanged":true}));
        }
        let ids = retained.map_or(&args["ids"], |p| &p.plan.ids);
        let repeat = retained.map_or(repeat, |p| p.repeat);
        let keep = args["retain"] == true;
        let windows = args["windows"].as_array();
        let page = &mut cache.phases;
        let totals = args["counts_only"] == true;
        let window = page
            .as_ref()
            .filter(|p| p.version == version && ((windows.is_none() && retained.is_none()) || p.ids == *ids))
            .and_then(|p| p.window(ids));
        let changes = if window.is_none() {
            let matches = (args["delta"] == true || args["delta"] == "runs")
                && retained.is_some_and(|p| page.as_ref().is_some_and(|prev| prev.version == p.revision));
            PhasePage::refresh_range(page, ledger, &version, ids)?.filter(|_| matches)
        } else {
            None
        };
        let saved = page.as_ref().unwrap();
        let order = windows.map(|items| window_order(items, ids["count"].as_u64().unwrap(), keep || saved.slide()));
        let mut result = if let Some(poll) = retained {
            saved.poll_rows(ledger.day, poll, changes.as_deref(), args["delta"] == "runs")
        } else if let Some(plan) = order.as_deref() {
            saved.rows(ledger.day, repeat, plan)
        } else if runs {
            saved.render_runs(ledger.day, repeat, window.flatten())
        } else {
            saved.render(ledger.day, repeat, totals, window.flatten())
        };
        if keep || retained.is_some() {
            let binding = retained.map_or_else(|| deals::hash(&serde_json::to_vec(args).unwrap()), |p| p.token.clone());
            let token = window_token(session.slot, &version, &binding);
            result["poll"] = Value::String(token.clone());
            result["revision"] = Value::String(version.clone());
            let marker = session.slot.map(|_| ledger.phase_marker());
            if let Some(order) = order {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut hasher = DefaultHasher::new();
                order.as_flattened().hash(&mut hasher);
                let key = hasher.finish();
                let plan = peers
                    .0
                    .iter()
                    .chain(peers.1)
                    .filter_map(|s| s.window_poll.as_ref().map(|p| &p.plan))
                    .find(|p| p.key == key && p.order == order && p.ids == *ids)
                    .cloned()
                    .unwrap_or_else(|| Rc::new(WindowPlan { key, ids: ids.clone(), order }));
                session.window_poll = Some(Box::new(WindowPoll { plan, repeat, revision: version, token, marker }));
            } else {
                let poll = session.window_poll.as_mut().unwrap();
                poll.token = token;
                poll.marker = marker;
                poll.revision = version;
            }
        } else if !expected.is_empty() {
            result["revision"] = Value::String(version);
        }
        return Ok(result);
    }
    let ledger = snapshot(m, expected, revision)?;
    let mut phase = ledger.phase_labels();
    let counts = args["counts_only"] == true;
    if let Some((prefix, mut ids)) = compact_jobs(&args["ids"]) {
        let mut buffer = prefix.to_owned();
        let labels = std::iter::from_fn(|| ids.next().map(|id| phase(lookup_id(&mut buffer, prefix, id))));
        Ok(phase_result(ledger.day, labels, counts, repeat, runs))
    } else if counts || runs {
        let labels = args["ids"].as_array().unwrap().iter().map(|id| phase(id.as_str().unwrap()));
        Ok(phase_result(ledger.day, labels, counts, repeat, runs))
    } else {
        let items = args["ids"].as_array_mut().unwrap();
        for item in &mut *items {
            set_phase(item, phase(item.as_str().unwrap()));
        }
        let mut result = json!({"day":ledger.day});
        result["phases"] = args["ids"].take();
        Ok(result)
    }
}
