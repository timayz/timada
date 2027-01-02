//! What a proposal means on this host: which of the shop's things a kind
//! names, what its fields hold now, and the commands that write them.
//!
//! `timada-proposals` keeps a proposal as a kind, an id and field names.
//! Here a kind is tied to the catalog: [`subject`] reads what a product or
//! a category holds, [`standing`] says whether a proposal can still apply
//! to it, and [`apply`](apply::apply) makes the change through the
//! commands the product and category pages use, so an approved change
//! meets the checks a typed one does. A campaign to create is a kind too:
//! its subject is the shop's campaign of a kind, its fields the settings,
//! and applying it creates the campaign at Google Ads
//! ([`crate::campaigns`]). The kinds a tuning round prepares (a bid, a
//! product kept out of ads, a search excluded) are read and applied by
//! [`crate::tuning`]; an offer or a discount to create or to stop, by
//! [`crate::promotions`]; the products offered in place of an order's goods
//! its supplier cannot fill, by [`crate::replacements::proposed`].
//!
//! A value is kept as a person reads and types it: a text as it is, a
//! price as `19.90` in the product's currency. It is normalized before it
//! is recorded ([`normalized`]), so what a proposal says it would write is
//! what the shop holds once it is applied, and a proposal applied twice is
//! told from one whose target changed.

pub mod apply;
pub mod notices;

use std::collections::BTreeMap;

use timada_catalog::{
    CatalogError, CategoryState, ProductState, normalize_category_body,
    normalize_category_description, normalize_category_name, normalize_description, normalize_name,
    normalize_seo, parse_amount,
};
use timada_core::money::format_amount;
use timada_discounts::DiscountError;
use timada_google::{
    GoogleError, campaign_fields, campaign_of_subject, normalize_campaign_field, plan_of,
};
use timada_proposals::aggregator::{Change, Fact};
use timada_proposals::{
    ADS_KEPT_OUT, ADS_SHOWN, CATEGORY_FIELDS, FIELD_ADS, FIELD_BODY, FIELD_CATEGORIES,
    FIELD_DESCRIPTION, FIELD_META_DESCRIPTION, FIELD_META_TITLE, FIELD_NAME, FIELD_PARENT,
    FIELD_PRICE, FIELD_QUESTIONS, FIELD_REMOVED, KIND_ADS_BID, KIND_ADS_CAMPAIGN,
    KIND_ADS_EXCLUSION, KIND_ADS_NEGATIVE_TERM, KIND_CATEGORY, KIND_NEW_CATEGORY, KIND_PRODUCT,
    NEW_CATEGORY_FIELDS, NO, PRODUCT_FIELDS, Prepare, ProposalError, ProposalState, ProposalStatus,
    VARIANT_KEPT, VARIANT_REMOVED, YES, alt_field, attribute_field, attributed, described_picture,
    placed_variant, priced_variant, proposed_category_id, variant_field, variant_price_field,
};
use timada_tenancy::{
    PERMISSION_ADS_MANAGE, PERMISSION_ALIEXPRESS_MANAGE, PERMISSION_DISCOUNTS_MANAGE,
    PERMISSION_DISCOUNTS_READ, PERMISSION_ORDERS_MANAGE, PERMISSION_ORDERS_READ,
    PERMISSION_PRODUCTS_MANAGE, PERMISSION_PRODUCTS_READ,
};

use crate::cluster::Executor;
use crate::ui::translations::{parse_questions, questions_text};

/// The catalog of one shop.
pub type Catalog = timada_catalog::Command<Executor>;
/// The proposals of one shop.
pub type Proposals = timada_proposals::Command<Executor>;

/// What a category to create at the top level is listed under.
pub const TOP_LEVEL: &str = "Top level";

/// What a field holds when the variant it prices, or keeps, is no longer
/// there.
const REMOVED: &str = VARIANT_REMOVED;

/// The permissions a change of `kind` needs over the proposal's own: to
/// see its subject (to prepare one) and to change it (to approve one).
/// `None` for a kind nothing applies yet.
pub fn permissions_of(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        KIND_PRODUCT | KIND_CATEGORY | KIND_NEW_CATEGORY => {
            Some((PERMISSION_PRODUCTS_READ, PERMISSION_PRODUCTS_MANAGE))
        }
        // What the ads cost is read with the orders.
        KIND_ADS_CAMPAIGN
        | KIND_ADS_BID
        | KIND_ADS_EXCLUSION
        | KIND_ADS_NEGATIVE_TERM
        | timada_proposals::KIND_ADS_ADDRESS => {
            Some((PERMISSION_ORDERS_READ, PERMISSION_ADS_MANAGE))
        }
        // What creating a study's categories in the shop asks.
        timada_proposals::KIND_STUDY_LINK => {
            Some((PERMISSION_PRODUCTS_READ, PERMISSION_PRODUCTS_MANAGE))
        }
        // What the page that changes each asks.
        kind if crate::shop_setup::is_kind(kind) => crate::shop_setup::permissions(kind),
        // What the Markets page and a product's prices by country ask.
        kind if crate::market_proposals::is_kind(kind) => {
            crate::market_proposals::permissions(kind)
        }
        // What the translations pages ask.
        kind if crate::translating::is_kind(kind) => crate::translating::permissions(kind),
        kind if crate::wording::is_kind(kind) => crate::wording::permissions(kind),
        // What importing an item by hand asks.
        kind if crate::aliexpress::proposed::is_kind(kind) => {
            Some((PERMISSION_PRODUCTS_READ, PERMISSION_ALIEXPRESS_MANAGE))
        }
        // What offering replacements asks on the order's page.
        kind if crate::replacements::proposed::is_kind(kind) => {
            Some((PERMISSION_ORDERS_READ, PERMISSION_ORDERS_MANAGE))
        }
        // What creating a discount asks on its own page.
        kind if crate::promotions::is_kind(kind) => {
            Some((PERMISSION_DISCOUNTS_READ, PERMISSION_DISCOUNTS_MANAGE))
        }
        _ => None,
    }
}

/// The fields a proposal of `kind` may be prepared with by hand, in the
/// order a form shows them.
pub fn fields_of(kind: &str) -> &'static [&'static str] {
    match kind {
        KIND_PRODUCT => &PRODUCT_FIELDS,
        KIND_CATEGORY => &CATEGORY_FIELDS,
        KIND_NEW_CATEGORY => &NEW_CATEGORY_FIELDS,
        _ => &[],
    }
}

/// A field's name for a person.
pub fn field_label(field: &str) -> String {
    match field {
        FIELD_NAME => "Name".to_owned(),
        FIELD_DESCRIPTION => "Description".to_owned(),
        FIELD_BODY => "Text below the products".to_owned(),
        FIELD_META_TITLE => "Search engines' title".to_owned(),
        FIELD_META_DESCRIPTION => "Search engines' description".to_owned(),
        FIELD_PRICE => "Price".to_owned(),
        timada_proposals::FIELD_COMPARE_AT => {
            "Price a reduction is shown against (empty: none)".to_owned()
        }
        _ if timada_proposals::compared_variant(field).is_some() => {
            "Variant price a reduction is shown against (empty: none)".to_owned()
        }
        timada_proposals::FIELD_LINK => "Niche study of the shop".to_owned(),
        FIELD_CATEGORIES => "Categories it is filed under (their ids)".to_owned(),
        FIELD_PARENT => "Category above it (its id)".to_owned(),
        FIELD_QUESTIONS => "Questions its page answers".to_owned(),
        FIELD_REMOVED => "Retired for good".to_owned(),
        _ if placed_variant(field).is_some() => "Variant".to_owned(),
        _ if described_picture(field).is_some() => "What a picture shows".to_owned(),
        _ if attributed(field).is_some() => {
            format!("Fact: {}", attributed(field).unwrap_or_default())
        }
        _ if crate::campaigns::address::field_label(field).is_some() => {
            crate::campaigns::address::field_label(field)
                .unwrap_or_default()
                .to_owned()
        }
        _ if crate::tuning::field_label(field).is_some() => crate::tuning::field_label(field)
            .unwrap_or_default()
            .to_owned(),
        _ if crate::aliexpress::proposed::field_label(field).is_some() => {
            crate::aliexpress::proposed::field_label(field)
                .unwrap_or_default()
                .to_owned()
        }
        _ if crate::market_proposals::field_label(field).is_some() => {
            crate::market_proposals::field_label(field)
                .unwrap_or_default()
                .to_owned()
        }
        _ if crate::shop_setup::field_label(field).is_some() => {
            crate::shop_setup::field_label(field)
                .unwrap_or_default()
                .to_owned()
        }
        _ if crate::wording::field_label(field).is_some() => {
            crate::wording::field_label(field).unwrap_or_default()
        }
        _ if crate::translating::field_label(field).is_some() => {
            crate::translating::field_label(field)
                .unwrap_or_default()
                .to_owned()
        }
        _ if crate::promotions::field_label(field).is_some() => {
            crate::promotions::field_label(field)
                .unwrap_or_default()
                .to_owned()
        }
        _ if crate::replacements::proposed::field_label(field).is_some() => {
            crate::replacements::proposed::field_label(field)
                .unwrap_or_default()
                .to_owned()
        }
        _ if timada_google::SHOPPING_FIELDS.contains(&field)
            || timada_google::BRAND_FIELDS.contains(&field)
            || timada_google::WINNERS_FIELDS.contains(&field) =>
        {
            crate::campaigns::field_label(field).to_owned()
        }
        _ => match priced_variant(field) {
            Some(_) => "Variant price".to_owned(),
            None => field.replace('_', " "),
        },
    }
}

/// A kind's name for a person.
pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        KIND_PRODUCT => "Product",
        KIND_CATEGORY => "Category",
        KIND_NEW_CATEGORY => "New category",
        KIND_ADS_BID => "Bid",
        KIND_ADS_EXCLUSION => "Ads exclusion",
        KIND_ADS_NEGATIVE_TERM => "Negative search term",
        KIND_ADS_CAMPAIGN => "Campaign",
        timada_proposals::KIND_ADS_ADDRESS => "Where an ad leads",
        timada_proposals::KIND_IMPORT => "Import from the supplier",
        timada_proposals::KIND_STUDY_LINK => "Niche study",
        kind if crate::shop_setup::is_kind(kind) => {
            crate::shop_setup::kind_label(kind).unwrap_or("Change")
        }
        kind if crate::market_proposals::is_kind(kind) => {
            crate::market_proposals::kind_label(kind).unwrap_or("Change")
        }
        kind if crate::translating::is_kind(kind) => {
            crate::translating::kind_label(kind).unwrap_or("Change")
        }
        kind if crate::wording::is_kind(kind) => {
            crate::wording::kind_label(kind).unwrap_or("Change")
        }
        timada_proposals::KIND_NEW_OFFER => "New checkout offer",
        timada_proposals::KIND_NEW_DISCOUNT => "New discount code",
        timada_proposals::KIND_OFFER => "Checkout offer",
        timada_proposals::KIND_DISCOUNT => "Discount code",
        timada_proposals::KIND_ORDER_REPLACEMENT => "Replacement for an order's goods",
        _ => "Change",
    }
}

/// What prepared a proposal, for a person.
pub fn source_label(source: &str) -> String {
    match source {
        timada_proposals::SOURCE_PERSON => "Written by a member".to_owned(),
        other => {
            let mut label = other.replace(['_', '-'], " ");
            if let Some(first) = label.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            label
        }
    }
}

/// `value` as the shop would keep it in `field` of a subject of `kind`:
/// what a proposal records, so it compares equal to what the subject holds
/// once applied. Refused as the command that writes it would refuse it.
/// `subject_id` tells a campaign's kind, whose settings differ.
pub fn normalized(
    kind: &str,
    subject_id: &str,
    field: &str,
    value: &str,
) -> Result<String, Refusal> {
    if kind == KIND_ADS_CAMPAIGN {
        let (campaign, _) = campaign_of_subject(subject_id).ok_or(GoogleError::InvalidCampaign)?;
        return Ok(normalize_campaign_field(campaign, field, value)?);
    }
    if matches!(
        kind,
        KIND_ADS_BID | KIND_ADS_EXCLUSION | KIND_ADS_NEGATIVE_TERM
    ) {
        return Ok(crate::tuning::normalized(field, value)?);
    }
    if kind == timada_proposals::KIND_ADS_ADDRESS {
        return Ok(crate::campaigns::address::normalized(value)?);
    }
    if crate::promotions::is_kind(kind) {
        return Ok(crate::promotions::normalized(field, value)?);
    }
    if crate::aliexpress::proposed::is_kind(kind) {
        return Ok(value.trim().to_owned());
    }
    if crate::replacements::proposed::is_kind(kind) {
        return Ok(crate::replacements::proposed::normalized(value));
    }
    if crate::shop_setup::is_kind(kind) {
        return crate::shop_setup::normalized(kind, field, value)
            .map_err(|why| Refusal::Setup(why.0));
    }
    if crate::market_proposals::is_kind(kind) {
        return crate::market_proposals::normalized(kind, field, value)
            .map_err(|why| Refusal::Setup(why.0));
    }
    if crate::translating::is_kind(kind) {
        return crate::translating::normalized(kind, subject_id, field, value)
            .map_err(|why| Refusal::Setup(why.0));
    }
    if crate::wording::is_kind(kind) {
        return crate::wording::normalized(kind, value).map_err(|why| Refusal::Setup(why.0));
    }
    if kind == timada_proposals::KIND_STUDY_LINK {
        return one_of(
            value,
            [timada_proposals::LINKED, timada_proposals::NOT_LINKED],
        );
    }
    if let Some(structure) = normalized_structure(kind, field, value) {
        return structure;
    }
    Ok(normalized_text(kind, field, value)?)
}

/// The ids a text names, a comma or a space apart: each once, in the ids'
/// own order, so two lists of the same categories read the same.
pub fn listed_ids(value: &str) -> Vec<&str> {
    let mut ids: Vec<&str> = value
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// One of two words, however it was typed.
fn one_of(value: &str, words: [&'static str; 2]) -> Result<String, Refusal> {
    let value = value.trim();
    words
        .into_iter()
        .find(|word| word.eq_ignore_ascii_case(value))
        .map(str::to_owned)
        .ok_or_else(|| ProposalError::InvalidChanges.into())
}

/// `value` as kept in a field that says where a product or a category
/// sits or whether it is still there; `None` for any other field.
fn normalized_structure(kind: &str, field: &str, value: &str) -> Option<Result<String, Refusal>> {
    let product = kind == KIND_PRODUCT;
    Some(match field {
        FIELD_CATEGORIES if product => {
            let ids = listed_ids(value);
            if ids.len() > timada_catalog::MAX_CATEGORIES_PER_PRODUCT {
                Err(CatalogError::TooManyCategories.into())
            } else {
                Ok(ids.join(", "))
            }
        }
        FIELD_REMOVED if product || kind == KIND_CATEGORY => one_of(value, [YES, NO]),
        _ if product && placed_variant(field).is_some() => {
            // Typed without its brackets is the same word.
            if value.trim().eq_ignore_ascii_case("removed") {
                Ok(VARIANT_REMOVED.to_owned())
            } else {
                one_of(value, [VARIANT_KEPT, VARIANT_REMOVED])
            }
        }
        // Empty takes the fact off the table.
        _ if product && attributed(field).is_some() => {
            let value = value.trim();
            if value.chars().count() > timada_catalog::MAX_ATTRIBUTE_VALUE_LEN {
                Err(CatalogError::InvalidAttribute.into())
            } else {
                Ok(value.to_owned())
            }
        }
        _ if product && described_picture(field).is_some() => {
            timada_catalog::normalize_alt(value).map_err(Refusal::from)
        }
        FIELD_PARENT if kind == KIND_CATEGORY => Ok(value.trim().to_owned()),
        FIELD_ADS if kind == KIND_CATEGORY => one_of(value, [ADS_SHOWN, ADS_KEPT_OUT]),
        FIELD_QUESTIONS if kind == KIND_CATEGORY => {
            timada_catalog::normalize_category_questions(&parse_questions(value))
                .map(|questions| questions_text(&questions))
                .map_err(Refusal::from)
        }
        _ => return None,
    })
}

fn normalized_text(kind: &str, field: &str, value: &str) -> Result<String, CatalogError> {
    let product = kind == KIND_PRODUCT;
    match field {
        FIELD_NAME if product => normalize_name(value),
        FIELD_NAME => normalize_category_name(value),
        FIELD_DESCRIPTION if product => normalize_description(value),
        FIELD_DESCRIPTION => normalize_category_description(value),
        FIELD_BODY => normalize_category_body(value),
        FIELD_META_TITLE => Ok(normalize_seo(value, "")?.0),
        FIELD_META_DESCRIPTION => Ok(normalize_seo("", value)?.1),
        _ if field == FIELD_PRICE || priced_variant(field).is_some() => {
            Ok(format_amount(parse_amount(value)?))
        }
        // Empty announces no reduction.
        _ if product && timada_proposals::is_compare_at(field) => match value.trim() {
            "" => Ok(String::new()),
            typed => Ok(format_amount(parse_amount(typed)?)),
        },
        _ => Ok(value.trim().to_owned()),
    }
}

/// What a proposal is about, as the shop holds it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    /// Its name, for the list.
    pub name: String,
    /// Each field of its kind with what it holds; a price as `19.90`, empty
    /// for none. A product has one more field per variant, its price.
    pub values: BTreeMap<String, String>,
    /// The currency its prices are in, once it has one.
    pub currency: Option<String>,
}

impl Subject {
    /// What `field` holds; `None` for a variant or a picture that is no
    /// longer there. A fact the product does not have holds nothing: it is
    /// there to be set.
    pub fn value(&self, field: &str) -> Option<&str> {
        match self.values.get(field) {
            Some(value) => Some(value.as_str()),
            None if attributed(field).is_some() => Some(""),
            None => None,
        }
    }

    fn of_product(product: &ProductState) -> Self {
        let mut values = BTreeMap::from([
            (FIELD_NAME.to_owned(), product.name.clone()),
            (FIELD_DESCRIPTION.to_owned(), product.description.clone()),
            (FIELD_META_TITLE.to_owned(), product.meta_title.clone()),
            (
                FIELD_META_DESCRIPTION.to_owned(),
                product.meta_description.clone(),
            ),
            (
                FIELD_PRICE.to_owned(),
                product
                    .price
                    .as_ref()
                    .map(|price| format_amount(price.amount_cents))
                    .unwrap_or_default(),
            ),
        ]);
        let compared = |cents: Option<u64>| cents.map(format_amount).unwrap_or_default();
        values.insert(
            timada_proposals::FIELD_COMPARE_AT.to_owned(),
            compared(product.compare_at_cents),
        );
        for variant in &product.variants {
            values.insert(
                variant_price_field(&variant.id),
                format_amount(variant.price.amount_cents),
            );
            values.insert(
                timada_proposals::variant_compare_at_field(&variant.id),
                compared(variant.compare_at_cents),
            );
            values.insert(variant_field(&variant.id), VARIANT_KEPT.to_owned());
        }
        for attribute in &product.attributes {
            values.insert(attribute_field(&attribute.name), attribute.value.clone());
        }
        for image in &product.images {
            values.insert(alt_field(&image.id), image.alt.clone());
        }
        let filed: Vec<&str> = product.categories.iter().map(String::as_str).collect();
        values.insert(FIELD_CATEGORIES.to_owned(), filed.join(", "));
        values.insert(FIELD_REMOVED.to_owned(), yes_or_no(product.is_archived()));
        Self {
            name: product.name.clone(),
            values,
            currency: product.currency().map(str::to_owned),
        }
    }

    fn of_category(category: &CategoryState) -> BTreeMap<String, String> {
        BTreeMap::from([
            (FIELD_NAME.to_owned(), category.name.clone()),
            (FIELD_DESCRIPTION.to_owned(), category.description.clone()),
            (FIELD_BODY.to_owned(), category.body.clone()),
            (FIELD_META_TITLE.to_owned(), category.meta_title.clone()),
            (
                FIELD_META_DESCRIPTION.to_owned(),
                category.meta_description.clone(),
            ),
            (
                FIELD_PARENT.to_owned(),
                category.parent_id.clone().unwrap_or_default(),
            ),
            (
                FIELD_ADS.to_owned(),
                if category.out_of_ads {
                    ADS_KEPT_OUT
                } else {
                    ADS_SHOWN
                }
                .to_owned(),
            ),
            (
                FIELD_QUESTIONS.to_owned(),
                questions_text(&category.questions),
            ),
            (FIELD_REMOVED.to_owned(), yes_or_no(category.archived)),
        ])
    }
}

fn yes_or_no(yes: bool) -> String {
    if yes { YES } else { NO }.to_owned()
}

/// The subject of a proposal of `kind` about `subject_id`, as the shop
/// holds it now; `None` when it is not there (deleted, or never was), or
/// when nothing applies the kind. For a category to create, the subject is
/// the category above it (none for an empty id), and the fields are those
/// of the category itself once `proposal_id`'s was created: empty before.
/// For a campaign, the subject is the shop's campaign of that kind, and
/// the fields its settings once it was created: empty before.
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
    proposal_id: Option<&str>,
) -> anyhow::Result<Option<Subject>> {
    let catalog = &Catalog::new(store.clone(), tenant_id);
    // Each kind's reading on the heap: preparing, approving and applying
    // all hold this future, and a thread's stack holds theirs.
    match kind {
        KIND_ADS_BID | KIND_ADS_EXCLUSION | KIND_ADS_NEGATIVE_TERM => {
            Box::pin(crate::tuning::subject(store, tenant_id, kind, subject_id)).await
        }
        timada_proposals::KIND_ADS_ADDRESS => {
            Box::pin(crate::campaigns::address::subject(
                store, tenant_id, subject_id,
            ))
            .await
        }
        kind if crate::promotions::is_kind(kind) => {
            Box::pin(crate::promotions::subject(
                store,
                tenant_id,
                kind,
                subject_id,
                proposal_id,
            ))
            .await
        }
        kind if crate::aliexpress::proposed::is_kind(kind) => {
            Box::pin(crate::aliexpress::proposed::subject(
                store, tenant_id, subject_id,
            ))
            .await
        }
        kind if crate::replacements::proposed::is_kind(kind) => {
            Box::pin(crate::replacements::proposed::subject(
                store, tenant_id, subject_id,
            ))
            .await
        }
        kind if crate::shop_setup::is_kind(kind) => {
            Box::pin(crate::shop_setup::subject(
                store,
                tenant_id,
                kind,
                subject_id,
                proposal_id,
            ))
            .await
        }
        kind if crate::market_proposals::is_kind(kind) => {
            Box::pin(crate::market_proposals::subject(
                store, tenant_id, kind, subject_id,
            ))
            .await
        }
        kind if crate::translating::is_kind(kind) => {
            Box::pin(crate::translating::subject(
                store, tenant_id, kind, subject_id,
            ))
            .await
        }
        kind if crate::wording::is_kind(kind) => {
            Box::pin(crate::wording::subject(
                store,
                tenant_id,
                kind,
                subject_id,
                proposal_id,
            ))
            .await
        }
        KIND_ADS_CAMPAIGN => {
            // One prepared before each country had its own names none:
            // it is about nothing any more.
            let Some((campaign, country)) = campaign_of_subject(subject_id) else {
                return Ok(None);
            };
            let fields = campaign_fields(campaign);
            let held = crate::campaigns::held(store, tenant_id, campaign, country).await?;
            Ok(Some(Subject {
                name: format!("{} · {country}", crate::campaigns::kind_label(campaign)),
                values: fields
                    .iter()
                    .map(|field| {
                        let value = held
                            .as_ref()
                            .map_or("", |campaign| campaign.setting(field))
                            .to_owned();
                        ((*field).to_owned(), value)
                    })
                    .collect(),
                currency: None,
            }))
        }
        // The study, while it is there: linked to this shop or not.
        timada_proposals::KIND_STUDY_LINK => Ok(timada_research::Command(store.clone())
            .load_study(subject_id)
            .await?
            .filter(|study| !study.deleted)
            .map(|study| Subject {
                values: BTreeMap::from([(
                    timada_proposals::FIELD_LINK.to_owned(),
                    if study.shop.as_deref() == Some(tenant_id) {
                        timada_proposals::LINKED
                    } else {
                        timada_proposals::NOT_LINKED
                    }
                    .to_owned(),
                )]),
                name: study.name,
                currency: None,
            })),
        KIND_PRODUCT => Ok(catalog
            .load_product(subject_id)
            .await?
            .as_ref()
            .map(Subject::of_product)),
        KIND_CATEGORY => Ok(catalog
            .load_category(subject_id)
            .await?
            .map(|category| Subject {
                name: category.name.clone(),
                values: Subject::of_category(&category),
                currency: None,
            })),
        KIND_NEW_CATEGORY => {
            let name = if subject_id.is_empty() {
                TOP_LEVEL.to_owned()
            } else {
                match catalog.load_category(subject_id).await? {
                    Some(parent) if !parent.archived => parent.name,
                    _ => return Ok(None),
                }
            };
            let created = match proposal_id {
                Some(proposal_id) => {
                    catalog
                        .load_category(&proposed_category_id(proposal_id))
                        .await?
                }
                None => None,
            };
            let held = created.as_ref().map(Subject::of_category);
            let values = NEW_CATEGORY_FIELDS
                .iter()
                .map(|field| {
                    let value = held
                        .as_ref()
                        .and_then(|held| held.get(*field).cloned())
                        .unwrap_or_default();
                    ((*field).to_owned(), value)
                })
                .collect();
            Ok(Some(Subject {
                name,
                values,
                currency: None,
            }))
        }
        _ => Ok(None),
    }
}

/// Whether a proposal's changes can still be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// Every field holds what the proposal was prepared against, or what it
    /// would write already (a change made in part, or by another node).
    Current,
    /// `field` holds `found`, which is neither: someone changed it since.
    OutOfDate { field: String, found: String },
}

/// Where `changes` stand against what the subject holds.
pub fn standing(subject: &Subject, changes: &[Change]) -> Standing {
    for change in changes {
        let held = subject.value(&change.field).unwrap_or(REMOVED);
        if held != change.before && held != change.after {
            return Standing::OutOfDate {
                field: change.field.clone(),
                found: held.to_owned(),
            };
        }
    }
    Standing::Current
}

/// Why a proposal was not prepared or not approved, for the member.
#[derive(Debug)]
pub enum Refusal {
    /// Nothing applies this kind of change yet.
    NoApplier,
    /// What the proposal is about is not there.
    SubjectMissing,
    /// What the proposal is about changed since it was prepared.
    OutOfDate,
    /// An offer to create says no last day.
    OfferWithoutEnd,
    /// The shop would not take the import.
    Import(crate::aliexpress::proposed::NoImport),
    /// The shop would not take what a proposal says of its name, its
    /// return terms, a shipping method or a page: why, in a sentence.
    Setup(String),
    Catalog(CatalogError),
    Google(GoogleError),
    Discount(DiscountError),
    Proposal(ProposalError),
    Other(anyhow::Error),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoApplier => f.write_str("nothing applies this kind of change yet"),
            Self::SubjectMissing => f.write_str("what the proposal is about is not there"),
            Self::OutOfDate => {
                f.write_str("what the proposal is about changed since it was prepared")
            }
            Self::OfferWithoutEnd => f.write_str("an offer says its last day"),
            Self::Import(no) => no.fmt(f),
            Self::Setup(why) => f.write_str(why),
            Self::Catalog(err) => err.fmt(f),
            Self::Google(err) => err.fmt(f),
            Self::Discount(err) => err.fmt(f),
            Self::Proposal(err) => err.fmt(f),
            Self::Other(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<CatalogError> for Refusal {
    fn from(err: CatalogError) -> Self {
        Self::Catalog(err)
    }
}

impl From<DiscountError> for Refusal {
    fn from(err: DiscountError) -> Self {
        match err {
            DiscountError::Other(err) => Self::Other(err),
            err => Self::Discount(err),
        }
    }
}

impl From<GoogleError> for Refusal {
    fn from(err: GoogleError) -> Self {
        Self::Google(err)
    }
}

impl From<ProposalError> for Refusal {
    fn from(err: ProposalError) -> Self {
        Self::Proposal(err)
    }
}

impl From<anyhow::Error> for Refusal {
    fn from(err: anyhow::Error) -> Self {
        Self::Other(err)
    }
}

impl Refusal {
    /// A stable code for a page to carry in a URL; `None` for an
    /// infrastructure failure.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::NoApplier => Some("proposal_no_applier"),
            Self::SubjectMissing => Some("proposal_subject_missing"),
            Self::OutOfDate => Some("proposal_out_of_date"),
            Self::OfferWithoutEnd => Some("proposal_offer_without_end"),
            Self::Import(no) => Some(no.code()),
            Self::Setup(_) => ProposalError::InvalidChanges.code(),
            Self::Catalog(err) => err.code(),
            Self::Google(err) => err.code(),
            Self::Discount(err) => Some(crate::app::t::slug::discounts::error_code(err)),
            Self::Proposal(err) => err.code(),
            Self::Other(_) => None,
        }
    }
}

/// A change to prepare, as whoever prepares it gives it: the values the
/// fields would take, not yet normalized, and nothing of what they hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub kind: String,
    pub subject_id: String,
    /// Each field with the value it would take.
    pub values: Vec<(String, String)>,
    pub reason: String,
    pub source: String,
    /// Unix seconds; `None` for the default.
    pub valid_until: Option<u64>,
    /// The batch it is prepared in, with the others of one call; `None`
    /// for one prepared alone.
    pub batch_id: Option<String>,
    /// What a person should see before approving it, a sentence each.
    pub warnings: Vec<String>,
    /// What it says beside its changes: a label, its value.
    pub facts: Vec<(String, String)>,
    /// What the list calls its subject, when the shop does not hold its
    /// name (an item still at the supplier).
    pub name: Option<String>,
}

/// What the values of a proposal must say together, over what each says
/// alone: a campaign's settings make a campaign (a bid within its budget,
/// nothing a campaign needs left empty), and one is created, never changed.
fn whole(kind: &str, subject_id: &str, changes: &[Change]) -> Result<(), Refusal> {
    if kind != KIND_ADS_CAMPAIGN {
        return Ok(());
    }
    if changes.iter().any(|change| !change.before.is_empty()) {
        return Err(GoogleError::CampaignExists.into());
    }
    let (campaign, country) =
        campaign_of_subject(subject_id).ok_or(GoogleError::InvalidCampaign)?;
    let plan = plan_of(
        campaign,
        changes
            .iter()
            .map(|change| (change.field.as_str(), change.after.as_str())),
    )?;
    // The country is the one it was prepared for: another has its own.
    if plan.country != country {
        return Err(GoogleError::InvalidCountry.into());
    }
    Ok(())
}

/// Whether the shop would take where `changes` put a product or a
/// category: each category named is one of the shop's and still there, a
/// category does not go under itself or below itself, and nothing retired
/// is brought back. What the commands would refuse once approved, said
/// while the proposal is prepared, and again when it is approved with
/// what the member typed.
async fn placed(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
    changes: &[Change],
) -> Result<(), Refusal> {
    if kind != KIND_PRODUCT && kind != KIND_CATEGORY {
        return Ok(());
    }
    let catalog = Catalog::new(store.clone(), tenant_id);
    let live = async |id: &str| -> Result<(), Refusal> {
        match catalog.load_category(id).await? {
            None => Err(CatalogError::CategoryNotFound.into()),
            Some(category) if category.archived => Err(CatalogError::CategoryArchived.into()),
            Some(_) => Ok(()),
        }
    };
    // A fact more than its table holds is refused before anyone reads it.
    if kind == KIND_PRODUCT
        && changes
            .iter()
            .any(|change| attributed(&change.field).is_some() && change.before.is_empty())
    {
        let held = catalog
            .load_product(subject_id)
            .await?
            .map_or(0, |product| product.attributes.len());
        let (mut added, mut removed) = (0, 0);
        for change in changes.iter().filter(|c| attributed(&c.field).is_some()) {
            match (change.before.is_empty(), change.after.is_empty()) {
                (true, false) => added += 1,
                (false, true) => removed += 1,
                _ => {}
            }
        }
        if held + added > timada_catalog::MAX_ATTRIBUTES + removed {
            return Err(CatalogError::TooManyAttributes.into());
        }
    }
    for change in changes {
        match change.field.as_str() {
            FIELD_REMOVED if change.after != YES => {
                return Err(if kind == KIND_PRODUCT {
                    CatalogError::Archived
                } else {
                    CatalogError::CategoryArchived
                }
                .into());
            }
            FIELD_CATEGORIES if kind == KIND_PRODUCT => {
                let held = listed_ids(&change.before);
                for id in listed_ids(&change.after) {
                    // One it is filed under already may be archived by
                    // now: staying there is nothing new.
                    if !held.contains(&id) {
                        live(id).await?;
                    }
                }
            }
            FIELD_PARENT if kind == KIND_CATEGORY && !change.after.is_empty() => {
                let parent = change.after.as_str();
                live(parent).await?;
                let above = catalog.ancestors(parent).await?;
                if parent == subject_id || above.iter().any(|category| category.id == subject_id) {
                    return Err(CatalogError::CategoryCycle.into());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether the shop would take the prices `changes` show a reduction of
/// the product `product_id` against, as the command that writes one would
/// (`set_compare_at`): above the price, and at most the lowest the thing
/// was on sale at in the thirty days before its current price. Where the
/// same proposal changes that price too, both are read as they will stand
/// once it is written: a reduction the shop refuses is found before
/// anything is, and the new price never goes on sale without it. Asked
/// when a proposal is prepared, when it is approved with what the member
/// typed, and once more before it is applied.
async fn compared(
    catalog: &Catalog,
    product_id: &str,
    changes: &[Change],
) -> Result<(), CatalogError> {
    // The one shown already stays, as the command that writes it says.
    let asked: Vec<&Change> = changes
        .iter()
        .filter(|change| timada_proposals::is_compare_at(&change.field) && !change.after.is_empty())
        .filter(|change| change.after != change.before)
        .collect();
    if asked.is_empty() {
        return Ok(());
    }
    let Some(product) = catalog.load_product(product_id).await? else {
        return Err(CatalogError::NotFound);
    };
    for change in asked {
        let variant_id = timada_proposals::compared_variant(&change.field);
        let compare_at = parse_amount(&change.after)?;
        let price_field = match variant_id {
            Some(variant_id) => variant_price_field(variant_id),
            None => FIELD_PRICE.to_owned(),
        };
        let repriced = changes
            .iter()
            .find(|change| change.field == price_field)
            .map(|change| parse_amount(&change.after))
            .transpose()?;
        let price = match repriced {
            Some(price) => price,
            None => product
                .amount_of(variant_id)
                .ok_or(CatalogError::NotPriced)?,
        };
        if compare_at <= price {
            return Err(CatalogError::CompareAtNotAbove);
        }
        // The price it has already is no new one: restating it changes
        // nothing of what a reduction is measured from.
        let ceiling = product
            .compare_at_ceiling_once(variant_id, price, crate::auth::now())
            .ok_or(CatalogError::NoEarlierPrice)?;
        if compare_at > ceiling {
            return Err(CatalogError::CompareAtAboveEarlier);
        }
    }
    Ok(())
}

/// What the shop said a product costs, with what a margin needs beside it:
/// the VAT in a price, worked out for where the shop sells
/// ([`crate::margins`]), and what a sale costs the shop beyond the goods.
pub struct Costing {
    costs: timada_catalog::ProductCosts,
    pub currency: String,
    vat: crate::margins::PriceVat,
    /// Its kind of goods, for VAT.
    tax_category: String,
    /// Its goods reach a buyer in the EU from outside it: what a company
    /// with the Import One-Stop Shop taxes apart, by what each is worth.
    outside: bool,
    shop: Option<timada_catalog::ShopCosts>,
}

impl Costing {
    /// The costing of the product `product_id`; `None` when the shop said
    /// nothing of what it costs, or it has no price yet.
    pub async fn of(
        store: &Executor,
        tenant_id: &str,
        product_id: &str,
    ) -> anyhow::Result<Option<Self>> {
        let catalog = Catalog::new(store.clone(), tenant_id);
        let costs = catalog.load_product_costs(product_id).await?;
        if costs.is_empty() {
            return Ok(None);
        }
        let Some(product) = catalog.load_product(product_id).await? else {
            return Ok(None);
        };
        let Some(currency) = product.currency().map(str::to_owned) else {
            return Ok(None);
        };
        let Some(tenant) = timada_tenancy::Command(store.clone())
            .load_tenant(tenant_id)
            .await?
        else {
            return Ok(None);
        };
        let vat = crate::margins::PriceVat::of(store, &tenant).await?;
        // Where its goods leave from only counts for a company with the
        // Import One-Stop Shop: no other is asked whose item it is.
        let supplied = vat.profile.ioss_registered
            && timada_aliexpress::Command::new(store.clone(), tenant_id)
                .load_link_of_product(product_id)
                .await?
                .is_some();
        Ok(Some(Self {
            outside: costs.leaves_from_outside(supplied),
            costs,
            currency,
            vat,
            tax_category: product
                .tax_category
                .as_deref()
                .unwrap_or(timada_catalog::TAX_CATEGORY_STANDARD)
                .to_owned(),
            shop: catalog.load_sale_costs().await?.costs,
        }))
    }

    /// What selling one of the product (`variant_id` `None`) or of one of
    /// its variants at `price_cents` leaves; `None` when that one's cost
    /// is not known.
    pub fn margin(
        &self,
        variant_id: Option<&str>,
        price_cents: u64,
    ) -> Option<timada_catalog::Margin> {
        timada_catalog::Margin::of(
            price_cents,
            &self.currency,
            self.vat.rate_of(
                &self.tax_category,
                self.outside,
                price_cents,
                &self.currency,
            ),
            self.costs.unit_costs(variant_id),
            self.shop.as_ref(),
        )
    }
}

/// What a product's proposal says of the prices it would set, for the
/// person who answers it.
#[derive(Debug, Default)]
pub struct Priced {
    /// Each price at which a sale loses money.
    pub warnings: Vec<String>,
    /// What a sale leaves at each other price: a label, its value.
    pub facts: Vec<(String, String)>,
}

/// What `changes` to the prices of the product `product_id` come to, where
/// the shop said what the thing costs: a price at which a sale loses money
/// is a warning, what any other leaves a fact.
pub async fn priced(
    store: &Executor,
    tenant_id: &str,
    product_id: &str,
    changes: &[Change],
) -> anyhow::Result<Priced> {
    let mut says = Priced::default();
    let priced: Vec<(Option<&str>, &Change)> = changes
        .iter()
        .filter_map(|change| match priced_variant(&change.field) {
            Some(variant_id) => Some((Some(variant_id), change)),
            None if change.field == FIELD_PRICE => Some((None, change)),
            None => None,
        })
        .collect();
    if priced.is_empty() {
        return Ok(says);
    }
    let Some(costing) = Costing::of(store, tenant_id, product_id).await? else {
        return Ok(says);
    };
    let currency = costing.currency.as_str();
    for (variant_id, change) in priced {
        let Ok(price_cents) = parse_amount(&change.after) else {
            continue;
        };
        let Some(margin) = costing.margin(variant_id, price_cents) else {
            continue;
        };
        let left = format_amount(margin.margin_cents().unsigned_abs());
        let what = match variant_id {
            Some(variant_id) => format!("the variant {variant_id}"),
            None => "it".to_owned(),
        };
        if margin.margin_cents() < 0 {
            says.warnings.push(format!(
                "Below break-even: at {} {currency}, a sale of {what} loses {left} {currency} once its cost, its VAT, sending it and the payment fee are taken off.",
                change.after
            ));
        } else {
            says.facts.push((
                format!("What a sale of {what} leaves at {}", change.after),
                format!("{left} {currency}"),
            ));
        }
    }
    Ok(says)
}

/// Prepares `draft` in the shop `tenant_id` at `now` (unix seconds): reads
/// what the subject holds, which the proposal is recorded against, and
/// leaves out the fields that would not change. The new proposal's id.
pub async fn prepare(
    store: &Executor,
    tenant_id: &str,
    actor: &str,
    draft: Draft,
    now: u64,
) -> Result<String, Refusal> {
    let (id, _) = prepare_marked(store, tenant_id, actor, draft, now).await?;
    Ok(id)
}

/// [`prepare`], and what the new proposal is marked with for the person
/// who answers it.
pub async fn prepare_marked(
    store: &Executor,
    tenant_id: &str,
    actor: &str,
    draft: Draft,
    now: u64,
) -> Result<(String, Vec<String>), Refusal> {
    if permissions_of(&draft.kind).is_none() {
        return Err(Refusal::NoApplier);
    }
    let held = if draft.kind == timada_proposals::KIND_WORDS {
        // The words it is about are the ones it names.
        let terms = crate::wording::terms_of(draft.values.iter().map(|(field, _)| field.as_str()));
        crate::wording::words_subject(store, tenant_id, &draft.subject_id, &terms).await?
    } else {
        subject(store, tenant_id, &draft.kind, &draft.subject_id, None).await?
    }
    .ok_or(Refusal::SubjectMissing)?;
    let mut changes = Vec::with_capacity(draft.values.len());
    for (field, after) in draft.values {
        let before = held
            .value(&field)
            .ok_or(ProposalError::InvalidChanges)?
            .to_owned();
        let after = normalized(&draft.kind, &draft.subject_id, &field, &after)?;
        changes.push(Change {
            field,
            before,
            after,
        });
    }
    whole(&draft.kind, &draft.subject_id, &changes)?;
    if crate::shop_setup::is_kind(&draft.kind) {
        crate::shop_setup::whole(&draft.kind, &held, &changes)
            .map_err(|why| Refusal::Setup(why.0))?;
    }
    if crate::market_proposals::is_kind(&draft.kind) {
        crate::market_proposals::whole(&draft.kind, &held, &changes)
            .map_err(|why| Refusal::Setup(why.0))?;
        // Off the stack, which every kind's checks share.
        Box::pin(crate::market_proposals::check(
            store,
            tenant_id,
            &draft.kind,
            &draft.subject_id,
            &held,
            &changes,
        ))
        .await?
        .map_err(|why| Refusal::Setup(why.0))?;
    }
    if crate::translating::is_kind(&draft.kind) {
        crate::translating::whole(&draft.kind, &draft.subject_id, &held, &changes)
            .map_err(|why| Refusal::Setup(why.0))?;
    }
    placed(store, tenant_id, &draft.kind, &draft.subject_id, &changes).await?;
    if draft.kind == KIND_PRODUCT {
        let catalog = Catalog::new(store.clone(), tenant_id);
        Box::pin(compared(&catalog, &draft.subject_id, &changes)).await?;
    }
    if crate::promotions::is_kind(&draft.kind) {
        crate::promotions::check(
            store,
            tenant_id,
            &draft.kind,
            &draft.subject_id,
            &held,
            &changes,
        )
        .await?;
    }
    if crate::aliexpress::proposed::is_kind(&draft.kind) {
        crate::aliexpress::proposed::check(store, tenant_id, &draft.subject_id, &changes).await?;
    }
    let (mut warnings, mut facts) = (draft.warnings, draft.facts);
    if crate::replacements::proposed::is_kind(&draft.kind) {
        // What each choice is called and costs, for the person who answers.
        // Kept off the stack, which every kind's checks share.
        facts.extend(
            Box::pin(crate::replacements::proposed::check(
                store,
                tenant_id,
                &draft.subject_id,
                &held,
                &changes,
            ))
            .await?,
        );
    }
    if draft.kind == KIND_PRODUCT {
        let says = priced(store, tenant_id, &draft.subject_id, &changes).await?;
        warnings.extend(says.warnings);
        facts.extend(says.facts);
    }
    if crate::market_proposals::is_kind(&draft.kind) {
        // First: a proposal keeps so many facts, and this one it is held to.
        if let Some(said) = crate::market_proposals::said_in(&draft.kind, &held, &changes) {
            facts.insert(0, said);
        }
        warnings.extend(
            Box::pin(crate::market_proposals::marks(
                store,
                tenant_id,
                &draft.kind,
                &held,
                &changes,
            ))
            .await?,
        );
    }
    let id = Proposals::new(store.clone(), tenant_id)
        .prepare(
            actor,
            Prepare {
                kind: draft.kind,
                subject_id: draft.subject_id,
                subject_name: draft.name.unwrap_or(held.name),
                changes,
                reason: draft.reason,
                source: draft.source,
                valid_until: draft.valid_until,
                batch_id: draft.batch_id,
                warnings: warnings.clone(),
                facts: facts
                    .into_iter()
                    .map(|(label, value)| Fact { label, value })
                    .collect(),
            },
            now,
        )
        .await?;
    Ok((id, warnings))
}

/// Says yes, for `actor`, to the proposal `proposal_id` of the shop
/// `tenant_id` at `now`, with the values the member changed. A proposal
/// whose subject changed since it was prepared is ended as out of date
/// instead, and the member told. The change itself is made after, by
/// [`apply::subscription`].
pub async fn approve(
    store: &Executor,
    tenant_id: &str,
    actor: &str,
    proposal: &ProposalState,
    edits: Vec<(String, String)>,
    now: u64,
) -> Result<(), Refusal> {
    if permissions_of(&proposal.kind).is_none() {
        return Err(Refusal::NoApplier);
    }
    if proposal.status != ProposalStatus::Waiting {
        return Err(ProposalError::NotWaiting.into());
    }
    let mut changes: Vec<Change> = Vec::with_capacity(proposal.changes.len());
    let mut normalized_edits = Vec::with_capacity(edits.len());
    for change in &proposal.changes {
        let mut change = change.clone();
        if let Some((_, after)) = edits.iter().find(|(field, _)| field == &change.field) {
            change.after = normalized(&proposal.kind, &proposal.subject_id, &change.field, after)?;
            normalized_edits.push((change.field.clone(), change.after.clone()));
        }
        changes.push(change);
    }
    whole(&proposal.kind, &proposal.subject_id, &changes)?;
    placed(
        store,
        tenant_id,
        &proposal.kind,
        &proposal.subject_id,
        &changes,
    )
    .await?;
    let proposals = Proposals::new(store.clone(), tenant_id);
    let held = subject(
        store,
        tenant_id,
        &proposal.kind,
        &proposal.subject_id,
        Some(&proposal.id),
    )
    .await?;
    let stale = match &held {
        None => Some((changes[0].field.clone(), REMOVED.to_owned())),
        Some(held) => match standing(held, &changes) {
            Standing::Current => crate::market_proposals::currency_moved(proposal, held, &changes)
                .map(|found| (crate::shop_setup::SHIPPING_CURRENCY.to_owned(), found)),
            Standing::OutOfDate { field, found } => Some((field, found)),
        },
    };
    if let Some((field, found)) = stale {
        proposals
            .record_out_of_date(actor, &proposal.id, &field, &found)
            .await?;
        return Err(Refusal::OutOfDate);
    }
    if proposal.kind == KIND_PRODUCT {
        let catalog = Catalog::new(store.clone(), tenant_id);
        Box::pin(compared(&catalog, &proposal.subject_id, &changes)).await?;
    }
    if let Some(held) = held
        .as_ref()
        .filter(|_| crate::shop_setup::is_kind(&proposal.kind))
    {
        crate::shop_setup::whole(&proposal.kind, held, &changes)
            .map_err(|why| Refusal::Setup(why.0))?;
    }
    if let Some(held) = held
        .as_ref()
        .filter(|_| crate::market_proposals::is_kind(&proposal.kind))
    {
        crate::market_proposals::whole(&proposal.kind, held, &changes)
            .map_err(|why| Refusal::Setup(why.0))?;
        Box::pin(crate::market_proposals::check(
            store,
            tenant_id,
            &proposal.kind,
            &proposal.subject_id,
            held,
            &changes,
        ))
        .await?
        .map_err(|why| Refusal::Setup(why.0))?;
    }
    if let Some(held) = held
        .as_ref()
        .filter(|_| crate::translating::is_kind(&proposal.kind))
    {
        crate::translating::whole(&proposal.kind, &proposal.subject_id, held, &changes)
            .map_err(|why| Refusal::Setup(why.0))?;
    }
    if crate::aliexpress::proposed::is_kind(&proposal.kind) {
        crate::aliexpress::proposed::check(store, tenant_id, &proposal.subject_id, &changes)
            .await?;
    }
    if let Some(held) = held
        .as_ref()
        .filter(|_| crate::replacements::proposed::is_kind(&proposal.kind))
    {
        Box::pin(crate::replacements::proposed::check(
            store,
            tenant_id,
            &proposal.subject_id,
            held,
            &changes,
        ))
        .await?;
    }
    if let Some(held) = held
        .as_ref()
        .filter(|_| crate::promotions::is_kind(&proposal.kind))
    {
        crate::promotions::check(
            store,
            tenant_id,
            &proposal.kind,
            &proposal.subject_id,
            held,
            &changes,
        )
        .await?;
    }
    if proposal.kind == timada_proposals::KIND_ADS_ADDRESS {
        // What the ad would be led to is the shop's, not the campaign's:
        // it may have moved while the campaign held the same.
        for change in &changes {
            let edited = proposal
                .change(&change.field)
                .is_some_and(|prepared| prepared.after != change.after);
            let moved = Box::pin(crate::campaigns::address::moved_since(
                store,
                tenant_id,
                &proposal.subject_id,
                &change.after,
                edited,
            ))
            .await?;
            if let Some(today) = moved {
                proposals
                    .record_out_of_date(actor, &proposal.id, &change.field, &today)
                    .await?;
                return Err(Refusal::OutOfDate);
            }
        }
    }
    proposals
        .approve(actor, &proposal.id, normalized_edits, now)
        .await?;
    Ok(())
}
