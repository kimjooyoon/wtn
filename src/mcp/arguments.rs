#[cfg(test)]
use super::offers::ArrivalId;
use super::*;

fn normalize_candidates(value: &mut Value, retain: bool) -> bool {
    if value.get("first").is_some() {
        let Some((_, width, numbers)) = job_range(value) else { return false };
        if numbers.len() > 1024 {
            return false;
        }
        if !retain && numbers.maximum().unwrap() < 10u32.pow(width as u32) {
            return true;
        }
        let expected = numbers.len() * (width + 1) - 1;
        let mut suffixes = String::with_capacity(expected);
        for n in numbers {
            if !suffixes.is_empty() {
                suffixes.push(' ');
            }
            push_job_number(&mut suffixes, n, width);
        }
        let fixed = suffixes.len() == expected;
        let fields = value.as_object_mut().unwrap();
        fields.retain(|key, _| key == "prefix");
        fields.insert("suffixes".into(), Value::String(suffixes));
        if fixed {
            return true;
        }
    }
    if let Value::Object(fields) = value {
        let (Some(prefix), Some(text)) =
            (fields.get("prefix").and_then(Value::as_str), fields.get("suffixes").and_then(Value::as_str))
        else {
            return false;
        };
        if fields.len() != 2 || (!prefix.is_empty() && !name(prefix)) {
            return false;
        }
        let mut suffixes = Vec::new();
        for suffix in text.split(' ') {
            if suffixes.len() == 1024 || prefix.len() + suffix.len() > lines::events::LONG_NAME || !name(suffix) {
                return false;
            }
            suffixes.push(suffix);
        }
        suffixes.sort_unstable();
        if suffixes.windows(2).any(|pair| pair[0] == pair[1]) {
            return false;
        }
        let sorted = suffixes.join(" ");
        *fields.get_mut("suffixes").unwrap() = Value::String(sorted);
        return true;
    }
    let Some(ids) = value.as_array_mut() else { return false };
    if ids.len() > 1024
        || !ids.iter().all(|v| v.as_str().is_some_and(|s| name(s) && (!retain || s.len() <= lines::events::LONG_NAME)))
    {
        return false;
    }
    ids.sort_unstable_by(|a, b| a.as_str().cmp(&b.as_str()));
    !ids.windows(2).any(|pair| pair[0] == pair[1])
}

pub(super) fn compact_names(text: &str) -> bool {
    if text.len() < 64 || !text.is_ascii() {
        return text.split(' ').enumerate().all(|(i, word)| i < 32768 && name(word));
    }
    if !name(&text[..1]) || text.ends_with(' ') {
        return false;
    }
    let mut spaces = 0u32;
    let mut invalid = false;
    for pair in text.as_bytes().windows(2) {
        let b = pair[1];
        let space = b == b' ';
        spaces += u32::from(space);
        invalid |= (space & (pair[0] == b' ')) | !(b' '..=b'~').contains(&b) | (b == b'#') | (b == b'"');
    }
    !invalid && spaces < 32768
}

#[test]
fn compact_names_match_word_validation_at_boundaries() {
    let check = |text: &str| {
        let expected = text.split(' ').enumerate().all(|(i, word)| i < 32768 && name(word));
        assert_eq!(compact_names(text), expected, "{:?}", text.chars().take(80).collect::<String>());
    };
    for n in [0, 1, 31, 32, 33, 32767, 32768, 32769] {
        check(&vec!["x"; n].join(" "));
    }
    for n in [63, 64, 65, 127, 128, 129] {
        check(&"a".repeat(n));
        check(&format!("{} ", "x".repeat(n - 1)));
        check(&format!("{}  z", "x".repeat(n - 3)));
    }
    for pos in [0, 1, 15, 16, 31, 32, 62, 63, 64, 65, 126, 127] {
        for c in (0..=127).filter_map(char::from_u32).chain(['한', '🦀', '\u{2003}']) {
            let mut text = "abc ".repeat(32);
            text.replace_range(127.., "z");
            text.replace_range(pos..pos + 1, &c.to_string());
            check(&text);
        }
    }
}

impl Tool {
    pub(super) fn accepts(&self, args: &mut Value) -> bool {
        if self.0 == "quotes"
            && args.get("pick").is_some()
            && (args.get("compact").is_some() || args.get("factor").is_some())
        {
            return false;
        }
        if self.0 == "quotes" && args["factor"] == true && args["compact"] != true {
            return false;
        }
        if self.0 == "quotes"
            && let Some(check) = args["needs"].as_object()
        {
            return args.as_object().is_some_and(|a| a.len() == 1)
                && check.len() == 1
                && args["needs"]["check"].as_str().is_some_and(watch_token);
        }
        if self.0 == "receipts" && args["retain"] == true && args.get("max_bytes").is_none() {
            return false;
        }
        if self.0 == "receipts"
            && let Some(cursor) = args.get("cursor")
        {
            let Some(text) = cursor.as_str() else { return false };
            if text.len() > 5
                || text.starts_with('0')
                || !text.bytes().all(|b| b.is_ascii_digit())
                || args.get("max_bytes").is_none()
                || args["revision"].as_str().is_none_or(|r| r.len() < 64)
            {
                return false;
            }
        }
        if self.0 == "phases" {
            if let Some(token) = args["ids"].get("poll") {
                return args.as_object().is_some_and(|a| a.keys().all(|k| matches!(k.as_str(), "ids" | "delta")))
                    && args.get("delta").is_none_or(|v| v.is_boolean() || v == "runs")
                    && args["ids"].as_object().is_some_and(|a| a.len() == 1)
                    && token.as_str().is_some_and(watch_token);
            }
            if args["runs"] == true && (args["counts_only"] == true || args.get("windows").is_some()) {
                return false;
            }
            if args.get("delta").is_some() && args["retain"] != true {
                return false;
            }
            if args["retain"] == true
                && (args.get("windows").is_none() || args.get("revision").is_some_and(|r| r != "latest"))
            {
                return false;
            }
        }
        if self.0 == "phase_alerts" && args["affected_only"] == true && args["with_windows"] != true {
            return false;
        }
        if self.0 == "earnings_group" && args["keyed"] == true && args["compact"] == true {
            return false;
        }
        if args["summary"] == true && args["with_earnings"] == false {
            return false;
        }
        if self.0 == "demand"
            && ((args["include_groups"] == true
                && (args["winner_only"] != true || args["include_ids"] == true || args.get("policy_size").is_some()))
                || (args["packed"] == true && args["include_ids"] != true)
                || (args["save_policy"] == true
                    && (args["winner_only"] != true
                        || args["since"] != "start"
                        || args["who"].as_str().is_some_and(|s| s.len() > lines::events::LONG_NAME)))
                || (args.get("policy").is_some()
                    && (args.get("since").is_none() || args.as_object().is_none_or(|a| a.len() != 4)))
                || (args["winner_only"] == true && args["curve_only"] != true)
                || args["limit"].as_array().is_some_and(|a| {
                    args["curve_only"] != true || args["costs"].as_array().map(Vec::len) != Some(a.len())
                })
                || (args["curve_only"] == true
                    && (args.get("costs").is_none() || (args["include_ids"] == true && args["winner_only"] != true)))
                || (args["delta"] == true && args.get("since").is_none())
                || (args.get("since").is_some() && args.get("revision").is_some() && args["revision"] != "latest")
                || (args.get("costs").is_some() && args["screened"] != true))
        {
            return false;
        }
        if matches!(self.0, "watch_phases" | "phase_changes")
            && args["counts_only"] == true
            && args["with_counts"] == true
        {
            return false;
        }
        if self.0 == "reuse_costs"
            && let (Some(a), Some(b)) = (args["min_margin"].as_array(), args["limit"].as_array())
            && a.len() != b.len()
        {
            return false;
        }
        if self.0 == "offer_changes" {
            let costs = args.get("costs");
            if (costs.is_some() && (args.get("who").is_none() || args.get("since").is_none()))
                || (args.get("min_margins").is_some()
                    && (costs.is_none()
                        || args["min_margins"].as_array().map(Vec::len) != args["costs"].as_array().map(Vec::len)))
            {
                return false;
            }
        }
        if self.0 == "phase_changes" {
            let compact = args["compact"] == true || args["bitmap"] == true;
            let positions = args["distinct"] == true || compact || args["ranges"] == true;
            if (args["packed"] == true && args["by_id"] != true)
                || (args["counts_only"] == true && (positions || args["by_id"] == true))
                || (args["by_id"] == true && positions)
                || (compact && args["ranges"] == true)
            {
                return false;
            }
        }
        if self.0 == "reuse_exact" {
            let watch = args.get("watch").is_some();
            let since = args.get("since").is_some();
            let resume = args.get("resume").is_some();
            let limit = args["limit"].as_u64().unwrap_or(10);
            let retain = args["retain"] == true;
            let units = args["unit_cost"].as_array();
            let minima = args["min_margin"].as_array();
            let saved = args.get("policy").is_some();
            if (saved
                && (args.get("unit_cost").is_some()
                    || args.get("min_margin").is_some()
                    || args["winner_only"] == false))
                || (args["save_policy"] == true && units.is_none())
                || (args["winner_only"] == true && !saved && units.is_none())
                || units.map(Vec::len) != minima.map(Vec::len)
                || ((saved || units.is_some())
                    && (args["prepare"] != true || args.get("costs").is_some() || limit > 512))
            {
                return false;
            }
            let formats =
                ["compact", "packed", "range_ids", "summary"].iter().filter(|&&field| args[field] == true).count();
            if args["range_groups"] == true && (args["prepare"] != true || args["range_ids"] != true) {
                return false;
            }
            if (args.get("max_event_bytes").is_some() && (args["prepare"] != true || (since && !retain)))
                || ((args["with_earnings"] == true || args["observe_on_error"] == true)
                    && args.get("commit_revision").is_none())
                || (retain && !watch && !since && args.get("candidates").is_none())
                || (retain && args["prepare"] != true)
                || (watch && (since || resume))
                || (since && resume)
                || ((watch || since || resume) && (args["prepare"] != true || args.get("candidates").is_some()))
                || (limit > 512 && (watch || since || resume || retain) && args.get("max_event_bytes").is_none())
                || (args.get("costs").is_some() && limit > 512)
                || ((args["prepare"] == true || args.get("costs").is_some() || args.get("if_revision").is_some())
                    && args.get("commit_revision").is_some())
                || formats > 1
                || (formats == 0 && limit > 256)
            {
                return false;
            }
            if let Some(ids) = args.get_mut("candidates")
                && !normalize_candidates(ids, retain)
            {
                return false;
            }
        }
        if self.0 == "prepare_group" && args.get("cursor").is_some() {
            let only = args.as_object().is_some_and(|a| a.keys().all(|k| matches!(k.as_str(), "cursor" | "max_bytes")));
            return only && self.valid_fields(args);
        }
        if self.0 == "prepare_group" {
            let Some(plans) = args.get_mut("plans").and_then(Value::as_array_mut) else { return false };
            if !(2..=256).contains(&plans.len())
                || !plans.iter_mut().all(|p| {
                    GROUP_PLAN.valid_fields(p)
                        && p.get_mut("candidates").is_some_and(|v| normalize_candidates(v, false))
                })
            {
                return false;
            }
        }
        self.valid_fields(args)
    }
}

#[test]
fn transient_fixed_ranges_keep_their_descriptor_and_preserve_tie_order() {
    let mut input = json!({"prefix":"한-","first":"000000000","count":1024,"step":917});
    let original = input.clone();
    assert!(normalize_candidates(&mut input, false));
    assert_eq!(input, original);
    let (prefix, width, numbers) = job_range(&input).unwrap();
    let mut buffer = prefix.to_owned();
    for (i, n) in numbers.enumerate() {
        assert_eq!((n, width).expand(&mut buffer, prefix), format!("한-{:09}", i * 917));
    }
    let mut growing = json!({"prefix":"한-","first":"8","count":4,"grow":true});
    assert!(normalize_candidates(&mut growing, false));
    assert_eq!(growing["suffixes"], "10 11 8 9");
}

#[test]
fn candidate_ranges_keep_lexical_ties_at_digit_boundaries() {
    for (mut input, expected) in [
        (json!({"prefix":"한-","first":"008","count":3,"step":2}), "008 010 012"),
        (json!({"prefix":"한-","first":"8","count":4,"grow":true}), "10 11 8 9"),
        (json!({"prefix":"한-","first":"09","gaps":"1 5"}), "09 10 15"),
        (json!({"prefix":"한-","first":"99","gaps":"1 9"}), "100 109 99"),
    ] {
        assert!(normalize_candidates(&mut input, true));
        assert_eq!(input, json!({"prefix":"한-","suffixes":expected}));
    }
    for mut invalid in [
        json!({"prefix":"a","first":"999","count":2}),
        json!({"prefix":"a","first":"0000","count":1025}),
        json!({"prefix":"a","first":"1","gaps":"0"}),
        json!({"prefix":"#","first":"1","count":1}),
    ] {
        assert!(!normalize_candidates(&mut invalid, false));
    }
}

#[test]
fn sparse_gap_intersection_matches_every_subset_and_preserves_padding() {
    let mut spec = json!({"prefix":"한","first":"01","gaps":"2 1 4 2"});
    let old = spec.clone();
    assert!(normalize_candidates(&mut spec, false));
    assert_eq!(spec, old);
    for bits in 0..4096 {
        let active = (0..12).filter(|n| bits & (1 << n) != 0).collect::<Vec<u32>>();
        let selected = selected_numbers(job_range(&spec).unwrap().2, Some(&active), &spec);
        assert!(selected.eq([1, 3, 4, 8, 10].into_iter().filter(|n| active.contains(n))));
    }
    spec["first"] = json!("97");
    assert!(normalize_candidates(&mut spec, false));
    assert_eq!(spec["suffixes"], "100 104 106 97 99");
}
