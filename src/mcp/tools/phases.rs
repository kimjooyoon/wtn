use super::*;

pub(super) const PHASES: Tool = Tool(
    "phases",
    "Poll 1–32768 claim IDs within the 1 MiB request limit. For ID arrays returns day and phases in input order, null for missing IDs. Use claims for details.",
    &[
        ("ids", CompactIds(32768)),
        ("revision", Revision),
        (
            "runs",
            Flag(
                "Return codes and legend for any ID form. If ends is present, code i covers positions from the previous end (initially 0) to ends[i] exclusive after repeat. Otherwise one code per position. Excludes counts_only, windows and polls.",
            ),
        ),
        COUNTS_ONLY,
        ("repeat", Repeat),
        ("windows", Windows),
        WINDOW_DELTA,
        (
            "retain",
            Flag(
                "With windows and latest or omitted revision, save one query per slot. Poll via ids.poll using the returned poll token. Keep rows on unchanged:true. Replace columns and rows on full replies. On window_expired or lost reply resend original.",
            ),
        ),
    ],
    false,
);

pub(super) const WINDOW_GROUP: Tool = Tool(
    "window_group",
    "Router only. Refresh distinct phases polls sharing range, windows and repeat at one revision. Save polls in input order. Apply one result to every member. Keep rows on unchanged. Replace columns and rows on full replies. On expiry or lost reply resend original phases requests.",
    &[
        ("polls", WindowPolls),
        WINDOW_DELTA,
        (
            "compact",
            Flag(
                "Set true to replace the poll array with one opaque cursor. Reuse it as polls. Set false to recover individual polls in original order. Any member refresh to a new revision expires the old cursor.",
            ),
        ),
    ],
    false,
);

pub(super) const PHASE_ALERTS: Tool = Tool(
    "phase_alerts",
    "Router only. Inspect all initialized slots at one deals revision without consuming changes. pending lists slot numbers with net phase changes. inactive lists initialized slots without a phase watch. Poll only pending slots with their own phase_changes or reuse_exact tokens.",
    &[
        (
            "with_earnings",
            Flag(
                "Include earnings.pending and earnings.inactive slot numbers. Poll earnings_changes only for pending slots. Update day and revision for active slots with no pending rows.",
            ),
        ),
        (
            "with_windows",
            Flag(
                "Include windows.pending for retained phase queries at an older revision, even on unrelated edits. Poll those slots with their own ids.poll links. windows.inactive has initialized slots without a retained query.",
            ),
        ),
        (
            "affected_only",
            Flag(
                "Requires with_windows. Skip retained ranges with no phase edits since their poll. Refresh on history loss. Always use alert day and revision for unchanged rows.",
            ),
        ),
        ("with_activity", Flag("Include activity.pending and activity.inactive slot numbers for payer watches.")),
        (
            "with_offers",
            Flag(
                "Include offers.added, offers.removed and offers.inactive slot numbers. Poll offer_changes with each slot's original since cursor, not the alert revision.",
            ),
        ),
    ],
    false,
);

pub(super) const WATCH_PHASES: Tool = Tool(
    "watch_phases",
    "Replace this session's one watch. Returns phases (codes for string or prefixed IDs) in input order and a watch token for phase_changes. Up to 32768 IDs within 1 MiB.",
    &[("ids", CompactIds(32768)), COUNTS_ONLY, WITH_COUNTS, ("repeat", Repeat)],
    false,
);

pub(super) const PHASE_CHANGES: Tool = Tool(
    "phase_changes",
    "Poll with the last watch token. Apply changes by zero-based position or changed_ids by job ID, then save the returned watch. On watch_expired restart watch_phases. With if_revision, drift returns status=deferred and the live revision without consuming changes. Keep the original watch and discard stale pages.",
    &[
        ("watch", Name),
        ("if_revision", IfRevision),
        COUNTS_ONLY,
        WITH_COUNTS,
        (
            "by_id",
            Flag(
                "Return changed_ids grouped by phase, each changed job ID once in lexical order. No changes field. Counts include duplicates. Allows with_counts and packed.",
            ),
        ),
        (
            "packed",
            Flag(
                "Requires by_id. Each phase can also be {prefix,suffixes} (split on spaces), {prefix,first,step,count,grow} or {prefix,first,gaps}. Emit first then add successive space-separated gaps. Pad numbers to at least first.length digits. Order may be numeric.",
            ),
        ),
        (
            "distinct",
            Flag(
                "Only the first index of each changed job. Apply to ALL occurrences of that ID in your original list. Counts include duplicates. Excludes counts_only:true.",
            ),
        ),
        (
            "bitmap",
            Flag(
                "Allow flat indices, runs or {start,hex}. Decode hex in byte order. Bit b (LSB first) of byte j means index start+8*j+b. Implies compact. Excludes ranges:true and counts_only:true.",
            ),
        ),
        (
            "compact",
            Flag(
                "Allow each phase to return {runs:[[first,step,count],...]} instead of an index list. Apply first+i*step for i from 0 to count-1. Runs may interleave. Excludes ranges:true and counts_only:true.",
            ),
        ),
        (
            "ranges",
            Flag(
                "Each phase in changes may return {ranges:[[start,end],...]} instead of an index list. Apply zero-based slices with end excluded.",
            ),
        ),
    ],
    false,
);

pub(super) const PHASE_TOTALS: Tool = Tool(
    "phase_totals",
    "Count every ledger claim once, including archived claims. Returns day and nonzero counts. Use phases for selected IDs.",
    &[("revision", Revision)],
    false,
);
