//! What a shop says of itself, proposed: its name, its return terms, a way
//! to ship, and its pages (a new one, written as a draft, or a change to
//! one that exists). The steps of the launch path between a catalog and a
//! shop that sells.
//!
//! Each is read and applied through the command its own page uses, under
//! the name of the member who approved: the name by `tenant:manage`, the
//! return terms and a shipping method by `shipping:manage`, a page by
//! `pages:manage`. A page or a shipping method to create goes by an id
//! made of the proposal's, so an approval seen twice makes one. Nothing
//! written this way is published: a new page is a draft.
//!
//! How the shop prices what it imports is one more, by `aliexpress:manage`:
//! the rule by cost band, written a line a band ([`pricing_text`]) so a
//! person reads and corrects it in the form that answers it.
//!
//! Two choices of the storefront are here too, each by `pages:manage` as
//! on its page: what the shop tells the crawlers that train AI models
//! ([`KIND_CRAWLERS`]), and one more language the storefront is read in,
//! or one worded for a country ([`KIND_LANGUAGE`]). A proposal opens a
//! language; taking one off stays a person's.

use std::collections::BTreeMap;

use timada_catalog::parse_amount;
use timada_core::format_amount;
use timada_orders::{MAX_RETURN_DAYS, NewShippingMethod, ReturnTerms};
use timada_pages::CreatePage;
use timada_proposals::aggregator::Change;
use timada_proposals::{
    FIELD_META_DESCRIPTION, FIELD_META_TITLE, FIELD_NAME, KIND_CRAWLERS, KIND_LANGUAGE,
    KIND_NEW_PAGE, KIND_NEW_SHIPPING_METHOD, KIND_PAGE, KIND_PRICING_RULE, KIND_RETURNS,
    KIND_SHOP_NAME, NO, ProposalState, SUBJECT_SHOP, YES, proposed_page_id,
    proposed_shipping_method_id,
};
use timada_tenancy::{
    PERMISSION_ALIEXPRESS_MANAGE, PERMISSION_PAGES_MANAGE, PERMISSION_PAGES_READ,
    PERMISSION_PROPOSALS_PREPARE, PERMISSION_SHIPPING_MANAGE, PERMISSION_TENANT_MANAGE, PriceBand,
    Pricing, PricingRule, Rounding,
};

use crate::campaigns::{Made, refused};
use crate::cluster::Executor;
use crate::proposals::Subject;

/// How many days a buyer has to send something back; empty for no terms
/// stated.
pub const RETURN_DAYS: &str = "return_days";
/// Who pays for the way back: [`PAID_BY_SHOP`] or [`PAID_BY_BUYER`].
pub const RETURN_PAID_BY: &str = "return_paid_by";
pub const PAID_BY_SHOP: &str = "shop";
pub const PAID_BY_BUYER: &str = "buyer";

/// What sending a parcel costs, as `4.90`.
pub const SHIPPING_PRICE: &str = "shipping_price";
pub const SHIPPING_CURRENCY: &str = "currency";
/// Two-letter countries, a comma apart; empty for every country.
pub const SHIPPING_COUNTRIES: &str = "countries";
/// The goods' worth from which it is free, as `50.00`; empty for never.
pub const SHIPPING_FREE_ABOVE: &str = "free_above";

pub const PAGE_TITLE: &str = "page_title";
/// Markdown.
pub const PAGE_BODY: &str = "page_body";
/// The page's address; empty derives it from the title.
pub const PAGE_SLUG: &str = "page_slug";

/// What the shop tells the crawlers that gather pages to train AI models:
/// [`CRAWLERS_WELCOME`] or [`CRAWLERS_KEPT_OUT`].
pub const CRAWLERS_TRAINING: &str = "training_crawlers";
pub const CRAWLERS_WELCOME: &str = "welcome";
pub const CRAWLERS_KEPT_OUT: &str = "kept out";

/// Whether the storefront is read in a language: `yes` or `no`.
pub const LANGUAGE_SHOWN: &str = "language_shown";

/// How the shop prices what it imports, a line a cost band, lowest first,
/// then the line for every cost past them:
///
/// ```text
/// up to 10.00: x3.00 +0.00 round 90
/// above: x1.30 +0.00 round 90
/// ```
///
/// Empty for a shop that prices by hand.
pub const PRICING_RULE: &str = "pricing_rule";

/// What a line of [`PRICING_RULE`] starts with for the costs past every
/// band.
const ABOVE: &str = "above";
/// What it starts with for a band, before the cost the band ends at.
const UP_TO: &str = "up to";

/// One rule as a line of [`PRICING_RULE`] says it, after its colon.
fn rule_text(rule: &PricingRule) -> String {
    format!(
        "x{}.{:02} +{} round {}",
        rule.multiplier_bps / 10_000,
        rule.multiplier_bps % 10_000 / 100,
        format_amount(rule.plus_cents),
        rule.rounding.as_str()
    )
}

/// `pricing` as [`PRICING_RULE`] keeps it; empty for none.
pub fn pricing_text(pricing: Option<&Pricing>) -> String {
    let Some(pricing) = pricing else {
        return String::new();
    };
    let mut lines: Vec<String> = pricing
        .bands
        .iter()
        .map(|band| {
            format!(
                "{UP_TO} {}: {}",
                format_amount(band.up_to_cents),
                rule_text(&band.rule)
            )
        })
        .collect();
    lines.push(format!("{ABOVE}: {}", rule_text(&pricing.above)));
    lines.join("\n")
}

/// The rule a line says after its colon: `x2.50`, then `+1.00` and
/// `round 99` where it has them, in any order.
fn rule_of_text(said: &str) -> Result<PricingRule, NotTaken> {
    let unread = || {
        NotTaken(format!(
            "« {} » is no rule: it reads as x2.50 +1.00 round 99 (cent, 90, 99 or whole)",
            said.trim()
        ))
    };
    let amount =
        |typed: &str| timada_aliexpress::parse_amount(&typed.replace(',', ".")).ok_or_else(unread);
    let (mut multiplier, mut plus, mut rounding) = (None, None, None);
    let mut words = said.split_whitespace();
    while let Some(word) = words.next() {
        let slot = if let Some(typed) = word.strip_prefix(['x', 'X', '×']) {
            multiplier.replace(amount(typed)?).is_some()
        } else if let Some(typed) = word.strip_prefix('+') {
            plus.replace(amount(typed)?).is_some()
        } else if word.eq_ignore_ascii_case("round") {
            let named = words.next().and_then(|named| {
                Rounding::parse(named.trim_start_matches('.').to_ascii_lowercase().as_str())
            });
            rounding.replace(named.ok_or_else(unread)?).is_some()
        } else {
            return Err(unread());
        };
        // Said twice: which one is meant is not ours to pick.
        if slot {
            return Err(unread());
        }
    }
    let rule = PricingRule {
        multiplier_bps: multiplier
            .and_then(|hundredths: u64| u32::try_from(hundredths.checked_mul(100)?).ok())
            .ok_or_else(unread)?,
        plus_cents: plus.unwrap_or_default(),
        rounding: rounding.unwrap_or_default(),
    };
    if !rule.is_valid() {
        return Err(NotTaken(format!(
            "« {} » is no rule a shop keeps: a multiplier is 1 to 100, never below the cost",
            said.trim()
        )));
    }
    Ok(rule)
}

/// The pricing a [`PRICING_RULE`] says, `None` for an empty one. Its lines
/// may come in any order.
pub fn pricing_of_text(value: &str) -> Result<Option<Pricing>, NotTaken> {
    let mut bands = Vec::new();
    let mut above = None;
    for line in value.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let unread = || {
            NotTaken(format!(
                "« {line} » is no line of a price rule: one reads « {UP_TO} 10.00: x3.00 +0.00 round 90 », the last « {ABOVE}: x1.30 »"
            ))
        };
        let (costs, rule) = line.split_once(':').ok_or_else(unread)?;
        let costs = costs.trim().to_ascii_lowercase();
        let rule = rule_of_text(rule)?;
        if costs == ABOVE {
            if above.replace(rule).is_some() {
                return Err(NotTaken(format!("only one line says « {ABOVE} »")));
            }
            continue;
        }
        let up_to_cents = costs
            .strip_prefix(UP_TO)
            .and_then(|typed| timada_aliexpress::parse_amount(&typed.trim().replace(',', ".")))
            .filter(|cents| *cents > 0)
            .ok_or_else(unread)?;
        bands.push(PriceBand { up_to_cents, rule });
    }
    let Some(above) = above else {
        return if bands.is_empty() {
            Ok(None)
        } else {
            Err(NotTaken(format!(
                "a line « {ABOVE}: … » prices the costs past the last band"
            )))
        };
    };
    bands.sort_by_key(|band| band.up_to_cents);
    let pricing = Pricing { bands, above };
    if !pricing.is_valid() {
        return Err(NotTaken(format!(
            "a price rule has at most {} bands, each ending at a cost of its own",
            timada_tenancy::MAX_PRICE_BANDS
        )));
    }
    Ok(Some(pricing))
}

/// Whether `kind` is one this module reads and applies.
pub fn is_kind(kind: &str) -> bool {
    matches!(
        kind,
        KIND_SHOP_NAME
            | KIND_RETURNS
            | KIND_NEW_SHIPPING_METHOD
            | KIND_NEW_PAGE
            | KIND_PAGE
            | KIND_PRICING_RULE
            | KIND_CRAWLERS
            | KIND_LANGUAGE
    )
}

/// What a change of `kind` needs: to see its subject, and to make it.
pub fn permissions(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        // Every member reads the shop's name.
        KIND_SHOP_NAME => (PERMISSION_PROPOSALS_PREPARE, PERMISSION_TENANT_MANAGE),
        KIND_RETURNS | KIND_NEW_SHIPPING_METHOD => {
            (PERMISSION_SHIPPING_MANAGE, PERMISSION_SHIPPING_MANAGE)
        }
        KIND_NEW_PAGE | KIND_PAGE | KIND_CRAWLERS | KIND_LANGUAGE => {
            (PERMISSION_PAGES_READ, PERMISSION_PAGES_MANAGE)
        }
        // What the page that shows and sets the rule asks.
        KIND_PRICING_RULE => (PERMISSION_ALIEXPRESS_MANAGE, PERMISSION_ALIEXPRESS_MANAGE),
        _ => return None,
    })
}

pub fn kind_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        KIND_SHOP_NAME => "Shop name",
        KIND_RETURNS => "Return terms",
        KIND_NEW_SHIPPING_METHOD => "New shipping method",
        KIND_NEW_PAGE => "New page",
        KIND_PAGE => "Page",
        KIND_PRICING_RULE => "Price rule",
        KIND_CRAWLERS => "AI crawlers",
        KIND_LANGUAGE => "Language",
        _ => return None,
    })
}

/// A field of these proposals, for a person.
pub fn field_label(field: &str) -> Option<&'static str> {
    Some(match field {
        RETURN_DAYS => "Days to send something back",
        RETURN_PAID_BY => "Who pays for the way back (shop or buyer)",
        SHIPPING_PRICE => "What sending a parcel costs",
        SHIPPING_CURRENCY => "Currency",
        SHIPPING_COUNTRIES => "Countries (two letters each; empty for all)",
        SHIPPING_FREE_ABOVE => "Free once the goods are worth",
        PAGE_TITLE => "Title",
        PAGE_BODY => "Text (Markdown)",
        PAGE_SLUG => "Address (empty: from the title)",
        CRAWLERS_TRAINING => "Crawlers that train AI models (welcome or kept out)",
        LANGUAGE_SHOWN => "The storefront is read in it (yes)",
        PRICING_RULE => {
            "Price of a cost, a line a cost band: « up to 10.00: x3.00 +0.00 round 90 », then « above: x1.30 » (round: cent, 90, 99 or whole; empty: priced by hand)"
        }
        _ => return None,
    })
}

/// Whether a field holds a long text, for the form that answers it.
pub fn is_long(field: &str) -> bool {
    matches!(field, PAGE_BODY | PRICING_RULE)
}

/// Why the shop would not take a value, in a sentence.
#[derive(Debug)]
pub struct NotTaken(pub String);

fn not_taken(err: impl std::fmt::Display) -> NotTaken {
    NotTaken(err.to_string())
}

/// `value` as a proposal of `kind` keeps it in `field`: as the command
/// that writes it would keep it.
pub fn normalized(kind: &str, field: &str, value: &str) -> Result<String, NotTaken> {
    let value = value.trim();
    let sum = |value: &str| match value {
        "" => Ok(String::new()),
        typed => parse_amount(typed)
            .map(format_amount)
            .map_err(|_| NotTaken(format!("« {typed} » is no amount"))),
    };
    match (kind, field) {
        (KIND_SHOP_NAME, FIELD_NAME) => timada_tenancy::normalize_name(value).map_err(not_taken),
        (KIND_NEW_SHIPPING_METHOD, FIELD_NAME) => Ok(value.to_owned()),
        (_, RETURN_DAYS) => match value {
            "" => Ok(String::new()),
            typed => typed
                .parse::<u32>()
                .ok()
                .filter(|days| (1..=MAX_RETURN_DAYS).contains(days))
                .map(|days| days.to_string())
                .ok_or_else(|| NotTaken(format!("the days are 1 to {MAX_RETURN_DAYS}"))),
        },
        (_, RETURN_PAID_BY) => [PAID_BY_SHOP, PAID_BY_BUYER, ""]
            .into_iter()
            .find(|word| word.eq_ignore_ascii_case(value))
            .map(str::to_owned)
            .ok_or_else(|| NotTaken("the way back is paid by the shop or by the buyer".to_owned())),
        (_, SHIPPING_PRICE) => match value {
            "" => Ok(format_amount(0)),
            typed => sum(typed),
        },
        (_, SHIPPING_FREE_ABOVE) => sum(value),
        (_, SHIPPING_CURRENCY) => timada_catalog::normalize_currency(value).map_err(not_taken),
        (_, SHIPPING_COUNTRIES) => {
            let mut countries: Vec<String> = value
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|country| !country.is_empty())
                .map(str::to_ascii_uppercase)
                .collect();
            if countries.iter().any(|country| {
                country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase())
            }) {
                return Err(NotTaken("a country is its two letters, as FR".to_owned()));
            }
            countries.sort();
            countries.dedup();
            Ok(countries.join(", "))
        }
        (_, PRICING_RULE) => Ok(pricing_text(pricing_of_text(value)?.as_ref())),
        (KIND_CRAWLERS, CRAWLERS_TRAINING) => [CRAWLERS_WELCOME, CRAWLERS_KEPT_OUT]
            .into_iter()
            .find(|word| word.eq_ignore_ascii_case(value))
            .map(str::to_owned)
            .ok_or_else(|| {
                NotTaken("the crawlers that train AI models are welcome or kept out".to_owned())
            }),
        (KIND_LANGUAGE, LANGUAGE_SHOWN) if value.eq_ignore_ascii_case(YES) => Ok(YES.to_owned()),
        (KIND_LANGUAGE, LANGUAGE_SHOWN) => Err(NotTaken(
            "a proposal opens a language (yes): taking one off stays a person's, under Languages"
                .to_owned(),
        )),
        (_, PAGE_TITLE) => timada_pages::normalize_title(value).map_err(not_taken),
        (_, PAGE_BODY) => timada_pages::normalize_body(value).map_err(not_taken),
        (_, PAGE_SLUG) => match value {
            "" => Ok(String::new()),
            typed => timada_pages::normalize_slug(typed).map_err(not_taken),
        },
        (_, FIELD_META_TITLE) => timada_pages::normalize_seo(value, "")
            .map(|(title, _)| title)
            .map_err(not_taken),
        (_, FIELD_META_DESCRIPTION) => timada_pages::normalize_seo("", value)
            .map(|(_, description)| description)
            .map_err(not_taken),
        _ => Ok(value.to_owned()),
    }
}

fn values<const N: usize>(pairs: [(&str, String); N]) -> BTreeMap<String, String> {
    pairs
        .into_iter()
        .map(|(field, value)| (field.to_owned(), value))
        .collect()
}

/// What a proposal of `kind` is about, as the shop holds it now. For a
/// page or a shipping method to create, the fields of the one
/// `proposal_id` made, once it did: empty before.
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
    proposal_id: Option<&str>,
) -> anyhow::Result<Option<Subject>> {
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let pages = timada_pages::Command::new(store.clone(), tenant_id);
    Ok(match kind {
        KIND_SHOP_NAME if subject_id == SUBJECT_SHOP => timada_tenancy::Command(store.clone())
            .load_tenant(tenant_id)
            .await?
            .map(|tenant| Subject {
                name: "The shop's name".to_owned(),
                values: values([(FIELD_NAME, tenant.name)]),
                currency: None,
            }),
        KIND_PRICING_RULE if subject_id == SUBJECT_SHOP => timada_tenancy::Command(store.clone())
            .load_tenant(tenant_id)
            .await?
            .map(|tenant| Subject {
                name: "How the shop prices what it imports".to_owned(),
                values: values([(
                    PRICING_RULE,
                    pricing_text(tenant.aliexpress_pricing.as_ref()),
                )]),
                currency: None,
            }),
        KIND_RETURNS if subject_id == SUBJECT_SHOP => {
            let terms = orders.return_policy().await?;
            Some(Subject {
                name: "The shop's return terms".to_owned(),
                values: values([
                    (
                        RETURN_DAYS,
                        terms
                            .map(|terms| terms.days.to_string())
                            .unwrap_or_default(),
                    ),
                    (
                        RETURN_PAID_BY,
                        match terms {
                            Some(terms) if terms.free => PAID_BY_SHOP,
                            Some(_) => PAID_BY_BUYER,
                            None => "",
                        }
                        .to_owned(),
                    ),
                ]),
                currency: None,
            })
        }
        KIND_NEW_SHIPPING_METHOD if subject_id.is_empty() => {
            let methods = orders.shipping_methods().await?;
            let made = proposal_id
                .map(proposed_shipping_method_id)
                .and_then(|id| methods.into_iter().find(|method| method.id == id));
            Some(Subject {
                name: "A way to ship".to_owned(),
                values: match made {
                    Some(method) => values([
                        (FIELD_NAME, method.name),
                        (SHIPPING_PRICE, format_amount(method.price_cents)),
                        (SHIPPING_CURRENCY, method.currency),
                        (SHIPPING_COUNTRIES, method.countries.join(", ")),
                        (
                            SHIPPING_FREE_ABOVE,
                            method
                                .free_above_cents
                                .map(format_amount)
                                .unwrap_or_default(),
                        ),
                    ]),
                    None => values([
                        (FIELD_NAME, String::new()),
                        (SHIPPING_PRICE, String::new()),
                        (SHIPPING_CURRENCY, String::new()),
                        (SHIPPING_COUNTRIES, String::new()),
                        (SHIPPING_FREE_ABOVE, String::new()),
                    ]),
                },
                currency: None,
            })
        }
        KIND_NEW_PAGE if subject_id.is_empty() => {
            let made = match proposal_id {
                Some(proposal_id) => pages.load_page(&proposed_page_id(proposal_id)).await?,
                None => None,
            };
            Some(Subject {
                name: "A new page".to_owned(),
                values: match made {
                    Some(page) => values([
                        (PAGE_TITLE, page.title),
                        (PAGE_BODY, page.body),
                        // Derived from the title where none was asked.
                        (PAGE_SLUG, String::new()),
                    ]),
                    None => values([
                        (PAGE_TITLE, String::new()),
                        (PAGE_BODY, String::new()),
                        (PAGE_SLUG, String::new()),
                    ]),
                },
                currency: None,
            })
        }
        KIND_CRAWLERS if subject_id == SUBJECT_SHOP => {
            let settings = pages.crawlers().await?;
            Some(Subject {
                name: "What the shop tells AI crawlers".to_owned(),
                values: values([(
                    CRAWLERS_TRAINING,
                    if settings.training_refused {
                        CRAWLERS_KEPT_OUT
                    } else {
                        CRAWLERS_WELCOME
                    }
                    .to_owned(),
                )]),
                currency: None,
            })
        }
        // A language the shop may be read in beside its main one: one of
        // the list, or one as a country reads it. A shop that said no
        // language yet has no main one to open another beside.
        KIND_LANGUAGE
            if timada_pages::normalize_wording(subject_id).is_ok_and(|code| code == subject_id) =>
        {
            pages
                .languages()
                .await?
                .filter(|languages| languages.main != subject_id)
                .map(|languages| Subject {
                    name: format!(
                        "The storefront in {}",
                        timada_core::languages::wording_name(subject_id)
                    ),
                    values: values([(
                        LANGUAGE_SHOWN,
                        if languages.addressed().iter().any(|code| code == subject_id) {
                            YES
                        } else {
                            NO
                        }
                        .to_owned(),
                    )]),
                    currency: None,
                })
        }
        KIND_PAGE => pages.load_page(subject_id).await?.map(|page| Subject {
            name: page.title.clone(),
            values: values([
                (PAGE_TITLE, page.title),
                (PAGE_BODY, page.body),
                (FIELD_META_TITLE, page.meta_title),
                (FIELD_META_DESCRIPTION, page.meta_description),
            ]),
            currency: None,
        }),
        _ => None,
    })
}

/// What `field` ends at: the approved value when the proposal changes it,
/// what the subject holds otherwise.
fn ends_at<'a>(held: &'a Subject, changes: &'a [Change], field: &str) -> &'a str {
    changes
        .iter()
        .find(|change| change.field == field)
        .map(|change| change.after.as_str())
        .or_else(|| held.value(field))
        .unwrap_or_default()
}

/// What the values of a proposal must say together, over what each says
/// alone: return terms name both the days and who pays, a shipping method
/// has a name and a currency, a page a title.
pub fn whole(kind: &str, held: &Subject, changes: &[Change]) -> Result<(), NotTaken> {
    let ends = |field: &str| ends_at(held, changes, field);
    match kind {
        KIND_RETURNS if ends(RETURN_DAYS).is_empty() != ends(RETURN_PAID_BY).is_empty() => Err(
            NotTaken("return terms say both the days and who pays for the way back".to_owned()),
        ),
        KIND_NEW_SHIPPING_METHOD
            if ends(FIELD_NAME).is_empty() || ends(SHIPPING_CURRENCY).is_empty() =>
        {
            Err(NotTaken(
                "a shipping method has a name and a currency".to_owned(),
            ))
        }
        KIND_NEW_PAGE if ends(PAGE_TITLE).is_empty() => {
            Err(NotTaken("a page has a title".to_owned()))
        }
        _ => Ok(()),
    }
}

/// Makes the changes of the approved `proposal`, as the member who
/// approved. `held` is its subject as just read. `Err` only when the store
/// failed.
pub async fn apply(
    store: &Executor,
    tenant_id: &str,
    proposal: &ProposalState,
    held: &Subject,
) -> anyhow::Result<Made> {
    let actor = proposal.answered_by.as_str();
    let changes = proposal.changes.as_slice();
    let ends = |field: &str| ends_at(held, changes, field);
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let pages = timada_pages::Command::new(store.clone(), tenant_id);
    let said = |err: &dyn std::fmt::Display| refused(format!("The shop refused it: {err}."));
    match proposal.kind.as_str() {
        KIND_SHOP_NAME => {
            let renamed = timada_tenancy::Command(store.clone())
                .rename_tenant(actor, tenant_id, ends(FIELD_NAME))
                .await;
            match renamed {
                Ok(()) => Ok(Made::Done),
                Err(err) if !err.is_user_facing() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_PRICING_RULE => {
            // Kept as the shop would keep it: a text that no longer reads
            // is one the approval changed past what a rule is.
            let pricing = match pricing_of_text(ends(PRICING_RULE)) {
                Ok(pricing) => pricing,
                Err(NotTaken(why)) => return said(&why),
            };
            let set = timada_tenancy::Command(store.clone())
                .set_aliexpress_pricing(actor, tenant_id, pricing)
                .await;
            match set {
                Ok(()) => Ok(Made::Done),
                Err(err) if !err.is_user_facing() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_CRAWLERS => {
            let settings = timada_pages::CrawlerSettings {
                training_refused: ends(CRAWLERS_TRAINING) == CRAWLERS_KEPT_OUT,
            };
            match pages.set_crawlers(actor, settings).await {
                Ok(()) => Ok(Made::Done),
                Err(err) if !err.is_user_facing() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_LANGUAGE => {
            let Some(languages) = pages.languages().await? else {
                return said(&"the shop has not said its languages yet");
            };
            // The ones it is read in already, and this one more.
            let mut others = languages.addressed();
            others.push(proposal.subject_id.clone());
            match pages.set_languages(actor, &languages.main, &others).await {
                Ok(()) => Ok(Made::Done),
                Err(err) if !err.is_user_facing() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_RETURNS => {
            let terms = ends(RETURN_DAYS)
                .parse::<u32>()
                .ok()
                .map(|days| ReturnTerms {
                    days,
                    free: ends(RETURN_PAID_BY) == PAID_BY_SHOP,
                });
            match orders.set_return_policy(actor, terms).await {
                Ok(()) => Ok(Made::Done),
                Err(err) if !err.is_user_facing() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_NEW_SHIPPING_METHOD => {
            let amount = |field: &str| parse_amount(ends(field)).ok();
            let method = NewShippingMethod {
                name: ends(FIELD_NAME).to_owned(),
                price_cents: amount(SHIPPING_PRICE).unwrap_or_default(),
                currency: ends(SHIPPING_CURRENCY).to_owned(),
                countries: ends(SHIPPING_COUNTRIES)
                    .split(", ")
                    .filter(|country| !country.is_empty())
                    .map(str::to_owned)
                    .collect(),
                free_above_cents: amount(SHIPPING_FREE_ABOVE),
            };
            let added = orders
                .add_shipping_method_with_id(
                    actor,
                    &proposed_shipping_method_id(&proposal.id),
                    method,
                )
                .await;
            match added {
                Ok(_) => Ok(Made::Done),
                Err(err) if !err.is_user_facing() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_NEW_PAGE => {
            let written = pages
                .create_page_with_id(
                    actor,
                    &proposed_page_id(&proposal.id),
                    CreatePage {
                        slug: ends(PAGE_SLUG).to_owned(),
                        title: ends(PAGE_TITLE).to_owned(),
                        body: ends(PAGE_BODY).to_owned(),
                    },
                )
                .await;
            match written {
                Ok(_) => Ok(Made::Done),
                Err(err) if !err.is_user_facing() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_PAGE => {
            let id = proposal.subject_id.as_str();
            let edited = async {
                pages
                    .edit_page(actor, id, ends(PAGE_TITLE), ends(PAGE_BODY))
                    .await?;
                pages
                    .set_page_seo(
                        actor,
                        id,
                        ends(FIELD_META_TITLE),
                        ends(FIELD_META_DESCRIPTION),
                    )
                    .await
            };
            match edited.await {
                Ok(()) => Ok(Made::Done),
                Err(err) if !err.is_user_facing() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        _ => refused("Nothing applies this change."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_price_rule_reads_back_as_it_is_written() {
        // The rule a shop starts with, and no rule at all.
        let held = Pricing::default();
        let text = pricing_text(Some(&held));
        assert!(
            text.starts_with("up to 10.00: x3.00 +0.00 round 90\n"),
            "{text}"
        );
        assert_eq!(pricing_of_text(&text).unwrap(), Some(held));
        assert_eq!(pricing_text(None), "");
        assert_eq!(pricing_of_text(" \n").unwrap(), None);

        // As a person types it: any order, a comma, the sign of a
        // multiplication, a rounding said with its dot.
        let typed = "Above: ×1,5 round .99\n\n up to 20: +0.50 X2 ";
        let read = pricing_of_text(typed).unwrap().unwrap();
        assert_eq!(read.bands.len(), 1);
        assert_eq!(read.bands[0].up_to_cents, 2_000);
        assert_eq!(read.bands[0].rule.multiplier_bps, 20_000);
        assert_eq!(read.bands[0].rule.plus_cents, 50);
        assert_eq!(read.bands[0].rule.rounding, Rounding::Cent);
        assert_eq!(read.above.multiplier_bps, 15_000);
        assert_eq!(read.above.rounding, Rounding::Ninety9);
        assert_eq!(
            normalized(KIND_PRICING_RULE, PRICING_RULE, typed).unwrap(),
            "up to 20.00: x2.00 +0.50 round cent\nabove: x1.50 +0.00 round 99"
        );
    }

    #[test]
    fn what_is_no_price_rule_is_refused() {
        for typed in [
            // Bands with nothing above them.
            "up to 10: x3",
            // Below the cost, and past what a rule multiplies by.
            "above: x0.99",
            "above: x101",
            // No multiplier, one said twice, a rounding nobody knows.
            "above: +1.00",
            "above: x2 x3",
            "above: x2 round 95",
            "above: x2 round",
            // Two lines for the same costs.
            "above: x2\nabove: x3",
            "up to 10: x3\nup to 10.00: x2\nabove: x2",
            // No line of a rule.
            "x2",
            "up to: x2\nabove: x2",
            "up to 0: x2\nabove: x2",
            "under 10: x2\nabove: x2",
            "above: twice the cost",
        ] {
            assert!(pricing_of_text(typed).is_err(), "{typed}");
        }
    }
}
