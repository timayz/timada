//! A new shop's checkpoints: the numbers read on days 21, 45, 90 and 120
//! of its first campaign, and the notice that tells its owners.
//!
//! Nothing in the event store fires on a date, so a checkpoint is read
//! when the daily read of Google Ads ends for the shop (`AdsChecked`) and
//! its day has come: every shop with a campaign is read every day, and a
//! checkpoint read a few hours late reads the same numbers. The reading is
//! recorded on the shop's launch (`timada-launch`) with what it says
//! against the shop's thresholds; read by two nodes, it is recorded once.
//!
//! Each checkpoint reads what timada already holds:
//! - day 21, what Google Ads says the first campaign brought for what it
//!   cost over its first three weeks;
//! - day 45, what the shop's own orders that came from an ad sold for what
//!   the ads cost, against what those sales have to bring to break even;
//! - day 90, Search Console: the categories in the first positions, and
//!   whether the impressions rise;
//! - day 120, the margin left once goods, costs and ads are paid, every
//!   channel together.
//!
//! `CheckpointReached` owes the owners a mail, with the numbers; the
//! mailroom sends it once ([`timada_core::Sending`], `Notice`).
//!
//! A country opened beside the first has checkpoints of its own, on days
//! 21, 45 and 90 of that country's own Shopping campaign, read on the
//! same pass and judged on the country's thresholds: the ones it said for
//! itself, and the shop's where it said none (#1219), since a country
//! opened with a smaller budget is not the home country
//! (`CountryCheckpointReached`, on the country's stream):
//! - day 21, what Google Ads says the country's campaign brought;
//! - day 45, what the orders delivered there that came from an ad sold
//!   for what the country's campaigns cost, against what the sales there
//!   have to bring to break even;
//! - day 90, Search Console over the pages of the language the country is
//!   shown in.
//!
//! Day 120, the margin of every channel together, is the shop's alone.
//!
//! A country may be paid in its own currency while the ads are paid in
//! the account's: those sales are counted in the account's, each at the
//! euro reference rate of its day ([`crate::sales_report::convert`]), as
//! the sales page counts them. Left out, a country sold in pounds would
//! read as having sold nothing for what its ads cost. When a rate is
//! missing the reading gives no return and says that sales were left out.

use std::collections::HashMap;
use std::sync::Arc;

use evento::{
    metadata::{Event, RawEvent},
    subscription::{Context, SubscriptionBuilder},
};
use timada_google::aggregator::AdsChecked;
use timada_google::{
    ACCESS_SEARCH_CONSOLE, AdsAccount, CAMPAIGN_SHOPPING, CampaignState, Within, ads_totals,
    ads_within_campaign, day_before, last_search_day, return_of, search_totals, top_pages,
};
use timada_launch::aggregator::{CheckpointReached, CountryCheckpointReached, Notice};
use timada_launch::{
    LAUNCH_ACTOR, LaunchState, NOTICE_WINDOW_SECS, Reading, Thresholds, checkpoint_at,
    checkpoint_due, country_checkpoint_due, notice_id_in, notice_projection,
};
use timada_orders::Period;
use topcoat::context::Cx;

use crate::app::t::slug::sales::period_of_days;
use crate::app::t::slug::search_console::landing::{Landing, Landings, language_of};
use crate::campaigns::{held, held_all, held_first, home_country, reach};
use crate::cluster::Executor;
use crate::code_mails::claimant;
use crate::db::Db;
use crate::ecb::EuroRates;
use crate::mail::send_checkpoint_notice;
use crate::mail_fault::{Attempt, attempt};
use crate::mailroom::{Change, Kind, Mailroom, Outcome, OwedMail};
use crate::message_notifications::mailboxes;
use crate::order_mails::change_of;
use crate::sales_report::convert::{Converter, foreign_sales};
use crate::sales_report::countries::{campaign_countries, country_name, country_report};
use crate::sales_report::{Paid, ad_report};

/// The cursor identity of the subscription that reads the checkpoints.
pub const SUBSCRIPTION: &str = "timada-dashboard/checkpoints";
/// The cursor identity of the subscription that owes their notices.
pub const NOTICES_SUBSCRIPTION: &str = "timada-dashboard/checkpoint-notices";

/// How many days day 45 and day 120 look back over, and day 90 in weeks of
/// seven.
const D45_DAYS: u32 = 21;
const D90_DAYS: u32 = 28;
const D120_DAYS: u32 = 30;

/// How many of a site's pages day 90 looks at.
const D90_PAGES: i64 = 500;

/// The launches of one shop.
pub type Launches = timada_launch::Command<Executor>;

/// A checkpoint's name for a person.
pub fn checkpoint_label(checkpoint: u32) -> String {
    match checkpoint {
        120 => "Day 120 to 180".to_owned(),
        day => format!("Day {day}"),
    }
}

/// What a checkpoint of a country opened beside the first reads, for a
/// person.
pub fn country_checkpoint_reads(checkpoint: u32) -> &'static str {
    match checkpoint {
        21 => "The return on ad spend of the country's campaign, as Google Ads counts it.",
        45 => "The return on ad spend from the orders delivered there, against their break-even.",
        _ => {
            "Search Console, over the pages of the country's language: the categories in the first positions, and the impressions."
        }
    }
}

/// What the mailroom's table names a checkpoint's notice by: the day for
/// the shop's own (`21`), the country before it for a country's (`DE:21`).
pub fn notice_key(country: &str, checkpoint: u32) -> String {
    if country.is_empty() {
        checkpoint.to_string()
    } else {
        format!("{country}:{checkpoint}")
    }
}

/// The country (empty for the shop's own) and the day a notice's key
/// names.
pub fn notice_of(key: &str) -> Option<(&str, u32)> {
    let (country, day) = key.split_once(':').unwrap_or(("", key));
    Some((country, day.parse().ok()?))
}

/// What a checkpoint reads, for a person.
pub fn checkpoint_reads(checkpoint: u32) -> &'static str {
    match checkpoint {
        21 => "The return on ad spend of the first campaign, as Google Ads counts it.",
        45 => "The return on ad spend from the shop's own orders, against its break-even.",
        90 => "Search Console: the categories in the first positions, and the impressions.",
        _ => "The margin once goods, costs and ads are paid, every channel together.",
    }
}

/// An advice or a decision, for a person.
pub fn advice_label(advice: &str) -> &'static str {
    match advice {
        timada_launch::GO_ON => "Go on",
        timada_launch::FIX => "Fix",
        timada_launch::STOP => "Stop or change niche",
        _ => "Not said",
    }
}

/// The day (`2026-11-20`) `days` after the moment `at`.
fn day_after(at: u64, days: u32) -> String {
    timada_core::civil::format_date(at + u64::from(days) * 86_400)
}

/// From `first` to `last` as the account's clocks count them.
fn period_of(account: &AdsAccount, first: &str, last: &str) -> Option<Period> {
    let zone = jiff::tz::TimeZone::get(&account.time_zone).unwrap_or(jiff::tz::TimeZone::UTC);
    let from = first.parse::<jiff::civil::Date>().ok()?;
    let to = last.parse::<jiff::civil::Date>().ok()?;
    Some(period_of_days(&zone, from, to))
}

/// What is left of a shop's sales once its ads are paid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AfterAds {
    /// The amount in hundredths, and what it is of the revenue in
    /// hundredths of a percent. `None` while nothing was sold, not every
    /// sale says what it left, or sales were left out.
    pub left: Option<(i64, i64)>,
    /// The currencies sales were left out in: no rate says what they were
    /// worth in the account's on their day.
    pub left_out: Vec<String>,
}

/// What is left of the shop's sales from `first` to `last` once goods,
/// costs and Google Ads are paid, in the account's currency: the sales
/// paid in another are counted in it, each at the rate of its day.
pub async fn after_ads(
    db: &Db,
    rates: &dyn EuroRates,
    tenant_id: &str,
    account: &AdsAccount,
    (first, last): (&str, &str),
) -> anyhow::Result<AfterAds> {
    let Some(period) = period_of(account, first, last) else {
        return Ok(AfterAds::default());
    };
    let totals = timada_orders::sales_totals(db, tenant_id, period).await?;
    let own = totals
        .iter()
        .find(|total| total.currency == account.currency);
    let (mut orders, mut costed, mut profit, mut net) = own.map_or((0, 0, 0, 0), |total| {
        (
            total.orders,
            total.costed_orders,
            total.profit_cents,
            total.net_cents(),
        )
    });
    let mut converter = Converter::new(rates, &account.currency);
    for sale in foreign_sales(db, &mut converter, tenant_id, period).await? {
        orders += sale.orders;
        costed += sale.costed_orders;
        profit += sale.profit_cents;
        net += sale.revenue_cents - sale.refunded_cents;
    }
    let left_out = converter.left_out();
    if !left_out.is_empty() || orders == 0 || costed != orders || net <= 0 {
        return Ok(AfterAds {
            left: None,
            left_out,
        });
    }
    let spend = ads_totals(db, tenant_id, &account.customer_id, first, last)
        .await?
        .figures()
        .cost_cents();
    let left = profit - spend;
    Ok(AfterAds {
        left: Some((left, (left as i128 * 10_000 / net as i128) as i64)),
        left_out,
    })
}

/// Reads what the checkpoint of day `checkpoint` reads, for a campaign
/// that went live at `started`: the shop's first, or with `country` the
/// one of a country opened beside the first.
async fn read(
    store: &Executor,
    (db, rates): (&Db, &dyn EuroRates),
    (tenant_id, country): (&str, Option<&str>),
    checkpoint: u32,
    (campaign, account, started): (&CampaignState, &AdsAccount, u64),
    thresholds: &Thresholds,
) -> anyhow::Result<Reading> {
    let customer_id = account.customer_id.as_str();
    // The last whole day before the checkpoint's own.
    let last = day_after(started, checkpoint - 1);
    Ok(match checkpoint {
        21 => {
            let first = day_after(started, 0);
            let devices = ads_within_campaign(
                db,
                Within::Devices,
                tenant_id,
                (customer_id, &campaign.campaign_id),
                (&first, &last),
                10,
            )
            .await?;
            let sum = |of: fn(&timada_google::AdsLine) -> i64| -> u64 {
                devices.iter().map(of).sum::<i64>().max(0) as u64
            };
            Reading::Day21 {
                return_hundredths: return_of(
                    sum(|line| line.value_micros),
                    sum(|line| line.cost_micros),
                ),
                clicks: sum(|line| line.clicks),
            }
        }
        45 if country.is_some() => {
            let country = country.unwrap_or_default();
            let first = day_before(&last, D45_DAYS - 1);
            // The orders delivered there, against what the country's own
            // campaigns cost.
            let row = match period_of(account, &first, &last) {
                Some(period) => {
                    let campaigns = campaign_countries(store, tenant_id).await?;
                    country_report(
                        db,
                        Some(rates),
                        &campaigns,
                        tenant_id,
                        period,
                        (&first, &last),
                    )
                    .await?
                    .rows
                    .into_iter()
                    .find(|row| row.country.as_deref() == Some(country))
                }
                None => None,
            };
            let tuning_id = timada_google::tuning_id_of(campaign);
            let tuned = timada_google::Command(store.clone())
                .load_tuning(&tuning_id)
                .await?
                .and_then(|tuning| tuning.last_round)
                .is_some_and(|round| round.error.is_none() && round.at >= started);
            // Orders delivered there that no rate counts: what is left
            // would read as a return too low.
            let left_out = row.as_ref().is_some_and(|row| row.left_out);
            let row = row.filter(|_| !left_out);
            Reading::Day45 {
                left_out,
                return_hundredths: row.as_ref().and_then(|row| row.return_hundredths()),
                // What the sales there have to bring for 1 left, once
                // every one of them says what it left.
                break_even: row
                    .as_ref()
                    .filter(|row| {
                        row.orders > 0 && row.costed_orders == row.orders && row.profit_cents > 0
                    })
                    .map(|row| {
                        ((row.revenue_cents - row.refunded_cents) as i128 * 100
                            / row.profit_cents as i128) as i64
                    }),
                tuned,
            }
        }
        45 => {
            let first = day_before(&last, D45_DAYS - 1);
            let report = match period_of(account, &first, &last) {
                // Every sale in the account's currency, as `after_ads`
                // counts them.
                Some(period) => {
                    Some(ad_report(db, Some(rates), tenant_id, period, &first, &last).await?)
                }
                None => None,
            };
            let left_out = report
                .as_ref()
                .is_some_and(|report| !report.left_out.is_empty());
            let report = report.filter(|_| !left_out);
            let ads = report
                .as_ref()
                .and_then(|report| report.channel(Paid::GoogleAds));
            // What the products those orders bought have to bring for 1
            // left: from the lines that say what they left.
            let (costed, profit) = report.iter().flat_map(|report| &report.products).fold(
                (0i64, 0i64),
                |(costed, profit), row| {
                    (costed + row.costed_sales_cents, profit + row.profit_cents)
                },
            );
            // The rounds of the campaign the checkpoints count from.
            let tuning_id = timada_google::tuning_id_of(campaign);
            let tuned = timada_google::Command(store.clone())
                .load_tuning(&tuning_id)
                .await?
                .and_then(|tuning| tuning.last_round)
                .is_some_and(|round| round.error.is_none() && round.at >= started);
            Reading::Day45 {
                left_out,
                return_hundredths: ads.and_then(|ads| ads.return_hundredths()),
                break_even: (costed > 0 && profit > 0)
                    .then(|| (costed as i128 * 100 / profit as i128) as i64),
                tuned,
            }
        }
        90 => {
            let site = timada_google::Command(store.clone())
                .load_connection(tenant_id)
                .await?
                .filter(|connection| connection.covers(ACCESS_SEARCH_CONSOLE))
                .and_then(|connection| connection.site);
            let held = match &site {
                Some(site) => last_search_day(db, tenant_id, site).await?,
                None => None,
            };
            let (Some(site), Some(last)) = (site, held) else {
                return Ok(Reading::Day90 {
                    read: false,
                    placed: 0,
                    impressions: 0,
                    impressions_before: 0,
                });
            };
            day_90(store, db, (tenant_id, country), (&site, &last), thresholds).await?
        }
        _ => {
            let first = day_before(&last, D120_DAYS - 1);
            let now = after_ads(db, rates, tenant_id, account, (&first, &last)).await?;
            let before = after_ads(
                db,
                rates,
                tenant_id,
                account,
                (&day_before(&first, D120_DAYS), &day_before(&first, 1)),
            )
            .await?;
            Reading::Day120 {
                margin_bps: now.left.map(|(_, bps)| bps),
                margin_before_bps: before.left.map(|(_, bps)| bps),
                left_out: !now.left_out.is_empty(),
            }
        }
    })
}

/// What the addresses of the pages of `country` start with in a shop read
/// in `languages`, as its feed and its ads lead to them
/// (`crate::feed::in_market`): the country's own wording when it has one
/// (`en-gb` for the United Kingdom, `fr-be` for Belgium in a French
/// shop), else the language it is shown in; empty for the main language's
/// pages, which have no prefix, and for a country that reads no language
/// of the shop.
pub(crate) fn pages_of(country: &str, languages: &timada_pages::ShopLanguages) -> String {
    let Some(language) = crate::launch_path::country::shown_in(
        country,
        &languages.main,
        &languages.spoken_for(country),
    ) else {
        return String::new();
    };
    let theirs = format!("{language}-{}", country.to_ascii_lowercase());
    if languages.countries.contains(&theirs) {
        theirs
    } else if language == languages.main {
        String::new()
    } else {
        language
    }
}

/// Day 90 of the shop `tenant_id`, or of `country` in it, over the four
/// weeks of `site` that end on `last` and the four before those.
///
/// The addresses are told apart as the Search Console page tells them
/// (`ShopLanguages::addressed`): by the other languages and by each
/// country's own wording. A country is read over its own pages
/// ([`pages_of`]): Search Console's pages do not say where they were
/// searched from. The shop's own day reads every page, each category by
/// what its pages did together whatever they are worded in.
pub(crate) async fn day_90(
    store: &Executor,
    db: &Db,
    (tenant_id, country): (&str, Option<&str>),
    (site, last): (&str, &str),
    thresholds: &Thresholds,
) -> anyhow::Result<Reading> {
    let first = day_before(last, D90_DAYS - 1);
    let languages = timada_pages::Command::new(store.clone(), tenant_id)
        .languages()
        .await?;
    let others = languages
        .as_ref()
        .map(timada_pages::ShopLanguages::addressed)
        .unwrap_or_default();
    let only: Option<String> = match (country, &languages) {
        (Some(country), Some(languages)) => Some(pages_of(country, languages)),
        (Some(_), None) => Some(String::new()),
        (None, _) => None,
    };
    let pages = top_pages(db, tenant_id, site, &first, last, D90_PAGES).await?;
    let (now, before) = match &only {
        None => (
            search_totals(db, tenant_id, site, &first, last)
                .await?
                .impressions,
            search_totals(
                db,
                tenant_id,
                site,
                &day_before(&first, D90_DAYS),
                &day_before(&first, 1),
            )
            .await?
            .impressions,
        ),
        Some(only) => {
            let of = |pages: &[timada_google::SearchLine]| -> i64 {
                pages
                    .iter()
                    .filter(|page| language_of(&page.key, &others) == only)
                    .map(|page| page.impressions)
                    .sum()
            };
            let earlier = top_pages(
                db,
                tenant_id,
                site,
                &day_before(&first, D90_DAYS),
                &day_before(&first, 1),
                D90_PAGES,
            )
            .await?;
            (of(&pages), of(&earlier))
        }
    };
    let mut landings = Landings::new(db, tenant_id, &others);
    // Each category by what its pages did together, whatever they are
    // worded in (a country's: at its own addresses alone).
    let mut by_category: HashMap<String, (i64, i64)> = HashMap::new();
    for page in pages {
        if only
            .as_ref()
            .is_some_and(|only| language_of(&page.key, &others) != only)
        {
            continue;
        }
        if let Landing::Category { id, .. } = landings.of(&page.key).await? {
            let sum = by_category.entry(id).or_default();
            sum.0 += page.impressions;
            sum.1 += page.weighted_position_milli;
        }
    }
    let limit = thresholds.d90_position as i64 * 1_000 + 500;
    let placed = by_category
        .values()
        .filter(|(impressions, weighted)| *impressions > 0 && weighted / impressions < limit)
        .count();
    Ok(Reading::Day90 {
        read: true,
        placed: placed as u64,
        impressions: now.max(0) as u64,
        impressions_before: before.max(0) as u64,
    })
}

/// Reads and records the shop's checkpoint whose day came at `now`, when
/// it has one that was not read yet. Which one was recorded.
pub(crate) async fn read_due(
    store: &Executor,
    (db, rates): (&Db, &dyn EuroRates),
    tenant_id: &str,
    now: u64,
) -> anyhow::Result<Option<u32>> {
    let Some(campaign) = held_first(store, tenant_id, CAMPAIGN_SHOPPING).await? else {
        return Ok(None);
    };
    let Some(started) = campaign.live_at else {
        return Ok(None);
    };
    let launches = Launches::new(store.clone(), tenant_id);
    let launch: Option<LaunchState> = launches.load_launch().await?;
    let Some(checkpoint) = checkpoint_due(launch.as_ref(), started, now) else {
        return Ok(None);
    };
    let Some((_, account)) = reach(store, tenant_id, &campaign.customer_id).await? else {
        return Ok(None);
    };
    let thresholds = launch
        .as_ref()
        .map(LaunchState::thresholds)
        .unwrap_or_default();
    let reading = read(
        store,
        (db, rates),
        (tenant_id, None),
        checkpoint,
        (&campaign, &account, started),
        &thresholds,
    )
    .await?;
    let recorded = launches
        .record_checkpoint(LAUNCH_ACTOR, started, reading)
        .await?;
    if recorded {
        tracing::info!(tenant = %tenant_id, checkpoint, "a checkpoint was read");
    }
    Ok(recorded.then_some(checkpoint))
}

/// Reads and records, for each country opened beside the first, the
/// checkpoint whose day came at `now` and was not read yet: one a country
/// a pass. Each country with the day it was recorded for.
pub(crate) async fn read_due_abroad(
    store: &Executor,
    (db, rates): (&Db, &dyn EuroRates),
    tenant_id: &str,
    now: u64,
) -> anyhow::Result<Vec<(String, u32)>> {
    let home = home_country(store, tenant_id).await?;
    let launches = Launches::new(store.clone(), tenant_id);
    let mut recorded = Vec::new();
    let first = held_first(store, tenant_id, CAMPAIGN_SHOPPING)
        .await?
        .map(|first| first.id);
    for (country, campaign) in held_all(store, tenant_id).await? {
        // A country's own campaign: the shop's first is read by the
        // shop's own checkpoints, wherever it shows.
        if campaign.kind != CAMPAIGN_SHOPPING
            || country == home
            || campaign.country() != country
            || first.as_deref() == Some(campaign.id.as_str())
        {
            continue;
        }
        let Some(started) = campaign.live_at else {
            continue;
        };
        let launch = launches.load_country_launch(&country).await?;
        let Some(checkpoint) = country_checkpoint_due(launch.as_ref(), started, now) else {
            continue;
        };
        let Some((_, account)) = reach(store, tenant_id, &campaign.customer_id).await? else {
            continue;
        };
        // What day 90 counts as placed is the country's to say too.
        let thresholds = launches.country_thresholds(&country).await?;
        let reading = read(
            store,
            (db, rates),
            (tenant_id, Some(&country)),
            checkpoint,
            (&campaign, &account, started),
            &thresholds,
        )
        .await?;
        if launches
            .record_country_checkpoint(LAUNCH_ACTOR, &country, started, reading)
            .await?
        {
            tracing::info!(tenant = %tenant_id, %country, checkpoint, "a country's checkpoint was read");
            recorded.push((country, checkpoint));
        }
    }
    Ok(recorded)
}

/// The store, the read models and the euro's rates, to read checkpoints
/// with.
#[derive(Clone)]
struct Parts {
    store: Executor,
    db: Db,
    rates: Arc<dyn EuroRates>,
}

/// Reads a shop's checkpoint when the daily read of Google Ads ends for it
/// and the checkpoint's day has come. A saga: it follows the node's own
/// work group; the streams it listens to are the platform's.
pub fn subscription<E: evento::Executor>(
    store: Executor,
    db: Db,
    rates: Arc<dyn EuroRates>,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts { store, db, rates })
        .handler(on_ads_checked())
        .tenant("")
        .retry(5)
}

#[evento::subscription]
async fn on_ads_checked<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<AdsChecked>,
) -> anyhow::Result<()> {
    // Older days are still owed: the numbers are not whole yet.
    if event.data.behind {
        return Ok(());
    }
    let parts: Parts = context.extract();
    let tenant_id = event.data.tenant_id.as_str();
    // One a pass: the next comes with tomorrow's read at the latest.
    let now = crate::auth::now();
    let reads = (&parts.db, parts.rates.as_ref());
    read_due(&parts.store, reads, tenant_id, now).await?;
    read_due_abroad(&parts.store, reads, tenant_id, now).await?;
    Ok(())
}

/// Follows every shop's checkpoints into the mailroom's table, and the
/// notices' own streams back into it. Every node runs it; the node that
/// claims a checkpoint's notice first is the one that mails.
pub fn notices_subscription<E: evento::Executor>(room: Arc<Mailroom>) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(NOTICES_SUBSCRIPTION)
        .data(room)
        .handler(on_checkpoint_reached())
        .handler(on_country_checkpoint_reached())
        .handler(on_notice_event())
        // A saga: it follows the node's own work group (the executor's
        // default routing key).
        .retry(5)
}

/// The page of the shop at `slug` that shows its checkpoints, or those of
/// `country` when one is named.
pub fn checkpoints_link(base_url: &str, slug: &str, country: &str) -> String {
    let page = format!("{}/t/{slug}/checkpoints", base_url.trim_end_matches('/'));
    if country.is_empty() {
        page
    } else {
        format!("{page}?country={country}")
    }
}

#[evento::subscription]
async fn on_checkpoint_reached<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<CheckpointReached>,
) -> anyhow::Result<()> {
    owe(
        context,
        &event.tenant,
        ("", event.data.checkpoint),
        (event.version, event.timestamp),
    )
    .await
}

#[evento::subscription]
async fn on_country_checkpoint_reached<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<CountryCheckpointReached>,
) -> anyhow::Result<()> {
    owe(
        context,
        &event.tenant,
        (&event.data.country, event.data.checkpoint),
        (event.version, event.timestamp),
    )
    .await
}

/// Owes the owners of `tenant` the notice of a checkpoint just read
/// (`country` empty for the shop's own), by the event of `version` written
/// at `at`.
async fn owe<E: evento::Executor>(
    context: &Context<'_, E>,
    tenant: &str,
    (country, checkpoint): (&str, u32),
    (version, at): (u16, u64),
) -> anyhow::Result<()> {
    let room: Arc<Mailroom> = context.extract();
    // The notice is on its way or went out already: the row follows where
    // it stands rather than owing it again.
    let change = match notice_projection()
        .load(notice_id_in(country, checkpoint))
        .tenant(tenant)
        .execute(context.executor)
        .await?
    {
        Some(notice) => change_of(&notice.sending),
        None => None,
    };
    let change = change.unwrap_or(Change::Owed {
        version,
        expires_at: at + NOTICE_WINDOW_SECS,
    });
    room.record(
        Kind::CheckpointNotice,
        tenant,
        &notice_key(country, checkpoint),
        change,
        crate::auth::now(),
    )
    .await
}

/// Follows a notice's own stream into the table: whichever of its events
/// this is, the row is written from where the stream stands now.
#[evento::subscription_all]
async fn on_notice_event<E: evento::Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Notice>,
) -> anyhow::Result<()> {
    let room: Arc<Mailroom> = context.extract();
    let Some(notice) = notice_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let Some(change) = change_of(&notice.sending) else {
        return Ok(());
    };
    room.record(
        Kind::CheckpointNotice,
        &event.tenant,
        &notice_key(&notice.country, notice.checkpoint),
        change,
        crate::auth::now(),
    )
    .await
}

/// Mails the notice of the checkpoint `owed` names at `now` (unix
/// seconds), from the mailroom: finds the owners, claims the notice, mails
/// each of them the numbers and what they say, records how it went.
pub(crate) async fn send(room: &Mailroom, owed: &OwedMail, now: u64) -> anyhow::Result<Outcome> {
    let tenant_id = owed.tenant_id.as_str();
    let Some((country, checkpoint)) = notice_of(&owed.stream_id) else {
        return Ok(Outcome::Dropped);
    };
    let Some(shop) = timada_tenancy::Command(room.store.clone())
        .load_tenant(tenant_id)
        .await?
    else {
        return Ok(Outcome::Dropped);
    };
    let launches = Launches::new(room.store.clone(), tenant_id);
    let launch = if country.is_empty() {
        launches.load_launch().await?
    } else {
        launches.load_country_launch(country).await?
    };
    let reached = launch.and_then(|launch| launch.reached(checkpoint).cloned());
    let Some(reached) = reached else {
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
        tracing::debug!(tenant = %tenant_id, "no owner to tell of a checkpoint");
        return Ok(Outcome::Dropped);
    }
    if !launches
        .claim_notice(
            country,
            checkpoint,
            owed.expires_at.max(0) as u64,
            claimant(room, now),
        )
        .await?
    {
        return Ok(Outcome::Left);
    }
    let cx = Cx::new().with_shared(room.mail.clone());
    let link = checkpoints_link(&room.base_url, &shop.slug, country);
    let label = if country.is_empty() {
        checkpoint_label(checkpoint)
    } else {
        format!(
            "{} in {}",
            checkpoint_label(checkpoint),
            country_name(country)
        )
    };
    // Each owner in turn; the first the server fails stops the round, the
    // retry mails everyone again. Addresses refused for good are skipped.
    let mut told = 0;
    let mut turned_down = None;
    for to in &recipients {
        let mail = send_checkpoint_notice(
            &cx,
            to,
            &shop.name,
            (&label, advice_label(&reached.advice), &reached.why),
            &reached.figures,
            &link,
        );
        match attempt(mail).await {
            Attempt::Sent => told += 1,
            Attempt::Undeliverable(reason) => {
                tracing::warn!(tenant = %tenant_id, %reason, "an owner's address refused the checkpoint notice");
                turned_down.get_or_insert(reason);
            }
            Attempt::NotSent(reason) => {
                tracing::warn!(tenant = %tenant_id, %reason, "checkpoint notice not sent; deferred");
                launches
                    .record_notice_not_sent(country, checkpoint, &room.node, &reason, now)
                    .await?;
                return Ok(Outcome::Deferred);
            }
        }
    }
    match turned_down {
        Some(reason) if told == 0 => {
            launches
                .record_notice_undeliverable(country, checkpoint, &reason)
                .await?;
            Ok(Outcome::Recorded)
        }
        _ => {
            tracing::info!(tenant = %tenant_id, checkpoint, owners = told, "checkpoint notice mailed");
            launches.record_notice_sent(country, checkpoint).await?;
            Ok(Outcome::Sent)
        }
    }
}

/// Where a shop's launch stands at `now`, for its home and its page: the
/// checkpoint ahead with its moment, the last one read, and what the last
/// thirty days left after ads against the target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    /// When the first campaign went live; `None` before.
    pub started_at: Option<u64>,
    /// The checkpoint whose day has not come, and when it does.
    pub ahead: Option<(u32, u64)>,
    /// The last thirty days' profit after ads, in hundredths of the
    /// account's currency, when it is known.
    pub month_cents: Option<i64>,
    pub currency: String,
    /// The currencies sales of those thirty days were left out in, for
    /// want of a rate: the profit is then not told.
    pub left_out: Vec<String>,
}

impl Standing {
    /// How far the last thirty days are toward `target_cents`, in
    /// hundredths; `None` while they are not known. Never under zero.
    pub fn progress_percent(&self, target_cents: u64) -> Option<i64> {
        let month = self.month_cents?;
        (target_cents > 0).then(|| (month.max(0) as i128 * 100 / target_cents as i128) as i64)
    }
}

/// Where the shop's launch stands at `now`.
pub async fn standing(
    store: &Executor,
    (db, rates): (&Db, &dyn EuroRates),
    tenant_id: &str,
    now: u64,
) -> anyhow::Result<Standing> {
    let mut standing = Standing::default();
    let Some(campaign) = held_first(store, tenant_id, CAMPAIGN_SHOPPING).await? else {
        return Ok(standing);
    };
    standing.started_at = campaign.live_at;
    standing.ahead = campaign
        .live_at
        .and_then(|started| timada_launch::checkpoint_ahead(started, now));
    if let Some((_, account)) = reach(store, tenant_id, &campaign.customer_id).await? {
        let last = timada_core::civil::format_date(now.saturating_sub(86_400));
        let first = day_before(&last, D120_DAYS - 1);
        let month = after_ads(db, rates, tenant_id, &account, (&first, &last)).await?;
        standing.month_cents = month.left.map(|(left, _)| left);
        standing.left_out = month.left_out;
        standing.currency = account.currency;
    }
    Ok(standing)
}

/// Where the opening of `country` stands at `now`: when its own campaign
/// went live, and the checkpoint ahead. The thirty days' profit is the
/// shop's alone.
pub async fn standing_in(
    store: &Executor,
    tenant_id: &str,
    country: &str,
    now: u64,
) -> anyhow::Result<Standing> {
    let mut standing = Standing::default();
    // The shop's first campaign has the shop's checkpoints, not a
    // country's.
    let first = held_first(store, tenant_id, CAMPAIGN_SHOPPING)
        .await?
        .map(|first| first.id);
    let campaign = held(store, tenant_id, CAMPAIGN_SHOPPING, country)
        .await?
        .filter(|campaign| {
            campaign.country() == country && first.as_deref() != Some(campaign.id.as_str())
        });
    if let Some(campaign) = campaign {
        standing.started_at = campaign.live_at;
        standing.ahead = campaign
            .live_at
            .and_then(|started| timada_launch::country_checkpoint_ahead(started, now));
    }
    Ok(standing)
}

/// When the checkpoint of day `checkpoint` comes for a campaign live since
/// `started_at`.
pub fn due_at(started_at: u64, checkpoint: u32) -> u64 {
    checkpoint_at(started_at, checkpoint)
}

#[cfg(test)]
mod tests;
