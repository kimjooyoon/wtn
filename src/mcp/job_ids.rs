use super::*;

pub(super) fn joined_ids<'a>(names: impl Iterator<Item = &'a str>) -> Value {
    let mut ids = String::new();
    append_ids(&mut ids, names);
    Value::String(ids)
}

pub(super) fn append_ids<'a>(ids: &mut String, names: impl Iterator<Item = &'a str>) {
    for id in names {
        if !ids.is_empty() {
            ids.push(' ');
        }
        ids.push_str(id);
    }
}

pub(super) fn lookup_id<'a>(buffer: &'a mut String, prefix: &str, id: &'a str) -> &'a str {
    if prefix.is_empty() {
        return id;
    }
    buffer.truncate(prefix.len());
    buffer.push_str(id);
    buffer
}

pub(super) fn id_parts(ids: &Value) -> (&str, Vec<&str>) {
    if let Some((prefix, text)) = compact_ids(ids) {
        (prefix, text.split(' ').collect())
    } else {
        ("", ids.as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect())
    }
}

pub(super) fn compact_jobs(value: &Value) -> Option<(&str, JobIds<'_>)> {
    if let Some((prefix, text)) = compact_ids(value) {
        return Some((prefix, JobIds::Borrowed(Box::new(text.split(' ')))));
    }
    let (prefix, width, numbers) = job_range(value)?;
    Some(("", JobIds::Sequence { id: prefix.to_owned(), start: prefix.len(), width, numbers, present: None }))
}

const JOB_WORDS: usize = 1024;

pub(super) enum JobIds<'a> {
    Borrowed(Box<dyn Iterator<Item = &'a str> + 'a>),
    Sequence { id: String, start: usize, width: usize, numbers: JobNumbers<'a>, present: Option<Box<[u64]>> },
}

impl JobIds<'_> {
    pub(super) fn next(&mut self) -> Option<&str> {
        match self {
            Self::Borrowed(ids) => ids.next(),
            Self::Sequence { id, start, width, numbers, present } => {
                let n = match present {
                    Some(bits) => {
                        numbers.find(|&n| bits[(n as usize / 64) & (bits.len() - 1)] & (1 << (n % 64)) != 0)?
                    }
                    None => numbers.next()?,
                };
                id.truncate(*start);
                push_job_number(id, n, *width);
                Some(id)
            }
        }
    }
}

fn job_sequence(text: &str) -> Option<JobIds<'_>> {
    let first = text.split(' ').next()?;
    let mut width = first.bytes().rev().take(9).take_while(u8::is_ascii_digit).count();
    if width == 0 {
        return None;
    }
    let start = first.len() - width;
    let stem = &first[..start];
    let mut storage = [0u64; JOB_WORDS];
    let words = ((text.len() + 1) / (first.len() + 1)).div_ceil(8).next_power_of_two().min(JOB_WORDS);
    let seen = &mut storage[..words];
    let (mut low, mut high, mut count) = (u32::MAX, 0, 0);
    let mut padded = 0;
    for id in text.split(' ') {
        let digits = id.strip_prefix(stem)?;
        if !(1..=9).contains(&digits.len()) || !digits.as_bytes()[0].is_ascii_digit() {
            return None;
        }
        width = width.min(digits.len());
        if digits.starts_with('0') {
            padded = padded.max(digits.len());
        }
        if padded > width {
            return None;
        }
        let n = digits.parse::<u32>().ok()?;
        let word = &mut seen[(n as usize / 64) & (words - 1)];
        let bit = 1 << (n % 64);
        if *word & bit != 0 {
            return None;
        }
        *word |= bit;
        low = low.min(n);
        high = high.max(n);
        count += 1;
    }
    let span = high - low + 1;
    if span as usize > words * 64 || span > count * 8 {
        return None;
    }
    let present = (span != count).then(|| Box::<[u64]>::from(&*seen));
    Some(JobIds::Sequence {
        id: first.into(),
        start,
        width,
        numbers: JobNumbers::Range((low..high + 1).step_by(1)),
        present,
    })
}

fn ordered_slices<'a, T: Copy + 'a>(
    text: &'a str,
    mut positions: Vec<T>,
    span: impl Fn(T) -> std::ops::Range<usize> + 'a,
) -> Result<JobIds<'a>, String> {
    let key = |i| &text.as_bytes()[span(i)];
    positions.sort_unstable_by(|&a, &b| key(a).cmp(key(b)));
    if positions.windows(2).any(|pair| key(pair[0]) == key(pair[1])) {
        return Err("Duplicate job ID".into());
    }
    Ok(JobIds::Borrowed(Box::new(positions.into_iter().map(move |i| &text[span(i)]))))
}

pub(super) fn distinct_job_ids(value: &Value) -> Result<(&str, JobIds<'_>), String> {
    if value.get("first").is_some() {
        return compact_jobs(value).ok_or_else(|| "Invalid job range".into());
    }
    if let Some((prefix, text)) = compact_ids(value) {
        let ids = text.split(' ');
        if ids.clone().is_sorted_by(|a, b| a < b) {
            return Ok((prefix, JobIds::Borrowed(Box::new(ids))));
        }
        if ids.clone().is_sorted_by(|a, b| a > b) {
            return Ok((prefix, JobIds::Borrowed(Box::new(ids.rev()))));
        }
        if text.len() >= 1024
            && let Some(sequence) = job_sequence(text)
        {
            return Ok((prefix, sequence));
        }
        let width = text.split(' ').next().unwrap().len();
        let stride = width + 1;
        let count = (text.len() + 1) / stride;
        if (256..=32768).contains(&count) && text.split(' ').all(|s| s.len() == width) {
            let sorted = ordered_slices(text, (0..count as u16).collect(), move |i| {
                let at = i as usize * stride;
                at..at + width
            })?;
            return Ok((prefix, sorted));
        }
        const LENGTH_BITS: u32 = 12;
        const LENGTH_MASK: u32 = (1 << LENGTH_BITS) - 1;
        if (1024..=1 << (u32::BITS - LENGTH_BITS)).contains(&text.len()) {
            let mut at = 0usize;
            let mut spans = Vec::new();
            for id in text.split(' ') {
                if id.len() > LENGTH_MASK as usize {
                    break;
                }
                spans.push(((at << LENGTH_BITS) | id.len()) as u32);
                at += id.len() + 1;
            }
            if at == text.len() + 1 {
                let sorted = ordered_slices(text, spans, |span| {
                    let start = (span >> LENGTH_BITS) as usize;
                    start..start + (span & LENGTH_MASK) as usize
                })?;
                return Ok((prefix, sorted));
            }
        }
    }
    let (prefix, mut ids) = id_parts(value);
    ids.sort_unstable();
    if ids.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("Duplicate job ID".into());
    }
    Ok((prefix, JobIds::Borrowed(Box::new(ids.into_iter()))))
}

#[test]
fn job_numbers_preserve_padding_growth_and_utf8_prefixes() {
    for width in 1..=9 {
        for exponent in 0..=9 {
            let boundary = 10u32.pow(exponent);
            for n in [0, boundary - 1, boundary, boundary + 1, u32::MAX] {
                let mut id = String::from("한-7-");
                push_job_number(&mut id, n, width);
                assert_eq!(id, format!("한-7-{n:0width$}"));
            }
        }
    }
}

#[test]
fn shuffled_decimal_jobs_prove_completeness_before_reconstructing_a_range() {
    let mut keys = (0..32768).map(|i| format!("일-{:06}", 31000 + (i * 997) % 32768)).collect::<Vec<_>>();
    let text = keys.join(" ");
    let mut sequence = job_sequence(&text).unwrap();
    for i in 31000..63768 {
        assert_eq!(sequence.next().unwrap(), format!("일-{i:06}"));
    }
    assert!(sequence.next().is_none());
    let first = keys[0].clone();
    keys[0] = "일-063769".into();
    let text = keys.join(" ");
    let mut sparse = job_sequence(&text).unwrap();
    for i in (31001..63768).chain([63769]) {
        assert_eq!(sparse.next().unwrap(), format!("일-{i:06}"));
    }
    assert!(sparse.next().is_none());
    for replacement in ["일-096537", "일-+31000", "일-31000", "일-03100a", "월-031000"] {
        keys[0] = replacement.into();
        let input = json!(keys.join(" "));
        assert!(job_sequence(input.as_str().unwrap()).is_none());
        assert!(distinct_job_ids(&input).is_ok());
    }
    keys[0] = first;
    keys[32767] = keys[0].clone();
    assert!(distinct_job_ids(&json!(keys.join(" "))).is_err());
}

#[test]
fn decimal_jobs_wrap_only_within_a_single_span_and_sort_fixed_width_fallbacks() {
    for (n, stride) in [(256, 8), (257, 9), (32768, 2), (32768, 3)] {
        let mut keys = (0..n).map(|i| format!("한{:08}", 65530 + i * stride)).collect::<Vec<_>>();
        keys.rotate_left(n / 2);
        let value = json!(keys.join(" "));
        assert_eq!(job_sequence(value.as_str().unwrap()).is_some(), stride <= 8 && (n - 1) * stride < 65536);
        let (_, mut ids) = distinct_job_ids(&value).unwrap();
        keys.sort_unstable();
        for expected in &keys {
            assert_eq!(ids.next(), Some(expected.as_str()));
        }
        assert!(ids.next().is_none());
        keys[0] = keys[n - 1].clone();
        assert!(distinct_job_ids(&json!(keys.join(" "))).is_err());
    }
}

#[test]
fn decimal_jobs_preserve_variable_width_names_and_long_utf8_boundaries() {
    for width in [1, 3] {
        let names = (0..2000).map(|i| format!("일-{:0width$}", (i * 997) % 2000)).collect::<Vec<_>>();
        let text = names.join(" ");
        let mut sequence = job_sequence(&text).unwrap();
        for i in 0..2000 {
            assert_eq!(sequence.next().unwrap(), format!("일-{i:0width$}"));
        }
        assert!(sequence.next().is_none());
    }
    for input in ["1 02 3", "01 2 3", "00 0 1", "001 02 003", "10 09 8"] {
        assert!(job_sequence(input).is_none());
    }
    for bytes in [4095, 4096] {
        let long = "한".repeat(bytes / 3) + &"a".repeat(bytes % 3);
        let value = json!(format!("z {long} x 9 09"));
        let (_, mut ids) = distinct_job_ids(&value).unwrap();
        for key in ["09", "9", "x", "z", long.as_str()] {
            assert_eq!(ids.next(), Some(key));
        }
        assert!(ids.next().is_none());
        assert!(distinct_job_ids(&json!(format!("z {long} x {long}"))).is_err());
    }
}
