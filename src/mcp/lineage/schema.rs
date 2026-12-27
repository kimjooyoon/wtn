use super::*;

pub(in crate::mcp) const VERSION_LINEAGE: Tool = Tool(
    "version_lineage",
    "Per condition the final state of a recorded version and its history through the parents only, with regressions. passes follows the recorded policies. conflict=reviewers disagree. history has [version,state] where the state differs from the parents'. Records are claims of their signers until replay_checks.",
    &[
        ("id", Name),
        ("details", Flag("Return every version with body, author and parents, and every record behind each state.")),
    ],
    false,
);
pub(in crate::mcp) const REPLAY_CHECKS: Tool = Tool(
    "replay_checks",
    "Replay a version against its text or claim. Omit both if the version names a claim. reproduced includes repeated failure. Each local_passes compares this run with the requested policy, null without a run. Text rules reach tested. A private unpublished run is withheld. retracted applies only to this version at read time. Reviewer keys may share an operator.",
    &[("id", Name), ("conditions", Conditions), ("text", Cursor), ("claim", OptionalName)],
    false,
);
pub(in crate::mcp) const REUSE_CHECKS: Tool = Tool(
    "reuse_checks",
    "Before checking a next version: which conditions already have a result in the lineage of id for this text (default its own), and what changed for the rest: body, input, checker, environment or policy. Runs nothing.",
    &[("id", Name), ("conditions", Conditions), ("text", Cursor), ("claim", OptionalName)],
    false,
);
pub(in crate::mcp) const RECORD_CHECKS: Tool = Tool(
    "record_checks",
    "Run UTF-8 text checks on a version and publish the results with hashes only, never text or inputs. Send text or claim. A new id is recorded with its parents, which must be recorded versions. Repeats add nothing. What can't run here is unverified unless declared.",
    &[("id", Name), ("conditions", Conditions), ("text", Cursor), ("claim", OptionalName), ("parents", SomeNames(16))],
    true,
);

const CONDITIONS: usize = 64;

pub(in crate::mcp) fn conditions_schema() -> Value {
    json!({"type":"array","maxItems":CONDITIONS,"items":{"type":"object","additionalProperties":false,"required":["name","check"],"properties":{
        "name":{"type":"string","minLength":1,"description":"Display name, not part of the check key."},
        "check":{"type":"string","minLength":1,"description":"Text rules, or a full check- or sha256- proof ID. Programs never run here."},
        "input":{"type":"string","minLength":1,"description":"Judge only the OUTPUT of the body's line `case INPUT => OUTPUT`. JSON inputs compare by value. Omit to judge the whole body."},
        "policy":{"enum":SCOPES[..POLICIES],"default":"tested","description":"Weakest scope that passes."},
        "environment":{"type":"string","minLength":1,"description":"Where a check ran that this server can't run. Omit for its own text rules."},
        "scope":{"enum":SCOPES,"description":"Declare assumed, out_of_scope or unverified. proved, tested and failed only with another environment and evidence."},
        "evidence":{"type":"string","pattern":"^[0-9a-f]{64}$","description":"SHA-256 of the kept log of that run."}}}})
}

pub(in crate::mcp) fn valid_conditions(value: &Value) -> bool {
    let valid = |(key, v): (&String, &Value)| {
        v.as_str().is_some_and(|s| match key.as_str() {
            "name" | "environment" => name(s),
            "check" | "input" => !s.is_empty(),
            "policy" => SCOPES[..POLICIES].contains(&s),
            "scope" => SCOPES.contains(&s),
            "evidence" => watch_token(s),
            _ => false,
        })
    };
    value.as_array().is_some_and(|all| {
        all.len() <= CONDITIONS
            && all.iter().all(|c| {
                c.as_object().is_some_and(|c| c.contains_key("name") && c.contains_key("check") && c.iter().all(valid))
            })
    })
}
