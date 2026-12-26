use super::*;

pub(super) const BALANCES: Tool = Tool(
    "balances",
    "Available funds for up to 1000 people at one ledger day. Use balance for held claims.",
    &[("people", Names(1000))],
    false,
);

pub(super) const BALANCE: Tool = Tool(
    "balance",
    "Funds and held claims. Pass next_cursor as cursor to continue.",
    &[("who", Name), ("cursor", Cursor), ("revision", Revision)],
    false,
);

pub(super) const USAGE: Tool = Tool(
    "usage",
    "Paid jobs and gross rewards for one payer on the local ledger. Excludes transfers and pending work.",
    &[("payer", Name)],
    false,
);

pub(super) const ACTIVITY: Tool = Tool(
    "activity",
    "Paid work for up to 1000 payers. Items or rows follow input order including duplicates.",
    &[
        ("payers", Names(1000)),
        (
            "with_balances",
            Flag(
                "Return day, columns and compact rows of paid_jobs, gross_rewards, last_paid_day, free and earned at one ledger revision. Row i belongs to payers[i].",
            ),
        ),
        ("revision", Revision),
    ],
    false,
);

pub(super) const WATCH_ACTIVITY: Tool = Tool(
    "watch_activity",
    "Replace this session's payer watch. Returns activity with balances for 1–1000 payers in order, including duplicates. Save rows and watch for activity_changes.",
    &[("payers", Names(1000))],
    false,
);

pub(super) const ACTIVITY_CHANGES: Tool = Tool(
    "activity_changes",
    "Poll with the last watch. Replace rows[i] for each [i,row] in changes (zero-based), update day and revision, then save watch. On activity_watch_expired restart watch_activity.",
    &[("watch", Name)],
    false,
);

pub(super) const EARNINGS: Tool = Tool(
    "earnings",
    "Reconcile distinct job IDs for a maker. Array up to 256 returns ids_by_status. String or prefix/suffixes up to 32768 returns status codes including missing. Historical net rewards, free and earned split, earned minus cost. For batches, pass cost as ordered {count,cost} objects. Map columns to rows in order with per-batch codes and legend, or summary=true for counts. Excludes transfers, dispute proceeds and bond movements.",
    &[
        ("who", Name),
        ("ids", CompactIds(256)),
        ("cost", BATCH_TOTAL),
        ("revision", Revision),
        SUMMARY,
        (
            "watch",
            Flag(
                "With summary=true, revision=latest and batch costs, request a slot watch. Compatible slots share one maker, numeric range and partition but may use different costs and row order. Save rows and watch for earnings_changes. If watch is absent repeat the full query.",
            ),
        ),
    ],
    false,
);

pub(super) const EARNINGS_FORK: Tool = Tool(
    "earnings_fork",
    "Router only. Copy this slot's saved earnings snapshot and pending changes to initialized slots without watches. No fresh read. Target row i copies source row (i+rotate) mod row count. Keep its cost or replace with costs[i] or first+i*step. Then apply optional costs.patch pairs [targetRow,cost] or space-separated row:cost fields in strictly increasing zero-based row order. Recompute margin=earned-cost. Returns watches for earnings_group in target order. Source watch stays valid. On lost reply repeat full earnings for targets.",
    &[("watch", Name), ("targets", EarningsTargets)],
    false,
);

pub(super) const EARNINGS_GROUP: Tool = Tool(
    "earnings_group",
    "Router only. Poll distinct slot watches at one revision. Returns slots in request order as [slot,nextWatch,positions]. Split nonempty positions on spaces. For shared rows[j], '-' skips, otherwise replace the indicated zero-based local row using columns, keeping its cost and recomputing margin=earned-cost. Save every nextWatch, day and revision together. On lost reply repeat full earnings.",
    &[
        ("watches", EarningsWatches),
        (
            "keyed",
            Flag(
                "Without compact, return [slot,nextWatch] pairs. For every selected slot overwrite each rows[j] by batch_ends[j] (numeric last ID within this partition), retaining local order and cost. Recompute margin=earned-cost.",
            ),
        ),
        RELEASE_EARNINGS,
        (
            "compact",
            Flag(
                "An integer positions value d means reuse the first returned slot's positions string, keep '-' skips and replace each index p with (p+d) mod the saved local row count. Strings still apply directly.",
            ),
        ),
    ],
    false,
);

pub(super) const EARNINGS_CHANGES: Tool = Tool(
    "earnings_changes",
    "Poll from the same slot using the last earnings watch. Replace rows[i] for each [i,row] in changes (zero-based), update day and revision and save watch. On earnings_watch_expired or a lost response repeat the original earnings request.",
    &[("watch", Name), RELEASE_EARNINGS],
    false,
);

pub(super) const LEDGER_HEAD: Tool = Tool(
    "ledger_head",
    "Get the current deals day and revision. Reuse cached ledger results only for identical inputs in this session at the same revision. Refreshes the session snapshot.",
    &[("since", HeadSince)],
    false,
);

pub(super) const AUDIT: Tool = Tool("audit", "Check conservation of issued tokens.", &[], false);
