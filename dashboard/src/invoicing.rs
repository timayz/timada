//! Issues the invoice of every order once its money is taken (`Paid`), or
//! the merchant says it came in outside timada (`SettledOutside`), and the
//! credit note of every refund, in the store. Goods of an invoiced order
//! replaced by others (`ReplacementAccepted` once the money was taken,
//! #993) get the two documents of an exchange: a credit note that names
//! what did not go and an invoice for what goes instead, at the price paid. An order whose hold went
//! back, nothing taken, has neither. What a document says comes from places
//! only the dashboard sees together: the order and the cart it was paid
//! from (the tenant's store), the kind of goods of each product (the
//! catalog, same store), the merchant's legal identity (the platform store),
//! for a business buyer, VIES's word on its VAT number, and for a sale in
//! another currency than the euro, the European Central Bank's euro rate of
//! the day (and the pound's, for a parcel to Great Britain from a company
//! registered for the United Kingdom's VAT). The invoicing crate decides
//! the VAT from them.
//!
//! The pass serves every tenant of the work group, so only the store's own
//! faults fail it (`saga_fault`). A document that cannot be issued for a
//! reason of the order's own (lines that do not add up, a credit note too
//! large, no euro rate for a sale that needs one) is recorded on the order
//! (`Order::InvoicingFailed`) and the event given up on, a dead letter; the
//! merchant sees it on the order page and asks again
//! (`Order::InvoicingRequested`), which issues whatever the order is owed:
//! the invoice if it has none, the credit note of every refund that has
//! none.

use evento::{
    Evento, Executor,
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use std::sync::Arc;

use timada_invoicing::rates::{EURO, POUND};
use timada_invoicing::tax::TaxProfile;
use timada_invoicing::{
    Address, InvoiceDiscount, InvoiceShipping, InvoicingError, NewCreditNote, NewExchange,
    NewInvoice, NewInvoiceLine, PAYMENT_METHOD_ONLINE, PAYMENT_METHOD_OUTSIDE, Seller, TaxDocument,
};
use timada_orders::OrderState;
use timada_orders::aggregator::{
    InvoicingRequested, Paid, Refunded, ReplacementAccepted, SettledOutside,
};
use timada_tenancy::LegalIdentity;

use crate::cluster::Executor as Store;
use crate::ecb::{EuroRates, RateAnswer};
use crate::saga_fault::{event_fault, fault, recorded};
use crate::vies::{Vies, ViesAnswer};

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/invoicing";
/// Who the documents say issued them.
pub const ISSUER: &str = "timada-dashboard";

/// The platform store, where the merchant's legal identity lives.
#[derive(Clone)]
struct Platform(Store);

/// The store, to write the documents with.
#[derive(Clone)]
struct TenantStore(Evento);

/// Follows every tenant's orders. Every node runs it:
/// issuing is safe to repeat and to race (see `timada_invoicing`).
pub fn subscription<E: Executor>(
    platform: Store,
    vies: Arc<dyn Vies>,
    euro_rates: Arc<dyn EuroRates>,
    store: Evento,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Platform(platform))
        .data(vies)
        .data(euro_rates)
        .data(TenantStore(store))
        .handler(on_paid())
        .handler(on_settled_outside())
        .handler(on_invoicing_requested())
        .handler(on_refunded())
        .handler(on_replacement_accepted())
        // A saga: it follows the node's own work group (the executor's default
        // routing key), so a work group's nodes do its work and the other
        // work groups' nodes leave it to them.
        .retry(5)
        // An order's own fault, recorded on it, gives the event up: a dead
        // letter, and the pass goes on to the other tenants.
        .dead_letter()
        .fault(fault)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A company as far as VAT goes: what its identity says of France and the
/// EU, and whether it has a number in the United Kingdom and one with the
/// Import One-Stop Shop.
pub fn tax_profile_of(company: &timada_tenancy::CompanyState) -> TaxProfile {
    let legal = company.identity.as_ref();
    TaxProfile {
        vat_registered: legal.is_some_and(|legal| legal.is_vat_registered()),
        oss_registered: legal.is_some_and(|legal| legal.oss_registered),
        uk_vat_registered: company.uk_vat_number.is_some(),
        ioss_registered: company.ioss_number.is_some(),
    }
}

/// The merchant as its invoices name it.
fn seller(legal: &LegalIdentity) -> Seller {
    Seller {
        address: Address {
            name: legal.legal_name.clone(),
            line1: legal.line1.clone(),
            line2: legal.line2.clone(),
            postal_code: legal.postal_code.clone(),
            city: legal.city.clone(),
            country: legal.country.clone(),
        },
        legal_form: legal.legal_form.clone(),
        share_capital_cents: legal.share_capital_cents,
        siret: legal.siret.clone(),
        rcs_city: legal.rcs_city.clone(),
        contact_email: legal.contact_email.clone(),
        vat_number: legal.vat_number.clone(),
    }
}

#[evento::subscription]
async fn on_paid<E: Executor>(context: &Context<'_, E>, event: Event<Paid>) -> anyhow::Result<()> {
    issue_owed(context, &event).await
}

/// The merchant collected the money outside timada: invoiced as a payment
/// is, the invoice saying so.
#[evento::subscription]
async fn on_settled_outside<E: Executor>(
    context: &Context<'_, E>,
    event: Event<SettledOutside>,
) -> anyhow::Result<()> {
    issue_owed(context, &event).await
}

/// The shopper took another product in place of goods the supplier closed
/// its order for: once the order is invoiced, the documents of the
/// exchange are issued. An answer given while the money was only held has
/// none: the invoice, when it comes, names what is sent.
#[evento::subscription]
async fn on_replacement_accepted<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ReplacementAccepted>,
) -> anyhow::Result<()> {
    issue_owed(context, &event).await
}

/// The merchant asks again after an `InvoicingFailed`.
#[evento::subscription]
async fn on_invoicing_requested<E: Executor>(
    context: &Context<'_, E>,
    event: Event<InvoicingRequested>,
) -> anyhow::Result<()> {
    issue_owed(context, &event).await
}

/// Issues what the order `event` is about is owed and has not got: its
/// invoice, the documents of each exchange of goods made since, the credit
/// note of each of its refunds. A fault of the order's
/// own is recorded on it and the event given up on; the store's fails the
/// pass.
async fn issue_owed<E: Executor>(
    context: &Context<'_, E>,
    event: &evento::Event,
) -> anyhow::Result<()> {
    let tenant_id = event.tenant.as_str();
    let order_id = event.aggregate_id.as_str();
    let store: TenantStore = context.extract();
    let orders = timada_orders::Command::new(store.0.clone(), tenant_id);
    let Some(order) = orders.load_order(order_id).await? else {
        return Ok(());
    };
    if !order.is_paid() {
        return Ok(());
    }
    let issued = async {
        issue_invoice(context, tenant_id, &order).await?;
        issue_exchanges(context, tenant_id, &order).await?;
        for refund in &order.refunds {
            issue_credit_note(context, tenant_id, credit_of(&order, refund)).await?;
        }
        anyhow::Ok(())
    };
    let Err(err) = issued.await else {
        return Ok(());
    };
    let Some(reason) = event_fault(&err) else {
        return Err(err);
    };
    let failure = orders
        .record_invoicing_failure(ISSUER, order_id, &reason)
        .await
        .map_err(anyhow::Error::from);
    recorded(failure, "the invoicing failure")?;
    Err(err)
}

/// Issues the invoice of `order`, paid at `paid_at` (unix seconds) by
/// `payment_method`, unless it has one.
async fn issue_invoice<E: Executor>(
    context: &Context<'_, E>,
    tenant_id: &str,
    order: &OrderState,
) -> anyhow::Result<Option<TaxDocument>> {
    let order_id = order.id.as_str();
    let platform: Platform = context.extract();
    let store: TenantStore = context.extract();
    let invoicing = timada_invoicing::Command::new(store.0.clone(), tenant_id);
    if let Some(invoice) = invoicing.load_invoice_of_order(order_id).await? {
        return Ok(Some(invoice));
    }
    // When and how it was paid: through the provider, or outside timada.
    let Some(paid_at) = order.paid_at else {
        return Ok(None);
    };
    let payment_method = if order.settled_outside.is_some() {
        PAYMENT_METHOD_OUTSIDE
    } else {
        // What the provider said the shopper paid with; an order that was
        // never told is only known to be paid through it.
        order.paid_with.as_deref().unwrap_or(PAYMENT_METHOD_ONLINE)
    };
    let tenancy = timada_tenancy::Command(platform.0.clone());
    let link = tenancy
        .load_tenant(tenant_id)
        .await?
        .and_then(|state| state.company);
    let company = match &link {
        Some(link) => tenancy.load_company(&link.company_id).await?,
        None => None,
    };
    let (Some(link), Some(company)) = (link, company) else {
        // Only an order paid before invoicing existed, or a tenant unlinked
        // between payment and now: checkout refuses to take a payment
        // without a company.
        tracing::warn!(tenant = %tenant_id, order = %order_id, "no company: order not invoiced");
        return Ok(None);
    };
    let Some(legal) = company.identity.clone() else {
        tracing::warn!(tenant = %tenant_id, order = %order_id, "the company has no identity: order not invoiced");
        return Ok(None);
    };
    let vies: Arc<dyn Vies> = context.extract();
    // The kind of goods as it was sold, carried on the line: a product
    // re-filed since (or gone) changes nothing about this invoice. The
    // goods as they were charged: what was replaced or left the order
    // since the money was taken is the exchanges' and the refunds' to say.
    let charged = charged_lines(order);
    let mut lines: Vec<NewInvoiceLine> = charged.iter().map(invoice_line).collect();
    // Goods a company registered with the Import One-Stop Shop sends to a
    // consumer in the EU from outside it are taxed apart: which of the
    // lines they are, as the supplier's reads say today of its items, and
    // the merchant's tick of the goods the shop holds itself (#1076).
    let tax = tax_profile_of(&company);
    let going_to = timada_invoicing::tax::Destination {
        country: order.shipping.country.clone(),
        postal_code: order.shipping.postal_code.clone(),
        vat_number: None,
    };
    if timada_invoicing::tax::takes_imports(tax, &going_to) {
        let mut known: std::collections::BTreeMap<&str, bool> = std::collections::BTreeMap::new();
        for (line, charged) in lines.iter_mut().zip(&charged) {
            let product_id = charged.product_id.as_str();
            line.outside_eu = match known.get(product_id) {
                Some(outside) => *outside,
                None => {
                    let outside =
                        sent_from_outside(&store.0, tenant_id, product_id, &going_to.country)
                            .await?;
                    known.insert(product_id, outside);
                    outside
                }
            };
        }
    }
    // A business buyer's number, from the request this payment answered,
    // counts once VIES says it is valid; otherwise the sale is to a consumer
    // (VAT charged: the safe side). VIES is asked once, for a few seconds
    // (`vies::VIES_TIMEOUT`): the pass serves every tenant. When it does not
    // answer, the invoice carries the number as given and says it was not
    // checked; the buyer's next invoice asks again.
    let vat_number = timada_orders::Command::new(store.0.clone(), tenant_id)
        .load_cart(&order.cart_id)
        .await?
        .and_then(|cart| {
            cart.request_paid_by(&order.payment.payment_id)
                .and_then(|request| request.vat_number.clone())
        });
    let (buyer_vat_number, vies_reference, unchecked_vat_number) = match vat_number {
        Some(number) if legal.is_vat_registered() => {
            match vies.check(&number, legal.vat_number.as_deref()).await {
                ViesAnswer::Valid { reference } => (Some(number), reference, None),
                ViesAnswer::Invalid => {
                    tracing::info!(tenant = %tenant_id, order = %order_id, %number, "VIES: not a valid VAT number");
                    (None, None, None)
                }
                ViesAnswer::Unavailable(reason) => {
                    tracing::warn!(tenant = %tenant_id, order = %order_id, %number, %reason, "VIES did not answer: invoiced with VAT, the number marked unchecked");
                    (None, None, Some(number))
                }
            }
        }
        _ => (None, None, None),
    };
    let discount = order.discount.clone().map(|discount| InvoiceDiscount {
        code: discount.code,
        amount_cents: discount.amount_cents,
    });
    let shipping = order
        .shipping_charge
        .clone()
        .map(|shipping| InvoiceShipping {
            name: shipping.name,
            amount_cents: shipping.amount_cents,
        });
    let address = |address: &timada_orders::ShippingAddress| Address {
        name: address.name.clone(),
        line1: address.line1.clone(),
        line2: address.line2.clone(),
        postal_code: address.postal_code.clone(),
        city: address.city.clone(),
        country: address.country.clone(),
    };
    let delivery = address(&order.shipping);
    let buyer = order
        .billing
        .as_ref()
        .map_or_else(|| delivery.clone(), address);
    // A sale in another currency: the euro rate of the day of issue, for
    // the EU distance-sales threshold and the VAT in euros the invoice
    // states. Without one, the crate issues what it can; a distance sale
    // whose tax hangs on it is an error here, which retries once the rates
    // are back.
    let issued_at = now();
    let currency = order.currency.clone();
    let euro_rate = if currency.eq_ignore_ascii_case(EURO) {
        None
    } else {
        let rates: Arc<dyn EuroRates> = context.extract();
        let day = timada_core::civil::format_date(issued_at);
        match rates.rate_on(&currency, &day).await {
            RateAnswer::Rate(rate) => Some(rate),
            RateAnswer::NoSuchCurrency => {
                tracing::warn!(tenant = %tenant_id, order = %order_id, %currency, "no euro reference rate for this currency: invoiced without one");
                None
            }
            RateAnswer::Unavailable(reason) => {
                tracing::warn!(tenant = %tenant_id, order = %order_id, %currency, %reason, "the euro reference rates could not be read: invoiced without one");
                None
            }
        }
    };
    // A parcel to Great Britain from a company registered for the United
    // Kingdom's VAT, priced in another currency than the pound: the pound's
    // rate of the day, which the parcel is held against the 135 £ at and
    // its VAT stated in pounds at. Without it the crate does not issue the
    // invoice: the merchant asks again once the rates are back.
    let destination = timada_invoicing::tax::Destination {
        country: delivery.country.clone(),
        postal_code: delivery.postal_code.clone(),
        vat_number: None,
    };
    let pound_rate = if timada_invoicing::tax::needs_pound_rate(tax, &destination, &currency) {
        let rates: Arc<dyn EuroRates> = context.extract();
        let day = timada_core::civil::format_date(issued_at);
        match rates.rate_on(POUND, &day).await {
            RateAnswer::Rate(rate) => Some(rate),
            RateAnswer::NoSuchCurrency => None,
            RateAnswer::Unavailable(reason) => {
                tracing::warn!(tenant = %tenant_id, order = %order_id, %reason, "the pound's reference rate could not be read: a parcel to Great Britain is not invoiced without it");
                None
            }
        }
    } else {
        None
    };
    let invoice = invoicing
        .issue_invoice(
            NewInvoice {
                company_id: company.id.clone(),
                tenant_id: tenant_id.to_owned(),
                series_code: link.series_code.clone(),
                order_id: order_id.to_owned(),
                order_reference: order.reference.clone(),
                paid_at,
                payment_method: payment_method.to_owned(),
                seller: seller(&legal),
                buyer,
                buyer_email: order.email.clone(),
                delivery,
                currency: order.currency.clone(),
                lines,
                discount,
                shipping,
                total_cents: order.total_cents,
                issued_by: ISSUER.to_owned(),
                tax,
                buyer_vat_number,
                vies_reference,
                unchecked_vat_number,
                euro_rate,
                uk_vat_number: company.uk_vat_number.clone(),
                pound_rate,
            },
            &timada_invoicing::Ledger(platform.0.clone()),
            issued_at,
        )
        .await?;
    tracing::info!(tenant = %tenant_id, order = %order_id, invoice = %invoice.label, "invoice issued");
    Ok(Some(invoice))
}

/// A line of an order as an invoice names it.
fn invoice_line(line: &timada_orders::OrderLine) -> NewInvoiceLine {
    NewInvoiceLine {
        name: line.name.clone(),
        variant_label: line.variant_label.clone(),
        sku: line.sku.clone(),
        quantity: line.quantity,
        unit_amount_cents: line.unit_amount_cents,
        tax_category: line.tax_category().to_owned(),
        // Said by the issuer, for an invoice alone: a later document
        // follows its invoice.
        outside_eu: false,
    }
}

/// Whether the goods of the product `product_id` are sent to a buyer in
/// `country`, in the EU, from outside it
/// ([`timada_catalog::ProductCosts::leaves_from_outside`]). A supplier's
/// item (an AliExpress link fills the product) is unless the last read of
/// that supplier found it shipped from inside the EU (`border_free`, for
/// that country when it was read for it, else as the product's own costs
/// say). A product the shop holds itself, with no supplier, is when the
/// merchant said so on its costs (#1073).
pub async fn sent_from_outside<E: Executor + Clone>(
    store: &E,
    tenant_id: &str,
    product_id: &str,
    country: &str,
) -> anyhow::Result<bool> {
    let linked = timada_aliexpress::Command::new(store.clone(), tenant_id)
        .load_link_of_product(product_id)
        .await?
        .is_some();
    let costs =
        timada_catalog::load_product_costs_in(store, tenant_id, product_id, country).await?;
    Ok(costs.leaves_from_outside(linked))
}

/// The lines of `order` as its money was taken for them: those it holds
/// now, with the answers given since the payment undone, newest first
/// (what was sent in place of goods becomes those goods again, what left
/// the order comes back), so an invoice issued late still says what was
/// charged. The order of the lines is not kept: an invoice needs none.
fn charged_lines(order: &OrderState) -> Vec<timada_orders::OrderLine> {
    let mut lines = order.lines.clone();
    for answer in order.replacements.iter().rev().filter(|answer| answer.paid) {
        if let Some(taken) = &answer.accepted {
            // Each line it replaced became one of it, as many, at the
            // price paid.
            for was in &answer.replaced {
                let sent = lines.iter().position(|line| {
                    taken.is(&line.product_id, line.variant_id.as_deref())
                        && line.unit_amount_cents == was.unit_amount_cents
                        && line.quantity == was.quantity
                });
                if let Some(sent) = sent {
                    lines.remove(sent);
                }
            }
        }
        lines.extend(answer.replaced.iter().cloned());
    }
    lines
}

/// Issues the two documents of every exchange of goods the order went
/// through once its money was taken and has none for: a credit note for
/// what did not go, an invoice for what was sent in its place, worth the
/// same (the price paid; a cheaper replacement's difference is a refund,
/// with its own credit note). An order without an invoice has none.
async fn issue_exchanges<E: Executor>(
    context: &Context<'_, E>,
    tenant_id: &str,
    order: &OrderState,
) -> anyhow::Result<()> {
    let store: TenantStore = context.extract();
    let invoicing = timada_invoicing::Command::new(store.0, tenant_id);
    // The exchanges gone through so far: what one sent, a later one may
    // take back.
    let mut earlier = Vec::new();
    for (answer, taken) in order.exchanges() {
        let key = answer.version.to_string();
        let before = earlier.clone();
        earlier.push(key.clone());
        if invoicing.load_exchange(&order.id, &key).await?.is_some() {
            continue;
        }
        let exchange = NewExchange {
            order_id: order.id.clone(),
            key,
            earlier: before,
            returned: answer.replaced.iter().map(invoice_line).collect(),
            // Line for line, at the price paid.
            sent: answer
                .replaced
                .iter()
                .map(|was| sent_line(taken, was))
                .collect(),
            discount_cents: answer.replaced_discount_cents,
            issued_by: ISSUER.to_owned(),
        };
        match invoicing.issue_exchange(exchange, now()).await {
            Ok(issued) => {
                tracing::info!(tenant = %tenant_id, order = %order.id, credit_note = %issued.credit_note.label, invoice = %issued.invoice.label, "documents of an exchange of goods issued");
            }
            Err(InvoicingError::InvoiceNotFound) => {
                tracing::warn!(tenant = %tenant_id, order = %order.id, "goods replaced in an order without invoice: no documents");
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

/// What was sent in place of the line `was` of an order, as an invoice
/// names it: the product `taken`, as many, at the price paid.
fn sent_line(
    taken: &timada_orders::ReplacementChoice,
    was: &timada_orders::OrderLine,
) -> NewInvoiceLine {
    NewInvoiceLine {
        name: taken.name.clone(),
        variant_label: taken.variant_label.clone(),
        sku: taken.sku.clone(),
        quantity: was.quantity,
        unit_amount_cents: was.unit_amount_cents,
        tax_category: if taken.tax_category.is_empty() {
            "standard".to_owned()
        } else {
            taken.tax_category.clone()
        },
        outside_eu: false,
    }
}

/// The credit note `refund` of `order` is owed (#1092). A refund an answer
/// to an offer of replacements asked for is for that answer's goods: those
/// that did not go, when the shopper took their money back for them, or
/// those sent in place of dearer ones, when the difference went back. Its
/// credit note takes back their VAT alone. Any other refund is given as an
/// amount, and spread over what the order's documents still charge: its
/// invoice as the exchanges of goods and the refunds before this one left
/// it.
fn credit_of(order: &OrderState, refund: &timada_orders::OrderRefund) -> NewCreditNote {
    let answer = refund.answer.and_then(|version| {
        order
            .replacements
            .iter()
            .find(|answer| answer.paid && answer.version == version)
    });
    let goods = match answer {
        Some(answer) => match &answer.accepted {
            Some(taken) => answer
                .replaced
                .iter()
                .map(|was| sent_line(taken, was))
                .collect(),
            None => answer.replaced.iter().map(invoice_line).collect(),
        },
        None => Vec::new(),
    };
    NewCreditNote {
        order_id: order.id.clone(),
        refund_id: refund.refund_id.clone(),
        amount_cents: refund.amount_cents,
        issued_by: ISSUER.to_owned(),
        goods,
        exchanges: order
            .exchanges()
            .map(|(answer, _)| answer.version.to_string())
            .collect(),
        refunds: order
            .refunds
            .iter()
            .take_while(|earlier| earlier.refund_id != refund.refund_id)
            .map(|earlier| earlier.refund_id.clone())
            .collect(),
    }
}

/// Issues the credit note `credit` of a refund against the order's
/// invoice, unless it has one. An order without an invoice (paid before
/// invoicing existed, or one whose invoice could not be issued, recorded
/// on the order already) has nothing to correct.
async fn issue_credit_note<E: Executor>(
    context: &Context<'_, E>,
    tenant_id: &str,
    credit: NewCreditNote,
) -> anyhow::Result<()> {
    let order_id = credit.order_id.clone();
    let refund_id = credit.refund_id.clone();
    let store: TenantStore = context.extract();
    let invoicing = timada_invoicing::Command::new(store.0, tenant_id);
    if invoicing
        .load_credit_note_of_refund(&refund_id)
        .await?
        .is_some()
    {
        return Ok(());
    }
    match invoicing.issue_credit_note(credit, now()).await {
        Ok(note) => {
            tracing::info!(tenant = %tenant_id, order = %order_id, credit_note = %note.label, "credit note issued");
            Ok(())
        }
        Err(InvoicingError::InvoiceNotFound) => {
            tracing::warn!(tenant = %tenant_id, order = %order_id, %refund_id, "refund of an order without invoice: no credit note");
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

#[evento::subscription]
async fn on_refunded<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Refunded>,
) -> anyhow::Result<()> {
    // The order says what the refund is for: the goods of the answer that
    // asked for it, or an amount. One this node does not read yet (or that
    // does not know the refund) is credited as an amount, over its invoice.
    let credited = async {
        let store: TenantStore = context.extract();
        let order = timada_orders::Command::new(store.0, &event.tenant)
            .load_order(&event.aggregate_id)
            .await?;
        let credit = order
            .as_ref()
            .and_then(|order| {
                let refund = order
                    .refunds
                    .iter()
                    .find(|refund| refund.refund_id == event.data.refund_id)?;
                Some(credit_of(order, refund))
            })
            .unwrap_or_else(|| NewCreditNote {
                order_id: event.aggregate_id.clone(),
                refund_id: event.data.refund_id.clone(),
                amount_cents: event.data.amount_cents,
                issued_by: ISSUER.to_owned(),
                ..Default::default()
            });
        issue_credit_note(context, &event.tenant, credit).await
    }
    .await;
    let Err(err) = credited else {
        return Ok(());
    };
    let Some(reason) = event_fault(&err) else {
        return Err(err);
    };
    let store: TenantStore = context.extract();
    let failure = timada_orders::Command::new(store.0, &event.tenant)
        .record_invoicing_failure(ISSUER, &event.aggregate_id, &reason)
        .await
        .map_err(anyhow::Error::from);
    recorded(failure, "the invoicing failure")?;
    Err(err)
}
