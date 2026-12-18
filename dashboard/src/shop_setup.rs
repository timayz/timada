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

use std::collections::BTreeMap;

use timada_catalog::parse_amount;
use timada_core::format_amount;
use timada_orders::{MAX_RETURN_DAYS, NewShippingMethod, ReturnTerms};
use timada_pages::CreatePage;
use timada_proposals::aggregator::Change;
use timada_proposals::{
    FIELD_META_DESCRIPTION, FIELD_META_TITLE, FIELD_NAME, KIND_NEW_PAGE, KIND_NEW_SHIPPING_METHOD,
    KIND_PAGE, KIND_RETURNS, KIND_SHOP_NAME, ProposalState, SUBJECT_SHOP, proposed_page_id,
    proposed_shipping_method_id,
};
use timada_tenancy::{
    PERMISSION_PAGES_MANAGE, PERMISSION_PAGES_READ, PERMISSION_PROPOSALS_PREPARE,
    PERMISSION_SHIPPING_MANAGE, PERMISSION_TENANT_MANAGE,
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

/// Whether `kind` is one this module reads and applies.
pub fn is_kind(kind: &str) -> bool {
    matches!(
        kind,
        KIND_SHOP_NAME | KIND_RETURNS | KIND_NEW_SHIPPING_METHOD | KIND_NEW_PAGE | KIND_PAGE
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
        KIND_NEW_PAGE | KIND_PAGE => (PERMISSION_PAGES_READ, PERMISSION_PAGES_MANAGE),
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
        _ => return None,
    })
}

/// Whether a field holds a long text, for the form that answers it.
pub fn is_long(field: &str) -> bool {
    field == PAGE_BODY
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
