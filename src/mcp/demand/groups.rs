use super::*;

impl OrderIds {
    pub(super) fn push(&mut self, id: &str, assigned: bool) {
        let list = if assigned { &mut self.assigned } else { &mut self.open };
        list.reserve(id.len() + 1);
        list.push_str(id);
        list.push(' ');
    }

    pub(super) fn capacity(&self) -> usize {
        self.assigned.capacity() + self.open.capacity()
    }

    pub(super) fn compact(list: &mut String) {
        if list.len() < 256 {
            return;
        }
        let mut names = list.split_terminator(' ');
        let first = names.next().unwrap();
        let mut prefix = &first[..first.floor_char_boundary(first.len() - 1)];
        let mut count = 1;
        for id in names {
            if id.len() <= prefix.len() || !id.starts_with(prefix) {
                let same = prefix.bytes().zip(id.bytes()).take_while(|(a, b)| a == b).count();
                prefix = &prefix[..prefix.floor_char_boundary(same.min(id.len() - 1))];
            }
            if prefix.len() < 4 {
                return;
            }
            count += 1;
        }
        if count == 1 {
            return;
        }
        let mut compact = String::with_capacity(list.len() + 2 - prefix.len() * (count - 1));
        compact.push(' ');
        compact.push_str(prefix);
        compact.push(' ');
        for id in list.split_terminator(' ') {
            compact.push_str(&id[prefix.len()..]);
            compact.push(' ');
        }
        *list = compact;
    }

    pub(super) fn parts(list: &str) -> (&str, &str) {
        list.strip_prefix(' ').and_then(|s| s.split_once(' ')).unwrap_or(("", list))
    }

    pub(super) fn bytes(list: &str, count: usize) -> usize {
        let (prefix, suffixes) = Self::parts(list);
        suffixes.len() + (prefix.len() + 2) * count
    }

    pub(super) fn render(list: &str, count: usize, packed: bool) -> Result<Value, String> {
        let (prefix, suffixes) = Self::parts(list);
        if packed {
            if suffixes.split_terminator(' ').count() != count {
                return Err("Demand IDs disagree with ranking".into());
            }
            return Ok(json!({"prefix":prefix,"suffixes":suffixes.trim_end_matches(' ')}));
        }
        let ids: Vec<_> = suffixes
            .split_terminator(' ')
            .map(|suffix| {
                let mut id = String::with_capacity(prefix.len() + suffix.len());
                id.push_str(prefix);
                id.push_str(suffix);
                Value::String(id)
            })
            .collect();
        if ids.len() != count {
            return Err("Demand IDs disagree with ranking".into());
        }
        Ok(Value::Array(ids))
    }
}

impl Default for Payers {
    fn default() -> Self {
        Self::Map(PayerTotals::new())
    }
}

impl Payers {
    pub(super) fn map(&mut self) -> &mut PayerTotals {
        if let Self::Small(pairs) = self {
            let mut map = PayerTotals::new();
            for (name, pair) in pairs.iter_mut() {
                if pair.1 != 0 {
                    map.insert(std::mem::take(name), *pair);
                }
            }
            *self = Self::Map(map);
        }
        match self {
            Self::Map(map) => map,
            Self::Small(_) => unreachable!(),
        }
    }

    pub(super) fn name_bytes(&self) -> usize {
        match self {
            Self::Small(pairs) => pairs.iter().map(|(name, _)| name.len()).sum(),
            Self::Map(map) => map.keys().map(|name| name.len()).sum(),
        }
    }
}

impl Group {
    pub(super) fn primary(&self, screened: bool) -> i64 {
        if !screened {
            self.assigned_earned
        } else if self.paying < 2 {
            0
        } else {
            self.assigned_earned.min(self.earned - self.largest)
        }
    }

    pub(super) fn score(&self, screened: bool) -> (i64, i64) {
        (self.primary(screened), self.earned)
    }

    pub(super) fn update(&mut self, c: &deals::DemandChange, orders: isize) -> Option<()> {
        self.most = self.most.max(c.reward.sum());
        let (fee, payout) = c.reward.split_fee();
        let sign = orders as i64;
        let earned = sign.checked_mul(payout.earned as i64)?;
        let payers = self.payers.map();
        let (value, count) = payers.entry(c.payer.clone()).or_default();
        *count = count.checked_add_signed(orders)?;
        *value += earned;
        if *count == 0 {
            payers.remove(&c.payer);
        }
        self.orders = self.orders.checked_add_signed(orders)?;
        self.gross = self.gross.checked_add_signed(sign.checked_mul(c.reward.sum() as i64)?)?;
        self.fee = self.fee.checked_add_signed(sign.checked_mul(fee.sum() as i64)?)?;
        self.earned += earned;
        if c.assigned {
            self.assigned_count = self.assigned_count.checked_add_signed(orders)?;
            self.assigned_earned += earned;
        }
        self.accounts = payers.len();
        self.paying = payers.values().filter(|(v, _)| *v > 0).count();
        self.largest = payers.values().map(|(v, _)| *v).max().unwrap_or(0);
        Some(())
    }
}
