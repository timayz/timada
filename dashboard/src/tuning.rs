//! The tuning rounds of a shop's Shopping campaigns, a country at a
//! time: what reads a campaign's last weeks and prepares proposals, and
//! what makes the changes a member approved. Each country's campaign has
//! its own thresholds, its own schedule and its own rounds
//! ([`timada_google::tuning_id_of`]): a country that starts is judged on
//! its own numbers.
//!
//! What a proposal is about says the country when it has to: an ad group
//! belongs to one campaign, so its number is enough (`group:123`); a
//! device and a search are a country's (`device:mobile@DE`,
//! `chaussures@DE`), and the home country's with none named.
//!
//! A round is asked for on the campaign's stream of thresholds
//! (`RoundRequested`): by a member, or by this saga when the daily read of
//! Google Ads ends and the shop's own schedule says one is due. The round
//! reads what the campaign did from the read model, what the shop sold
//! from its orders, decides with [`timada_google::tune`] and prepares one
//! proposal a change. Google is asked nothing: a bid is the one timada
//! last set.
//!
//! Nothing is changed until a member approves. An approved bid or device
//! adjustment is then checked against what Google Ads holds: one changed
//! there by hand since is left alone, and the proposal says so. A product
//! to keep out of ads is marked in the catalog, and the feed says so: it
//! is never removed from the shop.
//!
//! A country whose campaign shows a feed of its own is judged on what the
//! ads sold in that country, and a product that cost clicks there and that
//! no ad sold there is proposed to be kept out of that country's ads alone
//! (`{product}@DE`, #1218): its feed marks it, the other countries' do
//! not, so a product that sells in France stays in France's ads. The
//! campaign made before each country had its own, and a shop with one
//! feed for every country, have one mark for all: there a product is
//! judged on what it sold everywhere.

use std::collections::BTreeMap;

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_google::aggregator::{AdsChecked, RoundRequested};
use timada_google::{
    AdsLine, CAMPAIGN_BID, CAMPAIGN_COUNTRY, CAMPAIGN_DAILY_BUDGET, CAMPAIGN_FEED_LABEL,
    CAMPAIGN_NAME, CAMPAIGN_PRODUCTS, CAMPAIGN_SHOPPING, CAMPAIGN_START, CAMPAIGN_WINNERS,
    CampaignState, DEVICE_PREFIX, DeviceFigures, EXCLUDED, GOOGLE_ACTOR, GROUP_PREFIX,
    GroupFigures, KEPT_OUT, MAX_ADS_PRODUCT_ROWS, MAX_ADS_TERM_ROWS, MAX_CAMPAIGN_AD_GROUPS,
    PreparedRound, ProductFigures, SHOWN, START_PAUSED, TUNED_ADJUSTMENT, TUNED_ADS, TUNED_BID,
    TUNED_DEVICES, TUNED_SEARCH, TUNING_ACTOR, TermFigures, Within, ad_group_line,
    adjustment_percent, ads_within_campaign, bid_cents, campaign_subject, day_before, last_ads_day,
    shares_a_word, tune,
};
use timada_proposals::aggregator::Change;
use timada_proposals::{
    KIND_ADS_BID, KIND_ADS_CAMPAIGN, KIND_ADS_EXCLUSION, KIND_ADS_NEGATIVE_TERM, ProposalError,
    ProposalState, waiting_about,
};

use crate::campaigns::{
    Made, asked, held, held_all, held_first, home_country, reach, refused, said,
};
use crate::cluster::Executor;
use crate::db::Db;
use crate::google::Google;
use crate::proposals::{Catalog, Draft, Refusal, Subject, prepare};
use crate::sales_report::{Paid, paid_of};
use timada_google::tuning_id_of;

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/ads-tuning";

/// What prepares a round's proposals.
pub const SOURCE: &str = "tuning round";

/// A kind of device's name for a person.
pub fn device_label(device: &str) -> &'static str {
    match device {
        "mobile" => "Phones",
        "tablet" => "Tablets",
        "desktop" => "Computers",
        _ => "Other devices",
    }
}

/// What Google Ads calls a kind of device.
fn device_named(device: &str) -> &'static str {
    match device {
        "mobile" => "MOBILE",
        "tablet" => "TABLET",
        _ => "DESKTOP",
    }
}

/// A field of a tuning proposal, for a person.
pub fn field_label(field: &str) -> Option<&'static str> {
    Some(match field {
        TUNED_BID => "Bid",
        TUNED_ADJUSTMENT => "Adjustment, in %",
        TUNED_ADS => "In ads",
        TUNED_SEARCH => "Search",
        _ => return None,
    })
}

/// `value` as a tuning proposal keeps it in `field`.
pub fn normalized(field: &str, value: &str) -> Result<String, timada_google::GoogleError> {
    use timada_google::GoogleError;
    let value = value.trim();
    match field {
        TUNED_BID => bid_cents(&value.replace(',', "."))
            .map(timada_core::format_amount)
            .ok_or(GoogleError::InvalidCampaignAmount),
        TUNED_ADJUSTMENT => adjustment_percent(value.trim_end_matches('%').trim())
            .map(|percent| match percent {
                0 => String::new(),
                percent => percent.to_string(),
            })
            .ok_or(GoogleError::InvalidAdjustment),
        TUNED_ADS if value == SHOWN || value == KEPT_OUT => Ok(value.to_owned()),
        TUNED_SEARCH if value == SHOWN || value == EXCLUDED => Ok(value.to_owned()),
        _ => Err(GoogleError::InvalidTuned),
    }
}

/// What a proposal is about and the country it names, when it names one
/// Google Ads is told by here: `device:mobile@DE` is `device:mobile` in
/// Germany.
pub fn in_country(subject_id: &str) -> (&str, Option<&str>) {
    match subject_id.rsplit_once('@') {
        Some((about, country))
            if !about.is_empty() && timada_google::geo_target_of(country).is_some() =>
        {
            (about, Some(country))
        }
        _ => (subject_id, None),
    }
}

/// What a proposal about `about` in the campaign `campaign` is filed
/// under: with the campaign's country, but for the campaign made before
/// each country had its own, whose proposals name none.
pub fn subject_in(about: &str, campaign: &CampaignState) -> String {
    match campaign.country() {
        "" => about.to_owned(),
        country => format!("{about}@{country}"),
    }
}

/// The shop's Shopping campaign a tuning proposal about `subject_id` is
/// about, with what it is about there and the country the campaign stands
/// for: the campaign that holds the ad group, or the one of the country
/// named. A subject that names no country is the shop's first campaign's
/// ([`held_first`]), as [`subject_in`] files it: the one made before
/// each country had its own, wherever it shows.
pub async fn campaign_about<'a>(
    store: &Executor,
    tenant_id: &str,
    subject_id: &'a str,
) -> anyhow::Result<Option<(CampaignState, &'a str, String)>> {
    if let Some(ad_group_id) = subject_id.strip_prefix(GROUP_PREFIX) {
        return Ok(held_all(store, tenant_id)
            .await?
            .into_iter()
            .find(|(_, campaign)| {
                campaign.kind == CAMPAIGN_SHOPPING
                    && campaign
                        .ad_groups
                        .iter()
                        .any(|group| group.ad_group_id == ad_group_id)
            })
            .map(|(country, campaign)| (campaign, subject_id, country)));
    }
    let (about, country) = in_country(subject_id);
    let Some(country) = country else {
        let home = home_country(store, tenant_id).await?;
        return Ok(held_first(store, tenant_id, CAMPAIGN_SHOPPING)
            .await?
            .map(|campaign| {
                let country = campaign.stands_for(&home).to_owned();
                (campaign, about, country)
            }));
    };
    Ok(held(store, tenant_id, CAMPAIGN_SHOPPING, country)
        .await?
        .map(|campaign| (campaign, about, country.to_owned())))
}

/// What a tuning proposal of `kind` is about, as the shop holds it now;
/// `None` when it is not there.
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
) -> anyhow::Result<Option<Subject>> {
    let one = |name: String, field: &str, value: String| {
        Some(Subject {
            name,
            values: BTreeMap::from([(field.to_owned(), value)]),
            currency: None,
        })
    };
    if kind == KIND_ADS_EXCLUSION {
        // In one country's ads (`{product}@DE`), or in every country's.
        let (product_id, country) = in_country(subject_id);
        let catalog = Catalog::new(store.clone(), tenant_id);
        let Some(product) = catalog.load_product(product_id).await? else {
            return Ok(None);
        };
        let Some(country) = country else {
            let held = if product.out_of_ads { KEPT_OUT } else { SHOWN };
            return Ok(one(product.name, TUNED_ADS, held.to_owned()));
        };
        // Kept out of every country's is kept out of this one's.
        let out = product.out_of_ads
            || catalog
                .load_ads_countries(product_id)
                .await?
                .iter()
                .any(|held| held == country);
        let held = if out { KEPT_OUT } else { SHOWN };
        return Ok(one(
            format!("{} · {country}", product.name),
            TUNED_ADS,
            held.to_owned(),
        ));
    }
    let Some((campaign, about, country)) = campaign_about(store, tenant_id, subject_id).await?
    else {
        return Ok(None);
    };
    // Named with its country: two countries have an ad group a category
    // each, and the same devices.
    let named = |name: &str| format!("{name} · {country}");
    Ok(match kind {
        KIND_ADS_BID => {
            if let Some(ad_group_id) = about.strip_prefix(GROUP_PREFIX) {
                campaign
                    .ad_groups
                    .iter()
                    .find(|group| group.ad_group_id == ad_group_id)
                    .and_then(|group| {
                        one(
                            named(&group.name),
                            TUNED_BID,
                            campaign.bid_of(ad_group_id).to_owned(),
                        )
                    })
            } else {
                about
                    .strip_prefix(DEVICE_PREFIX)
                    .filter(|device| TUNED_DEVICES.contains(device))
                    .and_then(|device| {
                        one(
                            named(device_label(device)),
                            TUNED_ADJUSTMENT,
                            campaign.adjustment_of(device).to_owned(),
                        )
                    })
            }
        }
        KIND_ADS_NEGATIVE_TERM if !about.trim().is_empty() => {
            let held = if campaign.excludes(about) {
                EXCLUDED
            } else {
                SHOWN
            };
            one(named(about), TUNED_SEARCH, held.to_owned())
        }
        _ => None,
    })
}

/// A whole amount of hundredths as millionths.
fn micros(cents: u64) -> u64 {
    cents * 10_000
}

/// Makes the change the approved tuning `proposal` describes, as the
/// member who approved, and records it. `change` is the one field its
/// subject does not hold yet. `Err` only when the store failed.
pub async fn apply(
    store: &Executor,
    google: &Google,
    tenant_id: &str,
    proposal: &ProposalState,
    change: &Change,
) -> anyhow::Result<Made> {
    let actor = proposal.answered_by.as_str();
    let subject_id = proposal.subject_id.as_str();
    if proposal.kind == KIND_ADS_EXCLUSION {
        let catalog = Catalog::new(store.clone(), tenant_id);
        let in_ads = change.after == SHOWN;
        let done = match in_country(subject_id) {
            (product_id, Some(country)) => {
                // The mark about every country stands over a country's.
                let everywhere = catalog
                    .load_product(product_id)
                    .await?
                    .is_some_and(|product| product.out_of_ads);
                if in_ads && everywhere {
                    return refused(
                        "The product is kept out of every country's ads: let it back in on its own page first.",
                    );
                }
                catalog
                    .set_product_in_ads_in(actor, product_id, country, in_ads)
                    .await
            }
            (product_id, None) => catalog.set_product_in_ads(actor, product_id, in_ads).await,
        };
        return match done {
            Ok(()) => Ok(Made::Done),
            Err(err) if err.is_store_fault() => Err(err.into()),
            Err(err) => refused(format!("The shop refused it: {err}.")),
        };
    }
    let Some((campaign, subject_id, _)) = campaign_about(store, tenant_id, subject_id).await?
    else {
        return refused("The shop has no campaign to change.");
    };
    let Some((connection, account)) = reach(store, tenant_id, &campaign.customer_id).await? else {
        return refused("The shop is no longer connected to the campaign's Google Ads account.");
    };
    let connections = timada_google::Command(store.clone());
    let campaign_id = campaign.campaign_id.as_str();
    let recorded = match (proposal.kind.as_str(), change.field.as_str()) {
        (KIND_ADS_BID, TUNED_BID) => {
            let ad_group_id = subject_id.strip_prefix(GROUP_PREFIX).unwrap_or_default();
            let (Some(before), Some(after)) = (bid_cents(&change.before), bid_cents(&change.after))
            else {
                return refused("A bid is an amount above zero.");
            };
            let units = asked(google, store, &connection, |access| {
                let account = &account;
                async move { google.ads_group_bids(&access, account, ad_group_id).await }
            })
            .await;
            let units = match units {
                Ok(units) => units,
                Err(fault) => return refused(said(&fault)),
            };
            // Someone changed it at Google Ads since the round read it:
            // their change stands.
            let other = units
                .iter()
                .map(|(_, bid)| *bid)
                .find(|bid| *bid != micros(before) && *bid != micros(after));
            match other {
                Some(bid) => {
                    return refused(format!(
                        "It was changed at Google Ads since: a click is paid {} there. Nothing was changed.",
                        timada_core::format_amount(bid / 10_000)
                    ));
                }
                None if units.is_empty() => {
                    return refused(
                        "The ad group has no product group that bids any more: it was changed at Google Ads.",
                    );
                }
                None => {}
            }
            if units.iter().any(|(_, bid)| *bid != micros(after)) {
                let names: Vec<String> = units.into_iter().map(|(name, _)| name).collect();
                let set = asked(google, store, &connection, |access| {
                    let (account, names) = (&account, &names);
                    async move {
                        google
                            .ads_set_group_bid(&access, account, ad_group_id, names, micros(after))
                            .await
                    }
                })
                .await;
                if let Err(fault) = set {
                    return refused(said(&fault));
                }
            }
            connections
                .record_bid(
                    actor,
                    &campaign.id,
                    ad_group_id,
                    &change.after,
                    &proposal.id,
                )
                .await
        }
        (KIND_ADS_BID, TUNED_ADJUSTMENT) => {
            let device = subject_id.strip_prefix(DEVICE_PREFIX).unwrap_or_default();
            let (Some(before), Some(after)) = (
                adjustment_percent(&change.before),
                adjustment_percent(&change.after),
            ) else {
                return refused("An adjustment is a whole percentage.");
            };
            let read = asked(google, store, &connection, |access| {
                let account = &account;
                async move {
                    google
                        .ads_device_adjustments(&access, account, campaign_id)
                        .await
                }
            })
            .await;
            let read = match read {
                Ok(read) => read,
                Err(fault) => return refused(said(&fault)),
            };
            let there = read.iter().find(|(named, ..)| named == device);
            let now = there.map_or(0, |(.., percent)| *percent);
            if now != before && now != after {
                return refused(format!(
                    "It was changed at Google Ads since: the adjustment is {now} % there. Nothing was changed."
                ));
            }
            if now != after {
                let criterion = there.map(|(_, name, _)| name.clone());
                let set = asked(google, store, &connection, |access| {
                    let (account, criterion) = (&account, criterion.as_deref());
                    async move {
                        google
                            .ads_set_device_adjustment(
                                &access,
                                account,
                                campaign_id,
                                (device_named(device), criterion),
                                after,
                            )
                            .await
                    }
                })
                .await;
                if let Err(fault) = set {
                    return refused(said(&fault));
                }
            }
            connections
                .record_adjustment(actor, &campaign.id, device, &change.after, &proposal.id)
                .await
        }
        (KIND_ADS_NEGATIVE_TERM, TUNED_SEARCH) => {
            if change.after != EXCLUDED {
                return refused("A search is brought back at Google Ads, not from here.");
            }
            let set = asked(google, store, &connection, |access| {
                let account = &account;
                async move {
                    google
                        .ads_exclude_term(&access, account, campaign_id, subject_id)
                        .await
                }
            })
            .await;
            if let Err(fault) = set {
                return refused(said(&fault));
            }
            connections
                .record_excluded_term(actor, &campaign.id, subject_id, &proposal.id)
                .await
        }
        _ => return refused("Nothing applies this change."),
    };
    match recorded {
        Ok(_) => {
            tracing::info!(tenant = %tenant_id, kind = %proposal.kind, subject = %subject_id, "a tuning change was made at Google Ads");
            Ok(Made::Done)
        }
        Err(err) if err.is_store_fault() => Err(err.into()),
        Err(err) => refused(format!("The change could not be recorded: {err}.")),
    }
}

/// The country a tuning page or a tool is on (with none asked, the one
/// the shop's first campaign stands for, its home country before it has
/// one), the shop's Shopping campaign there when it has one, and the
/// stream its tuning is kept on: the campaign's, or, before the country
/// has a campaign, the one its campaign will have.
pub async fn tuned_in(
    store: &Executor,
    tenant_id: &str,
    country: Option<&str>,
) -> anyhow::Result<(String, Option<CampaignState>, String)> {
    let country = match country
        .map(|country| country.trim().to_ascii_uppercase())
        .filter(|country| timada_google::geo_target_of(country).is_some())
    {
        Some(country) => country,
        None => {
            let home = home_country(store, tenant_id).await?;
            match held_first(store, tenant_id, CAMPAIGN_SHOPPING).await? {
                Some(first) => first.stands_for(&home).to_owned(),
                None => home,
            }
        }
    };
    let campaign = held(store, tenant_id, CAMPAIGN_SHOPPING, &country).await?;
    let id = match &campaign {
        Some(campaign) => tuning_id_of(campaign),
        None => timada_google::country_tuning_id(tenant_id, &country),
    };
    Ok((country, campaign, id))
}

/// Whether a member may ask for a round now, and why not: the first
/// campaign runs and has had its first weeks.
pub fn may_tune(
    campaign: Option<&CampaignState>,
    now: u64,
) -> Result<(), timada_google::GoogleError> {
    use timada_google::GoogleError;
    let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
    match campaign.settles_at() {
        Some(settled) if now >= settled => Ok(()),
        _ => Err(GoogleError::CampaignSettling),
    }
}

/// The store, the read models and the euro's rates, to prepare rounds
/// with.
#[derive(Clone)]
struct Parts {
    store: Executor,
    db: Db,
    rates: std::sync::Arc<dyn crate::ecb::EuroRates>,
}

/// Prepares the rounds asked for, and asks for the ones due by a shop's
/// own schedule once Google Ads was read. A saga: it follows the node's
/// own work group; the streams are the platform's.
pub fn subscription<E: evento::Executor>(
    store: Executor,
    db: Db,
    rates: std::sync::Arc<dyn crate::ecb::EuroRates>,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts { store, db, rates })
        .handler(on_round_requested())
        .handler(on_ads_checked())
        .tenant("")
        .retry(5)
}

#[evento::subscription]
async fn on_round_requested<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<RoundRequested>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    prepare_round(
        &parts.store,
        (&parts.db, parts.rates.as_ref()),
        &event.data.tenant_id,
        &event.aggregate_id,
        crate::auth::now(),
    )
    .await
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
    ask_when_due(&parts.store, &event.data.tenant_id, crate::auth::now()).await
}

/// Asks for a round for each of the shop's Shopping campaigns whose own
/// schedule says one is due at `now` and which may be tuned.
pub(crate) async fn ask_when_due(
    store: &Executor,
    tenant_id: &str,
    now: u64,
) -> anyhow::Result<()> {
    let connections = timada_google::Command(store.clone());
    for (country, campaign) in held_all(store, tenant_id).await? {
        if campaign.kind != CAMPAIGN_SHOPPING {
            continue;
        }
        let id = tuning_id_of(&campaign);
        let Some(tuning) = connections.load_tuning(&id).await? else {
            continue;
        };
        if !tuning.round_due(now) || may_tune(Some(&campaign), now).is_err() {
            continue;
        }
        if connections
            .request_round(TUNING_ACTOR, &id, tenant_id)
            .await?
        {
            tracing::info!(tenant = %tenant_id, %country, "a tuning round is due: asked for");
        }
    }
    Ok(())
}

/// How many units of a category a country must have sold, that know what
/// they left, for its own break-even to be told: fewer are one product's
/// price, not the category's.
const CATEGORY_SALES_TO_TELL: i64 = 3;

/// The break-evens a country's own sales tell over a round's days (#1101):
/// what has to be sold there for 1 left before ads, by product and by
/// category, from the orders delivered there, whatever brought them, at
/// the prices and with the costs of a sale there. A round holds a
/// country's campaign to these, and to the shop's own, over every country,
/// for what sold too little there to tell.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CountryEvens {
    products: BTreeMap<String, i64>,
    categories: BTreeMap<String, i64>,
    /// How many of each product the orders that came from an ad of Google
    /// Ads bought there, whatever they were paid in and whether or not
    /// they know what they left: what tells a product no ad sold there
    /// from one that did (#1218). Unlike the break-evens, the orders no ad
    /// brought are not counted, as they are not in the shop's own count:
    /// they say nothing of what the clicks are worth.
    sold: BTreeMap<String, i64>,
}

impl CountryEvens {
    /// Read from what `country` (two letters, upper case) was delivered
    /// over `period`. A product is told from its first sale that knows
    /// what it left: one sale says its price and its costs there. A
    /// category needs [`CATEGORY_SALES_TO_TELL`] of them. Sales in two
    /// currencies are not added up: the one that sold the most tells.
    pub(crate) async fn read(
        db: &Db,
        tenant_id: &str,
        period: timada_orders::Period,
        country: &str,
    ) -> anyhow::Result<Self> {
        // (units, sales, profit) of the currency that sold the most.
        fn most(sums: &mut BTreeMap<String, (i64, i64, i64)>, key: &str, row: (i64, i64, i64)) {
            let held = sums.entry(key.to_owned()).or_default();
            if row.0 > held.0 {
                *held = row;
            }
        }
        // A product's rows are a channel each: added up by currency first.
        let mut by_currency: BTreeMap<(String, String), (i64, i64, i64)> = BTreeMap::new();
        let mut sold: BTreeMap<String, i64> = BTreeMap::new();
        for row in timada_orders::sales_by_product_in(db, tenant_id, period, country).await? {
            if paid_of(row.source.as_deref()) == Paid::GoogleAds {
                *sold.entry(row.product_id.clone()).or_default() += row.quantity;
            }
            let sum = by_currency
                .entry((row.product_id, row.currency))
                .or_default();
            sum.0 += row.costed_quantity;
            sum.1 += row.costed_sales_cents;
            sum.2 += row.profit_cents;
        }
        let mut products = BTreeMap::new();
        for ((product_id, _), sum) in by_currency {
            most(&mut products, &product_id, sum);
        }
        let mut categories = BTreeMap::new();
        for row in timada_orders::sales_by_category_in(db, tenant_id, period, country).await? {
            let Some(category_id) = row.category_id else {
                continue;
            };
            most(
                &mut categories,
                &category_id,
                (
                    row.costed_quantity,
                    row.costed_sales_cents,
                    row.profit_cents,
                ),
            );
        }
        let told = |sums: BTreeMap<String, (i64, i64, i64)>, enough: i64| {
            sums.into_iter()
                .filter(|(_, (units, _, _))| *units >= enough)
                .filter_map(|(key, (_, sales, profit))| {
                    Some((key, crate::sales_report::break_even_of(sales, profit)?))
                })
                .collect()
        };
        Ok(Self {
            products: told(products, 1),
            categories: told(categories, CATEGORY_SALES_TO_TELL),
            sold,
        })
    }
}

/// A count read from the read model, never below zero.
fn count(n: i64) -> u64 {
    n.max(0) as u64
}

/// Prepares the round asked for on the tuning stream `id`, if none
/// prepared it yet: reads the last weeks of the campaign the stream tunes,
/// decides, prepares a proposal a change and records what was done.
pub(crate) async fn prepare_round(
    store: &Executor,
    (db, rates): (&Db, &dyn crate::ecb::EuroRates),
    tenant_id: &str,
    id: &str,
    now: u64,
) -> anyhow::Result<()> {
    let connections = timada_google::Command(store.clone());
    let Some(tuning) = connections.load_tuning(id).await? else {
        return Ok(());
    };
    // Another node prepared it.
    if !tuning.round_requested {
        return Ok(());
    }
    let fail = async |reason: &str| -> anyhow::Result<()> {
        tracing::info!(tenant = %tenant_id, %reason, "a tuning round was not prepared");
        connections
            .record_round_failure(GOOGLE_ACTOR, id, tenant_id, reason)
            .await?;
        Ok(())
    };
    // The campaign this stream tunes: a country's, among the shop's.
    let all = held_all(store, tenant_id).await?;
    let countries = all
        .iter()
        .filter(|(_, campaign)| campaign.kind == CAMPAIGN_SHOPPING)
        .count();
    let Some((country, campaign)) = all
        .into_iter()
        .find(|(_, campaign)| campaign.kind == CAMPAIGN_SHOPPING && tuning_id_of(campaign) == id)
    else {
        return fail("The shop has no Shopping campaign to tune there.").await;
    };
    let Some((_, account)) = reach(store, tenant_id, &campaign.customer_id).await? else {
        return fail("The shop is no longer connected to the campaign's Google Ads account.").await;
    };
    let customer_id = account.customer_id.as_str();
    let Some(last) = last_ads_day(db, tenant_id, customer_id).await? else {
        return fail("Google Ads was not read yet: its page says when it will be.").await;
    };
    let settings = tuning.thresholds();
    let first = day_before(&last, settings.days - 1);
    let days = (first.as_str(), last.as_str());
    let within = async |within: Within, limit: usize| {
        ads_within_campaign(
            db,
            within,
            tenant_id,
            (customer_id, &campaign.campaign_id),
            days,
            limit as i64,
        )
        .await
    };
    let by_group = within(Within::AdGroups, MAX_CAMPAIGN_AD_GROUPS * 2).await?;
    let by_item = within(Within::Products, MAX_ADS_PRODUCT_ROWS).await?;
    let by_term = within(Within::Terms, MAX_ADS_TERM_ROWS).await?;
    let by_device = within(Within::Devices, 10).await?;

    // What the shop sold over the same days, as its own clocks count them.
    let zone = jiff::tz::TimeZone::get(&account.time_zone).unwrap_or(jiff::tz::TimeZone::UTC);
    let (Ok(from), Ok(to)) = (
        first.parse::<jiff::civil::Date>(),
        last.parse::<jiff::civil::Date>(),
    ) else {
        return fail("The days Google Ads was read on do not read as days.").await;
    };
    let period = crate::app::t::slug::sales::period_of_days(&zone, from, to);
    // Every sale counted in the account's currency, the ones paid in
    // another each at the rate of its day: a product a country buys in
    // pounds is a product that sells.
    let report =
        crate::sales_report::ad_report(db, Some(rates), tenant_id, period, &first, &last).await?;
    let items = timada_catalog::feed_items(db, tenant_id).await?;
    // The country the campaign was made for, which is not always the one
    // it stands for (`country`, never empty): the first campaign, made
    // before each country had its own, names none wherever it shows.
    let named = campaign.country();
    // What the campaign's own country says of its break-evens: a category
    // that loses money there is not bid up on what it earns in another
    // (#1101). The first campaign names none and is held to the shop's.
    let there = match named {
        "" => CountryEvens::default(),
        country => CountryEvens::read(db, tenant_id, period, country).await?,
    };
    // Whether a product may be kept out of this country's ads alone: the
    // country has feeds of its own, which carry its mark. The campaign
    // made before each country had its own shows every feed, and a shop
    // that never chose its languages has one feed for every country:
    // there the mark is the product's, for all of them (#1218).
    let apart = match named {
        "" => false,
        country => match timada_tenancy::Command(store.clone())
            .load_tenant_any(tenant_id)
            .await?
        {
            Some(shop) => crate::feed::markets_of(store, &shop)
                .await?
                .iter()
                .any(|market| market.country == country),
            None => false,
        },
    };
    // How many break-evens were the country's own, and the shop's.
    let (mut own, mut shops) = (0usize, 0usize);
    let mut even_of = |theirs: Option<i64>, shop: Option<i64>| match (theirs, shop) {
        (Some(even), _) => {
            own += 1;
            Some(even)
        }
        (None, Some(even)) => {
            shops += 1;
            Some(even)
        }
        (None, None) => None,
    };

    let resting = |subject: &str| {
        campaign
            .changed_at(subject)
            .is_some_and(|at| now < at + settings.rest_days * 86_400)
    };
    let line_of = |lines: &[AdsLine], key: &str| lines.iter().find(|line| line.key == key).cloned();
    let groups: Vec<GroupFigures> = campaign
        .ad_groups
        .iter()
        .map(|group| {
            let line = line_of(&by_group, &group.ad_group_id);
            GroupFigures {
                ad_group_id: group.ad_group_id.clone(),
                name: group.name.clone(),
                bid_cents: bid_cents(campaign.bid_of(&group.ad_group_id)).unwrap_or(1),
                impressions: line.as_ref().map_or(0, |line| count(line.impressions)),
                clicks: line.as_ref().map_or(0, |line| count(line.clicks)),
                cost_micros: line.as_ref().map_or(0, |line| count(line.cost_micros)),
                value_micros: line.as_ref().map_or(0, |line| count(line.value_micros)),
                break_even: even_of(
                    there.categories.get(&group.category_id).copied(),
                    report
                        .categories
                        .iter()
                        .find(|row| row.key == group.category_id)
                        .and_then(|row| row.break_even_hundredths()),
                ),
                resting: resting(&group.ad_group_id),
            }
        })
        .collect();

    // A product sold in several variants is an item a variant: added up.
    let mut by_product: BTreeMap<String, ProductFigures> = BTreeMap::new();
    // The items of each product, and the names shown in each ad group.
    let mut items_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut names_in: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in &by_item {
        let Some((product_id, name)) = items.product_of(&line.key) else {
            continue;
        };
        let sold = report.products.iter().find(|row| row.key == product_id);
        if !by_product.contains_key(product_id) {
            let break_even = even_of(
                there.products.get(product_id).copied(),
                sold.and_then(|row| row.break_even_hundredths()),
            );
            by_product.insert(
                product_id.to_owned(),
                ProductFigures {
                    product_id: product_id.to_owned(),
                    name: name.to_owned(),
                    // What the ads sold in this country, when the product
                    // may be kept out of its ads alone. Otherwise over
                    // every country: kept out, it is kept out of every
                    // country's, so one that sells anywhere is not one
                    // that never sold.
                    sold: if apart {
                        there.sold.get(product_id).copied().unwrap_or(0)
                    } else {
                        sold.map_or(0, |row| row.quantity)
                    },
                    break_even,
                    ..ProductFigures::default()
                },
            );
        }
        let Some(figures) = by_product.get_mut(product_id) else {
            continue;
        };
        figures.clicks += count(line.clicks);
        figures.cost_micros += count(line.cost_micros);
        figures.conversions_milli += count(line.conversions_milli);
        figures.value_micros += count(line.value_micros);
        items_of
            .entry(product_id.to_owned())
            .or_default()
            .push(line.key.clone());
        // `name` is the ad group the item showed in.
        names_in
            .entry(line.name.clone())
            .or_default()
            .push(name.to_owned());
    }
    let products: Vec<ProductFigures> = by_product.into_values().collect();

    let terms: Vec<TermFigures> = by_term
        .iter()
        .map(|line| {
            let group = campaign
                .ad_groups
                .iter()
                .find(|group| group.ad_group_id == line.name)
                .map(|group| group.name.clone())
                .unwrap_or_default();
            let shown = names_in.get(&line.name).map(Vec::as_slice).unwrap_or(&[]);
            TermFigures {
                related: shares_a_word(
                    &line.key,
                    shown.iter().map(String::as_str).chain([group.as_str()]),
                ),
                excluded: campaign.excludes(&line.key),
                term: line.key.clone(),
                group,
                clicks: count(line.clicks),
                cost_micros: count(line.cost_micros),
                conversions_milli: count(line.conversions_milli),
            }
        })
        .collect();

    let devices: Vec<DeviceFigures> = by_device
        .iter()
        .map(|line| DeviceFigures {
            device: line.key.clone(),
            clicks: count(line.clicks),
            cost_micros: count(line.cost_micros),
            value_micros: count(line.value_micros),
            percent: adjustment_percent(campaign.adjustment_of(&line.key)).unwrap_or(0),
            resting: resting(&line.key),
        })
        .collect();

    let mut round = tune(
        &settings,
        &account.currency,
        &groups,
        &products,
        &terms,
        &devices,
    );

    // Sales no rate counts: a product that sold only in them reads as
    // never sold, so no product is kept out of ads on this round's word.
    // A country judged on its own deliveries counts units, whatever they
    // were paid in: nothing is left out of those.
    if !apart && !report.left_out.is_empty() {
        round
            .suggestions
            .retain(|suggestion| suggestion.field != TUNED_ADS);
        round.flags.push(format!(
            "Sales paid in {} were left out: no exchange rate says what they were worth on their day. No product is proposed to be kept out of ads this round.",
            report.left_out.join(", ")
        ));
    }

    // Prepared under the name of who asked; a round nobody asked for is
    // the host's, and the members who may approve are told.
    let actor = tuning.round_requested_by.as_str();
    let mut proposals = Vec::new();
    let mut drafts: Vec<(&str, Draft)> = round
        .suggestions
        .iter()
        .map(|suggestion| {
            let kind = match suggestion.field {
                TUNED_ADS => KIND_ADS_EXCLUSION,
                TUNED_SEARCH => KIND_ADS_NEGATIVE_TERM,
                _ => KIND_ADS_BID,
            };
            (
                kind,
                Draft {
                    kind: kind.to_owned(),
                    // A device and a search are a country's; so is a
                    // product kept out, where the country's feed is its
                    // own. Otherwise it is kept out of every country's.
                    subject_id: match kind {
                        KIND_ADS_EXCLUSION if apart => {
                            format!("{}@{country}", suggestion.subject_id)
                        }
                        KIND_ADS_EXCLUSION => suggestion.subject_id.clone(),
                        _ if suggestion.subject_id.starts_with(GROUP_PREFIX) => {
                            suggestion.subject_id.clone()
                        }
                        _ => subject_in(&suggestion.subject_id, &campaign),
                    },
                    values: vec![(suggestion.field.to_owned(), suggestion.after.clone())],
                    reason: suggestion.reason.clone(),
                    source: SOURCE.to_owned(),
                    valid_until: None,
                    ..Draft::default()
                },
            )
        })
        .collect();

    // The products that sell well: a campaign of their own, proposed once.
    if !round.winners.is_empty() {
        // The winners of a country go in that country's campaign.
        let has = held(store, tenant_id, CAMPAIGN_WINNERS, &country)
            .await?
            .is_some();
        if has {
            for (_, name) in &round.winners {
                round.flags.push(format!(
                    "{name} sells well above its break-even: add it to the winners' campaign at Google Ads."
                ));
            }
        } else {
            let shop = timada_tenancy::Command(store.clone())
                .load_tenant(tenant_id)
                .await?
                .map(|shop| shop.name)
                .unwrap_or_default();
            let lines: Vec<String> = round
                .winners
                .iter()
                .flat_map(|(product_id, name)| {
                    items_of
                        .get(product_id)
                        .into_iter()
                        .flatten()
                        .map(move |item| ad_group_line(item, name))
                })
                .take(MAX_CAMPAIGN_AD_GROUPS)
                .collect();
            let bid =
                bid_cents(campaign.setting(CAMPAIGN_BID)).unwrap_or(1) + 2 * settings.step_cents;
            drafts.push((
                KIND_ADS_CAMPAIGN,
                Draft {
                    kind: KIND_ADS_CAMPAIGN.to_owned(),
                    subject_id: campaign_subject(CAMPAIGN_WINNERS, &country),
                    values: vec![
                        (
                            CAMPAIGN_NAME.to_owned(),
                            format!("Winners · {shop} · {country}"),
                        ),
                        (
                            CAMPAIGN_DAILY_BUDGET.to_owned(),
                            campaign.setting(CAMPAIGN_DAILY_BUDGET).to_owned(),
                        ),
                        (CAMPAIGN_BID.to_owned(), timada_core::format_amount(bid)),
                        (CAMPAIGN_COUNTRY.to_owned(), country.clone()),
                        (
                            CAMPAIGN_FEED_LABEL.to_owned(),
                            // The first campaign showed every feed: its
                            // country's is known by the country's letters.
                            match campaign.setting(CAMPAIGN_FEED_LABEL) {
                                "" => country.clone(),
                                label => label.to_owned(),
                            },
                        ),
                        (CAMPAIGN_START.to_owned(), START_PAUSED.to_owned()),
                        (CAMPAIGN_PRODUCTS.to_owned(), lines.join("\n")),
                    ],
                    reason: format!(
                        "{} products with at least {} clicks and a return half again above their break-even in {} days: a Shopping campaign of their own that outranks the first, two steps above its starting bid.",
                        round.winners.len(),
                        settings.winner_clicks,
                        settings.days
                    ),
                    source: SOURCE.to_owned(),
                    valid_until: None,
                    ..Draft::default()
                },
            ));
        }
    }

    for (kind, draft) in drafts {
        // One that waits already says the same, or will be answered first.
        if waiting_about(db, tenant_id, kind, &draft.subject_id)
            .await?
            .is_some()
        {
            continue;
        }
        match prepare(store, tenant_id, actor, draft, now).await {
            Ok(id) => proposals.push(id),
            Err(Refusal::Other(err)) => return Err(err),
            Err(Refusal::Proposal(ProposalError::Write(err))) => return Err(err.into()),
            // Changed since the numbers were read (a product kept out
            // meanwhile, a search excluded): nothing to propose.
            Err(refusal) => {
                tracing::debug!(tenant = %tenant_id, %refusal, "a tuning suggestion was not prepared");
            }
        }
    }
    // Which sales the round was held to (#1101).
    if named.is_empty() {
        if countries > 1 {
            round.notes.push(
                "This campaign names no country: the break-even of a category or a product is the shop's, over every country it sells in. A product kept out of ads is kept out in every country."
                    .to_owned(),
            );
        }
    } else {
        let name = crate::sales_report::countries::country_name(&country);
        let said = match (own, shops) {
            // Nothing was held to a break-even: nothing to tell apart.
            (0, 0) => String::new(),
            (_, 0) => format!(
                "Every break-even is {name}'s own: what the orders delivered there over these days were sold for, for 1 they left before ads."
            ),
            (0, _) => format!(
                "{name} sold too little over these days to tell a break-even: each is the shop's, over every country it sells in."
            ),
            (own, shops) => format!(
                "{own} of the break-evens are {name}'s own, from the orders delivered there over these days; the other {shops} are the shop's, over every country it sells in, for what sold too little in {name} to tell."
            ),
        };
        let sold = if apart {
            format!(
                "What a product sold is counted in {name} alone: one that cost clicks there and that no ad sold there is proposed to be kept out of {name}'s ads alone, and stays in the other countries'."
            )
        } else {
            "What a product sold is counted over every country: the shop has one feed for all of them, so one kept out of ads is kept out of every country's."
                .to_owned()
        };
        // A note each: the two in one pass what a round keeps of a note,
        // and its end is cut.
        if apart || !said.is_empty() {
            round
                .notes
                .extend([said, sold].into_iter().filter(|note| !note.is_empty()));
        }
    }
    let prepared = proposals.len();
    connections
        .record_round(
            GOOGLE_ACTOR,
            id,
            tenant_id,
            PreparedRound {
                first,
                last,
                proposals,
                notes: round.notes,
                flags: round.flags,
            },
        )
        .await?;
    tracing::info!(tenant = %tenant_id, %country, proposals = prepared, "a tuning round was prepared");
    Ok(())
}

#[cfg(test)]
mod tests;
