//! What a shop charges in a country it prices apart, proposed: the
//! country's rule (its currency, the multiplier and the ending that turn
//! the shop's price into the country's), and a price typed for a product
//! there, which stands before the one the rule gives.
//!
//! Each is read and applied through the command its own page uses, the
//! Markets page and a product's "Prices by country" tab, under the name of
//! the member who approved, and asks what those pages ask
//! (`products:manage`). A rule proposed for a country that is no market
//! yet opens it, and one whose three values are empty closes it: the
//! country pays the shop's own price again. A rule also says what the
//! country's imported products start from ([`MARKET_BASIS`]), and a price
//! typed for a product may come with the one a reduction is shown
//! against.
//!
//! What a sale to a country costs the shop where that is not its usual
//! ([`KIND_COUNTRY_COSTS`]) is one more, read and applied through the
//! Costs page's command.

use std::collections::BTreeMap;

use timada_catalog::{
    CountryCosts, HandPrice, MAX_FEE_BPS, MAX_IMPORT_BPS, MAX_MARKET_MULTIPLIER_BPS,
    MIN_MARKET_MULTIPLIER_BPS, Market, PriceEnding, normalize_country, parse_amount,
};
use timada_core::format_amount;
use timada_proposals::aggregator::Change;
use timada_proposals::{
    FIELD_COMPARE_AT, FIELD_PRICE, KIND_COUNTRY_COSTS, KIND_COUNTRY_PRICE, KIND_MARKET,
    ProposalState, compared_variant, is_compare_at, priced_variant, variant_compare_at_field,
    variant_price_field,
};
use timada_tenancy::{PERMISSION_PRODUCTS_MANAGE, PERMISSION_PRODUCTS_READ};

use crate::app::t::slug::markets::{multiplier_label, multiplier_of};
use crate::campaigns::{Made, refused};
use crate::cluster::Executor;
use crate::proposals::Subject;
use crate::sales_report::countries::country_name;
use crate::shop_setup::NotTaken;

/// The currency a market's shoppers pay in.
pub const MARKET_CURRENCY: &str = "market_currency";
/// What the shop's price, once in that currency, is multiplied by.
pub const MARKET_MULTIPLIER: &str = "market_multiplier";
/// What a price worked out is moved up to.
pub const MARKET_ENDING: &str = "market_ending";

/// What the market's rule starts from for the products linked to an item
/// of the supplier's: [`BASIS_PRICE`] or [`BASIS_COST`]; empty for a
/// country that is no market.
pub const MARKET_BASIS: &str = "market_basis";
/// The shop's price, like every other product.
pub const BASIS_PRICE: &str = "price";
/// What the supplier asks for the item delivered there.
pub const BASIS_COST: &str = "cost";

/// What sending a parcel to the country costs the shop, as `6.50`.
pub const COST_SHIPPING: &str = "cost_shipping";
/// What its border charges for one kind of item in a parcel.
pub const COST_IMPORT: &str = "cost_import";
/// And as a percentage of what the goods are worth, as `12.00`.
pub const COST_IMPORT_SHARE: &str = "cost_import_share";
/// The percentage the payment provider keeps of an amount paid from there.
pub const COST_FEE_PERCENT: &str = "cost_fee_percent";
/// And what it keeps of each payment whatever its amount.
pub const COST_FEE_FIXED: &str = "cost_fee_fixed";
/// The percentage turning the amount into the shop's currency costs.
pub const COST_CONVERSION: &str = "cost_conversion";

/// What a proposal that says amounts keeps beside them: the currency they
/// were said in, for the person who answers and for [`currency_moved`].
const AMOUNTS_IN: &str = "Amounts in";

/// Whether `field` of a proposal of `kind` is a sum of money, in the
/// currency of its subject.
fn is_amount(kind: &str, field: &str) -> bool {
    match kind {
        KIND_COUNTRY_PRICE => true,
        KIND_COUNTRY_COSTS => matches!(field, COST_SHIPPING | COST_IMPORT | COST_FEE_FIXED),
        _ => false,
    }
}

/// The currency the amounts of `changes` are said in, as the fact the
/// proposal keeps; `None` when it says none.
pub fn said_in(kind: &str, held: &Subject, changes: &[Change]) -> Option<(String, String)> {
    changes
        .iter()
        .any(|change| is_amount(kind, &change.field))
        .then(|| held.currency.clone())
        .flatten()
        .map(|currency| (AMOUNTS_IN.to_owned(), currency))
}

/// The currency the subject of `proposal` counts in now, when it is no
/// longer the one the amounts of `changes` were said in: 6.50 € is not
/// 6.50 £. `None` while it is, and for a proposal that sets no amount.
pub fn currency_moved(
    proposal: &ProposalState,
    held: &Subject,
    changes: &[Change],
) -> Option<String> {
    if !changes
        .iter()
        .any(|change| is_amount(&proposal.kind, &change.field) && !change.after.is_empty())
    {
        return None;
    }
    let said = proposal
        .facts
        .iter()
        .find(|fact| fact.label == AMOUNTS_IN)?;
    let now = held.currency.as_deref().unwrap_or_default();
    (said.value != now).then(|| now.to_owned())
}

/// Whether `kind` is one this module reads and applies.
pub fn is_kind(kind: &str) -> bool {
    matches!(kind, KIND_MARKET | KIND_COUNTRY_PRICE | KIND_COUNTRY_COSTS)
}

/// What a change of `kind` needs: to see its subject, and to make it.
pub fn permissions(kind: &str) -> Option<(&'static str, &'static str)> {
    is_kind(kind).then_some((PERMISSION_PRODUCTS_READ, PERMISSION_PRODUCTS_MANAGE))
}

pub fn kind_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        KIND_MARKET => "Prices in a country",
        KIND_COUNTRY_PRICE => "Price in a country",
        KIND_COUNTRY_COSTS => "Costs of a sale to a country",
        _ => return None,
    })
}

/// A field of a market's rule, for a person.
pub fn field_label(field: &str) -> Option<&'static str> {
    Some(match field {
        MARKET_CURRENCY => "Currency its shoppers pay in",
        MARKET_MULTIPLIER => "Multiplier of the shop's price (0.50 to 5.00)",
        MARKET_ENDING => "Prices end (cent, 90, 99, whole or 9)",
        MARKET_BASIS => {
            "Imported products start from (price: the shop's price; cost: what the supplier asks delivered there)"
        }
        COST_SHIPPING => "Sending a parcel there (empty: the shop's usual)",
        COST_IMPORT => {
            "Its border, for one kind of item in a parcel (empty: nothing beside a %, the shop's usual when both are empty)"
        }
        COST_IMPORT_SHARE => {
            "Its border, as a % of the goods' worth (empty: nothing beside an amount, the shop's usual when both are empty)"
        }
        COST_FEE_PERCENT => "Payment fee there, % (empty: the shop's usual)",
        COST_FEE_FIXED => "Payment fee there, for each payment (empty: the shop's usual)",
        COST_CONVERSION => "Turning the amount into the shop's currency, % (empty: nothing)",
        _ => return None,
    })
}

/// The subject of a product's prices in a country: the product, then the
/// country.
pub fn country_price_subject(product_id: &str, country: &str) -> String {
    format!("{product_id}:{country}")
}

/// The product and the country a subject of [`KIND_COUNTRY_PRICE`] names.
pub fn priced_in(subject_id: &str) -> Option<(&str, &str)> {
    subject_id
        .rsplit_once(':')
        .filter(|(product_id, country)| !product_id.is_empty() && !country.is_empty())
}

/// What one of the product `product_id` (`variant_id` `None`) or of one of
/// its variants leaves when it is sold at `price_cents` in the country of
/// `market`, in the product's own currency, which is named with it
/// (#1114): with the VAT of a sale there, what a sale there costs the
/// shop, what its supplier asks for it delivered there where a read said,
/// and the price read at the day's rate when the country pays in another
/// currency. `None` when its cost is not known, the product has no price
/// of its own, or no rate could be read: nothing is told then.
pub async fn left_there(
    store: &Executor,
    tenant_id: &str,
    product_id: &str,
    market: &Market,
    variant_id: Option<&str>,
    price_cents: u64,
    rates: &dyn crate::ecb::EuroRates,
) -> anyhow::Result<Option<(i64, String)>> {
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let Some(product) = catalog.load_product(product_id).await? else {
        return Ok(None);
    };
    let Some(own_currency) = product.currency().map(str::to_owned) else {
        return Ok(None);
    };
    let Some(tenant) = timada_tenancy::Command(store.clone())
        .load_tenant(tenant_id)
        .await?
    else {
        return Ok(None);
    };
    let own = catalog.load_product_costs(product_id).await?;
    let costs = match catalog
        .load_supplier_costs(product_id, &market.country)
        .await?
    {
        Some(there) => own.in_country(&there),
        None => own,
    };
    let vat = crate::margins::PriceVat::of(store, &tenant).await?;
    // Where its goods leave from only counts for a company with the
    // Import One-Stop Shop: no other is asked whose item it is.
    let supplied = vat.profile.ioss_registered
        && timada_aliexpress::Command::new(store.clone(), tenant_id)
            .load_link_of_product(product_id)
            .await?
            .is_some();
    let sale_costs = catalog.load_sale_costs().await?;
    let day = timada_core::civil::format_date(crate::auth::now());
    let sale = crate::margins::sale_in(
        rates,
        &sale_costs,
        std::slice::from_ref(market),
        &market.country,
        &own_currency,
        &day,
    )
    .await;
    let vat_bps = vat.rate_of_in(
        &sale.country,
        product.tax_category(),
        costs.leaves_from_outside(supplied),
        price_cents,
        &sale.currency,
    );
    Ok(sale
        .margin(
            price_cents,
            &own_currency,
            vat_bps,
            costs.unit_costs(variant_id),
        )
        .map(|margin| (margin.margin_cents(), own_currency)))
}

/// `value` as a proposal of `kind` keeps it in `field`: as the command
/// that writes it would keep it.
pub fn normalized(kind: &str, field: &str, value: &str) -> Result<String, NotTaken> {
    let value = value.trim();
    // A share of an amount, as `2.90`, at most `most` hundredths of a
    // percent.
    let percent = |most: u32| {
        parse_amount(value)
            .ok()
            .and_then(|bps| u32::try_from(bps).ok())
            .filter(|bps| *bps <= most)
            .map(|bps| format_amount(u64::from(bps)))
            .ok_or_else(|| {
                NotTaken(format!(
                    "« {value} » is no percentage from 0 to {}",
                    format_amount(u64::from(most))
                ))
            })
    };
    match (kind, field) {
        // The three empty together close the country: `whole` says so.
        (KIND_MARKET, MARKET_CURRENCY | MARKET_MULTIPLIER | MARKET_ENDING | MARKET_BASIS)
            if value.is_empty() =>
        {
            Ok(String::new())
        }
        (KIND_MARKET, MARKET_BASIS) => [BASIS_PRICE, BASIS_COST]
            .into_iter()
            .find(|word| word.eq_ignore_ascii_case(value))
            .map(str::to_owned)
            .ok_or_else(|| {
                NotTaken(
                    "imported products start from « price » (the shop's) or « cost » (the supplier's there)"
                        .to_owned(),
                )
            }),
        // Empty is the shop's usual.
        (KIND_COUNTRY_COSTS, _) if value.is_empty() => Ok(String::new()),
        (KIND_COUNTRY_COSTS, COST_IMPORT_SHARE) => percent(MAX_IMPORT_BPS),
        (KIND_COUNTRY_COSTS, COST_FEE_PERCENT | COST_CONVERSION) => percent(MAX_FEE_BPS),
        (KIND_COUNTRY_COSTS, _) => parse_amount(value)
            .map(format_amount)
            .map_err(|_| NotTaken(format!("« {value} » is no amount"))),
        (KIND_MARKET, MARKET_CURRENCY) => timada_catalog::normalize_currency(value)
            .map_err(|_| NotTaken(format!("« {value} » is no currency the shop prices in"))),
        (KIND_MARKET, MARKET_MULTIPLIER) => multiplier_of(value)
            .filter(|_| !value.is_empty())
            .filter(|bps| (MIN_MARKET_MULTIPLIER_BPS..=MAX_MARKET_MULTIPLIER_BPS).contains(bps))
            .map(multiplier_label)
            .ok_or_else(|| {
                NotTaken(format!(
                    "a multiplier is a number from {} to {}, as 1.10",
                    multiplier_label(MIN_MARKET_MULTIPLIER_BPS),
                    multiplier_label(MAX_MARKET_MULTIPLIER_BPS)
                ))
            }),
        (KIND_MARKET, MARKET_ENDING) => PriceEnding::parse(&value.to_ascii_lowercase())
            .map(|ending| ending.as_str().to_owned())
            .ok_or_else(|| NotTaken("prices end in cent, 90, 99, whole or 9".to_owned())),
        // Empty leaves the thing to the country's rule.
        (KIND_COUNTRY_PRICE, _) if value.is_empty() => Ok(String::new()),
        (KIND_COUNTRY_PRICE, _) => parse_amount(value)
            .ok()
            .filter(|cents| *cents > 0)
            .map(format_amount)
            .ok_or_else(|| NotTaken(format!("« {value} » is no price"))),
        _ => Ok(value.to_owned()),
    }
}

fn values<const N: usize>(pairs: [(&str, String); N]) -> BTreeMap<String, String> {
    pairs
        .into_iter()
        .map(|(field, value)| (field.to_owned(), value))
        .collect()
}

/// What a proposal of `kind` is about, as the shop holds it now. A country
/// that is no market yet holds an empty rule: there to be set. A product's
/// prices in a country are the ones typed there, empty for a thing left to
/// the rule; `None` for a country the shop does not price apart.
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
) -> anyhow::Result<Option<Subject>> {
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    match kind {
        KIND_MARKET => {
            let Ok(country) = normalize_country(subject_id) else {
                return Ok(None);
            };
            if country != subject_id {
                return Ok(None);
            }
            let markets = catalog.load_markets().await?;
            let held = markets.iter().find(|market| market.country == country);
            let from_cost = catalog.load_cost_based_markets().await?.contains(&country);
            Ok(Some(Subject {
                name: format!("Prices in {}", country_name(&country)),
                values: match held {
                    Some(market) => values([
                        (MARKET_CURRENCY, market.currency.clone()),
                        (MARKET_MULTIPLIER, multiplier_label(market.multiplier_bps)),
                        (MARKET_ENDING, market.ending.as_str().to_owned()),
                        (
                            MARKET_BASIS,
                            if from_cost { BASIS_COST } else { BASIS_PRICE }.to_owned(),
                        ),
                    ]),
                    None => values([
                        (MARKET_CURRENCY, String::new()),
                        (MARKET_MULTIPLIER, String::new()),
                        (MARKET_ENDING, String::new()),
                        (MARKET_BASIS, String::new()),
                    ]),
                },
                currency: held.map(|market| market.currency.clone()),
            }))
        }
        KIND_COUNTRY_PRICE => {
            let Some((product_id, country)) = priced_in(subject_id) else {
                return Ok(None);
            };
            let markets = catalog.load_markets().await?;
            let Some(market) = markets.iter().find(|market| market.country == country) else {
                return Ok(None);
            };
            let Some(product) = catalog
                .load_product(product_id)
                .await?
                .filter(|product| !product.is_archived() && !product.is_deleted())
            else {
                return Ok(None);
            };
            let held = catalog.load_market_price(product_id, market).await?;
            let typed = |variant_id: Option<&str>| {
                held.as_ref()
                    .filter(|held| held.is_by_hand(variant_id))
                    .and_then(|held| held.amount_of(variant_id))
                    .map(|amount| format_amount(amount.amount_cents))
                    .unwrap_or_default()
            };
            let compared = |variant_id: Option<&str>| {
                held.as_ref()
                    .filter(|held| held.is_by_hand(variant_id))
                    .and_then(|held| held.amount_of(variant_id))
                    .and_then(|amount| amount.compare_at_cents)
                    .map(format_amount)
                    .unwrap_or_default()
            };
            let values = product
                .shop_amounts()
                .into_iter()
                .flat_map(|thing| match thing.variant_id.as_deref() {
                    Some(variant_id) => [
                        (variant_price_field(variant_id), typed(Some(variant_id))),
                        (
                            variant_compare_at_field(variant_id),
                            compared(Some(variant_id)),
                        ),
                    ],
                    None => [
                        (FIELD_PRICE.to_owned(), typed(None)),
                        (FIELD_COMPARE_AT.to_owned(), compared(None)),
                    ],
                })
                .collect();
            Ok(Some(Subject {
                name: format!("{} in {}", product.name, country_name(country)),
                values,
                currency: Some(market.currency.clone()),
            }))
        }
        KIND_COUNTRY_COSTS => {
            let Ok(country) = normalize_country(subject_id) else {
                return Ok(None);
            };
            if country != subject_id {
                return Ok(None);
            }
            let said = catalog.load_sale_costs().await?;
            let there = said.countries.get(&country).copied().unwrap_or_default();
            let amount = |cents: Option<u64>| cents.map(format_amount).unwrap_or_default();
            let share = |bps: Option<u32>| amount(bps.map(u64::from));
            Ok(Some(Subject {
                name: format!("Costs of a sale to {}", country_name(&country)),
                values: values([
                    (COST_SHIPPING, amount(there.shipping_cents)),
                    (COST_IMPORT, amount(there.import_cents)),
                    (COST_IMPORT_SHARE, share(there.import_bps)),
                    (COST_FEE_PERCENT, share(there.payment_fee_bps)),
                    (COST_FEE_FIXED, amount(there.payment_fee_cents)),
                    (
                        COST_CONVERSION,
                        share(Some(there.conversion_bps).filter(|bps| *bps > 0)),
                    ),
                ]),
                currency: said.costs.map(|costs| costs.currency),
            }))
        }
        _ => Ok(None),
    }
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

/// What the values of a proposal must say together: a market has a
/// currency, a multiplier and an ending.
pub fn whole(kind: &str, held: &Subject, changes: &[Change]) -> Result<(), NotTaken> {
    let ends = |field: &str| ends_at(held, changes, field);
    if kind == KIND_MARKET {
        let missing = [MARKET_CURRENCY, MARKET_MULTIPLIER, MARKET_ENDING]
            .into_iter()
            .filter(|field| ends(field).is_empty())
            .count();
        return match missing {
            0 => Ok(()),
            // Closed: it starts from nothing of its own any more.
            3 if ends(MARKET_BASIS).is_empty() => Ok(()),
            3 => Err(NotTaken(
                "a country that pays the shop's price again says nothing of what its imports start from"
                    .to_owned(),
            )),
            _ => Err(NotTaken(
                "a country priced apart has a currency, a multiplier and an ending".to_owned(),
            )),
        };
    }
    if kind == KIND_COUNTRY_PRICE {
        // A reduction is shown against a price above the one typed there.
        // One the proposal leaves as it is goes by the price: it stays
        // while still above it, as when the price is typed on the page.
        for change in changes.iter().filter(|c| is_compare_at(&c.field)) {
            let (field, compare_at) = (change.field.as_str(), change.after.as_str());
            if compare_at.is_empty() {
                continue;
            }
            let price = ends(&match compared_variant(field) {
                Some(variant_id) => variant_price_field(variant_id),
                None => FIELD_PRICE.to_owned(),
            });
            if price.is_empty() {
                return Err(NotTaken(
                    "a price a reduction is shown against goes with a price typed for the country"
                        .to_owned(),
                ));
            }
            if parse_amount(compare_at).ok() <= parse_amount(price).ok() {
                return Err(NotTaken(format!(
                    "a reduction is shown against a price above the one asked: {compare_at} is not above {price}"
                )));
            }
        }
    }
    Ok(())
}

/// Whether the shop would show the reductions `changes` announce in a
/// country: the price one is shown against is at most the lowest the
/// country was shown for the thing over the thirty days before the price it
/// goes with (the price it sees crossed out while a reduction is on), so a
/// reduction is measured from a price its shoppers really had
/// ([`compare_at_ceiling`](timada_catalog::CountryPriceState::compare_at_ceiling)).
/// A product that is not on sale had none. Asked when a proposal is
/// prepared, and again when it is approved with what the member typed.
pub async fn check(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
    held: &Subject,
    changes: &[Change],
) -> anyhow::Result<Result<(), NotTaken>> {
    if kind != KIND_COUNTRY_PRICE {
        return Ok(Ok(()));
    }
    let asked: Vec<&Change> = changes
        .iter()
        .filter(|change| is_compare_at(&change.field) && !change.after.is_empty())
        .filter(|change| held.value(&change.field) != Some(change.after.as_str()))
        .collect();
    let Some((product_id, country)) = priced_in(subject_id).filter(|_| !asked.is_empty()) else {
        return Ok(Ok(()));
    };
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let markets = catalog.load_markets().await?;
    let shown = match markets.iter().find(|market| market.country == country) {
        Some(market) => catalog.load_market_price(product_id, market).await?,
        None => None,
    };
    // What a draft costs in a country is worked out from the day it is
    // priced: nobody was asked it.
    let Some(product) = catalog
        .load_product(product_id)
        .await?
        .filter(|product| product.is_published())
    else {
        return Ok(Err(NotTaken(
            "the product is not on sale: a reduction is measured from a price its shoppers had"
                .to_owned(),
        )));
    };
    for change in asked {
        let variant_id = compared_variant(&change.field);
        let price_field = match variant_id {
            Some(variant_id) => variant_price_field(variant_id),
            None => FIELD_PRICE.to_owned(),
        };
        // `whole` asked for the price already, and that it is below.
        let (Ok(price), Ok(compare_at)) = (
            parse_amount(ends_at(held, changes, &price_field)),
            parse_amount(&change.after),
        ) else {
            continue;
        };
        let Some(most) = shown.as_ref().and_then(|shown| {
            let since = product.on_sale_since(variant_id);
            shown.compare_at_ceiling(variant_id, price, crate::auth::now(), since)
        }) else {
            return Ok(Err(NotTaken(
                "the country was shown no price for it yet: a reduction is measured from one its shoppers had"
                    .to_owned(),
            )));
        };
        if most <= price {
            return Ok(Err(NotTaken(format!(
                "over the thirty days before, the country was shown no price above {}: there is no reduction to announce",
                format_amount(price)
            ))));
        }
        if compare_at > most {
            return Ok(Err(NotTaken(format!(
                "a reduction there is shown against at most {}, the lowest the country was shown over the thirty days before: {} is above it",
                format_amount(most),
                change.after
            ))));
        }
    }
    Ok(Ok(()))
}

/// What a person should see before approving `changes`, a sentence each: a
/// country that says one part of its border, an amount for each kind of
/// item or a share of the goods' worth, says the whole of it
/// ([`CountryCosts::import_cents`]), so the shop's usual for the other part
/// no longer counts there.
pub async fn marks(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    held: &Subject,
    changes: &[Change],
) -> anyhow::Result<Vec<String>> {
    let border = [COST_IMPORT, COST_IMPORT_SHARE];
    if kind != KIND_COUNTRY_COSTS
        || !changes
            .iter()
            .any(|change| border.contains(&change.field.as_str()) && change.before != change.after)
    {
        return Ok(Vec::new());
    }
    let [amount, share] = border.map(|field| ends_at(held, changes, field));
    let Some(usual) = timada_catalog::Command::new(store.clone(), tenant_id)
        .load_sale_costs()
        .await?
        .costs
    else {
        return Ok(Vec::new());
    };
    let share_of = |share: &str| format!("{share} % of what the goods are worth");
    let (says, left) = match (amount.is_empty(), share.is_empty()) {
        (true, false) if usual.import_cents > 0 => (
            share_of(share),
            format!(
                "{} {} for each kind of item",
                format_amount(usual.import_cents),
                usual.currency
            ),
        ),
        (false, true) if usual.import_bps > 0 => (
            format!("{amount} {} for each kind of item", usual.currency),
            share_of(&format_amount(u64::from(usual.import_bps))),
        ),
        _ => return Ok(Vec::new()),
    };
    Ok(vec![format!(
        "Its border comes to {says}, and nothing else: the shop's usual {left} no longer counts there. A country that says one of the two says the whole of its border."
    )])
}

/// The market a proposal's values end at, for the country `country`.
fn market_of(country: &str, held: &Subject, changes: &[Change]) -> Option<Market> {
    Some(Market {
        country: country.to_owned(),
        currency: ends_at(held, changes, MARKET_CURRENCY).to_owned(),
        multiplier_bps: multiplier_of(ends_at(held, changes, MARKET_MULTIPLIER))?,
        ending: PriceEnding::parse(ends_at(held, changes, MARKET_ENDING))?,
    })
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
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let said = |err: &dyn std::fmt::Display| refused(format!("The shop refused it: {err}."));
    match proposal.kind.as_str() {
        KIND_MARKET => {
            let country = proposal.subject_id.as_str();
            let ends = |field: &str| ends_at(held, changes, field);
            let made = if [MARKET_CURRENCY, MARKET_MULTIPLIER, MARKET_ENDING]
                .into_iter()
                .all(|field| ends(field).is_empty())
            {
                catalog.close_market(actor, country).await
            } else {
                let Some(market) = market_of(country, held, changes) else {
                    return said(
                        &"a country priced apart has a currency, a multiplier and an ending",
                    );
                };
                // With what its imports start from, in one write: a node
                // that stops leaves no country opened half the way.
                match ends(MARKET_BASIS) {
                    "" => catalog.open_market(actor, market).await,
                    basis => {
                        catalog
                            .open_market_from(actor, market, basis == BASIS_COST)
                            .await
                    }
                }
            };
            match made {
                Ok(()) => Ok(Made::Done),
                Err(err) if err.is_store_fault() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_COUNTRY_COSTS => {
            let ends = |field: &str| ends_at(held, changes, field);
            let amount = |field: &str| {
                parse_amount(ends(field))
                    .ok()
                    .filter(|_| !ends(field).is_empty())
            };
            let share = |field: &str| amount(field).and_then(|bps| u32::try_from(bps).ok());
            let costs = CountryCosts {
                shipping_cents: amount(COST_SHIPPING),
                import_cents: amount(COST_IMPORT),
                import_bps: share(COST_IMPORT_SHARE),
                payment_fee_bps: share(COST_FEE_PERCENT),
                payment_fee_cents: amount(COST_FEE_FIXED),
                conversion_bps: share(COST_CONVERSION).unwrap_or(0),
            };
            match catalog
                .set_country_costs(actor, &proposal.subject_id, costs)
                .await
            {
                Ok(()) => Ok(Made::Done),
                Err(err) if err.is_store_fault() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        KIND_COUNTRY_PRICE => {
            let Some((product_id, country)) = priced_in(&proposal.subject_id) else {
                return said(&"it names no product and country");
            };
            let markets = catalog.load_markets().await?;
            let Some(market) = markets.iter().find(|market| market.country == country) else {
                return said(&"the shop no longer prices this country apart");
            };
            let typed = catalog.load_market_price(product_id, market).await?;
            let ends = |field: &str| ends_at(held, changes, field);
            let sum = |typed: &str| parse_amount(typed).ok().filter(|cents| *cents > 0);
            // The things the proposal still changes something of: a price,
            // the price a reduction is shown against, or both.
            let things: std::collections::BTreeSet<Option<&str>> = changes
                .iter()
                .filter(|change| held.value(&change.field) != Some(change.after.as_str()))
                .map(|change| {
                    priced_variant(&change.field).or_else(|| compared_variant(&change.field))
                })
                .collect();
            let mut prices: Vec<HandPrice> = Vec::with_capacity(things.len());
            for variant_id in things {
                let (price_field, compare_field) = match variant_id {
                    Some(variant_id) => (
                        variant_price_field(variant_id),
                        variant_compare_at_field(variant_id),
                    ),
                    None => (FIELD_PRICE.to_owned(), FIELD_COMPARE_AT.to_owned()),
                };
                let amount_cents = sum(ends(&price_field));
                let compare_at_cents = if changes.iter().any(|c| c.field == compare_field) {
                    sum(ends(&compare_field))
                } else {
                    // The price a reduction is shown against stays while it
                    // is still above the new price.
                    typed
                        .as_ref()
                        .filter(|typed| typed.is_by_hand(variant_id))
                        .and_then(|typed| typed.amount_of(variant_id))
                        .and_then(|amount| amount.compare_at_cents)
                        .filter(|compare_at| amount_cents.is_some_and(|cents| *compare_at > cents))
                };
                prices.push(HandPrice {
                    variant_id: variant_id.map(str::to_owned),
                    amount_cents,
                    compare_at_cents,
                });
            }
            match catalog
                .set_country_prices(actor, product_id, country, &prices)
                .await
            {
                Ok(()) => Ok(Made::Done),
                Err(err) if err.is_store_fault() => Err(err.into()),
                Err(err) => said(&err),
            }
        }
        _ => refused("Nothing applies this kind of change."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_markets_rule_is_kept_as_the_markets_page_keeps_it() {
        let kept =
            |field: &str, value: &str| normalized(KIND_MARKET, field, value).map_err(|no| no.0);
        assert_eq!(kept(MARKET_CURRENCY, " gbp ").unwrap(), "GBP");
        assert_eq!(kept(MARKET_MULTIPLIER, "1,1").unwrap(), "1.10");
        assert_eq!(kept(MARKET_MULTIPLIER, "2").unwrap(), "2.00");
        assert_eq!(kept(MARKET_ENDING, "Whole").unwrap(), "whole");
        assert_eq!(kept(MARKET_ENDING, "99").unwrap(), "99");
        for (field, value) in [
            (MARKET_CURRENCY, "XXX"),
            (MARKET_MULTIPLIER, "9"),
            (MARKET_MULTIPLIER, "0.2"),
            (MARKET_ENDING, "95"),
        ] {
            assert!(kept(field, value).is_err(), "{field} {value}");
        }
    }

    #[test]
    fn a_country_price_is_an_amount_or_left_to_the_rule() {
        let kept =
            |value: &str| normalized(KIND_COUNTRY_PRICE, FIELD_PRICE, value).map_err(|no| no.0);
        assert_eq!(kept("39,9").unwrap(), "39.90");
        assert_eq!(kept(" ").unwrap(), "");
        assert!(kept("0").is_err());
        assert!(kept("cheap").is_err());
    }

    #[test]
    fn a_subject_names_the_product_then_the_country() {
        let subject = country_price_subject("01HPRODUCT", "GB");
        assert_eq!(priced_in(&subject), Some(("01HPRODUCT", "GB")));
        assert_eq!(priced_in("GB"), None);
        assert_eq!(priced_in(":GB"), None);
    }

    #[test]
    fn a_market_needs_its_three_values() {
        let held = Subject {
            name: "Prices in the United Kingdom".to_owned(),
            values: values([
                (MARKET_CURRENCY, String::new()),
                (MARKET_MULTIPLIER, String::new()),
                (MARKET_ENDING, String::new()),
            ]),
            currency: None,
        };
        let change = |field: &str, after: &str| Change {
            field: field.to_owned(),
            before: String::new(),
            after: after.to_owned(),
        };
        let two = [
            change(MARKET_CURRENCY, "GBP"),
            change(MARKET_MULTIPLIER, "1.00"),
        ];
        assert!(whole(KIND_MARKET, &held, &two).is_err());
        let three = [
            change(MARKET_CURRENCY, "GBP"),
            change(MARKET_MULTIPLIER, "1.10"),
            change(MARKET_ENDING, "99"),
        ];
        assert!(whole(KIND_MARKET, &held, &three).is_ok());
        assert_eq!(
            market_of("GB", &held, &three),
            Some(Market {
                country: "GB".to_owned(),
                currency: "GBP".to_owned(),
                multiplier_bps: 11_000,
                ending: PriceEnding::NinetyNine,
            })
        );
    }
}
