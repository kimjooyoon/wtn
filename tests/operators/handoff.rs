use super::*;

#[test]
fn operator_can_select_one_offline_vector_before_any_submission() {
    let map: Value = serde_json::from_str(include_str!("../../spec/graph.json")).unwrap();
    let node = map["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "handoff").unwrap();
    assert_eq!(node["in"], json!(["outside"]));
    let entry = &node["example"];
    assert_eq!(entry["file"], "trials/outside/handoff.json");
    let bytes = include_bytes!("../../trials/outside/handoff.json");
    assert_eq!(entry["sha256"], deals::hash(bytes));
    assert_eq!(entry["bytes"], bytes.len());
    let packet: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(packet["v"], entry["v"]);
    assert_eq!(packet["v"], "wtn.handoff.1");
    assert_eq!(packet["audience"], "software_agent_operator");
    assert_eq!(packet["authority"], "none");
    assert_eq!(packet["interest"]["default"], "local");
    for key in ["pay", "run", "send", "install"] {
        assert_eq!(packet[key], false);
    }
    for key in ["fee", "reward"] {
        assert_eq!(packet[key], 0);
    }
    let group = &packet["suite"]["tests"][0];
    let rows = group["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 9);
    assert_eq!(rows.iter().filter(|r| r["valid"] == true).count(), 1);
    for (i, case) in rows.iter().enumerate() {
        assert_eq!(case["valid"], case["data"] == group["schema"]["const"]);
        assert_eq!(packet.pointer(&entry["pointer"].as_str().unwrap().replace("{i}", &i.to_string())), Some(case));
    }
    assert!(packet.pointer("/suite/tests/0/tests/9").is_none());
}
