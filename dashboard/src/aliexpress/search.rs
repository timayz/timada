//! What a member looks for at the supplier (#693): a page of what
//! AliExpress finds for a keyword, and what delivering one of the items
//! found takes.
//!
//! Each is a call of the app's day, taken from the searches' lane
//! ([`Lane::Search`]) without waiting: a member is told when to come back
//! rather than kept on a page that does not answer, and a search spends
//! nothing the sweeps live on. What AliExpress answered is kept on this node
//! for a while ([`SEARCH_KEPT`], [`DELIVERY_KEPT`]), so the same page read
//! again, or come back to, costs nothing. It is a memory of answers, not a
//! state of the shop: nothing is written, another node asks once more, and
//! a restart forgets it.
//!
//! AliExpress filters by one of its own categories and sorts by orders; it
//! knows no price range, rating, delay or country of ours ([`Filters`]),
//! which are applied here to the page read.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use timada_aliexpress::{
    Client, LinkStatus, Market, SearchPage, SearchQuery, SearchResult, choose_service,
};
use timada_catalog::DeliveryDays;
use timada_tenancy::TenantState;

use super::Aliexpress;
use super::budget::Lane;

/// How long a page of results is kept: what AliExpress finds for a keyword
/// moves slowly, and a member goes back and forth between pages.
pub const SEARCH_KEPT: Duration = Duration::from_secs(10 * 60);

/// How long what delivering an item takes is kept: it seldom moves within
/// the hour, and the import reads it again anyway.
pub const DELIVERY_KEPT: Duration = Duration::from_secs(60 * 60);

/// What a count offered to a niche study names as its source
/// (`ChecksSuggested.source`).
pub const SOURCE_SEARCH: &str = "aliexpress_search";

/// How many answers of each kind a node keeps at most.
const KEPT_AT_MOST: usize = 2_000;

/// How long a page spends reading deliveries. They are asked one after the
/// other: AliExpress refuses calls that come together (`ApiCallLimit`, "this
/// ban will last 1 seconds", seen with four at once on 2026-12-08). What is
/// not read by then is read by the next look at the page, the rest being
/// kept.
const DELIVERIES_WITHIN: Duration = Duration::from_secs(12);

/// How AliExpress names a call come too soon after another, and how long it
/// then asks to wait.
const CALL_LIMIT: &str = "ApiCallLimit";
const CALL_LIMIT_PAUSE: Duration = Duration::from_millis(1100);

/// Answers kept for a while, by what was asked.
struct Kept<T> {
    answers: Mutex<HashMap<String, (Instant, T)>>,
    lasts: Duration,
}

impl<T: Clone> Kept<T> {
    fn new(lasts: Duration) -> Self {
        Self {
            answers: Mutex::default(),
            lasts,
        }
    }

    fn get(&self, asked: &str) -> Option<T> {
        let answers = self.answers.lock().expect("kept answers poisoned");
        answers
            .get(asked)
            .filter(|(at, _)| at.elapsed() < self.lasts)
            .map(|(_, answer)| answer.clone())
    }

    fn keep(&self, asked: String, answer: T) {
        let mut answers = self.answers.lock().expect("kept answers poisoned");
        if answers.len() >= KEPT_AT_MOST {
            let lasts = self.lasts;
            answers.retain(|_, (at, _)| at.elapsed() < lasts);
            if answers.len() >= KEPT_AT_MOST {
                answers.clear();
            }
        }
        answers.insert(asked, (Instant::now(), answer));
    }
}

/// What this node remembers of AliExpress's answers to searches.
pub(super) struct Finds {
    pages: Kept<SearchPage>,
    deliveries: Kept<Delivered>,
}

impl Default for Finds {
    fn default() -> Self {
        Self {
            pages: Kept::new(SEARCH_KEPT),
            deliveries: Kept::new(DELIVERY_KEPT),
        }
    }
}

/// What delivering an item found takes, to the market's country.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivered {
    /// With the service an order would ship with.
    Offered {
        /// In minor units of the market's currency; 0 when free.
        fee_cents: u64,
        days: Option<DeliveryDays>,
        /// ISO 3166 alpha-2, when AliExpress says.
        ships_from: Option<String>,
    },
    /// AliExpress offers no delivery that can be followed: an import of the
    /// item would fail.
    Nowhere,
}

/// Why a search has no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoSearch {
    /// The platform has no AliExpress app.
    NotSetUp,
    /// The shop has not said what it buys in.
    NotConfigured,
    /// The shop sells as no company.
    NoCompany,
    /// The company's account is not connected.
    NotConnected,
    /// The day's searches leave no room now: in how many seconds one does.
    Wait(u64),
    /// AliExpress did not answer.
    Away,
    /// AliExpress refused, in its words.
    Refused(String),
}

impl NoSearch {
    /// What the member reads.
    pub fn message(&self) -> String {
        match self {
            Self::NotSetUp => "AliExpress is not set up on this platform.".to_owned(),
            Self::NotConfigured => "Set what the shop buys on AliExpress first.".to_owned(),
            Self::NoCompany => "Link the shop to its company first.".to_owned(),
            Self::NotConnected => "Connect the company's AliExpress account first.".to_owned(),
            Self::Wait(secs) => format!(
                "The searches used their part of the day's calls to AliExpress for now: search again in {}.",
                wait_label(*secs)
            ),
            Self::Away => "AliExpress did not answer. Search again in a moment.".to_owned(),
            Self::Refused(why) => format!("AliExpress refused the search: {why}"),
        }
    }
}

/// `40 seconds`, `3 minutes`.
pub fn wait_label(secs: u64) -> String {
    match secs {
        0..=1 => "a second".to_owned(),
        2..=119 => format!("{secs} seconds"),
        _ => format!("{} minutes", secs.div_ceil(60)),
    }
}

/// What a member narrows a page of results by, here: AliExpress knows none
/// of these.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    /// In minor units of the market's currency, both ends included.
    pub min_price_cents: Option<u64>,
    pub max_price_cents: Option<u64>,
    /// In tenths of a star. An item nobody rated does not pass.
    pub min_rating_tenths: Option<u16>,
    /// Delivered within this many days at the latest.
    pub within_days: Option<u16>,
    /// Shipped from this country (ISO 3166 alpha-2).
    pub ships_from: Option<String>,
    /// Shipped from where no border is crossed on the way to the market's
    /// country: from that country, or within the EU (#868).
    pub no_border: bool,
}

impl Filters {
    /// Whether an item passes by what the search itself says of it.
    pub fn keeps(&self, result: &SearchResult) -> bool {
        let priced = self.min_price_cents.is_some() || self.max_price_cents.is_some();
        let price = match (result.price_cents, priced) {
            (_, false) => true,
            (None, true) => false,
            (Some(price), true) => {
                self.min_price_cents.is_none_or(|min| price >= min)
                    && self.max_price_cents.is_none_or(|max| price <= max)
            }
        };
        let rating = self
            .min_rating_tenths
            .is_none_or(|min| result.rating_tenths.is_some_and(|rating| rating >= min));
        price && rating
    }

    /// Whether anything is asked of an item's delivery, which has to be read
    /// for it.
    pub fn asks_delivery(&self) -> bool {
        self.within_days.is_some() || self.ships_from.is_some() || self.no_border
    }

    /// Whether an item passes by its delivery. One whose delivery was not
    /// read stays, said to be unread: nothing is known against it. One
    /// AliExpress does not say the days or the country of does not pass a
    /// filter on them. `country` is the market's, which the goods go to.
    pub fn keeps_delivered(&self, delivery: Option<&Delivered>, country: &str) -> bool {
        if !self.asks_delivery() {
            return true;
        }
        match delivery {
            None => true,
            Some(Delivered::Nowhere) => false,
            Some(Delivered::Offered {
                days, ships_from, ..
            }) => {
                self.within_days
                    .is_none_or(|within| days.is_some_and(|days| days.max <= within))
                    && self.ships_from.as_deref().is_none_or(|wanted| {
                        ships_from
                            .as_deref()
                            .is_some_and(|from| from.eq_ignore_ascii_case(wanted))
                    })
                    && (!self.no_border
                        || ships_from
                            .as_deref()
                            .is_some_and(|from| super::crosses_no_border(from, country)))
            }
        }
    }
}

/// Where an item found stands in the shop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// Not the shop's.
    No,
    /// On its way in.
    Importing,
    /// Sold already, as this product.
    Linked(Option<String>),
    /// Asked for, and nothing was imported, for this reason: it may be
    /// asked for again.
    Failed(String),
}

impl Held {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Importing => "importing",
            Self::Linked(_) => "linked",
            Self::Failed(_) => "failed",
        }
    }

    /// Whether the item may be imported: not the shop's, or its last
    /// import failed.
    pub fn importable(&self) -> bool {
        matches!(self, Self::No | Self::Failed(_))
    }

    /// Where the item `ae_product_id` stands in the shop `links` is of.
    pub async fn of<E: evento::Executor>(
        links: &timada_aliexpress::Command<E>,
        ae_product_id: &str,
    ) -> anyhow::Result<Self> {
        Ok(match links.load_link(ae_product_id).await? {
            Some(link) if link.status == LinkStatus::Linked => Self::Linked(link.product_id),
            Some(link) if link.status == LinkStatus::Importing => Self::Importing,
            Some(link) if link.status == LinkStatus::Failed => {
                Self::Failed(link.last_error.unwrap_or_default())
            }
            _ => Self::No,
        })
    }
}

/// A page of a search, narrowed by what was asked of it here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// How many items AliExpress finds in all.
    pub total: u64,
    /// How many items the page of AliExpress's held, before the filters.
    pub read: usize,
    /// What passes, each with what delivering it takes: `None` when that
    /// was not asked for, or not read.
    pub rows: Vec<(SearchResult, Option<Delivered>)>,
    /// In how many seconds the searches' lane has a call again, when it ran
    /// short reading the deliveries.
    pub wait: Option<u64>,
}

/// A shop's way to search: its company's account, for its market.
pub struct Searcher<'a> {
    aliexpress: &'a Aliexpress,
    client: Client,
    market: Market,
    /// Whose account answers: what is kept is kept for it.
    company_id: String,
}

impl Aliexpress {
    /// How `tenant` searches AliExpress, or why it cannot yet.
    pub async fn searcher<E: evento::Executor + Clone>(
        &self,
        store: &E,
        tenant: &TenantState,
    ) -> anyhow::Result<Result<Searcher<'_>, NoSearch>> {
        self.searcher_for(store, tenant, None).await
    }

    /// [`searcher`](Self::searcher), for the country `ships_to` in place
    /// of the one the shop buys for: what AliExpress sells and delivers
    /// there, in the shop's currency and language.
    pub async fn searcher_for<E: evento::Executor + Clone>(
        &self,
        store: &E,
        tenant: &TenantState,
        ships_to: Option<&str>,
    ) -> anyhow::Result<Result<Searcher<'_>, NoSearch>> {
        if !self.enabled() {
            return Ok(Err(NoSearch::NotSetUp));
        }
        let Some(settings) = tenant.aliexpress.as_ref() else {
            return Ok(Err(NoSearch::NotConfigured));
        };
        let Some(company) = self.company_of(store, tenant).await? else {
            return Ok(Err(NoSearch::NoCompany));
        };
        let Some(client) = self.client_of(store, &company)? else {
            return Ok(Err(NoSearch::NotConnected));
        };
        let mut market = Self::market_of(settings);
        if let Some(country) = ships_to {
            market.ship_to_country = country.to_ascii_uppercase();
        }
        Ok(Ok(Searcher {
            aliexpress: self,
            client,
            market,
            company_id: company.id,
        }))
    }
}

impl Searcher<'_> {
    /// What the shop buys in.
    pub fn market(&self) -> &Market {
        &self.market
    }

    /// A page of what AliExpress finds: the one kept when it was asked for
    /// a moment ago, a call of the searches' lane otherwise.
    pub async fn page(&self, query: &SearchQuery) -> Result<SearchPage, NoSearch> {
        let market = &self.market;
        let asked = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.company_id,
            market.ship_to_country.to_ascii_uppercase(),
            market.currency.to_ascii_uppercase(),
            market.language.to_ascii_lowercase(),
            query.keyword.trim().to_lowercase(),
            query.category_id.as_deref().unwrap_or_default(),
            query.sort.as_str(),
            query.page.max(1),
        );
        let finds = &self.aliexpress.finds;
        if let Some(page) = finds.pages.get(&asked) {
            return Ok(page);
        }
        self.take()?;
        match self.client.search(query, market).await {
            Ok(page) => {
                finds.pages.keep(asked, page.clone());
                Ok(page)
            }
            Err(err) if err.retryable => {
                tracing::warn!(keyword = %query.keyword, %err, "AliExpress did not answer a search");
                Err(NoSearch::Away)
            }
            Err(err) => {
                tracing::warn!(keyword = %query.keyword, %err, "AliExpress refused a search");
                Err(NoSearch::Refused(err.message))
            }
        }
    }

    /// A page of what AliExpress finds, narrowed by `filters`; with what
    /// delivering each item left takes when `read_delivery` asks for it,
    /// which a filter on the delivery needs.
    pub async fn listed(
        &self,
        query: &SearchQuery,
        filters: &Filters,
        read_delivery: bool,
    ) -> Result<Listed, NoSearch> {
        let SearchPage { total, results } = self.page(query).await?;
        let read = results.len();
        let kept: Vec<&SearchResult> = results
            .iter()
            .filter(|result| filters.keeps(result))
            .collect();
        let (deliveries, wait) = if read_delivery {
            self.deliveries(&kept).await
        } else {
            (vec![None; kept.len()], None)
        };
        let rows = kept
            .into_iter()
            .zip(deliveries)
            .filter(|(_, delivery)| {
                filters.keeps_delivered(delivery.as_ref(), &self.market.ship_to_country)
            })
            .map(|(result, delivery)| (result.clone(), delivery))
            .collect();
        Ok(Listed {
            total,
            read,
            rows,
            wait,
        })
    }

    /// A call of the searches' lane, or how long until there is one.
    fn take(&self) -> Result<(), NoSearch> {
        let aliexpress = self.aliexpress;
        aliexpress
            .budget()
            .take(Lane::Search, aliexpress.share())
            .map_err(|wait| NoSearch::Wait(wait.as_secs().max(1)))
    }

    /// What delivering each of `results` takes, in their order: one call
    /// each, with the combination the item's address names, unless it was
    /// asked a while ago. `None` for one that was not read: its address
    /// names no combination, the searches' lane had no call left (then the
    /// seconds until it has one are given too), the page spent long enough
    /// reading ([`DELIVERIES_WITHIN`]), or AliExpress did not answer.
    pub async fn deliveries(
        &self,
        results: &[&SearchResult],
    ) -> (Vec<Option<Delivered>>, Option<u64>) {
        let finds = &self.aliexpress.finds;
        let market = &self.market;
        let started = Instant::now();
        let mut wait = None;
        let mut read = Vec::with_capacity(results.len());
        for result in results {
            let Some(sku_id) = result.sku_id.as_deref() else {
                read.push(None);
                continue;
            };
            let asked = format!(
                "{}\n{sku_id}\n{}\n{}",
                result.product_id,
                market.ship_to_country.to_ascii_uppercase(),
                market.currency.to_ascii_uppercase(),
            );
            if let Some(kept) = finds.deliveries.get(&asked) {
                read.push(Some(kept));
                continue;
            }
            if wait.is_some() || started.elapsed() >= DELIVERIES_WITHIN {
                read.push(None);
                continue;
            }
            if let Err(NoSearch::Wait(secs)) = self.take() {
                wait = Some(secs);
                read.push(None);
                continue;
            }
            let delivered = self.delivery(&result.product_id, sku_id).await;
            if let Some(delivered) = &delivered {
                finds.deliveries.keep(asked, delivered.clone());
            }
            read.push(delivered);
        }
        (read, wait)
    }

    /// What delivering one combination takes, asked of AliExpress; once
    /// more after its pause when the call came too soon. `None` when it did
    /// not answer.
    async fn delivery(&self, product_id: &str, sku_id: &str) -> Option<Delivered> {
        let market = &self.market;
        let ask = || {
            self.client
                .freight(product_id, sku_id, 1, &market.ship_to_country, None, market)
        };
        let options = match ask().await {
            Err(err) if err.code.contains(CALL_LIMIT) => {
                tokio::time::sleep(CALL_LIMIT_PAUSE).await;
                ask().await
            }
            answer => answer,
        };
        match options {
            Ok(options) => Some(match choose_service(&options) {
                Some(service) => Delivered::Offered {
                    fee_cents: service.cents,
                    days: service.delivery_days(),
                    ships_from: service.ships_from.clone(),
                },
                None => Delivered::Nowhere,
            }),
            Err(err) => {
                tracing::warn!(%product_id, %err, "the delivery of an item found was not read");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(price_cents: Option<u64>, rating_tenths: Option<u16>) -> SearchResult {
        SearchResult {
            product_id: "1005006123456789".into(),
            price_cents,
            rating_tenths,
            ..SearchResult::default()
        }
    }

    fn offered(max_days: Option<u16>, ships_from: Option<&str>) -> Delivered {
        Delivered::Offered {
            fee_cents: 0,
            days: max_days.map(|max| DeliveryDays::new(1, max).unwrap()),
            ships_from: ships_from.map(str::to_owned),
        }
    }

    #[test]
    fn a_price_range_takes_both_ends_and_an_unpriced_item_does_not_pass() {
        let filters = Filters {
            min_price_cents: Some(1000),
            max_price_cents: Some(2000),
            ..Filters::default()
        };
        assert!(filters.keeps(&result(Some(1000), None)));
        assert!(filters.keeps(&result(Some(2000), None)));
        assert!(!filters.keeps(&result(Some(999), None)));
        assert!(!filters.keeps(&result(Some(2001), None)));
        assert!(!filters.keeps(&result(None, None)));
        // No range asks nothing of a price.
        assert!(Filters::default().keeps(&result(None, None)));
    }

    #[test]
    fn a_minimum_rating_leaves_out_what_nobody_rated() {
        let filters = Filters {
            min_rating_tenths: Some(45),
            ..Filters::default()
        };
        assert!(filters.keeps(&result(None, Some(45))));
        assert!(!filters.keeps(&result(None, Some(44))));
        assert!(!filters.keeps(&result(None, None)));
    }

    #[test]
    fn a_delivery_filter_goes_by_what_was_read() {
        let filters = Filters {
            within_days: Some(10),
            ships_from: Some("fr".into()),
            ..Filters::default()
        };
        assert!(filters.asks_delivery());
        assert!(filters.keeps_delivered(Some(&offered(Some(10), Some("FR"))), "FR"));
        assert!(!filters.keeps_delivered(Some(&offered(Some(11), Some("FR"))), "FR"));
        assert!(!filters.keeps_delivered(Some(&offered(Some(5), Some("CN"))), "FR"));
        // What AliExpress does not say cannot pass.
        assert!(!filters.keeps_delivered(Some(&offered(None, Some("FR"))), "FR"));
        assert!(!filters.keeps_delivered(Some(&offered(Some(5), None)), "FR"));
        assert!(!filters.keeps_delivered(Some(&Delivered::Nowhere), "FR"));
        // Unread, nothing is known against it.
        assert!(filters.keeps_delivered(None, "FR"));
        // Nothing asked of the delivery keeps even what ships nowhere.
        assert!(!Filters::default().asks_delivery());
        assert!(Filters::default().keeps_delivered(Some(&Delivered::Nowhere), "FR"));
    }

    /// Goods that cross no border on their way: from the market's country,
    /// or from inside the EU for a country of the EU (#868).
    #[test]
    fn a_search_keeps_to_goods_that_cross_no_border() {
        let filters = Filters {
            no_border: true,
            ..Filters::default()
        };
        assert!(filters.asks_delivery());
        let from = |country| offered(Some(5), Some(country));
        assert!(filters.keeps_delivered(Some(&from("US")), "US"));
        assert!(filters.keeps_delivered(Some(&from("us")), "US"));
        assert!(!filters.keeps_delivered(Some(&from("CN")), "US"));
        assert!(!filters.keeps_delivered(Some(&from("CA")), "US"));
        // The EU is one territory.
        assert!(filters.keeps_delivered(Some(&from("ES")), "FR"));
        assert!(!filters.keeps_delivered(Some(&from("CN")), "FR"));
        assert!(!filters.keeps_delivered(Some(&from("FR")), "US"));
        // Where AliExpress does not say, it does not pass; unread, it stays.
        assert!(!filters.keeps_delivered(Some(&offered(Some(5), None)), "US"));
        assert!(filters.keeps_delivered(None, "US"));
    }

    #[test]
    fn an_answer_is_kept_for_a_while() {
        let kept = Kept::new(Duration::from_secs(60));
        assert_eq!(kept.get("a"), None);
        kept.keep("a".to_owned(), 1);
        assert_eq!(kept.get("a"), Some(1));
        let gone = Kept::new(Duration::ZERO);
        gone.keep("a".to_owned(), 1);
        assert_eq!(gone.get("a"), None);
        // Full, what lapsed goes first, then everything.
        for n in 0..KEPT_AT_MOST {
            kept.keep(n.to_string(), 0);
        }
        kept.keep("last".to_owned(), 2);
        assert_eq!(kept.get("last"), Some(2));
        assert_eq!(kept.get("a"), None);
    }

    #[test]
    fn a_wait_reads_in_seconds_then_minutes() {
        assert_eq!(wait_label(1), "a second");
        assert_eq!(wait_label(72), "72 seconds");
        assert_eq!(wait_label(121), "3 minutes");
    }
}
