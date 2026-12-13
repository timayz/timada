//! An AliExpress product as the catalog takes it: a [`ProductSeed`] the
//! import fills a draft from, and which AliExpress combination each of its
//! variants is, with what it costs and how many are left.

use std::collections::HashSet;

use timada_catalog::{
    CURRENCIES, MAX_ATTRIBUTE_NAME_LEN, MAX_ATTRIBUTE_VALUE_LEN, MAX_ATTRIBUTES,
    MAX_DESCRIPTION_LEN, MAX_IMAGES_PER_PRODUCT, MAX_NAME_LEN, MAX_OPTION_NAME_LEN,
    MAX_OPTION_VALUES, MAX_OPTIONS, MAX_VARIANTS, ShopCosts, UnitCosts, slugify_or,
};
use timada_catalog_import::woocommerce::fit_sku;
use timada_catalog_import::{
    AttributeSeed, ImageSeed, OptionSeed, ProductSeed, SelectionSeed, VariantSeed, decode_entities,
    html_to_text, truncate_chars,
};
use timada_tenancy::Pricing;

use crate::model::{AeProduct, AeSku, AeSkuProperty};

/// The longest value an option takes.
const MAX_OPTION_VALUE_LEN: usize = 40;

/// One AliExpress combination the shop sells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedSku {
    pub sku_id: String,
    pub cost_cents: u64,
    pub available: u32,
}

/// What [`map_product`] makes of a product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapped {
    pub seed: ProductSeed,
    /// One per variant of the seed, in its order; one alone for a product
    /// that does not vary.
    pub skus: Vec<MappedSku>,
    /// What was left out, for the merchant to read.
    pub warnings: Vec<String>,
}

/// Why a product cannot be imported.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MapError {
    #[error("AliExpress prices it in {0}, which the shop does not sell in")]
    Currency(String),
    #[error("none of its combinations has a price")]
    Unpriced,
    #[error("AliExpress no longer sells it")]
    Offline,
}

/// The option and value a combination's property makes, as an import names
/// them.
fn option_of(property: &AeSkuProperty) -> (String, String) {
    (
        truncate_chars(&property.name, MAX_OPTION_NAME_LEN),
        truncate_chars(&property.value, MAX_OPTION_VALUE_LEN),
    )
}

/// The `(option, value)` pairs of a combination, as an import names them,
/// in AliExpress's order.
pub fn selections_of(sku: &AeSku) -> Vec<(String, String)> {
    sku.properties.iter().map(option_of).collect()
}

/// A picture's address as fetched: AliExpress leaves some without a scheme.
pub fn picture_url(url: &str) -> String {
    if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_owned()
    }
}

/// What the border adds to what a read says goods cost, as far as the
/// shop's price is concerned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AtBorder<'a> {
    /// Nothing the price rule adds: what AliExpress charges for it is in
    /// the cost already (the EU's charges,
    /// [`ImportCharge`](crate::ImportCharge)).
    #[default]
    InCost,
    /// Nothing at all: the goods ship from inside the EU to a country of
    /// the EU, or the order is charged duty paid.
    Free,
    /// No border, but the supplier's tax: the goods ship from inside the
    /// country they go to, outside the EU, where the price read does not
    /// hold the tax the supplier adds to the order. The shop's costs say
    /// how much (`None`: it said none, or in another currency) (#887).
    Inside(Option<&'a ShopCosts>),
    /// What the product's own costs say, else the shop's usual (`None`: it
    /// said none, or in another currency): a share of what the goods cost
    /// and an amount, which the price rule prices from with the cost
    /// (#868).
    Charged(Option<&'a ShopCosts>),
}

/// How the shop prices what a read says something costs: its rule
/// (`None`: the merchant prices by hand), from the cost and what the
/// border adds to it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pricer<'a> {
    pub pricing: Option<&'a Pricing>,
    pub at_border: AtBorder<'a>,
}

impl<'a> From<Option<&'a Pricing>> for Pricer<'a> {
    /// The rule alone, the border in the cost.
    fn from(pricing: Option<&'a Pricing>) -> Self {
        Self {
            pricing,
            at_border: AtBorder::InCost,
        }
    }
}

impl Pricer<'_> {
    /// What the border adds to one thing costing `cost_cents`, whose own
    /// costs are `own`.
    pub fn border_on(&self, cost_cents: u64, own: &UnitCosts) -> u64 {
        match self.at_border {
            AtBorder::InCost | AtBorder::Free => 0,
            AtBorder::Charged(shop) => own.border(shop).on(cost_cents),
            AtBorder::Inside(shop) => UnitCosts {
                inside: true,
                ..*own
            }
            .border(shop)
            .on(cost_cents),
        }
    }

    /// The shop's price of one thing costing `cost_cents`, whose own costs
    /// are `own`: by the rule, from the cost and what the border adds to
    /// it; the cost itself without a rule (the merchant prices it before
    /// publishing).
    pub fn price(&self, cost_cents: u64, own: &UnitCosts) -> u64 {
        self.pricing.map_or(cost_cents, |pricing| {
            pricing.price(cost_cents.saturating_add(self.border_on(cost_cents, own)))
        })
    }
}

/// Maps `product`, priced in `currency` (what the shop asked AliExpress
/// for), with `pricer` turning costs into prices: a product not yet in the
/// catalog has no costs of its own, so the border is the shop's usual.
///
/// AliExpress quotes each combination in the currency asked for, whatever
/// the seller lists the product in ([`AeProduct::currency`], often CNY), so
/// only a combination that names another currency refuses the product.
pub fn map_product<'a>(
    product: &AeProduct,
    currency: &str,
    pricer: impl Into<Pricer<'a>>,
) -> Result<Mapped, MapError> {
    let pricer = pricer.into();
    let price = |cost_cents: u64| pricer.price(cost_cents, &UnitCosts::default());
    if !product.on_sale() {
        return Err(MapError::Offline);
    }
    let currency = currency.to_ascii_uppercase();
    if let Some(quoted) = product
        .skus
        .iter()
        .filter(|sku| sku.cost_cents.is_some())
        .filter_map(|sku| sku.currency.as_deref())
        .map(str::to_ascii_uppercase)
        .find(|quoted| *quoted != currency)
    {
        return Err(MapError::Currency(quoted));
    }
    if !CURRENCIES.contains(&currency.as_str()) {
        return Err(MapError::Currency(currency));
    }
    let mut warnings = Vec::new();
    let name = truncate_chars(&decode_entities(&product.subject), MAX_NAME_LEN);
    let name = if name.trim().is_empty() {
        format!("AliExpress {}", product.id)
    } else {
        name
    };
    let slug = slugify_or(&name, &format!("aliexpress-{}", product.id));
    let description = truncate_chars(&html_to_text(&product.detail), MAX_DESCRIPTION_LEN);

    // The product's own pictures, then each combination's.
    let mut images: Vec<ImageSeed> = Vec::new();
    let picture = |url: &str, images: &mut Vec<ImageSeed>| -> Option<usize> {
        let url = picture_url(url);
        if let Some(index) = images.iter().position(|image| image.url == url) {
            return Some(index);
        }
        if images.len() >= MAX_IMAGES_PER_PRODUCT || url.to_ascii_lowercase().ends_with(".avif") {
            return None;
        }
        images.push(ImageSeed {
            url,
            alt: String::new(),
            file: None,
        });
        Some(images.len() - 1)
    };
    for url in &product.images {
        picture(url, &mut images);
    }

    let priced: Vec<_> = product
        .skus
        .iter()
        .filter_map(|sku| sku.cost_cents.map(|cost| (sku, cost)))
        .collect();
    if priced.is_empty() {
        return Err(MapError::Unpriced);
    }
    let varies = priced.len() > 1 || priced.iter().any(|(sku, _)| !sku.properties.is_empty());

    let mut seed = ProductSeed {
        slug,
        name,
        description,
        sku: None,
        currency: currency.clone(),
        amount_cents: None,
        categories: Vec::new(),
        images: Vec::new(),
        options: Vec::new(),
        variants: Vec::new(),
        attributes: Vec::new(),
    };
    let mut skus = Vec::new();

    if !varies {
        let (sku, cost) = priced[0];
        seed.amount_cents = Some(price(cost));
        skus.push(MappedSku {
            sku_id: sku.id.clone(),
            cost_cents: cost,
            available: sku.available,
        });
    } else {
        // The options in the order AliExpress names them, each with the
        // values its combinations take.
        let mut options: Vec<OptionSeed> = Vec::new();
        for (sku, _) in &priced {
            for property in &sku.properties {
                let (option_name, value) = option_of(property);
                let option = match options.iter_mut().position(|o| o.name == option_name) {
                    Some(index) => &mut options[index],
                    None if options.len() < MAX_OPTIONS => {
                        options.push(OptionSeed {
                            name: option_name.clone(),
                            values: Vec::new(),
                        });
                        options.last_mut().expect("just pushed")
                    }
                    None => continue,
                };
                if !option.values.contains(&value) && option.values.len() < MAX_OPTION_VALUES {
                    option.values.push(value);
                }
            }
        }
        let mut seen: HashSet<Vec<(String, String)>> = HashSet::new();
        for (sku, cost) in &priced {
            if seed.variants.len() >= MAX_VARIANTS {
                warnings.push(format!(
                    "only the first {MAX_VARIANTS} combinations were kept"
                ));
                break;
            }
            let mut selections: Vec<SelectionSeed> = Vec::new();
            let mut image = None;
            for option in &options {
                let Some((property, value)) = sku.properties.iter().find_map(|p| {
                    let (name, value) = option_of(p);
                    (name == option.name).then_some((p, value))
                }) else {
                    break;
                };
                if !option.values.contains(&value) {
                    break;
                }
                if image.is_none()
                    && let Some(url) = &property.image
                {
                    image = picture(url, &mut images);
                }
                selections.push(SelectionSeed {
                    option: option.name.clone(),
                    value,
                });
            }
            if selections.len() != options.len() {
                warnings.push(format!("combination {} left out", sku.id));
                continue;
            }
            let key: Vec<(String, String)> = selections
                .iter()
                .map(|s| (s.option.clone(), s.value.clone()))
                .collect();
            if !seen.insert(key) {
                continue;
            }
            seed.variants.push(VariantSeed {
                selections,
                sku: fit_sku(&sku.id),
                amount_cents: price(*cost),
                image,
            });
            skus.push(MappedSku {
                sku_id: sku.id.clone(),
                cost_cents: *cost,
                available: sku.available,
            });
        }
        seed.options = options;
    }
    seed.images = images;

    for (name, value) in product.properties.iter().take(MAX_ATTRIBUTES) {
        seed.attributes.push(AttributeSeed {
            name: truncate_chars(name, MAX_ATTRIBUTE_NAME_LEN),
            value: truncate_chars(value, MAX_ATTRIBUTE_VALUE_LEN),
        });
    }
    Ok(Mapped {
        seed,
        skus,
        warnings,
    })
}
