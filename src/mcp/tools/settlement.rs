use super::*;

pub(super) const PREPARE_GROUP: Tool = Tool(
    "prepare_group",
    "Trusted router only. Prepare 2–256 disjoint packed reuse_exact plans at one revision. Each initialized slot explicitly delegates its new ticket to this router. Replaces groupable tickets only, all or none. Review results in input order before commit_group. With max_bytes a long preview comes in parts: repeat with only cursor=next_cursor and max_bytes until next_cursor is null, then commit. group_ticket comes with the last part. On ledger_changed or preview_expired discard all parts and prepare again.",
    &[
        ("plans", GroupPlans),
        ("max_bytes", ItemBytes),
        ("cursor", Cursor),
        (
            "range_ids",
            Flag(
                "Return ids instead of prefix and suffixes per plan. Expand {prefix,first,count,step?,grow?} in order or prepend prefix to each space-separated suffix in {prefix,suffixes}. Keep source order.",
            ),
        ),
        (
            "compact",
            Flag(
                "Review rows in plan order by columns instead of results. Shared status, eligible, revision, who and day. Ignore null source or sources.",
            ),
        ),
        ("if_revision", IfRevision),
        (
            "group_ticket",
            Flag(
                "Also return one group_ticket for commit_group.tickets in this exact results order. Review every result. Replacing any member expires the group.",
            ),
        ),
    ],
    true,
);

pub(super) const COMMIT_GROUP: Tool = Tool(
    "commit_group",
    "Publish 2–256 reviewed groupable tickets from this trusted router at one revision in ticket order. Disjoint jobs only. Up to 32768 jobs and 1048576 event bytes total. Returns results with earnings per ticket. On verify_ids reconcile without resubmitting.",
    &[
        ("tickets", Tickets),
        (
            "range_ids",
            Flag(
                "On uncertain writes allow verify_ids.ranges in ticket order when disjoint. Otherwise verify_ids remains a string. Pass verify_ids and verify_costs to earnings without resubmitting.",
            ),
        ),
        OBSERVE_ON_ERROR,
        (
            "compact",
            Flag(
                "On fully paid groups return columns and rows in ticket order with shared who, day and next_revision. Each count is paid. Otherwise handle results or verify_ids as usual.",
            ),
        ),
    ],
    true,
);

pub(super) const COMMIT_EXACT: Tool = Tool(
    "commit_exact",
    "Publish only the prepared reuse_exact events at their reviewed revision. Supply the preview ticket once in this session. On verify_ids check earnings without resubmitting.",
    &[
        ("ticket", Name),
        RANGE_IDS,
        WITH_EARNINGS,
        OBSERVE_ON_ERROR,
        SUMMARY,
        (
            "prepare_next",
            Flag(
                "Retained tickets only. Return a packed or range_ids next preview at next_revision with the same unit cost, minimum margin, limit and byte budget. Review each new ticket. A next_error never reverses payment.",
            ),
        ),
    ],
    true,
);

pub(super) const REUSE_COSTS: Tool = Tool(
    "reuse_costs",
    "Compare exact reuse for one maker at one ledger revision. Parallel counts, earned, margins and eligible arrays follow costs in input order. Send costs=\"curve\" instead for cumulative earned totals to price any cost locally at this revision. Send costs=\"ceiling\" for the largest viable integer unit cost at min_margin or null. Optional resume restricts to that maker's retained arrivals. No IDs, ticket, reservation or payment. Preview the chosen cost with reuse_exact before acting.",
    &[
        ("who", Name),
        ("costs", Costs),
        ("limit", Limit(512)),
        ("min_margin", MinEarned(32_768_000_000_000)),
        ("resume", OptionalName),
    ],
    false,
);

pub(super) const REUSE_EXACT: Tool = Tool(
    "reuse_exact",
    "Rank profitable exact-hash jobs across paid sources. Optionally compare 1–256 costs in comparison at the same revision and scope (limit up to 512). With scalar unit_cost only that cost selects the preview and ticket. To prepare the highest eligible margin instead, pass aligned unit_cost and min_margin arrays (1-256, first wins ties, prepare=true, limit up to 512, no costs). Set winner_only=true with aligned arrays to skip comparison. Use save_policy=true with arrays, then prepare=true with the returned policy instead of both arrays in this session for winner-only selection. Review policy_index and the single ticket before commit_exact. if_revision rejects stale previews. Both options exclude commit_revision. Limit defaults to 10. Maximum 256 for arrays or 32768 with compact, packed, range_ids or summary. Choose only one. Preview by default. With prepare=true, since consumes the offer_changes watch and ranks only new arrivals. Save the returned revision. Alternatively pass resume from a retained poll to reprice only that set at the latest revision with prepare=true. Both exclude candidates. With watch, resume or retain, limits above 512 require max_event_bytes and no costs. Unretained since caps at 512. Set commit_revision to a reviewed revision or ledger_head to deliver all selected orders if total earned margin meets min_margin. No check programs or new content. Local ledger units.",
    &[
        ("unit_cost", COST),
        ("min_margin", BATCH_TOTAL),
        ("policy", Policy),
        (
            "save_policy",
            Flag("Save aligned terms on success for later selection in this session. Replaces the previous policy."),
        ),
        ("winner_only", Flag("For aligned terms, omit comparison and keep the selected preview.")),
        ("limit", Limit(32768)),
        ("candidates", Candidates),
        ("watch", OptionalName),
        (
            "retain",
            Flag(
                "With since or candidates and prepare=true, save up to 1024 IDs of at most 500 bytes each and return a resume token. Replaces the previous set.",
            ),
        ),
        ("resume", OptionalName),
        ("since", OptionalName),
        (
            "groupable",
            Flag(
                "With prepare:true and --sessions, permit the trusted router to publish this ticket using commit_group.",
            ),
        ),
        (
            "prepare",
            Flag(
                "Save one eligible preview in this session for commit_exact. Replaces the previous preparation. Cannot combine with commit_revision.",
            ),
        ),
        (
            "range_groups",
            Flag(
                "With range_ids and prepare, allow ids.ranges in review order for up to 256 disjoint numeric ranges. Expand in order before pairing sources. Otherwise keep range_ids format.",
            ),
        ),
        RANGE_IDS,
        (
            "compact",
            Flag(
                "Return ids and sources as parallel space-separated strings. Use compact or packed for limit above 256. Rejects over 1 MiB of event text unless max_event_bytes bounds preparation.",
            ),
        ),
        (
            "packed",
            Flag(
                "Exclusive with compact. Split suffixes on ASCII spaces (empty means none), prepend prefix to each, then pair with source for all or split sources in order. Reuses the candidate prefix when available.",
            ),
        ),
        ("costs", CompareCosts),
        ("if_revision", IfRevision),
        ("commit_revision", CommitRevision),
        ("max_event_bytes", EventBytes),
        SUMMARY,
        WITH_EARNINGS,
        OBSERVE_ON_ERROR,
    ],
    true,
);
