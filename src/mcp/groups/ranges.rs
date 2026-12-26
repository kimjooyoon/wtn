use super::*;

pub(super) fn disjoint_candidates(plans: &[Value]) -> bool {
    disjoint_ranges(plans.iter().map(|plan| &plan["candidates"]))
}

pub(in crate::mcp) fn disjoint_ranges<'a>(ranges: impl ExactSizeIterator<Item = &'a Value>) -> bool {
    let mut prefix = None;
    let mut bounds = Vec::with_capacity(ranges.len());
    let mut common = None;
    for range in ranges {
        let Some((name, _, mut numbers)) = job_range(range) else { return false };
        if *prefix.get_or_insert(name) != name {
            return false;
        }
        let last = numbers.maximum().unwrap();
        let first = numbers.next().unwrap();
        let step = range["step"].as_u64().unwrap_or(1) as u32;
        if *common.get_or_insert(step) != step {
            common = Some(1);
        }
        bounds.push((first, last));
    }
    bounds.sort_unstable();
    if bounds.windows(2).all(|pair| pair[0].1 < pair[1].0) {
        return true;
    }
    let Some(step @ 2..) = common else { return false };
    bounds.sort_unstable_by_key(|&(start, _)| (start % step, start));
    bounds.windows(2).all(|p| p[0].0 % step != p[1].0 % step || p[0].1 < p[1].0)
}

pub(super) fn group_overlaps<'a>(events: impl ExactSizeIterator<Item = &'a str> + Clone, jobs: usize) -> bool {
    if jobs > 2 * events.len() {
        let mut bounds = Vec::with_capacity(events.len());
        for text in events.clone() {
            let mut names = published_ids(text);
            let Some(first) = names.next() else { continue };
            let mut low = first;
            let mut high = first;
            for id in names {
                if id < low {
                    low = id;
                } else if id > high {
                    high = id;
                }
            }
            if bounds.last().is_some_and(|&(start, end)| low <= end && start <= high) {
                break;
            }
            bounds.push((low, high));
        }
        if bounds.len() == events.len() {
            bounds.sort_unstable();
            if bounds.windows(2).all(|w| w[0].1 < w[1].0) {
                return false;
            }
        }
    }
    let mut ids = Vec::with_capacity(jobs);
    for text in events {
        ids.extend(published_ids(text));
    }
    ids.sort_unstable();
    ids.windows(2).any(|w| w[0] == w[1])
}

pub(super) fn sparse_group(ledger: &deals::Ledger, who: &str, plans: &[Value]) -> Option<Vec<u32>> {
    let sample = &plans.first()?["candidates"];
    let prefix = sample["prefix"].as_str()?;
    let width = sample["first"].as_str()?.len();
    let mut count = 0;
    for plan in plans {
        let ids = &plan["candidates"];
        if ids["prefix"] != prefix || ids["first"].as_str()?.len() != width {
            return None;
        }
        count += if let Some(gaps) = ids["gaps"].as_str() {
            2 + gaps.bytes().filter(|&b| b == b' ').count()
        } else {
            ids["count"].as_u64()? as usize
        };
    }
    if count < 4096 {
        return None;
    }
    let mut active = Vec::new();
    ledger.visit_proof_ids_below(who, count / 32, |id| {
        if let Some(suffix) = id.strip_prefix(prefix)
            && suffix.len() == width
            && suffix.as_bytes()[0].is_ascii_digit()
            && let Ok(n) = suffix.parse::<u32>()
        {
            active.push(n);
        }
    })?;
    active.sort_unstable();
    Some(active)
}

pub(in crate::mcp) fn selected_numbers<'a>(
    mut numbers: JobNumbers<'a>,
    active: Option<&'a [u32]>,
    ids: &Value,
) -> impl Iterator<Item = u32> + use<'a> {
    let mut subset = active.map(|ids_in_market| {
        let first = ids["first"].as_str().unwrap().parse::<u32>().unwrap();
        let last = numbers.maximum().unwrap();
        let step = ids["step"].as_u64().unwrap_or(1) as u32;
        let start = ids_in_market.partition_point(|&n| n < first);
        let end = ids_in_market.partition_point(|&n| n <= last);
        (first, step, ids_in_market[start..end].iter().copied().peekable())
    });
    std::iter::from_fn(move || {
        let Some((first, step, hits)) = &mut subset else { return numbers.next() };
        if matches!(numbers, JobNumbers::Range(_)) {
            return hits.find(|n| (n - *first).is_multiple_of(*step));
        }
        loop {
            hits.peek()?;
            let n = numbers.next()?;
            while *hits.peek()? < n {
                hits.next();
            }
            if hits.peek() == Some(&n) {
                return hits.next();
            }
        }
    })
}

#[derive(PartialEq)]
pub(in crate::mcp) struct RangeReview {
    pub(in crate::mcp) maker: Rc<str>,
    pub(in crate::mcp) position: usize,
    pub(in crate::mcp) facts: BatchTotals,
    pub(in crate::mcp) lowest: u64,
}

pub(super) fn reviewed_ranges<'a>(
    sessions: &'a [Session],
    plans: &[Value],
    who: &str,
    revision: &str,
) -> Option<Vec<&'a Prepared>> {
    let mut origin = None;
    let mut matches = Vec::with_capacity(plans.len());
    for (position, plan) in plans.iter().enumerate() {
        let limit = plan["limit"].as_u64().unwrap_or(10) as usize;
        let unit = plan["unit_cost"].as_u64()?;
        let (batch, maker) = sessions.iter().find_map(|session| {
            let batch = session.pending.as_deref()?;
            let range = batch.events.range.as_ref()?;
            let checked = range.review.as_ref()?;
            (checked.position == position
                && checked.facts.count <= limit
                && unit < checked.lowest
                && batch.revision == revision
                && checked.maker.as_ref() == who
                && origin.is_none_or(|prior| Rc::ptr_eq(prior, &checked.maker))
                && wtn::same_job_ids(&plan["candidates"], &range.ids))
            .then_some((batch, &checked.maker))
        })?;
        origin = Some(maker);
        matches.push(batch);
    }
    Some(matches)
}
