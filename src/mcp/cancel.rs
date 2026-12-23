use super::{Market, Value, json};
use deals::{Claim, Ledger, Phase};

// What the ledger holds when the order is asked about, under the lock of the write.
enum Found {
    // Offered and in no fund: the write takes it back.
    Held { free: u64, earned: u64 },
    // Its points went back before, for example by this same request with a lost reply.
    Returned(Box<Claim>),
    Refused(&'static str, String),
}

fn found(ledger: &Ledger, who: &str, id: &str) -> Found {
    let refused = |code, why| Found::Refused(code, why);
    let Some(order) = ledger.find(id) else {
        return refused("order_unknown", format!("there is no order {id}: check the ID with phases"));
    };
    if order.phase == Phase::Given {
        return refused("not_an_order", format!("{id} is a payment, which holds no points and stays"));
    }
    if &*order.payer != who {
        return refused("not_payer", format!("{} placed {id}: only they can withdraw it", order.payer));
    }
    match order.phase {
        Phase::Cancelled | Phase::Ignored => Found::Returned(Box::new(order)),
        Phase::Funding => {
            let fund = ledger.fund_of(id).unwrap_or_default();
            refused("order_joined", format!("{id} waits in fund {fund}: withdraw it with leave_fund"))
        }
        Phase::Offered => match ledger.fund_of(id) {
            Some(fund) => {
                let due = ledger.fund(&fund).map_or(0, |fund| fund.due);
                refused(
                    "order_reserved",
                    format!(
                        "{} reserved fund {fund} with {id}: wait; if not delivered before day {due}, its points return by themselves",
                        order.by
                    ),
                )
            }
            None => Found::Held { free: order.reward.free, earned: order.reward.earned },
        },
        Phase::Open => {
            let due = Ledger::due(&order);
            refused(
                "order_delivered",
                format!(
                    "{} delivered {id}: read it; they are paid on day {due} unless disputed, follow with phases",
                    order.by
                ),
            )
        }
        Phase::Disputed => refused(
            "order_delivered",
            format!("{} delivered {id} and it is disputed: judges decide, follow with phases", order.by),
        ),
        Phase::Paid => refused(
            "order_paid",
            format!("{id} is paid to {}: its points don't come back; read the delivery", order.by),
        ),
        _ => refused(
            "order_over",
            format!("{id} was delivered and has ended: nothing to withdraw; want it again under another ID"),
        ),
    }
}

pub(super) fn cancel(m: &mut Market, who: &str, id: &str) -> Result<Value, String> {
    let mut seen = None;
    let written = m.deals.add_if(&format!("cancel {id} {who}"), |ledger| match found(ledger, who, id) {
        held @ Found::Held { .. } => {
            seen = Some(held);
            Ok(())
        }
        other => {
            seen = Some(other);
            Err("nothing to write".into())
        }
    });
    Ok(match (written, seen) {
        (Ok(_), Some(Found::Held { free, earned })) => {
            let order = m.deals.read()?.find(id).ok_or("the order is gone")?;
            let mut result = json!({"status":"cancelled","id":id,"amount":order.amount,
                "returned":{"free":free,"earned":earned}});
            if order.phase == Phase::Ignored {
                result["ignored_by"] = (&*order.by).into();
            }
            result
        }
        (_, Some(Found::Returned(order))) => json!({"status":"already_cancelled","id":id,"amount":order.amount,
            "day":order.since,"returned":{"free":0,"earned":0}}),
        (_, Some(Found::Refused(code, message))) => json!({"refusal":code,"message":message,"id":id}),
        // The ledger refused it for a reason of its own, or could not be written.
        (written, _) => return Err(written.err().unwrap_or_else(|| "nothing was written".into())),
    })
}
