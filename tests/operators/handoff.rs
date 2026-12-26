use super::*;

#[test]
fn operator_can_select_one_offline_vector_before_any_submission() {
    let map: Value = serde_json::from_str(include_str!("../../spec/graph.json")).unwrap();
    let node = map["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "handoff").unwrap();
    assert_eq!(node["in"], json!(["outside"]));
    let entry = &node["example"];
    assert_eq!(entry["file"], "trials/handoff.json");
    let bytes = include_bytes!("../../trials/handoff.json");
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

#[test]
fn regression_packet_is_outside_the_submission_scan() {
    let tmp = Trials::new("handoff");
    let shelf = tmp.0.join("trials/outside");
    fs::create_dir_all(&shelf).unwrap();
    let index: Value = serde_json::from_str(include_str!("../../spec/graph.json")).unwrap();
    let node = index["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "handoff").unwrap();
    let file = node["example"]["file"].as_str().unwrap();
    assert_eq!(file, "trials/handoff.json");
    let bytes = include_bytes!("../../trials/handoff.json");
    fs::write(tmp.0.join(file), bytes).unwrap();
    fs::write(shelf.join("README.md"), "").unwrap();
    let scan = || tmp.command(&["check"]).env("WTN_OUTSIDE", &shelf).output().unwrap();
    let empty = scan();
    assert!(empty.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&empty.stdout).unwrap(), json!({"files":0,"refused":0}));
    fs::write(shelf.join("handoff.json"), bytes).unwrap();
    let refused = scan();
    assert!(!refused.status.success());
    let row: Value = serde_json::from_slice(refused.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
    assert_eq!(row["refused"], "not_packed");
}
