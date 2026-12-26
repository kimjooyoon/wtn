use super::*;

impl SparseCosts {
    fn price(&self, i: usize, default: i64) -> i64 {
        let word = i / 64;
        let bit = 1u64 << (i % 64);
        if self.mask[word] & bit == 0 {
            return default;
        }
        let earlier: u32 = self.mask[..word].iter().map(|w| w.count_ones()).sum();
        let rank = earlier + (self.mask[word] & (bit - 1)).count_ones();
        let start = rank as usize * self.width;
        let mut bytes = [0; 8];
        bytes[..self.width].copy_from_slice(&self.values[start..start + self.width]);
        i64::from_le_bytes(bytes)
    }
}

impl WatchRows {
    pub(super) fn rotated(&self, rotate: usize, n: usize) -> Self {
        let mut rows = self.clone();
        let (Self::Run { start, .. } | Self::Exact(_, start) | Self::Sparse(_, start, _) | Self::Priced { start, .. }) =
            &mut rows;
        *start = ((usize::from(*start) + rotate) % n) as u8;
        rows
    }

    pub(super) fn shift_parts(&self, shift: usize, n: usize) -> Self {
        match self {
            Self::Sparse(data, start, old) => {
                Self::Sparse(data.clone(), *start, ((usize::from(*old) + shift) % n) as u8)
            }
            Self::Run { cost, delta, .. } | Self::Priced { cost, delta, .. } => {
                self.rotated(shift, n).priced(n, *cost, *delta)
            }
            Self::Exact(..) => Self::pack(n, |i| (self.part((i + shift) % n, n), self.at(i, n).1)),
        }
    }

    pub(super) fn order(&self) -> Option<&Rc<[u64]>> {
        match self {
            Self::Run { .. } => None,
            Self::Sparse(data, ..) => data.base.order(),
            Self::Exact(rows, _) | Self::Priced { rows, .. } => Some(rows),
        }
    }

    pub(super) fn priced(self, n: usize, cost: i64, delta: i64) -> Self {
        match self {
            Self::Run { step, .. } => Self::Run { first: self.at(0, n).0 as u8, step, cost, delta, start: 0 },
            Self::Sparse(data, start, shift) => {
                data.base.rotated(usize::from(start) + usize::from(shift), n).priced(n, cost, delta)
            }
            Self::Exact(rows, origin) => Self::Priced { rows, origin, start: 0, cost, delta },
            Self::Priced { rows, origin, start, .. } => Self::Priced {
                rows,
                origin: ((usize::from(origin) + usize::from(start)) % n) as u8,
                start: 0,
                cost,
                delta,
            },
        }
    }

    pub(super) fn patched(self, n: usize, patch: &Value) -> Option<Self> {
        let mut costs = [0i64; 256];
        let flatten = matches!(self, Self::Sparse(..)) || n < 16;
        if flatten {
            for (i, v) in costs[..n].iter_mut().enumerate() {
                *v = self.at(i, n).1;
            }
        }
        let mut mask = [0u64; 4];
        let mut bits = 0i64;
        let mut last = 0;
        let mut count = 0;
        visit_cost_patch(patch, |i, v| {
            costs[i] = v;
            mask[i / 64] |= 1 << (i % 64);
            bits |= v;
            last = i;
            count += 1;
        })?;
        if last >= n {
            return None;
        }
        if flatten {
            return Some(self.with_costs(n, |i| costs[i]));
        }
        let width = 8 - bits.leading_zeros() as usize / 8;
        let mut values = Vec::with_capacity(width * count);
        for (word, mut pending) in mask.into_iter().enumerate() {
            while pending != 0 {
                let i = word * 64 + pending.trailing_zeros() as usize;
                values.extend_from_slice(&costs[i].to_le_bytes()[..width]);
                pending &= pending - 1;
            }
        }
        Some(Self::Sparse(Rc::new(SparseCosts { base: self, mask, width, values: values.into_boxed_slice() }), 0, 0))
    }

    pub(super) fn with_costs(self, n: usize, value: impl Fn(usize) -> i64) -> Self {
        let cost = value(0);
        let delta = value(1 % n) - cost;
        if (2..n).all(|i| value(i) == cost + i as i64 * delta) {
            return self.priced(n, cost, delta);
        }
        if n < 32 {
            return Self::pack(n, |i| (self.at(i, n).0, value(i)));
        }
        let mut costs = [0; 256];
        for (i, v) in costs[..n].iter_mut().enumerate() {
            *v = value(i);
        }
        self.indexed_costs(&costs[..n])
    }

    pub(super) fn indexed_costs(self, costs: &[i64]) -> Self {
        let n = costs.len();
        let candidate = |cost: i64, delta: i64| {
            let mut mask = [0u64; 4];
            let mut count = 0;
            let mut bits = 0i64;
            for (i, &v) in costs.iter().enumerate() {
                if v != cost + i as i64 * delta {
                    mask[i / 64] |= 1 << (i % 64);
                    bits |= v;
                    count += 1;
                }
            }
            let width = 8 - bits.leading_zeros() as usize / 8;
            (count * width, width, mask, cost, delta)
        };
        let mut best = candidate(0, 0);
        for (j, step) in [(0, 1), (n / 2, 1), (n - 3, 1), (1, 2), (0, 2)] {
            let delta = (costs[j + step] - costs[j]) / step as i64;
            let cost = costs[j] - j as i64 * delta;
            if (cost, delta) == (best.3, best.4) || costs[j + 2 * step] != costs[j] + 2 * step as i64 * delta {
                continue;
            }
            let trial = candidate(cost, delta);
            if trial.0 < best.0 {
                best = trial;
                if best.0 == 0 {
                    break;
                }
            }
        }
        let (size, width, mask, cost, delta) = best;
        if size + std::mem::size_of::<SparseCosts>() >= std::mem::size_of_val(costs) {
            return Self::pack(n, |i| (self.at(i, n).0, costs[i]));
        }
        let mut values = Vec::with_capacity(size);
        for (i, &v) in costs.iter().enumerate() {
            if mask[i / 64] & (1 << (i % 64)) != 0 {
                values.extend_from_slice(&v.to_le_bytes()[..width]);
            }
        }
        let data = SparseCosts { base: self.priced(n, cost, delta), mask, width, values: values.into_boxed_slice() };
        Self::Sparse(Rc::new(data), 0, 0)
    }

    pub(super) fn part(&self, i: usize, n: usize) -> usize {
        if let Self::Sparse(data, start, shift) = self {
            data.base.at((i + usize::from(*start) + usize::from(*shift)) % n, n).0
        } else {
            self.at(i, n).0
        }
    }

    pub(super) fn offset(&self, base: &[u8], base_rows: Option<&Self>) -> Option<usize> {
        let n = base.len();
        let first = usize::from(base[self.part(0, n)]);
        let offset = (n - first) % n;
        if let Some(base_rows) = base_rows {
            if let (Self::Run { step: a, .. }, Self::Run { step: b, .. }) = (base_rows, self) {
                return (a == b).then_some(offset);
            }
            if let (Some(a), Some(b)) = (base_rows.order(), self.order())
                && Rc::ptr_eq(a, b)
            {
                return Some(offset);
            }
        }
        (1..n).all(|i| usize::from(base[self.part(i, n)]) == (first + i) % n).then_some(offset)
    }

    pub(super) fn new(batches: &[Value], order: &[usize]) -> Self {
        let n = batches.len();
        let mut parts = [0u8; 256];
        for i in 0..n {
            parts[order.get(i).copied().unwrap_or(i)] = i as u8;
        }
        let row = |i: usize| (usize::from(parts[i]), batches[i]["cost"].as_i64().unwrap());
        Self::pack(n, row)
    }

    pub(super) fn pack(n: usize, row: impl Fn(usize) -> (usize, i64)) -> Self {
        let (first, cost) = row(0);
        let (next, second) = row(1 % n);
        let run = Self::Run {
            first: first as u8,
            step: ((next + n - first) % n) as u8,
            cost,
            delta: second - cost,
            start: 0,
        };
        if (0..n).all(|i| run.at(i, n) == row(i)) {
            return run;
        }
        Self::Exact(
            (0..n)
                .map(|i| {
                    let (part, cost) = row(i);
                    ((cost as u64) << 8) | part as u64
                })
                .collect(),
            0,
        )
    }

    pub(super) fn at(&self, i: usize, n: usize) -> (usize, i64) {
        let (Self::Run { start, .. } | Self::Exact(_, start) | Self::Sparse(_, start, _) | Self::Priced { start, .. }) =
            self;
        let i = i + usize::from(*start);
        let i = if i >= n { i - n } else { i };
        match self {
            Self::Run { first, step, cost, delta, .. } => {
                ((usize::from(*first) + i * usize::from(*step)) % n, cost + i as i64 * delta)
            }
            Self::Priced { rows, origin, cost, delta, .. } => {
                let j = i + usize::from(*origin);
                let part = rows[if j >= n { j - n } else { j }] & 255;
                (part as usize, cost + i as i64 * delta)
            }
            Self::Sparse(data, _, shift) => {
                let (part, cost) = data.base.at(i, n);
                let part = if *shift == 0 { part } else { data.base.part((i + usize::from(*shift)) % n, n) };
                (part, data.price(i, cost))
            }
            Self::Exact(rows, _) => ((rows[i] & 255) as usize, (rows[i] >> 8) as i64),
        }
    }
}
