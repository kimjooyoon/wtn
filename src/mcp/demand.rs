mod cache;
mod groups;
mod pages;
#[cfg(test)]
mod policies;
#[cfg(test)]
mod polls;
#[cfg(test)]
mod ranking;
mod scan;
mod shared;

use super::*;
pub(super) use scan::plan_work;
use scan::scan_work;

#[derive(Default)]
struct OrderIds {
    assigned: String,
    open: String,
}

type PayerTotals = std::collections::BTreeMap<lines::Name, (i64, usize)>;

enum Payers {
    Small(Box<[(lines::Name, (i64, usize)); 2]>),
    Map(PayerTotals),
}

#[derive(Default)]
pub(super) struct Group {
    pub(super) orders: usize,
    pub(super) most: u64,
    pub(super) assigned_count: usize,
    ids: Option<Box<OrderIds>>,
    payers: Payers,
    accounts: usize,
    paying: usize,
    largest: i64,
    gross: u64,
    fee: u64,
    earned: i64,
    assigned_earned: i64,
}

fn policy_size(args: &Value, policy: Option<&DemandPolicy>) -> Option<usize> {
    policy.map_or_else(|| args["policy_size"].as_u64().map(|n| n as usize), |p| p.size)
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct DemandChoice(u64);

impl DemandChoice {
    fn new((index, cost, limit): (usize, i64, usize)) -> Self {
        const { assert!(MAX_COST <= u64::MAX >> 16 && DEMAND_LIMIT <= u8::MAX as usize) };
        Self((cost as u64) << 16 | (limit as u64) << 8 | u64::from(u8::try_from(index).unwrap()))
    }

    fn terms(self) -> (usize, i64, usize) {
        ((self.0 & 255) as usize, (self.0 >> 16) as i64, ((self.0 >> 8) & 255) as usize)
    }
}

#[derive(Clone, Copy)]
enum WinnerItems {
    Groups,
    Ids { packed: bool },
}

impl WinnerItems {
    fn requested(args: &Value) -> Option<Self> {
        if args["include_groups"] == true {
            Some(Self::Groups)
        } else if args["winner_only"] == true && args["include_ids"] == true {
            Some(Self::Ids { packed: args["packed"] == true })
        } else {
            None
        }
    }
}

pub(super) struct DemandPolicy {
    size: Option<usize>,
    delta: bool,
    items: Option<WinnerItems>,
    token: String,
    who: String,
    cost: u64,
    assigned: bool,
    choice_sum: u64,
    choices: Rc<[DemandChoice]>,
}

impl DemandPolicy {
    fn compile(slot: Option<u8>, args: &Value, peers: (&[Session], &[Session])) -> Self {
        let size = policy_size(args, None);
        let choices: Rc<[DemandChoice]> = if size.is_some() {
            demand_choices(args).map(DemandChoice::new).collect()
        } else {
            let mut cheapest = [None; DEMAND_LIMIT];
            for (i, price, limit) in demand_choices(args) {
                let current = &mut cheapest[limit - 1];
                if current.is_none_or(|(_, old, _)| price < old) {
                    *current = Some((i, price, limit));
                }
            }
            let mut choices: Rc<[_]> = cheapest.into_iter().flatten().map(DemandChoice::new).collect();
            Rc::get_mut(&mut choices).unwrap().sort_unstable_by_key(|c| c.terms().0);
            choices
        };
        let choice_sum = choices.iter().fold(0u64, |sum, c| sum.wrapping_add(c.0));
        let choices = peers
            .0
            .iter()
            .chain(peers.1)
            .filter_map(|s| s.demand_policy.as_ref())
            .filter(|p| p.choice_sum == choice_sum)
            .take(4)
            .find(|p| p.choices == choices)
            .map_or(choices, |p| p.choices.clone());
        let token = deals::hash(&serde_json::to_vec(&("demand-policy-v1", slot, args)).unwrap());
        Self {
            token,
            size,
            choice_sum,
            delta: args["delta"] == true,
            items: WinnerItems::requested(args),
            who: args["who"].as_str().unwrap().to_owned(),
            cost: args["cost"].as_u64().unwrap(),
            assigned: args["assigned_only"] == true,
            choices,
        }
    }
}

fn demand_choices(args: &Value) -> impl Iterator<Item = (usize, i64, usize)> + '_ {
    let limits = args["limit"].as_array();
    let top = args["limit"].as_u64().unwrap_or(10) as usize;
    args["costs"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(move |(i, p)| (i, p.as_i64().unwrap(), limits.map_or(top, |a| a[i].as_u64().unwrap() as usize)))
}

pub(super) struct Demand {
    keep: usize,
    id_limit: usize,
    key: Option<(String, String)>,
    marker: deals::DemandMarker,
    rank: Ranking,
    alternate: Option<Box<Ranking>>,
}

const DEMAND_ID_BYTES: usize = 32 * 1024;
const RECENT_DEMAND_BYTES: usize = 384 * 1024;
const RECENT_DEMAND: usize = 32;

pub(super) struct Ranking {
    screened: bool,
    assigned_only: bool,
    scanned: usize,
    skipped: usize,
    total: usize,
    next: Option<lines::Name>,
    rows: Vec<(lines::Name, Group)>,
    thresholds: Vec<i64>,
    incremental: bool,
    tail: Option<DemandTail>,
    programs: std::collections::BTreeMap<lines::Name, usize>,
}

struct DemandTail {
    score: (i64, i64),
    proof: lines::Name,
    bytes: usize,
}

const TOO_MANY_KEYS: &str = "Too many distinct demand keys. Page with plan_work.";

fn proof_part(proof: &str) -> u8 {
    match proof.as_bytes().get(6) {
        Some(b'0'..=b'3') => 0,
        Some(b'4'..=b'7') => 1,
        Some(b'8'..=b'b') => 2,
        _ => 3,
    }
}

const MAX_PROGRAMS: usize = 640;

fn fits_demand_cache(groups: usize, pairs: usize, key_budget: usize) -> bool {
    groups <= 640 && pairs <= 2048 && key_budget <= 192 * 1024
}

pub(super) fn read(
    m: &mut Market,
    first: &str,
    args: &Value,
    session: &mut Session,
    peers: (&[Session], &[Session]),
    cache: &mut RouterCache,
    revision: &mut Option<String>,
) -> Result<Value, String> {
    let since = args["since"].as_str();
    let save = args["save_policy"] == true;
    let policy = if save {
        Some(Rc::new(DemandPolicy::compile(session.slot, args, peers)))
    } else if let Some(id) = args["policy"].as_str() {
        Some(
            session
                .demand_policy
                .as_ref()
                .filter(|p| p.token == id && p.who == first && args["cost"] == p.cost)
                .ok_or("demand_policy_expired: repeat save_policy with since=start")?
                .clone(),
        )
    } else {
        None
    };
    let winner = policy.is_some() || args["winner_only"] == true;
    let live = since.is_some() || (winner && args.get("revision").is_none());
    let expected = if live { "latest" } else { args["revision"].as_str().unwrap_or_default() };
    let mut internal = None;
    let shared = session.slot.is_some() && first.len() <= lines::events::LONG_NAME;
    let ledger = if shared && expected.is_empty() {
        snapshot(m, "latest", &mut internal)?
    } else {
        snapshot(m, expected, revision)?
    };
    let screened = policy.is_some() || args["screened"] == true;
    let assigned_only = policy.as_ref().map_or(args["assigned_only"] == true, |p| p.assigned);
    let limit = args["limit"].as_u64().unwrap_or(10) as usize;
    let delta = policy.as_ref().map_or(args["delta"] == true, |p| p.delta);
    let token = |version: &str| {
        if let Some(p) = &policy {
            return deals::hash(format!("demand-poll-v1:{}:{version}", p.token).as_bytes());
        }
        let default_limit = Value::from(limit);
        let key = (
            match (args["curve_only"] == true, delta) {
                (true, true) if winner => "demand-winner-delta-v1",
                (true, false) if winner => "demand-winner-v1",
                (true, true) => "demand-curve-delta-v1",
                (true, false) => "demand-curve-v1",
                (false, true) => "demand-delta-v1",
                (false, false) => "demand-v1",
            },
            version,
            first,
            &args["cost"],
            &args["costs"],
            args.get("limit").unwrap_or(&default_limit),
            screened,
            assigned_only,
            args["include_ids"] == true,
            args["packed"] == true,
        );
        if args["include_groups"] == true {
            deals::hash(&serde_json::to_vec(&(key, "groups")).unwrap())
        } else if let Some(size) = args.get("policy_size") {
            deals::hash(&serde_json::to_vec(&(key, size)).unwrap())
        } else {
            deals::hash(&serde_json::to_vec(&key).unwrap())
        }
    };
    let poll = since.and(revision.as_deref()).map(token);
    if since.is_some() && since == poll.as_deref() {
        *revision = None;
        return Ok(json!({"unchanged":true}));
    }
    let version = if shared { revision.as_deref().or(internal.as_deref()) } else { None };
    let items = policy.as_ref().map_or_else(|| WinnerItems::requested(args), |p| p.items);
    let rows = if items.is_some() {
        if let Some(p) = &policy {
            p.choices.iter().map(|c| c.terms().2).max().unwrap_or(limit)
        } else {
            args["limit"]
                .as_array()
                .and_then(|a| a.iter().filter_map(Value::as_u64).max())
                .map_or(limit, |n| n as usize)
        }
    } else if policy.is_some() || args["curve_only"] == true {
        0
    } else {
        limit
    };
    let demand = cache.demand_rank(ledger, first, screened, assigned_only, version, rows)?;
    demand.keep = demand.keep.max(rows);
    let track = delta && (!winner || items.is_some() || policy_size(args, policy.as_deref()).is_some());
    let reuse = track
        && session.subscription.as_deref().and_then(|s| s.demand.as_ref()).is_some_and(|(version, day, marker)| {
            if *day != ledger.day || since.is_none_or(|s| s != token(version)) {
                return false;
            }
            match demand.marker.skipped_since(marker) {
                Some(skipped) => winner || skipped == 0,
                None => {
                    winner
                        && assigned_only
                        && ledger
                            .demand_totals_since(marker, &demand.marker)
                            .is_some_and(|(_, mut changes)| changes.all(|(change, _)| !change.assigned))
                }
            }
        });
    let mut page = if reuse {
        json!({"unchanged":true})
    } else if let Some(p) = &policy {
        demand.rank.curve(ledger, first, args, limit, Some(p))?
    } else {
        demand.page(ledger, first, args, limit)?
    };
    if let Some(format) = items
        && let Some(count) = page["winner"]["count"].as_u64()
    {
        let selection = json!({"cost":page["winner"]["cost"],"include_ids":matches!(format,WinnerItems::Ids{..}),"packed":matches!(format,WinnerItems::Ids{packed:true})});
        let mut selected = demand.page(ledger, first, &selection, count as usize)?;
        page["winner"]["items"] = selected["items"].take();
    }
    if track && let Some(version) = revision.as_ref() {
        let poll = (version.clone(), ledger.day, demand.marker.clone());
        session.subscription.get_or_insert_default().demand = Some(poll);
    }
    if let Some(poll) = poll {
        page["poll"] = poll.into();
    }
    if save {
        page["policy"] = policy.as_ref().unwrap().token.clone().into();
        session.demand_policy = policy;
    }
    Ok(page)
}
