//! The path for opening a country beside the one the shop started in:
//! what to get right between "the shop sells well at home" and "the shop
//! is advertised there", in its order, each step done, to do, or not
//! checked.
//!
//! Like the shop's own path, a step reads what timada already holds: the
//! study linked to the shop for that country, the languages its storefront
//! is read in and what its catalog says in them, its shipping methods, its
//! company, its connections to Google and where Merchant Center has its
//! products in that country, the country's campaign. Where
//! timada cannot know (which payment methods the shopper is offered, what
//! the country asks of a seller from abroad, what a legal page says), the
//! step asks a member to say so, and keeps who did on the country's own
//! stream (`timada-launch`'s `country_launch_id`): what holds in one
//! country says nothing of the next.
//!
//! The steps marked "before ads" must hold before the country's Shopping
//! campaign is prepared ([`blocking`](super::blocking), read by
//! [`crate::campaigns::ready`]).

use timada_core::languages::language_name;
use timada_core::{CURRENCIES, currency_of_country, format_money};
use timada_google::{ACCESS_MERCHANT_CENTER, CAMPAIGN_SHOPPING};

use crate::merchant_standing::standing as merchant_standing;
use timada_invoicing::tax::is_export;
use timada_launch::{
    LaunchState, STEP_COUNTRY_FEED, STEP_COUNTRY_LEGAL, STEP_COUNTRY_NAME, STEP_COUNTRY_PAYMENTS,
    STEP_COUNTRY_VAT,
};
use timada_proposals::{KIND_ADS_CAMPAIGN, waiting_about};
use timada_tenancy::TenantState;

use super::{Fix, State, Step, checked, confirmed, listed};
use crate::campaigns::{held, home_country, spoken_in};
use crate::cluster::Executor;
use crate::db::Db;
use crate::feed::Market;
use crate::sales_report::countries::country_name;

/// The step of a country's path that reads its last market check
/// (`crate::market_check`): the page offers to run it there.
pub const STEP_MARKET_CHECK: &str = timada_launch::STEP_COUNTRY_MARKET;

/// The methods the checkout offers that hold a payment, each once it is
/// turned on in the shop's Stripe account: the money is taken once the order
/// is confirmed.
const OFFERED: [&str; 8] = [
    "cards",
    "Apple Pay",
    "Google Pay",
    "Link",
    "PayPal",
    "Klarna",
    "Scalapay",
    "MobilePay",
];

/// The methods the checkout offers that cannot hold a payment, each once it
/// is turned on in the shop's Stripe account: the money is taken when the
/// shopper pays, and refunded should the order not be filled (#971). With
/// each, what Stripe asks beside turning it on.
const TAKEN_AT_ONCE: [(&str, Option<&str>); 5] = [
    ("iDEAL", None),
    ("Bancontact", None),
    (
        "TWINT",
        Some("prices in Swiss francs and Stripe's approval"),
    ),
    ("Bizum", Some("Stripe's approval")),
    (
        "Swish",
        Some("prices in Swedish kronor and Stripe's preview access"),
    ),
];

/// What the step says of the methods among `expected` that take the money
/// at once; nothing when none does.
fn taken_at_once(expected: &[&str]) -> String {
    let said: Vec<String> = TAKEN_AT_ONCE
        .iter()
        .filter(|(method, _)| expected.contains(method))
        .map(|(method, asks)| match asks {
            Some(asks) => format!("{method} (which needs {asks})"),
            None => (*method).to_owned(),
        })
        .collect();
    if said.is_empty() {
        return String::new();
    }
    format!(
        " {} cannot hold a payment: the money is taken when the shopper pays, and refunded if the order cannot be filled.",
        said.join(", ")
    )
}

pub use crate::payments::offer::expected_payments;
use crate::payments::offer::{self, Standing};

/// A language's name for a sentence, its code when it has none.
fn named(language: &str) -> &str {
    language_name(language).unwrap_or(language)
}

/// The language the shop shows `country` in, among the ones its storefront
/// has an address in for a visitor there (`main`, then `others`:
/// `ShopLanguages::spoken_for`): the first of the country's own it has. `None` when the country reads languages the shop has none of; the
/// main one for a country nothing is known of.
pub fn shown_in(country: &str, main: &str, others: &[String]) -> Option<String> {
    let spoken = spoken_in(country);
    if spoken.is_empty() {
        return Some(main.to_owned());
    }
    spoken
        .iter()
        .find(|language| **language == main || others.iter().any(|other| other == *language))
        .map(|language| (*language).to_owned())
}

/// The step that reads the shop's name and the address of its storefront as
/// a shopper in `country` does (`crate::naming`). Advice: it never holds a
/// campaign back, and a member who read what was found may say they stay
/// as they are. That word is the country's; it says nothing while nothing
/// is found.
fn name_step(
    launch: Option<&LaunchState>,
    shop: &str,
    address: Option<&str>,
    country: &str,
    main_language: &str,
) -> Step {
    let name = country_name(country);
    let found = crate::naming::abroad(shop, address, country, main_language);
    let host = address.map(crate::naming::host_of).unwrap_or_default();
    let word = launch
        .and_then(|launch| launch.confirmed(STEP_COUNTRY_NAME))
        .map(|(by, at)| (by.to_owned(), at))
        .filter(|_| !found.is_empty());
    Step {
        key: STEP_COUNTRY_NAME,
        group: "Name",
        label: "The shop's name and its address read well there",
        state: if found.is_empty() || word.is_some() {
            State::Done
        } else {
            State::ToDo
        },
        detail: if found.is_empty() {
            format!(
                "Nothing in « {shop} »{} ties the shop to another country or language: no small word of a language {name} does not read, no country named, no ending of another country. timada reads lists of words, not what a name means there.",
                if host.is_empty() {
                    String::new()
                } else {
                    format!(" or in {host}")
                }
            )
        } else if word.is_some() {
            format!("{} A member said they stay as they are.", found.join(" "))
        } else {
            format!(
                "{} Rename the shop or move its storefront before {name} knows it under this name, or say they stay as they are.",
                found.join(" ")
            )
        },
        fix: Some(("The shop's settings", Fix::Section("home"))),
        before_ads: false,
        confirms: !found.is_empty(),
        confirmed: word,
    }
}

/// What a country's path is read for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountryPath {
    /// Two letters, upper case.
    pub country: String,
    /// The language the shop shows it in, once its storefront is read in
    /// one of the country's.
    pub language: Option<String>,
    pub steps: Vec<Step>,
}

/// The countries the shop has a path for, beside the one it started in:
/// the ones its shipping methods name and the ones it has a study for, in
/// the order of their letters.
pub async fn countries(store: &Executor, db: &Db, tenant_id: &str) -> anyhow::Result<Vec<String>> {
    let studied = timada_research::shop_studies(db, tenant_id)
        .await?
        .into_iter()
        .map(|study| study.country)
        .collect();
    shipped_or(store, tenant_id, studied).await
}

/// The countries the shop sells in beside the one it started in: the ones
/// its shipping methods name, in the order of their letters.
pub async fn delivered_to(store: &Executor, tenant_id: &str) -> anyhow::Result<Vec<String>> {
    shipped_or(store, tenant_id, Vec::new()).await
}

/// The countries the shop's shipping methods name and the `others`, each
/// once, but the one the shop started in.
async fn shipped_or(
    store: &Executor,
    tenant_id: &str,
    others: Vec<String>,
) -> anyhow::Result<Vec<String>> {
    let home = home_country(store, tenant_id).await?;
    let mut countries: Vec<String> = timada_orders::Command::new(store.clone(), tenant_id)
        .shipping_methods()
        .await?
        .into_iter()
        .flat_map(|method| method.countries)
        .chain(others)
        .filter(|country| *country != home)
        .filter(|country| timada_launch::normalize_country(country).as_deref() == Some(country))
        .collect();
    countries.sort();
    countries.dedup();
    Ok(countries)
}

/// The steps of the path for opening `country` (two letters, upper case),
/// in their order, as they stand.
///
/// `rates` turn what a country pays in into what the shop pays for its
/// goods, for the step that reads what a sale there leaves.
pub async fn country_path(
    store: &Executor,
    (db, rates): (&Db, &dyn crate::ecb::EuroRates),
    tenant: &TenantState,
    country: &str,
) -> anyhow::Result<CountryPath> {
    let tenant_id = tenant.id.as_str();
    let name = country_name(country);
    let launch = timada_launch::Command::new(store.clone(), tenant_id)
        .load_country_launch(country)
        .await?;
    let launch = launch.as_ref();
    let mut steps = Vec::new();

    let languages = timada_pages::Command::new(store.clone(), tenant_id)
        .languages()
        .await?;
    let language = languages
        .as_ref()
        .and_then(|languages| shown_in(country, &languages.main, &languages.spoken_for(country)));
    let main = languages
        .as_ref()
        .is_some_and(|languages| Some(&languages.main) == language.as_ref());
    // What the country reads, for a sentence: « German », « Dutch, French
    // or German ».
    let reads = spoken_in(country)
        .iter()
        .map(|language| named(language))
        .collect::<Vec<_>>()
        .join(", ");

    // Niche.
    let studies: Vec<_> = timada_research::shop_studies(db, tenant_id)
        .await?
        .into_iter()
        .filter(|study| study.country == country)
        .collect();
    // The one in the language the country is shown in, when there are two.
    let study = studies
        .iter()
        .find(|study| Some(&study.language) == language.as_ref())
        .or(studies.first());
    let study_fix = match study {
        Some(study) => ("Open the study", Fix::Study(Some(study.id.clone()))),
        // None there yet: the study the shop started with is the one to
        // make again for the country, on its own form.
        None => match timada_research::study_of_shop(db, tenant_id).await? {
            Some(first) => (
                "Make the shop's study again for this country",
                Fix::StudyAgain {
                    study_id: first.id,
                    owner_id: first.owner_id,
                },
            ),
            None => ("Open the studies", Fix::Study(None)),
        },
    };
    steps.push(
        checked(
            "study",
            "Niche",
            "A niche study of the country says go",
            match study {
                None => Some(format!(
                    "No study of {name} is linked to the shop: make the shop's study again for {name}, and link it."
                )),
                Some(study) if study.verdict == "go" => None,
                Some(study) if study.verdict == "no_go" => {
                    Some(format!("The study « {} » says no-go.", study.name))
                }
                Some(study) => Some(format!(
                    "The study « {} » is not complete: it has no verdict yet.",
                    study.name
                )),
            },
            &format!("The study linked to the shop for {name} says go."),
        )
        .fix(study_fix.0, study_fix.1),
    );

    // Name.
    let address = timada_orders::Command::new(store.clone(), tenant_id)
        .storefront_address()
        .await?;
    steps.push(name_step(
        launch,
        &tenant.name,
        address.as_deref(),
        country,
        languages.as_ref().map_or("", |languages| &languages.main),
    ));

    // Language.
    steps.push(
        checked(
            "language",
            "Language",
            "The storefront speaks the country's language",
            match (&languages, &language) {
                (None, _) => Some(
                    "The shop has not said which languages its storefront is read in.".to_owned(),
                ),
                (Some(languages), None) => Some(format!(
                    "{name} reads {reads}; the storefront is read in {}.",
                    std::iter::once(&languages.main)
                        .chain(&languages.spoken())
                        .map(|language| named(language))
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                (Some(_), Some(_)) => None,
            },
            &match &language {
                Some(language) if reads.is_empty() => format!(
                    "timada does not know what {name} reads: it is shown the shop's main language, {}.",
                    named(language)
                ),
                Some(language) => format!("{name} is shown the storefront in {}.", named(language)),
                None => String::new(),
            },
        )
        .fix("Languages", Fix::Section("languages"))
        .before_ads(),
    );
    // What the catalog says in the language. Nothing to translate when the
    // country reads the shop's main one.
    let not_yet = || "The storefront is not read in a language of the country yet.".to_owned();
    let said_in_main = format!("{name} reads the shop's main language.");
    let (products, categories, pages) = match &language {
        Some(language) if !main => (
            Some(timada_catalog::products_untranslated(db, tenant_id, language).await?),
            Some(timada_catalog::categories_untranslated(db, tenant_id, language).await?),
            crate::language_pages::to_write(store, db, tenant_id, std::slice::from_ref(language))
                .await?
                .pop(),
        ),
        _ => (None, None, None),
    };
    let in_language = language.as_deref().map(named).unwrap_or_default();
    let translated = |missing: &Option<Vec<String>>, things: &str| match (&language, missing) {
        (None, _) => Some(not_yet()),
        (Some(_), Some(missing)) if !missing.is_empty() => Some(format!(
            "{things} that say nothing in {in_language} yet: {}.",
            listed(missing)
        )),
        _ => None,
    };
    steps.push(
        checked(
            "products_translated",
            "Language",
            "Every product is translated",
            translated(&products, "Published products"),
            &if main {
                said_in_main.clone()
            } else {
                format!("Every published product has its name and its address in {in_language}.")
            },
        )
        .fix("Products", Fix::Section("products"))
        .before_ads(),
    );
    steps.push(
        checked(
            "categories_translated",
            "Language",
            "Every category is translated",
            translated(&categories, "Categories"),
            &if main {
                said_in_main.clone()
            } else {
                format!(
                    "Every category shoppers see has its name and its address in {in_language}."
                )
            },
        )
        .fix("Categories", Fix::Section("categories"))
        .before_ads(),
    );
    let pages_to_write: Vec<String> = pages
        .iter()
        .flat_map(|pages| &pages.to_write)
        .map(|page| page.title.clone())
        .collect();
    let pages_missing = match &language {
        None => Some(not_yet()),
        Some(_) if !pages_to_write.is_empty() => Some(format!(
            "Still to write in {in_language}: {}.",
            listed(&pages_to_write)
        )),
        Some(_) => None,
    };
    steps.push(
        checked(
            "pages_translated",
            "Language",
            "Every page is written in the language",
            pages_missing.clone(),
            &if main {
                said_in_main.clone()
            } else {
                format!("Every published page is written in {in_language}.")
            },
        )
        .fix("Pages", Fix::Section("pages")),
    );

    // The mails follow the storefront's languages until the shop picks
    // their own (the Mail page): from then on a shopper who reads one the
    // shop does not mail in gets the default language's.
    let mails_missing = match &language {
        None => Some(not_yet()),
        Some(language) if tenant.mail_languages.is_some() && !tenant.mails_in(language) => {
            Some(format!(
                "The shop does not mail in {in_language}: a shopper of {name} gets their sign-in code, their order's confirmation and their parcels' news in {}. Tick {in_language} among the mails' languages.",
                named(tenant.mail_default_language())
            ))
        }
        Some(_) => None,
    };
    steps.push(
        checked(
            "mails_language",
            "Language",
            "The shop mails its shoppers in the language",
            mails_missing,
            &format!("The shop's mails go out in {in_language}."),
        )
        .fix("Mail", Fix::Section("mail")),
    );

    // Delivery.
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let methods = orders.shipping_methods().await?;
    let naming: Vec<_> = methods
        .iter()
        .filter(|method| method.countries.iter().any(|named| named == country))
        .collect();
    steps.push(
        checked(
            "shipping",
            "Delivery",
            "A shipping method names the country",
            if !naming.is_empty() {
                None
            } else if methods.iter().any(|method| method.countries.is_empty()) {
                Some(format!(
                    "A method ships everywhere, but none names {name}: a feed gives a delivery price a country, and a campaign shows where a method says the shop delivers."
                ))
            } else {
                Some(format!("No shipping method names {name}."))
            },
            &naming
                .iter()
                .map(|method| {
                    let price = format_money(method.price_cents, &method.currency);
                    match method.free_above_cents {
                        Some(above) => format!(
                            "« {} »: {price}, free from {}.",
                            method.name,
                            format_money(above, &method.currency)
                        ),
                        None => format!("« {} »: {price}.", method.name),
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        )
        .fix("Shipping", Fix::Section("shipping"))
        .before_ads(),
    );
    let pays_in = currency_of_country(country);
    let priced: Vec<(String,)> = db
        .fetch_all(
            "SELECT DISTINCT currency FROM catalog_products
             INDEXED BY catalog_products_status_changed
             WHERE tenant_id = ?1 AND status = 'published' AND currency IS NOT NULL",
            (tenant_id,),
        )
        .await?;
    let mut others: Vec<String> = Vec::new();
    if let Some(pays_in) = pays_in {
        for method in &naming {
            if method.currency != pays_in {
                others.push(format!(
                    "« {} » is priced in {}",
                    method.name, method.currency
                ));
            }
        }
        // A country the shop prices apart pays what its market says,
        // whatever the shop's own prices are in.
        let market = timada_catalog::markets_of_tenant(db, tenant_id)
            .await?
            .into_iter()
            .find(|market| market.country == country);
        match &market {
            Some(market) if market.currency != pays_in => {
                others.push(format!("its market is priced in {}", market.currency));
            }
            Some(_) => {}
            None => {
                for (currency,) in &priced {
                    if currency != pays_in {
                        others.push(format!("products are priced in {currency}"));
                    }
                }
            }
        }
    }
    steps.push(
        checked(
            "currency",
            "Delivery",
            "Prices and delivery are in the country's currency",
            match pays_in {
                Some(pays_in) if !others.is_empty() => Some(format!(
                    "{name} pays in {pays_in}{}: {}.",
                    if CURRENCIES.contains(&pays_in) {
                        ""
                    } else {
                        ", which timada does not price in"
                    },
                    others.join(", ")
                )),
                _ => None,
            },
            &match pays_in {
                Some(pays_in) => format!(
                    "{name} pays in {pays_in}, as the shop's prices and its delivery there are."
                ),
                None => format!("timada does not know what {name} pays in."),
            },
        )
        .fix("Shipping", Fix::Section("shipping")),
    );
    // What a sale there leaves (#1114): at the price the country pays,
    // with the VAT, the costs and the supplier's price of a sale there.
    // The shop's own path reads its usual sale, and says nothing of a
    // product sold at a loss in this country alone.
    // Kept off the stack of whoever reads a path: a tool's whole call
    // holds this future.
    let there = Box::pin(crate::margins::on_sale_in(
        store, db, tenant, country, rates,
    ))
    .await?;
    steps.push(
        checked(
            "margins",
            "Delivery",
            "Every product leaves something when it is sold there",
            if there.no_rate {
                Some(format!(
                    "No rate could be read between what {name} pays in and what the shop pays for its goods: what a sale there leaves cannot be told for now."
                ))
            } else if there.on_sale == 0 {
                Some(format!("No product is on sale in {name}."))
            } else if !there.unknown.is_empty() {
                Some(format!(
                    "The cost is not known of: {}. Without it there is no break-even.",
                    listed(&there.unknown)
                ))
            } else if !there.losing.is_empty() {
                Some(format!(
                    "Sold at a loss in {name}: {}.",
                    listed(&there.losing)
                ))
            } else {
                None
            },
            &format!(
                "Every product on sale in {name} leaves something once its costs there are paid."
            ),
        )
        .fix("Costs", Fix::Section("costs"))
        .before_ads(),
    );

    // Payments.
    let takes = orders
        .load_payment_method()
        .await?
        .is_some_and(|method| method.setup.is_some());
    let expected = expected_payments(country);
    let cannot: Vec<&str> = expected
        .iter()
        .copied()
        .filter(|method| {
            !OFFERED.contains(method) && !TAKEN_AT_ONCE.iter().any(|(taken, _)| taken == method)
        })
        .collect();
    let offered = OFFERED.join(", ");
    let at_once = taken_at_once(expected);
    let not_taking = (!takes).then(|| "The shop takes no payments yet.".to_owned());
    // What the shop's Stripe account had turned on when it was last read
    // (#1113), while that reading stands: the step then says which of the
    // expected methods is missing, and holds by itself when none is.
    let read = orders
        .load_payment_offer()
        .await?
        .filter(|offer| offer::stands(offer, crate::auth::now()));
    let payments = match &read {
        Some(offer) if takes && !expected.is_empty() => {
            let stands = offer::expected_in(country, offer);
            let off = offer::standing_as(&stands, Standing::Off);
            let day = timada_core::civil::format_date(offer.read_at);
            let expect = expected.join(", ");
            if off.is_empty() && cannot.is_empty() {
                checked(
                    STEP_COUNTRY_PAYMENTS,
                    "Payments",
                    "Shoppers there are offered the payment methods they expect",
                    None,
                    &format!(
                        "Shoppers in {name} expect {expect}. The shop's Stripe account has them turned on, as read on {day}.{at_once} A method is offered where its country, its currency and the amount fit: open the checkout with an address in {name} to see it."
                    ),
                )
            } else {
                let turned_off = match off.as_slice() {
                    [] => String::new(),
                    [one] => format!(
                        " {one} is not turned on in the shop's Stripe account, as read on {day}: turn it on at Stripe, then read the account again under Payments."
                    ),
                    several => format!(
                        " {} are not turned on in the shop's Stripe account, as read on {day}: turn them on at Stripe, then read the account again under Payments.",
                        several.join(", ")
                    ),
                };
                let not_offered = if cannot.is_empty() {
                    String::new()
                } else if off.is_empty() {
                    format!(
                        " The shop's Stripe account has the others turned on, as read on {day}, but the checkout does not offer {}.",
                        cannot.join(", ")
                    )
                } else {
                    format!(" The checkout does not offer {}.", cannot.join(", "))
                };
                confirmed(
                    launch,
                    STEP_COUNTRY_PAYMENTS,
                    "Payments",
                    "Shoppers there are offered the payment methods they expect",
                    None,
                    &format!(
                        "Shoppers in {name} expect {expect}.{turned_off}{not_offered}{at_once} Say it holds only if {name} is worth advertising in without."
                    ),
                )
            }
        }
        _ => {
            // Nothing read of the account, or too long ago to go by.
            let unread = if takes && !expected.is_empty() {
                " The shop's Stripe account was not read lately: read it under Payments, and this step says which of them is turned on."
            } else {
                ""
            };
            confirmed(
                launch,
                STEP_COUNTRY_PAYMENTS,
                "Payments",
                "Shoppers there are offered the payment methods they expect",
                not_taking,
                &match (expected.is_empty(), cannot.is_empty()) {
                    (true, _) => format!(
                        "The checkout offers the methods turned on in the shop's Stripe account: {offered} hold the payment until the order is confirmed, the others take it when the shopper pays. Open the checkout with an address in {name} and see what a shopper there is offered."
                    ),
                    (false, true) => format!(
                        "Shoppers in {name} expect {}. The checkout offers them, each once it is turned on in the shop's Stripe account.{at_once} Open the checkout with an address in {name} and see that they are offered.{unread}",
                        expected.join(", ")
                    ),
                    (false, false) => format!(
                        "Shoppers in {name} expect {}. The checkout offers the methods turned on in the shop's Stripe account, but not {}.{at_once} Say it holds only if {name} is worth advertising in without.{unread}",
                        expected.join(", "),
                        cannot.join(", ")
                    ),
                },
            )
        }
    };
    steps.push(
        payments
            .fix("Payments", Fix::Section("payments"))
            .before_ads(),
    );

    // VAT.
    let sells_as = timada_tenancy::Command(store.clone())
        .load_company_of(tenant)
        .await?;
    let uk_vat_number = sells_as
        .as_ref()
        .and_then(|company| company.uk_vat_number.clone())
        .filter(|_| country == "GB");
    // With an Import One-Stop Shop number, the goods the shop sends into
    // the EU from outside it are taxed apart from its other goods, whatever
    // the company's standing with the One-Stop Shop (#1093): what the
    // number covers is said first, then what the other goods follow.
    let imports = sells_as
        .as_ref()
        .and_then(|company| company.ioss_number.clone())
        .filter(|_| !is_export(country))
        .map(|number| {
            format!(
                "The company is registered with the Import One-Stop Shop ({number}): goods sent to {name} from outside the EU (a supplier's item not shipped from a warehouse in the EU, the shop's own goods marked as sent from outside it) carry {name}'s VAT in a parcel of them worth 150 € or less, declared each month from the company's IOSS return. A dearer parcel carries none: its VAT and duty are asked of the shopper when it is imported."
            )
        });
    let company = sells_as.and_then(|company| company.identity);
    let no_company = || "The shop has no company with its legal identity.".to_owned();
    let vat_label = "The VAT of a sale there is settled";
    steps.push(
        match &company {
            // Registered for the United Kingdom's VAT: timada charges it on
            // the parcels it is the seller's to charge on.
            Some(_) if uk_vat_number.is_some() => checked(
                STEP_COUNTRY_VAT,
                "VAT",
                vat_label,
                None,
                &format!(
                    "The company is registered for the United Kingdom's VAT ({}): a parcel to Great Britain worth 135 £ or less carries it, declared to HMRC from the company's United Kingdom VAT return. A dearer parcel carries none: its VAT and duty are asked of the shopper at the border.",
                    uk_vat_number.as_deref().unwrap_or_default()
                ),
            ),
            // Inside the EU VAT area, registered with the One-Stop Shop:
            // timada charges the country's VAT from the first sale.
            Some(company) if !is_export(country) && company.oss_registered => checked(
                STEP_COUNTRY_VAT,
                "VAT",
                vat_label,
                None,
                &match &imports {
                    Some(imports) => format!(
                        "{imports} The other goods follow the One-Stop Shop, which the company is registered with too: they carry {name}'s VAT, declared there through it."
                    ),
                    None => format!(
                        "The company is registered with the One-Stop Shop: a sale to {name} carries {name}'s VAT, declared there through it."
                    ),
                },
            ),
            _ => confirmed(
                launch,
                STEP_COUNTRY_VAT,
                "VAT",
                vat_label,
                company.is_none().then(no_company),
                &if is_export(country) {
                    format!(
                        "{name} is outside the EU VAT area: timada charges no VAT on a sale there. What {name} asks of a seller from abroad (a registration, its own VAT or sales tax, what is paid at the border) is yours to settle{}.",
                        if country == "GB" {
                            ": the United Kingdom asks a seller from abroad to register for its VAT from the first parcel worth 135 £ or less. Once registered, enter the number on the company's page: timada then charges that VAT and this step holds by itself"
                        } else {
                            ""
                        }
                    )
                } else if let Some(imports) = &imports {
                    // The scheme settles its own goods; the others still
                    // hang on the threshold, which timada cannot watch for
                    // the merchant.
                    if company.as_ref().is_some_and(|company| company.vat_number.is_none()) {
                        format!(
                            "{imports} The other goods are not under that scheme, and the company has no VAT number: they carry no VAT on a sale to {name} while the year's sales of them to other EU countries stay under 10,000 € excluding VAT. Past it, {name}'s VAT is due on them: a VAT number and the One-Stop Shop are needed then. Say it holds once you know where the year stands, or if the shop sends {name} nothing from inside the EU."
                        )
                    } else {
                        format!(
                            "{imports} The other goods are not under that scheme, and the company is not registered with the One-Stop Shop: they carry the VAT of the company's own country while the year's sales of them to other EU countries stay under 10,000 € excluding VAT, and {name}'s past it, which is declared through the One-Stop Shop. Register, and say so on the company's page, or say here that you watch the threshold, or that the shop sends {name} nothing from inside the EU."
                        )
                    }
                } else if company.as_ref().is_some_and(|company| company.vat_number.is_none()) {
                    format!(
                        "The company has no VAT number: no VAT is charged on a sale to {name} while the year's sales to other EU countries stay under 10,000 € excluding VAT. Past it, {name}'s VAT is due: a VAT number and the One-Stop Shop are needed then. Say it holds once you know where the year stands."
                    )
                } else {
                    format!(
                        "The company is not registered with the One-Stop Shop: a sale to {name} carries the VAT of the company's own country while the year's sales to other EU countries stay under 10,000 € excluding VAT, and {name}'s past it, which is declared through the One-Stop Shop. Register, and say so on the company's page, or say here that you watch the threshold."
                    )
                },
            ),
        }
        .fix("Invoicing", Fix::Section("invoicing"))
        .before_ads(),
    );

    // Legal.
    let written = timada_pages::pages_of_tenant(db, tenant_id)
        .await?
        .iter()
        .filter(|page| page.published)
        .count();
    let returns = orders.return_policy().await?;
    steps.push(
        confirmed(
            launch,
            STEP_COUNTRY_LEGAL,
            "Legal",
            "The legal pages and the return terms read in the language",
            if written == 0 {
                Some("No page of the shop is published.".to_owned())
            } else if returns.is_none() {
                Some("The shop does not say how returns go.".to_owned())
            } else {
                pages_missing
            },
            &format!(
                "Read the legal notice, the terms of sale, the privacy policy and the return terms as a shopper in {name} does{}: they have to say what is true of a sale there (what delivery costs and how long it takes, who pays for a return, which law applies).",
                if in_language.is_empty() {
                    String::new()
                } else {
                    format!(", in {in_language}")
                }
            ),
        )
        .fix("Pages", Fix::Section("pages"))
        .before_ads(),
    );

    // Feed.
    let connection = timada_google::Command(store.clone())
        .load_connection(tenant_id)
        .await?;
    let merchant = connection
        .as_ref()
        .filter(|connection| connection.reads(ACCESS_MERCHANT_CENTER))
        .and_then(|connection| connection.merchant.clone());
    let standing = match &merchant {
        Some(merchant) => {
            merchant_standing(db, tenant_id, &merchant.account_id, Some(country)).await?
        }
        None => None,
    };
    let market = language.as_ref().map(|language| Market {
        country: country.to_owned(),
        language: language.clone(),
    });
    // Which feed to add, for a country Merchant Center is sent nothing or
    // not everything of.
    let to_add = format!(
        "Add the feed « {} » (on the Shopping feed's page) for {name}{} in Merchant Center.",
        market.as_ref().map(Market::code).unwrap_or_default(),
        if in_language.is_empty() {
            String::new()
        } else {
            format!(" in {in_language}")
        }
    );
    steps.push(
        checked(
            STEP_COUNTRY_FEED,
            "Feed",
            "Merchant Center holds the country's feed and accepts it",
            match (&market, &merchant, &standing) {
                (None, ..) => Some(not_yet()),
                _ if naming.is_empty() => Some(format!(
                    "No feed is written for {name} until a shipping method names it."
                )),
                (_, None, _) => Some("Merchant Center is not connected.".to_owned()),
                (_, _, None) => Some("Merchant Center was not read yet.".to_owned()),
                (_, _, Some(standing)) if standing.ads.absent == standing.products() => Some(
                    format!("Merchant Center lists no product for {name}. {to_add}"),
                ),
                (_, _, Some(standing)) if !standing.all_accepted_for_ads() => Some(format!(
                    "For {name}: {} refused, {} still looked at, {} not sent there{}",
                    standing.ads.refused,
                    standing.ads.pending,
                    standing.ads.absent,
                    if standing.ads.absent > 0 {
                        format!(". {to_add}")
                    } else {
                        ".".to_owned()
                    }
                )),
                _ => None,
            },
            &format!("Every product is accepted for Shopping ads in {name}."),
        )
        .fix("Shopping feed", Fix::Section("feed"))
        .before_ads(),
    );

    // Market: what the check found, the last time it was asked for. A
    // member may pass over a check that failed: their word stands until
    // the market is checked again (the launch's own state drops it then).
    let market = launch.and_then(|launch| launch.market.as_ref());
    let asked = launch.is_some_and(|launch| launch.market_asked.is_some());
    let failed = !asked && market.is_some_and(|market| !market.passed());
    let passed_over = launch
        .and_then(|launch| launch.confirmed(STEP_MARKET_CHECK))
        .map(|(by, at)| (by.to_owned(), at))
        .filter(|_| failed);
    let found = |all: bool| {
        market.map_or_else(String::new, |market| {
            format!(
                "Checked on {}{}. {}",
                timada_core::civil::format_date(market.checked_at),
                if market.after_release() {
                    ", after a new storefront was deployed"
                } else {
                    ""
                },
                market
                    .lines
                    .iter()
                    .filter(|(_, holds, _)| all || !holds)
                    .map(|(_, _, found)| found.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        })
    };
    let mut step = checked(
        STEP_MARKET_CHECK,
        "Market",
        "The market answers as a shopper there finds it",
        match market {
            _ if asked => {
                Some("Being checked: the page says what was found in a moment.".to_owned())
            }
            None => Some(
                "Not checked yet. The check reads the country's feed, its currency, its delivery and its payments, and asks the storefront for every product and category at its address there."
                    .to_owned(),
            ),
            Some(_) if passed_over.is_some() => None,
            Some(_) if failed => Some(format!(
                "{} Put it right and check again, or say the campaign goes on as it is.",
                found(false)
            )),
            Some(_) => None,
        },
        &if passed_over.is_some() {
            format!(
                "{} A member said the campaign goes on as it is, until the market is checked again.",
                found(false)
            )
        } else {
            found(true)
        },
    )
    .before_ads();
    step.confirms = failed;
    step.confirmed = passed_over;
    steps.push(step);

    // Ads.
    let campaign = held(store, tenant_id, CAMPAIGN_SHOPPING, country).await?;
    let waits = match campaign {
        Some(_) => false,
        None => {
            let subject = timada_google::campaign_subject(CAMPAIGN_SHOPPING, country);
            waiting_about(db, tenant_id, KIND_ADS_CAMPAIGN, &subject)
                .await?
                .is_some()
        }
    };
    steps.push(
        checked(
            "campaign_prepared",
            "Ads",
            "The country's campaign is prepared",
            (campaign.is_none() && !waits)
                .then(|| format!("{name} has no Shopping campaign of its own yet.")),
            if campaign.is_some() {
                "The country's campaign was created at Google Ads."
            } else {
                "The country's campaign is prepared and waits for an answer."
            },
        )
        .fix("Campaigns", Fix::CampaignsOf(country.to_owned())),
    );
    let live = campaign.as_ref().and_then(|campaign| campaign.live_at);
    steps.push(
        checked(
            "campaign_live",
            "Ads",
            "The country's campaign runs",
            live.is_none()
                .then(|| "The country's campaign does not run yet.".to_owned()),
            &live.map_or_else(String::new, |at| {
                format!("Live since {}.", timada_core::civil::format_date(at))
            }),
        )
        .fix("Campaigns", Fix::CampaignsOf(country.to_owned())),
    );
    Ok(CountryPath {
        country: country.to_owned(),
        language,
        steps,
    })
}

#[cfg(test)]
mod tests;
