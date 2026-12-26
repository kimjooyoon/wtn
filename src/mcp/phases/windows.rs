use super::*;

impl PhasePage {
    pub(super) fn window(&self, ids: &Value) -> Option<Option<PhaseWindow>> {
        if self.ids == *ids {
            return Some(None);
        }
        let first = self.ids["first"].as_str()?;
        let start = ids["first"].as_str()?;
        if self.ids["prefix"] != ids["prefix"] || first.len() != start.len() {
            return None;
        }
        let delta = start.parse::<u64>().ok()?.checked_sub(first.parse().ok()?)?;
        let base = self.ids["step"].as_u64().unwrap_or(1);
        let step = ids["step"].as_u64().unwrap_or(1);
        let count = ids["count"].as_u64()?;
        if !delta.is_multiple_of(base)
            || !step.is_multiple_of(base)
            || (delta + (count - 1) * step) / base >= self.ids["count"].as_u64()?
        {
            return None;
        }
        Some(Some(PhaseWindow {
            offset: (delta / base) as usize,
            stride: (step / base) as usize,
            count: count as usize,
        }))
    }

    pub(super) fn visit(&self, w: PhaseWindow, mut emit: impl FnMut(u8, usize)) {
        let runs = match &self.data {
            PhaseData::Text(text) => {
                for c in text.bytes().skip(w.offset).step_by(w.stride).take(w.count) {
                    emit(c - b'A', 1);
                }
                return;
            }
            PhaseData::Bits(bits) => {
                for bit in w.bits(bits) {
                    emit(bit, 1);
                }
                return;
            }
            PhaseData::Runs(runs) => runs,
        };
        let first = runs.partition_point(|&(end, _)| usize::from(end) <= w.offset);
        let mut done = 0;
        for &(end, c) in &runs[first..] {
            let next = (usize::from(end) - w.offset).div_ceil(w.stride).min(w.count);
            if next > done {
                emit(c, next - done);
            }
            if next == w.count {
                break;
            }
            done = next;
        }
    }

    pub(super) fn tally(&self, w: PhaseWindow, values: &mut [usize]) {
        if w.offset == 0 && w.stride == 1 && w.count == self.ids["count"].as_u64().unwrap() as usize {
            for (value, &(_, count)) in values.iter_mut().zip(&self.counts) {
                *value = count;
            }
            return;
        }
        values.fill(0);
        if let PhaseData::Bits(bits) = &self.data
            && w.stride <= 2
        {
            let end = w.offset + (w.count - 1) * w.stride;
            let mask = if w.stride == 1 { u64::MAX } else { (u64::MAX / 3) << (w.offset % 2) };
            let mut ones = 0;
            let mut twos = 0;
            let mut threes = 0;
            for (i, &word) in bits.low.iter().enumerate().take(end / 64 + 1).skip(w.offset / 64) {
                let lo = w.offset.saturating_sub(i * 64);
                let hi = (end - i * 64).min(63);
                let valid = mask & (u64::MAX << lo) & (u64::MAX >> (63 - hi));
                let low = word & valid;
                ones += low.count_ones() as usize;
                if let Some(high) = bits.high.get(i) {
                    twos += (high & valid).count_ones() as usize;
                    threes += (high & low).count_ones() as usize;
                }
            }
            values[0] = w.count - (ones - threes) - twos;
            values[1] = ones - threes;
            if values.len() > 2 {
                values[2] = twos - threes;
            }
            if values.len() > 3 {
                values[3] = threes;
            }
        } else {
            self.visit(w, |c, n| values[usize::from(c)] += n);
        }
    }

    pub(super) fn slide(&self) -> bool {
        !matches!(&self.data,PhaseData::Runs(runs) if runs.len()<64)
    }

    fn window_runs(&self, day: u64, poll: &WindowPoll, touched: &[u8]) -> Option<Value> {
        let order = &poll.plan.order;
        let mut groups = 1;
        for pair in touched.windows(2) {
            let [a, _, count, _] = order[usize::from(pair[0])];
            let [b, _, next, _] = order[usize::from(pair[1])];
            if b != a + 1 || count != next {
                groups += 1;
                if groups * 3 > order.len() {
                    return None;
                }
            }
        }
        let width = self.counts.len();
        let mut totals = vec![0u16; order.len() * width];
        self.visit_rows(order, |i, values| {
            for (cell, &n) in totals[i * width..].iter_mut().zip(values) {
                *cell = (n * poll.repeat) as u16;
            }
        });
        let index = |pos: u8| usize::from(order[usize::from(pos)][0]);
        let row = |i: usize| &totals[i * width..(i + 1) * width];
        let mut rows = Vec::new();
        for span in touched.chunk_by(|&a, &b| index(b) == index(a) + 1 && row(index(a)) == row(index(b))) {
            if (rows.len() + 1) * 3 > order.len() {
                return None;
            }
            let start = index(span[0]);
            rows.push(json!([start, start + span.len(), row(start)]));
        }
        let mut result = json!({"day":day,"base":poll.revision});
        result["runs"] = Value::Array(rows);
        Some(result)
    }

    pub(super) fn poll_rows(&self, day: u64, poll: &WindowPoll, changes: Option<&[usize]>, runs: bool) -> Value {
        let order = &poll.plan.order;
        if let Some(changes) = changes {
            let mut touched = [0u8; 256];
            let mut len = 0;
            for (pos, &[_, offset, count, stride]) in order.iter().enumerate() {
                let w = PhaseWindow { offset: offset.into(), count: count.into(), stride: stride.into() };
                let start = changes.partition_point(|&p| p < w.offset);
                let end = w.offset + (w.count - 1) * w.stride;
                if changes[start..].iter().take_while(|&&p| p <= end).any(|&p| (p - w.offset).is_multiple_of(w.stride))
                {
                    touched[len] = pos as u8;
                    len += 1;
                    if !runs && len * 3 > order.len() {
                        return self.rows(day, poll.repeat, order);
                    }
                }
            }
            if len == 0 {
                return json!({"day":day,"base":poll.revision,"unchanged":true});
            }
            let touched = &mut touched[..len];
            touched.sort_unstable_by_key(|&pos| order[usize::from(pos)][0]);
            if runs && len * 3 > order.len() {
                return self.window_runs(day, poll, touched).unwrap_or_else(|| self.rows(day, poll.repeat, order));
            }
            let mut values = vec![0; self.counts.len()];
            let patch = touched
                .iter()
                .map(|&pos| {
                    let [i, offset, count, stride] = order[usize::from(pos)];
                    self.tally(
                        PhaseWindow { offset: offset.into(), count: count.into(), stride: stride.into() },
                        &mut values,
                    );
                    let row = Value::Array(values.iter().map(|n| Value::from(n * poll.repeat)).collect());
                    Value::Array(vec![i.into(), row])
                })
                .collect();
            let mut result = json!({"day":day,"base":poll.revision});
            result["patch"] = Value::Array(patch);
            return result;
        }
        self.rows(day, poll.repeat, order)
    }

    fn visit_rows(&self, order: &[[u16; 4]], mut emit: impl FnMut(usize, &[usize])) {
        let mut values = vec![0; self.counts.len()];
        let group = |w: PhaseWindow| (w.stride, w.count, w.offset % w.stride);
        let slide = self.slide();
        let mut previous: Option<PhaseWindow> = None;
        for &[i, offset, count, stride] in order {
            let i = usize::from(i);
            let w = PhaseWindow { offset: offset.into(), count: count.into(), stride: stride.into() };
            if let Some(old) = previous
                && (slide || old.offset == w.offset)
                && group(old) == group(w)
                && let shift = (w.offset - old.offset) / w.stride
                && shift * 2 < w.count
            {
                if shift != 0 {
                    self.visit(PhaseWindow { count: shift, ..old }, |c, n| values[usize::from(c)] -= n);
                    self.visit(
                        PhaseWindow { offset: old.offset + old.count * old.stride, count: shift, ..old },
                        |c, n| values[usize::from(c)] += n,
                    );
                }
            } else {
                self.tally(w, &mut values);
            }
            emit(i, &values);
            previous = Some(w);
        }
    }

    pub(super) fn rows(&self, day: u64, repeat: usize, order: &[[u16; 4]]) -> Value {
        let mut result = json!({"day":day});
        result["columns"] = self.counts.iter().map(|(label, _)| Value::from(label.unwrap_or("missing"))).collect();
        let mut rows = vec![Value::Null; order.len()];
        self.visit_rows(order, |i, values| {
            rows[i] = Value::Array(values.iter().map(|n| Value::from(n * repeat)).collect());
        });
        result["rows"] = Value::Array(rows);
        result
    }

    pub(super) fn render_runs(&self, day: u64, repeat: usize, window: Option<PhaseWindow>) -> Value {
        if window.is_none()
            && repeat == 1
            && let PhaseData::Runs(rows) = &self.data
            && smaller_runs(rows.len(), self.ids["count"].as_u64().unwrap() as usize)
        {
            let mut encoded = PhaseCodes::new(rows.len());
            let mut ends = Vec::with_capacity(rows.len());
            for &(end, code) in rows {
                encoded.push(self.counts[usize::from(code)].0);
                ends.push(end);
            }
            let mut out = json!({"day":day,"ends":ends});
            encoded.finish(&mut out);
            return out;
        }
        let mut out = self.render(day, repeat, false, window);
        pack_phase_runs(&mut out);
        out
    }

    pub(super) fn render(&self, day: u64, repeat: usize, totals: bool, window: Option<PhaseWindow>) -> Value {
        let mut out = json!({"day":day});
        if totals {
            let values = window.map(|w| {
                let mut values = vec![0; self.counts.len()];
                self.tally(w, &mut values);
                values
            });
            out["counts"] = Value::Object(
                self.counts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &(label, total))| {
                        let n = values.as_ref().map_or(total, |v| v[i]);
                        (n > 0).then(|| (label.unwrap_or("missing").to_owned(), Value::from(n * repeat)))
                    })
                    .collect(),
            );
        } else if window.is_none()
            && let PhaseData::Text(text) = &self.data
        {
            let mut encoded = PhaseCodes::new(0);
            for &(label, _) in &self.counts {
                encoded.code(label);
            }
            encoded.codes = text.repeat(repeat);
            encoded.finish(&mut out);
        } else {
            let w = window.unwrap_or_else(|| PhaseWindow {
                offset: 0,
                stride: 1,
                count: self.ids["count"].as_u64().unwrap() as usize,
            });
            let mut encoded = PhaseCodes::new(w.count);
            if let PhaseData::Bits(bits) = &self.data {
                if window.is_none() {
                    for &(label, _) in &self.counts {
                        encoded.code(label);
                    }
                    encoded.codes.extend(w.bits(bits).map(|code| char::from(b'A' + code)));
                } else {
                    let mut table = [None; 4];
                    for code in w.bits(bits).map(usize::from) {
                        let c = *table[code].get_or_insert_with(|| encoded.code(self.counts[code].0));
                        encoded.codes.push(c);
                    }
                }
            } else {
                self.visit(w, |c, n| encoded.push_run(self.counts[usize::from(c)].0, n));
            }
            if repeat > 1 {
                encoded.codes = encoded.codes.repeat(repeat);
            }
            encoded.finish(&mut out);
        }
        out
    }
}
