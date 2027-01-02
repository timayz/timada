//! The check that a country's market works, as a shopper there finds it:
//! run before ads start there, and again after a release.
//!
//! A shop can read as ready on every page of the back office and still be
//! broken where it is sold: a feed that answers and lists nothing, a feed
//! in two currencies, twenty-eight pages of twenty-nine that answer 404
//! once the storefront speaks Italian. None of it shows until someone
//! opens the storefront as a shopper of that country does, so this does:
//!
//! - the country's feed lists products;
//! - every line of it is in one currency (another than the country's is
//!   told, and holds nothing back: a shop may sell in euros where pounds
//!   are paid, and must where timada cannot price in what is paid);
//! - a delivery price is given for the country (without one, nothing is
//!   delivered there, and a product reads as not sold);
//! - a shopper can pay;
//! - every product and category the feed names answers 200 at its address
//!   in the country's language;
//! - the product pages say their prices in the feed's currency;
//! - they offer what the feed says is in stock, and no more;
//! - they are worded in the language the feed is.
//!
//! The reading of the addresses has one minute ([`TOTAL`]): past it, the
//! check says how many it did not read.
//!
//! A member, or an agent's key, asks for it (`Launch::MarketCheckRequested`
//! on the country's stream), and so does a new storefront being deployed
//! ([`crate::storefront_build`], [`notices`]); a saga does the reading,
//! which fetches the merchant's storefront, and records what it found
//! (`Launch::MarketChecked`). The asking is heard by every node of the
//! work group: the one that claims the check first makes it
//! (`MarketChecking::CheckClaimed`), so the storefront is read once, and
//! the others wait for its answer. The country's path shows it, and holds the
//! country's campaign back until it passed, or a member passed over what
//! it found (`crate::launch_path::country`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use futures_util::StreamExt;
use timada_core::{CURRENCIES, currency_of_country, format_money};
use timada_launch::aggregator::{BuildSettled, MarketCheckRequested};
use timada_launch::{
    MARKET_ADDRESSES, MARKET_CURRENCY, MARKET_DELIVERY, MARKET_FEED, MARKET_LANGUAGE,
    MARKET_PAYMENTS, MARKET_PRICES, MARKET_STOCK,
};
use timada_tenancy::TenantState;

use crate::cluster::Executor;
use crate::db::Db;
use crate::feed::{Market, in_market, shop_of, worded_products};
use crate::launch_path::country::shown_in;
use crate::sales_report::countries::country_name;

/// The cursor identity of the subscription that checks the markets.
pub const SUBSCRIPTION: &str = "timada-dashboard/market-checks";

/// The cursor identity of the one that checks them again once a new
/// storefront was deployed.
pub const RELEASE_SUBSCRIPTION: &str = "timada-dashboard/market-release-checks";

/// How many products one read of the feed's rows takes.
const PAGE: i64 = 200;

/// How many addresses a check fetches at most: past it, the rest is said
/// to be left out rather than read for an hour.
const MAX_ADDRESSES: usize = 5_000;

/// How long a node waits between two looks at a check another node is
/// making.
const CLAIM_LOOK: Duration = Duration::from_millis(250);

/// How many addresses are fetched at once.
const AT_ONCE: usize = 8;

/// How long one address is waited on.
const TIMEOUT: Duration = Duration::from_secs(15);

/// How long the addresses of one check are read for, all of them: past
/// it, the check says how many it did not read. A storefront that hangs
/// answers nothing for fifteen seconds an address, eight at a time: without
/// this, 5,000 of them hold the saga, and with it the checks of every other
/// shop, for hours, and a node that stops waits as long. Under the time a
/// node is given to stop, and under the claim's.
const TOTAL: Duration = Duration::from_secs(60);

/// How much of a page is read to find the currency it says its price in.
const MAX_PAGE_BYTES: usize = 1_024 * 1_024;

/// How many addresses a line names before it says "and n more".
const NAMED: usize = 5;

/// And how many characters of them: a check keeps so much of a sentence,
/// and addresses of long categories would have it cut before its end.
const NAMED_CHARS: usize = 300;

/// What a browser says when its visitor goes to a page. A storefront
/// tells a visitor from a script by these (`timada_storefront::navigating`)
/// and only redirects the first: asked without them, an address that sends
/// every shopper to a 404 reads as answering (#1136).
const AS_A_BROWSER: &[(&str, &str)] = &[
    (
        "accept",
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
    ),
    ("sec-fetch-dest", "document"),
    ("sec-fetch-mode", "navigate"),
    ("sec-fetch-site", "none"),
    ("upgrade-insecure-requests", "1"),
];

/// What a product's page says of itself, in what it tells search engines
/// and browsers: each `None` where the page says nothing of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Said {
    /// The currency of its price.
    pub currency: Option<String>,
    /// Whether it offers the product.
    pub in_stock: Option<bool>,
    /// The language it is worded in, as written (`de`, `en-GB`).
    pub language: Option<String>,
}

/// What an address answered: its status, and what the page says of itself
/// when that was read; or why it did not answer.
type Answer = Result<(u16, Option<Said>), String>;

/// What fetches a storefront's pages: public hosts only, unless
/// `allow_private_hosts` (development and tests).
pub struct Checker {
    http: reqwest::Client,
    allow_private_hosts: bool,
    /// How long the addresses of one check are read for ([`TOTAL`]).
    total: Duration,
}

impl Checker {
    pub fn new(allow_private_hosts: bool) -> anyhow::Result<Self> {
        Ok(Self {
            http: crate::net::public_client(allow_private_hosts)
                .timeout(TIMEOUT)
                .build()?,
            allow_private_hosts,
            total: TOTAL,
        })
    }

    /// The same, with `total` to read the addresses of one check in.
    #[cfg(test)]
    fn reading_for(mut self, total: Duration) -> Self {
        self.total = total;
        self
    }

    /// What the page at `url` answers a browser that goes to it: its
    /// status, and what it says of itself when it is a product's
    /// (`read`); or why it did not answer. Asked for as a
    /// navigation ([`AS_A_BROWSER`]), so a storefront that sends a visitor
    /// elsewhere sends the check too, and the address reads as moved.
    async fn fetch(&self, url: &str, read: bool) -> Answer {
        let mut request = self.http.get(url);
        for (name, value) in AS_A_BROWSER {
            request = request.header(*name, *value);
        }
        let mut response = request.send().await.map_err(|err| reason(&err))?;
        let status = response.status().as_u16();
        if !read || status != 200 {
            return Ok((status, None));
        }
        let mut body = Vec::new();
        while body.len() < MAX_PAGE_BYTES {
            match response.chunk().await {
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(err) => return Err(reason(&err)),
            }
        }
        Ok((status, Some(said(&String::from_utf8_lossy(&body)))))
    }
}

/// Why a request did not get an answer, in a few words.
fn reason(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "no answer in time".to_owned()
    } else if err.is_connect() {
        "no connection".to_owned()
    } else {
        "no answer".to_owned()
    }
}

/// The currency a product's page says its price in, in what it tells
/// search engines (`"priceCurrency": "EUR"`); `None` for a page that says
/// none.
pub fn price_currency(page: &str) -> Option<String> {
    let after = &page[page.find("\"priceCurrency\"")? + "\"priceCurrency\"".len()..];
    let after = after.trim_start().strip_prefix(':')?.trim_start();
    let code = after.strip_prefix('"')?.get(..3)?;
    code.bytes()
        .all(|b| b.is_ascii_uppercase())
        .then(|| code.to_owned())
}

/// What a product's page says of itself.
pub fn said(page: &str) -> Said {
    Said {
        currency: price_currency(page),
        in_stock: in_stock(page),
        language: page_language(page),
    }
}

/// What a page says of an offer that a shopper can buy: the ends of the
/// words schema.org has for it.
const OFFERED: [&str; 7] = [
    "InStock",
    "LimitedAvailability",
    "OnlineOnly",
    "PreOrder",
    "PreSale",
    "BackOrder",
    "MadeToOrder",
];

/// What it says of one that a shopper cannot buy there.
const NOT_OFFERED: [&str; 5] = [
    "OutOfStock",
    "SoldOut",
    "Discontinued",
    "InStoreOnly",
    "Reserved",
];

/// Whether a product's page offers it, in what it tells search engines
/// (`"availability": "https://schema.org/InStock"`): offered when one of
/// its offers is (a combination left of several), not when each says it
/// is sold out; `None` for a page that says nothing of it, or nothing but
/// words the check does not know.
pub fn in_stock(page: &str) -> Option<bool> {
    const KEY: &str = "\"availability\"";
    let mut said = None;
    let mut rest = page;
    while let Some(at) = rest.find(KEY) {
        rest = &rest[at + KEY.len()..];
        let Some(value) = rest
            .trim_start()
            .strip_prefix(':')
            .and_then(|after| after.trim_start().strip_prefix('"'))
            .and_then(|after| after.split('"').next())
        else {
            continue;
        };
        let word = value.rsplit('/').next().unwrap_or(value).trim();
        if OFFERED.contains(&word) {
            said = Some(true);
        } else if NOT_OFFERED.contains(&word) {
            said = Some(said.unwrap_or(false));
        }
    }
    said
}

/// The longest language tag a page is taken at its word for.
const MAX_LANGUAGE_TAG: usize = 35;

/// The language a page says it is worded in (`<html lang="de">`), as
/// written; `None` for a page that says none, or something that is no
/// language tag: what it says is quoted in the mail of a failed check.
pub fn page_language(page: &str) -> Option<String> {
    // The tag opens the page: nothing past its first lines is read for it.
    let head: String = page.chars().take(4_096).collect();
    let lower = head.to_ascii_lowercase();
    let from = lower.find("<html")? + "<html".len();
    let tag = &head[from..from + lower[from..].find('>')?];
    let lower = &lower[from..from + tag.len()];
    // ` lang=`, not `xml:lang=`.
    let at = lower
        .match_indices("lang=")
        .find(|(at, _)| lower[..*at].ends_with(|c: char| c.is_ascii_whitespace()))?
        .0;
    let value = tag[at + "lang=".len()..].trim_start();
    let value = match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next()?,
        _ => value.split(|c: char| c.is_ascii_whitespace()).next()?,
    };
    let value = value.trim();
    (!value.is_empty()
        && value.len() <= MAX_LANGUAGE_TAG
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then(|| value.to_owned())
}

/// `names`, the first few of them, then how many more.
fn listed(names: &[String]) -> String {
    let mut chars = 0;
    let first: Vec<&str> = names
        .iter()
        .take(NAMED)
        .enumerate()
        .take_while(|(nth, name)| {
            chars += name.chars().count();
            *nth == 0 || chars <= NAMED_CHARS
        })
        .map(|(_, name)| name.as_str())
        .collect();
    let shown = first.join(", ");
    match names.len() - first.len() {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// The path of `url` under `base`, for a sentence.
fn path_of<'a>(url: &'a str, base: &str) -> &'a str {
    match url.strip_prefix(base) {
        Some("") => "/",
        Some(path) => path,
        None => url,
    }
}

/// Whether the feed says `product` is in stock: sold as is and not
/// counted out, or with a combination left. What the shop does not count
/// is in stock.
fn listed_in_stock(product: &timada_catalog::FeedProduct) -> bool {
    if product.variants.is_empty() {
        !product.sold_out.contains("")
    } else {
        product
            .variants
            .iter()
            .any(|variant| !product.sold_out.contains(&variant.id))
    }
}

/// One thing looked at: its name, whether it holds, what was found.
type Line = (String, bool, String);

fn line(key: &str, holds: bool, found: impl Into<String>) -> Line {
    (key.to_owned(), holds, found.into())
}

/// Checks the market of `country` (two letters, upper case) for the shop
/// `tenant`: every line of
/// [`MARKET_CHECKS`](timada_launch::MARKET_CHECKS), in their order. A
/// storefront that does not answer is something found, not a failure of
/// the check.
pub async fn check(
    store: &Executor,
    db: &Db,
    checker: &Checker,
    tenant: &TenantState,
    country: &str,
) -> anyhow::Result<Vec<Line>> {
    let tenant_id = tenant.id.as_str();
    let name = country_name(country);
    let pays_in = currency_of_country(country);
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let takes = orders
        .load_payment_method()
        .await?
        .is_some_and(|method| method.setup.is_some());
    let payments = line(
        MARKET_PAYMENTS,
        takes,
        if takes {
            "The shop takes payments."
        } else {
            "The shop takes no payments: a shopper cannot pay."
        },
    );

    // The feed of the country, in the language it is shown in.
    let languages = timada_pages::Command::new(store.clone(), tenant_id)
        .languages()
        .await?;
    let language = languages
        .as_ref()
        .and_then(|languages| shown_in(country, &languages.main, &languages.spoken_for(country)));
    let feed = match (&language, shop_of(store, db, tenant).await?) {
        (Some(language), Some(shop)) => {
            let market = Market {
                country: country.to_owned(),
                language: language.clone(),
            };
            // The check reads the feed's prices and addresses, not its
            // margins: no rate is asked for.
            let no_rates = timada_invoicing::rates::RateTable::default();
            in_market(store, db, tenant, shop, &market, &no_rates).await?
        }
        _ => None,
    };
    let Some((shop, wording)) = feed else {
        let why = if language.is_none() {
            format!("The storefront is not read in a language of {name}: it has no feed there.")
        } else {
            format!(
                "The shop has no feed for {name}: it has to say where shoppers find it, and a shipping method has to name {name}."
            )
        };
        let nothing = "Nothing to read without the country's feed.";
        return Ok(vec![
            line(MARKET_FEED, false, why),
            line(MARKET_CURRENCY, false, nothing),
            line(MARKET_DELIVERY, false, nothing),
            payments,
            line(MARKET_ADDRESSES, false, nothing),
            line(MARKET_PRICES, false, nothing),
            line(MARKET_STOCK, false, nothing),
            line(MARKET_LANGUAGE, false, nothing),
        ]);
    };
    // The language the feed is worded in: its product pages are to say
    // the same, or the country's own wording of it.
    let worded_in = language
        .as_deref()
        .and_then(timada_core::primary_language)
        .unwrap_or_default();

    // Every product the feed lists: what it is priced in, and its address,
    // which names the country as the feed's own links do: the page then
    // shows that country's price.
    let base = format!("{}{}", shop.storefront_url, shop.prefix);
    let named = shop
        .links
        .query()
        .map(|asked| format!("?{asked}"))
        .unwrap_or_default();
    let mut currencies: BTreeSet<String> = BTreeSet::new();
    let mut products = 0usize;
    // Each address, and for a product's whether the feed says it is in
    // stock.
    let mut addresses: Vec<(String, Option<bool>)> = shop
        .paths
        .paths()
        .map(|(_, path)| (format!("{base}{path}"), None))
        .collect();
    addresses.sort();
    let categories = addresses.len();
    let mut after: Option<String> = None;
    loop {
        let (page, last) = worded_products(
            db,
            tenant_id,
            wording.as_ref(),
            &shop,
            after.as_deref(),
            PAGE,
        )
        .await?;
        for product in &page {
            // One with nothing on sale is no line of the feed.
            if product.variants.is_empty() && product.amount_cents.is_none() {
                continue;
            }
            products += 1;
            currencies.insert(product.currency.clone());
            addresses.push((
                format!(
                    "{base}{}{named}",
                    shop.paths.product(&product.categories, &product.slug)
                ),
                Some(listed_in_stock(product)),
            ));
        }
        match last {
            Some(last) => after = Some(last),
            None => break,
        }
    }
    let feed = line(
        MARKET_FEED,
        products > 0,
        match products {
            0 => "The feed is empty: no published product is on sale.".to_owned(),
            1 => "The feed lists 1 product.".to_owned(),
            n => format!("The feed lists {n} products."),
        },
    );

    let delivery = line(
        MARKET_DELIVERY,
        !shop.shippings.is_empty(),
        if shop.shippings.is_empty() {
            format!("No delivery price is given for {name}: nothing reads as delivered there.")
        } else {
            shop.shippings
                .iter()
                .map(|shipping| {
                    let price = format_money(shipping.price_cents, &shipping.currency);
                    match shipping.free_above_cents {
                        Some(above) => format!(
                            "« {} »: {price}, free from {}.",
                            shipping.service,
                            format_money(above, &shipping.currency)
                        ),
                        None => format!("« {} »: {price}.", shipping.service),
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        },
    );

    currencies.extend(
        shop.shippings
            .iter()
            .map(|shipping| shipping.currency.clone()),
    );
    let said: Vec<String> = currencies.iter().cloned().collect();
    let currency = match (said.as_slice(), pays_in) {
        ([], _) => line(MARKET_CURRENCY, false, "Nothing is priced."),
        // Told, and no reason to hold a campaign back: the merchant
        // decides what a country is sold in, and has no choice where
        // timada cannot price in what it pays (#1098).
        ([one], Some(pays_in)) if one != pays_in => line(
            MARKET_CURRENCY,
            true,
            format!(
                "Every price and delivery is in {one}; {name} pays in {pays_in}, {}.",
                if CURRENCIES.contains(&pays_in) {
                    "which the shop can price it in on the Markets page"
                } else {
                    "which timada does not price in"
                }
            ),
        ),
        ([one], _) => line(
            MARKET_CURRENCY,
            true,
            format!("Every price and delivery is in {one}."),
        ),
        (several, _) => line(
            MARKET_CURRENCY,
            false,
            format!(
                "Prices and delivery are in {}: a feed in two currencies is refused.",
                several.join(" and ")
            ),
        ),
    };
    // What a product's page has to say its price in: what the feed says
    // it in, when that is one currency.
    let feed_in: Option<&str> = match said.as_slice() {
        [one] => Some(one.as_str()),
        _ => None,
    };

    // Every address, as a shopper's browser asks for it.
    let left_out = addresses.len().saturating_sub(MAX_ADDRESSES);
    addresses.truncate(MAX_ADDRESSES);
    let refused = if checker.allow_private_hosts {
        None
    } else {
        crate::net::check_public_url(&shop.storefront_url)
            .await
            .err()
    };
    let (reached, prices, stock, wording) = match refused {
        Some(err) => {
            tracing::debug!(tenant = %tenant_id, %err, "a storefront's address is not read");
            let why = "The storefront's address is not one timada may read: it has to be on the internet.";
            (
                line(MARKET_ADDRESSES, false, why),
                line(MARKET_PRICES, false, why),
                line(MARKET_STOCK, false, why),
                line(MARKET_LANGUAGE, false, why),
            )
        }
        None => {
            let asked = addresses.len();
            let mut reading = futures_util::stream::iter(addresses)
                .map(|(url, product)| async move {
                    let answer = checker.fetch(&url, product.is_some()).await;
                    (url, product, answer)
                })
                .buffer_unordered(AT_ONCE);
            let until = tokio::time::Instant::now() + checker.total;
            let mut answers: Vec<(String, Option<bool>, Answer)> = Vec::with_capacity(asked);
            while let Ok(Some(answer)) = tokio::time::timeout_at(until, reading.next()).await {
                answers.push(answer);
            }
            drop(reading);
            let all = answers.len();
            // What was not read: past the most a check takes, and past
            // the time it has.
            let unread = match (left_out, asked - all) {
                (0, 0) => String::new(),
                (over, 0) => format!("; {over} more were not read"),
                (over, late) => format!(
                    "; {} more were not read, {late} of them for lack of time (a check reads for {} seconds)",
                    over + late,
                    checker.total.as_secs()
                ),
            };
            let mut lost: Vec<String> = answers
                .iter()
                .filter_map(|(url, _, answer)| match answer {
                    Ok((200, _)) => None,
                    Ok((status, _)) => {
                        Some(format!("{} ({status})", path_of(url, &shop.storefront_url)))
                    }
                    Err(why) => Some(format!("{} ({why})", path_of(url, &shop.storefront_url))),
                })
                .collect();
            lost.sort();
            // A host that turns timada away, not a page that is missing.
            let turned_away = answers
                .iter()
                .filter(|(_, _, answer)| matches!(answer, Ok((403 | 429, _))))
                .count();
            let reached = if asked == 0 {
                line(MARKET_ADDRESSES, false, "The feed names no address.")
            } else if all == 0 {
                line(
                    MARKET_ADDRESSES,
                    false,
                    format!(
                        "None of the {asked} addresses answered in the {} seconds a check reads for.",
                        checker.total.as_secs()
                    ),
                )
            } else if lost.is_empty() {
                line(
                    MARKET_ADDRESSES,
                    true,
                    format!(
                        "All {all} addresses answer ({products} products, {categories} categories){unread}."
                    ),
                )
            } else {
                line(
                    MARKET_ADDRESSES,
                    false,
                    format!(
                        "{} of {all} addresses do not answer: {}{unread}.{}",
                        lost.len(),
                        listed(&lost),
                        if turned_away > 0 {
                            " The storefront's host refuses timada's requests (403, 429): a shopper may be answered where the check is not."
                        } else {
                            ""
                        }
                    ),
                )
            };
            // What the product pages that answered say their price in.
            let mut shown: BTreeSet<String> = BTreeSet::new();
            let mut wrong: Vec<String> = Vec::new();
            for (url, _, answer) in &answers {
                if let Ok((
                    200,
                    Some(Said {
                        currency: Some(currency),
                        ..
                    }),
                )) = answer
                {
                    if feed_in.is_some_and(|feed_in| feed_in != currency) {
                        wrong.push(path_of(url, &shop.storefront_url).to_owned());
                    }
                    shown.insert(currency.clone());
                }
            }
            wrong.sort();
            let shown: Vec<String> = shown.into_iter().collect();
            let prices = match (shown.as_slice(), feed_in) {
                ([], _) => line(
                    MARKET_PRICES,
                    true,
                    "No product page says which currency its price is in: nothing to hold against the feed's.",
                ),
                (_, Some(feed_in)) if !wrong.is_empty() => line(
                    MARKET_PRICES,
                    false,
                    format!(
                        "{} product pages do not say their price in {feed_in}, as the feed does: {}.",
                        wrong.len(),
                        listed(&wrong)
                    ),
                ),
                ([one], _) => line(
                    MARKET_PRICES,
                    true,
                    format!("The product pages say their prices in {one}."),
                ),
                (several, _) => line(
                    MARKET_PRICES,
                    false,
                    format!(
                        "The product pages say their prices in {}.",
                        several.join(" and ")
                    ),
                ),
            };
            // What the product pages that answered offer, against what
            // the feed says is in stock.
            let mut told = 0usize;
            let mut apart: Vec<String> = Vec::new();
            // The language they say they are worded in, against the feed's.
            let mut languages: BTreeSet<String> = BTreeSet::new();
            let mut elsewhere: Vec<String> = Vec::new();
            for (url, listed, answer) in &answers {
                let (Some(listed), Ok((200, Some(said)))) = (listed, answer) else {
                    continue;
                };
                let path = path_of(url, &shop.storefront_url);
                if let Some(offered) = said.in_stock {
                    told += 1;
                    match (listed, offered) {
                        (true, false) => {
                            apart.push(format!(
                                "{path} (in stock in the feed, sold out on the page)"
                            ));
                        }
                        (false, true) => {
                            apart.push(format!(
                                "{path} (sold out in the feed, offered on the page)"
                            ));
                        }
                        _ => {}
                    }
                }
                // The country's own wording (`en-GB`) is the feed's
                // language: only the language itself is held against it.
                if let Some((written, spoken)) = said
                    .language
                    .as_ref()
                    .and_then(|tag| Some((tag, timada_core::primary_language(tag)?)))
                {
                    if spoken != worded_in {
                        elsewhere.push(format!("{path} ({written})"));
                    }
                    languages.insert(spoken);
                }
            }
            apart.sort();
            elsewhere.sort();
            let stock = if told == 0 {
                line(
                    MARKET_STOCK,
                    true,
                    "No product page says whether it is in stock: nothing to hold against the feed's.",
                )
            } else if apart.is_empty() {
                line(
                    MARKET_STOCK,
                    true,
                    "The product pages offer what the feed says is in stock, and nothing it says is sold out.",
                )
            } else {
                line(
                    MARKET_STOCK,
                    false,
                    format!(
                        "{} of {told} product pages do not say what the feed says of their stock: {}.",
                        apart.len(),
                        listed(&apart)
                    ),
                )
            };
            let wording = if languages.is_empty() {
                line(
                    MARKET_LANGUAGE,
                    true,
                    "No product page says which language it is worded in: nothing to hold against the feed's.",
                )
            } else if elsewhere.is_empty() {
                line(
                    MARKET_LANGUAGE,
                    true,
                    format!("The product pages are worded in {worded_in}, as the feed is."),
                )
            } else {
                line(
                    MARKET_LANGUAGE,
                    false,
                    format!(
                        "{} product pages are not worded in {worded_in}, as the feed is: {}.",
                        elsewhere.len(),
                        listed(&elsewhere)
                    ),
                )
            };
            (reached, prices, stock, wording)
        }
    };
    Ok(vec![
        feed, currency, delivery, payments, reached, prices, stock, wording,
    ])
}

/// The store, the read models, what fetches the storefronts and the
/// node's name, which its claims are made under.
#[derive(Clone)]
struct Parts {
    store: Executor,
    db: Db,
    checker: Arc<Checker>,
    node: String,
    /// Whether it makes the checks a deployment asks for, or the ones
    /// people do.
    release: bool,
}

/// Asks, for `actor`, for the market of `country` to be checked
/// (`timada_launch`'s `request_market_check`), unless it is the country the
/// shop started in: that one's path is the shop's own, which has no such
/// step and shows no answer.
pub async fn ask(
    store: &Executor,
    tenant_id: &str,
    actor: &str,
    country: &str,
    now: u64,
) -> Result<(), timada_launch::LaunchError> {
    let home = crate::campaigns::home_country(store, tenant_id).await?;
    if timada_launch::normalize_country(country).as_deref() == Some(home.as_str()) {
        return Err(timada_launch::LaunchError::MarketCheckAtHome);
    }
    timada_launch::Command::new(store.clone(), tenant_id)
        .request_market_check(actor, country, now)
        .await
}

/// Checks a country's market when a member or an agent asks for it, and
/// records what was found. A saga: it follows the node's own work group, in
/// every shop. `node` names this node among the ones that hear the same
/// askings ([`crate::cluster::node_name`]).
///
/// The checks a deployment asks for are [`release_subscription`]'s: a shop
/// open to twenty countries has twenty of them, a minute each at worst, one
/// after the other, and nobody waits on them, where a member who clicked
/// waits on theirs.
pub fn subscription<E: evento::Executor>(
    store: Executor,
    db: Db,
    checker: Arc<Checker>,
    node: String,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts {
            store,
            db,
            checker,
            node,
            release: false,
        })
        .handler(on_market_check_requested())
        .retry(5)
}

/// Asks for the checks of a shop's markets once its new storefront settled,
/// and makes them, as [`subscription`] makes the ones people ask for.
pub fn release_subscription<E: evento::Executor>(
    store: Executor,
    db: Db,
    checker: Arc<Checker>,
    node: String,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(RELEASE_SUBSCRIPTION)
        .data(Parts {
            store,
            db,
            checker,
            node,
            release: true,
        })
        .handler(on_market_check_requested())
        .handler(on_build_settled())
        .retry(5)
}

/// A new storefront of a shop was deployed and has had the time to take the
/// place of the one before: it is the one that answers, and a shop rebuilt
/// from a later template may answer other addresses, other currencies,
/// other texts. The check of each country it was made for before is asked
/// for again (#1222). Every node hears it; a check asked for since is not
/// asked again (`timada_launch`'s `request_release_check`).
#[evento::subscription]
async fn on_build_settled<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<BuildSettled>,
) -> anyhow::Result<()> {
    // The first build a shop states is no deployment: the dashboard only
    // learns which one runs.
    if event.data.previous.is_empty() {
        return Ok(());
    }
    let parts: Parts = context.extract();
    let settled_ms = event.timestamp * 1000 + u64::from(event.timestamp_subsec);
    check_again(&parts.store, &event.tenant, settled_ms).await
}

/// Asks for the check of each country the shop `tenant_id` sells in, by
/// name of a shipping method, and whose market was checked before, for the storefront that has been alone to
/// answer since `since_ms` (unix milliseconds).
pub(crate) async fn check_again(
    store: &Executor,
    tenant_id: &str,
    since_ms: u64,
) -> anyhow::Result<()> {
    let launches = timada_launch::Command::new(store.clone(), tenant_id);
    // One the shop only has a study for is sold in by nobody: every line of
    // its check fails, and the members would be mailed it each time.
    for country in crate::launch_path::country::delivered_to(store, tenant_id).await? {
        match launches
            .request_release_check(&country, since_ms, crate::auth::now())
            .await
        {
            Ok(true) => {
                tracing::info!(tenant = %tenant_id, %country, "a market is checked again: a new storefront was deployed");
            }
            Ok(false) => {}
            Err(err) if err.is_store_fault() => return Err(err.into()),
            Err(err) => {
                tracing::warn!(tenant = %tenant_id, %country, %err, "a market check was not asked for again");
            }
        }
    }
    Ok(())
}

#[evento::subscription]
async fn on_market_check_requested<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<MarketCheckRequested>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    if parts.release != (event.data.requested_by == timada_launch::RELEASE_ACTOR) {
        return Ok(());
    }
    run(
        &parts.store,
        &parts.db,
        (&parts.checker, &parts.node),
        &event.tenant,
        &event.data.country,
    )
    .await
}

/// Answers the check asked for of `country` in the shop `tenant_id`, when
/// it is still waited on and this node (`node`) is the one that claimed
/// it. While another node holds the claim, its answer is waited for; a
/// claim that lapses with nothing recorded is taken over.
pub(crate) async fn run(
    store: &Executor,
    db: &Db,
    (checker, node): (&Checker, &str),
    tenant_id: &str,
    country: &str,
) -> anyhow::Result<()> {
    let launches = timada_launch::Command::new(store.clone(), tenant_id);
    let waited = async || -> anyhow::Result<bool> {
        Ok(launches
            .load_country_launch(country)
            .await?
            .is_some_and(|launch| launch.market_asked.is_some()))
    };
    loop {
        // Answered already, by this node before a retry or by another.
        if !waited().await? {
            return Ok(());
        }
        let claimant = timada_core::Claimant {
            node,
            now: crate::auth::now(),
        };
        if launches.claim_market_check(country, claimant).await? {
            // Read again: the node whose claim lapsed may have answered
            // between the read above and this claim.
            if !waited().await? {
                return Ok(());
            }
            break;
        }
        tokio::time::sleep(CLAIM_LOOK).await;
    }
    let Some(tenant) = timada_tenancy::Command(store.clone())
        .load_tenant(tenant_id)
        .await?
    else {
        return Ok(());
    };
    let lines = check(store, db, checker, &tenant, country).await?;
    let passed = lines.iter().all(|(_, holds, _)| *holds);
    match launches.record_market_check(country, lines).await {
        Ok(_) => {
            tracing::info!(tenant = %tenant_id, %country, passed, "a market was checked");
            Ok(())
        }
        Err(err) if err.is_store_fault() => Err(err.into()),
        Err(err) => {
            tracing::warn!(tenant = %tenant_id, %country, %err, "a market check was not recorded");
            Ok(())
        }
    }
}

pub mod notices;

#[cfg(test)]
mod tests;
