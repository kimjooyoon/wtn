pub mod job_ids;
#[cfg(target_os = "macos")]
pub mod pages;
#[path = "market/records.rs"]
pub mod records;
pub use job_ids::same_job_ids;

use serde::Serialize;
use serde_json::{Value, json};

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

pub fn ceiling_prefix(totals: &[u64], minimum: u64) -> Option<(u64, usize, u64)> {
    let target = minimum.max(1);
    if *totals.last()? < target {
        return None;
    }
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
    let earned = totals[low - 1];
    Some(((earned - target) / low as u64, low, earned))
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
            assert_eq!(
                ceiling_prefix(&totals, minimum),
                expected.map(|cost| {
                    let n = rewards.iter().take_while(|&&reward| reward > cost).count();
                    (cost, n, rewards[..n].iter().sum())
                }),
                "{rewards:?} {minimum}"
            );
        }
    }
    assert_eq!(ceiling_prefix(&[u64::MAX], 0), Some((u64::MAX - 1, 1, u64::MAX)));
    assert_eq!(ceiling_prefix(&[u64::MAX - 1, u64::MAX], u64::MAX), Some((0, 2, u64::MAX)));
}

pub fn id_word(s: &str) -> bool {
    if s.is_ascii() {
        return !s.is_empty() && s.bytes().all(|b| (b'!'..=b'~').contains(&b) && !matches!(b, b'#' | b'"'));
    }
    !s.contains(['#', '"']) && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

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

pub const MAX_BATCH_COST: u64 = 32_768_000_000_000;

pub fn json_size(value: impl Serialize) -> serde_json::Result<usize> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, &value)?;
    Ok(count.0)
}

pub fn json_digest(value: impl Serialize) -> serde_json::Result<(String, usize)> {
    use sha2::{Digest, Sha256};
    struct Binding(Sha256, usize);
    impl std::io::Write for Binding {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.update(data);
            self.1 += data.len();
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut binding = Binding(Sha256::new(), 0);
    serde_json::to_writer(&mut binding, &value)?;
    Ok((lines::to_hex(&binding.0.finalize()), binding.1))
}
