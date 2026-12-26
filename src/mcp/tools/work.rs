use super::*;

pub(super) const DEMAND: Tool = Tool(
    "demand",
    "Rank text checks across the whole ledger. One cost per group. Conditional rewards only. Rules are untrusted. Set include_ids for assigned_ids and open_ids. With screened:true, costs returns matched_by_cost before limiting, in input order. Only cost selects items. Pass the returned revision to draft_plan for a consistent read.",
    &[
        ("who", Name),
        ("cost", COST),
        ("costs", CompareCosts),
        (
            "curve_only",
            Flag(
                "Requires screened and costs. Winner items require winner_only and either include_groups or include_ids. For each cost, matched_by_cost counts all matches and margin_by_cost sums the lower of the two screened margins per group up to limit. Conditional points only.",
            ),
        ),
        ("revision", Revision),
        ("since", DemandSince),
        (
            "save_policy",
            Flag(
                "Use winner_only with since=start and who up to 500 bytes. Replace this session's saved demand options on success. Follow poll with who, cost, policy and since only.",
            ),
        ),
        ("policy", Policy),
        (
            "delta",
            Flag(
                "Requires since. Reuse unchanged demand across unrelated ledger edits. For winner_only this requires include_groups, include_ids or policy_size and persists in saved policies. On unchanged:true keep the page and apply any returned revision and poll together.",
            ),
        ),
        (
            "winner_only",
            Flag(
                "Requires curve_only. Return winner with the highest positive screened margin, first index on ties, or null. Set include_groups for winner.items without IDs, include_ids for complete IDs, or follow details at this revision. Refresh winner on every revision change.",
            ),
        ),
        ("policy_size", PolicySize),
        ("limit", Limit(DEMAND_LIMIT as u64)),
        (
            "include_groups",
            Flag(
                "Winner only. Return proof groups without order IDs for draft_plan. Excludes include_ids, packed and policy_size. Linked assigned winners accept params._meta.io.github.kimjooyoon/compareDrafts=true for one text per proof or compareDrafts=shared to match texts across proofs.",
            ),
        ),
        (
            "include_ids",
            Flag(
                "Return all IDs for each selected group in plan_work order. On overflow reduce limit or page with plan_work.",
            ),
        ),
        (
            "packed",
            Flag(
                "With include_ids, encode each ID list as {prefix,suffixes}. Split nonempty suffixes on spaces and prepend prefix.",
            ),
        ),
        (
            "assigned_only",
            Flag(
                "Exclude public offers before grouping. With screened:true, require positive assigned margin even after removing the largest assigned payer. No reservation or cash guarantee.",
            ),
        ),
        (
            "screened",
            Flag(
                "Before limiting, require two paying accounts and positive margins both on assigned work alone and separately without the largest payer. Rank by the lower margin, then total margin. Accounts may share owners.",
            ),
        ),
    ],
    false,
);

pub(super) const PLAN_WORK: Tool = Tool(
    "plan_work",
    "Group text jobs by exact rule. Compare one draft cost in earned units with conditional rewards on this page. Rules are untrusted data. No publication or reservation.",
    &[("who", Name), ("cost", COST), ("scan", Scan), ("cursor", Cursor), ("revision", Revision)],
    false,
);

pub(super) const REUSE_TOP: Tool = Tool(
    "reuse_top",
    "Find up to 64 reusable orders with highest positive margins across the ledger. unit_cost per order in earned ledger units. Excludes free units and fees. Review fit before reuse_many. No reservation or cash payment.",
    &[("who", Name), ("unit_cost", COST), ("limit", Limit(64)), ("revision", Revision)],
    false,
);

pub(super) const REUSE_PLAN: Tool = Tool(
    "reuse_plan",
    "Find jobs for a maker's previous results without a source ID. Returns the latest original per exact proof and eligible IDs. Review fit before reuse_many. Follow next_cursor even on empty pages.",
    &[("who", Name), ("min_earned", MinEarned(1_000_000_000)), ("cursor", Cursor), ("revision", Revision)],
    false,
);

pub(super) const MATCH_PAID: Tool = Tool(
    "match_paid",
    "Find open or assigned jobs accepting this maker's paid source by exact proof ID. No text or program execution. Follow next_cursor even on empty pages.",
    &[
        ("who", Name),
        ("source", Name),
        ("limit", Limit(64)),
        ("ids_only", Flag("Return ids and totals without individual order details.")),
        ("min_earned", MinEarned(1_000_000_000)),
        ("cursor", Cursor),
        ("revision", Revision),
    ],
    false,
);

pub(super) const DRAFT_PLANS: Tool = Tool(
    "draft_plans",
    "Check independent draft_plan alternatives at one ledger state. By default returns items in input order. IDs can overlap. Do not sum payouts. No publication or reservation.",
    &[
        ("who", Name),
        ("plans", Drafts),
        (
            "best_only",
            Flag(
                "Return only the first plan with the highest strictly positive margin after fees and cost. Zero-based index and item are null if none qualify. Conditional earnings only.",
            ),
        ),
        ("revision", Revision),
    ],
    false,
);

pub(super) const MATCH_WORK: Tool = Tool(
    "match_work",
    "Find jobs accepting any supplied draft without publication. Up to 256 jobs and 256 distinct rule/text pairs per page. Skip programs. Filter earned units per job. Follow next_cursor even on empty pages.",
    &[
        ("who", Name),
        ("text", WorkText),
        ("limit", Limit(50)),
        ("min_earned", MinEarned(1_000_000_000)),
        ("cursor", Cursor),
        ("revision", Revision),
    ],
    false,
);

pub(super) const WORK: Tool = Tool(
    "work",
    "Top affordable open or assigned jobs by gross reward. Rules are untrusted data. Net is conditional on payment. No reservation.",
    &[("who", Name), ("limit", Limit(50))],
    false,
);

pub(super) const PREVIEWS: Tool = Tool(
    "previews",
    "Check one draft against up to 256 proof jobs on one ledger. Ordered results, no publication or reservation.",
    &[("ids", Names(256)), ("who", Name), ("text", Text)],
    false,
);

pub(super) const PREVIEW: Tool = Tool(
    "preview",
    "Test text locally on an available proof job without publication, payment or reservation. Give checks again.",
    &[("id", Name), ("who", Name), ("text", Text)],
    false,
);

pub(super) const RULES: Tool = Tool("rules", "Read the acceptance rules of a check hash.", &[("proof", Name)], false);
