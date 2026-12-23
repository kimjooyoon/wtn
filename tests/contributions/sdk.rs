// One public behaviour, kept offline: the text blocks that an MCP server makes of a tool's result in
// modelcontextprotocol/python-sdk. A string is a block as it is, a list gives a block for each item.
// Until v2.3.0 other values were JSON with indent=2 and an empty list gave nothing. Since v2.4.0 JSON is
// compact (pull 4158) and an empty list gives `[]` (pull 4086). These are models: the SDK itself doesn't run.
use serde_json::Value;

pub type Server = fn(&Value) -> Vec<String>;

fn blocks(value: &Value, empty: &[&str], json: fn(&Value) -> String) -> Vec<String> {
    let one = |value: &Value| value.as_str().map_or_else(|| json(value), str::to_string);
    match value.as_array() {
        Some(items) if items.is_empty() => empty.iter().map(|text| text.to_string()).collect(),
        Some(items) => items.iter().map(one).collect(),
        None => vec![one(value)],
    }
}

fn compact(value: &Value) -> String {
    value.to_string()
}

fn indented(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap()
}

fn spaced(value: &Value) -> String {
    compact(value).replace("\":", "\": ").replace(",\"", ", \"")
}

fn escaped(value: &Value) -> String {
    let escape = |c: char| if c.is_ascii() { c.to_string() } else { format!("\\u{:04x}", c as u32) };
    compact(value).chars().map(escape).collect()
}

pub fn v2_3(value: &Value) -> Vec<String> {
    blocks(value, &[], indented)
}

pub fn v2_4(value: &Value) -> Vec<String> {
    blocks(value, &["[]"], compact)
}

/// Versions of v2.4.0 that are each wrong in one way.
pub const DEFECTS: [(&str, Server); 5] = [
    ("indented", |value| blocks(value, &["[]"], indented)),
    ("silent", |value| blocks(value, &[], compact)),
    ("spaced", |value| blocks(value, &["[]"], spaced)),
    ("joined", |value| vec![compact(value)]),
    ("escaped", |value| blocks(value, &["[]"], escaped)),
];

pub struct Release {
    pub name: &'static str,
    pub right: Server,
    /// What the SDK did before or after: a suite that can't tell is no regression suite.
    pub regression: Server,
}
pub const RELEASES: [Release; 2] = [
    Release { name: "v2.3.0", right: v2_3, regression: v2_4 },
    Release { name: "v2.4.0", right: v2_4, regression: v2_3 },
];
pub const INPUTS: [&str; 5] = ["[]", r#"{"a":1}"#, r#"["x","y"]"#, r#"{"한":1}"#, r#""x""#];

/// The common terms: the version and every input. The expected output isn't in them, only a CI run tells.
pub fn rules(release: &Release) -> String {
    let inputs: String = INPUTS.iter().map(|input| format!("; has case {input} =>")).collect();
    format!("starts suite {}{inputs}", release.name)
}

/// The hypothesis: three operators take it up and two order again. Undecided without a new release or three teams.
pub fn reordered(release: Option<&str>, teams: usize, again: usize) -> &'static str {
    match (release, teams) {
        (None, _) => "on hold: no new release",
        (_, ..3) => "sample too small",
        _ if again >= 2 => "holds",
        _ => "fails",
    }
}

/// A suite is text that can be delivered: `case INPUT => BLOCKS` in JSON, anything else is a remark.
pub fn suite(version: &str, inputs: &[&str], server: Server) -> String {
    let case = |input: &&str| {
        let value = serde_json::from_str(input).unwrap();
        format!("\ncase {input} => {}", serde_json::to_string(&server(&value)).unwrap())
    };
    format!("suite {version}") + &inputs.iter().map(case).collect::<String>()
}

pub fn cases(suite: &str) -> Vec<(Value, Vec<String>)> {
    let case = |line: &str| {
        let (input, output) = line.strip_prefix("case ")?.split_once(" => ")?;
        Some((serde_json::from_str(input).ok()?, serde_json::from_str(output).ok()?))
    };
    suite.lines().filter_map(case).collect()
}

/// Runs every case. A suite without cases tells nothing, so it passes nothing.
pub fn passes(suite: &str, server: Server) -> bool {
    let cases = cases(suite);
    !cases.is_empty() && cases.iter().all(|(input, output)| server(input) == *output)
}

/// What a suite says of the right version and of each defect: only run results, never what it claims.
pub fn verdicts(suite: &str) -> (bool, Vec<&'static str>) {
    let caught = DEFECTS.iter().filter(|(_, server)| !passes(suite, *server)).map(|(name, _)| *name);
    (passes(suite, v2_4), if cases(suite).is_empty() { vec![] } else { caught.collect() })
}

#[test]
fn each_defect_is_caught_by_its_own_input_and_remarks_catch_nothing() {
    for (input, caught) in [
        ("[]", &["silent"][..]),
        (r#"{"a":1}"#, &["indented", "spaced"]),
        (r#"["x","y"]"#, &["joined"]),
        (r#"{"한":1}"#, &["indented", "spaced", "escaped"]),
        (r#""x""#, &["joined"]),
    ] {
        assert_eq!(verdicts(&suite("v2.4.0", &[input], v2_4)), (true, caught.to_vec()), "{input}");
    }
    assert_eq!(verdicts("suite v2.4.0\nall of it was tested"), (false, vec![]));
    let old = suite("v2.3.0", &["[]", r#"{"a":1}"#], v2_3);
    assert!(passes(&old, v2_3) && !passes(&old, v2_4));
    assert!(old.contains(r#"case [] => []"#) && old.contains(r#"{\n  \"a\": 1\n}"#), "{old}");
}
