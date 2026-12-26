use super::*;

pub(crate) fn phase_totals(ledger: &deals::Ledger) -> Value {
    json!({"day":ledger.day,"counts":ledger.phase_totals()})
}

pub(crate) const PHASE_ERROR: &str = "expected 1..32768 phase IDs within 1048576 bytes";

pub(crate) fn snapshot_phases(
    day: u64,
    ids: &str,
    mode: &str,
    phase: impl FnMut(&str) -> Option<&'static str>,
) -> Result<Value, String> {
    if ids.len() > LIMIT {
        return Err(PHASE_ERROR.into());
    }
    if ids.is_ascii() && !ids.as_bytes().contains(&0x0b) {
        snapshot_words(day, ids.split_ascii_whitespace(), mode, phase)
    } else {
        snapshot_words(day, ids.split_whitespace(), mode, phase)
    }
}

fn snapshot_words<'a>(
    day: u64,
    words: impl Iterator<Item = &'a str> + Clone,
    mode: &str,
    phase: impl FnMut(&str) -> Option<&'static str>,
) -> Result<Value, String> {
    if words.clone().next().is_none() || !words.clone().enumerate().all(|(i, id)| i < 32768 && name(id)) {
        return Err(PHASE_ERROR.into());
    }
    Ok(phase_result(day, words.map(phase), mode == "phase_counts", 1, mode == "phase_runs"))
}

pub(super) fn phase_result(
    day: u64,
    labels: impl Iterator<Item = Option<&'static str>>,
    counts: bool,
    repeat: usize,
    runs: bool,
) -> Value {
    if counts {
        let mut totals = std::collections::BTreeMap::<_, usize>::new();
        for label in labels {
            *totals.entry(label.unwrap_or("missing")).or_default() += repeat;
        }
        return json!({"day":day,"counts":totals});
    }
    let mut encoded = phase_codes(labels);
    if repeat > 1 {
        encoded.codes = encoded.codes.repeat(repeat);
    }
    let mut result = json!({"day":day});
    encoded.finish(&mut result);
    if runs {
        pack_phase_runs(&mut result);
    }
    result
}

pub(super) fn smaller_runs(groups: usize, positions: usize) -> bool {
    const MAX_END_BYTES: usize = "32768,".len();
    r#","ends":[]"#.len() + (MAX_END_BYTES + 1) * groups < positions
}

pub(super) fn pack_phase_runs(result: &mut Value) {
    let codes = result["codes"].as_str().unwrap().as_bytes();
    let mut ends = Vec::new();
    let mut compact = String::new();
    let mut end = 0;
    for group in codes.chunk_by(|a, b| a == b) {
        if !smaller_runs(ends.len() + 1, codes.len()) {
            return;
        }
        end += group.len();
        ends.push(end);
        compact.push(char::from(group[0]));
    }
    result["codes"] = Value::String(compact);
    result["ends"] = json!(ends);
}

pub(super) fn phase_codes(phases: impl Iterator<Item = Option<&'static str>>) -> PhaseCodes {
    let mut encoded = PhaseCodes::new(phases.size_hint().0);
    for label in phases {
        encoded.push(label);
    }
    encoded
}

pub(super) struct PhaseCodes {
    labels: Vec<Option<&'static str>>,
    pub(super) legend: Value,
    pub(super) codes: String,
}
impl PhaseCodes {
    pub(super) fn new(capacity: usize) -> Self {
        Self { labels: Vec::new(), legend: json!({}), codes: String::with_capacity(capacity) }
    }
    pub(super) fn push(&mut self, label: Option<&'static str>) {
        let code = self.code(label);
        self.codes.push(code);
    }
    pub(super) fn push_run(&mut self, label: Option<&'static str>, n: usize) {
        let code = self.code(label);
        if n == 1 {
            self.codes.push(code);
        } else {
            self.codes.extend(std::iter::repeat_n(code, n));
        }
    }
    pub(super) fn code(&mut self, label: Option<&'static str>) -> char {
        let Self { labels, legend, .. } = self;
        let index = labels.iter().position(|&l| l == label).unwrap_or_else(|| {
            let i = labels.len();
            labels.push(label);
            legend[char::from(b'A' + i as u8).to_string()] = Value::from(label);
            i
        });
        char::from(b'A' + index as u8)
    }
    pub(super) fn finish(self, result: &mut Value) {
        result["codes"] = Value::String(self.codes);
        result["legend"] = self.legend;
    }
}

pub(super) fn set_phase(item: &mut Value, phase: Option<&str>) {
    let Value::String(id) = item else { unreachable!() };
    if let Some(label) = phase {
        id.clear();
        id.push_str(label);
    } else {
        *item = Value::Null;
    }
}
