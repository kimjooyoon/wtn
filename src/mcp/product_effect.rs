use super::*;

const INVALID: &str = "invalid needs diff";

// Price changes are private to the needs diff. Recognize only its typed summary.
fn external_listed(group: &Value) -> bool {
    use serde::Deserialize;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Listed<'a> {
        increased: u32,
        decreased: u32,
        unchanged: u32,
        #[serde(default)]
        unknown: u32,
        #[serde(rename = "net_saved")]
        _net_saved: i64,
        #[serde(borrow)]
        first: Vec<(&'a str, u64, u64, u64, u64)>,
    }

    let Ok(stats) = Listed::deserialize(group) else { return false };
    let known = u64::from(stats.increased) + u64::from(stats.decreased) + u64::from(stats.unchanged);
    group.is_object()
        && u32::try_from(known + u64::from(stats.unknown)).is_ok()
        && stats.first.len() as u64 <= known.min(50)
        && stats.first.iter().all(|(name, was, now, old, new)| !name.is_empty() && old <= was && new <= now)
}

fn summary(revision: String, raw: &str) -> Result<Value, String> {
    let diff: Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
    let mut effect = json!({"basis":"plan","revision":revision,"meets":0,"too_dear":0,"closer":0,"loses":0});
    for (key, group) in diff.as_object().ok_or(INVALID)? {
        match key.as_str() {
            "saves" if group.is_i64() => continue,
            "external_listed" if external_listed(group) => continue,
            "meets" | "too_dear" | "closer" | "loses" | "cheaper" | "dearer" | "farther" => {
                let count = group.get("count").and_then(Value::as_u64).ok_or(INVALID)?;
                let count = u32::try_from(count).map_err(|_| INVALID)?;
                if let Some(field) = effect.get_mut(key.as_str()) {
                    *field = count.into();
                }
            }
            _ => return Err(INVALID.into()),
        }
    }
    Ok(effect)
}

pub(super) fn run(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    let line = super::listings::product_line(who, args)?;
    let id = args["id"].as_str().ok_or("missing listing ID")?;
    let (document, revision) = m.needs.read_versioned()?;
    if document.get(id, |_, _| ()).is_some() {
        return Err("existing listing ID".into());
    }
    let diff = needs::TOOL.data(&mut m.needs, "diff", &line).map_err(|_| "cannot plan product")?;
    if m.needs.read_versioned()?.1 != revision {
        return Err("needs changed, plan again".into());
    }
    summary(revision, &diff)
}

#[test]
fn effect_counts_all_changes_without_exposing_samples_or_prices() {
    let diff = json!({
        "meets":{"count":51,"first":[{"need":"n","cost":7}]},
        "too_dear":{"count":2},"closer":{"count":3},"loses":{"count":4},
        "cheaper":{"count":1},"dearer":{"count":2},"farther":{"count":1},"saves":-5
    });
    assert_eq!(
        summary("r".into(), &diff.to_string()).unwrap(),
        json!({"basis":"plan","revision":"r","meets":51,"too_dear":2,"closer":3,"loses":4})
    );
    assert_eq!(
        summary("s".into(), "{}").unwrap(),
        json!({"basis":"plan","revision":"s","meets":0,"too_dear":0,"closer":0,"loses":0})
    );
}

#[test]
fn effect_rejects_malformed_counts_instead_of_reporting_zero() {
    for raw in ["", "null", "[]", r#"{"error":"failed"}"#, r#"{"meets":{}}"#, r#"{"loses":null}"#] {
        assert!(summary("r".into(), raw).is_err());
    }
    for count in [json!(null), json!(false), json!("1"), json!(-1), json!(1.5), json!(1u64 << 32)] {
        let diff = json!({"meets":{"count":1},"too_dear":{"count":count}});
        assert!(summary("r".into(), &diff.to_string()).is_err());
    }
}

#[test]
fn listed_price_samples_stay_out_of_the_plan_and_invalid_extensions_are_refused() {
    let listed = json!({"decreased":1,"first":[["n",5,2,5,0]],"increased":0,"net_saved":5,"unchanged":0});
    let effect = |detail: &Value| {
        summary(
            "r".into(),
            &json!({
                "meets":{"count":2},"cheaper":{"count":1},"saves":3,"external_listed":detail
            })
            .to_string(),
        )
    };
    let expected = json!({"basis":"plan","revision":"r","meets":2,"too_dear":0,"closer":0,"loses":0});
    assert_eq!(effect(&listed).unwrap(), expected);
    let mut more = listed.clone();
    more["unknown"] = 1.into();
    assert_eq!(effect(&more).unwrap(), expected);
    for (key, bad) in [
        ("first", json!([["n", 5]])),
        ("decreased", json!(0)),
        ("increased", json!(-1)),
        ("unchanged", json!(1u64 << 32)),
        ("net_saved", json!(false)),
        ("unknown", Value::Null),
        ("other", json!(1)),
    ] {
        let mut changed = listed.clone();
        changed[key] = bad;
        assert!(effect(&changed).is_err());
    }
    for bad in [Value::Null, json!({}), json!([1, 0, 0, 0, 0, []])] {
        assert!(effect(&bad).is_err());
    }
}
