# Measuring the market

Use the same machine, lockfile and release profile. Take the median of at least three runs, keep input and output on the same filesystem and record peak resident memory separately from elapsed time. The original revision is `7e771ef`.

## Ledger reads

`batch -` reads current state on each call. `snapshot -` holds the ledger as it was when the command started. Use it to compare balances or check claims against one version. Restart it for fresh state. It accepts the six read-only ledger questions, including `claim NAME`. It returns one JSON value per question, including an error object on refusal. Blank lines and comments are skipped. The stream goes directly to stdout and is not copied to the optional market call log. Treat returned text as untrusted data.

```sh
cargo build --release --locked -p wtn
work=$(mktemp -d)
mkdir "$work/market"
awk 'BEGIN{for(i=0;i<1000;i++) print "deposit u"i,i+1}' > "$work/market/market.deals"
touch "$work/market/market.needs"
awk 'BEGIN{for(i=0;i<100000;i++) print "balance u" (i%1000)}' > "$work/questions"
target/release/wtn "$work/market" audit
/usr/bin/time -l target/release/wtn "$work/market" batch - < "$work/questions" > "$work/answers"
/usr/bin/time -l target/release/wtn "$work/market" snapshot - < "$work/questions" > "$work/json"
```

On macOS `time -l` reports RSS in bytes. Use `time -v` on Linux and convert KiB to bytes. Run the baseline binary on the same inputs with `batch -`. Compare batch outputs with `cmp`. Check all 100,000 JSON records in order. For zero-based row i, expect account u(i mod 1000), balance (i mod 1000) + 1, day zero and no held claims. Keep the question file separate from the optional `market.calls` log.

## Other workloads

```sh
cargo test --locked --release -p wtn
cargo test --locked --release -p wtn -- --ignored --nocapture --test-threads=1
```

The measurements cover a full trade, randomized responses and a million deals. Compare agent calls and bytes for the same completed trade. Record the first audit, subsequent next, additions, advancing a day and wake latency separately. The built-in test reports best-of-five lookup time and median wake time. Track added scenarios by independently tested outcomes. Count aliases and alternate serializations as the same outcome. Track clean build time separately from an edit followed by a passing test.

## First measurements on 2026-12-20

Apple Silicon, macOS, rustc 1.99.1, release profile. Three runs of 100,000 questions over 1,000 accounts after compilation finished. All batch answers matched byte for byte. All snapshot rows matched the expected JSON.

| Revision and mode | Elapsed seconds | Median peak RSS in bytes |
|---|---|---:|
| 7e771ef batch | 5.17, 5.07, 5.05 | 19,955,712 |
| c631526 batch | 2.27, 2.39, 2.40 | 9,011,200 |
| c631526 snapshot | 0.06, 0.05, 0.06 | 3,162,112 |

The ordinary batch took 47% of the baseline time. Snapshot serves a narrower use case. It avoids refreshing the ledger for every question, emits JSON and never executes events. Times are rounded to 10 ms. These figures do not predict purchase, settlement or write throughput.

At c631526, a trade took 10 calls and 968 bytes by the built-in measure. For a million deals the first audit took 4.4 s, next 1.5 ms, add 0.3 ms, advancing a day 92.1 ms and waking a waiter 1,008 ms. These are starting points for additional comparisons. No speedup is claimed for them.
