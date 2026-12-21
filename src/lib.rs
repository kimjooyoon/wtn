//! Market activity shared by local agents and validating nodes.

pub mod job_ids;
pub use job_ids::same_job_ids;

/// Settled work for one payer. Named transfers and zero-value settlements never count as purchases.
pub fn usage(ledger: &deals::Ledger, payer: &str) -> serde_json::Value {
    ledger.usage(payer)
}

use serde::Serialize;
use serde_json::{Value, json};

/// Price a `reuse_costs` curve without allocating. Pass the returned cumulative
/// totals in order, optionally truncated to a smaller job limit. Adjacent
/// differences from zero must be positive and nonincreasing. Returns the
/// count and total earned before costs for rewards strictly above `unit`.
pub fn profitable_prefix(totals: &[u64], unit: u64) -> (usize, u64) {
    let sum = |count: usize| if count == 0 { 0 } else { totals[count - 1] };
    let (mut low, mut high) = (0, totals.len());
    while low < high {
        let mid = (low + high) / 2;
        if totals[mid] - sum(mid) > unit {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    (low, sum(low))
}

/// Largest integer unit cost leaving a nonempty profitable prefix with
/// at least `minimum` margin. Use the same cumulative curve as `profitable_prefix`.
/// None means that even zero cost cannot meet the requirement.
pub fn unit_cost_ceiling(totals: &[u64], minimum: u64) -> Option<u64> {
    let target = minimum.max(1);
    if *totals.last()? < target {
        return None;
    }
    // At the nth payout, the first n orders leave S[n] - n * payout[n].
    // This increases monotonically as payouts fall. Find the last prefix
    // whose marginal order must still be profitable to reach the target.
    let (mut low, mut high) = (0, totals.len());
    while low < high {
        let mid = (low + high) / 2;
        let reward = totals[mid] - if mid == 0 { 0 } else { totals[mid - 1] };
        if totals[mid] - (mid as u64 + 1) * reward < target {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    Some((totals[low - 1] - target) / low as u64)
}

#[test]
fn ceiling_matches_every_integer_price_on_small_curves() {
    for code in 0..6usize.pow(5) {
        let mut rewards: Vec<_> = (0..5).map(|i| (code / 6usize.pow(i) % 6) as u64).filter(|n| *n > 0).collect();
        rewards.sort_unstable_by(|a, b| b.cmp(a));
        let mut sum = 0;
        let totals: Vec<_> = rewards
            .iter()
            .map(|r| {
                sum += r;
                sum
            })
            .collect();
        for minimum in 0..=sum + 1 {
            let expected = (0..=5).rev().find(|&unit| {
                let margin: u64 = rewards.iter().map(|v| v.saturating_sub(unit)).sum();
                margin > 0 && margin >= minimum
            });
            assert_eq!(unit_cost_ceiling(&totals, minimum), expected, "{rewards:?} {minimum}");
        }
    }
    assert_eq!(unit_cost_ceiling(&[u64::MAX], 0), Some(u64::MAX - 1));
    assert_eq!(unit_cost_ceiling(&[u64::MAX - 1, u64::MAX], u64::MAX), Some(0));
}

/// Whether a string is one nonempty MCP identifier word, before length and ledger checks.
pub fn id_word(s: &str) -> bool {
    if s.is_ascii() {
        return !s.is_empty() && s.bytes().all(|b| (b'!'..=b'~').contains(&b) && !matches!(b, b'#' | b'"'));
    }
    !s.contains(['#', '"']) && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Encode a sufficiently long ascending arithmetic sequence of job IDs without
/// changing order or padding. Returns None for irregular or oversized sequences.
pub fn ordered_range<'a>(ids: impl Iterator<Item = &'a str>) -> Option<Value> {
    numeric_ids(ids, false)
}

fn numeric_ids<'a>(mut ids: impl Iterator<Item = &'a str>, allow_gaps: bool) -> Option<Value> {
    let size = ids.size_hint().0.min(1024);
    let head = ids.next()?;
    let width = head.bytes().rev().take(9).take_while(u8::is_ascii_digit).count();
    let (prefix, first) = head.split_at(head.len() - width);
    if head.len() > lines::events::LONG_NAME || (!prefix.is_empty() && !id_word(prefix)) {
        return None;
    }
    let mut previous = first.parse::<u32>().ok()?;
    let mut count = 1;
    let mut step = 0;
    let mut grow = false;
    let mut gaps = String::new();
    for id in ids {
        if count == 32768 || id.len() > lines::events::LONG_NAME {
            return None;
        }
        let digits = id.strip_prefix(prefix)?;
        if !(width..=9).contains(&digits.len()) || !digits.as_bytes()[0].is_ascii_digit() {
            return None;
        }
        if digits.len() > width {
            if digits.starts_with('0') {
                return None;
            }
            grow = true;
        }
        let n = digits.parse::<u32>().ok()?;
        let delta = n.checked_sub(previous)?;
        if delta == 0 {
            return None;
        }
        if !gaps.is_empty() || (count > 1 && delta != step) {
            if !allow_gaps {
                return None;
            }
            let mut buffer = itoa::Buffer::new();
            if gaps.is_empty() {
                // Only materialize the constant run once a different step appears.
                gaps.reserve(2 * size);
                let initial = buffer.format(step);
                for _ in 1..count {
                    gaps.push_str(initial);
                    gaps.push(' ');
                }
            } else {
                gaps.push(' ');
            }
            gaps.push_str(buffer.format(delta));
        }
        step = delta;
        previous = n;
        count += 1;
    }
    if (count - 1) * (head.len() + 1) < 80 {
        return None;
    }
    if !gaps.is_empty() {
        // The unchanged first ID is split between prefix and first. Bound
        // the object overhead against the remaining array items.
        if gaps.len() + 48 >= (count - 1) * (head.len() + 3) {
            return None;
        }
        let mut range = json!({"prefix":prefix,"first":first});
        range["gaps"] = Value::String(gaps);
        return Some(range);
    }
    let mut range = json!({"prefix":prefix,"first":first,"count":count});
    if step != 1 {
        range["step"] = json!(step);
    }
    if grow {
        range["grow"] = json!(true);
    }
    Some(range)
}

/// Serialize MCP candidates as an exact numeric range or gap list when smaller, otherwise
/// serialize the original strings in order. The server still validates the plan.
pub struct Candidates<'a, T>(pub &'a [T]);

impl<T: AsRef<str>> Serialize for Candidates<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let ids = self.0.iter().map(AsRef::as_ref);
        if self.0.len() <= 1024
            && let Some(range) = numeric_ids(ids.clone(), true)
        {
            return range.serialize(serializer);
        }
        serializer.collect_seq(ids)
    }
}

#[test]
fn candidates_keep_every_gap_when_the_last_step_changes() {
    for step in [1, 9, 10, 99, 100, 99999] {
        let mut ids = (0..1023).map(|i| format!("job-{:09}", i * step)).collect::<Vec<_>>();
        let last = 999_999_999 - step * 1022;
        ids.push("job-999999999".into());
        let packed = serde_json::to_value(Candidates(&ids)).unwrap();
        assert_eq!(packed["gaps"], format!("{}{last}", format!("{step} ").repeat(1022)));
        assert!(ordered_range(ids.iter().map(String::as_str)).is_none());
        ids[1023] = ids[1022].clone();
        assert_eq!(serde_json::to_value(Candidates(&ids)).unwrap(), json!(ids));
    }
}

#[test]
fn id_words_keep_the_same_character_rules() {
    assert!(!id_word(""));
    for c in (0..=255).filter_map(char::from_u32).chain(['한', '🦀', '\u{2003}', '\u{2028}', '\u{3000}']) {
        let valid = !matches!(c, '#' | '"') && !c.is_whitespace() && !c.is_control();
        for word in [c.to_string(), format!("job{c}7"), format!("주문{c}7")] {
            assert_eq!(id_word(&word), valid);
        }
    }
}

/// Maximum cost of one earnings batch.
pub const MAX_BATCH_COST: u64 = 32_768_000_000_000;

fn cost_text(costs: &[u64], capacity: usize) -> Value {
    let mut text = String::with_capacity(capacity);
    let mut buf = itoa::Buffer::new();
    for &v in costs {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(buf.format(v));
    }
    Value::String(text)
}

/// Build one earnings_fork target for slots sharing a full local cost table.
/// Each pair is (slot, rotation). Discover support via targets.items.properties.slots.
pub fn earnings_shared_target(slots: &[(u8, u8)], costs: &[u64]) -> Result<Value, &'static str> {
    if !(1..=255).contains(&slots.len())
        || !(1..=256).contains(&costs.len())
        || costs.iter().any(|&v| v > MAX_BATCH_COST)
    {
        return Err("need 1..255 slots and 1..256 bounded costs");
    }
    let mut item = json!({});
    item["slots"] = slot_text(slots, costs.len())?;
    item["costs"] = cost_text(costs, costs.len() * 6);
    Ok(item)
}

fn slot_text(slots: &[(u8, u8)], rows: usize) -> Result<Value, &'static str> {
    let mut seen = [false; 256];
    let mut text = String::with_capacity(slots.len() * 8);
    let mut buf = itoa::Buffer::new();
    for &(slot, rotate) in slots {
        if std::mem::replace(&mut seen[usize::from(slot)], true) || usize::from(rotate) >= rows {
            return Err("need distinct slots and rotations below the row count");
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(buf.format(slot));
        text.push(':');
        text.push_str(buf.format(rotate));
    }
    Ok(text.into())
}

#[test]
fn earnings_shared_target_keeps_slot_order_and_bounds() {
    assert_eq!(
        earnings_shared_target(&[(255, 1), (0, 0)], &[0, MAX_BATCH_COST]).unwrap(),
        json!({"slots":"255:1 0:0","costs":"0 32768000000000"})
    );
    for slots in [vec![], vec![(0, 1)], vec![(0, 0), (0, 0)], (0..=255).map(|i| (i, 0)).collect()] {
        assert!(earnings_shared_target(&slots, &[7]).is_err());
    }
    for costs in [vec![], vec![MAX_BATCH_COST + 1], vec![0; 257]] {
        assert!(earnings_shared_target(&[(1, 0)], &costs).is_err());
    }
    assert!(earnings_shared_target(&[(0, 255)], &[1; 256]).is_ok());
}

/// Build earnings_fork targets on routers supporting slots and string patches.
/// Each tuple is (slot, rotation, final local costs). Equal tables can be grouped
/// across intervening slots, so match returned watches by slot, not position.
pub fn earnings_fork_targets(source: &[u64], targets: &[(u8, u8, &[u64])]) -> Result<Vec<Value>, &'static str> {
    if !(1..=255).contains(&targets.len()) || !(1..=256).contains(&source.len()) {
        return Err("need 1..255 targets and 1..256 rows");
    }
    // At most 255 targets, so every input index fits below the end marker.
    // Build chains backwards to preserve both group and member order.
    const END: u8 = u8::MAX;
    let mut heads = std::collections::BTreeMap::new();
    let mut next = [END; 255];
    let mut seen = [false; 256];
    for (i, &(slot, rotate, costs)) in targets.iter().enumerate().rev() {
        if costs.len() != source.len() || usize::from(rotate) >= source.len() {
            return Err("need matching rows and a rotation below the row count");
        }
        if std::mem::replace(&mut seen[usize::from(slot)], true) {
            return Err("need distinct slots");
        }
        next[i] = heads.insert(costs, i as u8).unwrap_or(END);
    }

    let mut out = Vec::with_capacity(heads.len());
    drop(heads);
    let mut members = [(0, 0); 255];
    for (i, &(slot, rotate, costs)) in targets.iter().enumerate() {
        if !seen[usize::from(slot)] {
            continue;
        }
        if next[i] == END {
            out.push(earnings_target_packed(slot, rotate.into(), source, costs)?);
            continue;
        }
        let mut count = 0;
        let mut at = i as u8;
        while at != END {
            let (slot, rotate, _) = targets[usize::from(at)];
            seen[usize::from(slot)] = false;
            members[count] = (slot, rotate);
            count += 1;
            at = next[usize::from(at)];
        }
        let slots = &members[..count];
        let start = out.len();
        // Compare wire sizes without serializing either alternative. Commas
        // between items cancel spaces between pairs. Every saving is positive.
        let fixed = r#"{"slots":"","costs":""}"#.len()
            + costs.iter().map(|&v| v.max(1).ilog10() as usize + 2).sum::<usize>()
            - 1;
        // Slot digits cancel too. A zero rotation is omitted in a single
        // target, but occupies one digit in a shared pair.
        let mut saved = slots.len() * (r#"{"slot":}"#.len() - 2)
            + slots.iter().filter(|(_, r)| *r != 0).count() * (r#","rotate":"#.len() + 1);
        for &(slot, rotate) in slots {
            let (mut item, bytes) = build_earnings_target(slot, rotate.into(), source, costs, true)?;
            if bytes > 0 {
                saved += r#","costs":"#.len() + bytes;
            }
            if saved > fixed {
                out.truncate(start);
                let mut shared = json!({});
                shared["slots"] = slot_text(slots, costs.len())?;
                shared["costs"] =
                    if item["costs"].is_string() { item["costs"].take() } else { cost_text(costs, fixed) };
                out.push(shared);
                break;
            }
            out.push(item);
        }
    }
    Ok(out)
}

#[test]
fn earnings_fork_target_sizes_match_serialized_alternatives() {
    for n in [1, 2, 7, 10, 32, 99, 100, 128, 256] {
        let source: Vec<_> = (0..n).map(|i| i as u64 % 37).collect();
        let mut patch = source.clone();
        patch[n - 1] = MAX_BATCH_COST;
        for costs in [&source, &patch, &vec![0; n], &vec![MAX_BATCH_COST; n]] {
            let mut slots = Vec::new();
            let mut inputs = Vec::new();
            let mut individual = Vec::new();
            for slot in 0..32 {
                let rotate = slot as usize % n;
                let (item, bytes) = build_earnings_target(slot, rotate, &source, costs, true).unwrap();
                assert_eq!(bytes, item.get("costs").map_or(0, |v| v.to_string().len()));
                slots.push((slot, rotate as u8));
                inputs.push((slot, rotate as u8, costs.as_slice()));
                individual.push(item);
                let shared = [earnings_shared_target(&slots, costs).unwrap()];
                let expected =
                    if serde_json::to_vec(&shared).unwrap().len() < serde_json::to_vec(&individual).unwrap().len() {
                        &shared[..]
                    } else {
                        &individual[..]
                    };
                assert_eq!(earnings_fork_targets(&source, &inputs).unwrap(), expected);
            }
        }
    }
}

#[test]
fn earnings_fork_targets_keep_late_differences_and_group_order() {
    let mut costs = vec![[0; 256]; 255];
    for (i, table) in costs.iter_mut().enumerate() {
        table[254] = i as u64 + 1;
    }
    let inputs: Vec<_> = costs.iter().enumerate().map(|(i, t)| (i as u8, 0, &t[..])).collect();
    let source = [0; 256];
    let items = earnings_fork_targets(&source, &inputs).unwrap();
    assert_eq!(items.len(), 255);
    for (item, &(slot, _, table)) in items.iter().zip(&inputs) {
        assert_eq!(*item, earnings_target_packed(slot, 0, &source, table).unwrap());
    }
}

#[test]
fn earnings_fork_targets_group_interleaved_tables_and_keep_shorter_overrides() {
    let source = [7; 256];
    let table: Vec<_> = (0..256).map(|i| (i * 89) % 71).collect();
    let mut patch = source;
    patch[12] = 9;
    let inputs: &[(u8, u8, &[u64])] =
        &[(3, 255, &table), (1, 0, &source), (2, 0, &table.clone()), (4, 2, &source), (5, 1, &patch), (6, 0, &patch)];
    let items = earnings_fork_targets(&source, inputs).unwrap();
    assert_eq!(items[0], earnings_shared_target(&[(3, 255), (2, 0)], &table).unwrap());
    assert_eq!(items[1..3], [json!({"slot":1}), json!({"slot":4,"rotate":2})]);
    assert_eq!(items[3]["costs"]["patch"], "12:9");
    assert_eq!(items[4]["costs"]["patch"], "12:9");
    let many: Vec<_> = (1..=255).map(|slot| (slot, slot, &table[..])).collect();
    assert_eq!(earnings_fork_targets(&source, &many).unwrap().len(), 1);
}

#[test]
fn earnings_fork_targets_check_every_slot_before_grouping() {
    let all: Vec<_> = (0..=255).map(|i| (i, 0, &[1][..])).collect();
    assert!(earnings_fork_targets(&[1], &all).is_err());
    assert!(earnings_fork_targets(&[1], &[]).is_err());
    assert!(earnings_fork_targets(&[MAX_BATCH_COST + 1], &[(1, 0, &[1])]).is_err());
    for bad in [(1, 0, &[2][..]), (2, 1, &[1]), (2, 0, &[]), (2, 0, &[MAX_BATCH_COST + 1])] {
        assert!(earnings_fork_targets(&[1], &[(1, 0, &[1]), bad]).is_err());
    }
}

/// Build one MCP earnings_fork target. Supply the original saved costs and
/// the desired costs in final target order. Slot readiness is checked by the router.
pub fn earnings_target(slot: u8, rotate: usize, source: &[u64], target: &[u64]) -> Result<Value, &'static str> {
    build_earnings_target(slot, rotate, source, target, false).map(|(item, _)| item)
}

/// Use with routers whose earnings_fork schema accepts string patches.
/// Compare decimal costs with row:cost overrides without a changed-row cutoff.
pub fn earnings_target_packed(slot: u8, rotate: usize, source: &[u64], target: &[u64]) -> Result<Value, &'static str> {
    build_earnings_target(slot, rotate, source, target, true).map(|(item, _)| item)
}

// Return the selected cost field value length as well (zero for omitted costs).
fn build_earnings_target(
    slot: u8,
    rotate: usize,
    source: &[u64],
    target: &[u64],
    packed: bool,
) -> Result<(Value, usize), &'static str> {
    let n = source.len();
    if !(1..=256).contains(&n) || target.len() != n || rotate >= n {
        return Err("need 1..256 matching rows and a rotation below the row count");
    }
    if source.iter().chain(target).any(|&v| v > MAX_BATCH_COST) {
        return Err("earnings cost exceeds MAX_BATCH_COST");
    }
    let mut out = json!({"slot":slot});
    if rotate != 0 {
        out["rotate"] = rotate.into();
    }
    let original = |i: usize| source[if i + rotate >= n { i + rotate - n } else { i + rotate }];
    if target[..n - rotate] == source[rotate..] && target[n - rotate..] == source[..rotate] {
        return Ok((out, 0));
    }

    // With k errors at most k disjoint pairs can be wrong,
    // so a majority of the first 2k+1 pairs identifies any eligible line.
    let k = n / 8;
    let limit = if packed { n } else { k };
    let mut line = None;
    let mut votes = 0;
    for (j, pair) in target.as_chunks::<2>().0.iter().take(2 * k + 1).enumerate() {
        let guess = pair[1].checked_sub(pair[0]).and_then(|step| {
            let first = pair[0].checked_sub(2 * j as u64 * step)?;
            (first + (n - 1) as u64 * step <= MAX_BATCH_COST).then_some((first, step))
        });
        if votes == 0 {
            line = guess;
        }
        if line == guess {
            votes += 1;
        } else {
            votes -= 1;
        }
    }

    let digits = |v: u64| v.max(1).ilog10() as usize + 1;
    // Share each decimal width across all candidates. Include one separator per
    // entry and account for the missing first separator in the fixed overhead.
    let mut dense = 1;
    let mut inherited = (0, 0);
    let mut scheduled = (0, 0);
    for (i, &v) in target.iter().enumerate() {
        let width = digits(v);
        dense += 1 + width;
        let bytes = (if packed { 3 } else { 5 }) + usize::from(i >= 10) + usize::from(i >= 100) + width;
        let price = |(count, total): &mut (usize, usize), base| {
            let changed = usize::from(v != base);
            *count += changed;
            *total += changed * bytes;
        };
        price(&mut inherited, original(i));
        if let Some((first, step)) = line {
            price(&mut scheduled, first + i as u64 * step);
        }
    }
    let mut best = dense;
    let mut choice = None;
    let patch = r#""patch":["#.len();
    let bytes = 2 + patch + inherited.1;
    if inherited.0 <= limit && bytes < best {
        best = bytes;
        choice = Some(None);
    }
    if let Some((first, step)) = line {
        let bytes = r#"{"first":,"step":}"#.len()
            + digits(first)
            + digits(step)
            + if scheduled.0 == 0 { 0 } else { 1 + patch + scheduled.1 };
        if scheduled.0 <= limit && bytes < best {
            best = bytes;
            choice = Some(line);
        }
    }
    let changes =
        |schedule: Option<(u64, u64)>| {
            target.iter().copied().enumerate().filter(move |&(i, v)| {
                v != schedule.map_or_else(|| original(i), |(first, step)| first + i as u64 * step)
            })
        };
    out["costs"] = if let Some(schedule) = choice {
        let mut costs = schedule.map_or_else(|| json!({}), |(first, step)| json!({"first":first,"step":step}));
        if packed {
            let mut patch = String::with_capacity(best);
            let mut buf = itoa::Buffer::new();
            for (i, v) in changes(schedule) {
                if !patch.is_empty() {
                    patch.push(' ');
                }
                patch.push_str(buf.format(i));
                patch.push(':');
                patch.push_str(buf.format(v));
            }
            if !patch.is_empty() {
                costs["patch"] = patch.into();
            }
        } else {
            let patch: Vec<_> = changes(schedule).map(|(i, v)| json!([i, v])).collect();
            if !patch.is_empty() {
                costs["patch"] = Value::Array(patch);
            }
        }
        costs
    } else {
        cost_text(target, dense - 2)
    };
    Ok((out, best))
}

#[test]
fn earnings_target_checks_bounds_and_preserves_rotation() {
    assert!(earnings_target(0, 0, &[], &[]).is_err());
    assert!(earnings_target(1, 0, &[0; 257], &[0; 257]).is_err());
    assert!(earnings_target(1, 0, &[0], &[]).is_err());
    assert!(earnings_target(1, 1, &[0], &[0]).is_err());
    assert!(earnings_target(1, 0, &[MAX_BATCH_COST + 1], &[0]).is_err());
    assert!(earnings_target(1, 0, &[0], &[MAX_BATCH_COST + 1]).is_err());
    assert_eq!(earnings_target(255, 1, &[0, 7], &[7, 0]).unwrap(), json!({"slot":255,"rotate":1}));
    assert_eq!(earnings_target(1, 0, &[0], &[MAX_BATCH_COST]).unwrap()["costs"], MAX_BATCH_COST.to_string());
}

#[test]
fn earnings_target_recovers_schedules_and_bounds_encoded_costs() {
    for n in 1..=256 {
        let source: Vec<_> = (0..n).map(|i| (i as u64 * 39989) % 10007).collect();
        for edits in [0, 1, n / 8, n / 8 + 1, n] {
            let mut target: Vec<_> = (0..n).map(|i| 12345 + i as u64 * 11).collect();
            for j in 0..edits {
                target[j * 2 % n] = MAX_BATCH_COST - j as u64;
            }
            let obj = earnings_target(3, n - 1, &source, &target).unwrap();
            let c = &obj["costs"];
            let mut actual = source.clone();
            actual.rotate_left(n - 1);
            if let Some(s) = c.as_str() {
                actual = s.split(' ').map(|v| v.parse().unwrap()).collect();
            } else if !c.is_null() {
                if let Some(first) = c["first"].as_u64() {
                    for (i, v) in actual.iter_mut().enumerate() {
                        *v = first + i as u64 * c["step"].as_u64().unwrap();
                    }
                }
                if let Some(patch) = c["patch"].as_array() {
                    assert!(patch.len() <= n / 8);
                    for p in patch {
                        actual[p[0].as_u64().unwrap() as usize] = p[1].as_u64().unwrap();
                    }
                }
            }
            assert_eq!(actual, target);
            assert!(serde_json::to_vec(c).unwrap().len() <= serde_json::to_vec(&target).unwrap().len());
            if n >= 32 && edits <= n / 8 {
                assert_eq!(c["step"], 11);
            }
        }
    }
}

#[test]
fn earnings_target_packed_crosses_the_old_patch_cutoff_without_losing_rows() {
    let source: Vec<_> = (0..256).map(|i| 10000 + i * i).collect();
    for count in 0..=256 {
        let mut target = source.clone();
        target.rotate_left(255);
        for v in &mut target[..count] {
            *v += 1;
        }
        let obj = earnings_target_packed(1, 255, &source, &target).unwrap();
        let c = &obj["costs"];
        if count == 0 {
            assert!(c.is_null());
            continue;
        }
        if count == 33 {
            assert!(c["patch"].is_string());
        }
        assert!(serde_json::to_vec(c).unwrap().len() <= serde_json::to_vec(&target).unwrap().len());
        let mut actual = source.clone();
        actual.rotate_left(255);
        if let Some(text) = c.as_str() {
            actual = text.split(' ').map(|v| v.parse().unwrap()).collect();
        } else {
            for field in c["patch"].as_str().unwrap().split(' ') {
                let (i, v) = field.split_once(':').unwrap();
                actual[i.parse::<usize>().unwrap()] = v.parse().unwrap();
            }
        }
        assert_eq!(actual, target);
    }
}
