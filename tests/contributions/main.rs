// Contributions on the real ledger: what is delivered, checked, paid and kept. Test points only: no cash.
#[path = "../agent/mod.rs"]
mod agent;
mod bodies;
mod floors;
mod reorder;
mod resale;
mod rewards;
mod sdk;

use agent::{Agent, Market};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs};

const MAKER: &[&str] = &["--as", "maker"];

pub fn file(market: &Market) -> String {
    fs::read_to_string(market.0.join("market.deals")).unwrap()
}

/// Why a call was refused, by the tool or by its schema.
pub fn refusal(agent: &mut Agent, name: &str, args: Value) -> String {
    let reply = agent.call(name, args);
    let text =
        if reply["result"]["isError"] == true { agent::text_of(&reply).into() } else { reply["error"].to_string() };
    assert_ne!(text, "null", "{name} was accepted: {reply}");
    text
}

pub fn events(ledger: &str, event: &str) -> usize {
    ledger.lines().filter(|line| line.split(' ').next() == Some(event)).count()
}

/// The same ledger, opened for `who` by a process that has seen nothing of it.
pub fn replayed(name: &str, who: &str, ledger: &str, calls: &[(&str, Value)]) -> Vec<Value> {
    let market = Market::new(name, ledger);
    let mut agent = Agent::new(&market.0, &["--as", who]);
    calls.iter().map(|(name, args)| agent.ok(name, args.clone())).collect()
}

pub fn ids_of(value: &Value) -> BTreeSet<String> {
    value.as_array().into_iter().flatten().map(|id| id.as_str().unwrap().to_string()).collect()
}

pub fn measured(name: &str, value: impl std::fmt::Display, unit: &str) {
    println!("measured {name} {value} {unit}");
}

pub fn answered(question: &str, answer: impl std::fmt::Display) {
    println!("answered {question} = {answer}");
}

pub fn earnings(agent: &mut Agent, who: &str, ids: &[String], cost: u64) -> Value {
    agent.ok("earnings", json!({"who":who,"ids":ids,"cost":cost}))
}
