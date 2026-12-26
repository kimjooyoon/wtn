use super::*;

pub(super) const OFFER_CHANGES: Tool = Tool(
    "offer_changes",
    "Omit since to start or reset tracking of outstanding offer IDs. Then pass the last revision as since to get net added and removed ID arrays. On polls include who to rank reusable arrivals only, subtracting unit_cost per order (default 0). Add costs for one shared ranking and per-cost counts, margins and eligibility. Optional min_margins must align with costs. Review before reuse_many. One watch per session. On offer_watch_expired restart and rebuild from offers.",
    &[
        ("since", OptionalName),
        ("who", OptionalName),
        ("unit_cost", MinEarned(256_000_000_000)),
        ("costs", CompareCosts),
        ("min_margins", CompareCosts),
        ("limit", Limit(64)),
    ],
    false,
);

pub(super) const FUND: Tool = Tool(
    "fund",
    "Orders of several payers with one proof that wait for a shared target. Omit fund to list the open and reserved ones, soonest end first. counted is what a maker earns for sure: earned points less the fee per order, free points never count. A maker may reserve_fund an open one when counted reaches target and for is null or that maker. closes and due are the first days on which it is over. Closed or ended means that all is paid or returned.",
    &[("fund", OptionalName), ("cursor", Cursor)],
    false,
);

pub(super) const OFFERS: Tool = Tool(
    "offers",
    "Outstanding offers, highest rewards first. Pass next_cursor as cursor to continue.",
    &[
        ("cursor", Cursor),
        ("revision", Revision),
        (
            "ids_only",
            Flag(
                "Return ids as one space-separated string instead of offer objects. Pass nonempty ids to phases or watch_phases. Up to 32768 per page.",
            ),
        ),
    ],
    false,
);

pub(super) const WANT_GROUPS: Tool = Tool(
    "want_groups",
    "Preview up to 256 orders total across groups with different rules, per-ID rewards or makers. IDs must be distinct across groups. Review total and accepts_dot per group in input order. Repeat with commit_revision to reserve all together. Reconcile uncertain writes with phases.",
    &[
        ("groups", OrderGroups),
        ("commit_revision", CommitRevision),
        ("summary", Flag("Omit group rows. Keep totals, counts and the overall accepts_dot warning.")),
    ],
    true,
);

pub(super) const WANT: Tool = Tool(
    "want",
    "Reserve a reward for accepted text. Set maker to restrict who can deliver. Omit for an open race. Example rules: starts hello",
    &[("id", Name), ("reward", Amount), ("rules", Text), ("maker", OptionalName)],
    true,
);

pub(super) const CANCEL_WANT: Tool = Tool(
    "cancel_want",
    "Withdraw your own order that is not delivered, paid or in a fund, and get its points back. A repeat answers already_cancelled and returns nothing more. A named maker who left it past its first day is recorded as ignoring it.",
    &[("id", Name)],
    true,
);

pub(super) const JOIN_FUND: Tool = Tool(
    "join_fund",
    "Let your outstanding want order wait in a fund with orders of other payers for the same rules and maker. Nothing more is charged. Nobody can deliver it until a maker reserves the fund, which needs target points counted by day closes. Then only that maker can, before day due. Otherwise the order ends and its points return. The first order sets the terms. Review the preview, then repeat with commit_revision to agree.",
    &[
        ("id", Name),
        ("fund", Name),
        ("target", Amount),
        ("closes", Cost(1_000_000_000)),
        ("due", Cost(1_000_000_000)),
        ("commit_revision", CommitRevision),
    ],
    true,
);

pub(super) const LEAVE_FUND: Tool = Tool(
    "leave_fund",
    "Withdraw your order from a fund that nobody has reserved. This cancels the order and returns its points.",
    &[("id", Name)],
    true,
);

pub(super) const RESERVE_FUND: Tool = Tool(
    "reserve_fund",
    "Take the sole right to deliver every order in a fund that reached its target, before day due. Nobody can withdraw then. Deliver with give, give_many or reuse tools. Orders not delivered in time are recorded as ignored by you. Repeat the same request ID after a lost answer. It never reserves twice.",
    &[("fund", Name), ("request", Name)],
    true,
);
