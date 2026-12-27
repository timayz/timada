//! The subscription that keeps `invoicing_documents` current for every
//! tenant. A document never changes once issued, so its row is written from
//! the event alone; delivery may repeat (the subscription is at-least-once)
//! and rewrites the same row. One subscription follows every tenant's
//! streams: each row carries the tenant of the event that made it.

use evento::{
    Executor,
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_core::db::{Db, Value, execute, params_from_iter};

use crate::aggregator::book::{CreditNoteIssued, ImportedGoodsTaxed, InvoiceIssued, UkVatCharged};
use crate::query::DOCUMENTS;
use crate::value_object::{DocumentKind, VatSubtotal, document_label};

/// The cursor identity of the read-model subscription, in the store.
pub const READ_MODEL_SUBSCRIPTION: &str = "timada-invoicing/read-models";

/// Builds the subscription over every tenant and routing key. `db` is the
/// read-model database and must be allowed to write.
pub fn read_model_subscription<E: Executor>(db: Db) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(READ_MODEL_SUBSCRIPTION)
        .data(db)
        .handler(on_invoice_issued())
        .handler(on_credit_note_issued())
        .handler(on_uk_vat_charged())
        .handler(on_imported_goods_taxed())
        .any_routing_key()
}

/// The goods of a document sent from outside the EU, one row per rate,
/// with what each is in euros at the document's own rate; a parcel taxed
/// at import carries no VAT and gets one row, at no rate, of what was paid
/// for it. The event says all of it.
#[evento::subscription]
async fn on_imported_goods_taxed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ImportedGoodsTaxed>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let env = (event.tenant.as_str(), &event.data);
    db.write(&env, |tx, (tenant_id, data)| {
        Box::pin(async move {
            let unlisted = [VatSubtotal {
                rate_bps: 0,
                base_cents: data.total_cents,
                vat_cents: 0,
            }];
            let rows: &[VatSubtotal] = if data.vat.is_empty() {
                &unlisted
            } else {
                &data.vat
            };
            // In euros already without a rate.
            let in_euros = |cents: u64| match &data.euro_rate {
                Some(rate) => rate.to_euro_cents(cents).map(|cents| cents as i64),
                None => Some(cents as i64),
            };
            for subtotal in rows {
                execute(
                    tx,
                    "INSERT INTO invoicing_import_lines (tenant_id, document_id, credit_note,
                        regime, country, alone, rate_bps, base_cents, vat_cents, base_eur_cents,
                        vat_eur_cents, issued_at, company_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                     ON CONFLICT (tenant_id, document_id, rate_bps) DO NOTHING",
                    params_from_iter([
                        Value::from(*tenant_id),
                        Value::from(data.document_id.as_str()),
                        Value::from(data.credit_note),
                        Value::from(data.regime.as_str()),
                        Value::from(data.tax_country.as_str()),
                        Value::from(data.alone),
                        Value::from(i64::from(subtotal.rate_bps)),
                        Value::from(subtotal.base_cents as i64),
                        Value::from(subtotal.vat_cents as i64),
                        Value::from(in_euros(subtotal.base_cents)),
                        Value::from(in_euros(subtotal.vat_cents)),
                        Value::from(data.issued_at as i64),
                        Value::from(data.company_id.as_str()),
                    ]),
                )
                .await?;
            }
            Ok(())
        })
    })
    .await
}

/// The United Kingdom's VAT of a document, one row per rate, in pence: the
/// event says all of it.
#[evento::subscription]
async fn on_uk_vat_charged<E: Executor>(
    context: &Context<'_, E>,
    event: Event<UkVatCharged>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let env = (event.tenant.as_str(), &event.data);
    db.write(&env, |tx, (tenant_id, data)| {
        Box::pin(async move {
            for subtotal in &data.vat {
                execute(
                    tx,
                    "INSERT INTO invoicing_uk_vat_lines (tenant_id, document_id, credit_note,
                        rate_bps, base_pence, vat_pence, issued_at, company_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT (tenant_id, document_id, rate_bps) DO NOTHING",
                    (
                        *tenant_id,
                        data.document_id.as_str(),
                        data.credit_note,
                        i64::from(subtotal.rate_bps),
                        subtotal.base_cents as i64,
                        subtotal.vat_cents as i64,
                        data.issued_at as i64,
                        data.company_id.as_str(),
                    ),
                )
                .await?;
            }
            Ok(())
        })
    })
    .await
}

#[evento::subscription]
async fn on_invoice_issued<E: Executor>(
    context: &Context<'_, E>,
    event: Event<InvoiceIssued>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let data = &event.data;
    upsert(
        &db,
        &event.tenant,
        Row {
            id: &data.document_id,
            kind: DocumentKind::Invoice,
            series: &data.series,
            number: data.number,
            order_id: &data.order_id,
            order_reference: &data.order_reference,
            buyer_name: &data.buyer.name,
            total_cents: data.total_cents,
            currency: &data.currency,
            issued_at: data.issued_at,
            company_id: &data.company_id,
            regime: &data.regime,
            tax_country: &data.tax_country,
            vat: &data.vat,
            eu_distance_sales_cents: data.eu_distance_sales_cents,
            eu_threshold_passed: data.eu_threshold_passed,
        },
    )
    .await
}

#[evento::subscription]
async fn on_credit_note_issued<E: Executor>(
    context: &Context<'_, E>,
    event: Event<CreditNoteIssued>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let data = &event.data;
    upsert(
        &db,
        &event.tenant,
        Row {
            id: &data.document_id,
            kind: DocumentKind::CreditNote,
            series: &data.series,
            number: data.number,
            order_id: &data.order_id,
            order_reference: &data.order_reference,
            buyer_name: &data.buyer.name,
            total_cents: data.total_cents,
            currency: &data.currency,
            issued_at: data.issued_at,
            company_id: &data.company_id,
            regime: &data.regime,
            tax_country: &data.tax_country,
            vat: &data.vat,
            eu_distance_sales_cents: 0,
            eu_threshold_passed: false,
        },
    )
    .await
}

struct Row<'a> {
    id: &'a str,
    kind: DocumentKind,
    series: &'a str,
    number: u64,
    order_id: &'a str,
    order_reference: &'a str,
    buyer_name: &'a str,
    total_cents: u64,
    currency: &'a str,
    issued_at: u64,
    company_id: &'a str,
    regime: &'a str,
    tax_country: &'a str,
    vat: &'a [VatSubtotal],
    eu_distance_sales_cents: u64,
    eu_threshold_passed: bool,
}

/// Writes the row of a document and one row per VAT rate of it (what the
/// One-Stop Shop return sums), in one transaction.
async fn upsert(db: &Db, tenant_id: &str, row: Row<'_>) -> anyhow::Result<()> {
    let env = (tenant_id, row);
    db.write(&env, |tx, (tenant_id, row)| {
        Box::pin(async move {
            let was = DOCUMENTS.of(tx, tenant_id, row.id).await?;
            for subtotal in row.vat {
                execute(
                    tx,
                    "INSERT INTO invoicing_vat_lines (tenant_id, document_id, kind, regime, country,
                        rate_bps, base_cents, vat_cents, currency, issued_at, company_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                     ON CONFLICT (tenant_id, document_id, rate_bps) DO NOTHING",
                    (
                        *tenant_id,
                        row.id,
                        row.kind.as_str(),
                        row.regime,
                        row.tax_country,
                        i64::from(subtotal.rate_bps),
                        subtotal.base_cents as i64,
                        subtotal.vat_cents as i64,
                        row.currency,
                        row.issued_at as i64,
                        row.company_id,
                    ),
                )
                .await?;
            }
            execute(
                tx,
                "INSERT INTO invoicing_documents (tenant_id, id, kind, series, number, label,
                    order_id, order_reference, buyer_name, total_cents, currency, issued_at,
                    regime, tax_country, eu_distance_sales_cents, eu_threshold_passed,
                    company_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                    ?17)
                 ON CONFLICT (tenant_id, id) DO NOTHING",
                // Seventeen values: more than a tuple of parameters holds.
                params_from_iter([
                    Value::from(*tenant_id),
                    Value::from(row.id),
                    Value::from(row.kind.as_str()),
                    Value::from(row.series),
                    Value::from(row.number as i64),
                    Value::from(document_label(row.series, row.number)),
                    Value::from(row.order_id),
                    Value::from(row.order_reference),
                    Value::from(row.buyer_name),
                    Value::from(row.total_cents as i64),
                    Value::from(row.currency),
                    Value::from(row.issued_at as i64),
                    Value::from(row.regime),
                    Value::from(row.tax_country),
                    Value::from(row.eu_distance_sales_cents as i64),
                    Value::from(row.eu_threshold_passed),
                    Value::from(row.company_id),
                ]),
            )
            .await?;
            DOCUMENTS.settle(tx, tenant_id, row.id, was).await
        })
    })
    .await
}
