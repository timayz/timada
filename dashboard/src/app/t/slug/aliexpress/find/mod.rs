//! `/t/{slug}/aliexpress/find`: what AliExpress finds for a keyword, for
//! members with `aliexpress:manage` (#693). A page of the search is a page
//! of AliExpress's own, twenty items, read with the company's account; the
//! price range, the rating and what is asked of the delivery narrow that
//! page here ([`Filters`]). The ticked items are imported as drafts, into a
//! category when one is chosen, through the import a product's address goes
//! through.
//!
//! Opened from a niche study (`study`), the count AliExpress gives for the
//! search can be offered to the study as its "products at the supplier"
//! ([`offer`]), for its owner to take or dismiss there.
//!
//! The page is not kept current on its own: reading it again is a search.

pub mod import;
pub mod offer;

use std::sync::Arc;

use timada_aliexpress::{
    LinkStatus, SEARCH_PAGE_SIZE, SearchPage, SearchQuery, SearchResult, SearchSort,
};
use timada_catalog::{categories_of_tenant, format_money};
use timada_tenancy::PERMISSION_ALIEXPRESS_MANAGE;
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{href, page, query_params},
    view::{Unescaped, View, attributes, view},
};

use super::aliexpress_url;
use crate::aliexpress::Aliexpress;
use crate::aliexpress::search::{Delivered, Filters, NoSearch, wait_label};
use crate::app::auth::Flash;
use crate::app::t::slug::{TenantAccess, TenantNav, require_tenant, slug};
use crate::cluster::Executor;
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::checkbox::checkbox;
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::ui::{
    LINK, Shell, Tone, delivery_days_label, document, empty_row, icons, notice, page_header, pager,
    section_card, status_badge,
};

/// The form importing the ticked rows; the checkboxes sit in the table and
/// name it.
const IMPORT_FORM: &str = "import-found";

/// The longest keyword a search takes.
const MAX_KEYWORD: usize = 200;

/// Ticks or unticks every row of the page at once.
const SELECT_ALL_SCRIPT: &str = r#"
for (const all of document.querySelectorAll("[data-select-all]")) {
  all.hidden = false;
  all.addEventListener("change", () => {
    for (const box of document.querySelectorAll("[data-select-found]:not(:disabled)")) {
      box.checked = all.checked;
    }
  });
}
"#;

/// The ratings the form offers as a minimum, in tenths of a star.
const RATINGS: [(u16, &str); 4] = [
    (40, "4.0 and up"),
    (45, "4.5 and up"),
    (47, "4.7 and up"),
    (49, "4.9 and up"),
];

#[topcoat::router::query_params(error = bad_request)]
struct FindQuery {
    /// The keyword.
    q: Option<String>,
    /// The shop's category the search is for: where the imports are filed.
    category: Option<String>,
    /// One of AliExpress's categories, by its number, to search only.
    ae_category: Option<String>,
    /// `orders` for the most ordered first.
    sort: Option<String>,
    /// From 1.
    page: Option<u32>,
    /// Amounts in the market's currency (`12.50`).
    min_price: Option<String>,
    max_price: Option<String>,
    /// Stars (`4.5`).
    min_rating: Option<String>,
    /// Delivered within this many days.
    within_days: Option<String>,
    /// Shipped from this country.
    ships_from: Option<String>,
    /// `on` to read what delivering each result takes.
    delivery: Option<String>,
    /// A niche study of the member's the count is for.
    study: Option<String>,
    error: Option<String>,
    message: Option<String>,
}

/// Where the search stands: what it asks and the page it is on. A link to
/// another page carries it, and so does the form that comes back here.
#[derive(Default, serde::Serialize)]
pub struct FindLink<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub q: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ae_category: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_price: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_price: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_rating: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within_days: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ships_from: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub study: Option<&'a str>,
    #[serde(flatten)]
    pub flash: Option<Flash<'a>>,
}

/// The search a category's page opens: the category's name as the keyword,
/// its imports filed there.
pub fn find_for_category_url(cx: &Cx, slug: &str, category_id: &str, name: &str) -> String {
    href!(index, slug: slug.to_owned())
        .query(FindLink {
            q: Some(name),
            category: Some(category_id),
            ..FindLink::default()
        })
        .resolve(cx)
}

/// The search a study's page opens in a shop: the study's keyword, the
/// count to be offered back to it.
pub fn find_for_study_url(cx: &Cx, slug: &str, study_id: &str, keyword: &str) -> String {
    href!(index, slug: slug.to_owned())
        .query(FindLink {
            q: Some(keyword),
            study: Some(study_id),
            ..FindLink::default()
        })
        .resolve(cx)
}

/// The search a form says the page stood at, as AliExpress is asked it.
pub fn search_of(
    keyword: Option<&str>,
    ae_category: Option<&str>,
    sort: Option<&str>,
    page: Option<u32>,
) -> SearchQuery {
    SearchQuery {
        keyword: keyword
            .map(str::trim)
            .unwrap_or_default()
            .chars()
            .take(MAX_KEYWORD)
            .collect(),
        category_id: ae_category
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            .map(str::to_owned),
        sort: SearchSort::parse(sort.unwrap_or_default()),
        page: page.unwrap_or(1).max(1),
    }
}

/// What was typed, trimmed; `None` when nothing was.
fn typed(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// An amount as typed (`12,50`), in minor units.
fn amount(value: Option<&str>) -> Option<u64> {
    timada_aliexpress::parse_amount(&value?.replace(',', "."))
}

/// What the form's filters ask, as far as they read: a field that does not
/// read asks nothing.
fn filters_of(query: &FindQuery) -> Filters {
    Filters {
        min_price_cents: amount(typed(&query.min_price)),
        max_price_cents: amount(typed(&query.max_price)),
        min_rating_tenths: amount(typed(&query.min_rating))
            .and_then(|hundredths| u16::try_from(hundredths / 10).ok())
            .filter(|tenths| (1..=50).contains(tenths)),
        within_days: typed(&query.within_days)
            .and_then(|days| days.parse().ok())
            .filter(|days| *days > 0),
        ships_from: typed(&query.ships_from)
            .filter(|country| {
                country.len() == 2 && country.bytes().all(|b| b.is_ascii_alphabetic())
            })
            .map(str::to_ascii_uppercase),
    }
}

/// Where a found item stands in the shop.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Held {
    /// Not the shop's.
    No,
    /// On its way in.
    Importing,
    /// Sold already, as this product.
    Linked(Option<String>),
}

impl Held {
    fn as_str(&self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Importing => "importing",
            Self::Linked(_) => "linked",
        }
    }
}

/// A row of the results, worded.
struct Found {
    product_id: String,
    title: String,
    address: String,
    picture: Option<String>,
    price: String,
    orders: String,
    rating: String,
    /// What delivering it takes, when it was asked: `None` unread.
    delivery: Option<Delivered>,
    delivery_text: String,
    /// The search narrowed to its own AliExpress category.
    same_category: Option<String>,
    held: Held,
    product_url: Option<String>,
}

/// How a delivery reads in a row.
fn delivery_text(delivery: Option<&Delivered>, currency: &str, country: &str) -> String {
    match delivery {
        None => "Not read".to_owned(),
        Some(Delivered::Nowhere) => format!("No delivery to {country}"),
        Some(Delivered::Offered {
            fee_cents,
            days,
            ships_from,
        }) => {
            let mut parts = vec![match fee_cents {
                0 => "Free".to_owned(),
                fee => format_money(*fee, currency),
            }];
            if let Some(days) = days {
                parts.push(delivery_days_label(*days));
            }
            if let Some(from) = ships_from {
                parts.push(format!("from {from}"));
            }
            parts.join(" · ")
        }
    }
}

/// `4.7 ★ (93.3 % good)`; a dash for an item nobody rated.
fn rating_text(result: &SearchResult) -> String {
    let Some(rating) = result.rating_tenths else {
        return "—".to_owned();
    };
    let stars = format!("{}.{} ★", rating / 10, rating % 10);
    match result.praise_tenths {
        Some(praise) => format!("{stars} ({}.{} % good)", praise / 10, praise % 10),
        None => stars,
    }
}

/// `4,714`.
fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// What a search came to, for the page.
struct Outcome {
    /// Why there is no result, in the member's words.
    refused: Option<String>,
    total: u64,
    pages: u64,
    /// How many items the page of AliExpress's held, before the filters.
    read: usize,
    rows: Vec<Found>,
    /// How many of the rows' deliveries were asked for and not read.
    unread: usize,
    /// In how many seconds the searches' lane has a call again, when it
    /// ran short reading the deliveries.
    wait: Option<u64>,
}

impl Outcome {
    fn refused(why: &NoSearch) -> Self {
        Self {
            refused: Some(why.message()),
            total: 0,
            pages: 0,
            read: 0,
            rows: Vec::new(),
            unread: 0,
            wait: None,
        }
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ALIEXPRESS_MANAGE)
        .await?;
    let query = query_params::<FindQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let db = context::<Db>(cx);
    let store = context::<Executor>(cx);
    let aliexpress = context::<Arc<Aliexpress>>(cx);
    let TenantAccess {
        tenant, user_id, ..
    } = access;
    let slug = tenant.slug.clone();
    // The study the count is for, when it is the member's own.
    let study: Option<(String, String)> = match typed(&query.study) {
        None => None,
        Some(study_id) => match crate::app::research::research(cx)
            .require_owned(study_id, &user_id)
            .await
        {
            Ok(study) => Some((study.id, study.name)),
            Err(err) if err.is_user_facing() => None,
            Err(err) => return Err(err.into()),
        },
    };
    let study_id = study.as_ref().map(|(id, _)| id.clone());

    let SearchQuery {
        keyword,
        category_id: ae_category,
        sort,
        page: page_index,
    } = search_of(
        query.q.as_deref(),
        query.ae_category.as_deref(),
        query.sort.as_deref(),
        query.page,
    );
    let category = typed(&query.category).map(str::to_owned);
    let filters = filters_of(query);
    let read_delivery = typed(&query.delivery).is_some() || filters.asks_delivery();
    let delivery_param = read_delivery.then_some("on");
    let min_price = typed(&query.min_price).map(str::to_owned);
    let max_price = typed(&query.max_price).map(str::to_owned);
    let min_rating = filters.min_rating_tenths;
    let min_rating_param = min_rating.map(|tenths| format!("{}.{}", tenths / 10, tenths % 10));
    let within_days = filters.within_days.map(|days| days.to_string());
    let ships_from = filters.ships_from.clone();

    let mut categories: Vec<(String, String)> = categories_of_tenant(db, &tenant.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .into_iter()
        .map(|row| (row.id, row.name))
        .collect();
    // The category the search was opened from may have just been made, and
    // not be in this node's table of them yet: it is read from its stream
    // then, so the imports are filed in it all the same.
    if let Some(id) = &category
        && !categories.iter().any(|(known, _)| known == id)
        && let Some(state) = timada_catalog::Command::new(store.clone(), &tenant.id)
            .load_category(id)
            .await
            .map_err(topcoat::Error::from_anyhow)?
        && !state.archived
    {
        categories.push((state.id, state.name));
    }
    let settings = tenant.aliexpress.clone();
    let currency = settings
        .as_ref()
        .map(|settings| settings.currency.to_ascii_uppercase())
        .unwrap_or_default();
    let country = settings
        .as_ref()
        .map(|settings| settings.ship_to_country.to_ascii_uppercase())
        .unwrap_or_default();

    // Where the search stands, for the links that keep it.
    let link = |page: Option<u32>, ae_category: Option<&str>| {
        href!(index, slug: slug.clone())
            .query(FindLink {
                q: (!keyword.is_empty()).then_some(keyword.as_str()),
                category: category.as_deref(),
                ae_category,
                sort: (sort != SearchSort::Relevance).then_some(sort.as_str()),
                page,
                min_price: min_price.as_deref(),
                max_price: max_price.as_deref(),
                min_rating: min_rating_param.as_deref(),
                within_days: within_days.as_deref(),
                ships_from: ships_from.as_deref(),
                delivery: delivery_param,
                study: study_id.as_deref(),
                flash: None,
            })
            .resolve(cx)
    };

    let searcher = aliexpress
        .searcher(store, &tenant)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let asked = !keyword.is_empty() || ae_category.is_some();
    let outcome = match &searcher {
        Err(why) => Some(Outcome::refused(why)),
        Ok(_) if !asked => None,
        Ok(searcher) => {
            let search = SearchQuery {
                keyword: keyword.clone(),
                category_id: ae_category.clone(),
                sort,
                page: page_index,
            };
            match searcher.page(&search).await {
                Err(why) => Some(Outcome::refused(&why)),
                Ok(SearchPage { total, results }) => {
                    let pages = total.div_ceil(u64::from(SEARCH_PAGE_SIZE));
                    let read = results.len();
                    let listed: Vec<&SearchResult> = results
                        .iter()
                        .filter(|result| filters.keeps(result))
                        .collect();
                    let (deliveries, wait) = if read_delivery {
                        searcher.deliveries(&listed).await
                    } else {
                        (vec![None; listed.len()], None)
                    };
                    let links = timada_aliexpress::Command::new(store.clone(), &tenant.id);
                    let mut rows = Vec::new();
                    for (result, delivery) in listed.into_iter().zip(deliveries) {
                        if !filters.keeps_delivered(delivery.as_ref()) {
                            continue;
                        }
                        let held = match links
                            .load_link(&result.product_id)
                            .await
                            .map_err(topcoat::Error::from_anyhow)?
                        {
                            Some(link) if link.status == LinkStatus::Linked => {
                                Held::Linked(link.product_id)
                            }
                            Some(link) if link.status == LinkStatus::Importing => Held::Importing,
                            _ => Held::No,
                        };
                        let product_url = match &held {
                            Held::Linked(Some(product_id)) => {
                                Some(crate::app::t::slug::products::product_id::product_url(
                                    cx, &slug, product_id, None, None,
                                ))
                            }
                            _ => None,
                        };
                        rows.push(Found {
                            title: result.title.clone(),
                            address: format!(
                                "https://www.aliexpress.com/item/{}.html",
                                result.product_id
                            ),
                            picture: result.picture.clone(),
                            price: result
                                .price_cents
                                .map(|price| format_money(price, &currency))
                                .unwrap_or_else(|| "—".to_owned()),
                            orders: match result.orders.as_str() {
                                "" => "—".to_owned(),
                                orders => orders.to_owned(),
                            },
                            rating: rating_text(result),
                            delivery_text: delivery_text(delivery.as_ref(), &currency, &country),
                            delivery,
                            same_category: result
                                .own_category()
                                .filter(|own| ae_category.as_deref() != Some(*own))
                                .map(|own| link(None, Some(own))),
                            held,
                            product_url,
                            product_id: result.product_id.clone(),
                        });
                    }
                    let unread = if read_delivery {
                        rows.iter().filter(|row| row.delivery.is_none()).count()
                    } else {
                        0
                    };
                    Some(Outcome {
                        refused: None,
                        total,
                        pages,
                        read,
                        rows,
                        unread,
                        wait,
                    })
                }
            }
        }
    };

    let connected = searcher.is_ok();
    let back = aliexpress_url(cx, &slug, None, None);
    let every_category = ae_category.as_ref().map(|_| link(None, None));
    let (page_number, pages) = (
        i64::from(page_index),
        outcome.as_ref().map_or(0, |outcome| {
            i64::try_from(outcome.pages).unwrap_or(i64::MAX)
        }),
    );
    let previous = (page_index > 1).then(|| link(Some(page_index - 1), ae_category.as_deref()));
    let next = (page_number < pages).then(|| link(Some(page_index + 1), ae_category.as_deref()));
    let summary = outcome
        .as_ref()
        .filter(|outcome| outcome.refused.is_none())
        .map(|outcome| {
            let found = match outcome.total {
                1 => "1 result at AliExpress".to_owned(),
                total => format!("{} results at AliExpress", grouped(total)),
            };
            if outcome.rows.len() == outcome.read {
                found
            } else {
                format!(
                    "{found} · {} of the {} on this page pass the filters",
                    outcome.rows.len(),
                    outcome.read
                )
            }
        });
    let unread_text = outcome
        .as_ref()
        .filter(|outcome| outcome.unread > 0)
        .map(|outcome| {
            let rows = match outcome.unread {
                1 => "1 result".to_owned(),
                unread => format!("{unread} results"),
            };
            match outcome.wait {
                Some(secs) => format!(
                    "The delivery of {rows} was not read: the searches used their part of the day's calls to AliExpress for now. Search again in {}.",
                    wait_label(secs)
                ),
                None => format!(
                    "The delivery of {rows} was not read: AliExpress answers them one at a time, and a result may name no combination to ask about. Search again to read the rest."
                ),
            }
        });
    let importable = outcome
        .as_ref()
        .is_some_and(|outcome| outcome.rows.iter().any(|row| row.held == Held::No));
    let columns = if read_delivery { 8 } else { 7 };
    let page_param = page_index.to_string();
    let state: Vec<(&str, Option<String>)> = vec![
        ("q", (!keyword.is_empty()).then(|| keyword.clone())),
        ("ae_category", ae_category.clone()),
        (
            "sort",
            (sort != SearchSort::Relevance).then(|| sort.as_str().to_owned()),
        ),
        ("page", (page_index > 1).then_some(page_param)),
        ("min_price", min_price.clone()),
        ("max_price", max_price.clone()),
        ("min_rating", min_rating_param.clone()),
        ("within_days", within_days.clone()),
        ("ships_from", ships_from.clone()),
        ("delivery", delivery_param.map(str::to_owned)),
        ("study", study_id.clone()),
    ];
    // The count a study is offered: AliExpress's own, when it found
    // anything.
    let offered = outcome
        .as_ref()
        .filter(|outcome| outcome.refused.is_none() && outcome.total > 0)
        .zip(study.as_ref())
        .map(|(outcome, (_, name))| (grouped(outcome.total), name.clone()));
    let title = format!("Find products · {}", tenant.name);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "aliexpress"),
            page_header(
                title: "Find products on AliExpress",
                subtitle: Some("Search the supplier by keyword with the company's account, then import what you tick as drafts."),
                <a class=(LINK) href=(&back)>"Back to AliExpress"</a>
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            if let Some(refused) = outcome.as_ref().and_then(|outcome| outcome.refused.as_deref()) {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-6" data-find-refused="" },
                    icon(data: icons::WARNING)
                    alert_description(
                        (refused)
                        if !connected {
                            " " <a class=(LINK) href=(&back)>"Set it up on the AliExpress page."</a>
                        }
                    )
                )
            }

            if connected {
                section_card(
                    title: Some("Search"),
                    description: Some("AliExpress answers twenty results a page, sorted its own way or by orders. The price, the rating and the delivery narrow the page read: go to the next page for more."),
                    <form method="get" role="search" class="flex flex-col gap-4" data-find-form="">
                        if let Some(category) = &category {
                            <input type="hidden" name="category" value=(category)>
                        }
                        if let Some(ae_category) = &ae_category {
                            <input type="hidden" name="ae_category" value=(ae_category)>
                        }
                        if let Some(study_id) = &study_id {
                            <input type="hidden" name="study" value=(study_id)>
                        }
                        <div class="flex flex-wrap items-end gap-3">
                            field(
                                attrs: attributes! { class="min-w-0 flex-1" },
                                field_label(attrs: attributes! { for="find-keyword" }, "Keyword")
                                input(attrs: attributes! { id="find-keyword" name="q" type="search" maxlength=(MAX_KEYWORD) value=(&keyword) placeholder="cat tree" })
                            )
                            field(
                                field_label(attrs: attributes! { for="find-sort" }, "Sorted by")
                                select(
                                    attrs: attributes! { id="find-sort" name="sort" class="w-44" },
                                    <option value="" selected=(sort == SearchSort::Relevance)>"Best match"</option>
                                    <option value="orders" selected=(sort == SearchSort::Orders)>"Most ordered"</option>
                                )
                            )
                        </div>
                        <div class="flex flex-wrap items-end gap-3">
                            field(
                                field_label(attrs: attributes! { for="find-min-price" }, (format!("Price from ({currency})")))
                                input(attrs: attributes! { id="find-min-price" name="min_price" inputmode="decimal" class="w-28" value=(min_price.as_deref().unwrap_or_default()) })
                            )
                            field(
                                field_label(attrs: attributes! { for="find-max-price" }, (format!("Price to ({currency})")))
                                input(attrs: attributes! { id="find-max-price" name="max_price" inputmode="decimal" class="w-28" value=(max_price.as_deref().unwrap_or_default()) })
                            )
                            field(
                                field_label(attrs: attributes! { for="find-rating" }, "Rating")
                                select(
                                    attrs: attributes! { id="find-rating" name="min_rating" class="w-36" aria-describedby="find-rating-help" },
                                    <option value="">"Any"</option>
                                    for (tenths, label) in RATINGS {
                                        <option value=(format!("{}.{}", tenths / 10, tenths % 10)) selected=(min_rating == Some(tenths))>(label)</option>
                                    }
                                )
                            )
                            field(
                                field_label(attrs: attributes! { for="find-days" }, "Delivered within (days)")
                                input(attrs: attributes! { id="find-days" name="within_days" inputmode="numeric" class="w-24" value=(within_days.as_deref().unwrap_or_default()) })
                            )
                            field(
                                field_label(attrs: attributes! { for="find-from" }, "Shipped from (country)")
                                input(attrs: attributes! { id="find-from" name="ships_from" maxlength="2" class="w-24 uppercase" placeholder="CN" value=(ships_from.as_deref().unwrap_or_default()) })
                            )
                        </div>
                        <label class="flex items-center gap-2 text-sm">
                            checkbox(attrs: attributes! { id="find-delivery" name="delivery" value="on" checked=(read_delivery) })
                            (format!(" Read what delivering each result to {country} costs and takes (one more call a result)"))
                        </label>
                        <p class="text-sm text-muted-foreground" id="find-rating-help">"A minimum rating leaves out what nobody rated yet. A filter on the delivery reads it for every result, and leaves out what AliExpress gives no delay or no country for."</p>
                        if let Some(ae_category) = &ae_category {
                            <p class="text-sm" data-find-ae-category=(ae_category)>
                                "Only AliExpress's category " (ae_category) ". "
                                if let Some(every) = &every_category {
                                    <a class=(LINK) href=(every)>"Search every category"</a>
                                }
                            </p>
                        }
                        <div>
                            button(attrs: attributes! { type="submit" }, "Search")
                        </div>
                    </form>
                )
            }

            if let Some(outcome) = outcome.as_ref().filter(|outcome| outcome.refused.is_none()) {
                section_card(
                    title: Some("Results"),
                    description: summary.as_deref(),
                    attrs: attributes! { data-find-results=(outcome.rows.len()) data-find-total=(outcome.total) },
                    if let Some(unread) = &unread_text {
                        alert(
                            variant: AlertVariant::Warning,
                            attrs: attributes! { class="mx-6" data-find-unread=(outcome.unread) },
                            icon(data: icons::WARNING)
                            alert_description((unread))
                        )
                    }
                    table(
                        table_header(
                            table_row(
                                table_head(
                                    attrs: attributes! { class="w-8" },
                                    <span class="sr-only">"Select"</span>
                                    checkbox(attrs: attributes! { hidden="" data-select-all="" aria-label="Select every result listed" })
                                )
                                table_head(<span class="sr-only">"Picture"</span>)
                                table_head("Product")
                                table_head(attrs: attributes! { class="text-right" }, "Price")
                                if read_delivery {
                                    table_head((format!("Delivery to {country}")))
                                }
                                table_head(attrs: attributes! { class="text-right" }, "Orders")
                                table_head("Rating")
                                table_head("In the shop")
                            )
                        )
                        table_body(
                            if outcome.rows.is_empty() {
                                empty_row(colspan: columns, text: if outcome.read == 0 { "AliExpress found nothing here." } else { "Nothing on this page passes the filters. Try the next page." })
                            }
                            for row in &outcome.rows {
                                table_row(
                                    attrs: attributes! { data-found=(&row.product_id) data-found-held=(row.held.as_str()) },
                                    table_cell(
                                        checkbox(attrs: attributes! {
                                            form=(IMPORT_FORM) name=(format!("{}{}", import::PRODUCT_FIELD, row.product_id)) value="on"
                                            data-select-found="" disabled=(row.held != Held::No) aria-label=(format!("Select {}", row.title))
                                        })
                                    )
                                    table_cell(
                                        if let Some(picture) = &row.picture {
                                            <img class="size-16 rounded-md object-cover" src=(picture) alt="" loading="lazy" referrerpolicy="no-referrer">
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="max-w-md whitespace-normal" },
                                        <a class=(LINK) href=(&row.address) rel="noopener noreferrer" target="_blank">(&row.title)</a>
                                        if let Some(same) = &row.same_category {
                                            <p class="mt-1 text-xs"><a class=(LINK) href=(same) data-found-category="">"Only its category"</a></p>
                                        }
                                    )
                                    table_cell(attrs: attributes! { class="text-right tabular-nums" data-found-price="" }, (&row.price))
                                    if read_delivery {
                                        table_cell(attrs: attributes! { data-found-delivery=(if row.delivery.is_some() { "read" } else { "unread" }) }, (&row.delivery_text))
                                    }
                                    table_cell(attrs: attributes! { class="text-right tabular-nums" }, (&row.orders))
                                    table_cell(attrs: attributes! { class="whitespace-nowrap" }, (&row.rating))
                                    table_cell(
                                        if row.held == Held::Importing {
                                            status_badge(tone: Tone::Info, "Importing…")
                                        } else if row.held != Held::No {
                                            if let Some(product) = &row.product_url {
                                                <a class=(LINK) href=(product)>"Sold already"</a>
                                            } else {
                                                status_badge(tone: Tone::Success, "Sold already")
                                            }
                                        }
                                    )
                                )
                            }
                        )
                    )
                    pager(page: page_number, pages: pages, previous: previous, next: next)
                    if let Some((count, study_name)) = &offered {
                        <form method="post" action=(href!(offer::offer_count, slug: slug.clone())) class="mx-6 flex flex-wrap items-center gap-2 border-t border-border pt-4" data-find-offer="">
                            for (name, value) in &state {
                                if let Some(value) = value {
                                    <input type="hidden" name=(*name) value=(value)>
                                }
                            }
                            button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, (format!("Offer {count} to the study « {study_name} »")))
                            <p class="basis-full text-sm text-muted-foreground">"As its products at the supplier, for you to take or dismiss on the study's page. The count is AliExpress's, for the keyword and its category: the price, the rating and the delivery asked above do not change it, and it counts what matches, not what is good."</p>
                        </form>
                    }
                    if importable {
                        <form method="post" id=(IMPORT_FORM) action=(href!(import::import_found, slug: slug.clone())) class="mx-6 flex flex-wrap items-end gap-2 border-t border-border pt-4">
                            // Where the search stands, so the answer comes back to it.
                            for (name, value) in &state {
                                if let Some(value) = value {
                                    <input type="hidden" name=(*name) value=(value)>
                                }
                            }
                            field(
                                field_label(attrs: attributes! { for="import-found-category" }, "File the drafts in")
                                select(
                                    attrs: attributes! { id="import-found-category" name="category" class="w-56" },
                                    <option value="">"No category"</option>
                                    for (id, name) in &categories {
                                        <option value=(id) selected=(category.as_deref() == Some(id.as_str()))>(name)</option>
                                    }
                                )
                            )
                            button(size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Import the ticked products")
                            <p class="basis-full text-sm text-muted-foreground">"Each becomes a draft, priced by the shop's rule, with AliExpress's pictures, options and stock. Nothing is published until you publish it."</p>
                        </form>
                        <script>(Unescaped::new_unchecked(SELECT_ALL_SCRIPT))</script>
                    }
                )
            }
        )
    })
}
