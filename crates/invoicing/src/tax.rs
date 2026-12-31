//! Which VAT a sale carries, for a seller established in France: the regime
//! (domestic, distance sale taxed in France or through the One-Stop Shop,
//! reverse charge, export, exemption) and the rate of each line.
//!
//! Prices include VAT and the shopper always pays the same price: the
//! regime only decides how that price splits into base and tax. The rate of
//! a level (standard, reduced…) in each country comes from the `world-tax`
//! crate; which level a kind of goods falls under in each country is ours
//! (`data/tax_categories.json`), as are the few rates that table lacks (its
//! `_overrides`, in basis points) and the yearly threshold of EU distance
//! sales (the crate checks a threshold per sale). The threshold is counted
//! in euros: a sale in another currency counts for what it is worth at the
//! euro rate of the day ([`crate::rates`]).
//!
//! One country outside the EU has its VAT held too, the United Kingdom's
//! (#969). A seller from abroad owes it on every parcel to Great Britain
//! whose goods are worth [`UK_CONSIGNMENT_LIMIT_PENCE`] or less, excluding
//! VAT and delivery, and registers with HMRC for it; a dearer parcel is
//! taxed at the border, to the shopper. So a company registered there
//! ([`TaxProfile::uk_vat_registered`]) invoices such a parcel with the
//! United Kingdom's VAT ([`TaxRegime::UkVat`]), taken out of the same
//! price, and every other parcel there stays an export. Northern Ireland
//! follows the EU's rules for goods: a sale there is an EU distance sale,
//! taxed and counted like one to any member, at the United Kingdom's rates
//! and under the code the EU gives it, [`NORTHERN_IRELAND`].

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;
use world_tax::TaxDatabase;

use crate::command::shipping_shares;
use crate::rates::{EURO, ExchangeRate, POUND, pence};
use crate::value_object::{VatSubtotal, spread, vat_breakdown};

/// The seller's country: every rule here is French law.
pub const SELLER_COUNTRY: &str = "FR";
/// Sales to consumers in other EU countries, all together, excluding VAT,
/// above which their VAT applies instead of France's (art. 258 A du CGI).
pub const EU_DISTANCE_THRESHOLD_CENTS: u64 = 1_000_000;
/// Great Britain, and the United Kingdom as a whole where its VAT is told:
/// England, Scotland and Wales, and the Isle of Man, which is in the United
/// Kingdom's VAT area.
pub const GREAT_BRITAIN: &str = "GB";
/// Northern Ireland as the EU names it for VAT on goods (`XI`): no ISO
/// country, an address there is in `GB` with a postcode in `BT`.
pub const NORTHERN_IRELAND: &str = "XI";
/// What the goods of a parcel to Great Britain may be worth, excluding VAT
/// and delivery, for the United Kingdom's VAT to be the seller's to charge:
/// 135 £. Above, it is charged at the border with the duty.
pub const UK_CONSIGNMENT_LIMIT_PENCE: u64 = 13_500;
/// The category of goods with no particular rate.
const STANDARD: &str = "standard";
const CATEGORIES_JSON: &str = include_str!("../data/tax_categories.json");
/// The key of `tax_categories.json` that holds the rates the `world-tax`
/// table lacks.
const OVERRIDES_KEY: &str = "_overrides";
/// A rate the `world-tax` table lacks, kept in `tax_categories.json` under
/// a name of its own that a category maps a country to instead of a level.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct RateOverride {
    /// The one country the rate holds in: a category of another country
    /// pointing at it is a mistake, taxed at that country's standard rate.
    country: String,
    rate_bps: u32,
}

/// How a document recorded before the United Kingdom's VAT was held (#969)
/// says it is taxed: read as a [`TaxRegime`]. Frozen in `events.lock`
/// ([`IssuedDocument`](crate::value_object::IssuedDocument) carries it): the
/// variants never change, and nothing new is written with it.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum Regime {
    #[default]
    Domestic,
    Franchise,
    DistanceOrigin,
    Oss,
    ReverseCharge,
    Export,
}

impl From<Regime> for TaxRegime {
    fn from(regime: Regime) -> Self {
        match regime {
            Regime::Domestic => Self::Domestic,
            Regime::Franchise => Self::Franchise,
            Regime::DistanceOrigin => Self::DistanceOrigin,
            Regime::Oss => Self::Oss,
            Regime::ReverseCharge => Self::ReverseCharge,
            Regime::Export => Self::Export,
        }
    }
}

/// How a sale is taxed. Frozen in `events.lock` (a document carries it):
/// the variants never change.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum TaxRegime {
    /// Sold in France, French VAT.
    #[default]
    Domestic,
    /// The seller is exempt (franchise en base, art. 293 B du CGI).
    Franchise,
    /// To a consumer in another EU country, under the yearly threshold:
    /// French VAT.
    DistanceOrigin,
    /// To a consumer in another EU country, past the threshold or under the
    /// One-Stop Shop: that country's VAT.
    Oss,
    /// To a business in another EU country with a valid VAT number: no VAT,
    /// the buyer accounts for it (art. 262 ter I du CGI).
    ReverseCharge,
    /// Leaves the EU VAT area: no VAT (art. 262 I du CGI).
    Export,
    /// To Great Britain, in a parcel worth
    /// [`UK_CONSIGNMENT_LIMIT_PENCE`] or less, from a seller registered for
    /// the United Kingdom's VAT: that VAT, which the seller declares to
    /// HMRC. For France the sale is an export all the same.
    UkVat,
    /// Goods sent from outside the EU to a consumer in it, in a parcel
    /// worth [`IOSS_CONSIGNMENT_LIMIT_EUR_CENTS`] or less, from a seller
    /// registered with the Import One-Stop Shop: the VAT of the buyer's
    /// country, France's for a buyer there, which the seller declares each
    /// month through that scheme (#1063).
    Ioss,
    /// Goods sent from outside the EU to a consumer in it, in a dearer
    /// parcel: no VAT at the sale, the parcel is taxed when it is
    /// imported, and whoever receives it is asked for that VAT and the
    /// duty.
    Import,
}

impl TaxRegime {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Domestic => "domestic",
            Self::Franchise => "franchise",
            Self::DistanceOrigin => "distance_origin",
            Self::Oss => "oss",
            Self::ReverseCharge => "reverse_charge",
            Self::Export => "export",
            Self::UkVat => "uk_vat",
            Self::Ioss => "ioss",
            Self::Import => "import",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "domestic" => Self::Domestic,
            "franchise" => Self::Franchise,
            "distance_origin" => Self::DistanceOrigin,
            "oss" => Self::Oss,
            "reverse_charge" => Self::ReverseCharge,
            "export" => Self::Export,
            "uk_vat" => Self::UkVat,
            "ioss" => Self::Ioss,
            "import" => Self::Import,
            _ => return None,
        })
    }

    /// What a document taxed this way must say, if anything. A document
    /// under the United Kingdom's VAT says it with the seller's number
    /// there, which the document holds, and one of goods sent from outside
    /// the EU with the country they go to ([`crate::pdf`]).
    pub fn mention(self) -> Option<&'static str> {
        match self {
            Self::Franchise => Some("TVA non applicable, art. 293 B du CGI"),
            Self::ReverseCharge => {
                Some("Autoliquidation : exonération de TVA, art. 262 ter I du CGI")
            }
            Self::Export => Some("Exonération de TVA, art. 262 I du CGI (exportation)"),
            Self::Domestic
            | Self::DistanceOrigin
            | Self::Oss
            | Self::UkVat
            | Self::Ioss
            | Self::Import => None,
        }
    }

    /// Whether it is how goods sent from outside the EU are taxed
    /// ([`decide_imported`]).
    pub fn is_of_imports(self) -> bool {
        matches!(self, Self::Ioss | Self::Import)
    }
}

/// The seller as far as VAT goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaxProfile {
    /// Has a VAT number; without one, the exemption for small businesses.
    pub vat_registered: bool,
    /// Registered for the EU One-Stop Shop: destination VAT from the first
    /// euro of EU distance sales.
    pub oss_registered: bool,
    /// Registered with HMRC for the United Kingdom's VAT, whatever it is
    /// in France: that VAT on the parcels to Great Britain worth
    /// [`UK_CONSIGNMENT_LIMIT_PENCE`] or less.
    pub uk_vat_registered: bool,
    /// Registered with the EU's Import One-Stop Shop, whatever it is in
    /// France: the buyer's country's VAT on the goods it sends from outside
    /// the EU in a parcel worth [`IOSS_CONSIGNMENT_LIMIT_EUR_CENTS`] or
    /// less.
    pub ioss_registered: bool,
}

/// Where the goods go and who buys them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Destination {
    /// ISO 3166-1 alpha-2.
    pub country: String,
    pub postal_code: String,
    /// The buyer's EU VAT number, only once VIES said it is valid.
    pub vat_number: Option<String>,
}

/// The year's EU distance sales, excluding VAT, and whether destination VAT
/// applies for the rest of it (the threshold was passed this year or the
/// year before).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DistanceSales {
    pub sales_cents: u64,
    pub passed: bool,
}

/// How one sale is taxed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decision {
    pub regime: TaxRegime,
    /// The country whose VAT applies (or where the goods go, when none does).
    pub tax_country: String,
    /// The rate of each line, in basis points; `None` when no VAT applies.
    pub rates: Vec<Option<u32>>,
    /// The year's distance sales, this one included.
    pub distance: DistanceSales,
    /// The euro rate this sale was counted at, when it was priced in another
    /// currency and could be.
    pub euro_rate: Option<ExchangeRate>,
    /// For a parcel to Great Britain from a seller registered there: what
    /// its goods are worth in pence, excluding VAT and delivery, which is
    /// what [`UK_CONSIGNMENT_LIMIT_PENCE`] is held against. `None` for any
    /// other sale, and for one that could not be measured (priced in
    /// another currency, no rate given).
    pub uk_consignment_pence: Option<u64>,
    /// The pound's euro rate that parcel was measured at, when it was not
    /// priced in pounds.
    pub pound_rate: Option<ExchangeRate>,
}

/// Where a destination stands for VAT.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Territory {
    France,
    /// Another EU country's VAT area, Northern Ireland among them
    /// ([`NORTHERN_IRELAND`]).
    Eu(String),
    /// The United Kingdom's VAT area but Northern Ireland: outside the EU's.
    GreatBritain,
    /// Outside the EU VAT area.
    Outside,
}

/// Places in an EU country that are outside its VAT area (or, for Monaco,
/// inside France's), by country and postal code; and the United Kingdom,
/// whose Northern Ireland (postcodes in `BT`) follows the EU's rules for
/// goods.
fn territory(country: &str, postal_code: &str) -> Territory {
    let postal: String = postal_code
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| postal.starts_with(p));
    match country {
        "MC" => return Territory::France,
        // Overseas departments and collectivities; 980xx is Monaco.
        "FR" if starts(&["97", "986", "987", "988"]) => return Territory::Outside,
        "FR" => return Territory::France,
        // Canary Islands, Ceuta, Melilla.
        "ES" if starts(&["35", "38", "51", "52"]) => return Territory::Outside,
        // Livigno, Campione d'Italia.
        "IT" if starts(&["23041", "22061"]) => return Territory::Outside,
        // Heligoland, Büsingen am Hochrhein.
        "DE" if starts(&["27498", "78266"]) => return Territory::Outside,
        // Mount Athos.
        "GR" if starts(&["63086", "63087"]) => return Territory::Outside,
        // Åland.
        "FI" if starts(&["22"]) => return Territory::Outside,
        "GB" if starts(&["BT"]) => return Territory::Eu(NORTHERN_IRELAND.to_owned()),
        "GB" | "IM" => return Territory::GreatBritain,
        _ => {}
    }
    if eu_members().iter().any(|member| member == country) {
        Territory::Eu(country.to_owned())
    } else {
        Territory::Outside
    }
}

/// Whether `country` (ISO 3166 alpha-2) is a member of the EU: goods
/// shipped there from anywhere else are imports, and pay the EU's charges
/// on imports.
pub fn in_eu(country: &str) -> bool {
    eu_members()
        .iter()
        .any(|member| member.eq_ignore_ascii_case(country))
}

fn database() -> &'static TaxDatabase {
    static DATABASE: OnceLock<TaxDatabase> = OnceLock::new();
    DATABASE.get_or_init(|| TaxDatabase::new().expect("world-tax ships a valid database"))
}

fn eu_members() -> &'static [String] {
    database()
        .trade_agreements
        .get("EU")
        .map_or(&[], |eu| eu.members.as_slice())
}

/// `category → country → level (or override name)`.
fn categories() -> &'static HashMap<String, HashMap<String, String>> {
    static CATEGORIES: OnceLock<HashMap<String, HashMap<String, String>>> = OnceLock::new();
    CATEGORIES.get_or_init(|| {
        let raw: HashMap<String, serde_json::Value> =
            serde_json::from_str(CATEGORIES_JSON).expect("tax_categories.json is valid");
        raw.into_iter()
            .filter(|(key, _)| !key.starts_with('_'))
            .map(|(key, value)| {
                let levels = serde_json::from_value(value).expect("a map of country to level");
                (key, levels)
            })
            .collect()
    })
}

/// `override name → rate`, from the file's `_overrides`.
fn overrides() -> &'static HashMap<String, RateOverride> {
    static OVERRIDES: OnceLock<HashMap<String, RateOverride>> = OnceLock::new();
    OVERRIDES.get_or_init(|| {
        let mut raw: HashMap<String, serde_json::Value> =
            serde_json::from_str(CATEGORIES_JSON).expect("tax_categories.json is valid");
        raw.remove(OVERRIDES_KEY)
            .map_or_else(HashMap::new, |value| {
                serde_json::from_value(value).expect("_overrides is a map of name to rate")
            })
    })
}

/// The rate of a kind of goods in a country, in basis points. A level the
/// country does not have, or a kind it does not list, is its standard rate.
/// A kind mapped to one of the file's `_overrides` carries that rate, when
/// the override is the country's own. Northern Ireland
/// ([`NORTHERN_IRELAND`]) has the United Kingdom's rates.
pub fn rate_bps(country: &str, category: &str) -> u32 {
    let country = if country == NORTHERN_IRELAND {
        GREAT_BRITAIN
    } else {
        country
    };
    let Ok(rates) = database().get_country(country) else {
        tracing::warn!(country, "no VAT rates for this country: 0 %");
        return 0;
    };
    let level = categories()
        .get(category)
        .and_then(|levels| levels.get(country))
        .map_or(STANDARD, String::as_str);
    match overrides().get(level) {
        Some(rate) if rate.country == country => return rate.rate_bps,
        Some(rate) => tracing::warn!(
            country,
            category,
            level,
            holds_in = rate.country,
            "rate override of another country: standard rate"
        ),
        None => {}
    }
    let rate = match level {
        "zero" => Some(0.0),
        "reduced" => rates.reduced_rate,
        "reduced_alt" => rates.reduced_rate_alt,
        "super_reduced" => rates.super_reduced_rate,
        _ => Some(rates.standard_rate),
    };
    let rate = match rate {
        Some(rate) if rate > 0.0 || level == "zero" => rate,
        _ => {
            if category != STANDARD {
                tracing::warn!(
                    country,
                    category,
                    level,
                    "no such rate level: standard rate"
                );
            }
            rates.standard_rate
        }
    };
    (rate * 10_000.0).round() as u32
}

/// The rate of a kind of goods on a document taxed under `regime` in
/// `tax_country`, as [`decide`] gave the lines of the sale theirs: what a
/// later document of the same sale (goods sent in place of others) is
/// taxed at, without deciding the sale again.
pub fn rate_under(regime: TaxRegime, tax_country: &str, category: &str) -> Option<u32> {
    match regime {
        TaxRegime::Domestic
        | TaxRegime::DistanceOrigin
        | TaxRegime::Oss
        | TaxRegime::UkVat
        | TaxRegime::Ioss => Some(rate_bps(tax_country, category)),
        TaxRegime::Franchise | TaxRegime::ReverseCharge | TaxRegime::Export | TaxRegime::Import => {
            None
        }
    }
}

/// Why a sale cannot be taken at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaxRefusal {
    /// An EU distance sale, from a seller not registered for the One-Stop
    /// Shop, in a currency the European Central Bank publishes no euro rate
    /// for. The sale cannot be counted against the yearly threshold, so it
    /// would have to be taxed at destination, which only the One-Stop Shop
    /// lets a French seller remit.
    OssRequiredForCurrency,
}

/// Whether a sale may go ahead at all, before anything is charged: a
/// VAT-registered seller without the One-Stop Shop sells to consumers in
/// other EU countries in euros, or in a currency with a published euro rate
/// (`rate_published`), and in no other
/// ([`TaxRefusal::OssRequiredForCurrency`]). Everything else is taxed one
/// way or another by [`decide`].
pub fn accepts(
    profile: TaxProfile,
    destination: &Destination,
    currency: &str,
    rate_published: bool,
) -> Result<(), TaxRefusal> {
    if needs_euro_rate(profile, destination, currency) && !rate_published {
        Err(TaxRefusal::OssRequiredForCurrency)
    } else {
        Ok(())
    }
}

/// Whether the tax of a sale hangs on the euro rate of its currency: an EU
/// distance sale in another currency than the euro, from a VAT-registered
/// seller without the One-Stop Shop, is taxed in France or at destination
/// according to what it counts for, in euros, against the yearly threshold.
/// Every other sale in another currency is taxed the same with or without
/// the rate (the rate then only serves the count and the VAT in euros a
/// document states).
pub fn needs_euro_rate(profile: TaxProfile, destination: &Destination, currency: &str) -> bool {
    profile.vat_registered
        && !profile.oss_registered
        && !currency.eq_ignore_ascii_case(EURO)
        && is_distance_sale(profile, destination)
}

/// Whether a sale is an EU distance sale (to a consumer in another EU
/// country): the only kind that counts towards the yearly threshold, and so
/// the only kind whose decision needs the company's total.
pub fn is_distance_sale(profile: TaxProfile, destination: &Destination) -> bool {
    matches!(
        territory(&destination.country, &destination.postal_code),
        Territory::Eu(_)
    ) && !(profile.vat_registered && destination.vat_number.is_some())
}

/// Whether the tax of a sale hangs on what it is worth in pounds: a parcel
/// to Great Britain, in another currency, from a seller registered for the
/// United Kingdom's VAT carries that VAT or none according to what its
/// goods are worth against [`UK_CONSIGNMENT_LIMIT_PENCE`], and states it
/// in pounds.
pub fn needs_pound_rate(profile: TaxProfile, destination: &Destination, currency: &str) -> bool {
    profile.uk_vat_registered
        && !currency.eq_ignore_ascii_case(POUND)
        && territory(&destination.country, &destination.postal_code) == Territory::GreatBritain
}

/// A sale as [`decide_sale`] taxes it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sale<'a> {
    /// `(tax category, what the line is taxed on)`: its price VAT included,
    /// with the share of delivery it carries.
    pub lines: &'a [(&'a str, u64)],
    /// What the goods of each line were sold for, VAT included, delivery
    /// left out: what a parcel to Great Britain is worth. Empty when
    /// `lines` hold no delivery, and are that already.
    pub goods: &'a [u64],
    pub currency: &'a str,
    /// The euro rate of `currency` on the day, when it is not the euro.
    pub euro_rate: Option<&'a ExchangeRate>,
    /// The pound's euro rate on the day, for a sale to Great Britain in
    /// another currency.
    pub pound_rate: Option<&'a ExchangeRate>,
    /// An expectation, not an invoice: a sale to another EU country that
    /// cannot be counted towards the threshold (another currency, no rate
    /// at hand) is taken to be under it, as a first sale of the year is,
    /// where an invoice taxes it at destination.
    pub expected: bool,
}

/// The tax of a sale whose lines are `(tax category, price VAT included)`,
/// in `currency`, given the year's distance sales before it. A sale in
/// another currency than the euro counts towards the threshold for what it
/// is worth at `euro_rate` (the rate of that currency on the day); without
/// one it cannot be counted and is taxed at destination, which [`accepts`]
/// lets through for a seller registered for the One-Stop Shop alone.
///
/// The lines carry no delivery and no pound rate is given: see
/// [`decide_sale`] for a sale that has either.
pub fn decide(
    profile: TaxProfile,
    destination: &Destination,
    lines: &[(&str, u64)],
    currency: &str,
    euro_rate: Option<&ExchangeRate>,
    before: DistanceSales,
) -> Decision {
    decide_sale(
        profile,
        destination,
        &Sale {
            lines,
            goods: &[],
            currency,
            euro_rate,
            pound_rate: None,
            expected: false,
        },
        before,
    )
}

/// The tax of `sale`, given the year's distance sales before it: what
/// [`decide`] says, and for a parcel to Great Britain from a seller
/// registered for the United Kingdom's VAT, that VAT when its goods are
/// worth [`UK_CONSIGNMENT_LIMIT_PENCE`] or less, excluding VAT and
/// delivery, in pounds at the day's rates. A parcel that cannot be
/// measured (another currency, no rate) is taken to be under the limit, as
/// most are: an invoice is not issued without the rate
/// ([`needs_pound_rate`]), an expectation is.
pub fn decide_sale(
    profile: TaxProfile,
    destination: &Destination,
    sale: &Sale<'_>,
    before: DistanceSales,
) -> Decision {
    let Sale {
        lines,
        currency,
        euro_rate,
        ..
    } = *sale;
    let in_euros = currency.eq_ignore_ascii_case(EURO);
    let euro_rate = euro_rate.filter(|rate| {
        if in_euros {
            return false;
        }
        let converts = rate.converts(currency);
        if !converts {
            tracing::warn!(
                currency,
                rate_currency = rate.currency,
                per_euro = rate.per_euro,
                "not the euro rate of this currency: ignored"
            );
        }
        converts
    });
    let rates_in = |country: &str| -> Vec<Option<u32>> {
        lines
            .iter()
            .map(|(category, _)| Some(rate_bps(country, category)))
            .collect()
    };
    let excl_vat = |rates: &[Option<u32>]| -> u64 {
        let total: u64 = lines.iter().map(|(_, amount)| amount).sum();
        let vat: u64 = vat_breakdown(
            lines
                .iter()
                .zip(rates)
                .filter_map(|((_, amount), rate)| rate.map(|rate| (rate, *amount))),
        )
        .iter()
        .map(|subtotal| subtotal.vat_cents)
        .sum();
        total - vat
    };
    // What a sum excluding VAT counts for, in euro cents; `None` when it
    // cannot be counted.
    let euro_cents = |cents: u64| -> Option<u64> {
        if in_euros {
            Some(cents)
        } else {
            euro_rate.and_then(|rate| rate.to_euro_cents(cents))
        }
    };
    let count = |sales: u64| -> DistanceSales {
        let sales_cents = before.sales_cents + euro_cents(sales).unwrap_or(0);
        DistanceSales {
            sales_cents,
            passed: before.passed || sales_cents > EU_DISTANCE_THRESHOLD_CENTS,
        }
    };
    let counted_at = || euro_rate.cloned();
    let none = || vec![None; lines.len()];
    match territory(&destination.country, &destination.postal_code) {
        Territory::Outside => Decision {
            regime: TaxRegime::Export,
            tax_country: destination.country.clone(),
            rates: none(),
            distance: before,
            ..Decision::default()
        },
        Territory::GreatBritain => {
            let export = Decision {
                regime: TaxRegime::Export,
                tax_country: destination.country.clone(),
                rates: none(),
                distance: before,
                ..Decision::default()
            };
            if !profile.uk_vat_registered {
                return export;
            }
            let rates = rates_in(GREAT_BRITAIN);
            // What the goods are worth without their VAT, delivery left out.
            let goods: Vec<u64> = if sale.goods.len() == lines.len() {
                sale.goods.to_vec()
            } else {
                lines.iter().map(|(_, amount)| *amount).collect()
            };
            let vat: u64 = vat_breakdown(
                goods
                    .iter()
                    .zip(&rates)
                    .filter_map(|(amount, rate)| rate.map(|rate| (rate, *amount))),
            )
            .iter()
            .map(|subtotal| subtotal.vat_cents)
            .sum();
            let worth = goods.iter().sum::<u64>() - vat;
            let uk_consignment_pence = pence(worth, currency, euro_rate, sale.pound_rate);
            let pound_rate = uk_consignment_pence
                .filter(|_| !currency.eq_ignore_ascii_case(POUND))
                .and(sale.pound_rate.cloned());
            if uk_consignment_pence.is_some_and(|worth| worth > UK_CONSIGNMENT_LIMIT_PENCE) {
                return Decision {
                    uk_consignment_pence,
                    pound_rate,
                    ..export
                };
            }
            Decision {
                regime: TaxRegime::UkVat,
                tax_country: GREAT_BRITAIN.to_owned(),
                rates,
                distance: before,
                euro_rate: None,
                uk_consignment_pence,
                pound_rate,
            }
        }
        Territory::France if !profile.vat_registered => Decision {
            regime: TaxRegime::Franchise,
            tax_country: SELLER_COUNTRY.to_owned(),
            rates: none(),
            distance: before,
            ..Decision::default()
        },
        Territory::France => Decision {
            regime: TaxRegime::Domestic,
            tax_country: SELLER_COUNTRY.to_owned(),
            rates: rates_in(SELLER_COUNTRY),
            distance: before,
            ..Decision::default()
        },
        Territory::Eu(country) if profile.vat_registered && destination.vat_number.is_some() => {
            Decision {
                regime: TaxRegime::ReverseCharge,
                tax_country: country,
                rates: none(),
                distance: before,
                ..Decision::default()
            }
        }
        Territory::Eu(_) if !profile.vat_registered => {
            let rates = none();
            let distance = count(excl_vat(&rates));
            Decision {
                regime: TaxRegime::Franchise,
                tax_country: SELLER_COUNTRY.to_owned(),
                rates,
                distance,
                euro_rate: counted_at(),
                ..Decision::default()
            }
        }
        Territory::Eu(country) => {
            let origin = rates_in(SELLER_COUNTRY);
            // In euros, or converted: whether this sale passes the
            // threshold. A sale that cannot be counted is taxed at
            // destination (see `accepts`).
            let crosses = euro_cents(excl_vat(&origin))
                .map(|sale| before.sales_cents + sale > EU_DISTANCE_THRESHOLD_CENTS);
            if profile.oss_registered || before.passed || crosses.unwrap_or(!sale.expected) {
                let rates = rates_in(&country);
                let distance = count(excl_vat(&rates));
                Decision {
                    regime: TaxRegime::Oss,
                    tax_country: country,
                    rates,
                    distance,
                    euro_rate: counted_at(),
                    ..Decision::default()
                }
            } else {
                let distance = count(excl_vat(&origin));
                Decision {
                    regime: TaxRegime::DistanceOrigin,
                    tax_country: SELLER_COUNTRY.to_owned(),
                    rates: origin,
                    distance,
                    euro_rate: counted_at(),
                    ..Decision::default()
                }
            }
        }
    }
}

/// What the goods of a parcel sent into the EU from outside it may be
/// worth, excluding VAT and delivery, for the Import One-Stop Shop to take
/// them: 150 €. A dearer parcel is taxed when it is imported.
pub const IOSS_CONSIGNMENT_LIMIT_EUR_CENTS: u64 = 15_000;

/// How the goods of a sale that are sent from outside the EU are taxed,
/// apart from the rest of it ([`decide_imported`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Imported {
    /// [`TaxRegime::Ioss`] or [`TaxRegime::Import`].
    pub regime: TaxRegime,
    /// The country the goods go to, whose VAT they carry under the Import
    /// One-Stop Shop: `FR` for France, `XI` for Northern Ireland.
    pub tax_country: String,
    /// Which lines of the sale they are, by their place in it.
    pub lines: Vec<usize>,
    /// The rate of each of those lines, in basis points; `None` when the
    /// parcel is taxed at import.
    pub rates: Vec<Option<u32>>,
    /// What those goods are worth in euro cents, excluding VAT and
    /// delivery: what [`IOSS_CONSIGNMENT_LIMIT_EUR_CENTS`] is held
    /// against. `None` when it could not be measured (another currency, no
    /// rate given): the parcel is then taken to be under the limit, as most
    /// are; an invoice is not issued without the rate
    /// ([`needs_euro_rate_for_imports`]), an expectation is.
    pub consignment_eur_cents: Option<u64>,
}

/// Whether goods a seller sends from outside the EU to `destination` are
/// taxed apart from the rest of a sale: the seller is registered with the
/// Import One-Stop Shop, the goods go to the EU's VAT area (France and
/// Northern Ireland among it), and the buyer is a consumer. A business that
/// gave a valid VAT number buys as before: the scheme is for consumers.
pub fn takes_imports(profile: TaxProfile, destination: &Destination) -> bool {
    profile.ioss_registered
        && destination.vat_number.is_none()
        && matches!(
            territory(&destination.country, &destination.postal_code),
            Territory::France | Territory::Eu(_)
        )
}

/// Whether the tax of goods sent from outside the EU hangs on the euro
/// rate of the sale's currency: they are held against
/// [`IOSS_CONSIGNMENT_LIMIT_EUR_CENTS`] in euros.
pub fn needs_euro_rate_for_imports(
    profile: TaxProfile,
    destination: &Destination,
    currency: &str,
) -> bool {
    !currency.eq_ignore_ascii_case(EURO) && takes_imports(profile, destination)
}

/// How the lines of `sale` that are sent from outside the EU (`outside`,
/// one answer a line) are taxed, when [`takes_imports`] says they are taxed
/// apart: together they are one parcel, which carries the VAT of the
/// buyer's country under the Import One-Stop Shop when its goods are worth
/// [`IOSS_CONSIGNMENT_LIMIT_EUR_CENTS`] or less, excluding that VAT and
/// delivery, and none when they are worth more. `None` when no line is
/// sent from outside, or when such goods are taxed like the rest: the
/// whole sale is then [`decide_sale`]'s. With some, the other lines alone
/// are.
pub fn decide_imported(
    profile: TaxProfile,
    destination: &Destination,
    sale: &Sale<'_>,
    outside: &[bool],
) -> Option<Imported> {
    if !takes_imports(profile, destination) {
        return None;
    }
    let lines: Vec<usize> = (0..sale.lines.len())
        .filter(|line| outside.get(*line).copied().unwrap_or(false))
        .collect();
    if lines.is_empty() {
        return None;
    }
    let tax_country = match territory(&destination.country, &destination.postal_code) {
        Territory::Eu(country) => country,
        _ => SELLER_COUNTRY.to_owned(),
    };
    let rates: Vec<u32> = lines
        .iter()
        .map(|line| rate_bps(&tax_country, sale.lines[*line].0))
        .collect();
    // What the goods are worth without their VAT, delivery left out.
    let goods = |line: usize| -> u64 {
        if sale.goods.len() == sale.lines.len() {
            sale.goods[line]
        } else {
            sale.lines[line].1
        }
    };
    let sold: u64 = lines.iter().map(|line| goods(*line)).sum();
    let vat: u64 = vat_breakdown(
        lines
            .iter()
            .zip(&rates)
            .map(|(line, rate)| (*rate, goods(*line))),
    )
    .iter()
    .map(|subtotal| subtotal.vat_cents)
    .sum();
    let worth = sold - vat;
    let consignment_eur_cents = if sale.currency.eq_ignore_ascii_case(EURO) {
        Some(worth)
    } else {
        sale.euro_rate
            .filter(|rate| rate.converts(sale.currency))
            .and_then(|rate| rate.to_euro_cents(worth))
    };
    if consignment_eur_cents.is_some_and(|worth| worth > IOSS_CONSIGNMENT_LIMIT_EUR_CENTS) {
        return Some(Imported {
            regime: TaxRegime::Import,
            tax_country,
            rates: vec![None; lines.len()],
            lines,
            consignment_eur_cents,
        });
    }
    Some(Imported {
        regime: TaxRegime::Ioss,
        tax_country,
        rates: rates.into_iter().map(Some).collect(),
        lines,
        consignment_eur_cents,
    })
}

/// The lines of a sale of `count` that [`decide_imported`] did not take:
/// the rest of the sale, which [`decide_sale`] taxes without them. All of
/// them when it took none.
pub fn lines_beside(imported: Option<&Imported>, count: usize) -> Vec<usize> {
    (0..count)
        .filter(|line| imported.is_none_or(|imported| !imported.lines.contains(line)))
        .collect()
}

/// The VAT in the price of a kind of goods sold at home, in basis points:
/// France's rate for it, or none for a seller exempt of VAT. What a margin
/// is worked out with before any sale says where it goes.
pub fn home_rate_bps(profile: TaxProfile, category: &str) -> u32 {
    if profile.vat_registered {
        rate_bps(SELLER_COUNTRY, category)
    } else {
        0
    }
}

/// Whether goods sent to `country` (ISO 3166 alpha-2) leave the EU VAT
/// area: a sale there is an export, and carries no VAT of the EU. Told of
/// the country alone, so the few places a postal code sets apart
/// ([`territory`]) stand with their country, Northern Ireland with the
/// United Kingdom.
pub fn is_export(country: &str) -> bool {
    matches!(
        territory(&country.to_ascii_uppercase(), ""),
        Territory::Outside | Territory::GreatBritain
    )
}

/// The VAT in the price of a kind of goods sold to `country` in a parcel
/// worth [`UK_CONSIGNMENT_LIMIT_PENCE`] or less, in basis points, when that
/// is the United Kingdom's and the seller is registered for it; `None` for
/// every other country and seller.
pub fn uk_rate_bps(profile: TaxProfile, country: &str, category: &str) -> Option<u32> {
    (profile.uk_vat_registered
        && territory(&country.to_ascii_uppercase(), "") == Territory::GreatBritain)
        .then(|| rate_bps(GREAT_BRITAIN, category))
}

/// A sale as it is charged, before anything says how it is taxed: its
/// lines at full price, the discount code that comes off them and the
/// delivery that comes on top. The invoice, the VAT a checkout shows and
/// the VAT kept with an order all tax it through [`Charged::parcels`], so
/// the 135 £ and the 150 € are held against the same figures in the three
/// (#1085).
#[derive(Debug, Clone, Copy, Default)]
pub struct Charged<'a> {
    /// `(tax category, price VAT included)` a line, at full price.
    pub lines: &'a [(&'a str, u64)],
    /// Which lines are goods sent from outside the EU, one answer a line;
    /// empty when none is.
    pub outside: &'a [bool],
    /// The currency the sale is charged in: what the limits of a parcel
    /// are measured from.
    pub currency: &'a str,
    /// What a discount code takes off the lines, VAT included.
    pub discount_cents: u64,
    /// The delivery charged on top of the goods, VAT included.
    pub shipping_cents: u64,
    /// The euro rate of `currency` on the day, when it is not the euro.
    pub euro_rate: Option<&'a ExchangeRate>,
    /// The pound's euro rate on the day, for a sale to Great Britain in
    /// another currency.
    pub pound_rate: Option<&'a ExchangeRate>,
}

/// A [`Charged`] sale split into what its tax is decided on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parcels {
    /// What each line was really sold for: its price less its share of the
    /// discount, spread over the lines in proportion, to the cent. What a
    /// parcel is worth is of these.
    pub goods: Vec<u64>,
    /// What each line is taxed on: that, with the share of delivery it
    /// carries (delivery is an accessory of the goods, taxed with them).
    pub net: Vec<u64>,
    /// The goods sent from outside the EU, one parcel taxed apart
    /// ([`decide_imported`]); `None` when the sale has none, or they are
    /// taxed like the rest.
    pub imported: Option<Imported>,
    /// The other lines, by their place in the sale: what
    /// [`Parcels::decide_beside`] taxes.
    pub beside: Vec<usize>,
}

impl Charged<'_> {
    /// The sale as its tax is decided: the discount taken off each line
    /// and delivery put on them first, then the goods sent from outside
    /// the EU set apart, held against their limit for what they were
    /// really sold for.
    pub fn parcels(&self, profile: TaxProfile, destination: &Destination) -> Parcels {
        let gross: Vec<u64> = self.lines.iter().map(|(_, amount)| *amount).collect();
        let goods: Vec<u64> = gross
            .iter()
            .zip(spread(&gross, self.discount_cents))
            .map(|(line, off)| line.saturating_sub(off))
            .collect();
        let net: Vec<u64> = goods
            .iter()
            .zip(shipping_shares(&goods, self.shipping_cents))
            .map(|(line, shipping)| line + shipping)
            .collect();
        let sold: Vec<(&str, u64)> = self
            .lines
            .iter()
            .zip(&net)
            .map(|((category, _), net)| (*category, *net))
            .collect();
        let imported = decide_imported(
            profile,
            destination,
            &Sale {
                lines: &sold,
                goods: &goods,
                currency: self.currency,
                euro_rate: self.euro_rate,
                pound_rate: None,
                expected: false,
            },
            self.outside,
        );
        let beside = lines_beside(imported.as_ref(), sold.len());
        Parcels {
            goods,
            net,
            imported,
            beside,
        }
    }
}

impl Parcels {
    /// The tax of the lines beside the goods taxed apart, given the year's
    /// distance sales before the sale ([`decide_sale`]). `expected` is
    /// [`Sale::expected`].
    pub fn decide_beside(
        &self,
        profile: TaxProfile,
        destination: &Destination,
        charged: &Charged<'_>,
        before: DistanceSales,
        expected: bool,
    ) -> Decision {
        let sold: Vec<(&str, u64)> = self
            .beside
            .iter()
            .map(|line| (charged.lines[*line].0, self.net[*line]))
            .collect();
        let goods: Vec<u64> = self.beside.iter().map(|line| self.goods[*line]).collect();
        decide_sale(
            profile,
            destination,
            &Sale {
                lines: &sold,
                goods: &goods,
                currency: charged.currency,
                euro_rate: charged.euro_rate,
                pound_rate: charged.pound_rate,
                expected,
            },
            before,
        )
    }

    /// The rate of each line where it stands in the sale, `decision` being
    /// that of the lines beside.
    pub fn rates(&self, decision: &Decision) -> Vec<Option<u32>> {
        let mut rates: Vec<Option<u32>> = vec![None; self.net.len()];
        for (line, rate) in self.beside.iter().zip(&decision.rates) {
            rates[*line] = *rate;
        }
        if let Some(imported) = &self.imported {
            for (line, rate) in imported.lines.iter().zip(&imported.rates) {
                rates[*line] = *rate;
            }
        }
        rates
    }

    /// The VAT of the lines `of`, by rate, each taxed at its `rates` on
    /// what it was sold for with its delivery.
    pub fn vat_of(&self, rates: &[Option<u32>], of: &[usize]) -> Vec<VatSubtotal> {
        vat_breakdown(
            of.iter()
                .filter_map(|line| rates[*line].map(|rate| (rate, self.net[*line]))),
        )
    }
}

/// The VAT a sale is expected to carry before it is invoiced
/// ([`expected_vat`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpectedVat {
    /// The VAT by rate: of the goods taxed apart and of the others, a
    /// rate both carry said once for each, as an invoice works them out.
    pub vat: Vec<VatSubtotal>,
    /// Whose VAT it is: one country's, or two for goods of both kinds
    /// taxed in two places. Empty when the sale carries none.
    pub countries: Vec<String>,
    /// Some of the goods carry no VAT at the sale because their parcel is
    /// taxed when it is imported: goods sent from outside the EU worth
    /// more than [`IOSS_CONSIGNMENT_LIMIT_EUR_CENTS`] from a seller with
    /// the Import One-Stop Shop, or a parcel to Great Britain worth more
    /// than [`UK_CONSIGNMENT_LIMIT_PENCE`] from a seller registered there.
    /// Whoever receives it is asked for that VAT and the duty, which the
    /// total paid does not hold (#1094). A seller in neither scheme
    /// charges the VAT of the sale, or exports: nothing here.
    pub at_delivery: bool,
}

impl ExpectedVat {
    pub fn vat_cents(&self) -> u64 {
        self.vat.iter().map(|subtotal| subtotal.vat_cents).sum()
    }
}

/// The VAT `charged` is expected to carry before it is invoiced: taxed as
/// its invoice will be ([`Charged::parcels`], the discount off each line
/// and delivery on them before a parcel is held against its limit), as a
/// first sale of the year, the buyer's VAT number taken at its word. A
/// parcel that cannot be measured for want of a rate is taken to be under
/// its limit, and a sale that cannot be counted under the threshold of EU
/// distance sales: the invoice, which is not issued without the rates,
/// says what the sale carried. This is known when the payment is asked
/// for, and is what a checkout shows and a margin is told with meanwhile.
pub fn expected_vat(
    profile: TaxProfile,
    destination: &Destination,
    charged: &Charged<'_>,
) -> ExpectedVat {
    let parcels = charged.parcels(profile, destination);
    let decision = parcels.decide_beside(
        profile,
        destination,
        charged,
        DistanceSales::default(),
        true,
    );
    let rates = parcels.rates(&decision);
    let mut expected = ExpectedVat {
        at_delivery: parcels
            .imported
            .as_ref()
            .is_some_and(|imported| imported.regime == TaxRegime::Import)
            || (decision.regime == TaxRegime::Export
                && decision
                    .uk_consignment_pence
                    .is_some_and(|worth| worth > UK_CONSIGNMENT_LIMIT_PENCE)),
        ..ExpectedVat::default()
    };
    let beside = parcels.vat_of(&rates, &parcels.beside);
    if !beside.is_empty() {
        expected.countries.push(decision.tax_country.clone());
        expected.vat.extend(beside);
    }
    if let Some(imported) = &parcels.imported {
        let apart = parcels.vat_of(&rates, &imported.lines);
        if !apart.is_empty() {
            if !expected.countries.contains(&imported.tax_country) {
                expected.countries.push(imported.tax_country.clone());
            }
            expected.vat.extend(apart);
        }
    }
    expected
}

/// [`expected_vat`] as one sum, in minor units: what an order keeps with
/// its costs.
pub fn expected_vat_cents(
    profile: TaxProfile,
    destination: &Destination,
    charged: &Charged<'_>,
) -> u64 {
    expected_vat(profile, destination, charged).vat_cents()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_country_outside_the_vat_area_is_an_export() {
        assert!(is_export("US"));
        assert!(is_export("gb"));
        assert!(is_export("CH"));
        assert!(!is_export("FR"));
        assert!(!is_export("MC"));
        assert!(!is_export("de"));
    }

    #[test]
    fn a_sale_s_expected_vat_follows_what_is_charged() {
        let lines = [("standard", 6_000), ("books", 2_110)];
        // 10.00 at 20 % and 1.10 at 5.5 %.
        assert_eq!(
            expected_of(REGISTERED, &to("FR", "75001"), &lines, &[], "EUR", 8_110),
            1_110
        );
        // Half off the goods halves their tax; shipping carries its share.
        assert_eq!(
            expected_of(REGISTERED, &to("FR", "75001"), &lines, &[], "EUR", 4_055),
            555
        );
        assert_eq!(
            expected_of(
                REGISTERED,
                &to("FR", "75001"),
                &lines,
                &[],
                "EUR",
                8_110 + 811
            ),
            1_221
        );
        // None where none applies: an exempt seller, goods leaving the EU.
        assert_eq!(
            expected_of(
                TaxProfile::default(),
                &to("FR", "75001"),
                &lines,
                &[],
                "EUR",
                8_110
            ),
            0
        );
        assert_eq!(
            expected_of(REGISTERED, &to("US", "10001"), &lines, &[], "EUR", 8_110),
            0
        );
        assert_eq!(
            expected_of(REGISTERED, &to("FR", "75001"), &[], &[], "EUR", 0),
            0
        );
        assert_eq!(home_rate_bps(REGISTERED, "standard"), 2_000);
        assert_eq!(home_rate_bps(TaxProfile::default(), "standard"), 0);
    }

    #[test]
    fn a_parcel_taxed_at_import_is_told_as_asked_for_at_delivery() {
        let schemes = TaxProfile {
            vat_registered: true,
            oss_registered: true,
            uk_vat_registered: true,
            ioss_registered: true,
        };
        let asked = |profile,
                     destination: &Destination,
                     lines: &[(&str, u64)],
                     outside: &[bool],
                     currency| {
            expected_vat(
                profile,
                destination,
                &Charged {
                    lines,
                    outside,
                    currency,
                    discount_cents: 0,
                    shipping_cents: 0,
                    euro_rate: None,
                    pound_rate: None,
                },
            )
            .at_delivery
        };
        let germany = to("DE", "10115");
        // Goods from outside the EU: the buyer's VAT up to 150 €, the
        // border's above.
        assert!(!asked(
            schemes,
            &germany,
            &[("standard", 11_900)],
            &[true],
            "EUR"
        ));
        assert!(asked(
            schemes,
            &germany,
            &[("standard", 30_000)],
            &[true],
            "EUR"
        ));
        // Beside goods taxed at the sale, the dear parcel is still asked for.
        assert!(asked(
            schemes,
            &germany,
            &[("standard", 30_000), ("standard", 2_000)],
            &[true, false],
            "EUR"
        ));
        // Goods already in the EU are taxed at the sale, whatever they cost.
        assert!(!asked(
            schemes,
            &germany,
            &[("standard", 30_000)],
            &[false],
            "EUR"
        ));
        // A seller outside the scheme taxes the sale as any other.
        assert!(!asked(
            REGISTERED,
            &germany,
            &[("standard", 30_000)],
            &[true],
            "EUR"
        ));
        // Great Britain: 135 £ of goods without their VAT.
        let britain = to("GB", "SW1A 1AA");
        assert!(!asked(
            schemes,
            &britain,
            &[("standard", 12_000)],
            &[false],
            "GBP"
        ));
        assert!(asked(
            schemes,
            &britain,
            &[("standard", 30_000)],
            &[false],
            "GBP"
        ));
        // A seller not registered there exports: the storefront's general
        // word on deliveries outside the EU covers it.
        assert!(!asked(
            REGISTERED,
            &britain,
            &[("standard", 30_000)],
            &[false],
            "GBP"
        ));
        // A parcel that cannot be measured is taken to be under its limit.
        assert!(!asked(
            schemes,
            &germany,
            &[("standard", 300_000)],
            &[true],
            "SEK"
        ));
    }

    /// The rate levels the `world-tax` table has.
    const LEVELS: [&str; 5] = [
        "standard",
        "reduced",
        "reduced_alt",
        "super_reduced",
        "zero",
    ];

    const REGISTERED: TaxProfile = TaxProfile {
        vat_registered: true,
        oss_registered: false,
        uk_vat_registered: false,
        ioss_registered: false,
    };

    /// Registered in France and with HMRC.
    const IN_UK: TaxProfile = TaxProfile {
        vat_registered: true,
        oss_registered: false,
        uk_vat_registered: true,
        ioss_registered: false,
    };

    /// Registered in France and with the Import One-Stop Shop.
    const WITH_IOSS: TaxProfile = TaxProfile {
        vat_registered: true,
        oss_registered: false,
        uk_vat_registered: false,
        ioss_registered: true,
    };

    fn sale<'a>(lines: &'a [(&'a str, u64)], goods: &'a [u64], currency: &'a str) -> Sale<'a> {
        Sale {
            lines,
            goods,
            currency,
            ..Sale::default()
        }
    }

    /// What a sale is expected to carry before its invoice, with goods
    /// sent from outside the EU among it (#1073): theirs apart, the rest
    /// as before, both carried over to what is charged.
    #[test]
    fn a_sale_is_expected_to_carry_the_vat_its_goods_from_outside_will() {
        let berlin = to("DE", "10115");
        // A mug held in France and a cat tree sent from outside the EU.
        let lines = [("standard", 1_250), ("standard", 6_000)];
        let outside = [false, true];
        // 2.08 at France's 20 % under the threshold, 9.58 at Germany's 19 %.
        assert_eq!(
            expected_of(WITH_IOSS, &berlin, &lines, &outside, "EUR", 7_250),
            208 + 958
        );
        assert_eq!(lines_beside(None, 2), vec![0, 1]);
        // A tenth more for delivery: a tenth more VAT.
        assert_eq!(
            expected_of(WITH_IOSS, &berlin, &lines, &outside, "EUR", 7_975),
            1_283
        );
        // To France the tree carries France's VAT: one rate on the whole.
        assert_eq!(
            expected_of(
                WITH_IOSS,
                &to("FR", "75001"),
                &lines,
                &outside,
                "EUR",
                7_250
            ),
            1_208
        );
        // Without the scheme, or told of no goods from outside: as before.
        assert_eq!(
            expected_of(REGISTERED, &berlin, &lines, &outside, "EUR", 7_250),
            1_208
        );
        assert_eq!(
            expected_of(WITH_IOSS, &berlin, &lines, &[], "EUR", 7_250),
            1_208
        );
        // A sofa worth more than 150 € without VAT is taxed at import: the
        // sale carries the mug's VAT alone, and none on its own.
        let dear = [("standard", 1_250), ("standard", 24_000)];
        assert_eq!(
            expected_of(WITH_IOSS, &berlin, &dear, &outside, "EUR", 25_250),
            208
        );
        assert_eq!(
            expected_of(WITH_IOSS, &berlin, &dear[1..], &[true], "EUR", 24_000),
            0
        );
        // In another currency the parcel cannot be held against the limit
        // here, and is taken to be under it. No rate: the rest is taxed
        // where it goes, as before.
        assert_eq!(
            expected_of(WITH_IOSS, &berlin, &dear[1..], &[true], "SEK", 24_000),
            24_000 - 20_168
        );
        // A business that gave a VAT number buys as before: no VAT.
        let business = Destination {
            vat_number: Some("DE123456789".into()),
            ..berlin.clone()
        };
        assert_eq!(
            expected_of(WITH_IOSS, &business, &lines, &outside, "EUR", 7_250),
            0
        );
    }

    #[test]
    fn goods_sent_from_outside_the_eu_carry_the_buyers_vat_up_to_150_euros() {
        let berlin = to("DE", "10115");
        // 119.00 € at Germany's 19 %: 100.00 € of goods.
        let lines = [("standard", 11_900)];
        let under = decide_imported(WITH_IOSS, &berlin, &sale(&lines, &[], "EUR"), &[true])
            .expect("taxed apart");
        assert_eq!(under.regime, TaxRegime::Ioss);
        assert_eq!(under.tax_country, "DE");
        assert_eq!(under.lines, vec![0]);
        assert_eq!(under.rates, vec![Some(1900)]);
        assert_eq!(under.consignment_eur_cents, Some(10_000));
        // 178.50 € is 150.00 € of goods, the limit itself; a cent more of
        // goods is above it, and carries no VAT.
        let at = decide_imported(
            WITH_IOSS,
            &berlin,
            &sale(&[("standard", 17_850)], &[], "EUR"),
            &[true],
        )
        .unwrap();
        assert_eq!(at.regime, TaxRegime::Ioss);
        assert_eq!(
            at.consignment_eur_cents,
            Some(IOSS_CONSIGNMENT_LIMIT_EUR_CENTS)
        );
        let over = decide_imported(
            WITH_IOSS,
            &berlin,
            &sale(&[("standard", 17_852)], &[], "EUR"),
            &[true],
        )
        .unwrap();
        assert_eq!(over.regime, TaxRegime::Import);
        assert_eq!(over.tax_country, "DE");
        assert_eq!(over.rates, vec![None]);
        assert_eq!(over.consignment_eur_cents, Some(15_002));
        // A buyer in France is under the scheme too, at France's rates.
        let paris = decide_imported(
            WITH_IOSS,
            &to("FR", "75001"),
            &sale(&[("books", 2_110)], &[], "EUR"),
            &[true],
        )
        .unwrap();
        assert_eq!(paris.regime, TaxRegime::Ioss);
        assert_eq!(paris.tax_country, "FR");
        assert_eq!(paris.rates, vec![Some(550)]);
        // Northern Ireland follows the EU's rules for goods.
        let belfast = decide_imported(
            WITH_IOSS,
            &to("GB", "BT1 1AA"),
            &sale(&lines, &[], "EUR"),
            &[true],
        )
        .unwrap();
        assert_eq!(belfast.tax_country, NORTHERN_IRELAND);
        assert_eq!(belfast.rates, vec![Some(2000)]);
    }

    #[test]
    fn only_the_goods_sent_from_outside_are_held_against_the_limit() {
        let berlin = to("DE", "10115");
        // Three lines, with their share of delivery; the second leaves
        // from a warehouse in the EU. The goods alone are measured.
        let lines = [("standard", 12_500), ("standard", 60_000), ("books", 5_500)];
        let goods = [11_900, 59_500, 5_350];
        let taxed = decide_imported(
            WITH_IOSS,
            &berlin,
            &sale(&lines, &goods, "EUR"),
            &[true, false, true],
        )
        .unwrap();
        assert_eq!(taxed.regime, TaxRegime::Ioss);
        assert_eq!(taxed.lines, vec![0, 2]);
        // Books carry 7 % in Germany: 100.00 + 50.00.
        assert_eq!(taxed.rates, vec![Some(1900), Some(700)]);
        assert_eq!(taxed.consignment_eur_cents, Some(15_000));
        // No line from outside, a seller that is not registered with the
        // scheme, a business that gave its number, goods that leave the
        // EU: nothing is taxed apart.
        assert_eq!(
            decide_imported(
                WITH_IOSS,
                &berlin,
                &sale(&lines, &goods, "EUR"),
                &[false; 3]
            ),
            None
        );
        assert_eq!(
            decide_imported(WITH_IOSS, &berlin, &sale(&lines, &goods, "EUR"), &[]),
            None
        );
        assert_eq!(
            decide_imported(
                REGISTERED,
                &berlin,
                &sale(&lines, &goods, "EUR"),
                &[true; 3]
            ),
            None
        );
        let business = Destination {
            vat_number: Some("DE123456789".into()),
            ..berlin.clone()
        };
        assert!(!takes_imports(WITH_IOSS, &business));
        assert!(!takes_imports(WITH_IOSS, &to("US", "10001")));
        assert!(!takes_imports(WITH_IOSS, &to("GB", "SW1A 1AA")));
        assert!(takes_imports(WITH_IOSS, &to("MC", "98000")));
    }

    #[test]
    fn imported_goods_in_another_currency_are_measured_in_euros() {
        let berlin = to("DE", "10115");
        // 238.00 $ at 19 % is 200.00 $ of goods: 160.00 € at 1.25, above
        // the limit; 119.00 $ is 80.00 €, under it.
        let dollar = ExchangeRate::ecb("USD", "1.25", "2026-12-27");
        let over = decide_imported(
            WITH_IOSS,
            &berlin,
            &Sale {
                lines: &[("standard", 23_800)],
                currency: "USD",
                euro_rate: Some(&dollar),
                ..Sale::default()
            },
            &[true],
        )
        .unwrap();
        assert_eq!(over.regime, TaxRegime::Import);
        assert_eq!(over.consignment_eur_cents, Some(16_000));
        let under = decide_imported(
            WITH_IOSS,
            &berlin,
            &Sale {
                lines: &[("standard", 11_900)],
                currency: "USD",
                euro_rate: Some(&dollar),
                ..Sale::default()
            },
            &[true],
        )
        .unwrap();
        assert_eq!(under.regime, TaxRegime::Ioss);
        assert_eq!(under.consignment_eur_cents, Some(8_000));
        // Without the rate the parcel is taken to be under the limit, and
        // an invoice waits for the rate.
        let unmeasured = decide_imported(
            WITH_IOSS,
            &berlin,
            &sale(&[("standard", 23_800)], &[], "USD"),
            &[true],
        )
        .unwrap();
        assert_eq!(unmeasured.regime, TaxRegime::Ioss);
        assert_eq!(unmeasured.consignment_eur_cents, None);
        assert!(needs_euro_rate_for_imports(WITH_IOSS, &berlin, "USD"));
        assert!(!needs_euro_rate_for_imports(WITH_IOSS, &berlin, "eur"));
        assert!(!needs_euro_rate_for_imports(REGISTERED, &berlin, "USD"));
        // Later documents of the sale are taxed as its goods were.
        assert_eq!(rate_under(TaxRegime::Ioss, "DE", "books"), Some(700));
        assert_eq!(rate_under(TaxRegime::Import, "DE", "books"), None);
        assert_eq!(TaxRegime::parse("ioss"), Some(TaxRegime::Ioss));
        assert_eq!(TaxRegime::parse("import"), Some(TaxRegime::Import));
        assert!(TaxRegime::Ioss.is_of_imports() && TaxRegime::Import.is_of_imports());
        assert!(!TaxRegime::Oss.is_of_imports());
    }

    /// [`expected_vat_cents`] of `lines` charged `total_cents` in all:
    /// less than the lines add up to is a discount code, more is delivery.
    fn expected_of(
        profile: TaxProfile,
        destination: &Destination,
        lines: &[(&str, u64)],
        outside: &[bool],
        currency: &str,
        total_cents: u64,
    ) -> u64 {
        let goods: u64 = lines.iter().map(|(_, amount)| amount).sum();
        expected_vat_cents(
            profile,
            destination,
            &Charged {
                lines,
                outside,
                currency,
                discount_cents: goods.saturating_sub(total_cents),
                shipping_cents: total_cents.saturating_sub(goods),
                ..Charged::default()
            },
        )
    }

    fn rate(currency: &str, per_euro: &str) -> ExchangeRate {
        ExchangeRate {
            currency: currency.into(),
            per_euro: per_euro.into(),
            date: "2026-12-29".into(),
            source: "test".into(),
        }
    }

    /// What an invoice of the same sale carries: the discount off each
    /// line first, as `issue_invoice` does, then the two decisions.
    fn invoiced(
        profile: TaxProfile,
        destination: &Destination,
        charged: &Charged<'_>,
    ) -> (Option<TaxRegime>, Option<TaxRegime>, u64) {
        let parcels = charged.parcels(profile, destination);
        let decision = parcels.decide_beside(
            profile,
            destination,
            charged,
            DistanceSales::default(),
            false,
        );
        let rates = parcels.rates(&decision);
        let every: Vec<usize> = (0..charged.lines.len()).collect();
        let vat = parcels
            .vat_of(&rates, &every)
            .iter()
            .map(|subtotal| subtotal.vat_cents)
            .sum();
        (
            parcels.imported.map(|imported| imported.regime),
            // The other goods', when the sale has any.
            (!parcels.beside.is_empty()).then_some(decision.regime),
            vat,
        )
    }

    /// A discount code that brings a parcel under its limit does so for
    /// the VAT kept with the order as for its invoice (#1085): the limits
    /// are held against what is charged.
    #[test]
    fn the_vat_kept_with_an_order_holds_the_limits_against_what_is_charged() {
        // 200.00 € of goods from outside the EU with a 15 % code, to
        // Germany: worth 142.86 € without VAT, under the 150 €.
        let berlin = to("DE", "10115");
        let tree = Charged {
            lines: &[("standard", 20_000)],
            outside: &[true],
            currency: "EUR",
            discount_cents: 3_000,
            ..Charged::default()
        };
        assert_eq!(expected_vat_cents(WITH_IOSS, &berlin, &tree), 2_714);
        assert_eq!(
            invoiced(WITH_IOSS, &berlin, &tree),
            (Some(TaxRegime::Ioss), None, 2_714)
        );
        // Without the code it is taxed at import, and carries none.
        let full = Charged {
            discount_cents: 0,
            ..tree
        };
        assert_eq!(expected_vat_cents(WITH_IOSS, &berlin, &full), 0);

        // 170.00 £ with a 10 % code to London: worth 127.50 £ without VAT.
        let london = to("GB", "SW1A 1AA");
        let lamp = Charged {
            lines: &[("standard", 17_000)],
            currency: "GBP",
            discount_cents: 1_700,
            ..Charged::default()
        };
        assert_eq!(expected_vat_cents(IN_UK, &london, &lamp), 2_550);
        assert_eq!(
            invoiced(IN_UK, &london, &lamp),
            (None, Some(TaxRegime::UkVat), 2_550)
        );
        // Delivery is no part of what the parcel is worth: 150.00 £ of
        // goods and 30.00 £ to send them stay under the 135 £, and
        // delivery carries its VAT.
        let sent = Charged {
            lines: &[("standard", 15_000)],
            currency: "GBP",
            shipping_cents: 3_000,
            ..Charged::default()
        };
        assert_eq!(expected_vat_cents(IN_UK, &london, &sent), 3_000);
        assert_eq!(invoiced(IN_UK, &london, &sent).2, 3_000);
    }

    /// With the day's rates the VAT kept with an order measures a parcel
    /// priced in another currency, as its invoice does.
    #[test]
    fn the_vat_kept_with_an_order_measures_a_parcel_at_the_rates_given() {
        let london = to("GB", "SW1A 1AA");
        let pound = rate("GBP", "0.8000");
        // 300.00 € to London: 250.00 € without VAT, 200.00 £, above 135 £.
        let dear = Charged {
            lines: &[("standard", 30_000)],
            currency: "EUR",
            pound_rate: Some(&pound),
            ..Charged::default()
        };
        assert_eq!(expected_vat_cents(IN_UK, &london, &dear), 0);
        assert_eq!(invoiced(IN_UK, &london, &dear).1, Some(TaxRegime::Export));
        // No rate at hand: taken to be under the limit, as before.
        let unmeasured = Charged {
            pound_rate: None,
            ..dear
        };
        assert_eq!(expected_vat_cents(IN_UK, &london, &unmeasured), 5_000);
        // 120.00 € to London is under it at the rate too.
        let cheap = Charged {
            lines: &[("standard", 12_000)],
            ..dear
        };
        assert_eq!(expected_vat_cents(IN_UK, &london, &cheap), 2_000);

        // Goods from outside the EU in kronor: 2,400.00 kr at 11.50 kr a
        // euro are worth 175.37 € without Germany's VAT, above the 150 €.
        let berlin = to("DE", "10115");
        let krona = rate("SEK", "11.5000");
        let sofa = Charged {
            lines: &[("standard", 240_000)],
            outside: &[true],
            currency: "SEK",
            euro_rate: Some(&krona),
            ..Charged::default()
        };
        assert_eq!(expected_vat_cents(WITH_IOSS, &berlin, &sofa), 0);
        assert_eq!(
            invoiced(WITH_IOSS, &berlin, &sofa).0,
            Some(TaxRegime::Import)
        );
    }

    /// An expectation takes a sale it cannot count to be under the
    /// threshold of EU distance sales; an invoice taxes it at destination.
    #[test]
    fn an_expectation_without_a_rate_stays_under_the_threshold() {
        let berlin = to("DE", "10115");
        let lamp = Charged {
            lines: &[("standard", 12_000)],
            currency: "SEK",
            ..Charged::default()
        };
        // France's 20 %, not Germany's 19 %.
        assert_eq!(expected_vat_cents(REGISTERED, &berlin, &lamp), 2_000);
        assert_eq!(invoiced(REGISTERED, &berlin, &lamp).1, Some(TaxRegime::Oss));
    }

    fn to(country: &str, postal_code: &str) -> Destination {
        Destination {
            country: country.into(),
            postal_code: postal_code.into(),
            vat_number: None,
        }
    }

    #[test]
    fn the_eu_is_its_members_whatever_the_case() {
        for member in ["FR", "it", "DE", "PL", "IE"] {
            assert!(in_eu(member), "{member}");
        }
        for outside in ["CN", "US", "GB", "CH", "NO", ""] {
            assert!(!in_eu(outside), "{outside}");
        }
    }

    fn below() -> DistanceSales {
        DistanceSales::default()
    }

    #[test]
    fn rates_follow_the_kind_of_goods_and_the_country() {
        assert_eq!(rate_bps("FR", "standard"), 2000);
        assert_eq!(rate_bps("FR", "books"), 550);
        assert_eq!(rate_bps("FR", "food"), 550);
        assert_eq!(rate_bps("FR", "medicines"), 1000);
        assert_eq!(rate_bps("FR", "press"), 210);
        assert_eq!(rate_bps("DE", "books"), 700);
        assert_eq!(rate_bps("DE", "standard"), 1900);
        assert_eq!(rate_bps("IE", "books"), 0);
        assert_eq!(rate_bps("IT", "books"), 400);
        assert_eq!(rate_bps("DK", "books"), 2500);
        // Reviewed on 2026-10-17: Estonia's books are 9 %, not the 13 % of
        // accommodation; Czechia zero-rates books but not periodicals.
        assert_eq!(rate_bps("EE", "books"), 900);
        assert_eq!(rate_bps("CZ", "books"), 0);
        assert_eq!(rate_bps("CZ", "press"), 1200);
        // An unknown kind is standard.
        assert_eq!(rate_bps("DE", "cars"), 1900);
    }

    /// Latvia's 5 % on books and press (law of 2025-12-18) is a rate the
    /// `world-tax` table lacks: it comes from the file's `_overrides`. The
    /// other kinds keep the table's rates.
    #[test]
    fn a_rate_the_table_lacks_comes_from_an_override() {
        assert_eq!(rate_bps("LV", "books"), 500);
        assert_eq!(rate_bps("LV", "press"), 500);
        assert_eq!(rate_bps("LV", "standard"), 2100);
        assert_eq!(rate_bps("LV", "food"), 2100);
        assert_eq!(rate_bps("LV", "medicines"), 1200);
        // The override is Latvia's alone.
        assert_eq!(overrides()["lv_publications"].country, "LV");
    }

    /// An override is named after no level, holds in an EU country, and some
    /// category of that country uses it; no other country points at it, and
    /// every entry of a category is a level or an override.
    #[test]
    fn overrides_are_well_formed_and_used() {
        for (name, rate) in overrides() {
            assert!(!LEVELS.contains(&name.as_str()), "{name} shadows a level");
            assert!(
                eu_members().contains(&rate.country),
                "{name} holds in {}, not an EU country",
                rate.country
            );
            let pointing: Vec<(&str, &str)> = categories()
                .iter()
                .flat_map(|(category, levels)| {
                    levels
                        .iter()
                        .filter(|(_, level)| *level == name)
                        .map(move |(country, _)| (category.as_str(), country.as_str()))
                })
                .collect();
            assert!(!pointing.is_empty(), "{name} is used by no category");
            for (category, country) in pointing {
                assert_eq!(
                    country, rate.country,
                    "{category} points {country} at {name}"
                );
            }
        }
        for levels in categories().values() {
            for level in levels.values() {
                assert!(
                    LEVELS.contains(&level.as_str()) || overrides().contains_key(level),
                    "{level} is neither a level nor an override"
                );
            }
        }
    }

    /// The table was last checked against the published rates on the date it
    /// records. The Commission publishes its schedule yearly; past eighteen
    /// months the check is due again.
    #[test]
    fn the_table_was_reviewed_recently() {
        let raw: serde_json::Value = serde_json::from_str(CATEGORIES_JSON).unwrap();
        let reviewed_on = raw["_review"]["reviewed_on"]
            .as_str()
            .expect("_review.reviewed_on is a YYYY-MM-DD date");
        let mut parts = reviewed_on
            .split('-')
            .map(|part| part.parse::<i64>().unwrap());
        let (year, month, day) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let reviewed = timada_core::civil::days_since_epoch(year, month as u32, day as u32)
            .expect("reviewed_on is a calendar date");
        let today = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            / 86_400;
        let age_days = today - reviewed;
        assert!(age_days >= 0, "reviewed_on {reviewed_on} is in the future");
        assert!(
            age_days <= 548,
            "tax_categories.json was last reviewed on {reviewed_on}, {age_days} days ago: \
             check it against the Commission's current 'VAT rates applied in the Member \
             States' and bump _review.reviewed_on"
        );
    }

    /// The effective rate of every kind of goods in every EU country and in
    /// the United Kingdom, as `docs/invoicing.md` shows it to whoever
    /// reviews the table.
    fn rates_table() -> String {
        let mut kinds: Vec<&str> = categories().keys().map(String::as_str).collect();
        kinds.sort_unstable();
        kinds.insert(0, STANDARD);
        let percent = |bps: u32| -> String {
            if bps.is_multiple_of(100) {
                format!("{} %", bps / 100)
            } else {
                format!("{}.{} %", bps / 100, bps % 100 / 10)
            }
        };
        let mut members: Vec<&str> = eu_members().iter().map(String::as_str).collect();
        members.push(GREAT_BRITAIN);
        members.sort_unstable();
        let mut table = format!(
            "| Country | {} |\n|---|{}\n",
            kinds
                .iter()
                .map(|kind| {
                    let mut chars = kind.chars();
                    chars
                        .next()
                        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" | "),
            "---|".repeat(kinds.len())
        );
        for member in members {
            let rates: Vec<String> = kinds
                .iter()
                .map(|kind| percent(rate_bps(member, kind)))
                .collect();
            table.push_str(&format!("| {member} | {} |\n", rates.join(" | ")));
        }
        table
    }

    #[test]
    fn the_docs_table_matches_the_data() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/invoicing.md");
        let docs = std::fs::read_to_string(path).unwrap();
        let (start, end) = (
            "<!-- tax-categories:start -->",
            "<!-- tax-categories:end -->",
        );
        let from = docs
            .find(start)
            .expect("docs/invoicing.md has the start marker")
            + start.len();
        let to = docs
            .find(end)
            .expect("docs/invoicing.md has the end marker");
        let expected = rates_table();
        assert_eq!(
            docs[from..to].trim(),
            expected.trim(),
            "the rates table in docs/invoicing.md is stale; replace it with:\n\n{expected}"
        );
    }

    #[test]
    fn every_eu_country_has_every_kind() {
        for (category, levels) in categories() {
            for member in eu_members() {
                assert!(
                    levels.contains_key(member),
                    "{category} has no level for {member}"
                );
            }
        }
    }

    #[test]
    fn a_sale_in_france_is_taxed_in_france() {
        let decision = decide(
            REGISTERED,
            &to("FR", "75002"),
            &[("books", 1000)],
            "EUR",
            None,
            below(),
        );
        assert_eq!(decision.regime, TaxRegime::Domestic);
        assert_eq!(decision.rates, vec![Some(550)]);
        assert_eq!(decision.distance, below());
        // Monaco is France for VAT.
        let monaco = decide(
            REGISTERED,
            &to("MC", "98000"),
            &[("standard", 1000)],
            "EUR",
            None,
            below(),
        );
        assert_eq!(monaco.regime, TaxRegime::Domestic);
        let exempt = TaxProfile::default();
        let franchise = decide(
            exempt,
            &to("FR", "75002"),
            &[("standard", 1000)],
            "EUR",
            None,
            below(),
        );
        assert_eq!(franchise.regime, TaxRegime::Franchise);
        assert_eq!(franchise.rates, vec![None]);
    }

    #[test]
    fn leaving_the_eu_vat_area_is_an_export() {
        for (country, postal) in [
            ("US", "10001"),
            ("CA", "H2X 1Y4"),
            ("AE", ""),
            ("GB", "SW1A 1AA"),
            ("FR", "97100"),
            ("MQ", "97200"),
            ("ES", "35001"),
            ("FI", "22100"),
        ] {
            let decision = decide(
                REGISTERED,
                &to(country, postal),
                &[("standard", 1000)],
                "EUR",
                None,
                below(),
            );
            assert_eq!(decision.regime, TaxRegime::Export, "{country} {postal}");
            assert_eq!(decision.rates, vec![None]);
        }
        let exempt = decide(
            TaxProfile::default(),
            &to("US", "10001"),
            &[("standard", 1000)],
            "EUR",
            None,
            below(),
        );
        assert_eq!(exempt.regime, TaxRegime::Export);
    }

    #[test]
    fn a_business_with_a_valid_number_reverse_charges() {
        let business = Destination {
            vat_number: Some("DE123456789".into()),
            ..to("DE", "10115")
        };
        let decision = decide(
            REGISTERED,
            &business,
            &[("standard", 1000)],
            "EUR",
            None,
            below(),
        );
        assert_eq!(decision.regime, TaxRegime::ReverseCharge);
        assert_eq!(decision.tax_country, "DE");
        assert_eq!(decision.rates, vec![None]);
        assert_eq!(
            decision.distance,
            below(),
            "a business sale is no distance sale"
        );
        // A French business pays French VAT.
        let french = Destination {
            vat_number: Some("FR85120027016".into()),
            ..to("FR", "75002")
        };
        assert_eq!(
            decide(
                REGISTERED,
                &french,
                &[("standard", 1000)],
                "EUR",
                None,
                below()
            )
            .regime,
            TaxRegime::Domestic
        );
    }

    #[test]
    fn eu_consumers_pay_french_vat_until_the_threshold() {
        let lines = [("standard", 12_000)];
        // 100.00 excluding VAT at 20 %.
        let first = decide(REGISTERED, &to("DE", "10115"), &lines, "EUR", None, below());
        assert_eq!(first.regime, TaxRegime::DistanceOrigin);
        assert_eq!(first.tax_country, "FR");
        assert_eq!(first.rates, vec![Some(2000)]);
        assert_eq!(first.distance.sales_cents, 10_000);
        assert!(!first.distance.passed);

        // The sale that passes 10,000 € is taxed at destination already.
        let near = DistanceSales {
            sales_cents: 995_000,
            passed: false,
        };
        let crossing = decide(REGISTERED, &to("DE", "10115"), &lines, "EUR", None, near);
        assert_eq!(crossing.regime, TaxRegime::Oss);
        assert_eq!(crossing.tax_country, "DE");
        assert_eq!(crossing.rates, vec![Some(1900)]);
        assert!(crossing.distance.passed);
        // 120.00 at 19 %: 100.84 excluding VAT.
        assert_eq!(crossing.distance.sales_cents, 995_000 + 10_084);

        // Passed (this year or last): destination for every sale.
        let passed = DistanceSales {
            sales_cents: 0,
            passed: true,
        };
        assert_eq!(
            decide(
                REGISTERED,
                &to("IT", "00100"),
                &[("books", 1000)],
                "EUR",
                None,
                passed
            )
            .rates,
            vec![Some(400)]
        );
        // Registered for the One-Stop Shop: destination from the first euro.
        let oss = TaxProfile {
            vat_registered: true,
            oss_registered: true,
            uk_vat_registered: false,
            ioss_registered: false,
        };
        assert_eq!(
            decide(oss, &to("DE", "10115"), &lines, "EUR", None, below()).regime,
            TaxRegime::Oss
        );
        // A book and a lamp to Latvia: 5 % through the override, then 21 %.
        let latvia = decide(
            oss,
            &to("LV", "LV-1050"),
            &[("books", 1000), ("standard", 1000)],
            "EUR",
            None,
            below(),
        );
        assert_eq!(latvia.regime, TaxRegime::Oss);
        assert_eq!(latvia.tax_country, "LV");
        assert_eq!(latvia.rates, vec![Some(500), Some(2100)]);
        // Another currency is taxed at destination and not counted (and
        // only taken from a seller registered for the One-Stop Shop, see
        // `accepts`).
        let usd = decide(oss, &to("DE", "10115"), &lines, "USD", None, below());
        assert_eq!(usd.regime, TaxRegime::Oss);
        assert_eq!(usd.distance, below());
    }

    /// Without the One-Stop Shop, a sale to an EU consumer in another
    /// currency needs that currency's euro rate to be counted: a currency
    /// the Bank publishes no rate for is refused.
    #[test]
    fn a_distance_sale_in_a_currency_without_a_euro_rate_needs_the_one_stop_shop() {
        let oss = TaxProfile {
            vat_registered: true,
            oss_registered: true,
            uk_vat_registered: false,
            ioss_registered: false,
        };
        let germany = to("DE", "10115");
        assert!(needs_euro_rate(REGISTERED, &germany, "USD"));
        assert!(
            !needs_euro_rate(REGISTERED, &germany, "eur"),
            "case apart, euros"
        );
        assert!(!needs_euro_rate(oss, &germany, "USD"));
        assert_eq!(
            accepts(REGISTERED, &germany, "AED", false),
            Err(TaxRefusal::OssRequiredForCurrency)
        );
        assert_eq!(accepts(REGISTERED, &germany, "USD", true), Ok(()));
        assert_eq!(accepts(REGISTERED, &germany, "EUR", false), Ok(()));
        assert_eq!(accepts(oss, &germany, "AED", false), Ok(()));
        // Not distance sales: France, outside the EU, a business buyer, a
        // seller under the exemption.
        assert_eq!(
            accepts(REGISTERED, &to("FR", "75002"), "AED", false),
            Ok(())
        );
        assert_eq!(
            accepts(REGISTERED, &to("US", "10001"), "AED", false),
            Ok(())
        );
        let business = Destination {
            vat_number: Some("DE123456789".to_owned()),
            ..to("DE", "10115")
        };
        assert_eq!(accepts(REGISTERED, &business, "AED", false), Ok(()));
        assert!(!needs_euro_rate(REGISTERED, &business, "AED"));
        assert_eq!(
            accepts(TaxProfile::default(), &germany, "AED", false),
            Ok(())
        );
    }

    /// A sale in dollars counts for its worth in euros at the day's rate,
    /// which is what decides whether it passes the threshold.
    #[test]
    fn a_sale_in_another_currency_counts_at_the_euro_rate() {
        // 1 € = 1.25 $: 120.00 $ at 20 % is 100.00 $ excluding VAT, 80.00 €.
        let usd = ExchangeRate::ecb("USD", "1.25", "2026-10-14");
        let lines = [("standard", 12_000)];
        let first = decide(
            REGISTERED,
            &to("DE", "10115"),
            &lines,
            "USD",
            Some(&usd),
            below(),
        );
        assert_eq!(first.regime, TaxRegime::DistanceOrigin);
        assert_eq!(first.rates, vec![Some(2000)]);
        assert_eq!(first.distance.sales_cents, 8_000);
        assert_eq!(first.euro_rate.as_ref(), Some(&usd));

        // 9,930 € so far: 80 € more passes 10,000 €, so the sale is German
        // already, and counted at the German rate (120 $ at 19 %: 100.84 $,
        // 80.67 €).
        let near = DistanceSales {
            sales_cents: 993_000,
            passed: false,
        };
        let crossing = decide(
            REGISTERED,
            &to("DE", "10115"),
            &lines,
            "USD",
            Some(&usd),
            near,
        );
        assert_eq!(crossing.regime, TaxRegime::Oss);
        assert_eq!(crossing.tax_country, "DE");
        assert_eq!(crossing.rates, vec![Some(1900)]);
        assert!(crossing.distance.passed);
        assert_eq!(crossing.distance.sales_cents, 993_000 + 8_067);
        // Just short: 9,910 € and 80 € is 9,990 €, French VAT.
        let short = DistanceSales {
            sales_cents: 991_000,
            passed: false,
        };
        let under = decide(
            REGISTERED,
            &to("DE", "10115"),
            &lines,
            "USD",
            Some(&usd),
            short,
        );
        assert_eq!(under.regime, TaxRegime::DistanceOrigin);
        assert_eq!(under.distance.sales_cents, 999_000);
        assert!(!under.distance.passed);

        // The rate of another currency is no use: not counted, taxed at
        // destination (what `accepts` refuses without the One-Stop Shop).
        let gbp = ExchangeRate::ecb("GBP", "0.86", "2026-10-14");
        let unconverted = decide(
            REGISTERED,
            &to("DE", "10115"),
            &lines,
            "USD",
            Some(&gbp),
            below(),
        );
        assert_eq!(unconverted.regime, TaxRegime::Oss);
        assert_eq!(unconverted.distance, below());
        assert_eq!(unconverted.euro_rate, None);
        let without = decide(REGISTERED, &to("DE", "10115"), &lines, "USD", None, below());
        assert_eq!(without.regime, TaxRegime::Oss);
        assert_eq!(without.distance, below());
        // A rate given with euros changes nothing and is not recorded.
        let euros = decide(
            REGISTERED,
            &to("DE", "10115"),
            &lines,
            "EUR",
            Some(&usd),
            below(),
        );
        assert_eq!(euros.distance.sales_cents, 10_000);
        assert_eq!(euros.euro_rate, None);
        // Registered for the One-Stop Shop: German VAT as always, and the
        // sale counted now that it can be.
        let oss = TaxProfile {
            vat_registered: true,
            oss_registered: true,
            uk_vat_registered: false,
            ioss_registered: false,
        };
        let joined = decide(oss, &to("DE", "10115"), &lines, "USD", Some(&usd), below());
        assert_eq!(joined.regime, TaxRegime::Oss);
        assert_eq!(joined.distance.sales_cents, 8_067);
        assert_eq!(joined.euro_rate.as_ref(), Some(&usd));
        // An exempt seller's sale counts the same way.
        let exempt = decide(
            TaxProfile::default(),
            &to("DE", "10115"),
            &lines,
            "USD",
            Some(&usd),
            below(),
        );
        assert_eq!(exempt.regime, TaxRegime::Franchise);
        assert_eq!(exempt.distance.sales_cents, 9_600);
        // A French sale in dollars: neither counted nor recorded.
        let french = decide(
            REGISTERED,
            &to("FR", "75002"),
            &lines,
            "USD",
            Some(&usd),
            below(),
        );
        assert_eq!(french.regime, TaxRegime::Domestic);
        assert_eq!(french.euro_rate, None);
    }

    #[test]
    fn an_exempt_seller_still_counts_its_eu_sales() {
        let decision = decide(
            TaxProfile::default(),
            &to("BE", "1000"),
            &[("standard", 5_000)],
            "EUR",
            None,
            DistanceSales {
                sales_cents: 998_000,
                passed: false,
            },
        );
        assert_eq!(decision.regime, TaxRegime::Franchise);
        assert_eq!(decision.distance.sales_cents, 1_003_000);
        assert!(
            decision.distance.passed,
            "past the threshold: it must register"
        );
    }
    #[test]
    fn the_united_kingdom_has_its_rates_by_kind_of_goods() {
        assert_eq!(rate_bps("GB", "standard"), 2000);
        assert_eq!(rate_bps("GB", "books"), 0);
        assert_eq!(rate_bps("GB", "food"), 0);
        assert_eq!(rate_bps("GB", "press"), 0);
        // Sold without a prescription.
        assert_eq!(rate_bps("GB", "medicines"), 2000);
        // Northern Ireland has the same.
        for kind in ["standard", "books", "food", "medicines", "press"] {
            assert_eq!(rate_bps(NORTHERN_IRELAND, kind), rate_bps("GB", kind));
        }
    }

    /// A parcel to Great Britain from a seller registered there carries the
    /// United Kingdom's VAT when its goods are worth 135 £ or less without
    /// it, and none above: that one is taxed at the border.
    #[test]
    fn a_parcel_to_great_britain_carries_uk_vat_up_to_135_pounds() {
        let london = to("GB", "SW1A 1AA");
        // 120.00 £ at 20 %: 100.00 £ of goods.
        let under = decide(
            IN_UK,
            &london,
            &[("standard", 12_000)],
            "GBP",
            None,
            below(),
        );
        assert_eq!(under.regime, TaxRegime::UkVat);
        assert_eq!(under.tax_country, "GB");
        assert_eq!(under.rates, vec![Some(2000)]);
        assert_eq!(under.uk_consignment_pence, Some(10_000));
        assert_eq!(under.pound_rate, None);
        assert_eq!(under.distance, below(), "no EU distance sale");
        // 162.00 £ is 135.00 £ of goods, the limit itself; a penny more is
        // above it.
        let at = decide(
            IN_UK,
            &london,
            &[("standard", 16_200)],
            "GBP",
            None,
            below(),
        );
        assert_eq!(at.regime, TaxRegime::UkVat);
        assert_eq!(at.uk_consignment_pence, Some(UK_CONSIGNMENT_LIMIT_PENCE));
        let over = decide(
            IN_UK,
            &london,
            &[("standard", 16_202)],
            "GBP",
            None,
            below(),
        );
        assert_eq!(over.regime, TaxRegime::Export);
        assert_eq!(over.tax_country, "GB");
        assert_eq!(over.rates, vec![None]);
        assert_eq!(over.uk_consignment_pence, Some(13_502));
        // Each kind at its rate: a book carries none, and is worth its
        // whole price.
        let mixed = decide(
            IN_UK,
            &london,
            &[("books", 3_000), ("standard", 12_000)],
            "GBP",
            None,
            below(),
        );
        assert_eq!(mixed.regime, TaxRegime::UkVat);
        assert_eq!(mixed.rates, vec![Some(0), Some(2000)]);
        assert_eq!(mixed.uk_consignment_pence, Some(13_000));
        let books = decide(IN_UK, &london, &[("books", 13_501)], "GBP", None, below());
        assert_eq!(books.regime, TaxRegime::Export);
        // The Isle of Man is in the United Kingdom's VAT area.
        let man = decide(
            IN_UK,
            &to("IM", "IM1 1AA"),
            &[("standard", 12_000)],
            "GBP",
            None,
            below(),
        );
        assert_eq!(man.regime, TaxRegime::UkVat);
        assert_eq!(man.tax_country, "GB");
        // Jersey is not.
        let jersey = decide(
            IN_UK,
            &to("JE", "JE2 3AB"),
            &[("standard", 12_000)],
            "GBP",
            None,
            below(),
        );
        assert_eq!(jersey.regime, TaxRegime::Export);
        // A seller not registered there charges none: an export, as ever.
        let unregistered = decide(
            REGISTERED,
            &london,
            &[("standard", 12_000)],
            "GBP",
            None,
            below(),
        );
        assert_eq!(unregistered.regime, TaxRegime::Export);
        assert_eq!(unregistered.uk_consignment_pence, None);
        // Registered there and exempt in France: the United Kingdom's VAT
        // all the same.
        let exempt = TaxProfile {
            uk_vat_registered: true,
            ..TaxProfile::default()
        };
        assert_eq!(
            decide(
                exempt,
                &london,
                &[("standard", 12_000)],
                "GBP",
                None,
                below()
            )
            .regime,
            TaxRegime::UkVat
        );
        // A business buyer's EU number changes nothing there.
        let business = Destination {
            vat_number: Some("DE123456789".into()),
            ..london.clone()
        };
        assert_eq!(
            decide(
                IN_UK,
                &business,
                &[("standard", 12_000)],
                "GBP",
                None,
                below()
            )
            .regime,
            TaxRegime::UkVat
        );
    }

    /// The limit is on the goods: delivery, which the lines carry their
    /// share of, is left out of what the parcel is worth, and taxed with
    /// the goods.
    #[test]
    fn delivery_is_left_out_of_what_a_parcel_is_worth() {
        // 160.00 £ of goods and 8.00 £ of delivery: 133.33 £ without VAT.
        let sale = Sale {
            lines: &[("standard", 16_800)],
            goods: &[16_000],
            currency: "GBP",
            euro_rate: None,
            pound_rate: None,
            expected: false,
        };
        let decision = decide_sale(IN_UK, &to("GB", "M1 1AE"), &sale, below());
        assert_eq!(decision.regime, TaxRegime::UkVat);
        assert_eq!(decision.uk_consignment_pence, Some(13_333));
        assert_eq!(decision.rates, vec![Some(2000)]);
        // Without the goods apart, the lines are the goods.
        let whole = decide_sale(
            IN_UK,
            &to("GB", "M1 1AE"),
            &Sale { goods: &[], ..sale },
            below(),
        );
        assert_eq!(whole.regime, TaxRegime::Export);
        assert_eq!(whole.uk_consignment_pence, Some(14_000));
    }

    /// A parcel priced in another currency is held against the 135 £ at the
    /// day's rates, which the decision keeps.
    #[test]
    fn a_parcel_in_another_currency_is_measured_in_pounds() {
        let london = to("GB", "SW1A 1AA");
        let pound = ExchangeRate::ecb("GBP", "0.86", "2026-12-26");
        let dollar = ExchangeRate::ecb("USD", "1.25", "2026-12-26");
        let in_euros = |amount: u64| {
            decide_sale(
                IN_UK,
                &london,
                &Sale {
                    lines: &[("standard", amount)],
                    goods: &[],
                    currency: "EUR",
                    euro_rate: None,
                    pound_rate: Some(&pound),
                    expected: false,
                },
                below(),
            )
        };
        // 180.00 € is 150.00 € of goods, 129.00 £.
        let under = in_euros(18_000);
        assert_eq!(under.regime, TaxRegime::UkVat);
        assert_eq!(under.uk_consignment_pence, Some(12_900));
        assert_eq!(under.pound_rate.as_ref(), Some(&pound));
        assert_eq!(under.euro_rate, None);
        // 190.00 € is 158.33 € of goods, 136.16 £.
        let over = in_euros(19_000);
        assert_eq!(over.regime, TaxRegime::Export);
        assert_eq!(over.uk_consignment_pence, Some(13_616));
        assert_eq!(over.pound_rate.as_ref(), Some(&pound));
        // Dollars go through the euro: 120.00 $ is 100.00 $ of goods,
        // 80.00 €, 68.80 £.
        let dollars = decide_sale(
            IN_UK,
            &london,
            &Sale {
                lines: &[("standard", 12_000)],
                goods: &[],
                currency: "USD",
                euro_rate: Some(&dollar),
                pound_rate: Some(&pound),
                expected: false,
            },
            below(),
        );
        assert_eq!(dollars.regime, TaxRegime::UkVat);
        assert_eq!(dollars.uk_consignment_pence, Some(6_880));
        // Without a rate the parcel cannot be measured: taken to be under
        // the limit, and an invoice is not issued so.
        let unmeasured = decide(
            IN_UK,
            &london,
            &[("standard", 99_000)],
            "EUR",
            None,
            below(),
        );
        assert_eq!(unmeasured.regime, TaxRegime::UkVat);
        assert_eq!(unmeasured.uk_consignment_pence, None);
        assert!(needs_pound_rate(IN_UK, &london, "EUR"));
        assert!(!needs_pound_rate(IN_UK, &london, "gbp"));
        assert!(!needs_pound_rate(REGISTERED, &london, "EUR"));
        assert!(!needs_pound_rate(IN_UK, &to("GB", "BT1 1AA"), "EUR"));
        assert!(!needs_pound_rate(IN_UK, &to("US", "10001"), "EUR"));
    }

    /// Northern Ireland follows the EU's rules for goods: a sale there is
    /// an EU distance sale, at the United Kingdom's rates past the
    /// threshold, whatever the seller is in the United Kingdom.
    #[test]
    fn northern_ireland_is_an_eu_distance_sale() {
        let belfast = to("GB", "bt1 1aa");
        let lines = [("standard", 12_000), ("books", 1_000)];
        assert!(is_distance_sale(REGISTERED, &belfast));
        assert!(!is_distance_sale(REGISTERED, &to("GB", "SW1A 1AA")));
        for profile in [REGISTERED, IN_UK] {
            let first = decide(profile, &belfast, &lines, "EUR", None, below());
            assert_eq!(first.regime, TaxRegime::DistanceOrigin);
            assert_eq!(first.tax_country, "FR");
            assert_eq!(first.rates, vec![Some(2000), Some(550)]);
            // 100.00 € and 9.48 €.
            assert_eq!(first.distance.sales_cents, 10_948);
            assert_eq!(first.uk_consignment_pence, None);
        }
        let oss = TaxProfile {
            vat_registered: true,
            oss_registered: true,
            uk_vat_registered: false,
            ioss_registered: false,
        };
        let there = decide(oss, &belfast, &lines, "EUR", None, below());
        assert_eq!(there.regime, TaxRegime::Oss);
        assert_eq!(there.tax_country, NORTHERN_IRELAND);
        assert_eq!(there.rates, vec![Some(2000), Some(0)]);
        assert_eq!(
            rate_under(TaxRegime::Oss, NORTHERN_IRELAND, "books"),
            Some(0)
        );
        // A business there with a number VIES confirms (XI…) accounts for
        // the VAT itself.
        let business = Destination {
            vat_number: Some("XI123456789".into()),
            ..belfast.clone()
        };
        assert_eq!(
            decide(REGISTERED, &business, &lines, "EUR", None, below()).regime,
            TaxRegime::ReverseCharge
        );
        // Told of the country alone, the United Kingdom is outside the EU.
        assert!(is_export("GB"));
        assert!(is_export("IM"));
    }

    #[test]
    fn a_sale_to_great_britain_is_expected_to_carry_uk_vat() {
        let london = to("GB", "SW1A 1AA");
        let lines = [("standard", 6_000), ("books", 2_000)];
        // 10.00 £ on the lamp, none on the book.
        assert_eq!(
            expected_of(IN_UK, &london, &lines, &[], "GBP", 8_000),
            1_000
        );
        assert_eq!(
            expected_of(REGISTERED, &london, &lines, &[], "GBP", 8_000),
            0
        );
        // Above the limit: none, it is asked at the border.
        assert_eq!(
            expected_of(IN_UK, &london, &[("standard", 30_000)], &[], "GBP", 30_000),
            0
        );
        // In euros, before any rate is read: taken to be under the limit.
        assert_eq!(
            expected_of(IN_UK, &london, &lines, &[], "EUR", 8_000),
            1_000
        );
        assert_eq!(uk_rate_bps(IN_UK, "gb", "standard"), Some(2_000));
        assert_eq!(uk_rate_bps(IN_UK, "GB", "books"), Some(0));
        assert_eq!(uk_rate_bps(IN_UK, "FR", "standard"), None);
        assert_eq!(uk_rate_bps(REGISTERED, "GB", "standard"), None);
    }

    #[test]
    fn a_regime_reads_back_from_its_text() {
        for regime in [
            TaxRegime::Domestic,
            TaxRegime::Franchise,
            TaxRegime::DistanceOrigin,
            TaxRegime::Oss,
            TaxRegime::ReverseCharge,
            TaxRegime::Export,
            TaxRegime::UkVat,
            TaxRegime::Ioss,
            TaxRegime::Import,
        ] {
            assert_eq!(TaxRegime::parse(regime.as_str()), Some(regime));
        }
        assert_eq!(TaxRegime::parse("moss"), None);
        assert_eq!(rate_under(TaxRegime::UkVat, "GB", "standard"), Some(2000));
        assert_eq!(rate_under(TaxRegime::UkVat, "GB", "press"), Some(0));
    }
}
