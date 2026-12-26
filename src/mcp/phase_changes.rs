use super::*;

fn phase_runs(mut positions: &[usize]) -> impl Iterator<Item = [usize; 3]> + '_ {
    std::iter::from_fn(move || {
        let first = *positions.first()?;
        let step = positions.get(1).map_or(1, |second| second - first);
        let count = 1 + positions.windows(2).take_while(|p| p[1] - p[0] == step).count();
        positions = &positions[count..];
        Some([first, step, count])
    })
}

pub(super) fn phase_changes(m: &mut Market, args: &Value, session: &mut Session) -> Result<Payload, String> {
    let first = args["watch"].as_str().unwrap();
    let (ledger, current) = session.watch_view(m)?;
    if args["if_revision"].as_str().is_some_and(|expected| expected != current) {
        return Ok(Payload::Plain(json!({"status":"deferred","revision":current})));
    }
    let expired = "watch_expired: restart watch_phases with the original IDs";
    if args["counts_only"] == true {
        let (watch, counts) = ledger.phase_counts(first, &current).ok_or(expired)?;
        return Ok(Payload::Plain(json!({"day":ledger.day,"revision":current,"watch":watch,"counts":counts})));
    }
    if args["by_id"] == true {
        let counts = args["with_counts"] == true;
        if args["packed"] == true {
            let delta = ledger.packed_phase_ids(first, &current, counts).ok_or(expired)?;
            return Ok(Payload::Plain(render_id_delta(delta, ledger.day, &current, pack_phase_ids)));
        }
        let delta = ledger.phase_id_delta(first, &current, counts).ok_or(expired)?;
        return Ok(Payload::Plain(render_id_delta(delta, ledger.day, &current, |ids| {
            Value::Array(ids.into_iter().map(Value::String).collect())
        })));
    }
    let bitmap = args["bitmap"] == true;
    let compact = args["compact"] == true || bitmap;
    let distinct = args["distinct"] == true;
    let counts = args["with_counts"] == true;
    let mut delta = if distinct {
        ledger.distinct_phase_delta(first, &current, counts)
    } else {
        ledger.phase_delta(first, &current, counts)
    }
    .ok_or(expired)?;

    if compact && delta.copies < 8 {
        delta.expand();
    }
    let mut fields = json!({"day":ledger.day,"revision":current,"watch":delta.watch});
    if distinct {
        fields["distinct"] = true.into();
    }
    if let Some(counts) = delta.counts {
        fields["counts"] = json!(counts);
    }
    if delta.changes.is_empty() {
        fields["changes"] = json!({});
        return Ok(Payload::Plain(fields));
    }
    let ranges = args["ranges"] == true;
    let changes = delta
        .changes
        .into_iter()
        .map(|(label, positions)| {
            let list = if compact {
                change_runs(positions, delta.width, delta.copies, bitmap)
            } else {
                position_list(positions, delta.width, delta.copies, ranges)
            };
            (label, list)
        })
        .collect();
    Ok(Payload::Positions(Box::new(PositionPage { changes, fields })))
}

#[derive(serde::Serialize)]
pub(super) struct PositionPage {
    changes: std::collections::BTreeMap<&'static str, PositionList>,
    #[serde(flatten)]
    pub(super) fields: Value,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum PositionList {
    Flat(Positions),
    Ranges { ranges: Vec<[usize; 2]> },
    Runs { runs: Vec<[usize; 3]> },
    Bitmap { hex: String, start: usize },
}

struct Positions {
    base: Vec<usize>,
    width: usize,
    copies: usize,
}

impl serde::Serialize for Positions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq((0..self.copies).flat_map(|k| {
            let offset = k * self.width;
            self.base.iter().map(move |i| offset + i)
        }))
    }
}

fn render_id_delta<T>(delta: deals::PhaseIdDelta<T>, day: u64, revision: &str, render: impl Fn(T) -> Value) -> Value {
    let mut result = json!({"day":day,"revision":revision,"watch":delta.watch,"changed_ids":{}});
    for (label, ids) in delta.changes {
        result["changed_ids"][label] = render(ids);
    }
    if let Some(counts) = delta.counts {
        result["counts"] = json!(counts);
    }
    result
}

pub(super) fn pack_phase_ids(group: deals::PhaseIds) -> Value {
    use std::fmt::Write;
    let (mut prefix, tails) = match group {
        deals::PhaseIds::Numbers { prefix, first, step, ranks } => {
            let digits = first.len();
            let base = first.parse::<i64>().unwrap();
            let number = |rank: usize| base + step * rank as i64;
            let count = ranks.len();
            let budget = (prefix.len() + digits + 3) * count;
            if count >= 2 && budget > prefix.len() + digits + 48 {
                let first = format!("{:0digits$}", number(ranks[0]));
                let stride = ranks[1] - ranks[0];
                if ranks.windows(2).all(|p| p[1] - p[0] == stride) {
                    if prefix.len() + first.len() + 80 <= budget {
                        return json!({"prefix":prefix,"first":first,"step":step*stride as i64,"count":count,"grow":true});
                    }
                } else {
                    let mut gaps = String::with_capacity(2 * count);
                    for pair in ranks.windows(2) {
                        if !gaps.is_empty() {
                            gaps.push(' ');
                        }
                        write!(gaps, "{}", step * (pair[1] - pair[0]) as i64).unwrap();
                    }
                    if prefix.len() + first.len() + gaps.len() + 40 <= budget {
                        let mut result = json!({"prefix":prefix,"first":first});
                        result["gaps"] = Value::String(gaps);
                        return result;
                    }
                }
            }
            let mut tails: Vec<_> = ranks.into_iter().map(|i| format!("{:0digits$}", number(i))).collect();
            tails.sort_unstable();
            (prefix, tails)
        }
        deals::PhaseIds::Names { prefix, tails } => (prefix, tails),
    };
    if tails.len() > 1 && tails.iter().all(|s| !s.is_empty() && !s.contains(' ')) {
        let first = &tails[0];
        let shared = first.bytes().zip(tails.last().unwrap().bytes()).take_while(|(a, b)| a == b).count();
        let cut = first.floor_char_boundary(shared.min(first.len() - 1));
        if (prefix.len() + cut + 2) * (tails.len() - 1) >= 32 {
            prefix.push_str(&first[..cut]);
            let mut suffixes = String::with_capacity(tails.iter().map(|s| s.len() - cut + 1).sum());
            for tail in tails {
                if !suffixes.is_empty() {
                    suffixes.push(' ');
                }
                suffixes.push_str(&tail[cut..]);
            }
            let mut result = json!({"prefix":prefix});
            result["suffixes"] = Value::String(suffixes);
            return result;
        }
    }
    Value::Array(
        tails
            .into_iter()
            .map(|tail| Value::String(if prefix.is_empty() { tail } else { [prefix.as_str(), &tail].concat() }))
            .collect(),
    )
}

#[test]
fn by_id_packed_prefix_preserves_utf8_and_short_groups() {
    let prefix = "구매-".repeat(20);
    for tails in [vec!["가", "각", "간"], vec!["끝", "끝나", "끝남"]] {
        let value = pack_phase_ids(deals::PhaseIds::Names {
            prefix: prefix.clone(),
            tails: tails.iter().map(|s| s.to_string()).collect(),
        });
        assert_eq!(value, json!({"prefix":prefix,"suffixes":tails.join(" ")}));
    }
    assert_eq!(
        pack_phase_ids(deals::PhaseIds::Names { prefix: "a".into(), tails: vec!["b".into(), "c".into()] }),
        json!(["ab", "ac"])
    );
}

fn change_runs(positions: Vec<usize>, width: usize, copies: usize, bitmap: bool) -> PositionList {
    let n = positions.len();
    let limit = if copies == 1 { n / 8 } else { n / copies };
    let runs = phase_runs(&positions).take(limit + 1).count();
    if copies > 1
        && n > 1
        && (positions[1] - positions[0]) * n == width
        && positions.windows(2).all(|p| p[1] - p[0] == positions[1] - positions[0])
    {
        return PositionList::Runs { runs: vec![[positions[0], positions[1] - positions[0], n * copies]] };
    }
    let flat = copies == 1 && runs > limit;
    if bitmap && n != 0 {
        let start = positions[0];
        let last = positions[n - 1] + (copies - 1) * width;
        let bytes = (last - start) / 8 + 1;
        let digits = |x: usize| x.max(1).ilog10() as usize + 1;
        let size = r#"{"start":,"hex":""}"#.len() + digits(start) + bytes * 2;
        let smaller = if flat {
            size < 2 * n + 1 || (size < 6 * n + 1 && size < 1 + positions.iter().map(|&i| digits(i) + 1).sum::<usize>())
        } else {
            size < 8 * n.min(runs * copies) + 10
        };
        if smaller {
            let mut bits = vec![0u8; bytes];
            for k in 0..copies {
                for &i in &positions {
                    let offset = (i - start) + k * width;
                    bits[offset / 8] |= 1 << (offset % 8);
                }
            }
            return PositionList::Bitmap { hex: lines::to_hex(&bits), start };
        }
    }
    if flat {
        return position_list(positions, width, copies, false);
    }
    let triples = if runs > limit {
        positions.into_iter().map(|i| [i, width, copies]).collect::<Vec<_>>()
    } else {
        (0..copies)
            .flat_map(|k| phase_runs(&positions).map(move |[i, step, count]| [k * width + i, step, count]))
            .collect()
    };
    PositionList::Runs { runs: triples }
}

fn position_list(base: Vec<usize>, width: usize, copies: usize, ranges: bool) -> PositionList {
    let n = base.len() * copies;
    if ranges && n >= 16 {
        let chunks = || base.chunk_by(|a, b| *a + 1 == *b);
        let join = base.first() == Some(&0) && base.last() == Some(&(width - 1));
        let count = chunks().count() * copies - if join { copies - 1 } else { 0 };
        if count <= n / 4 {
            if count == 1 {
                return PositionList::Ranges { ranges: vec![[base[0], base[0] + n]] };
            }
            let mut pairs: Vec<[usize; 2]> = Vec::with_capacity(count);
            for k in 0..copies {
                for chunk in chunks() {
                    let first = k * width + chunk[0];
                    if let Some(last) = pairs.last_mut().filter(|pair| pair[1] == first) {
                        last[1] += chunk.len();
                    } else {
                        pairs.push([first, first + chunk.len()]);
                    }
                }
            }
            return PositionList::Ranges { ranges: pairs };
        }
    }
    PositionList::Flat(Positions { base, width, copies })
}

#[cfg(test)]
fn encoded_runs(positions: Vec<usize>, width: usize, copies: usize, bitmap: bool) -> Value {
    serde_json::to_value(change_runs(positions, width, copies, bitmap)).unwrap()
}

#[test]
fn compact_phase_changes_round_trip_arithmetic_runs_and_interleaved_blocks() {
    for width in 1usize..=10 {
        for mask in 1..(1usize << width) {
            let base: Vec<_> = (0..width).filter(|i| mask & (1 << i) != 0).collect();
            for copies in [1, 8, 17] {
                let encoded = encoded_runs(base.clone(), width, copies, false);
                let mut actual = Vec::new();
                if let Some(runs) = encoded["runs"].as_array() {
                    for run in runs {
                        let value = |i: usize| run[i].as_u64().unwrap() as usize;
                        assert!(value(1) > 0 && value(2) > 0);
                        actual.extend((0..value(2)).map(|i| value(0) + i * value(1)));
                    }
                } else {
                    actual = serde_json::from_value(encoded).unwrap();
                }
                actual.sort_unstable();
                let expected: Vec<_> = (0..width * copies).filter(|i| mask & (1 << (i % width)) != 0).collect();
                assert_eq!(actual, expected);
            }
        }
    }
    assert_eq!(encoded_runs((0..32768).step_by(3).collect(), 32768, 1, false), json!({"runs":[[0,3,10923]]}));
    assert_eq!(encoded_runs(vec![0, 2], 4, 8192, false), json!({"runs":[[0,2,16384]]}));
    assert_eq!(encoded_runs(vec![1, 2], 4, 8192, false), json!({"runs":[[1,4,8192],[2,4,8192]]}));
    assert_eq!(encoded_runs(vec![0, 1, 5, 20], 21, 1, false), json!([0, 1, 5, 20]));
}

#[test]
fn bitmap_round_trips_scattered_positions_and_never_enlarges_compact_json() {
    let mut seed = 1234u32;
    for width in [1, 7, 8, 9, 63, 64, 65, 127, 128, 129, 256, 513, 2048, 32768] {
        for copies in [1, 8, 11, 64, 257] {
            if width * copies > 32768 {
                continue;
            }
            for threshold in [1, 9, 47, 120, 191, 245, 255] {
                let base: Vec<_> = (0..width)
                    .filter(|_| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        seed >> 24 < threshold
                    })
                    .collect();
                if base.is_empty() {
                    continue;
                }
                let value = encoded_runs(base.clone(), width, copies, true);
                let old = encoded_runs(base.clone(), width, copies, false);
                assert!(value.to_string().len() <= old.to_string().len());
                if let Some(hex) = value["hex"].as_str() {
                    let start = value["start"].as_u64().unwrap() as usize;
                    let mut actual = Vec::new();
                    for j in 0..hex.len() / 2 {
                        let byte = u8::from_str_radix(&hex[2 * j..2 * j + 2], 16).unwrap();
                        for b in 0..8 {
                            if byte & (1 << b) != 0 {
                                actual.push(start + 8 * j + b);
                            }
                        }
                    }
                    let expected: Vec<_> = (0..copies).flat_map(|k| base.iter().map(move |p| k * width + p)).collect();
                    assert_eq!(actual, expected);
                } else {
                    assert_eq!(value, old);
                }
            }
        }
    }
    let bits = encoded_runs((0..128).filter(|i| matches!(i % 16, 0 | 7 | 9)).map(|i| i + 5).collect(), 133, 1, true);
    assert_eq!(bits, json!({"start":5,"hex":"8102".repeat(8)}));
    assert_eq!(encoded_runs(vec![0, 32767], 32768, 1, true), json!([0, 32767]));
}

#[test]
fn streamed_positions_match_expanded_ranges_across_repeat_boundaries() {
    for width in 1..=8 {
        for mask in 1..1usize << width {
            let base: Vec<usize> = (0..width).filter(|i| mask & (1 << i) != 0).collect();
            for copies in [1, 2, 3, 7, 8, 17] {
                let flat: Vec<_> = (0..width * copies).filter(|i| mask & (1 << (i % width)) != 0).collect();
                let chunks: Vec<_> = flat.chunk_by(|a, b| *a + 1 == *b).map(|c| [c[0], c[c.len() - 1] + 1]).collect();
                for ranges in [false, true] {
                    let expected = if ranges && flat.len() >= 16 && chunks.len() <= flat.len() / 4 {
                        json!({"ranges":chunks})
                    } else {
                        json!(flat)
                    };
                    let actual = position_list(base.clone(), width, copies, ranges);
                    assert_eq!(serde_json::to_vec(&actual).unwrap(), serde_json::to_vec(&expected).unwrap());
                }
            }
        }
    }
    let full = position_list(vec![0], 1, 32768, true);
    assert_eq!(serde_json::to_value(full).unwrap(), json!({"ranges":[[0,32768]]}));
}
