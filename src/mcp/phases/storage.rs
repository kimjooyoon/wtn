use super::*;

impl PhaseBits {
    pub(super) fn get(&self, at: usize) -> u8 {
        let shift = at % 64;
        let low = (self.low[at / 64] >> shift) & 1;
        let high = self.high.get(at / 64).map_or(0, |word| (word >> shift) & 1);
        (low | high << 1) as u8
    }
    fn set(&mut self, at: usize, code: u8) {
        let shift = at % 64;
        let mask = !(1u64 << shift);
        let word = &mut self.low[at / 64];
        *word = (*word & mask) | (u64::from(code & 1) << shift);
        if code >= 2 && self.high.is_empty() {
            self.high.resize(self.low.len(), 0);
        }
        if let Some(word) = self.high.get_mut(at / 64) {
            *word = (*word & mask) | (u64::from(code >> 1) << shift);
        }
    }
}

impl PhaseData {
    fn push(&mut self, at: usize, code: u8, size: usize) {
        match self {
            Self::Runs(runs) => {
                if let Some((end, last)) = runs.last_mut()
                    && *last == code
                {
                    *end += 1;
                    return;
                }
                if runs.len() <= size / 16 {
                    runs.push(((at + 1) as u16, code));
                    return;
                }
                let mut data = if code > 3 || runs.iter().any(|&(_, c)| c > 3) {
                    Self::Text(String::with_capacity(size))
                } else {
                    Self::Bits(PhaseBits { low: vec![0; size.div_ceil(64)], high: Vec::new() })
                };
                let mut start = 0;
                for &(end, c) in runs.iter() {
                    for i in start..usize::from(end) {
                        data.push(i, c, size);
                    }
                    start = usize::from(end);
                }
                *self = data;
                self.push(at, code, size);
            }
            Self::Bits(bits) if code <= 3 => bits.set(at, code),
            Self::Bits(bits) => {
                let mut text = String::with_capacity(size);
                for i in 0..at {
                    text.push(char::from(b'A' + bits.get(i)));
                }
                text.push(char::from(b'A' + code));
                *self = Self::Text(text);
            }
            Self::Text(text) => text.push(char::from(b'A' + code)),
        }
    }
}

impl PhasePage {
    pub(super) fn patch_dense(
        &mut self,
        changes: &[usize],
        mut label: impl FnMut(usize) -> Option<&'static str>,
    ) -> bool {
        if matches!(self.data, PhaseData::Runs(_)) {
            return false;
        }
        let mut codes = Vec::with_capacity(changes.len());
        for &i in changes {
            let next = label(i);
            let Some(code) = self.counts.iter().position(|&(l, _)| l == next) else { return false };
            codes.push(code as u8);
        }
        if changes.first().is_some_and(|&i| i < self.stable_from) {
            let mut next = 0;
            let mut edits = changes.iter().copied().zip(codes.iter().copied()).peekable();
            for i in 0..self.ids["count"].as_u64().unwrap() as usize {
                let code = if let Some((_, code)) = edits.next_if(|&(at, _)| at == i) {
                    code
                } else {
                    match &self.data {
                        PhaseData::Bits(bits) => bits.get(i),
                        PhaseData::Text(text) => text.as_bytes()[i] - b'A',
                        PhaseData::Runs(_) => unreachable!(),
                    }
                };
                if usize::from(code) > next {
                    return false;
                }
                if usize::from(code) == next {
                    next += 1;
                    if next == self.counts.len() {
                        self.stable_from = i + 1;
                        break;
                    }
                }
            }
            if next != self.counts.len() {
                return false;
            }
        }
        for (&i, code) in changes.iter().zip(codes) {
            let previous = match &mut self.data {
                PhaseData::Bits(bits) => {
                    let old = bits.get(i);
                    bits.set(i, code);
                    old
                }
                PhaseData::Text(text) => {
                    let old = text.as_bytes()[i] - b'A';
                    text.replace_range(i..i + 1, char::from(b'A' + code).encode_utf8(&mut [0; 4]));
                    old
                }
                PhaseData::Runs(_) => unreachable!(),
            };
            self.counts[usize::from(previous)].1 -= 1;
            self.counts[usize::from(code)].1 += 1;
        }
        true
    }

    pub(super) fn refresh_range(
        cache: &mut Option<Box<Self>>,
        ledger: &deals::Ledger,
        version: &str,
        ids: &Value,
    ) -> Result<Option<Vec<usize>>, String> {
        let Some((prefix, width, JobNumbers::Range(numbers))) = job_range(ids) else {
            return Err("invalid phase range".into());
        };
        let size = numbers.len();
        let mut read = ledger.phase_labels();
        let mut id = String::with_capacity(prefix.len() + 9);
        id.push_str(prefix);
        let mut decimal = itoa::Buffer::new();
        let mut lookup = |n: u32| {
            id.truncate(prefix.len());
            let digits = decimal.format(n);
            id.push_str(&"000000000"[..width.saturating_sub(digits.len())]);
            id.push_str(digits);
            read(&id)
        };
        let mut touched = None;
        let mut page = if let Some(old) = cache.as_deref_mut()
            && old.ids == *ids
            && let Some(marker) = &old.marker
            && let Some(changes) = ledger.phase_range_changes(marker, prefix, width, numbers.clone())
        {
            if changes.is_empty() || old.patch_dense(&changes, |i| lookup(numbers.clone().nth(i).unwrap())) {
                old.version.clear();
                old.version.push_str(version);
                old.marker = Some(ledger.phase_marker());
                return Ok(Some(changes));
            }
            let mut page = Self::empty(version.to_owned(), ids.clone());
            let mut at = 0;
            let mut edits = changes.iter().copied().peekable();
            old.visit(PhaseWindow { offset: 0, count: size, stride: 1 }, |code, len| {
                let end = at + len;
                let original = old.counts[usize::from(code)].0;
                while let Some(i) = edits.next_if(|&i| i < end) {
                    if i > at {
                        page.append(at, i, original, size);
                    }
                    let n = numbers.clone().nth(i).unwrap();
                    page.append(i, i + 1, lookup(n), size);
                    at = i + 1;
                }
                if at < end {
                    page.append(at, end, original, size);
                }
                at = end;
            });
            if old.counts.iter().map(|x| x.0).eq(page.counts.iter().map(|x| x.0)) {
                touched = Some(changes);
            }
            page
        } else {
            Self::new(version.to_owned(), ids.clone(), numbers.map(lookup))
        };
        page.marker = (size >= 256).then(|| ledger.phase_marker());
        *cache = Some(Box::new(page));
        Ok(touched)
    }

    fn empty(version: String, ids: Value) -> Self {
        Self { stable_from: 0, marker: None, version, ids, data: PhaseData::Runs(Vec::new()), counts: Vec::new() }
    }

    fn append(&mut self, start: usize, end: usize, label: Option<&'static str>, size: usize) {
        let index = self.counts.iter().position(|&(l, _)| l == label).unwrap_or_else(|| {
            self.stable_from = start + 1;
            self.counts.push((label, 0));
            self.counts.len() - 1
        });
        self.counts[index].1 += end - start;
        let index = index as u8;
        self.data.push(start, index, size);
        if end == start + 1 {
            return;
        }
        if let PhaseData::Runs(runs) = &mut self.data {
            runs.last_mut().unwrap().0 = end as u16;
        } else {
            for i in start + 1..end {
                self.data.push(i, index, size);
            }
        }
    }

    pub(super) fn new(
        version: String,
        ids: Value,
        mut labels: impl ExactSizeIterator<Item = Option<&'static str>>,
    ) -> Self {
        let size = labels.len();
        let mut page = Self::empty(version, ids);
        if let Some(mut current) = labels.next() {
            let mut start = 0;
            for (i, label) in labels.enumerate() {
                if label != current {
                    page.append(start, i + 1, current, size);
                    start = i + 1;
                    current = label;
                }
            }
            page.append(start, size, current, size);
        }
        page
    }
}
