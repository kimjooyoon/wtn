use super::*;

const INVALID: &str = "invalid needs diff";

fn summary(revision: String, raw: &str) -> Result<Value, String> {
    let diff: Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
    let mut effect = json!({"basis":"plan","revision":revision,"meets":0,"too_dear":0,"closer":0,"loses":0});
    for (key, group) in diff.as_object().ok_or(INVALID)? {
        match key.as_str() {
            "saves" if group.is_i64() => continue,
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
