#[path = "../common/mod.rs"]
mod common;
mod paging;
mod refused;
mod retry;
mod sequences;
mod slots;

use serde_json::Value;

fn proof() -> String {
    format!("sha256-{}", deals::hash(b"x"))
}

fn expand(ids: &Value) -> Vec<String> {
    if let Some(text) = ids.as_str() {
        return text.split(' ').map(String::from).collect();
    }
    if let Some(list) = ids.as_array() {
        return list.iter().map(|id| id.as_str().unwrap().into()).collect();
    }
    let prefix = ids["prefix"].as_str().unwrap();
    if let Some(suffixes) = ids["suffixes"].as_str() {
        return suffixes.split(' ').map(|suffix| format!("{prefix}{suffix}")).collect();
    }
    let first = ids["first"].as_str().unwrap();
    let (start, width) = (first.parse::<u64>().unwrap(), first.len());
    let step = ids["step"].as_u64().unwrap_or(1);
    let mut next = start;
    let numbers: Vec<u64> = match ids["gaps"].as_str() {
        Some(gaps) => std::iter::once(start)
            .chain(gaps.split(' ').map(|gap| {
                next += gap.parse::<u64>().unwrap();
                next
            }))
            .collect(),
        None => (0..ids["count"].as_u64().unwrap()).map(|i| start + i * step).collect(),
    };
    numbers.into_iter().map(|n| format!("{prefix}{n:0width$}")).collect()
}

// Preview fields name their jobs in one of two ways.
fn planned(plan: &Value) -> Vec<String> {
    expand(if plan["ids"].is_null() { plan } else { &plan["ids"] })
}

fn percentiles(mut all: Vec<f64>) -> [f64; 2] {
    all.sort_by(f64::total_cmp);
    [50, 95].map(|percent| all[(all.len() * percent / 100).min(all.len() - 1)])
}

fn say_time(name: &str, all: Vec<f64>) {
    for (percent, value) in ["p50", "p95"].into_iter().zip(percentiles(all)) {
        println!("measured {name}.{percent} {value:.1} us");
    }
}
