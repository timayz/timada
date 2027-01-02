//! The campaigns timada creates in a shop's Google Ads account, country by
//! country: a Shopping campaign, an ad group a category, that shows the
//! country's own feed, and a small Search campaign on the shop's own name,
//! written in the country's language. One Google Ads account holds them
//! all (its conversion history serves every country); each has its own
//! daily budget, its own bids and its own pause, so a country that starts
//! is not paid for by the others, nor hidden behind them.
//!
//! A shop's first campaigns were made one for all its countries. One of
//! those keeps its history and stands as the campaign of the shop's home
//! country ([`home_country`]), or of the first country it shows in when
//! it does not show at home; when another country gets its own
//! campaign, it is asked to stop showing there (`LeaveRequested`), so the
//! two never share a country. Wherever it shows, it is the shop's first
//! campaign ([`held_first`]): the shop's checkpoints and the end of its
//! launch path are its own.
//!
//! Nothing is sent to Google Ads by itself. A member fills a campaign's
//! settings on its page; they are prepared as a proposal
//! ([`crate::proposals`]), which a member reads whole, edits and approves.
//! Only then does the saga that applies proposals call [`create`], under
//! the name of the member who approved.
//!
//! Google Ads takes a campaign whole or not at all (one request), and
//! knows it by its name: before creating, [`create`] looks for a campaign
//! of that name in the account, and records the one it finds in place of
//! making a second. So an approval a node stopped on between Google's
//! answer and the record ends with one campaign. The look does not keep
//! two nodes that hear the approval at once from each creating one: only
//! one of them is here, the one that claimed the approval
//! ([`crate::proposals::apply`]). Should two get here all the same (a
//! claim that lapsed while Google Ads was answering), Google Ads refuses
//! the second for its name, and that refusal is read as « it is there »:
//! the campaign is looked for again and recorded.
//!
//! A country whose Shopping campaign runs may have a Demand Gen campaign
//! beside it: the same feed, shown by Google where people are not
//! searching, to the people it takes for likely buyers. It needs what a
//! Shopping campaign does not, an ad of its own (one headline, one
//! description, the name it is signed with, written in the country's
//! language) and a square logo: the shop's logo of its mails, set on a
//! white square ([`square_logo`]). Google sets its bids, so no tuning
//! round reads it; its cost is counted with the country's, as any
//! campaign's.
//!
//! A campaign created paused is set running by a member:
//! `LiveRequested` is the intent, and [`subscription`] tells Google Ads,
//! then records since when it runs. One set running at Google Ads itself is
//! noticed by the daily read ([`note_shown`]), on the first day it showed
//! an ad. A running one is paused the same way (`PauseRequested`), and
//! stays paused: the days before its pause, which the daily read goes on
//! asking about, do not set it running again.

use std::collections::BTreeMap;
use std::time::Duration;

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_catalog::CategoryRow;
use timada_google::aggregator::{CampaignAdGroup, LeaveRequested, LiveRequested, PauseRequested};
use timada_google::{
    ACCESS_ADS, ACCESS_MERCHANT_CENTER, AdsAccount, CAMPAIGN_AD_GROUPS, CAMPAIGN_BID,
    CAMPAIGN_BRAND, CAMPAIGN_BUSINESS_NAME, CAMPAIGN_COUNTRY, CAMPAIGN_DAILY_BUDGET,
    CAMPAIGN_DEMAND, CAMPAIGN_DESCRIPTION, CAMPAIGN_DESCRIPTIONS, CAMPAIGN_FEED_LABEL,
    CAMPAIGN_HEADLINE, CAMPAIGN_HEADLINES, CAMPAIGN_KEYWORDS, CAMPAIGN_LANGUAGE, CAMPAIGN_NAME,
    CAMPAIGN_PHONE, CAMPAIGN_SHOPPING, CAMPAIGN_START, CAMPAIGN_TABLET, CampaignPlan,
    CampaignState, ConnectionState, CreatedCampaign, DEFAULT_BID, DEFAULT_PHONE, DEFAULT_TABLET,
    GOOGLE_ACTOR, GoogleError, MAX_AD_DESCRIPTION_LEN, MAX_ADS_NAME_LEN, MAX_BUSINESS_NAME_LEN,
    MAX_CAMPAIGN_AD_GROUPS, MAX_DEMAND_HEADLINE_LEN, MAX_HEADLINE_LEN, MIN_LOGO_SIDE, START_PAUSED,
    ad_group_line, campaign_of_subject, campaign_subject, geo_target_of, language_constant_of,
    normalize_ad_address, plan_of,
};
use timada_proposals::{KIND_ADS_CAMPAIGN, MAX_REASON_LEN, ProposalState, waiting_about};

use crate::cluster::Executor;
use crate::db::Db;
use crate::google::{CampaignContext, FoundCampaign, Google, GoogleFault};
use crate::media::Media;
use crate::proposals::Draft;

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/ads-campaigns";

/// What prepares a campaign's proposal.
pub const SOURCE: &str = "first campaign";

/// How long Google Ads is waited for between two tries of a call it could
/// not answer.
pub(crate) const RETRY_AFTER: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(4)];

/// The Google connections of the platform.
type Connections = timada_google::Command<Executor>;

fn connections(store: Executor) -> Connections {
    timada_google::Command(store)
}

/// A kind of campaign's name for a person.
pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        CAMPAIGN_SHOPPING => "Shopping campaign",
        CAMPAIGN_BRAND => "Search campaign on the shop's name",
        timada_google::CAMPAIGN_WINNERS => "Campaign for the products that sell",
        CAMPAIGN_DEMAND => "Demand Gen campaign",
        _ => "Campaign",
    }
}

/// A setting's name for a person.
pub fn field_label(field: &str) -> &'static str {
    match field {
        CAMPAIGN_NAME => "Campaign name",
        CAMPAIGN_DAILY_BUDGET => "Daily budget",
        CAMPAIGN_BID => "Starting bid",
        CAMPAIGN_COUNTRY => "Country",
        CAMPAIGN_FEED_LABEL => "Feed label",
        CAMPAIGN_LANGUAGE => "Language",
        CAMPAIGN_PHONE => "Phones, in %",
        CAMPAIGN_TABLET => "Tablets, in %",
        CAMPAIGN_START => "Starts",
        CAMPAIGN_AD_GROUPS => "Ad groups",
        CAMPAIGN_KEYWORDS => "Searches",
        timada_google::CAMPAIGN_PRODUCTS => "Products",
        CAMPAIGN_HEADLINES => "Headlines",
        CAMPAIGN_DESCRIPTIONS => "Descriptions",
        CAMPAIGN_HEADLINE => "Headline",
        CAMPAIGN_DESCRIPTION => "Description",
        CAMPAIGN_BUSINESS_NAME => "Name the ad is signed with",
        _ => "Setting",
    }
}

/// Whether a setting is a text of several lines.
pub fn is_long(field: &str) -> bool {
    matches!(
        field,
        CAMPAIGN_AD_GROUPS
            | CAMPAIGN_KEYWORDS
            | CAMPAIGN_HEADLINES
            | CAMPAIGN_DESCRIPTIONS
            | timada_google::CAMPAIGN_PRODUCTS
    )
}

/// The shop's home country: where the company it sells as is, France for
/// one that has not said. The campaign made before each country had its
/// own stands as this country's.
pub async fn home_country(store: &Executor, tenant_id: &str) -> anyhow::Result<String> {
    let tenancy = timada_tenancy::Command(store.clone());
    let company = match tenancy.load_tenant_any(tenant_id).await? {
        Some(tenant) => tenancy.load_company_of(&tenant).await?,
        None => None,
    };
    Ok(company
        .and_then(|company| company.identity)
        .map(|identity| identity.country.trim().to_ascii_uppercase())
        .filter(|country| geo_target_of(country).is_some())
        .unwrap_or_else(|| timada_invoicing::tax::SELLER_COUNTRY.to_owned()))
}

/// The countries the shop sells in that Google Ads is told by here: the
/// ones its shipping methods name, its home country first.
pub async fn countries_of(store: &Executor, tenant_id: &str) -> anyhow::Result<Vec<String>> {
    let home = home_country(store, tenant_id).await?;
    let mut countries: Vec<String> = Vec::new();
    for method in timada_orders::Command::new(store.clone(), tenant_id)
        .shipping_methods()
        .await?
    {
        for country in method.countries {
            if geo_target_of(&country).is_some() && !countries.contains(&country) {
                countries.push(country);
            }
        }
    }
    countries.sort_by_key(|country| (*country != home, country.clone()));
    Ok(countries)
}

/// The Google Ads account the shop's connection names now.
async fn account_of(store: &Executor, tenant_id: &str) -> anyhow::Result<Option<AdsAccount>> {
    Ok(connections(store.clone())
        .load_connection(tenant_id)
        .await?
        .and_then(|connection| connection.ads))
}

/// The shop's campaign of `kind` in `country`, in the Google Ads account
/// its connection names now; `None` before one was created there. A
/// campaign of an account the shop left is not the shop's any more.
pub async fn held(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    country: &str,
) -> anyhow::Result<Option<CampaignState>> {
    let home = home_country(store, tenant_id).await?;
    let Some(campaign) = connections(store.clone())
        .load_campaign(tenant_id, kind, country, &home)
        .await?
    else {
        return Ok(None);
    };
    let account = account_of(store, tenant_id).await?;
    Ok(Some(campaign).filter(|campaign| {
        account.is_some_and(|account| account.customer_id == campaign.customer_id)
    }))
}

/// Where a brand ad in `language` shown in `country` leads: the shop's
/// address, under the language worded for that country when the shop has
/// it (`/en-gb`), else under the language, but for the main one and for a
/// language the shop has no address in alone, whose ad leads to the shop's
/// own address rather than to one that is not there.
///
/// An address that is not the country's own names the country
/// (`?country=GB`), as the links of the country's feed do, unless it is
/// the one the shop started in (`home`): a country priced apart is shown
/// its prices from the first page, not the shop's own (#1118).
fn brand_address(
    address: &str,
    languages: Option<&timada_pages::ShopLanguages>,
    language: &str,
    (country, home): (&str, &str),
) -> String {
    let named = |address: String| {
        if country == home {
            address
        } else {
            format!("{address}?country={country}")
        }
    };
    let Some(languages) = languages else {
        return named(address.to_owned());
    };
    let theirs = format!("{language}-{}", country.to_ascii_lowercase());
    if languages.countries.contains(&theirs) {
        // The address says the country.
        return format!("{}/{theirs}", address.trim_end_matches('/'));
    }
    if languages.main == language || !languages.others.iter().any(|other| other == language) {
        return named(address.to_owned());
    }
    named(format!("{}/{language}", address.trim_end_matches('/')))
}

/// Where the shop would send, today, the ad in `language` of a campaign on
/// its name or of a Demand Gen campaign shown in `country`
/// ([`brand_address`]); `None` for a shop that has no address. What an ad
/// is created with, and what one made earlier is compared with since
/// ([`address`]).
pub async fn address_today(
    store: &Executor,
    tenant_id: &str,
    language: &str,
    country: &str,
) -> anyhow::Result<Option<String>> {
    let Some(address) = timada_orders::Command::new(store.clone(), tenant_id)
        .storefront_address()
        .await?
    else {
        return Ok(None);
    };
    // The shop's pages in the ad's language: under its two letters, but
    // for the main one; and the ones worded for the ad's country
    // (`/en-gb`), when the shop has them.
    let languages = timada_pages::Command::new(store.clone(), tenant_id)
        .languages()
        .await?;
    let home = home_country(store, tenant_id).await?;
    Ok(Some(brand_address(
        &address,
        languages.as_ref(),
        language,
        (country, &home),
    )))
}

/// The shop's first campaign of `kind`, in the Google Ads account its
/// connection names now: the one its own checkpoints count from, and the
/// last steps of its launch path wait for.
///
/// It is the campaign made before each country had its own, wherever it
/// shows (a French company whose one campaign shows in Germany alone
/// still has a first campaign); for a shop that has none of those, its
/// home country's; and for a shop that delivers nowhere at home, the
/// first it created, in whichever country.
pub async fn held_first(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
) -> anyhow::Result<Option<CampaignState>> {
    let Some(account) = account_of(store, tenant_id).await? else {
        return Ok(None);
    };
    let ours = |campaign: &CampaignState| campaign.customer_id == account.customer_id;
    let connections = connections(store.clone());
    if let Some(first) = connections
        .load_first_campaign(tenant_id, kind)
        .await?
        .filter(ours)
    {
        return Ok(Some(first));
    }
    let home = home_country(store, tenant_id).await?;
    if let Some(at_home) = held(store, tenant_id, kind, &home).await? {
        return Ok(Some(at_home));
    }
    // A campaign at home is still to come, for a shop that delivers there.
    if countries_of(store, tenant_id).await?.contains(&home) {
        return Ok(None);
    }
    Ok(connections
        .load_campaigns(tenant_id)
        .await?
        .into_iter()
        .filter(|campaign| campaign.kind == kind && ours(campaign))
        .min_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id))))
}

/// Every campaign of the shop in the Google Ads account its connection
/// names now, each with the country it stands for.
pub async fn held_all(
    store: &Executor,
    tenant_id: &str,
) -> anyhow::Result<Vec<(String, CampaignState)>> {
    let Some(account) = account_of(store, tenant_id).await? else {
        return Ok(Vec::new());
    };
    let home = home_country(store, tenant_id).await?;
    Ok(connections(store.clone())
        .load_campaigns(tenant_id)
        .await?
        .into_iter()
        .filter(|campaign| campaign.customer_id == account.customer_id)
        .map(|campaign| (campaign.stands_for(&home).to_owned(), campaign))
        .collect())
}

/// The languages `country` reads, the one most read first; none for a
/// country nothing is known of.
pub fn spoken_in(country: &str) -> &'static [&'static str] {
    match country {
        "FR" | "MC" | "GP" | "MQ" | "RE" | "SN" | "CI" | "CM" | "TN" | "MA" | "DZ" => &["fr"],
        "BE" => &["nl", "fr", "de"],
        "LU" => &["fr", "de"],
        "CH" => &["de", "fr", "it"],
        "DE" | "AT" | "LI" => &["de"],
        "NL" => &["nl"],
        "IT" => &["it"],
        "ES" | "MX" | "AR" | "CL" | "CO" | "PE" => &["es"],
        "PT" | "BR" => &["pt"],
        "CA" => &["en", "fr"],
        "GB" | "IE" | "US" | "AU" | "NZ" | "SG" | "ZA" | "IN" | "MT" => &["en"],
        "SE" => &["sv"],
        "DK" => &["da"],
        "FI" => &["fi"],
        "NO" => &["no"],
        "PL" => &["pl"],
        _ => &[],
    }
}

/// The language a country's ads are written in, when the shop's pages are
/// read in it: the first of the country's own languages the shop has, the
/// shop's main one otherwise. A shop that never chose its languages
/// (`main` empty) is taken to speak the country's, English when none is
/// known.
pub fn language_for(country: &str, main: &str, others: &[String]) -> String {
    let spoken = spoken_in(country);
    spoken
        .iter()
        .find(|language| {
            main.is_empty() || **language == main || others.iter().any(|other| other == *language)
        })
        .map(|language| (*language).to_owned())
        .or_else(|| (!main.is_empty()).then(|| main.to_owned()))
        .unwrap_or_else(|| "en".to_owned())
}

/// What the ad of a campaign on the shop's name says to start with, in
/// `language`: two headlines beside the shop's name, then two
/// descriptions. English for a language no text is kept in.
pub fn brand_texts(language: &str, shop: &str) -> (Vec<String>, Vec<String>) {
    let (official, order, is_official, delivered) = match language {
        "fr" => (
            "Boutique officielle",
            "Commandez en ligne",
            "la boutique officielle.",
            "Commandez en ligne, livraison à domicile.",
        ),
        "de" => (
            "Offizieller Shop",
            "Online bestellen",
            "der offizielle Shop.",
            "Online bestellen, Lieferung nach Hause.",
        ),
        "nl" => (
            "Officiële winkel",
            "Bestel online",
            "de officiële winkel.",
            "Bestel online, thuisbezorgd.",
        ),
        "it" => (
            "Negozio ufficiale",
            "Ordina online",
            "il negozio ufficiale.",
            "Ordina online, consegna a domicilio.",
        ),
        "es" => (
            "Tienda oficial",
            "Compra online",
            "la tienda oficial.",
            "Compra online, entrega a domicilio.",
        ),
        _ => (
            "Official shop",
            "Order online",
            "the official shop.",
            "Order online, delivered to your door.",
        ),
    };
    // French sets a space before a colon.
    let colon = if language == "fr" { " :" } else { ":" };
    (
        vec![
            cut(shop, MAX_HEADLINE_LEN),
            official.to_owned(),
            order.to_owned(),
        ],
        vec![
            cut(
                &format!("{shop}{colon} {is_official}"),
                MAX_AD_DESCRIPTION_LEN,
            ),
            delivered.to_owned(),
        ],
    )
}

/// What the ad of a Demand Gen campaign says to start with, in
/// `language`: its headline, then its description. English for a language
/// no text is kept in.
pub fn demand_texts(language: &str, shop: &str) -> (String, String) {
    let (headline, description) = match language {
        "fr" => (
            "Découvrez notre sélection",
            "Commandez en ligne, livraison à domicile.",
        ),
        "de" => (
            "Entdecken Sie unsere Auswahl",
            "Online bestellen, Lieferung nach Hause.",
        ),
        "nl" => ("Ontdek onze selectie", "Bestel online, thuisbezorgd."),
        "it" => (
            "Scopri la nostra selezione",
            "Ordina online, consegna a domicilio.",
        ),
        "es" => (
            "Descubre nuestra selección",
            "Compra online, entrega a domicilio.",
        ),
        _ => (
            "Discover our selection",
            "Order online, delivered to your door.",
        ),
    };
    // French sets a space before a colon.
    let colon = if language == "fr" { " :" } else { ":" };
    (
        cut(headline, MAX_DEMAND_HEADLINE_LEN),
        cut(
            &format!("{shop}{colon} {description}"),
            MAX_AD_DESCRIPTION_LEN,
        ),
    )
}

/// Why the shop's logo cannot sign an ad; `None` for one that can. Google
/// Ads takes a square of [`MIN_LOGO_SIDE`] pixels at least: the logo is
/// set on a white square, so only its size counts.
fn logo_missing(tenant: &timada_tenancy::TenantState) -> Option<String> {
    let logo = tenant
        .mail_branding
        .as_ref()
        .and_then(|branding| branding.logo.as_ref());
    match logo {
        None => Some(
            "Give the shop a logo, on the page of its mails' look: the ad is signed with it."
                .to_owned(),
        ),
        Some(logo) if logo.picture.width.max(logo.picture.height) < MIN_LOGO_SIDE => Some(format!(
            "The shop's logo is smaller than {MIN_LOGO_SIDE} pixels: Google Ads takes none so small. Give a larger one, on the page of its mails' look."
        )),
        Some(_) => None,
    }
}

/// `picture` (in any format the shop keeps) as Google Ads takes a logo: a
/// PNG, square, the picture whole in its middle on white.
pub fn square_logo(picture: &[u8]) -> anyhow::Result<Vec<u8>> {
    let logo = image::load_from_memory(picture)?.to_rgba8();
    let side = logo.width().max(logo.height());
    anyhow::ensure!(side >= MIN_LOGO_SIDE, "a logo of {side} pixels");
    let mut square = image::RgbaImage::from_pixel(side, side, image::Rgba([255, 255, 255, 255]));
    image::imageops::overlay(
        &mut square,
        &logo,
        i64::from((side - logo.width()) / 2),
        i64::from((side - logo.height()) / 2),
    );
    let mut out = std::io::Cursor::new(Vec::new());
    square.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// The shop's logo as a Demand Gen ad takes it, or why there is none for
/// the member to read.
async fn logo_of(
    store: &Executor,
    media: Option<&Media>,
    tenant_id: &str,
) -> anyhow::Result<Result<Vec<u8>, String>> {
    let tenant = timada_tenancy::Command(store.clone())
        .load_tenant_any(tenant_id)
        .await?;
    let Some(logo) = tenant
        .and_then(|tenant| tenant.mail_branding)
        .and_then(|branding| branding.logo)
    else {
        return Ok(Err(
            "The shop has no logo any more to sign the ad with.".to_owned()
        ));
    };
    let Some(media) = media else {
        return Ok(Err(
            "This server holds no pictures to read the shop's logo from.".to_owned(),
        ));
    };
    let Some(held) = media
        .read(tenant_id, timada_core::Rendition::Page, &logo.id)
        .await?
    else {
        return Ok(Err(
            "The shop's logo is not on this server yet. Nothing was changed: prepare it again."
                .to_owned(),
        ));
    };
    let squared = tokio::task::spawn_blocking(move || square_logo(&held.bytes)).await?;
    Ok(squared.map_err(|err| format!("The shop's logo cannot sign an ad ({err}).")))
}

/// What a campaign that shows the country's feed asks of Merchant Center
/// there.
async fn products_check(
    db: &Db,
    connection: Option<&ConnectionState>,
    tenant_id: &str,
    country: &str,
) -> anyhow::Result<Check> {
    let merchant = connection
        .filter(|connection| connection.reads(ACCESS_MERCHANT_CENTER))
        .and_then(|connection| connection.merchant.clone());
    let standing = match &merchant {
        Some(merchant) => {
            crate::merchant_standing::standing(db, tenant_id, &merchant.account_id, Some(country))
                .await?
        }
        None => None,
    };
    Ok(Check::of(
        "products",
        "Merchant Center accepts every product there",
        match (&merchant, &standing) {
            (None, _) => Some(
                "Connect Google with Merchant Center turned on, and choose the shop's Merchant Center account."
                    .to_owned(),
            ),
            (_, None) => {
                Some("Merchant Center was not read yet: its page says when it will be.".to_owned())
            }
            (_, Some(standing)) if !standing.all_accepted_for_ads() => Some(format!(
                "Merchant Center does not accept every product for Shopping ads in {country} yet: {} refused, {} still looked at, {} not sent there.",
                standing.ads.refused, standing.ads.pending, standing.ads.absent
            )),
            _ => None,
        },
    ))
}

/// One thing a campaign waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// What a test finds it by.
    pub key: &'static str,
    pub label: &'static str,
    pub met: bool,
    /// What is missing, for the merchant; empty once met.
    pub missing: String,
}

impl Check {
    fn of(key: &'static str, label: &'static str, missing: Option<String>) -> Self {
        Self {
            key,
            label,
            met: missing.is_none(),
            missing: missing.unwrap_or_default(),
        }
    }
}

/// What preparing a campaign is given: whether the shop is ready, and what
/// its form starts from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ready {
    pub checks: Vec<Check>,
    /// The account's currency, for the amounts.
    pub currency: String,
    /// Each setting with the value its form starts from.
    pub defaults: Vec<(&'static str, String)>,
    /// The categories left out for being kept out of ads, by name.
    pub left_out: Vec<String>,
    /// How many categories came after the most a campaign takes.
    pub over: usize,
}

impl Ready {
    /// Whether nothing is missing.
    pub fn is_ready(&self) -> bool {
        self.checks.iter().all(|check| check.met)
    }
}

/// The ad groups of a first campaign: the shop's categories that shoppers
/// see, hold products and are not kept out of ads, in the order of the
/// tree. A category under another is named with it, so no two ad groups
/// share a name. Then the names of the ones kept out.
pub fn ad_groups_of(categories: &[CategoryRow]) -> (Vec<(String, String)>, Vec<String>) {
    let live: BTreeMap<&str, &CategoryRow> = categories
        .iter()
        .filter(|category| !category.archived)
        .map(|category| (category.id.as_str(), category))
        .collect();
    let mut groups: Vec<(String, String)> = Vec::new();
    let mut left_out = Vec::new();
    for category in categories {
        if category.archived || category.draft || category.product_count == 0 {
            continue;
        }
        let mut name = category.name.clone();
        let mut above = category.parent_id.as_deref();
        // A tree is two or three deep; a loop in bad data ends here too.
        for _ in 0..8 {
            let Some(parent) = above.and_then(|id| live.get(id)) else {
                break;
            };
            name = format!("{} > {name}", parent.name);
            above = parent.parent_id.as_deref();
        }
        if category.out_of_ads {
            left_out.push(name);
            continue;
        }
        let mut name: String = name.chars().take(MAX_ADS_NAME_LEN).collect();
        // Two branches cut to the same name: told apart by a number.
        let mut n = 2;
        while groups
            .iter()
            .any(|(_, held)| held.eq_ignore_ascii_case(&name))
        {
            name = format!("{} ({n})", category.name);
            n += 1;
        }
        groups.push((category.id.clone(), name));
    }
    (groups, left_out)
}

/// A text cut to `max` characters at a word.
fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max).collect();
    // The cut fell between two words.
    if text.chars().nth(max).is_some_and(char::is_whitespace) {
        return cut;
    }
    match cut.rfind(' ') {
        Some(at) if at > max / 2 => cut[..at].trim_end().to_owned(),
        _ => cut,
    }
}

/// Whether the shop is ready for its campaign of `kind` in `country`, and
/// what the form to prepare it starts from. Read from what timada holds:
/// nothing is asked of Google.
pub async fn ready(
    store: &Executor,
    (db, rates): (&Db, &dyn crate::ecb::EuroRates),
    tenant: &timada_tenancy::TenantState,
    kind: &str,
    country: &str,
) -> anyhow::Result<Ready> {
    let tenant_id = tenant.id.as_str();
    let connection = connections(store.clone())
        .load_connection(tenant_id)
        .await?;
    let account = connection
        .as_ref()
        .filter(|connection| connection.reads(ACCESS_ADS))
        .and_then(|connection| connection.ads.clone());
    let mut checks = vec![Check::of(
        "account",
        "A Google Ads account is chosen",
        account.is_none().then(|| {
            "Connect Google with Google Ads turned on, and choose the shop's Google Ads account."
                .to_owned()
        }),
    )];
    let tag = timada_pages::Command::new(store.clone(), tenant_id)
        .load_google_tag()
        .await?
        .map(|tag| tag.settings);
    let counted = tag
        .as_ref()
        .is_some_and(|tag| tag.ads_id.is_some() && tag.purchase_label.is_some());
    checks.push(Check::of(
        "conversion",
        "The Google tag counts the sales",
        (!counted).then(|| {
            "Give the Google tag the shop's Google Ads id and the label of its purchase conversion: a campaign that cannot count its sales cannot be judged."
                .to_owned()
        }),
    ));
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let delivered = countries_of(store, tenant_id)
        .await?
        .iter()
        .any(|sold| sold == country);
    checks.push(Check::of(
        "country",
        "The shop delivers there",
        (!delivered).then(|| {
            format!(
                "No shipping method names {country}: a campaign shows where the shop delivers, and each country it delivers to has a feed."
            )
        }),
    ));
    let mut ready = Ready {
        currency: account
            .as_ref()
            .map(|account| account.currency.clone())
            .unwrap_or_default(),
        ..Ready::default()
    };
    let shared = |name: String, budget: &str| {
        vec![
            (CAMPAIGN_NAME, name),
            (CAMPAIGN_DAILY_BUDGET, budget.to_owned()),
            (CAMPAIGN_BID, DEFAULT_BID.to_owned()),
            (CAMPAIGN_COUNTRY, country.to_owned()),
        ]
    };
    match kind {
        CAMPAIGN_SHOPPING => {
            checks.push(products_check(db, connection.as_ref(), tenant_id, country).await?);
            let label = timada_catalog::Command::new(store.clone(), tenant_id)
                .load_feed_ads_label()
                .await?;
            checks.push(Check::of(
                "label",
                "The feed tells campaigns each product's category",
                label.is_none().then(|| {
                    "Choose the feed's label for campaigns, on the Shopping feed's page: the campaign makes an ad group a category from it."
                        .to_owned()
                }),
            ));
            let categories = timada_catalog::categories_of_tenant(db, tenant_id).await?;
            let (mut groups, left_out) = ad_groups_of(&categories);
            ready.over = groups.len().saturating_sub(MAX_CAMPAIGN_AD_GROUPS);
            groups.truncate(MAX_CAMPAIGN_AD_GROUPS);
            // What the launch path asks before ads start. Its feed step
            // reads the shop's home country: a product Merchant Center
            // refuses there does not hold back another country's
            // campaign, which waits for that country's own standing (the
            // check above, and the feed step of the country's path).
            let abroad = country != home_country(store, tenant_id).await?;
            let path = crate::launch_path::path(store, db, tenant).await?;
            let waits = if abroad {
                crate::launch_path::blocking_abroad(&path)
            } else {
                crate::launch_path::blocking(&path)
            };
            checks.push(Check::of(
                "launch",
                "The launch path's steps before ads hold",
                (!waits.is_empty()).then(|| {
                    format!(
                        "On the launch path, these do not hold yet: {}.",
                        waits.join("; ")
                    )
                }),
            ));
            // What opening a country asks before ads start there.
            if abroad {
                let abroad = Box::pin(crate::launch_path::country::country_path(
                    store,
                    (db, rates),
                    tenant,
                    country,
                ))
                .await?;
                let waits = crate::launch_path::blocking(&abroad.steps);
                checks.push(Check::of(
                    "country_path",
                    "The country's path steps before ads hold",
                    (!waits.is_empty()).then(|| {
                        format!(
                            "On the path for opening {country}, these do not hold yet: {}.",
                            waits.join("; ")
                        )
                    }),
                ));
            }
            checks.push(Check::of(
                "categories",
                "A category holds products to advertise",
                groups.is_empty().then(|| {
                    "No published category holds a product and is allowed in ads.".to_owned()
                }),
            ));
            ready.left_out = left_out;
            ready.defaults = shared(format!("Shopping · {} · {country}", tenant.name), "10.00");
            ready.defaults.extend([
                (CAMPAIGN_FEED_LABEL, country.to_owned()),
                (CAMPAIGN_PHONE, DEFAULT_PHONE.to_owned()),
                (CAMPAIGN_TABLET, DEFAULT_TABLET.to_owned()),
                (CAMPAIGN_START, START_PAUSED.to_owned()),
                (
                    CAMPAIGN_AD_GROUPS,
                    groups
                        .iter()
                        .map(|(id, name)| ad_group_line(id, name))
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
            ]);
        }
        CAMPAIGN_DEMAND => {
            // Google sets this campaign's bids from the sales it saw: the
            // country's Shopping campaign brings them first.
            let shopping = held(store, tenant_id, CAMPAIGN_SHOPPING, country).await?;
            checks.push(Check::of(
                "shopping",
                "The country's Shopping campaign runs",
                shopping
                    .is_none_or(|campaign| campaign.live_at.is_none())
                    .then(|| {
                        format!(
                            "Create {country}'s Shopping campaign and set it running first: Google sets a Demand Gen campaign's bids from the sales the account has counted, and a Shopping campaign brings them for less."
                        )
                    }),
            ));
            checks.push(products_check(db, connection.as_ref(), tenant_id, country).await?);
            let label = timada_catalog::Command::new(store.clone(), tenant_id)
                .load_feed_ads_label()
                .await?;
            checks.push(Check::of(
                "label",
                "The feed tells campaigns which products are kept out of ads",
                label.is_none().then(|| {
                    "Choose the feed's label for campaigns, on the Shopping feed's page: the campaign leaves out the products it marks as kept out of ads."
                        .to_owned()
                }),
            ));
            let address = orders.storefront_address().await?;
            checks.push(Check::of(
                "address",
                "The shop's address is known",
                address
                    .is_none()
                    .then(|| "Say where shoppers find the shop: the ad leads there.".to_owned()),
            ));
            checks.push(Check::of(
                "logo",
                "The shop has a logo to sign the ad with",
                logo_missing(tenant),
            ));
            let languages = timada_pages::Command::new(store.clone(), tenant_id)
                .languages()
                .await?;
            let language = match &languages {
                Some(languages) => {
                    language_for(country, &languages.main, &languages.spoken_for(country))
                }
                None => language_for(country, "", &[]),
            };
            checks.push(Check::of(
                "language",
                "Google Ads shows ads in the country's language",
                language_constant_of(&language).is_none().then(|| {
                    format!(
                        "The ad would be written in « {language} », which timada cannot tell Google Ads to show to."
                    )
                }),
            ));
            let (headline, description) = demand_texts(&language, &tenant.name);
            ready.defaults = vec![
                (
                    CAMPAIGN_NAME,
                    format!("Demand Gen · {} · {country}", tenant.name),
                ),
                (CAMPAIGN_DAILY_BUDGET, "20.00".to_owned()),
                (CAMPAIGN_COUNTRY, country.to_owned()),
                (
                    CAMPAIGN_FEED_LABEL,
                    held(store, tenant_id, CAMPAIGN_SHOPPING, country)
                        .await?
                        .map(|campaign| campaign.setting(CAMPAIGN_FEED_LABEL).to_owned())
                        .filter(|label| !label.is_empty())
                        .unwrap_or_else(|| country.to_owned()),
                ),
                (CAMPAIGN_LANGUAGE, language),
                (CAMPAIGN_START, START_PAUSED.to_owned()),
                (CAMPAIGN_HEADLINE, headline),
                (CAMPAIGN_DESCRIPTION, description),
                (
                    CAMPAIGN_BUSINESS_NAME,
                    cut(&tenant.name, MAX_BUSINESS_NAME_LEN),
                ),
            ];
        }
        _ => {
            let address = orders.storefront_address().await?;
            checks.push(Check::of(
                "address",
                "The shop's address is known",
                address
                    .is_none()
                    .then(|| "Say where shoppers find the shop: the ad leads there.".to_owned()),
            ));
            let languages = timada_pages::Command::new(store.clone(), tenant_id)
                .languages()
                .await?;
            let language = match &languages {
                Some(languages) => {
                    language_for(country, &languages.main, &languages.spoken_for(country))
                }
                // A shop that never chose its languages is read in one.
                None => language_for(country, "", &[]),
            };
            let (headlines, descriptions) = brand_texts(&language, &tenant.name);
            ready.defaults = shared(format!("{} · name · {country}", tenant.name), "2.00");
            ready.defaults.extend([
                (CAMPAIGN_LANGUAGE, language),
                (CAMPAIGN_START, START_PAUSED.to_owned()),
                (CAMPAIGN_KEYWORDS, tenant.name.to_lowercase()),
                (CAMPAIGN_HEADLINES, headlines.join("\n")),
                (CAMPAIGN_DESCRIPTIONS, descriptions.join("\n")),
            ]);
        }
    }
    ready.checks = checks;
    Ok(ready)
}

/// Why a campaign was not prepared.
#[derive(Debug)]
pub enum NotDrafted {
    /// The shop is not ready for it: what is missing, a sentence a check.
    NotReady(Vec<String>),
    /// One is prepared already and waits for an answer: its proposal.
    Waits(String),
    /// The settings do not make a campaign.
    Settings(GoogleError),
    /// The shop's pages are not read in the language asked for the ad.
    Language(String),
    /// Another campaign of the shop already has this name: the name, and
    /// the country that campaign is for.
    NameTaken(String, String),
}

impl NotDrafted {
    /// A stable code for a page to carry in a URL.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotReady(_) => "campaign_not_ready",
            Self::Waits(_) => "campaign_waits",
            Self::Settings(err) => err.code().unwrap_or("google_invalid_campaign"),
            Self::Language(_) => "campaign_language",
            Self::NameTaken(..) => "campaign_name_taken",
        }
    }
}

impl std::fmt::Display for NotDrafted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotReady(missing) => {
                write!(
                    f,
                    "the shop is not ready for this campaign. {}",
                    missing.join(" ")
                )
            }
            Self::Waits(id) => write!(
                f,
                "this campaign is prepared already and waits for an answer (proposal {id})"
            ),
            Self::Settings(err) => err.fmt(f),
            Self::Language(language) => write!(
                f,
                "the shop's pages are not read in « {language} »: the ad would lead to a page that is not there"
            ),
            Self::NameTaken(name, country) => write!(
                f,
                "the shop's campaign for {country} is already named « {name} »: Google Ads knows a campaign by its name, so each has its own"
            ),
        }
    }
}

/// The campaign of `kind` in `country` as a proposal to prepare, with the
/// settings `values` (each field of the kind with what was typed; the
/// country is the one asked for, whatever was typed): what the campaigns
/// page and an agent both prepare. Refused, with what is missing, while
/// the shop is not ready, while one waits already (a second would be
/// approved into the first's place) and once the country has one. `why`
/// is said first in the proposal's reason, in place of the usual sentence.
pub async fn draft(
    store: &Executor,
    (db, rates): (&Db, &dyn crate::ecb::EuroRates),
    tenant: &timada_tenancy::TenantState,
    (kind, country): (&str, &str),
    mut values: Vec<(String, String)>,
    why: Option<&str>,
) -> anyhow::Result<Result<Draft, NotDrafted>> {
    let tenant_id = tenant.id.as_str();
    if geo_target_of(country).is_none() {
        return Ok(Err(NotDrafted::Settings(GoogleError::InvalidCountry)));
    }
    let ready = ready(store, (db, rates), tenant, kind, country).await?;
    if !ready.is_ready() {
        let missing = ready
            .checks
            .into_iter()
            .filter(|check| !check.met)
            .map(|check| check.missing)
            .collect();
        return Ok(Err(NotDrafted::NotReady(missing)));
    }
    let subject_id = campaign_subject(kind, country);
    if let Some(id) = waiting_about(db, tenant_id, KIND_ADS_CAMPAIGN, &subject_id).await? {
        return Ok(Err(NotDrafted::Waits(id)));
    }
    if held(store, tenant_id, kind, country).await?.is_some() {
        return Ok(Err(NotDrafted::Settings(GoogleError::CampaignExists)));
    }
    values.retain(|(field, _)| field != CAMPAIGN_COUNTRY);
    values.push((CAMPAIGN_COUNTRY.to_owned(), country.to_owned()));
    let plan = match plan_of(
        kind,
        values
            .iter()
            .map(|(field, value)| (field.as_str(), value.as_str())),
    ) {
        Ok(plan) => plan,
        Err(err) => return Ok(Err(NotDrafted::Settings(err))),
    };
    // Google Ads knows a campaign by its name, and creating one adopts the
    // campaign of that name it finds: two of the shop's under one name
    // would be one (#1118).
    if let Some(there) = name_taken_by(store, tenant_id, (kind, country), &plan.name).await? {
        return Ok(Err(NotDrafted::NameTaken(plan.name, there)));
    }
    let mut reason = match (why, kind) {
        (Some(why), _) => why.trim().to_owned(),
        (None, CAMPAIGN_SHOPPING) => format!(
            "The shop's Shopping campaign for {country}: Standard Shopping with manual bids, one ad group a category through the feed's label, showing the feed Merchant Center knows as « {} ».",
            plan.feed_label
        ),
        (None, CAMPAIGN_DEMAND) => format!(
            "A Demand Gen campaign for {country}: the products of the feed Merchant Center knows as « {} », but the ones kept out of ads, shown on YouTube, Discover and Gmail to the people there who read « {} ». Google sets the bids, for the most sales the daily budget brings; the ad is signed with the shop's logo.",
            plan.feed_label, plan.language
        ),
        (None, _) => format!(
            "A Search campaign on the shop's own name for {country}, written in « {} ».",
            plan.language
        ),
    };
    if kind == CAMPAIGN_SHOPPING {
        // Only the shop's own categories that may be advertised: a line
        // typed by hand is not taken on trust.
        let categories = timada_catalog::categories_of_tenant(db, tenant_id).await?;
        let (allowed, left_out) = ad_groups_of(&categories);
        if plan
            .ad_groups
            .iter()
            .any(|group| !allowed.iter().any(|(id, _)| *id == group.category_id))
        {
            return Ok(Err(NotDrafted::Settings(GoogleError::InvalidAdGroups)));
        }
        reason.push_str(&format!(" {} ad groups.", plan.ad_groups.len()));
        if !left_out.is_empty() {
            reason.push_str(&format!(
                " Kept out of ads, so left out: {}.",
                left_out.join(", ")
            ));
        }
    } else if kind == CAMPAIGN_BRAND || kind == CAMPAIGN_DEMAND {
        // The ad leads to the shop's pages in that language: they are
        // there only in the ones the shop has an address in for a visitor
        // of the country (`en-gb` alone is no English address for
        // Ireland).
        let languages = timada_pages::Command::new(store.clone(), tenant_id)
            .languages()
            .await?;
        if languages.is_some_and(|languages| !languages.addresses(&plan.language, country)) {
            return Ok(Err(NotDrafted::Language(plan.language)));
        }
    }
    let mut warnings = Vec::new();
    if let Some(first) = shared_with(store, tenant_id, kind, country).await? {
        warnings.push(format!(
            "« {} », made for {} together, shows in {country} today. Once this campaign is created, it is taken out of {country} at Google Ads, so the two do not share the country.",
            first.name,
            first.countries().join(", ")
        ));
    }
    Ok(Ok(Draft {
        kind: KIND_ADS_CAMPAIGN.to_owned(),
        subject_id,
        values,
        reason: reason.chars().take(MAX_REASON_LEN).collect(),
        source: SOURCE.to_owned(),
        valid_until: None,
        warnings,
        name: Some(format!("{} · {country}", kind_label(kind))),
        ..Draft::default()
    }))
}

/// The country of the campaign of the shop that already goes by `name`,
/// whatever the case, when it is another than the campaign of `kind` in
/// `country`: the name is that one's.
async fn name_taken_by(
    store: &Executor,
    tenant_id: &str,
    (kind, country): (&str, &str),
    name: &str,
) -> anyhow::Result<Option<String>> {
    let name = name.trim().to_lowercase();
    Ok(held_all(store, tenant_id)
        .await?
        .into_iter()
        .find(|(there, held)| {
            held.name.trim().to_lowercase() == name && !(held.kind == kind && there == country)
        })
        .map(|(there, _)| there))
}

/// The shop's campaign of `kind` made before each country had its own,
/// when it still shows in `country` and stands for another: the one a
/// campaign for `country` would share the country with.
pub async fn shared_with(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    country: &str,
) -> anyhow::Result<Option<CampaignState>> {
    let Some(account) = account_of(store, tenant_id).await? else {
        return Ok(None);
    };
    let home = home_country(store, tenant_id).await?;
    Ok(connections(store.clone())
        .load_first_campaign(tenant_id, kind)
        .await?
        .filter(|first| {
            first.customer_id == account.customer_id
                && first.countries().contains(&country)
                && first.stands_for(&home) != country
        }))
}

/// How creating an approved campaign went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Made {
    /// Google Ads holds it and the shop's stream says so.
    Done,
    /// Not created; the reason is the member's to read.
    Refused(String),
}

pub(crate) fn refused(reason: impl Into<String>) -> anyhow::Result<Made> {
    Ok(Made::Refused(reason.into()))
}

/// Asks Google `call` under the shop's grant, again after a moment when
/// Google could not answer.
pub(crate) async fn asked<T, F, Fut>(
    google: &Google,
    store: &Executor,
    connection: &ConnectionState,
    call: F,
) -> Result<T, GoogleFault>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<T, GoogleFault>>,
{
    let mut waits = RETRY_AFTER.iter();
    loop {
        match google.read(store, connection, &call).await {
            Err(GoogleFault::Unavailable(why)) => match waits.next() {
                Some(wait) => {
                    tracing::debug!(%why, "Google Ads could not answer: asked again");
                    tokio::time::sleep(*wait).await;
                }
                None => return Err(GoogleFault::Unavailable(why)),
            },
            answer => return answer,
        }
    }
}

/// What a member reads of a call Google did not take.
pub(crate) fn said(fault: &GoogleFault) -> String {
    match fault {
        GoogleFault::Off => "No Google application is set on this platform.".to_owned(),
        GoogleFault::ConnectAgain => {
            "Google no longer honours the shop's connection: connect again.".to_owned()
        }
        GoogleFault::Unavailable(why) => {
            format!("Google Ads could not answer ({why}). Nothing was changed: prepare it again.")
        }
        GoogleFault::Refused(why) => format!("Google Ads refused it: {why}"),
    }
}

/// The shop's connection and the Google Ads account `customer_id` in it,
/// when the shop still reads Google Ads through that account.
pub(crate) async fn reach(
    store: &Executor,
    tenant_id: &str,
    customer_id: &str,
) -> anyhow::Result<Option<(ConnectionState, AdsAccount)>> {
    let connection = connections(store.clone())
        .load_connection(tenant_id)
        .await?;
    Ok(connection
        .filter(|connection| connection.reads(ACCESS_ADS))
        .and_then(|connection| {
            let account = connection.ads.clone()?;
            (account.customer_id == customer_id).then_some((connection, account))
        }))
}

/// The ad groups of `plan` as `found` holds them, when it holds them all:
/// a campaign of the same name that is this one.
fn adopted(plan: &CampaignPlan, found: &FoundCampaign) -> Option<Vec<CampaignAdGroup>> {
    if plan.kind != CAMPAIGN_SHOPPING {
        let (ad_group_id, name) = found.ad_groups.first()?;
        return Some(vec![CampaignAdGroup {
            ad_group_id: ad_group_id.clone(),
            category_id: String::new(),
            name: name.clone(),
        }]);
    }
    plan.ad_groups
        .iter()
        .map(|group| {
            found
                .ad_groups
                .iter()
                .find(|(_, name)| *name == group.name)
                .map(|(ad_group_id, _)| CampaignAdGroup {
                    ad_group_id: ad_group_id.clone(),
                    category_id: group.category_id.clone(),
                    name: group.name.clone(),
                })
        })
        .collect()
}

/// Creates at Google Ads the campaign the approved `proposal` describes,
/// and records it on the shop, as the member who approved. `Err` only when
/// the store failed.
pub async fn create(
    store: &Executor,
    (google, media): (&Google, Option<&Media>),
    tenant_id: &str,
    proposal: &ProposalState,
) -> anyhow::Result<Made> {
    let Some((kind, country)) = campaign_of_subject(&proposal.subject_id) else {
        return refused("The campaign names no country: prepare it again.");
    };
    let settings: Vec<(String, String)> = proposal
        .changes
        .iter()
        .map(|change| (change.field.clone(), change.after.clone()))
        .collect();
    let plan = match plan_of(
        kind,
        settings
            .iter()
            .map(|(field, value)| (field.as_str(), value.as_str())),
    ) {
        Ok(plan) if plan.country == country => plan,
        Ok(_) => {
            return refused(
                "The campaign is for another country than the one it was prepared for.",
            );
        }
        Err(err) => return refused(format!("The campaign cannot be created: {err}.")),
    };
    let connections = connections(store.clone());
    let connection = connections.load_connection(tenant_id).await?;
    let Some((connection, account)) = connection
        .filter(|connection| connection.reads(ACCESS_ADS))
        .and_then(|connection| {
            let account = connection.ads.clone()?;
            Some((connection, account))
        })
    else {
        return refused("The shop has no Google Ads account to create it in.");
    };
    let mut context = CampaignContext::default();
    if kind != CAMPAIGN_BRAND {
        let Some(merchant) = connection
            .merchant
            .as_ref()
            .filter(|_| connection.covers(ACCESS_MERCHANT_CENTER))
        else {
            return refused("The shop has no Merchant Center account whose products to show.");
        };
        context.merchant_id = merchant.account_id.clone();
    }
    if kind == CAMPAIGN_SHOPPING || kind == CAMPAIGN_DEMAND {
        let label = timada_catalog::Command::new(store.clone(), tenant_id)
            .load_feed_ads_label()
            .await?;
        let Some(label) = label else {
            return refused("The feed has no label for campaigns any more.");
        };
        context.label = label;
    }
    if kind == CAMPAIGN_DEMAND {
        context.logo = match logo_of(store, media, tenant_id).await? {
            Ok(logo) => logo,
            Err(why) => return refused(why),
        };
    }
    if kind == CAMPAIGN_BRAND || kind == CAMPAIGN_DEMAND {
        let Some(address) = address_today(store, tenant_id, &plan.language, country).await? else {
            return refused("The shop has no address for the ad to lead to.");
        };
        context.final_url = address;
    }
    // A campaign of that name already there is this one, created by an
    // attempt that did not get to record it, or it is someone else's.
    let find = || {
        asked(google, store, &connection, |access| {
            let (account, name) = (&account, plan.name.as_str());
            async move { google.ads_find_campaign(&access, account, name).await }
        })
    };
    let not_this_one = || {
        refused(format!(
            "The account already has a campaign named « {} » that is not this one: prepare it again under another name.",
            plan.name
        ))
    };
    // The campaign found may be one the shop already holds for another
    // country, made under the same name: adopted, this country would be
    // recorded with that one's number, and pausing or bidding here would
    // act there (#1118). The name is refused when a campaign is prepared;
    // this holds for the ones prepared before, and for two approved at
    // once.
    let held_elsewhere = |campaign_id: String| {
        let held = held_all(store, tenant_id);
        async move {
            Ok::<_, anyhow::Error>(
                held.await?
                    .into_iter()
                    .find(|(there, held)| {
                        held.campaign_id == campaign_id && !(held.kind == kind && there == country)
                    })
                    .map(|(there, _)| there),
            )
        }
    };
    let another_countrys = |there: &str| {
        refused(format!(
            "« {} » is the name of the shop's campaign for {there}: prepare this one again under a name of its own.",
            plan.name
        ))
    };
    // Whether the campaign was there already, rather than created now.
    let mut found = false;
    let (campaign_id, ad_groups) = match find().await {
        Err(fault) => return refused(said(&fault)),
        Ok(Some(there_already)) => {
            if let Some(there) = held_elsewhere(there_already.campaign_id.clone()).await? {
                return another_countrys(&there);
            }
            found = true;
            match adopted(&plan, &there_already) {
                Some(ad_groups) => (there_already.campaign_id, ad_groups),
                None => return not_this_one(),
            }
        }
        Ok(None) => {
            let created = asked(google, store, &connection, |access| {
                let (account, plan, context) = (&account, &plan, &context);
                async move {
                    google
                        .ads_create_campaign(&access, account, plan, context)
                        .await
                }
            })
            .await;
            match created {
                Ok(created) => {
                    let ad_groups = if kind == CAMPAIGN_SHOPPING {
                        plan.ad_groups
                            .iter()
                            .zip(&created.ad_group_ids)
                            .map(|(group, ad_group_id)| CampaignAdGroup {
                                ad_group_id: ad_group_id.clone(),
                                category_id: group.category_id.clone(),
                                name: group.name.clone(),
                            })
                            .collect()
                    } else {
                        created
                            .ad_group_ids
                            .iter()
                            .map(|ad_group_id| CampaignAdGroup {
                                ad_group_id: ad_group_id.clone(),
                                category_id: String::new(),
                                name: plan.name.clone(),
                            })
                            .collect()
                    };
                    (created.campaign_id, ad_groups)
                }
                // The name was taken since the look above: by a node whose
                // claim on this approval lapsed while Google Ads was still
                // answering it, or by an earlier try whose answer was lost.
                // The campaign is looked for again, and taken as this one.
                Err(fault) if crate::google::name_is_taken(&fault) => match find().await {
                    Ok(Some(there_already)) => {
                        let number = there_already.campaign_id.clone();
                        if let Some(there) = held_elsewhere(number).await? {
                            return another_countrys(&there);
                        }
                        found = true;
                        match adopted(&plan, &there_already) {
                            Some(ad_groups) => (there_already.campaign_id, ad_groups),
                            None => return not_this_one(),
                        }
                    }
                    Ok(None) => return refused(said(&fault)),
                    Err(fault) => return refused(said(&fault)),
                },
                Err(fault) => return refused(said(&fault)),
            }
        }
    };
    // One found at Google Ads leads where it was made to lead, which may
    // not be where the shop sends an ad today: read there, and kept as
    // unknown when it cannot be.
    let final_url = if found && !context.final_url.is_empty() {
        let ads = asked(google, store, &connection, |access| {
            let (account, campaign_id) = (&account, campaign_id.as_str());
            async move { google.ads_campaign_ads(&access, account, campaign_id).await }
        })
        .await
        .unwrap_or_else(|fault| {
            tracing::warn!(tenant = %tenant_id, campaign = %campaign_id, %fault, "where the ad of a campaign found at Google Ads leads was not read");
            Vec::new()
        });
        let leads = |address: &str| ads.iter().any(|(_, leads)| leads == address);
        if leads(&context.final_url) {
            context.final_url.clone()
        } else {
            ads.iter()
                .find_map(|(_, leads)| normalize_ad_address(leads).ok())
                .unwrap_or_default()
        }
    } else {
        context.final_url.clone()
    };
    let recorded = connections
        .record_campaign(
            &proposal.answered_by,
            tenant_id,
            CreatedCampaign {
                kind: kind.to_owned(),
                customer_id: account.customer_id.clone(),
                campaign_id: campaign_id.clone(),
                settings,
                ad_groups,
                proposal_id: proposal.id.clone(),
                final_url,
            },
        )
        .await;
    match recorded {
        Ok(_) => {
            tracing::info!(tenant = %tenant_id, %kind, %country, campaign = %campaign_id, live = plan.live, "a campaign was created at Google Ads");
            // The campaign made for every country no longer shows in this
            // one: asked for under the same approval.
            if let Some(first) = shared_with(store, tenant_id, kind, country).await? {
                match connections
                    .request_leave(&proposal.answered_by, &first.id, country)
                    .await
                {
                    Ok(_) => {}
                    Err(err) if err.is_store_fault() => return Err(err.into()),
                    Err(err) => {
                        tracing::warn!(tenant = %tenant_id, %kind, %country, %err, "the first campaign was not asked to leave the country");
                    }
                }
            }
            Ok(Made::Done)
        }
        Err(err) if err.is_store_fault() => Err(err.into()),
        Err(err) => refused(format!("The campaign could not be recorded: {err}.")),
    }
}

/// The store and Google, to set campaigns running with.
#[derive(Clone)]
struct Parts {
    store: Executor,
    google: Google,
}

/// Follows the campaigns members ask to set running. A saga: it follows
/// the node's own work group; the streams are the platform's.
pub fn subscription<E: evento::Executor>(
    store: Executor,
    google: Google,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts { store, google })
        .handler(on_live_requested())
        .handler(on_pause_requested())
        .handler(on_leave_requested())
        .tenant("")
        .retry(5)
}

#[evento::subscription]
async fn on_live_requested<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<LiveRequested>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    set_live(&parts.store, &parts.google, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_pause_requested<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<PauseRequested>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    set_paused(&parts.store, &parts.google, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_leave_requested<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<LeaveRequested>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    leave(
        &parts.store,
        &parts.google,
        &event.aggregate_id,
        &event.data.country,
    )
    .await
}

/// What a member's pause says on the campaign.
pub const PAUSED_BY_MEMBER: &str = "Paused from the campaigns page.";

/// Tells Google Ads to pause the campaign of the stream `id`, when a
/// member asked and nobody answered yet, and records how it went.
pub(crate) async fn set_paused(store: &Executor, google: &Google, id: &str) -> anyhow::Result<()> {
    let connections = connections(store.clone());
    let Some(campaign) = connections.load_campaign_by_id(id).await? else {
        return Ok(());
    };
    // Another node answered.
    if !campaign.pause_requested {
        return Ok(());
    }
    let tenant_id = campaign.tenant_id.as_str();
    let campaign_id = campaign.campaign_id.as_str();
    let paused = match reach(store, tenant_id, &campaign.customer_id).await? {
        Some((connection, account)) => asked(google, store, &connection, |access| {
            let account = &account;
            async move {
                google
                    .ads_pause_campaign(&access, account, campaign_id)
                    .await
            }
        })
        .await
        .map_err(|fault| said(&fault)),
        None => {
            Err("The shop is no longer connected to the campaign's Google Ads account.".to_owned())
        }
    };
    match paused {
        Ok(()) => {
            connections
                .record_paused(
                    &campaign.pause_requested_by,
                    id,
                    campaign_id,
                    PAUSED_BY_MEMBER,
                )
                .await?;
            tracing::info!(tenant = %tenant_id, kind = %campaign.kind, "a campaign was paused");
        }
        Err(reason) => {
            tracing::info!(tenant = %tenant_id, kind = %campaign.kind, %reason, "a campaign was not paused");
            connections
                .record_pause_failure(GOOGLE_ACTOR, id, campaign_id, &reason)
                .await?;
        }
    }
    Ok(())
}

/// Tells Google Ads to stop showing the campaign of the stream `id` in
/// `country`, when it is asked to and nobody answered yet, and records
/// how it went. A country Google Ads no longer shows it in is left all
/// the same: someone took it out there.
pub(crate) async fn leave(
    store: &Executor,
    google: &Google,
    id: &str,
    country: &str,
) -> anyhow::Result<()> {
    let connections = connections(store.clone());
    let Some(campaign) = connections.load_campaign_by_id(id).await? else {
        return Ok(());
    };
    // Another node answered.
    if !campaign.is_leaving(country) {
        return Ok(());
    }
    let tenant_id = campaign.tenant_id.as_str();
    let campaign_id = campaign.campaign_id.as_str();
    let left = match reach(store, tenant_id, &campaign.customer_id).await? {
        Some((connection, account)) => asked(google, store, &connection, |access| {
            let account = &account;
            async move {
                google
                    .ads_leave_country(&access, account, campaign_id, country)
                    .await
            }
        })
        .await
        .map_err(|fault| said(&fault)),
        None => {
            Err("The shop is no longer connected to the campaign's Google Ads account.".to_owned())
        }
    };
    match left {
        Ok(_) => {
            let by = campaign
                .leaving
                .iter()
                .find(|(asked, _)| asked == country)
                .map_or(GOOGLE_ACTOR, |(_, by)| by.as_str());
            connections.record_left(by, id, country).await?;
            tracing::info!(tenant = %tenant_id, kind = %campaign.kind, %country, "a campaign no longer shows in a country that has its own");
        }
        Err(reason) => {
            tracing::info!(tenant = %tenant_id, kind = %campaign.kind, %country, %reason, "a campaign was not taken out of a country");
            connections
                .record_leave_failure(GOOGLE_ACTOR, id, country, &reason)
                .await?;
        }
    }
    Ok(())
}

/// Tells Google Ads to run the campaign of the stream `id`, when a member
/// asked and nobody answered yet, and records how it went.
pub(crate) async fn set_live(store: &Executor, google: &Google, id: &str) -> anyhow::Result<()> {
    let connections = connections(store.clone());
    let Some(campaign) = connections.load_campaign_by_id(id).await? else {
        return Ok(());
    };
    // Another node answered.
    if !campaign.live_requested {
        return Ok(());
    }
    let (tenant_id, kind) = (campaign.tenant_id.as_str(), campaign.kind.as_str());
    let fail = async |reason: String| -> anyhow::Result<()> {
        tracing::info!(tenant = %tenant_id, %kind, %reason, "a campaign was not set running");
        connections
            .record_live_failure(GOOGLE_ACTOR, id, &reason)
            .await?;
        Ok(())
    };
    let Some((connection, account)) = reach(store, tenant_id, &campaign.customer_id).await? else {
        return fail(
            "The shop is no longer connected to the campaign's Google Ads account.".into(),
        )
        .await;
    };
    let enabled = asked(google, store, &connection, |access| {
        let (account, campaign_id) = (&account, campaign.campaign_id.as_str());
        async move {
            google
                .ads_enable_campaign(&access, account, campaign_id)
                .await
        }
    })
    .await;
    match enabled {
        Ok(()) => {
            connections
                .record_live(
                    &campaign.live_requested_by,
                    id,
                    &campaign.campaign_id,
                    crate::auth::now(),
                )
                .await?;
            tracing::info!(tenant = %tenant_id, %kind, "a campaign was set running");
            Ok(())
        }
        Err(GoogleFault::Unavailable(why)) => {
            fail(format!("Google Ads could not answer ({why}): ask again.")).await
        }
        Err(fault) => fail(said(&fault)).await,
    }
}

/// Records as running the shop's paused campaigns that the daily read saw
/// showing ads: `shown` is, by Google Ads' number of a campaign, the days
/// (`2026-11-20`, the oldest first) among the ones just read on which it
/// was shown, as the account's clocks (`time_zone`) count them. A member
/// set them running at Google Ads itself, and the first of those days is
/// when.
///
/// The read asks the last days again, so a campaign paused from here
/// yesterday is told as shown the day before: the days up to its last
/// pause, the pause's own included, say nothing of it. Only a day after
/// tells that it was set running again.
pub async fn note_shown(
    store: &Executor,
    tenant_id: &str,
    (customer_id, time_zone): (&str, &str),
    shown: &BTreeMap<String, Vec<String>>,
) -> anyhow::Result<()> {
    if shown.is_empty() {
        return Ok(());
    }
    let zone = jiff::tz::TimeZone::get(time_zone).unwrap_or(jiff::tz::TimeZone::UTC);
    let connections = connections(store.clone());
    for campaign in connections.load_campaigns(tenant_id).await? {
        if campaign.live_at.is_some() || campaign.customer_id != customer_id {
            continue;
        }
        // The day it was last paused on, as the account counts its days.
        let paused_on = campaign
            .last_paused_at
            .and_then(|at| jiff::Timestamp::from_second(at as i64).ok())
            .map(|at| at.to_zoned(zone.clone()).date().to_string());
        let Some(at) = shown
            .get(&campaign.campaign_id)
            .into_iter()
            .flatten()
            .find(|day| {
                paused_on
                    .as_deref()
                    .is_none_or(|paused_on| day.as_str() > paused_on)
            })
            .and_then(|day| timada_core::civil::parse_date(day))
        else {
            continue;
        };
        let noted = connections
            .record_live(GOOGLE_ACTOR, &campaign.id, &campaign.campaign_id, at)
            .await?;
        if noted {
            tracing::info!(tenant = %tenant_id, kind = %campaign.kind, "a campaign was seen running at Google Ads");
        }
    }
    Ok(())
}

pub mod address;

#[cfg(test)]
mod tests;
