//! An import a proposal asks for: an AliExpress item to bring into the shop
//! as a draft, in a category, once a member approved.
//!
//! The proposal is about the item's number; its one field is the category.
//! What a person needs to judge it is read from AliExpress when it is
//! prepared ([`quote`]) and kept as the proposal's facts: its picture, what
//! the supplier charges and for delivery, the price the shop's rule gives
//! it, and what a sale would then leave. Approved, it goes through the
//! import a member's own goes through: the category is said first
//! (`ImportFiling`), then the import asked for, and the node that imports
//! the item files the draft there. Nothing imported this way is published.
//!
//! An import that failed leaves the item as it was before any: the same
//! proposal, into the same category, is prepared again (#923).

use std::collections::BTreeMap;

use timada_aliexpress::{
    AeProduct, AliexpressError, LinkStatus, Pricer, map_product, parse_product_id,
};
use timada_catalog::{Margin, UnitCosts};
use timada_core::format_amount;
use timada_proposals::aggregator::Change;
use timada_proposals::{KIND_IMPORT, ProposalState};
use timada_tenancy::TenantState;

use super::{Aliexpress, Borders};
use crate::campaigns::{Made, refused};
use crate::cluster::Executor;
use crate::proposals::{Catalog, Refusal, Subject};

/// The category the draft goes in, by id.
pub const IMPORT_CATEGORY: &str = "category";

/// The label of the fact that is the item's picture: a page shows it as
/// one.
pub const FACT_PICTURE: &str = "Picture";

/// The imported items of one shop.
type Links = timada_aliexpress::Command<Executor>;

/// A field of an import's proposal, for a person.
pub fn field_label(field: &str) -> Option<&'static str> {
    (field == IMPORT_CATEGORY).then_some("Category (its id)")
}

/// What an import's proposal is about, as the shop holds it now: the
/// category the item's import on its way, or the one that made its draft,
/// was asked to be filed in; empty before any import, and after one that
/// failed or whose link is over, as nothing of the item is in the shop
/// then. `None` for what is no item's number.
///
/// The category wanted stays in the filing's own stream after a failure,
/// for a member who asks for the import again by hand; it is only not
/// what a new proposal is compared against, or the item could never be
/// proposed into that category again (#923).
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    ae_product_id: &str,
) -> anyhow::Result<Option<Subject>> {
    if parse_product_id(ae_product_id).as_deref() != Some(ae_product_id) {
        return Ok(None);
    }
    let links = Links::new(store.clone(), tenant_id);
    let held = links
        .load_link(ae_product_id)
        .await?
        .is_some_and(|link| link.is_held());
    let filed = match held {
        true => links.load_import_filing(ae_product_id).await?,
        false => None,
    };
    Ok(Some(Subject {
        name: format!("AliExpress {ae_product_id}"),
        values: BTreeMap::from([(
            IMPORT_CATEGORY.to_owned(),
            filed.map(|filing| filing.category_id).unwrap_or_default(),
        )]),
        currency: None,
    }))
}

/// Why an import is not prepared, or not approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoImport {
    /// The category is not one of the shop's, or is archived.
    Category,
    /// The shop sells the item already.
    Linked,
    /// The item is being imported.
    Importing,
}

impl NoImport {
    pub fn code(self) -> &'static str {
        match self {
            Self::Category => "proposal_import_category",
            Self::Linked => "aliexpress_already_linked",
            Self::Importing => "aliexpress_importing",
        }
    }
}

impl std::fmt::Display for NoImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Category => "the category is not one of the shop's",
            Self::Linked => "the shop sells this item already",
            Self::Importing => "this item is being imported",
        })
    }
}

/// Whether the shop would take the import `changes` describe now: the
/// category is there, and the item is neither sold already nor on its way.
pub async fn check(
    store: &Executor,
    tenant_id: &str,
    ae_product_id: &str,
    changes: &[Change],
) -> Result<(), Refusal> {
    let category_id = changes
        .iter()
        .find(|change| change.field == IMPORT_CATEGORY)
        .map_or("", |change| change.after.as_str());
    let category = Catalog::new(store.clone(), tenant_id)
        .load_category(category_id)
        .await?;
    if category.is_none_or(|category| category.archived) {
        return Err(Refusal::Import(NoImport::Category));
    }
    let link = Links::new(store.clone(), tenant_id)
        .load_link(ae_product_id)
        .await?;
    match link.map(|link| link.status) {
        Some(LinkStatus::Linked) => Err(Refusal::Import(NoImport::Linked)),
        Some(LinkStatus::Importing) => Err(Refusal::Import(NoImport::Importing)),
        _ => Ok(()),
    }
}

/// Asks for the import the approved `proposal` describes, as the member
/// who approved: the category first, then the import. Asked already by
/// this approval seen a second time, nothing more is asked. `Err` only
/// when the store failed.
pub async fn apply(
    store: &Executor,
    tenant_id: &str,
    proposal: &ProposalState,
    held: &Subject,
) -> anyhow::Result<Made> {
    let Some(change) = proposal.change(IMPORT_CATEGORY) else {
        return refused("Nothing applies this change.");
    };
    let actor = proposal.answered_by.as_str();
    let ae_product_id = proposal.subject_id.as_str();
    let links = Links::new(store.clone(), tenant_id);
    if held.value(IMPORT_CATEGORY) != Some(change.after.as_str()) {
        match links
            .want_import_filed(actor, ae_product_id, &change.after)
            .await
        {
            Ok(()) => {}
            Err(err) if !err.is_user_facing() => return Err(err.into()),
            Err(err) => return refused(format!("The shop refused it: {err}.")),
        }
    }
    match links.request_import(actor, ae_product_id).await {
        // On its way: asked by this approval a moment ago.
        Ok(_) | Err(AliexpressError::Importing) => Ok(Made::Done),
        Err(err) if !err.is_user_facing() => Err(err.into()),
        Err(err) => refused(format!("The shop refused it: {err}.")),
    }
}

/// Files the draft `product_id` the import of `ae_product_id` made in the
/// category wanted for it, when one was. A category gone meanwhile leaves
/// the draft where it is, which the log says.
pub async fn file_imported(
    store: &Executor,
    tenant_id: &str,
    actor: &str,
    ae_product_id: &str,
    product_id: &str,
) -> anyhow::Result<()> {
    let links = Links::new(store.clone(), tenant_id);
    let Some(filing) = links
        .load_import_filing(ae_product_id)
        .await?
        .filter(|filing| filing.pending)
    else {
        return Ok(());
    };
    let filed = Catalog::new(store.clone(), tenant_id)
        .categorize_product(actor, product_id, &filing.category_id)
        .await;
    match filed {
        Ok(()) => {}
        Err(err) if err.is_store_fault() => return Err(err.into()),
        Err(err) => {
            tracing::warn!(tenant = %tenant_id, %ae_product_id, category = %filing.category_id, %err, "an imported draft was not filed in the category wanted");
        }
    }
    links
        .record_import_filed(actor, ae_product_id, product_id)
        .await?;
    Ok(())
}

/// What a person reads of an item before importing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    /// The item's name at the supplier.
    pub name: String,
    /// What the proposal says of it: a label, its value.
    pub facts: Vec<(String, String)>,
    /// The item itself, as it was read.
    pub item: Item,
}

/// An item of the supplier's as a read finds it, with what the shop's
/// import would make of each combination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The currency every amount is in: the one the shop buys in.
    pub currency: String,
    /// The country it was read for.
    pub ships_to: String,
    pub ships_from: Option<String>,
    pub pictures: Vec<String>,
    /// Its facts, in the supplier's order and words.
    pub properties: Vec<(String, String)>,
    /// What delivering one costs and takes, when the supplier delivers
    /// there.
    pub delivery: Option<(u64, Option<timada_catalog::DeliveryDays>)>,
    pub skus: Vec<ItemSku>,
    /// What the import would leave out, for the merchant to read.
    pub warnings: Vec<String>,
}

/// One combination of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSku {
    pub id: String,
    /// The values it takes: an option's name, its value, its picture.
    pub values: Vec<(String, String, Option<String>)>,
    /// What the supplier charges for one, delivery aside.
    pub charged_cents: Option<u64>,
    pub available: u32,
    /// What one costs the shop delivered, and the price its rule gives:
    /// `None` for a combination the import would leave out.
    pub imported: Option<(u64, u64)>,
}

/// A range of amounts in `currency`, as one when both ends are the same.
fn range(amounts: impl Iterator<Item = u64>, currency: &str) -> Option<String> {
    let (mut low, mut high) = (u64::MAX, 0);
    for amount in amounts {
        low = low.min(amount);
        high = high.max(amount);
    }
    match (low, high) {
        (u64::MAX, _) => None,
        (low, high) if low == high => Some(format!("{} {currency}", format_amount(low))),
        (low, high) => Some(format!(
            "{} to {} {currency}",
            format_amount(low),
            format_amount(high)
        )),
    }
}

/// Reads the item `ae_product_id` from AliExpress as the shop's import
/// would, and says what it would come to: `Err` with what the agent reads
/// when it cannot be imported. Two calls of the app's day.
pub async fn quote(
    aliexpress: &Aliexpress,
    store: &Executor,
    tenant: &TenantState,
    ae_product_id: &str,
) -> anyhow::Result<Result<Quote, String>> {
    quote_for(aliexpress, store, tenant, ae_product_id, None).await
}

/// [`quote`], read for the country `ships_to` in place of the one the
/// shop buys for: what the item would cost and take delivered there, and
/// what a sale there would leave, with the VAT of a sale in that country
/// and what a sale there costs the shop (#1114). The price is still the
/// shop's rule's: a country priced apart has its own once the item is
/// imported, and a product's page tells its margin there.
pub async fn quote_for(
    aliexpress: &Aliexpress,
    store: &Executor,
    tenant: &TenantState,
    ae_product_id: &str,
    ships_to: Option<&str>,
) -> anyhow::Result<Result<Quote, String>> {
    let Some(settings) = tenant.aliexpress.as_ref() else {
        return Ok(Err("set what the shop buys on AliExpress first".to_owned()));
    };
    let there;
    let settings = match ships_to {
        Some(country) => {
            there = timada_tenancy::AliexpressSettings {
                ship_to_country: country.to_ascii_uppercase(),
                ..settings.clone()
            };
            &there
        }
        None => settings,
    };
    let Some(company) = aliexpress.company_of(store, tenant).await? else {
        return Ok(Err("link the shop to its company first".to_owned()));
    };
    let Some(client) = aliexpress.client_of(store, &company)? else {
        return Ok(Err(
            "connect the company's AliExpress account first".to_owned()
        ));
    };
    let market = Aliexpress::market_of(settings);
    let said = |err: timada_aliexpress::AeError| {
        if err.gone {
            "AliExpress does not sell this product".to_owned()
        } else if err.retryable {
            "AliExpress did not answer; try again in a moment".to_owned()
        } else {
            format!("AliExpress refused: {}", err.message)
        }
    };
    let mut product: AeProduct = match client.product(ae_product_id, &market).await {
        Ok(product) => product,
        Err(err) => return Ok(Err(said(err))),
    };
    let currency = settings.currency.to_ascii_uppercase();
    // What the supplier charges for each, before anything is added.
    let charged: Vec<(String, Option<u64>)> = product
        .skus
        .iter()
        .map(|sku| (sku.id.clone(), sku.cost_cents))
        .collect();
    let mut facts = Vec::new();
    if let Some(picture) = product.images.first() {
        facts.push((FACT_PICTURE.to_owned(), picture.clone()));
    }
    let costs = |product: &AeProduct| {
        product
            .skus
            .iter()
            .filter_map(|sku| sku.cost_cents)
            .collect::<Vec<_>>()
    };
    if let Some(charged) = range(costs(&product).into_iter(), &currency) {
        facts.push(("What the supplier charges".to_owned(), charged));
    }
    let delivery = match client.delivery(&product, &market).await {
        Ok(delivery) => delivery,
        Err(err) => return Ok(Err(said(err))),
    };
    let delivered = delivery
        .as_ref()
        .map(|delivery| (delivery.fee_cents, delivery.days));
    if let Some(delivery) = &delivery {
        let fee = match delivery.fee_cents {
            0 => "free".to_owned(),
            fee => format!("{} {currency}", format_amount(fee)),
        };
        let days = match delivery.days {
            Some(days) if days.min == days.max => format!(", {} days", days.min),
            Some(days) => format!(", {} to {} days", days.min, days.max),
            None => String::new(),
        };
        facts.push((
            format!("Delivery to {}", market.ship_to_country),
            format!("{fee}{days}"),
        ));
        let charge = aliexpress
            .import_charge(&market, delivery.ships_from.as_deref(), crate::auth::now())
            .await;
        product.add_delivery(delivery, &market.currency, charge.as_ref());
    }
    let borders = Borders::of(store, tenant, settings, product.ships_from.as_deref()).await?;
    let mapped = match map_product(
        &product,
        &settings.currency,
        Pricer {
            pricing: tenant.aliexpress_pricing.as_ref(),
            at_border: borders.at(),
        },
    ) {
        Ok(mapped) => mapped,
        Err(err) => return Ok(Err(err.to_string())),
    };
    let prices: Vec<u64> = match mapped.seed.variants.is_empty() {
        true => mapped.seed.amount_cents.into_iter().collect(),
        false => mapped
            .seed
            .variants
            .iter()
            .map(|variant| variant.amount_cents)
            .collect(),
    };
    if let Some(priced) = range(prices.iter().copied(), &currency) {
        facts.push(("The price the shop's rule gives".to_owned(), priced));
    }
    // What a sale would leave, as the catalog will work it out once the
    // draft holds its cost: with the VAT of where the shop sells and what
    // a sale costs the shop beyond the goods.
    // A supplier's item leaves from outside the EU unless it meets no
    // border, which a company with the Import One-Stop Shop taxes apart.
    let vat = crate::margins::PriceVat::of(store, tenant).await?;
    let outside = borders != Borders::Free;
    let sale_costs = timada_catalog::load_sale_costs(store, &tenant.id).await?;
    // Asked about a country, the sale read is one there: its VAT and what
    // a sale there costs. Else the shop's usual sale.
    let shop = match ships_to {
        Some(country) => sale_costs.costs_in(&country.to_ascii_uppercase()),
        None => sale_costs.costs,
    };
    let vat_of = |price: u64| match ships_to {
        Some(country) => vat.rate_of_in(
            &country.to_ascii_uppercase(),
            timada_catalog::TAX_CATEGORY_STANDARD,
            outside,
            price,
            &currency,
        ),
        None => vat.rate_of(
            timada_catalog::TAX_CATEGORY_STANDARD,
            outside,
            price,
            &currency,
        ),
    };
    let left: Vec<i64> = prices
        .iter()
        .zip(&mapped.skus)
        .filter_map(|(price, sku)| {
            Margin::of(
                *price,
                &currency,
                vat_of(*price),
                UnitCosts {
                    cost_cents: Some(sku.cost_cents),
                    border_free: borders == Borders::Free,
                    inside: matches!(borders, Borders::Inside(_)),
                    ..UnitCosts::default()
                },
                shop.as_ref(),
            )
        })
        .map(|margin| margin.margin_cents())
        .collect();
    if let (Some(low), Some(high)) = (left.iter().min(), left.iter().max()) {
        let signed = |cents: &i64| {
            let sign = if *cents < 0 { "-" } else { "" };
            format!("{sign}{}", format_amount(cents.unsigned_abs()))
        };
        let value = if low == high {
            format!("{} {currency}", signed(low))
        } else {
            format!("{} to {} {currency}", signed(low), signed(high))
        };
        let label = match ships_to {
            Some(country) => format!(
                "What a sale in {} would leave",
                country.to_ascii_uppercase()
            ),
            None => "What a sale would leave".to_owned(),
        };
        facts.push((label, value));
    }
    let skus = product
        .skus
        .iter()
        .zip(&charged)
        .map(|(sku, (_, charged_cents))| ItemSku {
            id: sku.id.clone(),
            values: sku
                .properties
                .iter()
                .map(|property| {
                    (
                        property.name.clone(),
                        property.value.clone(),
                        property.image.clone(),
                    )
                })
                .collect(),
            charged_cents: *charged_cents,
            available: sku.available,
            imported: mapped
                .skus
                .iter()
                .zip(&prices)
                .find(|(mapped, _)| mapped.sku_id == sku.id)
                .map(|(mapped, price)| (mapped.cost_cents, *price)),
        })
        .collect();
    let item = Item {
        currency: currency.clone(),
        ships_to: market.ship_to_country.to_ascii_uppercase(),
        ships_from: product.ships_from.clone(),
        pictures: product.images.clone(),
        properties: product.properties.clone(),
        delivery: delivered,
        skus,
        warnings: mapped.warnings.clone(),
    };
    Ok(Ok(Quote {
        name: mapped.seed.name,
        facts,
        item,
    }))
}

/// Whether a proposal of `kind` is an import.
pub fn is_kind(kind: &str) -> bool {
    kind == KIND_IMPORT
}
