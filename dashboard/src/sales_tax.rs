//! Sets each shop's sales into the states of the United States against
//! the states' sales tax thresholds (#869), and tells its owners when one
//! nears its threshold, then when it passes it.
//!
//! A seller from elsewhere owes a state's sales tax once its sales there
//! pass the state's threshold. The thresholds are the operator's
//! (`[us_sales_tax]`, over the table timada carries); the sales are the
//! year's, as the sales report shows them, in US dollars at the day's euro
//! reference rates when the shop sells in another currency.
//!
//! Nothing in the event store fires when a sum crosses a line, and an
//! event per order on a stream that counted them would run a busy shop's
//! stream out of versions within the year. So every node sweeps, on a
//! timer, the shops with sales delivered in the United States among its
//! part of the shops ([`Share`]), off the sales read model, and owes the
//! notice of each state that nears or passed its threshold
//! (`timada-orders/SalesTaxNotice`): the stream is the memory of what was
//! told, one per shop, year, state and mark, so two nodes that both look
//! owe it once.
//!
//! The notice's stream is followed on every node of the work group into
//! the node's [`Mailroom`], which sends off the cursor. The node that
//! writes the claim first is the one that mails ([`timada_core::Sending`]),
//! one mail per owner, then records how it went: a server that does not
//! answer leaves `MailDeferred`, and whichever node looks once the retry
//! is due mails again, until the retries run out or the notice's days are
//! over. A pass never fails for a mail server.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use evento::{
    metadata::RawEvent,
    subscription::{Context, SubscriptionBuilder},
};
use jiff::{Timestamp, tz::TimeZone};
use timada_core::{MailOutcome, Share, format_money};
use timada_orders::aggregator::sales_tax::SalesTaxNotice;
use timada_orders::{
    Period, SALES_TAX_NOTICE_WINDOW_SECS, SalesTaxMark, Standing, StateThreshold, US_THRESHOLDS,
    US_THRESHOLDS_READ_ON, claim_sales_tax_notice, next_shop_selling_to_us, owe_sales_tax_notice,
    record_sales_tax_notice, sales_by_us_state, sales_tax_notice_projection, us_state_name,
};
use tokio::task::JoinHandle;
use topcoat::context::Cx;

use crate::cluster::Executor;
use crate::code_mails::claimant;
use crate::config::UsSalesTaxConfig;
use crate::db::Db;
use crate::ecb::EuroRates;
use crate::mail::send_sales_tax_notice;
use crate::mail_fault::{Attempt, attempt};
use crate::mailroom::{Change, Kind, Mailroom, Outcome, OwedMail};
use crate::message_notifications::mailboxes;
use crate::order_mails::change_of;

/// The currency the thresholds are written in.
const DOLLAR: &str = "USD";

/// The thresholds the sales are set against: timada's own table with the
/// operator's over it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thresholds {
    /// The day they were last read (`YYYY-MM-DD`).
    pub read_on: String,
    /// From which share of a threshold, in hundredths, a state nears it.
    pub near_percent: u32,
    by_state: BTreeMap<String, StateThreshold>,
}

impl Thresholds {
    pub fn of(config: &UsSalesTaxConfig) -> Self {
        let mut by_state: BTreeMap<String, StateThreshold> = US_THRESHOLDS
            .iter()
            .map(|(state, threshold)| ((*state).to_owned(), *threshold))
            .collect();
        for (state, own) in &config.thresholds {
            let sales = own.sales.filter(|sales| *sales > 0);
            if own.amount_usd == 0 && sales.is_none() {
                by_state.remove(state);
                continue;
            }
            by_state.insert(
                state.clone(),
                StateThreshold {
                    amount_usd: own.amount_usd,
                    sales,
                    both: own.both && own.amount_usd > 0 && sales.is_some(),
                },
            );
        }
        Self {
            read_on: config
                .read_on
                .clone()
                .unwrap_or_else(|| US_THRESHOLDS_READ_ON.to_owned()),
            near_percent: config.near_percent,
            by_state,
        }
    }

    /// The threshold of the state `state` stands for; `None` where no
    /// sales tax is owed whatever is sold.
    pub fn threshold(&self, state: &str) -> Option<StateThreshold> {
        self.by_state.get(state).copied()
    }
}

/// A threshold as a person reads it: `100,000 $ or 200 sales`.
pub fn threshold_label(threshold: &StateThreshold) -> String {
    let amount = (threshold.amount_usd > 0).then(|| format!("{} $", grouped(threshold.amount_usd)));
    let sales = threshold.sales.map(|sales| format!("{sales} sales"));
    match (amount, sales) {
        (Some(amount), Some(sales)) if threshold.both => format!("{amount} and {sales}"),
        (Some(amount), Some(sales)) => format!("{amount} or {sales}"),
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => String::new(),
    }
}

/// A whole number with its thousands apart: `100,000`.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (n, digit) in digits.chars().enumerate() {
        if n > 0 && (digits.len() - n).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Where a shop's sales into one state stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateStanding {
    /// The state's two letters; `None` gathers the orders whose address
    /// does not tell.
    pub state: Option<String>,
    /// The number of sales.
    pub sales: u64,
    /// What they were paid, in US cents, of the sales that could be told
    /// in dollars.
    pub amount_usd_cents: u64,
    /// The currencies whose sales could not be told in dollars (no rate
    /// read): they are not in the amount.
    pub left_out: Vec<String>,
    /// The state's threshold; `None` where there is none.
    pub threshold: Option<StateThreshold>,
    pub standing: Standing,
    /// How far along the threshold, in hundredths.
    pub reached_percent: u64,
}

/// `cents` of `currency` in US cents on `day` (`YYYY-MM-DD`), by the euro
/// reference rates; `None` when they do not say.
async fn usd_cents(rates: &dyn EuroRates, currency: &str, cents: u64, day: &str) -> Option<u64> {
    if currency.eq_ignore_ascii_case(DOLLAR) {
        return Some(cents);
    }
    let worth = crate::research::usd_worth(rates, &currency.to_ascii_uppercase(), day).await?;
    u64::try_from((u128::from(cents) * u128::from(worth) + 500_000) / 1_000_000).ok()
}

/// Where the sales of `tenant_id` delivered in the United States over
/// `period` stand against each state's threshold, the furthest along
/// first: the sales of every currency together, in dollars at the rates of
/// `day`.
pub async fn standings(
    db: &Db,
    rates: &dyn EuroRates,
    thresholds: &Thresholds,
    tenant_id: &str,
    period: Period,
    day: &str,
) -> anyhow::Result<Vec<StateStanding>> {
    let mut by_state: BTreeMap<Option<String>, StateStanding> = BTreeMap::new();
    for row in sales_by_us_state(db, tenant_id, period).await? {
        let standing = by_state
            .entry(row.state.clone())
            .or_insert_with(|| StateStanding {
                state: row.state.clone(),
                sales: 0,
                amount_usd_cents: 0,
                left_out: Vec::new(),
                threshold: None,
                standing: Standing::Under,
                reached_percent: 0,
            });
        standing.sales += row.orders.max(0) as u64;
        match usd_cents(rates, &row.currency, row.revenue_cents.max(0) as u64, day).await {
            Some(cents) => standing.amount_usd_cents += cents,
            None => standing.left_out.push(row.currency.clone()),
        }
    }
    let mut standings: Vec<StateStanding> = by_state
        .into_values()
        .map(|mut standing| {
            standing.threshold = standing
                .state
                .as_deref()
                .and_then(|state| thresholds.threshold(state));
            if let Some(threshold) = &standing.threshold {
                standing.reached_percent =
                    threshold.reached_percent(standing.amount_usd_cents, standing.sales);
                standing.standing = threshold.standing(
                    standing.amount_usd_cents,
                    standing.sales,
                    thresholds.near_percent,
                );
            }
            standing
        })
        .collect();
    standings.sort_by(|a, b| {
        (b.reached_percent, b.amount_usd_cents, &a.state).cmp(&(
            a.reached_percent,
            a.amount_usd_cents,
            &b.state,
        ))
    });
    Ok(standings)
}

/// The year `now` (unix seconds) falls in on the clocks of `zone`, with
/// its sales' period up to now and the day the rates are read for.
pub fn year_so_far(zone: &TimeZone, now: u64) -> (u16, Period, String) {
    let today = Timestamp::from_second(now as i64)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(zone.clone())
        .date();
    let period = crate::app::t::slug::sales::period_of_days(zone, today.first_of_year(), today);
    (today.year().max(0) as u16, period, today.to_string())
}

/// The sweep, with what it needs outside any request.
pub struct SalesTaxPasses {
    /// The read models: what each shop sold.
    db: Db,
    /// The store: the shops and the notices' streams.
    store: Executor,
    /// This node's place among the nodes up, as of now: which shops it
    /// looks at.
    place: Arc<dyn Fn() -> Share + Send + Sync>,
    rates: Arc<dyn EuroRates>,
    thresholds: Arc<Thresholds>,
}

/// How far back a shop must have sold into the United States to be looked
/// at: a year and a day, whatever its clock.
const LOOKED_BACK_SECS: u64 = 367 * 24 * 60 * 60;

impl SalesTaxPasses {
    pub fn new(
        db: Db,
        store: Executor,
        place: Arc<dyn Fn() -> Share + Send + Sync>,
        rates: Arc<dyn EuroRates>,
        thresholds: Arc<Thresholds>,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            store,
            place,
            rates,
            thresholds,
        })
    }

    /// Sweeps every `every`, the first time right away; never when `every`
    /// is nothing.
    pub fn start(self: Arc<Self>, every: Duration) -> JoinHandle<()> {
        tokio::spawn(async move {
            if every.is_zero() {
                return;
            }
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                match self.sweep(crate::auth::now()).await {
                    Ok(0) => {}
                    Ok(notices) => tracing::info!(notices, "sales tax notices owed"),
                    Err(err) => {
                        tracing::error!(error = %err, "sales not set against the states' thresholds");
                    }
                }
            }
        })
    }

    /// Sets the sales of this node's part of the shops against the
    /// thresholds as they stand at `now` (unix seconds); returns how many
    /// notices were owed. A shop that fails is logged and the others go on.
    pub async fn sweep(&self, now: u64) -> anyhow::Result<usize> {
        let from = now.saturating_sub(LOOKED_BACK_SECS) as i64;
        let share = (self.place)();
        let mut owed = 0;
        let mut after = String::new();
        while let Some(shop) = next_shop_selling_to_us(&self.db, &after, from).await? {
            if share.owns(&shop) {
                match self.run(&shop, now).await {
                    Ok(notices) => owed += notices,
                    Err(err) => {
                        tracing::error!(tenant = %shop, error = %err, "a shop's sales not set against the states' thresholds");
                    }
                }
            }
            after = shop;
        }
        Ok(owed)
    }

    /// One shop: the notices owed for the states that near or passed their
    /// threshold and were not told of yet.
    async fn run(&self, tenant_id: &str, now: u64) -> anyhow::Result<usize> {
        let Some(shop) = timada_tenancy::Command(self.store.clone())
            .load_tenant(tenant_id)
            .await?
            .filter(|shop| !shop.is_suspended())
        else {
            return Ok(0);
        };
        let zone = TimeZone::get(shop.shop_time_zone()).unwrap_or(TimeZone::UTC);
        let (year, period, day) = year_so_far(&zone, now);
        let standings = standings(
            &self.db,
            self.rates.as_ref(),
            &self.thresholds,
            tenant_id,
            period,
            &day,
        )
        .await?;
        let mut owed = 0;
        for standing in &standings {
            let (Some(state), true) = (&standing.state, standing.standing > Standing::Under) else {
                continue;
            };
            let mark = SalesTaxMark {
                tenant_id,
                year,
                state,
                passed: standing.standing == Standing::Passed,
            };
            if owe_sales_tax_notice(
                &self.store,
                mark,
                standing.amount_usd_cents,
                standing.sales,
                now + SALES_TAX_NOTICE_WINDOW_SECS,
            )
            .await?
            {
                tracing::info!(tenant = %tenant_id, state, passed = mark.passed, "a state's sales tax threshold to tell of");
                owed += 1;
            }
        }
        Ok(owed)
    }
}

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/sales-tax-notices";

/// Follows the notices' streams into the mailroom's table. Every node runs
/// it; the node that claims a notice first is the one that mails.
pub fn subscription<E: evento::Executor>(room: Arc<Mailroom>) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(room)
        .handler(on_notice_event())
        // The routing key stays the executor's: this node mails for the
        // notices its own work group owed. The streams are the platform's.
        .tenant("")
        .retry(5)
}

/// The page of the shop at `slug` that shows where each state stands.
pub fn report_link(base_url: &str, slug: &str) -> String {
    format!("{}/t/{slug}/sales", base_url.trim_end_matches('/'))
}

/// What the mailroom's row is keyed by, under the shop: the year, the
/// state and the mark.
fn row_key(mark: SalesTaxMark<'_>) -> String {
    format!(
        "{}/{}/{}",
        mark.year,
        mark.state,
        if mark.passed { "passed" } else { "near" }
    )
}

/// The mark a row's key names.
fn mark_of<'a>(tenant_id: &'a str, key: &'a str) -> Option<SalesTaxMark<'a>> {
    let mut parts = key.split('/');
    let (year, state, mark) = (parts.next()?, parts.next()?, parts.next()?);
    Some(SalesTaxMark {
        tenant_id,
        year: year.parse().ok()?,
        state,
        passed: match mark {
            "passed" => true,
            "near" => false,
            _ => return None,
        },
    })
}

/// Follows a notice's own stream into the table: whichever of its events
/// this is, the row is written from where the stream stands now.
#[evento::subscription_all]
async fn on_notice_event<E: evento::Executor>(
    context: &Context<'_, E>,
    event: RawEvent<SalesTaxNotice>,
) -> anyhow::Result<()> {
    let room: Arc<Mailroom> = context.extract();
    let Some(notice) = sales_tax_notice_projection()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    // Owed, and no node took it yet.
    let change = change_of(&notice.sending).unwrap_or(Change::Owed {
        version: event.version,
        expires_at: notice.expires_at,
    });
    room.record(
        Kind::SalesTaxNotice,
        &notice.tenant_id,
        &row_key(notice.mark()),
        change,
        crate::auth::now(),
    )
    .await
}

/// Mails the notice `owed` names at `now` (unix seconds), from the
/// mailroom: finds the owners, claims the notice, mails each of them what
/// the shop sold into the state, records how it went.
pub(crate) async fn send(room: &Mailroom, owed: &OwedMail, now: u64) -> anyhow::Result<Outcome> {
    let tenant_id = owed.tenant_id.as_str();
    let Some(mark) = mark_of(tenant_id, &owed.stream_id) else {
        return Ok(Outcome::Dropped);
    };
    let Some(notice) = timada_orders::load_sales_tax_notice(&room.store, mark).await? else {
        return Ok(Outcome::Dropped);
    };
    let Some(shop) = timada_tenancy::Command(room.store.clone())
        .load_tenant(tenant_id)
        .await?
    else {
        return Ok(Outcome::Dropped);
    };
    let owners: Vec<String> = shop
        .members
        .keys()
        .filter(|user_id| shop.is_owner(user_id))
        .cloned()
        .collect();
    let recipients = mailboxes(timada_identity::users_by_ids(&room.db, &owners).await?);
    if recipients.is_empty() {
        tracing::debug!(tenant = %tenant_id, "no owner to tell of a state's sales tax threshold");
        return Ok(Outcome::Dropped);
    }
    if !claim_sales_tax_notice(&room.store, mark, claimant(room, now)).await? {
        return Ok(Outcome::Left);
    }
    let cx = Cx::new().with_shared(room.mail.clone());
    let link = report_link(&room.base_url, &shop.slug);
    let state = us_state_name(mark.state).unwrap_or(mark.state);
    let amount = format_money(notice.amount_usd_cents, DOLLAR);
    // Each owner in turn; the first the server fails stops the round, the
    // retry mails everyone again. Addresses refused for good are skipped.
    let mut told = 0;
    let mut turned_down = None;
    for to in &recipients {
        match attempt(send_sales_tax_notice(
            &cx,
            to,
            &shop.name,
            (state, mark.passed),
            (&amount, notice.sales),
            &link,
        ))
        .await
        {
            Attempt::Sent => told += 1,
            Attempt::Undeliverable(reason) => {
                tracing::warn!(tenant = %tenant_id, %reason, "an owner's address refused the sales tax notice");
                turned_down.get_or_insert(reason);
            }
            Attempt::NotSent(reason) => {
                tracing::warn!(tenant = %tenant_id, %reason, "sales tax notice not sent; deferred");
                record_sales_tax_notice(
                    &room.store,
                    mark,
                    MailOutcome::NotSent {
                        node: &room.node,
                        reason: &reason,
                        now,
                    },
                )
                .await?;
                return Ok(Outcome::Deferred);
            }
        }
    }
    match turned_down {
        Some(reason) if told == 0 => {
            record_sales_tax_notice(&room.store, mark, MailOutcome::Undeliverable(&reason)).await?;
            Ok(Outcome::Recorded)
        }
        _ => {
            tracing::info!(tenant = %tenant_id, state = mark.state, owners = told, "sales tax notice mailed");
            record_sales_tax_notice(&room.store, mark, MailOutcome::Sent).await?;
            Ok(Outcome::Sent)
        }
    }
}

#[cfg(test)]
mod tests;
