use super::*;

struct Dependency {
    takes: std::ops::Range<usize>,
    gives: std::ops::Range<usize>,
}

#[derive(Default)]
struct Supply {
    all: Held,
    dependent: Vec<Dependency>,
    bound: HashMap<lines::Name, (lines::Name, lines::Name)>,
}

impl Supply {
    fn verify(
        &self,
        document: &Document,
        need: &str,
        offers: &[String],
        evidence: &mut Evidence<'_>,
    ) -> Result<(), String> {
        if self.bound.is_empty() {
            return Ok(());
        }
        document
            .get(need, |goal, _| {
                let mut require = |item: &str| {
                    if let Some((id, maker)) = self.bound.get(item)
                        && !goal.has.contains(&item)
                    {
                        evidence.require(id, item, goal.by, maker)?;
                    }
                    Ok::<_, String>(())
                };
                for item in &self.all.takes {
                    require(item)?;
                }
                for offer in offers {
                    if let Some(id) = offer.strip_prefix("offer ").and_then(|s| s.split_once(' ')).map(|p| p.0) {
                        document
                            .get(parts(id).1, |product, _| product.takes.iter().copied().try_for_each(&mut require))
                            .ok_or("input_missing")??;
                    }
                }
                Ok(())
            })
            .ok_or("input_missing")?
    }

    fn supported(&self, has: &[&str]) -> Held {
        let held = &self.all;
        let mut live = vec![true; held.gives.len()];
        let mut waiting = HashMap::<&str, Vec<usize>>::new();
        let mut remaining = Vec::with_capacity(self.dependent.len());
        for (i, dep) in self.dependent.iter().enumerate() {
            live[dep.gives.clone()].fill(false);
            remaining.push(dep.takes.len());
            for item in &held.takes[dep.takes.clone()] {
                waiting.entry(item).or_default().push(i);
            }
        }
        let mut ready = has.to_vec();
        for (item, &available) in held.gives.iter().zip(&live) {
            if available {
                ready.push(item);
            }
        }
        while let Some(item) = ready.pop() {
            if let Some(users) = waiting.remove(item) {
                for i in users {
                    remaining[i] -= 1;
                    if remaining[i] == 0 {
                        for j in self.dependent[i].gives.clone() {
                            live[j] = true;
                            ready.push(&held.gives[j]);
                        }
                    }
                }
            }
        }
        let gives = held.gives.iter().zip(live).filter(|(_, keep)| *keep).map(|(item, _)| item.clone()).collect();
        Held { gives, cost: held.cost, ..Held::default() }
    }
}

fn held(document: &Document, deals: &Ledger, need: &str) -> Result<(Supply, HashSet<String>), String> {
    let (mut supply, mut last) = (Supply::default(), HashMap::new());
    let Some((payer, every)) = document.get(need, |need, _| (need.by.to_string(), need.every)) else {
        return Ok(Default::default());
    };
    for (id, claim) in deals.called(need) {
        if claim.payer != payer {
            continue;
        }
        let (wanted, product) = parts(&id);
        if let Some((stem, _)) = id.rsplit_once('.')
            && stem != wanted
            && (stem == need
                || (wanted == need && document.get(stem, |s, _| s.kind == "need" && s.by == payer) == Some(true)))
        {
            return Err(format!("ambiguous legacy order {id} for {stem} or {wanted}"));
        }
        if wanted != need {
            continue;
        }
        let is_new = every.is_none_or(|days| deals.day < claim.offered + days);
        let counts = match claim.phase {
            Phase::Offered | Phase::Funding | Phase::Disputed => true,
            Phase::Open | Phase::Paid => is_new,
            _ => false,
        };
        last.entry(product.to_string()).or_insert(claim.phase);
        if !counts {
            continue;
        }
        document.get(product, |product, _| {
            if product.kind == "product" && product.by == claim.by {
                for &item in &product.gives {
                    if deals::is_proof(item) {
                        supply.bound.entry(item.into()).or_insert_with(|| (id.as_str().into(), claim.by.clone()));
                    }
                }
                let held = &mut supply.all;
                let first = held.gives.len();
                held.gives.extend(owned(&product.gives));
                held.cost += product.cost.unwrap_or(0).max(deals::least());
                if claim.phase != Phase::Paid && !product.takes.is_empty() {
                    let start = held.takes.len();
                    held.takes.extend(owned(&product.takes));
                    supply
                        .dependent
                        .push(Dependency { takes: start..held.takes.len(), gives: first..held.gives.len() });
                }
            }
        });
    }
    last.retain(|_, phase| *phase == Phase::Cancelled);
    Ok((supply, last.into_keys().collect()))
}

pub(super) fn open_offers(
    document: &Document,
    deals: &Ledger,
    need: &str,
    known: &Known,
    cancelled: &HashSet<(String, String)>,
    evidence: &mut Evidence<'_>,
) -> Result<Vec<String>, String> {
    open_offers_at(document, deals, need, known, cancelled, (0, None), evidence).map(|o| o.0)
}

pub(super) fn open_offers_at(
    document: &Document,
    deals: &Ledger,
    need: &str,
    known: &Known,
    cancelled: &HashSet<(String, String)>,
    (minimum, search): (u32, Option<&Search<'_>>),
    evidence: &mut Evidence<'_>,
) -> Result<(Vec<String>, Option<u64>), String> {
    let (buyer, budget) = document.get(need, |need, _| (need.by.to_string(), need.budget)).unwrap_or_default();
    let offer = |product: &Statement| {
        let cost = product.cost.unwrap_or(0).max(deals::least());
        let proof = proof(deals, product).unwrap_or_default();
        let mut digits = itoa::Buffer::new();
        let cost = digits.format(cost);
        let mut line = String::with_capacity(
            11 + need.len() + product.name.len() + buyer.len() + cost.len() + product.by.len() + proof.len(),
        );
        line.push_str("offer ");
        line.push_str(need);
        line.push('.');
        let prefix = line.len();
        let explicit = round_prefix(need).is_some();
        for round in 0u64.. {
            line.truncate(prefix);
            if explicit || round != 0 {
                line.push_str(itoa::Buffer::new().format(round));
                if document.get(&line["offer ".len()..], |s, _| s.kind == "need") == Some(true) {
                    continue;
                }
                line.push('.');
            }
            line.push_str(product.name);
            if !deals.has(&line["offer ".len()..]) {
                break;
            }
        }
        for word in [buyer.as_str(), cost, product.by, proof] {
            if !word.is_empty() {
                line.push(' ');
                line.push_str(word);
            }
        }
        line
    };
    let praise = |product: &Statement, enough| praise(document, deals, product, enough).map(|(score, _)| score);
    let plan = |held: &Held, gone: &HashSet<String>| {
        let (failed, poor) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let can_take = |product: &Statement| {
            if search.is_some_and(|s| !s.allows(product.by, product.name)) {
                return false;
            }
            let bond = deals::bond(product.cost.unwrap_or(0).max(deals::least()));
            let has = has(deals, product.by);
            if has < bond && proof(deals, product).is_none() {
                let mut poor = poor.borrow_mut();
                if poor.len() < POOR {
                    poor.push(format!("# {}: {} needs {bond} for the bond, and has {has}", product.name, product.by));
                }
                return false;
            }
            if gone.contains(product.name)
                || (!cancelled.is_empty() && cancelled.contains(&(product.by.into(), product.name.into())))
            {
                return false;
            }
            let has_failed = has_failed(deals, product, &buyer);
            if let Some(phase) = has_failed {
                failed.borrow_mut().push(match phase {
                    Phase::Refuted => format!("# {}: {buyer} won the last dispute about it", product.name),
                    _ => format!(
                        "# {}: the last order of {buyer} came to nothing; to try again: add {}",
                        product.name,
                        offer(product)
                    ),
                });
            }
            has_failed.is_none()
        };
        let own = Known::default();
        let mut raw_cost = 0u64;
        let order = needs::priced_offers_scoped(
            document,
            need,
            (held, if gone.is_empty() { known } else { &own }),
            can_take,
            praise,
            (minimum, deals::is_proof),
            |product, _, cost| {
                raw_cost += cost;
                offer(product)
            },
        );
        let failed = failed.into_inner();
        let poor = poor.into_inner();
        let order = order
            .map_err(|error| [error].into_iter().chain(failed.clone()).chain(poor).collect::<Vec<_>>().join(" "))?;
        Ok::<_, String>((order.lines, failed, order.stable_from, raw_cost))
    };
    let (supply, gone) = held(document, deals, need)?;
    let held = &supply.all;
    let plan = |held: &Held| {
        plan(held, &gone).or_else(|error| if gone.is_empty() { Err(error) } else { plan(held, &HashSet::new()) })
    };
    let mut best = plan(held);
    if !held.takes.is_empty()
        && !best.as_ref().is_ok_and(|best| best.3 == 0)
        && let Some(supported) = document.get(need, |need, _| supply.supported(&need.has))
        && let Ok(anew) = plan(&supported)
        && best.as_ref().map_or(true, |best| anew.3 < best.3)
    {
        best = Ok(anew);
    }
    let (mut open, failed, stable_from, _) = best?;
    supply.verify(document, need, &open, evidence)?;
    let comes_back = document.get(need, |need, _| need.every.is_some()) == Some(true);
    open.retain(|line| line.starts_with("offer ") || line.starts_with("# add "));
    open.extend(failed.into_iter().filter(|why| why.contains(": add ")));
    if let Some(limit) = budget {
        let total = u128::from(held.cost) + u128::from(Price::of(&open).cost);
        if total > u128::from(limit) {
            if minimum == 0
                && deals::least() > 1
                && let Ok(alternative) =
                    open_offers_at(document, deals, need, known, cancelled, (deals::least() as u32, search), evidence)
            {
                return Ok(alternative);
            }
            return Err(format!("this costs {total}, and {buyer} has {limit} for it"));
        }
    }
    if comes_back
        && let Some(offer) = open.iter().find(|offer| offer.starts_with("offer ") && offer.split(' ').count() > 5)
    {
        let thing = offer.rsplit(' ').next().unwrap_or_default();
        return Err(format!("what meets {thing} once does so for ever, and everybody can read it then"));
    }
    Ok((open, if minimum == 0 { stable_from } else { None }))
}
