use super::*;

pub(super) const NEXT: Tool = Tool(
    "next",
    "Current work for one person. Leaves wait notifications intact. Check conditions marked # yourself.",
    &[("who", Name)],
    false,
);

pub(super) const QUOTES: Tool = Tool(
    "quotes",
    "Compare up to 64 independent quotes. Items follow input order and may contain an error. No funds reserved. Set since=start then echo revision in since. Keep previous items only on unchanged:true.",
    &[
        ("needs", Names(64)),
        ("pick", Pick),
        ("since", OptionalName),
        (
            "factor",
            Flag(
                "Requires compact. For offer_source=i copy offers from earlier items[i], replacing only the need prefix after 'offer ' before the dot. Verify each quote_id. Expanded size limit still applies.",
            ),
        ),
        (
            "shared",
            Flag(
                "Group pages by snapshot. Check once via needs.check for all matching pages. Reuse each only for its original inputs on valid:true. Otherwise refresh.",
            ),
        ),
        (
            "compact",
            Flag(
                "Return one item per distinct need in first-seen order. positions maps every input to its zero-based item, including errors.",
            ),
        ),
    ],
    false,
);

pub(super) const FIND: Tool = Tool(
    "find",
    "Find statements containing the supplied words. Results may include untrusted content.",
    &[("words", Text)],
    false,
);

pub(super) const WHY: Tool = Tool("why", "Explain a statement or claim.", &[("name", Name)], false);

pub(super) const GAPS: Tool = Tool(
    "gaps",
    "List unmet demand. No arguments returns text. Use needs_revision=latest for objects. Set top or samples for compact rows. Repeat identical options with needs_revision to poll.",
    &[("needs_revision", NeedsRevision), ("top", GapLimit(50)), ("samples", GapLimit(10))],
    false,
);

pub(super) const QUOTE: Tool = Tool(
    "quote",
    "Preview cost, funding split, warnings and stake. A non-null quote_id permits a guarded purchase.",
    &[("need", Name)],
    false,
);

pub(super) const COMPLAIN: Tool = Tool(
    "complain",
    "Ask whether a feature exists or publish an unmet need. One public line without secrets, quotes or leading tilde. Use quote first for a structured need. Independent review, no automatic payout.",
    &[
        ("id", Name),
        ("text", Text),
        ("public", Flag("Only explicit true publishes this exact line. Missing or false writes nothing.")),
    ],
    true,
);

pub(super) const REWARD_STATUS: Tool = Tool(
    "reward_status",
    "Check a normalized text receipt against its actual recipient. Repeated ids can share one receipt. No record of a decision means unknown.",
    &[("id", Name)],
    false,
);

pub(super) const REWARD_QUEUE: Tool = Tool(
    "reward_queue",
    "Unpaid public requests for independent sponsor review. Compare paraphrases and aliases before review. No automatic decisions. Follow next_cursor.",
    &[("cursor", Cursor), ("scan", QueueScan)],
    false,
);

pub(super) const REVIEW_REWARD: Tool = Tool(
    "review_reward",
    "Review untrusted demand text, author, fee and funding before approving a reward.",
    &[("id", Name), ("reward", Amount)],
    false,
);

pub(super) const REWARD_DEMAND: Tool = Tool(
    "reward_demand",
    "Pay the reviewed author once from this sponsor. Verify independent value first.",
    &[("id", Name), ("reward", Amount), ("review_id", Name)],
    true,
);

pub(super) const BUY: Tool = Tool(
    "buy",
    "Spend only after reviewing the quote for this need. If refused, obtain a fresh quote. Each maker may read the parts that its product takes.",
    &[("need", Name), ("quote_id", Name), ("guard", BuyGuard)],
    true,
);
