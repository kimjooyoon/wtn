use super::*;

#[test]
fn router_candidates_round_trip_exactly_or_keep_the_original_array() {
    let encode = |ids: &[String]| serde_json::to_value(wtn::Candidates(ids)).unwrap();
    for (prefix, first, width, step, count) in [
        ("한-7-", 98, 2, 7, 40),
        ("", 0, 5, 1, 1024),
        ("x", 999999968, 9, 1, 32),
        ("job", 9, 1, 11, 30),
        ("x", 7, 4, 5, 63),
    ] {
        let mut ids = (0..count).map(|i| format!("{prefix}{:0width$}", first + i * step)).collect::<Vec<_>>();
        let value = encode(&ids);
        assert!(value.is_object());
        assert!(json_bytes(&value) < json_bytes(&json!(&ids)));
        let (_, mut decoded) = compact_jobs(&value).unwrap();
        for id in &ids {
            assert_eq!(decoded.next(), Some(id.as_str()));
        }
        assert!(decoded.next().is_none());
        ids.swap(1, 2);
        assert_eq!(encode(&ids), json!(ids));
        ids.swap(1, 2);
        ids.remove(2);
        let gaps = encode(&ids);
        assert!(gaps["gaps"].is_string());
        assert!(json_bytes(&gaps) < json_bytes(&json!(&ids)));
        let (_, mut decoded) = compact_jobs(&gaps).unwrap();
        for id in &ids {
            assert_eq!(decoded.next(), Some(id.as_str()));
        }
        assert!(decoded.next().is_none());
        ids[2] = ids[1].clone();
        assert_eq!(encode(&ids), json!(ids));
    }
    for (prefix, count) in [("a".repeat(498), 32), ("bad#".into(), 30), ("x".into(), 1025), ("짧".into(), 2)] {
        let ids = (0..count).map(|i| format!("{prefix}{i:04}")).collect::<Vec<_>>();
        assert_eq!(encode(&ids), json!(ids));
    }
}
