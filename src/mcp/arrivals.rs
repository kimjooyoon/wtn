use super::*;

#[derive(PartialEq)]
pub(super) enum RetainedIds {
    Names(Vec<lines::Name>),
    Range { first: u32, step: u32, count: usize, width: usize },
    Numbers { values: Box<[u32]>, width: usize },
}

impl Default for RetainedIds {
    fn default() -> Self {
        Self::Names(Vec::new())
    }
}

impl RetainedIds {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Names(ids) => ids.len(),
            Self::Range { count, .. } => *count,
            Self::Numbers { values, .. } => values.len(),
        }
    }

    pub(super) fn get<'a>(&'a self, prefix: &'a str, i: usize) -> RetainedId<'a> {
        match self {
            Self::Names(ids) => RetainedId::Name(prefix, &ids[i]),
            Self::Range { first, step, width, .. } => RetainedId::Number(prefix, first + step * i as u32, *width),
            Self::Numbers { values, width } => RetainedId::Number(prefix, values[i], *width),
        }
    }

    fn decimal_key(n: u32, width: usize) -> (u32, usize) {
        let len = width.max(n.max(1).ilog10() as usize + 1);
        (n * 10u32.pow((9 - len) as u32), len)
    }

    pub(super) fn position(&self, suffix: &str) -> Option<usize> {
        let number = |width: usize| {
            if !(width..=9).contains(&suffix.len())
                || suffix.starts_with('+')
                || (suffix.len() > width && suffix.starts_with('0'))
            {
                return None;
            }
            suffix.parse::<u32>().ok()
        };
        match self {
            Self::Names(ids) => ids.binary_search_by(|id| id.as_str().cmp(suffix)).ok(),
            Self::Range { first, step, count, width } => {
                let offset = number(*width)?.checked_sub(*first)?;
                if offset == 0 {
                    return Some(0);
                }
                let i = offset.checked_div(*step)? as usize;
                (i < *count && offset.is_multiple_of(*step)).then_some(i)
            }
            Self::Numbers { values, width } => {
                let key = |&n: &u32| Self::decimal_key(n, *width);
                values.binary_search_by_key(&key(&number(*width)?), key).ok()
            }
        }
    }

    pub(super) fn numbers(first: &str, step: i64, ranks: Vec<usize>) -> Self {
        let width = first.len();
        let start = first.parse::<i64>().unwrap();
        let number = |i: usize| u32::try_from(start + step * i as i64).unwrap();
        let low = number(ranks[0]);
        let high = number(*ranks.last().unwrap());
        if Self::decimal_key(low, width).1 != Self::decimal_key(high, width).1 {
            let mut values: Box<[u32]> = ranks.into_iter().map(number).collect();
            values.sort_unstable_by_key(|&n| Self::decimal_key(n, width));
            return Self::Numbers { values, width };
        }
        let stride = ranks.get(1).map_or(0, |&i| number(i) - low);
        if ranks.windows(2).all(|w| number(w[1]) - number(w[0]) == stride) {
            Self::Range { first: low, step: stride, count: ranks.len(), width }
        } else {
            Self::Numbers { values: ranks.into_iter().map(number).collect(), width }
        }
    }
}

#[derive(Default)]
pub(super) struct Arrivals {
    pub(super) curve: Option<Box<RewardCurve>>,
    pub(super) token: String,
    pub(super) prefix: String,
    pub(super) ids: Rc<RetainedIds>,
    pub(super) revision: String,
    pub(super) phases: Option<deals::PhaseMarker>,
    pub(super) marker: Option<deals::ExactMarker>,
    pub(super) ranked: Rc<[u16]>,
    pub(super) paid: usize,
    pub(super) sequential: Option<bool>,
}

pub(super) enum RetainedId<'a> {
    Name(&'a str, &'a lines::Name),
    Number(&'a str, u32, usize),
}

impl<'a> RetainedId<'a> {
    pub(super) fn resolve(self, buffer: &'a mut lines::Name) -> &'a lines::Name {
        buffer.clear();
        match self {
            Self::Name("", suffix) => return suffix,
            Self::Name(prefix, suffix) => {
                buffer.push_str(prefix);
                buffer.push_str(suffix);
            }
            Self::Number(prefix, n, width) => {
                buffer.push_str(prefix);
                push_job_number(buffer, n, width);
            }
        }
        buffer
    }
}

impl Arrivals {
    pub(super) fn watched(group: deals::PhaseIds, token: String) -> Self {
        let (prefix, ids) = match group {
            deals::PhaseIds::Names { mut prefix, mut tails } => {
                if tails.first().is_some_and(String::is_empty)
                    && let Some(last) = prefix.pop()
                {
                    for tail in &mut tails {
                        tail.insert(0, last);
                    }
                }
                (prefix, RetainedIds::Names(tails.into_iter().map(lines::Name::from).collect()))
            }
            deals::PhaseIds::Numbers { prefix, first, step, ranks } => {
                (prefix, RetainedIds::numbers(&first, step, ranks))
            }
        };
        Self { token, prefix, ids: Rc::new(ids), ..Self::default() }
    }

    pub(super) fn share_rank(&mut self, peers: (&[Session], &[Session]), revision: &str, marker: &deals::ExactMarker) {
        if self.revision == revision || self.marker.as_ref() == Some(marker) {
            return;
        }
        if let Some(other) = peers.0.iter().chain(peers.1).filter_map(|s| s.retained.as_deref()).find(|r| {
            r.paid == 0
                && r.token == self.token
                && r.revision == revision
                && r.marker.as_ref() == Some(marker)
                && r.prefix == self.prefix
                && r.ids == self.ids
        }) {
            self.ids = other.ids.clone();
            self.ranked = other.ranked.clone();
            self.sequential = other.sequential;
            self.paid = 0;
            self.marker = Some(marker.clone());
        }
    }

    fn outside_only(&self, ledger: &deals::Ledger) -> bool {
        let (Some(marker), Some(phases)) = (&self.marker, &self.phases) else { return false };
        ledger.exact_changes_since(marker).is_some()
            && ledger.phase_ids_since(phases).is_some_and(|ids| {
                ids.iter().all(|id| id.strip_prefix(&self.prefix).and_then(|s| self.ids.position(s)).is_none())
            })
    }

    pub(super) fn rank(
        &mut self,
        ledger: &deals::Ledger,
        revision: &str,
        who: &str,
    ) -> impl Iterator<Item = RetainedId<'_>> {
        let full_key = |net: u32, gross: u32, i: u16| ((!net).to_be_bytes(), (!gross).to_be_bytes(), i);
        let marker = ledger.exact_marker(who);
        if self.revision != revision && self.marker.as_ref() != Some(&marker) && !self.outside_only(ledger) {
            watching::searched(watching::Search::Watched);
            let mut small = Vec::<u32>::new();
            let mut wide = Vec::new();
            let mut sources = ledger.paid_sources(who);
            let mut consider = |i: usize, id: &str| {
                watching::searched(watching::Search::Job);
                let Some(c) = available_offer(ledger, id, who) else { return };
                let earned = c.reward.split_fee().1.earned;
                if earned == 0 || !c.proof.starts_with("sha256-") {
                    return;
                }
                if sources.lookup(c.proof).is_none() {
                    return;
                }
                let i = u16::try_from(i).unwrap();
                if let (Ok(net), Ok(gross)) = (u8::try_from(earned), u8::try_from(c.amount)) {
                    let [hi, lo] = i.to_be_bytes();
                    small.push(u32::from_be_bytes([!net, !gross, hi, lo]));
                } else {
                    wide.push(full_key(u32::try_from(earned).unwrap(), u32::try_from(c.amount).unwrap(), i));
                }
            };
            let count = self.ids.len();
            if count < 4096
                || ledger
                    .visit_proof_ids_below(who, count / 8, |id| {
                        if let Some(i) = id.strip_prefix(&self.prefix).and_then(|s| self.ids.position(s)) {
                            consider(i, id);
                        }
                    })
                    .is_none()
            {
                let mut buffer = lines::Name::default();
                for i in 0..count {
                    consider(i, self.ids.get(&self.prefix, i).resolve(&mut buffer));
                }
            }
            fn store(set: &mut Arrivals, positions: impl ExactSizeIterator<Item = u16> + Clone) {
                set.sequential = None;
                if positions.len() == set.ids.len() {
                    let reverse = positions.clone().next().is_some_and(|i| i != 0);
                    if positions
                        .clone()
                        .enumerate()
                        .all(|(i, k)| usize::from(k) == if reverse { positions.len() - 1 - i } else { i })
                    {
                        set.sequential = Some(reverse);
                    }
                }
                set.ranked = if set.sequential.is_some() { Rc::default() } else { positions.collect() };
            }
            small.sort_unstable();
            wide.sort_unstable();
            if wide.is_empty() {
                store(self, small.iter().map(|&k| k as u16));
            } else if small.is_empty() {
                store(self, wide.iter().map(|k| k.2));
            } else {
                let len = small.len() + wide.len();
                let mut compact = small
                    .iter()
                    .map(|key| {
                        let [e, a, hi, lo] = key.to_be_bytes();
                        full_key(u32::from(!e), u32::from(!a), u16::from_be_bytes([hi, lo]))
                    })
                    .peekable();
                let mut full = wide.iter().copied().peekable();
                store(
                    self,
                    (0..len).map(move |_| match (compact.peek(), full.peek()) {
                        (Some(x), Some(y)) if x < y => compact.next().unwrap().2,
                        (_, Some(_)) => full.next().unwrap().2,
                        _ => compact.next().unwrap().2,
                    }),
                );
            }
            self.paid = 0;
        }
        if self.ids.len() >= 256 && (self.phases.is_none() || self.marker.as_ref() != Some(&marker)) {
            self.phases = Some(ledger.phase_marker());
        }
        self.marker = Some(marker);
        if self.revision != revision {
            revision.clone_into(&mut self.revision);
        }
        let len = if self.sequential.is_some() { self.ids.len() } else { self.ranked.len() };
        let set = &*self;
        (set.paid..len).map(move |pos| {
            let index = match set.sequential {
                Some(false) => pos,
                Some(true) => len - 1 - pos,
                None => usize::from(set.ranked[pos]),
            };
            set.ids.get(&set.prefix, index)
        })
    }
}

pub(super) fn keep_arrivals(slot: &mut Option<Box<Arrivals>>, arrivals: Arrivals) -> &mut Arrivals {
    let set = slot.get_or_insert_with(Box::default);
    **set = arrivals;
    set
}

pub(super) fn retained_set<'a>(
    retained: &'a mut Option<Box<Arrivals>>,
    token: &str,
) -> Result<&'a mut Arrivals, String> {
    retained
        .as_deref_mut()
        .filter(|set| set.token == token)
        .ok_or_else(|| "arrivals_expired: reconcile outstanding offers before restarting the watch".into())
}

#[cfg(test)]
mod tests;
