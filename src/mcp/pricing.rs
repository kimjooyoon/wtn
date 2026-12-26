use super::*;

pub(super) struct RewardCurve {
    marker: deals::ExactMarker,
    floor: u64,
    limit: usize,
    totals: Vec<u64>,
}

impl RewardCurve {
    fn new(marker: deals::ExactMarker, floor: u64, limit: usize, mut totals: Vec<u64>) -> Self {
        let mut sum = 0;
        for reward in &mut totals {
            sum += *reward;
            *reward = sum;
        }
        Self { marker, floor, limit, totals }
    }

    fn insert(&mut self, earned: u64) {
        if earned <= self.floor {
            return;
        }
        let (position, sum) = profitable_prefix(&self.totals, earned);
        if position == self.limit {
            return;
        }
        if self.totals.len() == self.limit {
            self.totals.pop();
        }
        for total in &mut self.totals[position..] {
            *total += earned;
        }
        self.totals.insert(position, sum + earned);
    }

    fn remove(&mut self, earned: u64) {
        let (position, sum) = profitable_prefix(&self.totals, earned);
        if self.totals.get(position) != Some(&(sum + earned)) {
            return;
        }
        if self.totals.len() == self.limit {
            let last = self.totals[self.limit - 1];
            let previous = if self.limit == 1 { 0 } else { self.totals[self.limit - 2] };
            self.floor = self.floor.max(last - previous);
        }
        self.totals.remove(position);
        for total in &mut self.totals[position..] {
            *total -= earned;
        }
    }

    fn covers(&self, floor: u64, limit: usize) -> bool {
        limit <= self.totals.len() || (self.totals.len() < self.limit && floor >= self.floor)
    }
}

#[derive(Default)]
pub(super) struct MarketCurves {
    misses: u8,
    revision: String,
    rows: Vec<(Box<str>, RewardCurve)>,
}

impl MarketCurves {
    fn get(&mut self, ledger: &deals::Ledger, revision: &str, who: &str, floor: u64, limit: usize) -> &RewardCurve {
        let same = self.revision == revision;
        let pos = self.rows.iter().position(|(name, _)| name.as_ref() == who);
        if same
            && let Some(i) = pos
            && self.rows[i].1.covers(floor, limit)
        {
            return &self.rows[i].1;
        }
        let old = pos.map(|i| self.rows.remove(i));
        if !same {
            self.rows.clear();
            self.misses = 0;
            revision.clone_into(&mut self.revision);
        } else if self.rows.len() == 8 {
            self.misses = (self.misses + 1) % 4;
            self.rows.remove(if self.misses == 0 { 0 } else { 7 });
        }
        let (name, mut prior) = old.map_or_else(|| (who.into(), None), |(name, c)| (name, Some(c)));
        let marker = ledger.exact_marker(who);
        let mut search_limit = limit;
        if let Some(curve) = prior.as_mut()
            && curve.marker != marker
            && let Some(changes) = ledger.exact_changes_since(&curve.marker)
        {
            let covered = curve.covers(floor, limit);
            for change in changes {
                match change {
                    deals::ExactChange::Added(v) => curve.insert(u64::from(v)),
                    deals::ExactChange::Removed(v) => curve.remove(u64::from(v)),
                }
            }
            if covered && !curve.covers(floor, limit) {
                search_limit += 16;
            }
            curve.marker = marker.clone();
        }
        let prior = prior.filter(|c| same || c.marker == marker);
        let bounds = prior.as_ref().map(|c| (c.floor, c.limit));
        let curve = if let Some(c) = prior.filter(|c| c.covers(floor, limit)) {
            c
        } else {
            let (low, n) = bounds.map_or((floor, search_limit), |(f, n)| (floor.min(f), search_limit.max(n)));
            RewardCurve::new(marker, low, n, ledger.exact_rewards(who, low, n).collect())
        };
        self.rows.push((name, curve));
        &self.rows.last().unwrap().1
    }
}

#[derive(serde::Serialize)]
pub(super) struct Ceilings {
    count: Vec<u16>,
    day: u64,
    earned: Vec<u64>,
    limit: Value,
    margin: Vec<u64>,
    max_unit_cost: Vec<Option<u64>>,
    min_margin: Value,
    revision: String,
    who: String,
}

pub(super) fn reuse_costs(
    m: &mut Market,
    actor: Option<&str>,
    args: &mut Value,
    session: &mut Session,
    market: &mut MarketCurves,
) -> Result<Payload, String> {
    let costs = args["costs"].take();
    let who = args["who"].as_str().unwrap();
    lines::events::name(who, lines::events::LONG_NAME)?;
    let floor = costs.as_array().and_then(|list| list.iter().filter_map(Value::as_u64).min()).unwrap_or(0);
    let limits = args["limit"].as_array();
    let minima = args["min_margin"].as_array();
    let limit = limits
        .and_then(|xs| xs.iter().filter_map(Value::as_u64).max())
        .or_else(|| args["limit"].as_u64())
        .unwrap_or(10) as usize;
    let minimum = args["min_margin"].as_u64().unwrap_or(0);
    let (ledger, revision) = m.deals.read_versioned()?;
    let curve = if let Some(token) = args["resume"].as_str() {
        if actor != Some(who) {
            return Err("Use resume only for this session's maker".into());
        }
        let set = retained_set(&mut session.retained, token)?;
        let marker = ledger.exact_marker(who);
        if !set.curve.as_ref().is_some_and(|c| c.marker == marker && c.covers(floor, limit)) {
            let mut rewards = Vec::new();
            let mut buffer = lines::Name::default();
            for id in set.rank(ledger, &revision, who).take(limit) {
                let reward = proof_job(ledger, id.resolve(&mut buffer), who)?.reward.split_fee().1.earned;
                if reward <= floor {
                    break;
                }
                rewards.push(reward);
            }
            set.curve = Some(Box::new(RewardCurve::new(marker, floor, limit, rewards)));
        }
        set.curve.as_deref().unwrap()
    } else {
        market.get(ledger, &revision, who, floor, limit)
    };
    let totals = &curve.totals;
    let totals = &totals[..limit.min(totals.len())];
    if let Some(rows) = limits.or(minima) {
        let size = rows.len();
        let mut columns = Box::new(Ceilings {
            count: Vec::with_capacity(size),
            day: ledger.day,
            earned: Vec::with_capacity(size),
            limit: limit.into(),
            margin: Vec::with_capacity(size),
            max_unit_cost: Vec::with_capacity(size),
            min_margin: minimum.into(),
            revision,
            who: who.into(),
        });
        for i in 0..size {
            let n = limits.map_or(limit, |xs| xs[i].as_u64().unwrap() as usize);
            let min = minima.map_or(minimum, |xs| xs[i].as_u64().unwrap());
            let (cost, count, earned, margin) = ceiling_row(&totals[..n.min(totals.len())], min);
            columns.count.push(count);
            columns.earned.push(earned);
            columns.margin.push(margin);
            columns.max_unit_cost.push(cost);
        }
        if limits.is_some() {
            columns.limit = args["limit"].take();
        }
        if args["min_margin"].is_array() {
            columns.min_margin = args["min_margin"].take();
        }
        return Ok(Payload::Columns(columns));
    }
    let mut result = json!({"who":who,"revision":revision,"day":ledger.day,"limit":limit,"min_margin":minimum});
    if let Value::Array(costs) = costs {
        compare_costs(Some(&mut result), costs, totals, |_| minimum);
    } else if costs == "ceiling" {
        let (cost, count, earned, margin) = ceiling_row(totals, minimum);
        result["max_unit_cost"] = cost.into();
        result["count"] = count.into();
        result["earned"] = earned.into();
        result["margin"] = margin.into();
    } else {
        result["totals"] = json!(totals);
    }
    Ok(Payload::Plain(result))
}

fn ceiling_row(totals: &[u64], minimum: u64) -> (Option<u64>, u16, u64, u64) {
    match wtn::ceiling_prefix(totals, minimum) {
        Some((unit, count, earned)) => {
            (Some(unit), u16::try_from(count).unwrap(), earned, earned - unit * count as u64)
        }
        None => (None, 0, 0, 0),
    }
}

pub(super) fn compare_costs(
    result: Option<&mut Value>,
    mut costs: Vec<Value>,
    totals: &[u64],
    minimum: impl Fn(usize) -> u64,
) -> (usize, u64, u64) {
    let capacity = if result.is_some() { costs.len() } else { 0 };
    let mut earned = Vec::with_capacity(capacity);
    let mut margins = Vec::with_capacity(capacity);
    let mut eligible = Vec::with_capacity(capacity);
    let mut best = (false, 0);
    let mut selected = (0, 0, 0);
    for (i, cost) in costs.iter_mut().enumerate() {
        let unit = cost.as_u64().unwrap();
        let (n, amount) = profitable_prefix(totals, unit);
        let margin = amount - unit * n as u64;
        let required = minimum(i);
        let score = (n > 0 && margin >= required, margin);
        if i == 0 || score > best {
            best = score;
            selected = (i, unit, required);
        }
        if result.is_some() {
            *cost = Value::from(n);
            earned.push(Value::from(amount));
            margins.push(Value::from(margin));
            eligible.push(Value::Bool(score.0));
        }
    }
    if let Some(out) = result {
        out["counts"] = Value::Array(costs);
        out["earned"] = Value::Array(earned);
        out["margins"] = Value::Array(margins);
        out["eligible"] = Value::Array(eligible);
    }
    selected
}

#[cfg(test)]
mod tests;
