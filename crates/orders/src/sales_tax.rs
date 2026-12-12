//! A shop's sales into a state of the United States set against the
//! state's sales tax threshold (#869), and the notice its owners are owed
//! when a state nears or passes it.
//!
//! A seller with no presence in a state owes its sales tax once the sales
//! it delivers there pass the state's threshold: an amount over a year
//! and, in some states, a number of sales, either of them or both. Under
//! it, nothing is to be registered or collected. The thresholds are law
//! and change: the table below is what the states' charts said on
//! [`US_THRESHOLDS_READ_ON`], and the operator keeps its own over it. It is
//! a warning to look, never a ruling: the states do not count the same
//! sales nor the same twelve months, and the report counts every sale of
//! the calendar year.
//!
//! The notice is one stream per shop, year, state and mark (near, passed),
//! with the deterministic id [`sales_tax_notice_id`], so the owners are
//! told once of each, in the platform's own streams. The sweep that sets
//! the sales against the thresholds owes it; it is mailed by a
//! subscription on every node of the work group: the node that writes the
//! claim first is the one that mails, then records how it went
//! ([`timada_core::Sending`]).

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};
use timada_core::{Claim, Claimant, LEASE_SECS, MailOutcome, MailRecord, Sending};

use crate::aggregator::sales_tax::{
    MailClaimed, MailDeferred, MailFailed, MailSent, MailUndeliverable, Owed, SalesTaxNotice,
};

/// The day the thresholds below were read (`YYYY-MM-DD`).
pub const US_THRESHOLDS_READ_ON: &str = "2026-12-12";

/// What a state asks of a seller from elsewhere before its sales tax is
/// owed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateThreshold {
    /// Sales over the year, in whole US dollars.
    pub amount_usd: u64,
    /// A number of sales over the year, in the states that count them.
    pub sales: Option<u32>,
    /// Whether the amount and the number must both be reached (New York,
    /// Connecticut) rather than either.
    pub both: bool,
}

/// Where a shop's sales into a state stand against its threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    Under,
    /// Within the share of the threshold the operator set.
    Near,
    Passed,
}

impl StateThreshold {
    const fn amount(amount_usd: u64) -> Self {
        Self {
            amount_usd,
            sales: None,
            both: false,
        }
    }

    const fn either(amount_usd: u64, sales: u32) -> Self {
        Self {
            amount_usd,
            sales: Some(sales),
            both: false,
        }
    }

    const fn both(amount_usd: u64, sales: u32) -> Self {
        Self {
            amount_usd,
            sales: Some(sales),
            both: true,
        }
    }

    /// How far along the threshold `amount_usd_cents` over `sales` sales
    /// are, in hundredths of it: the further of the two tests when either
    /// is enough, the nearer when both are needed.
    pub fn reached_percent(&self, amount_usd_cents: u64, sales: u64) -> u64 {
        // Cents over whole dollars: hundredths already.
        let by_amount = match self.amount_usd {
            0 => None,
            amount => Some(amount_usd_cents / amount),
        };
        let by_sales = self
            .sales
            .filter(|count| *count > 0)
            .map(|count| sales.saturating_mul(100) / u64::from(count));
        match (by_amount, by_sales) {
            (Some(amount), Some(count)) if self.both => amount.min(count),
            (Some(amount), Some(count)) => amount.max(count),
            (Some(reached), None) | (None, Some(reached)) => reached,
            (None, None) => 0,
        }
    }

    /// Where the sales stand: passed from the threshold itself (some states
    /// say "more than", the warning comes a sale early there), near from
    /// `near_percent` of it.
    pub fn standing(&self, amount_usd_cents: u64, sales: u64, near_percent: u32) -> Standing {
        match self.reached_percent(amount_usd_cents, sales) {
            reached if reached >= 100 => Standing::Passed,
            reached if reached >= u64::from(near_percent) => Standing::Near,
            _ => Standing::Under,
        }
    }
}

/// The thresholds read on [`US_THRESHOLDS_READ_ON`], by the state's two
/// letters, in order. A state with no sales tax (Delaware, Montana, New
/// Hampshire, Oregon) has none; Alaska's is the one its towns share.
pub const US_THRESHOLDS: [(&str, StateThreshold); 48] = [
    ("AK", StateThreshold::amount(100_000)),
    ("AL", StateThreshold::amount(250_000)),
    ("AR", StateThreshold::either(100_000, 200)),
    ("AZ", StateThreshold::amount(100_000)),
    ("CA", StateThreshold::amount(500_000)),
    ("CO", StateThreshold::amount(100_000)),
    ("CT", StateThreshold::both(100_000, 200)),
    ("DC", StateThreshold::either(100_000, 200)),
    ("FL", StateThreshold::amount(100_000)),
    ("GA", StateThreshold::either(100_000, 200)),
    ("HI", StateThreshold::either(100_000, 200)),
    ("IA", StateThreshold::amount(100_000)),
    ("ID", StateThreshold::amount(100_000)),
    ("IL", StateThreshold::amount(100_000)),
    ("IN", StateThreshold::amount(100_000)),
    ("KS", StateThreshold::amount(100_000)),
    ("KY", StateThreshold::amount(100_000)),
    ("LA", StateThreshold::amount(100_000)),
    ("MA", StateThreshold::amount(100_000)),
    ("MD", StateThreshold::either(100_000, 200)),
    ("ME", StateThreshold::amount(100_000)),
    ("MI", StateThreshold::either(100_000, 200)),
    ("MN", StateThreshold::either(100_000, 200)),
    ("MO", StateThreshold::amount(100_000)),
    ("MS", StateThreshold::amount(250_000)),
    ("NC", StateThreshold::amount(100_000)),
    ("ND", StateThreshold::amount(100_000)),
    ("NE", StateThreshold::either(100_000, 200)),
    ("NJ", StateThreshold::either(100_000, 200)),
    ("NM", StateThreshold::amount(100_000)),
    ("NV", StateThreshold::either(100_000, 200)),
    ("NY", StateThreshold::both(500_000, 100)),
    ("OH", StateThreshold::either(100_000, 200)),
    ("OK", StateThreshold::amount(100_000)),
    ("PA", StateThreshold::amount(100_000)),
    ("PR", StateThreshold::either(100_000, 200)),
    ("RI", StateThreshold::either(100_000, 200)),
    ("SC", StateThreshold::amount(100_000)),
    ("SD", StateThreshold::amount(100_000)),
    ("TN", StateThreshold::amount(100_000)),
    ("TX", StateThreshold::amount(500_000)),
    ("UT", StateThreshold::amount(100_000)),
    ("VA", StateThreshold::either(100_000, 200)),
    ("VT", StateThreshold::either(100_000, 200)),
    ("WA", StateThreshold::amount(100_000)),
    ("WI", StateThreshold::amount(100_000)),
    ("WV", StateThreshold::either(100_000, 200)),
    ("WY", StateThreshold::amount(100_000)),
];

/// How long a notice is worth sending: three days.
pub const SALES_TAX_NOTICE_WINDOW_SECS: u64 = 3 * 24 * 60 * 60;

/// Which notice a shop's owners are owed about a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SalesTaxMark<'a> {
    pub tenant_id: &'a str,
    /// The calendar year the sales are counted over.
    pub year: u16,
    /// The state's two letters.
    pub state: &'a str,
    /// The threshold is passed, rather than near.
    pub passed: bool,
}

/// The stream of the notice owed to a shop's owners for `mark`.
pub fn sales_tax_notice_id(mark: SalesTaxMark<'_>) -> String {
    evento::hash_ids(vec![
        if mark.passed {
            "orders-sales-tax-passed-notice"
        } else {
            "orders-sales-tax-near-notice"
        },
        mark.tenant_id,
        &mark.year.to_string(),
        mark.state,
    ])
}

/// Reload-and-retry budget for a write on a notice's stream that raced
/// another node's.
const ATTEMPTS: usize = 5;

/// Where the notice of one state's threshold stands.
#[evento::projection(id = id, name = "timada-orders/SalesTaxNoticeState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct SalesTaxNoticeState {
    pub id: String,
    /// The shop.
    pub tenant_id: String,
    pub year: u16,
    pub state: String,
    pub passed: bool,
    /// What the sweep counted when it owed the notice: the year's sales
    /// into the state, in US cents, and how many.
    pub amount_usd_cents: u64,
    pub sales: u64,
    /// Unix seconds: no retry is made past it.
    pub expires_at: u64,
    pub sending: Sending,
}

impl SalesTaxNoticeState {
    pub fn mark(&self) -> SalesTaxMark<'_> {
        SalesTaxMark {
            tenant_id: &self.tenant_id,
            year: self.year,
            state: &self.state,
            passed: self.passed,
        }
    }
}

pub fn sales_tax_notice_projection<E: Executor>() -> Projection<E, SalesTaxNoticeState> {
    Projection::new::<SalesTaxNotice>()
        .handler(on_owed())
        .handler(on_claimed())
        .handler(on_sent())
        .handler(on_undeliverable())
        .handler(on_deferred())
        .handler(on_failed())
        .strict()
}

#[evento::handler]
async fn on_owed(event: Event<Owed>, state: &mut SalesTaxNoticeState) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.tenant_id = event.data.tenant_id.clone();
    state.year = event.data.year;
    state.state = event.data.state.clone();
    state.passed = event.data.passed;
    state.amount_usd_cents = event.data.amount_usd_cents;
    state.sales = event.data.sales;
    state.expires_at = event.data.expires_at;
    Ok(())
}

#[evento::handler]
async fn on_claimed(
    event: Event<MailClaimed>,
    state: &mut SalesTaxNoticeState,
) -> anyhow::Result<()> {
    state.sending = state.sending.claimed(&event.data.by, event.data.until);
    Ok(())
}

#[evento::handler]
async fn on_sent(event: Event<MailSent>, state: &mut SalesTaxNoticeState) -> anyhow::Result<()> {
    let _ = event;
    state.sending = Sending::Sent;
    Ok(())
}

#[evento::handler]
async fn on_undeliverable(
    event: Event<MailUndeliverable>,
    state: &mut SalesTaxNoticeState,
) -> anyhow::Result<()> {
    state.sending = Sending::Undeliverable {
        reason: event.data.reason.clone(),
    };
    Ok(())
}

#[evento::handler]
async fn on_deferred(
    event: Event<MailDeferred>,
    state: &mut SalesTaxNoticeState,
) -> anyhow::Result<()> {
    state.sending = Sending::Deferred {
        retry_at: event.data.retry_at,
        attempts: event.data.attempts,
        reason: event.data.reason.clone(),
    };
    Ok(())
}

#[evento::handler]
async fn on_failed(
    event: Event<MailFailed>,
    state: &mut SalesTaxNoticeState,
) -> anyhow::Result<()> {
    state.sending = Sending::Failed {
        reason: event.data.reason.clone(),
        attempts: event.data.attempts,
    };
    Ok(())
}

/// The notice of `mark`, as it stands.
pub async fn load_sales_tax_notice<E: Executor>(
    executor: &E,
    mark: SalesTaxMark<'_>,
) -> anyhow::Result<Option<SalesTaxNoticeState>> {
    sales_tax_notice_projection()
        .load(sales_tax_notice_id(mark))
        .execute(executor)
        .await
}

/// Owes the owners of the shop the word that its sales into a state near
/// or passed the state's threshold: `amount_usd_cents` over `sales` sales
/// so far this year, worth sending until `expires_at` (unix seconds).
/// `false` when it is owed already: one telling per state, year and mark.
pub async fn owe_sales_tax_notice<E: Executor>(
    executor: &E,
    mark: SalesTaxMark<'_>,
    amount_usd_cents: u64,
    sales: u64,
    expires_at: u64,
) -> anyhow::Result<bool> {
    if load_sales_tax_notice(executor, mark).await?.is_some() {
        return Ok(false);
    }
    match evento::append(sales_tax_notice_id(mark))
        .original_version(0)
        .event(&Owed {
            tenant_id: mark.tenant_id.to_owned(),
            year: mark.year,
            state: mark.state.to_owned(),
            passed: mark.passed,
            amount_usd_cents,
            sales,
            expires_at,
        })
        .commit(executor)
        .await
    {
        Ok(_) => Ok(true),
        // Another node owed it meanwhile.
        Err(WriteError::InvalidOriginalVersion) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// Takes, for `claimant`, the telling of the shop's owners of `mark`.
/// `true` when this node mails: it took the claim, or holds it already;
/// `false` when nothing is owed, another node is sending, the next try is
/// not due yet, or the outcome is recorded.
pub async fn claim_sales_tax_notice<E: Executor>(
    executor: &E,
    mark: SalesTaxMark<'_>,
    claimant: Claimant<'_>,
) -> anyhow::Result<bool> {
    let Claimant { node, now } = claimant;
    for _ in 0..ATTEMPTS {
        let Some(state) = load_sales_tax_notice(executor, mark).await? else {
            return Ok(false);
        };
        match state.sending.claim(node, now) {
            Claim::Leave => return Ok(false),
            Claim::Held => return Ok(true),
            Claim::Take => {}
        }
        let mut write = state.write()?;
        write.event(&MailClaimed {
            by: node.to_owned(),
            until: now + LEASE_SECS,
        });
        match write.commit(executor).await {
            Ok(_) => return Ok(true),
            // Another node claimed it meanwhile: decide again on its word.
            Err(WriteError::InvalidOriginalVersion) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Err(WriteError::InvalidOriginalVersion.into())
}

/// Records how the send of the notice went. Nothing is written without a
/// claim, or once the outcome is recorded already.
pub async fn record_sales_tax_notice<E: Executor>(
    executor: &E,
    mark: SalesTaxMark<'_>,
    outcome: MailOutcome<'_>,
) -> anyhow::Result<()> {
    for _ in 0..ATTEMPTS {
        let Some(state) = load_sales_tax_notice(executor, mark).await? else {
            return Ok(());
        };
        let record = state.sending.record(outcome, state.expires_at);
        if record == MailRecord::Nothing {
            return Ok(());
        }
        let mut write = state.write()?;
        match record {
            MailRecord::Sent => write.event(&MailSent),
            MailRecord::Undeliverable(reason) => write.event(&MailUndeliverable { reason }),
            MailRecord::Deferred {
                retry_at,
                attempts,
                reason,
            } => write.event(&MailDeferred {
                retry_at,
                attempts,
                reason,
            }),
            MailRecord::Failed { reason, attempts } => {
                write.event(&MailFailed { reason, attempts })
            }
            MailRecord::Nothing => unreachable!("returned above"),
        };
        match write.commit(executor).await {
            Ok(_) => return Ok(()),
            // Another node wrote meanwhile: decide again on its word.
            Err(WriteError::InvalidOriginalVersion) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Err(WriteError::InvalidOriginalVersion.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::us_state_name;

    #[test]
    fn sales_stand_under_near_or_past_a_threshold() {
        let amount = StateThreshold::amount(100_000);
        assert_eq!(amount.standing(7_999_999, 5_000, 80), Standing::Under);
        assert_eq!(amount.standing(8_000_000, 1, 80), Standing::Near);
        assert_eq!(amount.standing(9_999_999, 1, 80), Standing::Near);
        assert_eq!(amount.standing(10_000_000, 1, 80), Standing::Passed);
        assert_eq!(amount.reached_percent(2_550_000, 0), 25);

        // Either is enough: 200 sales at 30 USD pass on the number alone.
        let either = StateThreshold::either(100_000, 200);
        assert_eq!(either.standing(600_000, 200, 80), Standing::Passed);
        assert_eq!(either.standing(480_000, 160, 80), Standing::Near);
        assert_eq!(either.standing(477_000, 159, 80), Standing::Under);
        assert_eq!(either.standing(10_000_000, 3, 80), Standing::Passed);

        // Both are needed: the nearer of the two decides.
        let both = StateThreshold::both(500_000, 100);
        assert_eq!(both.standing(60_000_000, 50, 80), Standing::Under);
        assert_eq!(both.standing(60_000_000, 80, 80), Standing::Near);
        assert_eq!(both.standing(40_000_000, 500, 80), Standing::Near);
        assert_eq!(both.standing(50_000_000, 100, 80), Standing::Passed);

        // A threshold of nothing is never reached.
        assert_eq!(
            StateThreshold::amount(0).standing(u64::MAX, u64::MAX, 80),
            Standing::Under
        );
    }

    #[test]
    fn the_table_names_states_in_order() {
        assert!(US_THRESHOLDS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (state, threshold) in US_THRESHOLDS {
            assert!(us_state_name(state).is_some(), "{state}");
            assert!(threshold.amount_usd > 0, "{state}");
        }
        for none in ["DE", "MT", "NH", "OR"] {
            assert!(US_THRESHOLDS.iter().all(|(state, _)| *state != none));
        }
    }

    #[test]
    fn a_notice_s_stream_is_its_shop_year_state_and_mark() {
        let mark = SalesTaxMark {
            tenant_id: "acme",
            year: 2026,
            state: "CA",
            passed: false,
        };
        assert_eq!(sales_tax_notice_id(mark), sales_tax_notice_id(mark));
        for other in [
            SalesTaxMark {
                tenant_id: "other",
                ..mark
            },
            SalesTaxMark { year: 2027, ..mark },
            SalesTaxMark {
                state: "NY",
                ..mark
            },
            SalesTaxMark {
                passed: true,
                ..mark
            },
        ] {
            assert_ne!(sales_tax_notice_id(mark), sales_tax_notice_id(other));
        }
    }
}
