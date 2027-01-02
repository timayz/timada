//! Write side: the command gateway and the strict write models it loads.
//!
//! Every write model folds *all* events of its aggregate (`strict()`), so the
//! version it observes, and `write()` sends as `original_version`, never goes
//! stale. None of them is snapshotted: a product stream is a handful of events.

mod attribute;
mod best_sellers;
mod categorize;
mod category;
mod category_slug_index;
mod cost;
mod country_cost;
mod create;
mod delivery;
mod edit;
mod feed;
mod feed_address;
mod image;
mod lifecycle;
mod listing_filters;
mod market;
mod option;
mod ordered;
mod product_ads;
mod release;
mod sku_index;
mod slug_index;
mod stock;
mod translation;
mod variant;
mod word;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Deref;

pub use best_sellers::*;
pub use category::*;
pub use cost::*;
pub use country_cost::*;
pub use create::*;
pub use delivery::*;
pub use feed::*;
pub use feed_address::*;
pub use image::*;
pub use listing_filters::*;
pub use market::*;
pub use option::*;
pub use ordered::*;
pub use product_ads::*;
pub use stock::*;
pub use translation::*;
pub use variant::*;
pub use word::*;

use evento::{Executor, Projection, metadata::Event};

use crate::aggregator::category::{
    AllowedInAds as CategoryAllowedInAds, KeptOutOfAds as CategoryKeptOutOfAds,
    Published as CategoryPublished, Unpublished as CategoryUnpublished,
};
use crate::aggregator::category::{
    Archived as CategoryArchived, BodyWritten as CategoryBodyWritten,
    Claimed as CategorySlugClaimed, Created as CategoryCreated, Described as CategoryDescribed,
    HiddenFromMenu as CategoryHiddenFromMenu, Moved as CategoryMoved,
    Positioned as CategoryPositioned, ProductsPinned as CategoryProductsPinned,
    QuestionsSet as CategoryQuestionsSet, Released as CategorySlugReleased,
    Renamed as CategoryRenamed, SeoSet as CategorySeoSet, ShownInMenu as CategoryShownInMenu,
};
use crate::aggregator::sku::{Claimed as SkuClaimed, Released as SkuReleased};
use crate::aggregator::{
    AdsAllowed, AdsExcluded, AiWritingDeclared, Archived, AttributeRemoved, AttributeSet,
    Categorized, Claimed, Classified, CompareAtSet, Created, Deleted, DeliveryDaysSet, Described,
    FeedLabelsSet, FeedListingSet, Identified, ImageAdded, ImageAltChanged, ImageRemoved,
    ImagesReordered, MainCategorySet, OptionDefined, OptionHidden, OptionKindSet, OptionLabelled,
    OptionRemoved, OptionRenamed, OptionShown, OptionValueLabelled, OptionValuesChanged, Priced,
    Published, Released, Renamed, SeoSet, TaxCategorySet, Uncategorized, Unpublished,
    VariantCompareAtSet, VariantDefined, VariantIdentified, VariantImaged, VariantPriced,
    VariantRemoved, VariantSkuChanged, VariantsRepriced,
};
use crate::error::CatalogError;
use crate::value_object::{
    DeliveryDays, FEED_LABELS, MAX_CATEGORY_DEPTH, OptionSelection, PriceTrail, category_slug_id,
    format_money, product_sku_id, product_slug_id, sku_key,
};
use timada_core::{FormerSlug, Picture, leave_slug};

/// How many times a claim or a release reads its index entry again after
/// losing a race for it.
const CLAIM_ATTEMPTS: usize = 3;

/// The command gateway. Cheap to clone when `E` is.
pub struct Command<E: Executor> {
    executor: E,
    tenant: String,
}

impl<E: Executor> Command<E> {
    /// The gateway of one tenant: every stream it writes, loads or reads is
    /// that tenant's. `tenant` must not be empty (the default tenant holds
    /// the platform's own streams).
    pub fn new(executor: E, tenant: impl Into<String>) -> Self {
        let tenant = tenant.into();
        debug_assert!(!tenant.is_empty(), "a tenant gateway needs a tenant");
        Self { executor, tenant }
    }

    /// A gateway naming no tenant: for a store that is one tenant's already
    /// (a storefront's connection, which the store API serves in its key's
    /// tenant whatever its requests name). Every call then acts in the
    /// default tenant, which that store maps to its own.
    pub fn unscoped(executor: E) -> Self {
        Self {
            executor,
            tenant: String::new(),
        }
    }

    /// The tenant every call acts in.
    pub fn tenant(&self) -> &str {
        &self.tenant
    }

    /// The store the tenant's streams live in.
    pub fn executor(&self) -> &E {
        &self.executor
    }
}

impl<E: Executor> Deref for Command<E> {
    type Target = E;

    fn deref(&self) -> &Self::Target {
        &self.executor
    }
}

// =============================================================================
// Product
// =============================================================================

/// Where a product stands: a draft is being prepared, a published one is on
/// sale, an archived one is gone for good.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProductStatus {
    #[default]
    Draft,
    Published,
    Archived,
}

impl ProductStatus {
    /// Every status, in the order a filter lists them.
    pub const ALL: [Self; 3] = [Self::Published, Self::Draft, Self::Archived];

    /// The value stored in the read models.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Published => "published",
            Self::Archived => "archived",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "draft" => Some(Self::Draft),
            "published" => Some(Self::Published),
            "archived" => Some(Self::Archived),
            _ => None,
        }
    }
}

impl fmt::Display for ProductStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A picture of a product. The bytes live outside the store, in the two
/// renditions `picture` describes, named after `id`
/// ([`Picture::file`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductImage {
    pub id: String,
    pub picture: Picture,
    pub alt: String,
}

/// A way a product varies, and the values it takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductOption {
    pub id: String,
    pub name: String,
    pub values: Vec<String>,
    /// What a shopper reads instead of the name, when the merchant set one.
    pub label: Option<String>,
    /// What a shopper reads instead of a value, for the values the merchant
    /// labelled.
    pub value_labels: BTreeMap<String, String>,
    /// The one value on sale, when the merchant hid the option from shoppers.
    pub fixed_value: Option<String>,
    /// What it is to a feed and to search engines
    /// ([`OPTION_KINDS`](crate::OPTION_KINDS)), when it is one of them.
    pub kind: Option<String>,
}

impl ProductOption {
    /// Whether shoppers do not get to choose it.
    pub fn is_hidden(&self) -> bool {
        self.fixed_value.is_some()
    }

    /// What a shopper reads for the option: its label, else its name.
    pub fn display_name(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }

    /// What a shopper reads for one of its values: the value's label, else
    /// the value.
    pub fn display_value<'a>(&'a self, value: &'a str) -> &'a str {
        self.value_labels.get(value).map_or(value, String::as_str)
    }
}

/// One combination of the options, with its own price: what a shopper buys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductVariant {
    pub id: String,
    /// A value for every option of the product, in the options' order.
    pub selections: Vec<OptionSelection>,
    pub sku: Option<String>,
    pub price: Price,
    /// One of the product's pictures, shown when this variant is picked.
    pub image_id: Option<String>,
    /// The number under its barcode.
    pub gtin: Option<String>,
    /// Its maker's own number for it.
    pub mpn: Option<String>,
    /// The price a reduction is announced against, as the merchant set it;
    /// [`ProductState::compare_at`] is what a shopper is shown.
    pub compare_at_cents: Option<u64>,
    /// What it was on sale at, for a reduction to be measured from.
    pub price_trail: PriceTrail,
}

impl ProductVariant {
    /// Whether this variant is the one those selections name, whatever
    /// order they come in.
    pub fn matches(&self, selections: &[OptionSelection]) -> bool {
        self.selections.len() == selections.len()
            && self.selections.iter().all(|mine| selections.contains(mine))
    }

    /// The value it takes for an option, if it names one.
    pub fn value_of(&self, option_id: &str) -> Option<&str> {
        self.selections
            .iter()
            .find(|s| s.option_id == option_id)
            .map(|s| s.value.as_str())
    }
}

/// A fact about a product, for the table beside its description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductAttribute {
    pub name: String,
    pub value: String,
}

/// A price: minor units of a currency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Price {
    pub amount_cents: u64,
    pub currency: String,
}

impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_money(self.amount_cents, &self.currency))
    }
}

#[evento::projection(id = id, name = "timada-catalog/ProductState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ProductState {
    pub id: String,
    pub slug: String,
    /// The slugs it went by before a rename, oldest first: an old address
    /// is answered with a redirect to the new one.
    pub former_slugs: Vec<FormerSlug>,
    pub name: String,
    pub description: String,
    /// The title search engines show; empty for the name.
    pub meta_title: String,
    /// The description search engines show; empty for the start of the
    /// description.
    pub meta_description: String,
    pub price: Option<Price>,
    /// The price a reduction of a product sold as is is announced against,
    /// as the merchant set it; [`compare_at`](Self::compare_at) is what a
    /// shopper is shown.
    pub compare_at_cents: Option<u64>,
    /// What a product sold as is was on sale at, for a reduction to be
    /// measured from.
    pub price_trail: PriceTrail,
    pub status: ProductStatus,
    /// Gone for good: archived, and its rows dropped from every listing. The
    /// state still says what it was (its pictures, for one), for whoever
    /// cleans up after it.
    pub deleted: bool,
    /// The categories it belongs to, by id.
    pub categories: BTreeSet<String>,
    /// The same, in the order it was filed under them.
    pub filed: Vec<String>,
    /// The one the merchant picked as its main category, while the product
    /// is filed under it.
    pub main_category: Option<String>,
    /// Its pictures, in the order they are shown; the first is the one a
    /// listing uses.
    pub images: Vec<ProductImage>,
    /// The ways it varies, in the order a page shows the menus.
    pub options: Vec<ProductOption>,
    /// Its combinations, each with its own price; a hidden option leaves some
    /// off sale ([`sold_variants`](Self::sold_variants)).
    pub variants: Vec<ProductVariant>,
    /// The facts in its table, in the order they were set.
    pub attributes: Vec<ProductAttribute>,
    /// What kind of goods it is for VAT; `None` is `standard`.
    pub tax_category: Option<String>,
    /// How long delivery takes; `None` is the shop's default.
    pub delivery_days: Option<DeliveryDays>,
    /// Who makes it.
    pub brand: Option<String>,
    /// The number under the barcode of a product sold as is; a variant has
    /// its own.
    pub gtin: Option<String>,
    /// Its maker's own number for a product sold as is; a variant has its
    /// own.
    pub mpn: Option<String>,
    /// It truly has no GTIN and no part number, and a feed says so.
    pub no_identifier: bool,
    /// Its category in Google's product taxonomy: a number or a path.
    pub google_category: Option<String>,
    /// The ages it is made for ([`AGE_GROUPS`](crate::AGE_GROUPS)).
    pub age_group: Option<String>,
    /// Whom it is made for ([`GENDERS`](crate::GENDERS)).
    pub gender: Option<String>,
    /// What a merchant groups it by in ad campaigns; empty where there is
    /// no label.
    pub feed_labels: [String; FEED_LABELS],
    /// Its name changed since it was created: an imported product that
    /// was never renamed still goes by the title its supplier gave it.
    pub renamed: bool,
    /// A machine wrote its name.
    pub ai_title: bool,
    /// A machine wrote its description.
    pub ai_description: bool,
    /// Campaigns leave it out, whatever its category.
    pub out_of_ads: bool,
    /// The merchant took it out of the shopping feed.
    pub off_feed: bool,
    pub created_by: String,
    /// Unix seconds of `Created`.
    pub created_at: u64,
    /// Unix seconds of the last event.
    pub updated_at: u64,
}

impl ProductState {
    /// What kind of goods it is for VAT, `standard` unless told otherwise.
    pub fn tax_category(&self) -> &str {
        self.tax_category
            .as_deref()
            .unwrap_or(crate::TAX_CATEGORY_STANDARD)
    }

    pub fn is_published(&self) -> bool {
        self.status == ProductStatus::Published
    }

    /// Whether it takes no more edits: archived, or deleted (which archives
    /// it too).
    pub fn is_archived(&self) -> bool {
        self.status == ProductStatus::Archived
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted
    }

    /// Whether the product still goes by `slug`: live, and that is its slug.
    pub fn holds_slug(&self, slug: &str) -> bool {
        !self.is_archived() && self.slug == slug
    }

    /// Whether one of its variants still goes by stock code `sku`, in any
    /// case: the product is live and the variant is there with that code.
    pub fn holds_sku(&self, variant_id: &str, sku: &str) -> bool {
        !self.is_archived()
            && self
                .variant(variant_id)
                .and_then(|variant| variant.sku.as_deref())
                .is_some_and(|held| sku_key(held) == sku_key(sku))
    }

    /// The currency everything about this product is priced in, once
    /// anything is: its own price, else its first variant's.
    pub fn currency(&self) -> Option<&str> {
        self.price
            .as_ref()
            .map(|price| price.currency.as_str())
            .or_else(|| self.variants.first().map(|v| v.price.currency.as_str()))
    }

    /// What the product (`variant_id` `None`) or one of its variants costs.
    pub fn amount_of(&self, variant_id: Option<&str>) -> Option<u64> {
        match variant_id {
            Some(variant_id) => self.variant(variant_id).map(|v| v.price.amount_cents),
            None => self.price.as_ref().map(|price| price.amount_cents),
        }
    }

    /// The price struck through beside that of the product (`variant_id`
    /// `None`) or of one of its variants: the one the merchant set, while
    /// it is above the price.
    pub fn compare_at(&self, variant_id: Option<&str>) -> Option<u64> {
        let set = match variant_id {
            Some(variant_id) => self.variant(variant_id)?.compare_at_cents,
            None => self.compare_at_cents,
        }?;
        (set > self.amount_of(variant_id)?).then_some(set)
    }

    /// The most a reduction on the product (`variant_id` `None`) or on one
    /// of its variants may be measured from: the lowest it was on sale at
    /// in the thirty days before its current price. `None` when it was on
    /// sale at nothing else over those days.
    pub fn compare_at_ceiling(&self, variant_id: Option<&str>) -> Option<u64> {
        self.price_trail_of(variant_id)?.lowest_before_current()
    }

    /// [`compare_at_ceiling`](Self::compare_at_ceiling) once the thing costs
    /// `amount_cents` from `at` (unix seconds) on: what
    /// [`set_compare_at`](super::Command::set_compare_at) would say of a
    /// reduction that comes with a new price, asked before that price is
    /// written. A price nobody can pay yet (the product is off sale) leaves
    /// no trace.
    pub fn compare_at_ceiling_once(
        &self,
        variant_id: Option<&str>,
        amount_cents: u64,
        at: u64,
    ) -> Option<u64> {
        let trail = self.price_trail_of(variant_id)?;
        if self.is_published() {
            trail.lowest_before(amount_cents, at)
        } else {
            trail.lowest_before_current()
        }
    }

    /// Unix seconds since when the product (`variant_id` `None`) or one of
    /// its variants has been on sale, as far back as what it cost is kept;
    /// `None` for one nobody could ever pay.
    pub fn on_sale_since(&self, variant_id: Option<&str>) -> Option<u64> {
        self.price_trail_of(variant_id)?
            .points()
            .iter()
            .find(|point| point.amount_cents.is_some())
            .map(|point| point.at)
    }

    fn price_trail_of(&self, variant_id: Option<&str>) -> Option<&PriceTrail> {
        Some(match variant_id {
            Some(variant_id) => &self.variant(variant_id)?.price_trail,
            None => &self.price_trail,
        })
    }

    /// Notes what everything it sells is on sale at from `at` on, or that
    /// it is off sale: a draft's prices are nobody's to pay.
    fn trail_prices(&mut self, at: u64) {
        let on_sale = self.is_published();
        let own = self.price.as_ref().map(|price| price.amount_cents);
        self.price_trail.record(at, own.filter(|_| on_sale));
        for variant in &mut self.variants {
            let amount = variant.price.amount_cents;
            variant.price_trail.record(at, on_sale.then_some(amount));
        }
        self.drop_stale_compare_at();
    }

    /// A price that caught up with the one it was compared with is no
    /// reduction any more: the comparison goes, and does not come back if
    /// the price later drops again (that would be another reduction,
    /// measured from other prices).
    fn drop_stale_compare_at(&mut self) {
        let own = self.price.as_ref().map(|price| price.amount_cents);
        if self
            .compare_at_cents
            .is_some_and(|set| own.is_none_or(|amount| set <= amount))
        {
            self.compare_at_cents = None;
        }
        for variant in &mut self.variants {
            if variant
                .compare_at_cents
                .is_some_and(|set| set <= variant.price.amount_cents)
            {
                variant.compare_at_cents = None;
            }
        }
    }

    /// Whether a shopping feed carries it: on sale, and not taken out of the
    /// feed.
    pub fn is_in_feed(&self) -> bool {
        self.is_published() && self.is_priced() && !self.off_feed
    }

    /// Whether a shopper could be charged for it: a plain price, or at least
    /// one variant on sale to pick.
    pub fn is_priced(&self) -> bool {
        if self.variants.is_empty() {
            self.price.is_some()
        } else {
            self.sold_variants().next().is_some()
        }
    }

    /// What a listing shows: the cheapest and dearest a shopper may pay. The
    /// two are equal when nothing varies.
    pub fn price_range(&self) -> Option<(u64, u64, &str)> {
        if self.variants.is_empty() {
            let price = self.price.as_ref()?;
            return Some((price.amount_cents, price.amount_cents, &price.currency));
        }
        let currency = self.currency()?;
        let amounts = || self.sold_variants().map(|v| v.price.amount_cents);
        Some((amounts().min()?, amounts().max()?, currency))
    }

    /// The variant those selections name, if the product has it.
    pub fn variant_for(&self, selections: &[OptionSelection]) -> Option<&ProductVariant> {
        self.variants.iter().find(|v| v.matches(selections))
    }

    /// One of the ways it varies, by id.
    pub fn option(&self, option_id: &str) -> Option<&ProductOption> {
        self.options.iter().find(|o| o.id == option_id)
    }

    /// The categories it is filed under, its main one first: the one the
    /// merchant picked, else the first it was filed under; then the others
    /// in the order it joined them. A reader that knows which categories
    /// are live takes the first of them as the product's main category.
    pub fn filed_under(&self) -> Vec<&str> {
        let main = self.main_category.as_deref();
        main.into_iter()
            .chain(
                self.filed
                    .iter()
                    .map(String::as_str)
                    .filter(|id| Some(*id) != main),
            )
            .collect()
    }

    /// The ways it varies that shoppers choose, in the order a page shows the
    /// menus.
    pub fn shown_options(&self) -> impl Iterator<Item = &ProductOption> {
        self.options.iter().filter(|option| !option.is_hidden())
    }

    /// One of its combinations, on sale or not, by id.
    pub fn variant(&self, variant_id: &str) -> Option<&ProductVariant> {
        self.variants.iter().find(|v| v.id == variant_id)
    }

    /// Whether a shopper can buy a variant: it takes the value of every option
    /// the merchant hid.
    pub fn sells(&self, variant: &ProductVariant) -> bool {
        self.takes_fixed_values(variant, None)
    }

    /// The combinations a shopper can buy.
    pub fn sold_variants(&self) -> impl Iterator<Item = &ProductVariant> {
        self.variants.iter().filter(|variant| self.sells(variant))
    }

    /// One of the combinations a shopper can buy, by id.
    pub fn sold_variant(&self, variant_id: &str) -> Option<&ProductVariant> {
        self.variant(variant_id)
            .filter(|variant| self.sells(variant))
    }

    /// The values a shopper picks from for an option: those a combination on
    /// sale takes, or all it declares while the product has no combination.
    pub fn values_on_sale<'a>(
        &'a self,
        option: &'a ProductOption,
    ) -> impl Iterator<Item = &'a String> {
        option.values.iter().filter(move |value| {
            self.variants.is_empty()
                || self
                    .sold_variants()
                    .any(|variant| variant.value_of(&option.id) == Some(value.as_str()))
        })
    }

    /// Whether hiding an option at `value` leaves something on sale, given
    /// the other options hidden.
    pub fn can_hide_at(&self, option_id: &str, value: &str) -> bool {
        self.variants.iter().any(|variant| {
            variant.value_of(option_id) == Some(value)
                && self.takes_fixed_values(variant, Some(option_id))
        })
    }

    /// Whether a variant takes the value of every hidden option but `except`.
    fn takes_fixed_values(&self, variant: &ProductVariant, except: Option<&str>) -> bool {
        self.options
            .iter()
            .filter(|option| except != Some(option.id.as_str()))
            .all(|option| {
                option
                    .fixed_value
                    .as_deref()
                    .is_none_or(|fixed| variant.value_of(&option.id) == Some(fixed))
            })
    }

    /// The values of a variant that shoppers see: those of the options they
    /// choose.
    pub fn shown_selections<'a>(
        &'a self,
        variant: &'a ProductVariant,
    ) -> impl Iterator<Item = &'a OptionSelection> {
        variant.selections.iter().filter(|selection| {
            self.option(&selection.option_id)
                .is_none_or(|option| !option.is_hidden())
        })
    }

    /// What a shopper reads for a variant: the values they chose, each as its
    /// option shows it (`Sable / Large`). `None` when every option is hidden:
    /// the shopper chose nothing.
    pub fn variant_label(&self, variant: &ProductVariant) -> Option<String> {
        let values: Vec<&str> = self
            .shown_selections(variant)
            .map(|selection| {
                self.option(&selection.option_id)
                    .map_or(selection.value.as_str(), |option| {
                        option.display_value(&selection.value)
                    })
            })
            .collect();
        (!values.is_empty()).then(|| values.join(" / "))
    }
}

pub fn product_projection<E: Executor>() -> Projection<E, ProductState> {
    product_reading().strict()
}

/// [`product_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn product_reading<E: Executor>() -> Projection<E, ProductState> {
    Projection::new::<crate::aggregator::Product>()
        .handler(on_created())
        .handler(on_renamed())
        .handler(on_described())
        .handler(on_priced())
        .handler(on_published())
        .handler(on_unpublished())
        .handler(on_archived())
        .handler(on_deleted())
        .handler(on_categorized())
        .handler(on_uncategorized())
        .handler(on_main_category_set())
        .handler(on_image_added())
        .handler(on_image_alt_changed())
        .handler(on_images_reordered())
        .handler(on_image_removed())
        .handler(on_option_defined())
        .handler(on_option_renamed())
        .handler(on_option_values_changed())
        .handler(on_option_removed())
        .handler(on_option_labelled())
        .handler(on_option_value_labelled())
        .handler(on_option_hidden())
        .handler(on_option_shown())
        .handler(on_variant_defined())
        .handler(on_variant_priced())
        .handler(on_variants_repriced())
        .handler(on_variant_sku_changed())
        .handler(on_variant_imaged())
        .handler(on_variant_removed())
        .handler(on_attribute_set())
        .handler(on_attribute_removed())
        .handler(on_tax_category_set())
        .handler(on_delivery_days_set())
        .handler(on_seo_set())
        .handler(on_identified())
        .handler(on_variant_identified())
        .handler(on_classified())
        .handler(on_option_kind_set())
        .handler(on_feed_labels_set())
        .handler(on_ai_writing_declared())
        .handler(on_ads_excluded())
        .handler(on_ads_allowed())
        .handler(on_feed_listing_set())
        .handler(on_compare_at_set())
        .handler(on_variant_compare_at_set())
}

#[evento::handler]
async fn on_created(event: Event<Created>, product: &mut ProductState) -> anyhow::Result<()> {
    product.id = event.aggregate_id.to_owned();
    product.slug = event.data.slug.to_owned();
    product.name = event.data.name.to_owned();
    product.created_by = event.data.created_by.to_owned();
    product.created_at = event.timestamp;
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_renamed(event: Event<Renamed>, product: &mut ProductState) -> anyhow::Result<()> {
    // A change of address alone leaves the name what it was.
    product.renamed |= product.name != event.data.name;
    product.name = event.data.name.to_owned();
    leave_slug(
        &mut product.former_slugs,
        &product.slug,
        &event.data.slug,
        event.timestamp,
    );
    product.slug = event.data.slug.to_owned();
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_described(event: Event<Described>, product: &mut ProductState) -> anyhow::Result<()> {
    product.description = event.data.description.to_owned();
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_seo_set(event: Event<SeoSet>, product: &mut ProductState) -> anyhow::Result<()> {
    product.meta_title = event.data.meta_title.to_owned();
    product.meta_description = event.data.meta_description.to_owned();
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_priced(event: Event<Priced>, product: &mut ProductState) -> anyhow::Result<()> {
    product.price = Some(Price {
        amount_cents: event.data.amount_cents,
        currency: event.data.currency.to_owned(),
    });
    product.trail_prices(event.timestamp);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_published(event: Event<Published>, product: &mut ProductState) -> anyhow::Result<()> {
    product.status = ProductStatus::Published;
    product.trail_prices(event.timestamp);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_unpublished(
    event: Event<Unpublished>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.status = ProductStatus::Draft;
    product.trail_prices(event.timestamp);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_archived(event: Event<Archived>, product: &mut ProductState) -> anyhow::Result<()> {
    product.status = ProductStatus::Archived;
    product.trail_prices(event.timestamp);
    product.updated_at = event.timestamp;
    Ok(())
}

/// A deleted product is archived too, so everything that asks whether it is
/// still for sale or still editable gets the same answer as for an archived
/// one; only the read models tell the two apart, dropping its rows.
#[evento::handler]
async fn on_deleted(event: Event<Deleted>, product: &mut ProductState) -> anyhow::Result<()> {
    product.status = ProductStatus::Archived;
    product.deleted = true;
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_categorized(
    event: Event<Categorized>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if product.categories.insert(event.data.category_id.to_owned()) {
        product.filed.push(event.data.category_id.to_owned());
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_uncategorized(
    event: Event<Uncategorized>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.categories.remove(&event.data.category_id);
    product.filed.retain(|id| *id != event.data.category_id);
    if product.main_category.as_deref() == Some(event.data.category_id.as_str()) {
        product.main_category = None;
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_main_category_set(
    event: Event<MainCategorySet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.main_category = event.data.category_id.to_owned();
    product.updated_at = event.timestamp;
    Ok(())
}

// =============================================================================
// ProductSlug (index)
// =============================================================================

#[evento::projection(id = id, name = "timada-catalog/ProductSlugState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ProductSlugState {
    pub id: String,
    pub product_id: String,
    /// The version of the product the last claim was made at.
    pub product_version: u16,
    /// Unix seconds of the last claim.
    pub claimed_at: u64,
    pub released: bool,
}

pub fn product_slug_projection<E: Executor>() -> Projection<E, ProductSlugState> {
    Projection::new::<crate::aggregator::ProductSlug>()
        .handler(on_slug_claimed())
        .handler(on_slug_released())
        .strict()
}

#[evento::handler]
async fn on_slug_claimed(
    event: Event<Claimed>,
    index: &mut ProductSlugState,
) -> anyhow::Result<()> {
    index.id = event.aggregate_id.to_owned();
    index.product_id = event.data.product_id.to_owned();
    index.product_version = event.data.product_version;
    index.claimed_at = event.timestamp;
    index.released = false;
    Ok(())
}

#[evento::handler]
async fn on_slug_released(
    _event: Event<Released>,
    index: &mut ProductSlugState,
) -> anyhow::Result<()> {
    index.released = true;
    Ok(())
}

#[evento::handler]
async fn on_image_added(
    event: Event<ImageAdded>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.images.push(ProductImage {
        id: event.data.image_id.to_owned(),
        picture: event.data.picture,
        alt: event.data.alt.to_owned(),
    });
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_image_alt_changed(
    event: Event<ImageAltChanged>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(image) = product
        .images
        .iter_mut()
        .find(|image| image.id == event.data.image_id)
    {
        image.alt = event.data.alt.to_owned();
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_images_reordered(
    event: Event<ImagesReordered>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    // Anything the order leaves out keeps its place at the end, so a reorder
    // written against an older gallery cannot lose a picture.
    product.images.sort_by_key(|image| {
        event
            .data
            .image_ids
            .iter()
            .position(|id| *id == image.id)
            .unwrap_or(usize::MAX)
    });
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_image_removed(
    event: Event<ImageRemoved>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product
        .images
        .retain(|image| image.id != event.data.image_id);
    // A picture that goes takes its place on any variant that showed it.
    for variant in &mut product.variants {
        if variant.image_id.as_deref() == Some(event.data.image_id.as_str()) {
            variant.image_id = None;
        }
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_defined(
    event: Event<OptionDefined>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.options.push(ProductOption {
        id: event.data.option_id.to_owned(),
        name: event.data.name.to_owned(),
        values: event.data.values.to_owned(),
        label: None,
        value_labels: BTreeMap::new(),
        fixed_value: None,
        kind: None,
    });
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_renamed(
    event: Event<OptionRenamed>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(option) = product
        .options
        .iter_mut()
        .find(|option| option.id == event.data.option_id)
    {
        option.name = event.data.name.to_owned();
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_values_changed(
    event: Event<OptionValuesChanged>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(option) = product
        .options
        .iter_mut()
        .find(|option| option.id == event.data.option_id)
    {
        option.values = event.data.values.to_owned();
        // A value that left took its label with it.
        option
            .value_labels
            .retain(|value, _| option.values.contains(value));
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_removed(
    event: Event<OptionRemoved>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product
        .options
        .retain(|option| option.id != event.data.option_id);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_labelled(
    event: Event<OptionLabelled>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(option) = product
        .options
        .iter_mut()
        .find(|option| option.id == event.data.option_id)
    {
        option.label = event.data.label.to_owned();
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_value_labelled(
    event: Event<OptionValueLabelled>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(option) = product
        .options
        .iter_mut()
        .find(|option| option.id == event.data.option_id)
    {
        match &event.data.label {
            Some(label) => {
                option
                    .value_labels
                    .insert(event.data.value.to_owned(), label.to_owned());
            }
            None => {
                option.value_labels.remove(&event.data.value);
            }
        }
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_hidden(
    event: Event<OptionHidden>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(option) = product
        .options
        .iter_mut()
        .find(|option| option.id == event.data.option_id)
    {
        option.fixed_value = Some(event.data.value.to_owned());
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_shown(
    event: Event<OptionShown>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(option) = product
        .options
        .iter_mut()
        .find(|option| option.id == event.data.option_id)
    {
        option.fixed_value = None;
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_variant_defined(
    event: Event<VariantDefined>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.variants.push(ProductVariant {
        id: event.data.variant_id.to_owned(),
        selections: event.data.selections.to_owned(),
        sku: event.data.sku.to_owned(),
        price: Price {
            amount_cents: event.data.amount_cents,
            currency: event.data.currency.to_owned(),
        },
        image_id: event.data.image_id.to_owned(),
        gtin: None,
        mpn: None,
        compare_at_cents: None,
        price_trail: PriceTrail::default(),
    });
    product.trail_prices(event.timestamp);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_variant_priced(
    event: Event<VariantPriced>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(variant) = product
        .variants
        .iter_mut()
        .find(|variant| variant.id == event.data.variant_id)
    {
        variant.price = Price {
            amount_cents: event.data.amount_cents,
            currency: event.data.currency.to_owned(),
        };
    }
    product.trail_prices(event.timestamp);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_variants_repriced(
    event: Event<VariantsRepriced>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    for price in event.data.prices.iter() {
        if let Some(variant) = product
            .variants
            .iter_mut()
            .find(|variant| variant.id == price.variant_id)
        {
            variant.price = Price {
                amount_cents: price.amount_cents,
                currency: event.data.currency.to_owned(),
            };
        }
    }
    product.trail_prices(event.timestamp);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_variant_sku_changed(
    event: Event<VariantSkuChanged>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(variant) = product
        .variants
        .iter_mut()
        .find(|variant| variant.id == event.data.variant_id)
    {
        variant.sku = event.data.sku.to_owned();
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_variant_imaged(
    event: Event<VariantImaged>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(variant) = product
        .variants
        .iter_mut()
        .find(|variant| variant.id == event.data.variant_id)
    {
        variant.image_id = event.data.image_id.to_owned();
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_variant_removed(
    event: Event<VariantRemoved>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product
        .variants
        .retain(|variant| variant.id != event.data.variant_id);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_attribute_set(
    event: Event<AttributeSet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    match product
        .attributes
        .iter_mut()
        .find(|attribute| attribute.name == event.data.name)
    {
        Some(attribute) => attribute.value = event.data.value.to_owned(),
        None => product.attributes.push(ProductAttribute {
            name: event.data.name.to_owned(),
            value: event.data.value.to_owned(),
        }),
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_attribute_removed(
    event: Event<AttributeRemoved>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product
        .attributes
        .retain(|attribute| attribute.name != event.data.name);
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_tax_category_set(
    event: Event<TaxCategorySet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.tax_category = event.data.category.to_owned();
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_delivery_days_set(
    event: Event<DeliveryDaysSet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.delivery_days = event.data.days;
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_identified(event: Event<Identified>, product: &mut ProductState) -> anyhow::Result<()> {
    product.brand = event.data.brand.to_owned();
    product.gtin = event.data.gtin.to_owned();
    product.mpn = event.data.mpn.to_owned();
    product.no_identifier = event.data.no_identifier;
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_variant_identified(
    event: Event<VariantIdentified>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(variant) = product
        .variants
        .iter_mut()
        .find(|variant| variant.id == event.data.variant_id)
    {
        variant.gtin = event.data.gtin.to_owned();
        variant.mpn = event.data.mpn.to_owned();
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_classified(event: Event<Classified>, product: &mut ProductState) -> anyhow::Result<()> {
    product.google_category = event.data.google_category.to_owned();
    product.age_group = event.data.age_group.to_owned();
    product.gender = event.data.gender.to_owned();
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_option_kind_set(
    event: Event<OptionKindSet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(option) = product
        .options
        .iter_mut()
        .find(|option| option.id == event.data.option_id)
    {
        option.kind = event.data.kind.to_owned();
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_feed_labels_set(
    event: Event<FeedLabelsSet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    let mut labels = event.data.labels.iter();
    for slot in &mut product.feed_labels {
        *slot = labels
            .next()
            .map(|label| label.to_owned())
            .unwrap_or_default();
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_ads_excluded(
    event: Event<AdsExcluded>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.out_of_ads = true;
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_ads_allowed(
    event: Event<AdsAllowed>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.out_of_ads = false;
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_ai_writing_declared(
    event: Event<AiWritingDeclared>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.ai_title = event.data.title;
    product.ai_description = event.data.description;
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_compare_at_set(
    event: Event<CompareAtSet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.compare_at_cents = event.data.amount_cents;
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_variant_compare_at_set(
    event: Event<VariantCompareAtSet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    if let Some(variant) = product
        .variants
        .iter_mut()
        .find(|variant| variant.id == event.data.variant_id)
    {
        variant.compare_at_cents = event.data.amount_cents;
    }
    product.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_feed_listing_set(
    event: Event<FeedListingSet>,
    product: &mut ProductState,
) -> anyhow::Result<()> {
    product.off_feed = !event.data.listed;
    product.updated_at = event.timestamp;
    Ok(())
}

// =============================================================================
// ProductSku (index)
// =============================================================================

#[evento::projection(id = id, name = "timada-catalog/ProductSkuState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ProductSkuState {
    pub id: String,
    pub product_id: String,
    pub variant_id: String,
    /// The version of the product the last claim was made at.
    pub product_version: u16,
    /// Unix seconds of the last claim.
    pub claimed_at: u64,
    pub released: bool,
}

pub fn product_sku_projection<E: Executor>() -> Projection<E, ProductSkuState> {
    Projection::new::<crate::aggregator::sku::ProductSku>()
        .handler(on_sku_claimed())
        .handler(on_sku_released())
        .strict()
}

#[evento::handler]
async fn on_sku_claimed(
    event: Event<SkuClaimed>,
    index: &mut ProductSkuState,
) -> anyhow::Result<()> {
    index.id = event.aggregate_id.to_owned();
    index.product_id = event.data.product_id.to_owned();
    index.variant_id = event.data.variant_id.to_owned();
    index.product_version = event.data.product_version;
    index.claimed_at = event.timestamp;
    index.released = false;
    Ok(())
}

#[evento::handler]
async fn on_sku_released(
    _event: Event<SkuReleased>,
    index: &mut ProductSkuState,
) -> anyhow::Result<()> {
    index.released = true;
    Ok(())
}

// =============================================================================
// Category
// =============================================================================

#[evento::projection(id = id, name = "timada-catalog/CategoryState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CategoryState {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    /// The text below its products.
    pub body: String,
    /// The title search engines show; empty for the name.
    pub meta_title: String,
    /// The description search engines show; empty for the description.
    pub meta_description: String,
    /// `None` for a top-level category.
    pub parent_id: Option<String>,
    /// Where it sorts among its siblings, lowest first.
    pub position: u32,
    pub archived: bool,
    /// Left out of the shop's menu, with its subtree.
    pub hidden_from_menu: bool,
    /// Kept back from shoppers until it is published.
    pub draft: bool,
    /// Campaigns leave its products out.
    pub out_of_ads: bool,
    /// The questions its page answers below the products, in order.
    pub questions: Vec<crate::value_object::CategoryQuestion>,
    /// The products its page shows first, in order, by id.
    pub pinned: Vec<String>,
    pub created_by: String,
    /// Unix seconds of `Created`.
    pub created_at: u64,
    /// Unix seconds of the last event.
    pub updated_at: u64,
}

pub fn category_projection<E: Executor>() -> Projection<E, CategoryState> {
    category_reading().strict()
}

/// [`category_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn category_reading<E: Executor>() -> Projection<E, CategoryState> {
    Projection::new::<crate::aggregator::category::Category>()
        .handler(on_category_created())
        .handler(on_category_renamed())
        .handler(on_category_described())
        .handler(on_category_body_written())
        .handler(on_category_moved())
        .handler(on_category_positioned())
        .handler(on_category_archived())
        .handler(on_category_hidden_from_menu())
        .handler(on_category_shown_in_menu())
        .handler(on_category_seo_set())
        .handler(on_category_questions_set())
        .handler(on_category_products_pinned())
        .handler(on_category_unpublished())
        .handler(on_category_published())
        .handler(on_category_kept_out_of_ads())
        .handler(on_category_allowed_in_ads())
}

#[evento::handler]
async fn on_category_created(
    event: Event<CategoryCreated>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.id = event.aggregate_id.to_owned();
    category.slug = event.data.slug.to_owned();
    category.name = event.data.name.to_owned();
    category.parent_id = event.data.parent_id.to_owned();
    category.created_by = event.data.created_by.to_owned();
    category.created_at = event.timestamp;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_renamed(
    event: Event<CategoryRenamed>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.name = event.data.name.to_owned();
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_described(
    event: Event<CategoryDescribed>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.description = event.data.description.to_owned();
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_body_written(
    event: Event<CategoryBodyWritten>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.body = event.data.body.to_owned();
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_seo_set(
    event: Event<CategorySeoSet>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.meta_title = event.data.meta_title.to_owned();
    category.meta_description = event.data.meta_description.to_owned();
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_moved(
    event: Event<CategoryMoved>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.parent_id = event.data.parent_id.to_owned();
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_positioned(
    event: Event<CategoryPositioned>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.position = event.data.position;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_archived(
    event: Event<CategoryArchived>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.archived = true;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_hidden_from_menu(
    event: Event<CategoryHiddenFromMenu>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.hidden_from_menu = true;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_shown_in_menu(
    event: Event<CategoryShownInMenu>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.hidden_from_menu = false;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_unpublished(
    event: Event<CategoryUnpublished>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.draft = true;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_published(
    event: Event<CategoryPublished>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.draft = false;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_kept_out_of_ads(
    event: Event<CategoryKeptOutOfAds>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.out_of_ads = true;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_allowed_in_ads(
    event: Event<CategoryAllowedInAds>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.out_of_ads = false;
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_questions_set(
    event: Event<CategoryQuestionsSet>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.questions = event.data.questions.to_owned();
    category.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_products_pinned(
    event: Event<CategoryProductsPinned>,
    category: &mut CategoryState,
) -> anyhow::Result<()> {
    category.pinned = event.data.product_ids.to_owned();
    category.updated_at = event.timestamp;
    Ok(())
}

// =============================================================================
// CategorySlug (index)
// =============================================================================

#[evento::projection(id = id, name = "timada-catalog/CategorySlugState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CategorySlugState {
    pub id: String,
    pub category_id: String,
    /// Unix seconds of the last claim.
    pub claimed_at: u64,
    pub released: bool,
}

pub fn category_slug_projection<E: Executor>() -> Projection<E, CategorySlugState> {
    Projection::new::<crate::aggregator::category::CategorySlug>()
        .handler(on_category_slug_claimed())
        .handler(on_category_slug_released())
        .strict()
}

#[evento::handler]
async fn on_category_slug_claimed(
    event: Event<CategorySlugClaimed>,
    index: &mut CategorySlugState,
) -> anyhow::Result<()> {
    index.id = event.aggregate_id.to_owned();
    index.category_id = event.data.category_id.to_owned();
    index.claimed_at = event.timestamp;
    index.released = false;
    Ok(())
}

#[evento::handler]
async fn on_category_slug_released(
    _event: Event<CategorySlugReleased>,
    index: &mut CategorySlugState,
) -> anyhow::Result<()> {
    index.released = true;
    Ok(())
}

// =============================================================================
// Loads
// =============================================================================

impl<E: Executor> Command<E> {
    /// The product, unless it was deleted: a deleted one is gone from every
    /// page.
    pub async fn load_product(&self, product_id: &str) -> anyhow::Result<Option<ProductState>> {
        Ok(self
            .load_product_any(product_id)
            .await?
            .filter(|product| !product.deleted))
    }

    /// The product, deleted or not.
    pub async fn load_product_any(&self, product_id: &str) -> anyhow::Result<Option<ProductState>> {
        product_projection()
            .load(product_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The product a (normalized) slug points at, if any. A product that has
    /// let go of the slug (archived, or moved to another one) is not
    /// returned, even while its entry waits to be released.
    pub async fn load_product_by_slug(&self, slug: &str) -> anyhow::Result<Option<ProductState>> {
        let Some(index) = self.load_slug_index(slug).await? else {
            return Ok(None);
        };
        Ok(self
            .load_product(&index.product_id)
            .await?
            .filter(|product| product.holds_slug(slug)))
    }

    /// The live index entry of a slug (released ones are `None`).
    pub async fn load_slug_index(&self, slug: &str) -> anyhow::Result<Option<ProductSlugState>> {
        Ok(self
            .load_slug_index_any(slug)
            .await?
            .filter(|index| !index.released))
    }

    /// The index entry including released ones (needed to re-claim).
    pub(crate) async fn load_slug_index_any(
        &self,
        slug: &str,
    ) -> anyhow::Result<Option<ProductSlugState>> {
        product_slug_projection()
            .load(product_slug_id(slug))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The product, or `NotFound`; `Archived` once it is: every edit starts
    /// here.
    pub(crate) async fn require_editable(
        &self,
        product_id: &str,
    ) -> Result<ProductState, CatalogError> {
        let product = self
            .load_product(product_id)
            .await?
            .ok_or(CatalogError::NotFound)?;
        if product.is_archived() {
            return Err(CatalogError::Archived);
        }
        Ok(product)
    }
}

impl<E: Executor> Command<E> {
    pub async fn load_category(&self, category_id: &str) -> anyhow::Result<Option<CategoryState>> {
        category_projection()
            .load(category_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The category a (normalized) slug points at, if any. An archived one
    /// is not returned, even while its entry waits to be released.
    pub async fn load_category_by_slug(&self, slug: &str) -> anyhow::Result<Option<CategoryState>> {
        let Some(index) = self.load_category_slug_index(slug).await? else {
            return Ok(None);
        };
        Ok(self
            .load_category(&index.category_id)
            .await?
            .filter(|category| !category.archived))
    }

    /// The live index entry of a category slug (released ones are `None`).
    pub async fn load_category_slug_index(
        &self,
        slug: &str,
    ) -> anyhow::Result<Option<CategorySlugState>> {
        Ok(self
            .load_category_slug_index_any(slug)
            .await?
            .filter(|index| !index.released))
    }

    pub(crate) async fn load_category_slug_index_any(
        &self,
        slug: &str,
    ) -> anyhow::Result<Option<CategorySlugState>> {
        category_slug_projection()
            .load(category_slug_id(slug))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The live index entry of a stock code (released ones are `None`).
    pub async fn load_sku_index(&self, sku: &str) -> anyhow::Result<Option<ProductSkuState>> {
        Ok(self
            .load_sku_index_any(sku)
            .await?
            .filter(|index| !index.released))
    }

    pub(crate) async fn load_sku_index_any(
        &self,
        sku: &str,
    ) -> anyhow::Result<Option<ProductSkuState>> {
        product_sku_projection()
            .load(product_sku_id(sku))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The category, as long as it still takes edits.
    pub(crate) async fn require_live_category(
        &self,
        category_id: &str,
    ) -> Result<CategoryState, CatalogError> {
        let category = self
            .load_category(category_id)
            .await?
            .ok_or(CatalogError::CategoryNotFound)?;
        if category.archived {
            return Err(CatalogError::CategoryArchived);
        }
        Ok(category)
    }

    /// The chain above a category, top-level first: empty for a top-level
    /// one. Stops at a missing parent, and at a loop after a few more steps
    /// than the tree allows (the commands refuse loops; this only guards the
    /// walk).
    pub async fn ancestors(&self, category_id: &str) -> anyhow::Result<Vec<CategoryState>> {
        let mut chain = Vec::new();
        let mut next = self
            .load_category(category_id)
            .await?
            .and_then(|category| category.parent_id);
        while let Some(parent_id) = next {
            if chain.len() > MAX_CATEGORY_DEPTH * 2
                || chain
                    .iter()
                    .any(|seen: &CategoryState| seen.id == parent_id)
                || parent_id == category_id
            {
                break;
            }
            let Some(parent) = self.load_category(&parent_id).await? else {
                break;
            };
            next = parent.parent_id.clone();
            chain.push(parent);
        }
        chain.reverse();
        Ok(chain)
    }
}
