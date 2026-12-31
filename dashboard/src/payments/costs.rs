//! What a sale is expected to carry in VAT, and the costs of a held order
//! said again once it is worth less.
//!
//! An order keeps what it cost when its payment was asked for
//! (`Order::CostsKept`): the goods, and beyond them the carrier, the
//! border, the shop's fixed costs, the payment's fee and the VAT it is
//! expected to carry. While its money is only held, an answer about goods
//! its supplier no longer had may make it worth less: the goods left it,
//! or cheaper ones are sent in their place, and the card is held for the
//! new total. The fee, the border's share and the VAT of the old total
//! would then be kept with an order worth less, and its profit told too
//! low until its invoice says otherwise (#1082). So the costs are said
//! again ([`say_again`]), by the saga that hears the answer
//! ([`order_payments_subscription`](super::order_payments_subscription)).
//!
//! An answer given once the money was taken changes nothing here: the
//! order stays worth what was charged, and what goes back is a refund.

use evento::Evento;
use timada_invoicing::rates::{EURO, POUND};
use timada_invoicing::tax::{self, Destination, TaxProfile};
use timada_orders::{OrderLine, Reckoned};

use super::DASHBOARD_ACTOR;
use crate::ecb::{EuroRates, RateAnswer};

/// What was sold, as its VAT is worked out from: the lines, the currency
/// they are paid in, what a discount code took off them and what the
/// shipping was charged.
pub(crate) struct Sold<'a> {
    pub lines: &'a [OrderLine],
    pub currency: &'a str,
    pub discount_cents: u64,
    pub shipping_cents: u64,
}

/// Which of `lines` leave from outside the EU for `destination`, as the
/// invoice will ask: a company with the Import One-Stop Shop has them
/// taxed apart, and no other sale is asked (the list is then empty).
async fn outside_of<E: evento::Executor + Clone>(
    store: &E,
    tenant_id: &str,
    profile: TaxProfile,
    destination: &Destination,
    lines: &[OrderLine],
) -> anyhow::Result<Vec<bool>> {
    let mut outside = Vec::new();
    if tax::takes_imports(profile, destination) {
        let mut known: std::collections::BTreeMap<&str, bool> = std::collections::BTreeMap::new();
        for line in lines {
            let product_id = line.product_id.as_str();
            let sent = match known.get(product_id) {
                Some(sent) => *sent,
                None => {
                    let sent = crate::invoicing::sent_from_outside(
                        store,
                        tenant_id,
                        product_id,
                        &destination.country,
                    )
                    .await?;
                    known.insert(product_id, sent);
                    sent
                }
            };
            outside.push(sent);
        }
    }
    Ok(outside)
}

/// Whether the shopper of `order` is asked for VAT and customs duty when
/// the parcel arrives, on goods the total they paid holds none for
/// ([`tax::ExpectedVat::at_delivery`]): what the order's confirmation
/// tells them (#1094). Reckoned as their checkout did, without the day's
/// rates: a parcel priced in another currency than its limit's is taken
/// to be under it, so the mail says what the page they paid on said.
/// `false` for a shop that sells as no company.
pub(crate) async fn taxed_at_delivery<E: evento::Executor + Clone>(
    store: &E,
    tenant_id: &str,
    order: &timada_orders::OrderState,
) -> anyhow::Result<bool> {
    let tenancy = timada_tenancy::Command(store.clone());
    let company = match tenancy.load_tenant_any(tenant_id).await? {
        Some(tenant) => tenancy.load_company_of(&tenant).await?,
        None => None,
    };
    let Some(company) = company else {
        return Ok(false);
    };
    let profile = crate::invoicing::tax_profile_of(&company);
    let destination = Destination {
        country: order.shipping.country.clone(),
        postal_code: order.shipping.postal_code.clone(),
        vat_number: None,
    };
    let lines: Vec<(&str, u64)> = order
        .lines
        .iter()
        .map(|line| (line.tax_category(), line.amount_cents()))
        .collect();
    let outside = outside_of(store, tenant_id, profile, &destination, &order.lines).await?;
    Ok(tax::expected_vat(
        profile,
        &destination,
        &tax::Charged {
            lines: &lines,
            outside: &outside,
            currency: &order.currency,
            discount_cents: order
                .discount
                .as_ref()
                .map_or(0, |discount| discount.amount_cents),
            shipping_cents: order
                .shipping_charge
                .as_ref()
                .map_or(0, |shipping| shipping.amount_cents),
            euro_rate: None,
            pound_rate: None,
        },
    )
    .at_delivery)
}

/// The VAT a sale of `sold` going to `destination` at `now` is expected to
/// carry, taxed as its invoice will be: the discount off the lines and the
/// shipping on them before a parcel is held against its limit, the goods
/// sent from outside the EU taxed apart for a company with the Import
/// One-Stop Shop, and a parcel priced in another currency than its
/// limit's measured at the day's rates (135 £ to Great Britain, 150 € of
/// goods from outside the EU). A rate that cannot be read leaves the
/// parcel taken to be under its limit; the invoice says what it carried.
pub(crate) async fn expected_vat(
    store: &Evento,
    rates: &dyn EuroRates,
    tenant_id: &str,
    profile: TaxProfile,
    destination: &Destination,
    sold: Sold<'_>,
    now: u64,
) -> anyhow::Result<u64> {
    let lines: Vec<(&str, u64)> = sold
        .lines
        .iter()
        .map(|line| (line.tax_category(), line.amount_cents()))
        .collect();
    let outside = outside_of(store, tenant_id, profile, destination, sold.lines).await?;
    let day = timada_core::civil::format_date(now);
    let rate_of = async |currency: &str| match rates.rate_on(currency, &day).await {
        RateAnswer::Rate(rate) => Some(rate),
        RateAnswer::NoSuchCurrency | RateAnswer::Unavailable(_) => None,
    };
    let euro_rate = if sold.currency.eq_ignore_ascii_case(EURO) {
        None
    } else {
        rate_of(sold.currency).await
    };
    let pound_rate = if tax::needs_pound_rate(profile, destination, sold.currency) {
        rate_of(POUND).await
    } else {
        None
    };
    Ok(tax::expected_vat_cents(
        profile,
        destination,
        &tax::Charged {
            lines: &lines,
            outside: &outside,
            currency: sold.currency,
            discount_cents: sold.discount_cents,
            shipping_cents: sold.shipping_cents,
            euro_rate: euro_rate.as_ref(),
            pound_rate: pound_rate.as_ref(),
        },
    ))
}

/// Says again what the order `order_id` costs, after the answer written at
/// `version` of its stream at `at` (unix seconds) about goods its supplier
/// no longer had, when that answer was given while its money was only held
/// and the costs it keeps are older than it: reckoned as the order now
/// stands, with the VAT it is now expected to carry. Whether it was said.
///
/// Nothing is said of an order that kept no costs, of one cancelled, of an
/// answer given once the money was taken, nor twice of one answer: read
/// again from the start, the costs kept since are left alone, whatever the
/// catalog says by then.
pub(crate) async fn say_again(
    store: &Evento,
    rates: &dyn EuroRates,
    tenant_id: &str,
    order_id: &str,
    (version, at): (u16, u64),
) -> anyhow::Result<bool> {
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let Some(order) = orders.load_order(order_id).await? else {
        return Ok(false);
    };
    let held = order
        .replacements
        .iter()
        .any(|answer| answer.version == version && !answer.paid);
    if !held
        || order.status == timada_orders::OrderStatus::Cancelled
        || order.costs.is_none()
        || order.costs_version.is_some_and(|kept| kept > version)
    {
        return Ok(false);
    }
    let day = timada_core::civil::format_date(at);
    let costs = match orders.costs_as_it_stands(&order, None).await? {
        Reckoned::Costs(costs) => costs,
        // Paid in another currency than the shop's costs: at the day's
        // rate, as when it was placed.
        Reckoned::In(theirs) => {
            match crate::ecb::cross(rates, &order.currency, &theirs, &day).await {
                Ok(rate) => match orders.costs_as_it_stands(&order, Some(rate.micros)).await? {
                    Reckoned::Costs(costs) => costs,
                    Reckoned::In(_) => None,
                },
                Err(reason) => {
                    tracing::warn!(tenant = %tenant_id, order = %order_id, currency = %order.currency, costs_currency = %theirs, ?reason, "no rate between the payment's currency and the shop's costs: the order keeps the costs it had");
                    None
                }
            }
        }
    };
    let Some(mut costs) = costs else {
        return Ok(false);
    };
    let tenancy = timada_tenancy::Command(store.clone());
    let company = match tenancy.load_tenant_any(tenant_id).await? {
        Some(tenant) => tenancy.load_company_of(&tenant).await?,
        None => None,
    };
    // No sale is made without a company: one gone since leaves the costs
    // as they were.
    let Some(company) = company else {
        return Ok(false);
    };
    // A business buyer's number, as their request to pay gave it.
    let vat_number = match orders.load_cart(&order.cart_id).await? {
        Some(cart) => cart
            .requests
            .last()
            .and_then(|request| request.vat_number.clone()),
        None => None,
    };
    let destination = Destination {
        country: order.shipping.country.clone(),
        postal_code: order.shipping.postal_code.clone(),
        vat_number,
    };
    costs.vat_cents = expected_vat(
        store,
        rates,
        tenant_id,
        crate::invoicing::tax_profile_of(&company),
        &destination,
        Sold {
            lines: &order.lines,
            currency: &order.currency,
            discount_cents: order
                .discount
                .as_ref()
                .map_or(0, |discount| discount.amount_cents),
            shipping_cents: order
                .shipping_charge
                .as_ref()
                .map_or(0, |shipping| shipping.amount_cents),
        },
        at,
    )
    .await?;
    Ok(orders
        .say_costs_again(DASHBOARD_ACTOR, order_id, &costs)
        .await?)
}
