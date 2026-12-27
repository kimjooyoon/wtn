use super::*;

impl Tool {
    pub(super) fn schema(&self, actor: Option<&str>) -> Value {
        let mut props = json!({});
        for &(field, kind) in self.2 {
            props[field] = match kind {
                DeliveryReview => {
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$","description":"Optional draft_plan review binding the live revision, actor, IDs, text and payout floors. On mismatch repeat planning, never retry without review_id."})
                }
                Pick => {
                    let mut policy = PICK.schema(None)["inputSchema"].take();
                    policy["description"] = "Only for interchangeable needs. Choose one unflagged quote by cost, stake, then first input index. Enforce payer, seller allowlist, limits and reserve after cost and stake. Returns winner or null, index, exact buy guard, distinct eligible and error counts. No compact or factor.".into();
                    policy
                }
                BuyGuard => {
                    json!({"type":"object","description":"Recheck exact point cost and stake, remaining balance after both, pinned sellers and warnings at ledger commit.","additionalProperties":false,"required":["cost","stake","reserve","sellers"],"properties":{"approved":{"type":"object","required":["max_cost","max_stake","sellers"],"additionalProperties":false,"properties":{"max_cost":{"type":"integer","minimum":0},"max_stake":{"type":"integer","minimum":0},"sellers":{"type":"array","minItems":1,"maxItems":256,"uniqueItems":true,"items":{"type":"string","minLength":1}}}},"cost":{"type":"integer","minimum":1},"stake":{"type":"integer","minimum":0},"reserve":{"type":"integer","minimum":0},"sellers":{"type":"array","minItems":1,"maxItems":256,"items":{"type":"string","minLength":1}}}})
                }
                Conditions => lineage::conditions_schema(),
                OrderGroups => order_schema(),
                Listings => listings::schema(),
                Drafts => {
                    let mut policy = draft_policy().schema(None)["inputSchema"].take();
                    policy["properties"]["ids"] = proof_ids();
                    let wrap = draft_wrap_schema();
                    let texts = draft_texts_schema();
                    let cost = json!({"type":"integer","minimum":0,"maximum":MAX_COST});
                    json!({"oneOf":[{"type":"array","minItems":1,"maxItems":MAX_PLANS,
                    "items":draft_item().schema(None)["inputSchema"]},
                    {"type":"object","description":"best_only=true. One proof policy. costs is a shared integer, one integer per text, or first+i*step from i=0. All costs must fit the same bounds.",
                    "additionalProperties":false,"required":["policy","texts","costs"],"properties":{"policy":policy,
                    "wrap":wrap,"texts":texts,
                    "costs":{"oneOf":[cost,{"type":"array","minItems":1,"maxItems":MAX_PLANS,"items":cost},
                    {"type":"object","required":["first","step"],"additionalProperties":false,"properties":{"first":cost,"step":cost}}]}}},
                    {"type":"object","description":"best_only=true. At most 128 proof/text pairs. Assigned jobs only, limit 64, margin excluding largest payer must be positive. First proof_index then text index on ties.",
                    "additionalProperties":false,"required":["proofs","texts","cost"],"properties":{
                    "proofs":{"type":"array","uniqueItems":true,"minItems":1,"maxItems":DEMAND_LIMIT,"items":proof_ids()["properties"]["proof"]},
                    "wrap":wrap,"texts":texts,
                    "cost":{"type":"integer","minimum":0,"maximum":63_999_999_999u64}}}]})
                }
                Name | OptionalName => {
                    json!({"type":"string","minLength":1,"description":"ID without whitespace, quotes or #"})
                }
                WorkText => {
                    let texts = draft_texts_schema();
                    json!({"oneOf":[{"type":"string","minLength":1},texts,{"type":"object","additionalProperties":false,
                    "required":["texts","wrap"],"properties":{"texts":texts,"wrap":wrap_schema("")}}],
                    "description":"Up to 4096 bytes per joined text. For multiple drafts return each job once with text_index of the first match (zero-based). Keep original text input and revision across pages."})
                }
                Text | Cursor => json!({"type":"string","minLength":1}),
                Costs | CompareCosts => json!({"type":"array","minItems":1,"maxItems":256,
                    "items":{"type":"integer","minimum":0,"maximum":MAX_COST}}),
                Cost(max) if self.0 == "earnings" => json!({"oneOf":[
                    {"type":"integer","minimum":0,"maximum":max},
                    {"type":"array","minItems":1,"maxItems":256,
                     "description":"Partition distinct ids in input order. Counts must cover every ID exactly once. One cost per batch.",
                     "items":{"type":"object","required":["count","cost"],"additionalProperties":false,
                        "properties":{"count":{"type":"integer","minimum":1,"maximum":32768},
                            "cost":{"type":"integer","minimum":0,"maximum":max}}}}
                ]}),
                Cost(max) if self.0 == "reuse_exact" => json!({"oneOf":[
                    {"type":"integer","minimum":0,"maximum":max},
                    {"type":"array","minItems":1,"maxItems":256,"items":{"type":"integer","minimum":0,"maximum":max}}
                ]}),
                Cost(max) => json!({"type":"integer","minimum":0,"maximum":max}),
                WindowDelta => {
                    json!({"enum":[false,true,"runs"],"default":false,"description":"Retained windows only. true permits patch [index,row] entries. runs also permits runs [start,end,row] replacing rows start..end (exclusive). Zero-based. Require matching base for patch/runs or restart originals. Keep rows on unchanged. Full replies replace columns and rows. Always save revision and poll(s)."})
                }
                Flag(description) => json!({"type":"boolean","default":false,"description":description}),
                Policy if self.0 == "demand" => {
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$","description":"Saved demand options in this session. Send only who, cost, policy and since. On expiry save again."})
                }
                Policy => {
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$","description":"Saved terms from this session. Requires prepare=true. Omit unit_cost, min_margin and costs."})
                }
                GapLimit(max) => json!({"type":"integer","minimum":0,"maximum":max,"description":if field == "top" {
                    "Rows per category (default 50 in compact mode). Zero returns counts only. missing rows [item,people], too_dear rows [need,cost,budget]."
                } else {
                    "Example requests per missing item (default 0 in compact mode). Positive adds a zero-based index into samples as the third missing column."
                }}),
                DemandSince => json!({"type":"string","pattern":"^(start|[0-9a-f]{64})$",
                    "description":"Live demand only. Omit revision or use latest. Send start, then echo poll in since. On unchanged:true keep the page and update poll and revision if present. Otherwise replace all three."}),
                NeedsRevision => json!({"type":"string","pattern":"^(latest|[0-9a-f]{64})$",
                    "description":"Use latest or the last gaps needs_revision for this market. On unchanged=true keep your result. Otherwise replace it and its revision."}),
                HeadSince => {
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$","description":"Check a live revision. Only unchanged:true permits reuse. On change or error discard dependent results and refresh original queries."})
                }
                IfRevision => {
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$","description":"Require this exact live revision. Never publishes."})
                }
                CommitRevision => {
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$","description":"Omit to preview. Supply a current ledger revision to commit this batch. Never retry with a fresh revision until reconciled."})
                }
                Revision => json!({"type":"string","pattern":"^(latest|snapshot|(snapshot-)?[0-9a-f]{64})$",
                    "description":"latest detects changes. snapshot ignores later appends here. Reuse revision. Restart on change/expiry. Refresh before acting."}),
                EventBytes => json!({"type":"integer","minimum":1,"maximum":LIMIT,
                    "description":"With prepare=true, fit the longest ranked prefix within this unsigned event byte budget. Applies to cost comparisons too. Read event_bytes and optional next_event_bytes. With since also set retain=true."}),
                ItemBytes => json!({"type":"integer","minimum":1,"maximum":LIMIT,
                    "description":"Byte budget for the compact JSON items array only. Try 131072. Omit to require all items."}),
                WindowPolls => {
                    json!({"oneOf":[{"type":"array","minItems":1,"maxItems":256,"uniqueItems":true,"items":{"type":"string","pattern":"^[0-9a-f]{64}$"}},{"type":"string","pattern":"^[0-9a-f]{64}([0-9a-f]{2}){1,256}$","minLength":66,"maxLength":576}]})
                }
                Windows => {
                    json!({"type":"array","minItems":1,"maxItems":256,"items":{"type":"array","minItems":2,"maxItems":3,"items":{"type":"integer","minimum":0,"maximum":32768}},
                    "description":"Numeric ID range only. Count each [offset,count,stride=1] in order at one revision. Zero-based offset, positive count and stride within the base block. Returns phase columns and rows. Overlaps independent. repeat scales counts."})
                }
                Repeat => json!({"type":"integer","minimum":1,"maximum":32768,"default":1,
                    "description":"Repeat this block in order. Max 32768 positions total, 500 bytes per ID if repeated."}),
                PolicySize => {
                    json!({"type":"integer","minimum":1,"maximum":256,"description":"With winner_only, split costs into equal consecutive policies of this size. Return winners in policy order, null or [zero-based index in costs, count, margin]. First positive maximum wins. Alternatives may share orders. Do not sum. Excludes include_ids."})
                }
                Purchase => purchase::schema(),
                QueueScan => {
                    json!({"type":"string","const":"bounded","description":"Review only the initial rows. Follow next_cursor in the same session, then start a new pass. Recheck eligibility before payment."})
                }
                Scan => json!({"type":"integer","minimum":1,"maximum":256,"default":256}),
                MinEarned(max) => json!({"type":"integer","minimum":0,"maximum":max,"default":0}),
                Limit(max) => json!({"type":"integer","minimum":1,"maximum":max,"default":10}),
                Amount => json!({"type":"integer","minimum":2,"maximum":1000000000}),
                Candidates => {
                    json!({"oneOf":[{"type":"array","items":{"type":"string","minLength":1},"maxItems":1024,"uniqueItems":true},
                        {"type":"object","required":["prefix","suffixes"],"additionalProperties":false,
                         "properties":{"prefix":{"type":"string"},"suffixes":{"type":"string","minLength":1}},
                         "description":"Prepend prefix literally to each of 1–1024 distinct suffixes joined with single ASCII spaces. Each resulting ID must fit in 500 bytes."}],
                    "description":"Rank only these IDs, e.g. offer_changes.added. Skip unavailable or ineligible jobs. Empty selects none. Omit for the whole market. Repeat the same list on commit."})
                }
                GroupPlans => {
                    let mut item = GROUP_PLAN.schema(None)["inputSchema"].take();
                    item["required"].as_array_mut().unwrap().push(json!("candidates"));
                    item["properties"]["candidates"]["description"] =
                        json!("Rank only these IDs, up to 1024 per slot.");
                    json!({"type":"array","minItems":2,"maxItems":256,"items":item})
                }
                EarningsTargets => {
                    let cost = json!({"type":"integer","minimum":0,"maximum":MAX_BATCH_COST});
                    let patch = json!({"oneOf":[{"type":"array","minItems":1,"maxItems":256,
                        "description":"Sorted [targetRow,cost] replacements after rotation or first+step. No duplicate rows.",
                        "items":{"type":"array","minItems":2,"maxItems":2,
                        "prefixItems":[{"type":"integer","minimum":0,"maximum":255},cost]}},
                        {"type":"string","pattern":"^(0|[1-9][0-9]{0,2}):(0|[1-9][0-9]{0,13})( (0|[1-9][0-9]{0,2}):(0|[1-9][0-9]{0,13})){0,255}$",
                        "description":"Strictly increasing zero-based row:cost pairs with the same bounds as array patches."}]});
                    json!({"type":["array","string"],"minLength":1,"maxLength":1019,
                        "description":"For synchronized keyed polling, a string of ascending distinct slots or inclusive ranges such as 1-3 7 returns one watches token. Keep row order and costs locally. A member reset invalidates the entire group. Arrays return individual watches.",
                        "minItems":1,"maxItems":255,"items":{
                        "type":"object","additionalProperties":false,
                        "oneOf":[{"required":["slot"],"not":{"required":["slots"]}},
                                 {"required":["slots","costs"],"properties":{"slot":false,"rotate":false,"costs":{"type":"string"}}}],
                        "properties":{"slots":{"type":"string","pattern":"^(0|[1-9][0-9]{0,2}):(0|[1-9][0-9]{0,2})( (0|[1-9][0-9]{0,2}):(0|[1-9][0-9]{0,2})){0,254}$",
                            "description":"Space-separated slot:rotate pairs sharing one full decimal costs string in local row order. No slot or rotate fields. Unique slots 0..255, at most 255 total across targets. Returns watches in listed order."},
                            "slot":{"type":"integer","minimum":0,"maximum":255},
                            "rotate":{"type":"integer","minimum":0,"maximum":255,"default":0},
                            "costs":{"oneOf":[{"type":"array","minItems":1,"maxItems":256,"items":cost},
                              {"type":"string","pattern":"^(0|[1-9][0-9]{0,13})( (0|[1-9][0-9]{0,13})){0,255}$",
                               "description":"One decimal cost per target row, single ASCII spaces, no leading zeros. Same maximum as array costs."},
                              {"type":"object","additionalProperties":false,"required":["first","step"],
                               "properties":{"first":cost,"step":cost,"patch":patch}},
                              {"type":"object","additionalProperties":false,"required":["patch"],
                               "properties":{"patch":patch}}]}}}})
                }
                EarningsWatches => {
                    json!({"type":["array","string"],"pattern":"^[0-9a-f]{64}( [0-9a-f]{64}){0,255}$","maxLength":16639,
                    "description":"With keyed:true, join distinct shared fork tokens with single spaces. Apply all returned rows to every selected group. Save replacement tokens from watches in input order, null on release. No slots array for shared tokens.",
                    "minItems":1,"maxItems":256,"items":{
                    "type":"object","additionalProperties":false,"required":["slot","watch"],
                    "properties":{"slot":{"type":"integer","minimum":0,"maximum":255},"watch":{"type":"string","pattern":"^[0-9a-f]{64}$"}}}})
                }
                Tickets => {
                    json!({"oneOf":[{"type":"array","minItems":2,"maxItems":256,"uniqueItems":true,"items":{"type":"string","minLength":1}},
                       {"type":"string","pattern":"^[0-9a-f]{64}$","description":"One group_ticket from prepare_group. Publishes all reviewed tickets in results order."}]})
                }
                Goods(min) => json!({"type":"array","minItems":min,"maxItems":64,"uniqueItems":true,
                    "items":{"type":"string","pattern":"^[a-zA-Z0-9가-힣.-]+$","not":{"enum":RESERVED_GOODS}},
                    "description":"Public item IDs only. Never include credentials."}),
                Names(max) | SomeNames(max) | CompactIds(max) => {
                    let array =
                        json!({"type":"array","items":{"type":"string","minLength":1},"minItems":1,"maxItems":max});
                    if matches!(kind, CompactIds(_)) {
                        json!({"oneOf":[array,{"type":"string","minLength":1,"description":"1–32768 IDs, single ASCII spaces. legend[codes[i]] gives null for absent phases, missing for absent earnings."},
                        {"type":"object","required":["prefix","suffixes"],"additionalProperties":false,
                        "properties":{"prefix":{"type":"string"},"suffixes":{"type":"string","minLength":1}},
                        "description":"Packed IDs. 1–32768 suffixes, single ASCII spaces. Max 500 bytes per ID. Decode legend[codes[i]] in order."}]})
                    } else {
                        array
                    }
                }
            }
        }
        if self.0 == "want_many" {
            props["ids"]["uniqueItems"] = json!(true);
        }
        if matches!(self.0, "give_many" | "reuse_many") {
            props["min_assigned_without_largest"]["description"] = json!(
                "Minimum earned units after fees on assigned orders excluding the largest assigned payer, checked before writing. Public orders may still be delivered."
            );
        }
        if self.0 == "draft_plan" {
            for field in ["min_total_earned", "min_assigned_without_largest"] {
                props[field].as_object_mut().unwrap().remove("default");
            }
            props["min_total_earned"]["description"] = json!(
                "Minimum earned after fees before cost. Either floor selects the highest earning qualifying ranked plan across caps up to max_per_payer. Returns selected_max_per_payer or null with empty IDs. Recheck floors at delivery."
            );
            props["min_assigned_without_largest"]["description"] = json!(
                "Minimum assigned earned after removing the largest assigned payer, before cost. Either floor enables cap selection. Ties prefer higher remaining assigned earnings, then smaller caps."
            );
            props["max_per_payer"]["default"] = json!(64);
            props["max_per_payer"]["description"] = json!(
                "At most this many selected jobs per paying account across all scopes. Eligible counts precede both limits. Accounts can share owners."
            );
            props["ids"]["oneOf"].as_array_mut().unwrap().push(proof_ids());
        }
        if self.0 == "subscribe" {
            props["since"]["description"] =
                json!("start (default), then the last poll. On subscription_expired start again.");
            props["proofs"]["description"] = json!("Watch only these demand proof IDs. Omit for all groups.");
            props["wait_ms"]["description"] = json!(
                "Longest wait for news. The next request on this server ends it. The third identical request without news waits at least 1000."
            );
        }
        if self.0 == "simulate" {
            for (field, text) in [
                ("cost", "New production, paid even if every order is lost."),
                (
                    "sources",
                    "Readable paid deliveries by this maker. Exact proofs need no read. reprove is the covered subset matching a different proof on original bytes, ineligible for direct reuse. input_pending is excluded. source_reads counts source body reads.",
                ),
                ("reuse_cost", "Paid once if a source covers an order."),
                ("unit_cost", "Per delivered order."),
                ("past_cost", "Already spent on the sources. Returned, never subtracted."),
                ("win_percent", "Assumed share of open orders won. Only then expected_margin is returned."),
            ] {
                props[field]["description"] = json!(text);
            }
            props["win_percent"].as_object_mut().unwrap().remove("default");
        }
        if self.0 == "demand" {
            let scalar = props["limit"].take();
            props["limit"] = json!({"oneOf":[scalar,{"type":"array","minItems":1,"maxItems":256,"items":scalar,
                "description":"Only with curve_only. One group limit per cost in input order."}]});
        }
        if self.0 == "reuse_costs" {
            for key in ["min_margin", "limit"] {
                let scalar = props[key].take();
                props[key] = json!({"oneOf":[scalar,{"type":"array","minItems":1,"maxItems":256,"items":scalar}]});
            }
            let list = props["costs"].take();
            props["costs"] = json!({"oneOf":[list, {"const":"curve",
                "description":"totals[i] sums the first i+1 positive earned rewards in descending order. Take rewards strictly above unit cost. Subtract count times cost and check a nonempty count and min_margin."},
                {"const":"ceiling","description":"max_unit_cost is null when no profitable prefix meets min_margin, otherwise the greatest integer cost meeting it. count, earned and margin describe that prefix. Only for ceiling, min_margin and/or limit accept 1-256 aligned values. Scalars broadcast. With arrays all four result fields are arrays in input order."}]});
        }
        if self.0 == "offer_changes" {
            props["costs"]["description"] = json!(
                "Requires who and since. For cost i take the first comparison.counts[i] rows of comparison.orders [source, id, earned, assigned]. Only unit_cost controls reuse."
            );
            props["min_margins"]["description"] = json!(
                "Minimum total margin per cost in the same order. Defaults to zero. Eligibility also requires at least one profitable order."
            );
        }
        if self.0 == "reuse_exact" {
            props["watch"]["description"] = json!(
                "Last watch_phases token. With prepare=true, consume all phase changes, rank only newly offered watched IDs, return watch, counts and packed other_changes. Nonempty offers replace the retained set and return resume. Excludes candidates, since and resume. Above 512 set max_event_bytes and omit costs."
            );
        }
        if matches!(
            self.0,
            "earnings" | "draft_plan" | "phases" | "receipts" | "watch_phases" | "reuse_exact" | "group_plan"
        ) {
            let (field, max) =
                if matches!(self.0, "reuse_exact" | "group_plan") { ("candidates", 1024) } else { ("ids", 32768) };
            let forms = props[field]["oneOf"].as_array_mut().unwrap();
            if self.0 == "receipts" {
                forms[1]["description"] = json!("1–32768 IDs separated by single ASCII spaces.");
                forms[2]["description"] =
                    json!("1–32768 suffixes separated by single ASCII spaces. Max 500 bytes per expanded ID.");
            }
            forms.push(json!({
                "type":"object","required":["prefix","first","count"],"additionalProperties":false,
                "properties":{"prefix":{"type":"string"},"first":{"type":"string","pattern":"^[0-9]{1,9}$"},
                    "count":{"type":"integer","minimum":1,"maximum":max},
                    "step":{"type":"integer","minimum":1,"maximum":999999999,"default":1},
                    "grow":{"type":"boolean","default":false}},
                "description":"prefix + (first + i*step), i from 0. Width of first, grow allows up to 9 digits. Max 500 bytes per ID. Preserve order."
            }));
            if self.0 == "earnings" {
                let range = forms.last().unwrap().clone();
                forms.push(json!({"type":"object","required":["ranges"],"additionalProperties":false,
                    "properties":{"ranges":{"type":"array","minItems":1,"maxItems":256,"items":range}},
                    "description":"One range per cost batch, matching counts in order, up to 32768 IDs total. Use distinct prefix-free prefixes, or one prefix with disjoint bounds or one common step without shared numbers."}));
            }
            forms.push(json!({
                "type":"object","required":["prefix","first","gaps"],"additionalProperties":false,
                "properties":{"prefix":{"type":"string"},"first":{"type":"string","pattern":"^[0-9]{1,9}$"},
                    "gaps":{"type":"string","pattern":"^[1-9][0-9]{0,8}( [1-9][0-9]{0,8})*$"}},
                "description":format!("Packed changes. Emit first, then add positive gaps in order. Keep at least first's width. Max {max} IDs, 9 digits and 500 bytes each.")
            }));
        }
        let description =
            if self.3 { format!("Act as {}. {}", actor.unwrap_or_default(), self.1) } else { self.1.to_string() };
        let mut schema = json!({"name":self.0,"description":description,"annotations":{"readOnlyHint":!self.3},
            "inputSchema":{"type":"object","required":self.2.iter().filter(|p| !matches!(p.1,Goods(0)|Pick|BuyGuard|DeliveryReview|Cursor|Candidates|OptionalName|SomeNames(_)|Limit(_)|MinEarned(_)|Scan|QueueScan|Purchase|Repeat|Windows|WindowDelta|ItemBytes|EventBytes|Revision|CommitRevision|IfRevision|HeadSince|NeedsRevision|DemandSince|GapLimit(_)|Policy|PolicySize|CompareCosts|Flag(_))).map(|p|p.0).collect::<Vec<_>>(),"additionalProperties":false}});
        schema["inputSchema"]["properties"] = props;
        if self.0 == "publish_many" {
            let input = &mut schema["inputSchema"];
            let rows = input["properties"]["items"].take();
            input["properties"]["items"] = json!({"oneOf":[rows,{"type":"string","pattern":"^[0-9a-f]{64}$","description":"Single-use ticket from next.arguments.items. Send its matching commit_revision."}]});
            input["if"] = json!({"required":["commit_revision"]});
            input["then"] = json!({"not":{"required":["retain"]}});
            input["else"] = json!({"properties":{"items":{"type":"array"}}});
        }
        if self.0 == "quotes" {
            let input = &mut schema["inputSchema"];
            let fields = &mut input["properties"];
            for key in ["compact", "factor", "shared"] {
                fields[key].as_object_mut().unwrap().remove("default");
            }
            fields["pick"]["properties"]["search_approved"].as_object_mut().unwrap().remove("default");
            input["dependentSchemas"] = json!({"pick":{"properties":{"compact":false,"factor":false}}});
            let ids = input["properties"]["needs"].take();
            input["properties"]["needs"] = json!({"oneOf":[ids,{"type":"object","required":["check"],"additionalProperties":false,"properties":{"check":{"type":"string","pattern":"^[0-9a-f]{64}$"}}}]});
            input["if"] = json!({"properties":{"needs":{"type":"object"}}});
            input["then"] = json!({"maxProperties":1});
            input["else"] = json!({"if":{"required":["factor"],"properties":{"factor":{"const":true}}},"then":{"required":["compact"],"properties":{"compact":{"const":true}}}});
        }
        if self.0 == "prepare_group" {
            let input = &mut schema["inputSchema"];
            input["properties"]["max_bytes"]["description"] = json!(
                "Cap the compact structuredContent bytes of each part, excluding RPC envelope, links and text mirror. Omit for one answer."
            );
            input["properties"]["cursor"]["description"] = json!("next_cursor of the previous part.");
            input["required"] = json!([]);
            input["if"] = json!({"required":["cursor"]});
            input["then"] = json!({"maxProperties":2});
            input["else"] = json!({"required":["plans"]});
        }
        if self.0 == "receipts" {
            let input = &mut schema["inputSchema"];
            input["properties"]["max_bytes"]["description"] = json!(
                "Cap compact structuredContent bytes, excluding RPC envelope, links and text mirror. Defaults revision to snapshot. Repeat identical ids with returned revision and cursor=next_cursor until null. Row indices restart each page."
            );
            input["properties"]["ids"]["oneOf"].as_array_mut().unwrap().push(json!({
                "type":"object","required":["resume"],"properties":{"resume":{"type":"string","pattern":"^[0-9a-f]{64}$"}},"additionalProperties":false
            }));
            input["allOf"] = json!([
                {"if":{"required":["retain"],"properties":{"retain":{"const":true}}},"then":{"required":["max_bytes"]}},
                {"if":{"properties":{"ids":{"type":"object","required":["resume"]}}},"then":{"required":["cursor"],"properties":{"retain":{"const":false}}}}
            ]);
            input["properties"]["cursor"]["pattern"] = json!("^[1-9][0-9]{0,4}$");
            input["if"] = json!({"required":["cursor"]});
            input["then"] = json!({"required":["revision","max_bytes"],"properties":{"revision":{"pattern":"^(snapshot-)?[0-9a-f]{64}$"}}});
        }
        if self.0 == "phases" {
            let input = &mut schema["inputSchema"];
            input["properties"]["ids"]["oneOf"].as_array_mut().unwrap().push(json!({
                "type":"object","required":["poll"],"properties":{"poll":{"type":"string","pattern":"^[0-9a-f]{64}$"}},"additionalProperties":false
            }));
            input["allOf"] = json!([
                {"if":{"required":["runs"],"properties":{"runs":{"const":true}}},"then":{"properties":{"counts_only":{"const":false},"windows":false}}},
                {"if":{"required":["retain"],"properties":{"retain":{"const":true}}},"then":{"required":["windows"],"properties":{"revision":{"const":"latest"}}}},
                {"if":{"properties":{"ids":{"type":"object","required":["poll"]}}},"then":{"properties":{"ids":true,"delta":true},"additionalProperties":false},"else":{"if":{"required":["delta"]},"then":{"required":["retain"],"properties":{"retain":{"const":true}}}}}
            ]);
            input["if"] = json!({"required":["windows"]});
            input["then"] = json!({"properties":{"ids":{"type":"object","required":["first","count"]},"counts_only":{"const":true}}});
        }
        if self.0 == "demand" {
            let input = &mut schema["inputSchema"];
            input["allOf"] = json!([
                {"if":{"required":["include_groups"],"properties":{"include_groups":{"const":true}}},"then":{"required":["winner_only"],"properties":{"winner_only":{"const":true},"include_ids":{"const":false},"packed":{"const":false},"policy_size":false}}},
                {"if":{"required":["policy_size"]},"then":{"required":["winner_only"],"properties":{"winner_only":{"const":true},"include_ids":{"const":false}}}},
                {"if":{"required":["save_policy"],"properties":{"save_policy":{"const":true}}},"then":{"required":["winner_only","since"],"properties":{"winner_only":{"const":true},"since":{"const":"start"}}}},
                {"if":{"required":["policy"]},"then":{"required":["since"],"maxProperties":4}}
            ]);
            input["if"] = json!({"required":["curve_only"],"properties":{"curve_only":{"const":true}}});
            input["then"] = json!({"required":["screened","costs"],"properties":{"screened":{"const":true}},"if":{"required":["include_ids"],"properties":{"include_ids":{"const":true}}},"then":{"required":["winner_only"],"properties":{"winner_only":{"const":true}}},"else":{"properties":{"packed":{"const":false}}}});
            input["else"] = json!({"properties":{"limit":{"type":"integer"},"winner_only":{"const":false}}});
        }
        if self.0 == "draft_plans" {
            let input = &mut schema["inputSchema"];
            input["if"] = json!({"properties":{"plans":{"type":"object"}}});
            input["then"] = json!({"required":["best_only"],"properties":{"best_only":{"const":true}}});
        }
        if self.0 == "reuse_costs" {
            let input = &mut schema["inputSchema"];
            input["if"] = json!({"properties":{"costs":{"const":"ceiling"}}});
            input["else"] = json!({"properties":{"min_margin":{"type":"integer"},"limit":{"type":"integer"}}});
        }
        if self.0 == "reuse_exact" {
            let input = &mut schema["inputSchema"];
            let terms = input["required"].take();
            input["required"] = json!([]);
            input["oneOf"] = json!([{"required":terms},{"required":["policy","prepare"],"properties":{"prepare":{"const":true},"unit_cost":false,"min_margin":false}}]);
        }
        schema
    }
}
