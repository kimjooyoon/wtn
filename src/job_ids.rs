use crate::id_word;
use serde_json::Value;

pub fn compact_ids(value: &Value) -> Option<(&str, &str)> {
    match value {
        Value::String(text) => Some(("", text)),
        Value::Object(fields) if fields.len() == 2 => {
            Some((fields.get("prefix")?.as_str()?, fields.get("suffixes")?.as_str()?))
        }
        _ => None,
    }
}

pub enum JobNumbers<'a> {
    Range(std::iter::StepBy<std::ops::Range<u32>>),
    #[non_exhaustive]
    Gaps {
        value: u32,
        rest: std::str::Split<'a, char>,
        left: usize,
        last: u32,
    },
}

impl JobNumbers<'_> {
    pub fn maximum(&self) -> Option<u32> {
        match self {
            Self::Range(seq) => seq.clone().next_back(),
            Self::Gaps { last, left, .. } => (*left != 0).then_some(*last),
        }
    }
}

impl Iterator for JobNumbers<'_> {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        match self {
            Self::Range(seq) => seq.next(),
            Self::Gaps { value, rest, left, .. } => {
                if *left == 0 {
                    return None;
                }
                let current = *value;
                *left -= 1;
                if *left > 0 {
                    *value += rest.next()?.parse::<u32>().ok()?;
                }
                Some(current)
            }
        }
    }
    fn nth(&mut self, n: usize) -> Option<u32> {
        if let Self::Range(seq) = self {
            return seq.nth(n);
        }
        for _ in 0..n {
            self.next()?;
        }
        self.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = match self {
            Self::Range(seq) => seq.len(),
            Self::Gaps { left, .. } => *left,
        };
        (n, Some(n))
    }
}
impl ExactSizeIterator for JobNumbers<'_> {}

pub fn job_range(value: &Value) -> Option<(&str, usize, JobNumbers<'_>)> {
    let fields = value.as_object()?;
    let first = fields.get("first")?.as_str()?;
    let prefix = fields.get("prefix")?.as_str()?;
    if !(1..=9).contains(&first.len())
        || !first.bytes().all(|b| b.is_ascii_digit())
        || prefix.len() + first.len() > lines::events::LONG_NAME
        || (!prefix.is_empty() && !id_word(prefix))
    {
        return None;
    }
    let start = first.parse::<u32>().ok()?;
    let available = (lines::events::LONG_NAME - prefix.len()).min(9);
    if let Some(gaps) = fields.get("gaps") {
        if fields.len() != 3 {
            return None;
        }
        let rest = gaps.as_str()?.split(' ');
        let mut left = 1;
        let mut last = start;
        let bound = 10u32.pow(available as u32);
        for gap in rest.clone() {
            if left >= 32768 || gap.len() > 9 || !matches!(gap.as_bytes().first(), Some(b'1'..=b'9')) {
                return None;
            }
            last += gap.parse::<u32>().ok()?;
            if last >= bound {
                return None;
            }
            left += 1;
        }
        return Some((prefix, first.len(), JobNumbers::Gaps { value: start, rest, left, last }));
    }
    let count = fields.get("count")?.as_u64()?;
    if fields.len() != 3 + usize::from(fields.contains_key("step")) + usize::from(fields.contains_key("grow")) {
        return None;
    }
    let step = fields.get("step").map_or(Some(1), Value::as_u64)?;
    let grow = fields.get("grow").map_or(Some(false), Value::as_bool)?;
    if !(1..=32768).contains(&count) || !(1..=999_999_999).contains(&step) {
        return None;
    }
    let last = u64::from(start) + (count - 1) * step;
    let width = if grow { available } else { first.len() };
    if last >= 10u64.pow(width as u32) {
        return None;
    }
    Some((prefix, first.len(), JobNumbers::Range((start..last as u32 + 1).step_by(step as usize))))
}

pub fn push_job_number(out: &mut impl std::fmt::Write, n: u32, width: usize) {
    out.write_str(digits(n, width, &mut [b'0'; 10])).unwrap();
}

fn digits(mut n: u32, width: usize, digits: &mut [u8; 10]) -> &str {
    let mut start = digits.len();
    while n != 0 {
        start -= 1;
        digits[start] += (n % 10) as u8;
        n /= 10;
    }
    std::str::from_utf8(&digits[start.min(digits.len().saturating_sub(width))..]).unwrap()
}

enum Words<'a> {
    Array(std::slice::Iter<'a, Value>),
    Text(std::str::Split<'a, char>),
    Numbers(usize, JobNumbers<'a>),
}

impl<'a> Words<'a> {
    fn parse(ids: &'a Value) -> Option<(&'a str, Self)> {
        if let Some(values) = ids.as_array() {
            return Some(("", Self::Array(values.iter())));
        }
        if let Some((prefix, text)) = compact_ids(ids) {
            return (prefix.is_empty() || id_word(prefix)).then(|| (prefix, Self::Text(text.split(' '))));
        }
        let (prefix, width, seq) = job_range(ids)?;
        Some((prefix, Self::Numbers(width, seq)))
    }

    fn next<'b>(&'b mut self, buf: &'b mut [u8; 10]) -> Result<Option<&'b str>, ()> {
        let word = match self {
            Self::Array(values) => values.next().map(|v| v.as_str().ok_or(())).transpose()?,
            Self::Text(words) => words.next(),
            Self::Numbers(width, seq) => {
                return Ok(seq.next().map(|n| digits(n, *width, buf)));
            }
        };
        if word.is_some_and(|w| !id_word(w)) {
            return Err(());
        }
        Ok(word)
    }
}

pub fn same_job_ids(expected: &Value, actual: &Value) -> bool {
    let (Some((mut a, mut left)), Some((mut b, mut right))) = (Words::parse(expected), Words::parse(actual)) else {
        return false;
    };
    if a.len() > b.len() {
        std::mem::swap(&mut a, &mut b);
        std::mem::swap(&mut left, &mut right);
    }
    let Some(extra) = b.strip_prefix(a) else { return false };
    if extra.is_empty()
        && let (Words::Numbers(w, JobNumbers::Range(x)), Words::Numbers(v, JobNumbers::Range(y))) = (&left, &right)
    {
        return w == v
            && x.len() == y.len()
            && x.clone().next() == y.clone().next()
            && x.clone().next_back() == y.clone().next_back();
    }
    for i in 0..=32768 {
        let (mut l, mut r) = ([b'0'; 10], [b'0'; 10]);
        match (left.next(&mut l), right.next(&mut r)) {
            (Ok(None), Ok(None)) => return i != 0,
            (Ok(Some(x)), Ok(Some(y)))
                if a.len() + x.len() <= lines::events::LONG_NAME && x.strip_prefix(extra) == Some(y) => {}
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn seeking_preserves_remaining_numbers_length_and_maximum() {
        for ids in [
            json!({"prefix":"한","first":"009","count":32768,"step":17,"grow":true}),
            json!({"prefix":"","first":"000000000","count":2,"step":999999999}),
            json!({"prefix":"x","first":"99","gaps":"1 7 9 999 12345"}),
            json!({"prefix":"","first":"0","gaps":vec!["1";32767].join(" ")}),
        ] {
            let expected: Vec<_> = job_range(&ids).unwrap().2.collect();
            for offset in [0, 1, 2, 7, expected.len() - 1, expected.len(), 32767, usize::MAX] {
                let mut numbers = job_range(&ids).unwrap().2;
                assert_eq!(numbers.nth(offset), expected.get(offset).copied());
                let rest = &expected[offset.saturating_add(1).min(expected.len())..];
                assert_eq!(numbers.len(), rest.len());
                assert_eq!(numbers.maximum(), rest.last().copied());
                assert!(numbers.eq(rest.iter().copied()));
            }
        }
    }

    #[test]
    fn equivalent_encodings_match_in_both_directions() {
        let ids = json!(["한-009", "한-011", "한-013"]);
        let forms = [
            ids,
            json!("한-009 한-011 한-013"),
            json!({"prefix":"한-0","suffixes":"09 11 13"}),
            json!({"prefix":"한-","first":"009","step":2,"count":3}),
            json!({"prefix":"한-0","first":"09","gaps":"2 2"}),
            json!({"prefix":"한-","first":"009","count":3,"grow":true,"step":2}),
        ];
        for a in &forms {
            for b in &forms {
                assert!(same_job_ids(a, b));
            }
            for bad in [
                json!("한-009 한-010 한-013"),
                json!("한-013 한-011 한-009"),
                json!("한-009 한-011"),
                json!("한-009 한-011 한-011"),
                json!({"prefix":"한-","first":"09","step":2,"count":3}),
                json!({"prefix":"한-","first":"009","gaps":"1 3"}),
            ] {
                assert!(!same_job_ids(a, &bad));
                assert!(!same_job_ids(&bad, a));
            }
        }
    }

    #[test]
    fn malformed_or_oversized_ids_never_match_themselves() {
        for bad in [
            json!(null),
            json!(""),
            json!([]),
            json!(["a", 1]),
            json!(["a", "b c"]),
            json!("a  b"),
            json!("a #"),
            json!("a\tb"),
            json!({"prefix":"x","suffixes":"a","count":1}),
            json!({"prefix":" ","suffixes":"a"}),
            json!({"prefix":"x","first":"1","count":0}),
            json!({"prefix":"x","first":"01","count":32769,"grow":true}),
            json!({"prefix":"","first":"1","gaps":"1 0"}),
            json!({"prefix":"x","first":"99","count":2}),
            json!({"prefix":"","first":"999999999","count":2,"grow":true}),
            json!({"prefix":"","first":"0","step":0,"count":1}),
            json!({"prefix":"한".repeat(166),"suffixes":"abc"}),
            json!("x ".repeat(32768) + "x"),
        ] {
            assert!(!same_job_ids(&bad, &bad));
        }
    }

    #[test]
    fn ranges_agree_with_an_independent_expansion_at_width_boundaries() {
        for width in 1..=5 {
            for start in [0, 1, 9, 10, 90, 99, 999, 9999] {
                for step in [1, 3, 19] {
                    let first = format!("{start:0width$}");
                    let spec = json!({"prefix":"job-","first":first,"grow":true,"step":step,"count":80});
                    let mut ids =
                        json!((0..80).map(|i| format!("job-{:0width$}", start + i * step)).collect::<Vec<_>>());
                    assert!(same_job_ids(&spec, &ids));
                    ids[39] = ids[38].clone();
                    assert!(!same_job_ids(&spec, &ids));
                }
            }
        }
        let max = json!({"prefix":"","first":"00000","count":32768});
        assert!(same_job_ids(&max, &json!({"prefix":"","first":"00000","count":32768,"step":1})));
        assert!(!same_job_ids(&max, &json!({"prefix":"","first":"00000","count":32768,"step":2})));
    }
}
