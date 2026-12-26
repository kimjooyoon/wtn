use super::*;

use super::arguments::compact_names;
fn valid_proof(value: &Value) -> bool {
    value.as_str().and_then(|p| p.strip_prefix("check-")).is_some_and(watch_token)
}

pub(super) fn proof_ids() -> Value {
    json!({
        "type":"object","required":["proof","scope"],"additionalProperties":false,
        "properties":{"proof":{"type":"string","pattern":"^check-[0-9a-f]{64}$"},
            "scope":{"enum":["assigned","open","both"]}},
        "description":"Use a demand proof ID. Select all matching offers at this read, including new arrivals."
    })
}

pub(super) fn draft_policy() -> Tool {
    let [("text", _), ("cost", _), policy @ ..] = draft_item().2 else { unreachable!() };
    Tool("draft_plan", "", policy, false)
}

pub(super) fn draft_item() -> Tool {
    let [("who", _), fields @ .., ("revision", _)] = DRAFT_PLAN.2 else { unreachable!() };
    Tool(DRAFT_PLAN.0, "", fields, false)
}

fn order_group() -> Tool {
    let [fields @ .., ("commit_revision", _)] = WANT_MANY.2 else { unreachable!() };
    Tool(WANT_MANY.0, "", fields, false)
}

pub(super) fn order_schema() -> Value {
    let row = order_group().schema(None)["inputSchema"].take();
    let mut columns = row.clone();
    columns["description"] = json!(
        "One group per ID. Pass reward, rules and optional maker once or as arrays aligned with ids. A null maker entry leaves that ID open."
    );
    for field in ["reward", "rules", "maker"] {
        let scalar = columns["properties"][field].take();
        let item = if field == "maker" { json!({"oneOf":[scalar,{"type":"null"}]}) } else { scalar.clone() };
        columns["properties"][field] =
            json!({"oneOf":[scalar,{"type":"array","items":item,"minItems":1,"maxItems":MAX_ORDERS}]});
    }
    json!({"oneOf":[{"type":"array","minItems":1,"maxItems":MAX_ORDERS,"items":row},columns]})
}

fn valid_order_columns(group: &Value) -> bool {
    let Some(ids) = group["ids"].as_array() else { return false };
    let valid = |field: &str, check: fn(&Value) -> bool| {
        let value = &group[field];
        match value.as_array() {
            Some(items) => {
                items.len() == ids.len() && items.iter().all(|v| (field == "maker" && v.is_null()) || check(v))
            }
            None => check(value),
        }
    };
    (1..=MAX_ORDERS).contains(&ids.len())
        && group.as_object().unwrap().keys().all(|k| order_group().2.iter().any(|p| p.0 == k))
        && ids.iter().all(|id| id.as_str().is_some_and(name))
        && valid("reward", valid_reward)
        && valid("rules", |v| v.as_str().is_some_and(|s| !s.is_empty()))
        && (group.get("maker").is_none() || valid("maker", |v| v.as_str().is_some_and(name)))
}

fn valid_reward(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (2..=1_000_000_000).contains(&n))
}

impl Tool {
    pub(super) fn valid_fields(&self, args: &Value) -> bool {
        args.as_object().is_some_and(|obj| obj.keys().all(|k| self.2.iter().any(|p| p.0 == k)))
            && self.2.iter().all(|&(field, kind)| {
                let v = &args[field];
                match kind {
                    Pick => args.get(field).is_none_or(|v| PICK.valid_fields(v)),
                    BuyGuard => args.get(field).is_none_or(|value| {
                        <market::BuyGuard as serde::Deserialize>::deserialize(value).is_ok_and(|g| {
                            let valid = |ids: &[String]| (1..=256).contains(&ids.len()) && ids.iter().all(|s| name(s));
                            g.cost > 0
                                && valid(&g.sellers)
                                && match g.approved {
                                    None => value.get("approved").is_none(),
                                    Some(a) => valid(&a.sellers) && a.sellers.windows(2).all(|pair| pair[0] < pair[1]),
                                }
                        })
                    }),
                    OrderGroups if v.is_object() => valid_order_columns(v),
                    OrderGroups => v.as_array().is_some_and(|groups| {
                        let item = order_group();
                        let mut count = 0;
                        (1..=MAX_ORDERS).contains(&groups.len())
                            && groups.iter().all(|g| {
                                if !item.valid_fields(g) {
                                    return false;
                                }
                                count += g["ids"].as_array().unwrap().len();
                                count <= MAX_ORDERS
                            })
                    }),
                    Listings => listings::valid(args, v),
                    Drafts if v.is_object() => {
                        args["best_only"] == true
                            && v.as_object().unwrap().len() == 3 + usize::from(v.get("wrap").is_some())
                            && v.get("wrap").is_none_or(valid_wrap)
                            && v["texts"].as_array().is_some_and(|texts| {
                                valid_texts(texts)
                                    && if let Some(proofs) = v["proofs"].as_array() {
                                        v["cost"].as_u64().is_some_and(|c| c < 64_000_000_000)
                                            && (1..=DEMAND_LIMIT).contains(&proofs.len())
                                            && proofs.len() * texts.len() <= MAX_PLANS
                                            && proofs
                                                .iter()
                                                .enumerate()
                                                .all(|(i, p)| valid_proof(p) && !proofs[..i].contains(p))
                                    } else {
                                        v["policy"]["ids"].get("proof").is_some()
                                            && draft_policy().valid_fields(&v["policy"])
                                            && (draft_rate(&v["costs"], texts.len()).is_some()
                                                || v["costs"].as_array().is_some_and(|costs| {
                                                    texts.len() == costs.len()
                                                        && costs
                                                            .iter()
                                                            .all(|c| c.as_u64().is_some_and(|n| n <= MAX_COST))
                                                }))
                                    }
                            })
                    }
                    Drafts => v.as_array().is_some_and(|plans| {
                        let item = draft_item();
                        (1..=MAX_PLANS).contains(&plans.len()) && plans.iter().all(|p| item.valid_fields(p))
                    }),
                    Candidates | GroupPlans => true,
                    Conditions => lineage::valid_conditions(v),
                    OptionalName => args.get(field).is_none() || v.as_str().is_some_and(name),
                    SomeNames(max) => {
                        args.get(field).is_none()
                            || v.as_array().is_some_and(|names| {
                                (1..=max).contains(&names.len()) && names.iter().all(|n| n.as_str().is_some_and(name))
                            })
                    }
                    Name => v.as_str().is_some_and(name),
                    Cursor => args.get(field).is_none() || v.as_str().is_some_and(|s| !s.is_empty()),
                    WorkText if v.is_object() => {
                        v.as_object().unwrap().len() == 2
                            && valid_wrap(&v["wrap"])
                            && v["texts"].as_array().is_some_and(|a| valid_texts(a))
                    }
                    WorkText if v.is_array() => v.as_array().is_some_and(|a| valid_texts(a)),
                    Text | WorkText => v.as_str().is_some_and(|s| !s.is_empty()),
                    Costs if v == "curve" || v == "ceiling" => true,
                    CompareCosts if args.get(field).is_none() => true,
                    Costs | CompareCosts => v.as_array().is_some_and(|a| {
                        (1..=256).contains(&a.len()) && a.iter().all(|x| x.as_u64().is_some_and(|n| n <= MAX_COST))
                    }),
                    Cost(_) if self.0 == "reuse_exact" && args.get("policy").is_some() => args.get(field).is_none(),
                    Cost(max) if self.0 == "reuse_exact" && v.is_array() => v.as_array().is_some_and(|xs| {
                        (1..=256).contains(&xs.len()) && xs.iter().all(|x| x.as_u64().is_some_and(|n| n <= max))
                    }),
                    Cost(max) if self.0 == "earnings" && v.is_array() => v.as_array().is_some_and(|batches| {
                        (1..=256).contains(&batches.len())
                            && batches.iter().all(|b| {
                                b.as_object().is_some_and(|o| o.len() == 2)
                                    && b["count"].as_u64().is_some_and(|n| (1..=32768).contains(&n))
                                    && b["cost"].as_u64().is_some_and(|n| n <= max)
                            })
                    }),
                    Cost(max) => v.as_u64().is_some_and(|n| n <= max),
                    WindowDelta => args.get(field).is_none() || v.is_boolean() || v == "runs",
                    Flag(_) => args.get(field).is_none() || v.is_boolean(),
                    NeedsRevision if v == "latest" => true,
                    DemandSince if v == "start" => true,
                    DeliveryReview | Policy | HeadSince | IfRevision | CommitRevision | NeedsRevision | DemandSince => {
                        args.get(field).is_none()
                            || v.as_str().is_some_and(|r| {
                                r.len() == 64 && r.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
                            })
                    }
                    Revision => {
                        args.get(field).is_none()
                            || v.as_str().is_some_and(|r| {
                                let digest = r.strip_prefix("snapshot-").unwrap_or(r);
                                matches!(r, "latest" | "snapshot")
                                    || digest.len() == 64 && digest.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
                            })
                    }
                    ItemBytes | EventBytes => {
                        args.get(field).is_none() || v.as_u64().is_some_and(|n| (1..=LIMIT as u64).contains(&n))
                    }
                    WindowPolls => {
                        v.as_str().is_some_and(|s| {
                            (66..=576).contains(&s.len())
                                && s.len().is_multiple_of(2)
                                && s.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
                        }) || v.as_array().is_some_and(|items| {
                            let mut seen = std::collections::HashSet::with_capacity(items.len().min(256));
                            (1..=256).contains(&items.len())
                                && items
                                    .iter()
                                    .all(|item| item.as_str().is_some_and(|s| watch_token(s) && seen.insert(s)))
                        })
                    }
                    Windows => {
                        args.get(field).is_none()
                            || (args["counts_only"] != false
                                && args["ids"].get("first").is_some()
                                && args["ids"]["count"].as_u64().is_some_and(|size| {
                                    v.as_array().is_some_and(|items| {
                                        (1..=256).contains(&items.len())
                                            && items.iter().all(|item| PhaseWindow::parse(item, size).is_some())
                                    })
                                }))
                    }
                    Repeat => {
                        args.get(field).is_none()
                            || v.as_u64().is_some_and(|n| {
                                if !(1..=32768).contains(&n) {
                                    return false;
                                }
                                let limit = 32768 / n as usize;
                                if let Some((_, _, numbers)) = job_range(&args["ids"]) {
                                    numbers.len() <= limit
                                } else if let Some((prefix, ids)) = compact_ids(&args["ids"]) {
                                    ids.split(' ').enumerate().all(|(i, id)| {
                                        i < limit && (n == 1 || prefix.len() + id.len() <= lines::events::LONG_NAME)
                                    })
                                } else {
                                    args["ids"].as_array().is_some_and(|ids| {
                                        ids.len() <= limit
                                            && (n == 1
                                                || ids.iter().all(|id| {
                                                    id.as_str().is_some_and(|id| id.len() <= lines::events::LONG_NAME)
                                                }))
                                    })
                                }
                            })
                    }
                    PolicySize => {
                        args.get(field).is_none()
                            || (args["winner_only"] == true
                                && args["include_ids"] != true
                                && v.as_u64().is_some_and(|n| {
                                    (1..=256).contains(&n)
                                        && args["costs"]
                                            .as_array()
                                            .is_some_and(|costs| costs.len().is_multiple_of(n as usize))
                                }))
                    }
                    Purchase => args.get(field).is_none() || purchase::accepts(args),
                    QueueScan => args.get(field).is_none() || v == "bounded",
                    Scan => args.get(field).is_none() || v.as_u64().is_some_and(|n| (1..=256).contains(&n)),
                    MinEarned(max) | Limit(max)
                        if v.is_array()
                            && ((self.0 == "reuse_costs" && args["costs"] == "ceiling") || self.0 == "demand") =>
                    {
                        let low = u64::from(matches!(kind, Limit(_)));
                        let values = v.as_array().unwrap();
                        (1..=256).contains(&values.len())
                            && values.iter().all(|x| x.as_u64().is_some_and(|n| (low..=max).contains(&n)))
                    }
                    MinEarned(max) | GapLimit(max) => args.get(field).is_none() || v.as_u64().is_some_and(|n| n <= max),
                    Limit(max) => args.get(field).is_none() || v.as_u64().is_some_and(|n| (1..=max).contains(&n)),
                    Amount => valid_reward(v),
                    CompactIds(_) if self.0 == "receipts" && v.get("resume").is_some() => {
                        args.get("cursor").is_some()
                            && args["retain"] != true
                            && v.as_object().is_some_and(|o| o.len() == 1)
                            && v["resume"].as_str().is_some_and(watch_token)
                    }
                    CompactIds(_) if self.0 == "draft_plan" && v.get("proof").is_some() => {
                        v.as_object().is_some_and(|o| o.len() == 2)
                            && matches!(v["scope"].as_str(), Some("assigned" | "open" | "both"))
                            && valid_proof(&v["proof"])
                    }
                    CompactIds(_) if self.0 == "earnings" && v.get("ranges").is_some() => {
                        v.as_object().is_some_and(|o| o.len() == 1) && v["ranges"].is_array() && args["cost"].is_array()
                    }
                    CompactIds(_) if v.get("first").is_some() => {
                        matches!(self.0, "earnings" | "draft_plan" | "phases" | "receipts" | "watch_phases")
                            && job_range(v).is_some()
                    }
                    CompactIds(_) if v.is_string() => compact_names(v.as_str().unwrap()),
                    CompactIds(_) if !v.is_array() => compact_ids(v).is_some_and(|(prefix, text)| {
                        (prefix.is_empty() || name(prefix))
                            && text.split(' ').enumerate().all(|(i, id)| {
                                i < 32768 && prefix.len() + id.len() <= lines::events::LONG_NAME && name(id)
                            })
                    }),
                    EarningsWatches | EarningsTargets => earnings::valid(args, v, matches!(kind, EarningsTargets)),
                    Tickets if v.is_string() => v.as_str().is_some_and(|key| {
                        key.len() == 64 && key.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
                    }),
                    Tickets => v.as_array().is_some_and(|list| {
                        let mut seen = std::collections::HashSet::new();
                        (2..=256).contains(&list.len())
                            && list.iter().all(|t| t.as_str().is_some_and(|key| name(key) && seen.insert(key)))
                    }),
                    Goods(min) => {
                        (min == 0 && args.get(field).is_none())
                            || v.as_array().is_some_and(|xs| {
                                (min..=64).contains(&xs.len())
                                    && xs
                                        .iter()
                                        .enumerate()
                                        .all(|(i, x)| x.as_str().is_some_and(good) && !xs[..i].contains(x))
                            })
                    }
                    Names(max) | CompactIds(max) => v.as_array().is_some_and(|names| {
                        (1..=max).contains(&names.len()) && names.iter().all(|n| n.as_str().is_some_and(name))
                    }),
                }
            })
    }
}
