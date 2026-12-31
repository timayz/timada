//! Queries over `invoicing_documents`, for the invoicing pages of a tenant.

use timada_core::db::{Db, FromRow, Tally};

use crate::value_object::format_amount_fr;

/// One row of `invoicing_documents`.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct DocumentRow {
    pub tenant_id: String,
    /// The index stream.
    pub id: String,
    /// `invoice` or `credit_note`.
    pub kind: String,
    pub series: String,
    pub number: i64,
    /// `F2026-000042`.
    pub label: String,
    pub order_id: String,
    pub order_reference: String,
    pub buyer_name: String,
    pub total_cents: i64,
    pub currency: String,
    /// Unix seconds.
    pub issued_at: i64,
    /// [`TaxRegime`](crate::tax::TaxRegime) as text.
    pub regime: String,
    pub tax_country: String,
    pub eu_distance_sales_cents: i64,
    pub eu_threshold_passed: bool,
    pub company_id: String,
}

impl DocumentRow {
    pub fn is_credit_note(&self) -> bool {
        self.kind == crate::DocumentKind::CreditNote.as_str()
    }

    /// The total as a French reader reads it (`24,00 €`).
    pub fn total_label(&self) -> String {
        format_amount_fr(self.total_cents as u64, &self.currency)
    }
}

/// The documents of a tenant, in the order of their series and numbers,
/// newest first.
pub async fn documents_of_tenant(
    db: &Db,
    tenant_id: &str,
    offset: i64,
    limit: i64,
) -> anyhow::Result<Vec<DocumentRow>> {
    db.fetch_all(
        "SELECT * FROM invoicing_documents WHERE tenant_id = ?1
         ORDER BY issued_at DESC, series DESC, number DESC LIMIT ?2 OFFSET ?3",
        (tenant_id, limit, offset),
    )
    .await
}

pub async fn count_documents(db: &Db, tenant_id: &str) -> anyhow::Result<i64> {
    DOCUMENTS.read(db, tenant_id).await
}

/// What [`count_documents`] counts, kept by the read model as it writes the
/// rows.
pub const DOCUMENTS: Tally = Tally {
    table: "invoicing_tallies",
    name: "documents",
    counted: "SELECT count(*) FROM invoicing_documents WHERE tenant_id = ?1 AND id = ?2",
};

/// The invoice and the credit notes of an order, in the order they were
/// issued.
pub async fn documents_of_order(
    db: &Db,
    tenant_id: &str,
    order_id: &str,
) -> anyhow::Result<Vec<DocumentRow>> {
    db.fetch_all(
        "SELECT * FROM invoicing_documents WHERE tenant_id = ?1 AND order_id = ?2
         ORDER BY issued_at, kind DESC, number",
        (tenant_id, order_id),
    )
    .await
}

/// One line of a One-Stop Shop return: the sales taxed in a country at a
/// rate, credit notes deducted.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct OssRow {
    pub country: String,
    pub rate_bps: i64,
    pub currency: String,
    pub base_cents: i64,
    pub vat_cents: i64,
}

/// A company's One-Stop Shop return of `[from, to)` (Unix seconds), every
/// tenant of it together: the VAT of other EU countries charged to their
/// consumers, by country, rate and currency: what
/// [`returns::declared`](crate::returns::declared) turns into the euros
/// the scheme is declared in.
pub async fn oss_return(
    db: &Db,
    company_id: &str,
    from: i64,
    to: i64,
) -> anyhow::Result<Vec<OssRow>> {
    db.fetch_all(
        "SELECT country, rate_bps, currency,
            SUM(CASE kind WHEN 'credit_note' THEN -base_cents ELSE base_cents END) AS base_cents,
            SUM(CASE kind WHEN 'credit_note' THEN -vat_cents ELSE vat_cents END) AS vat_cents
         FROM invoicing_vat_lines
         WHERE company_id = ?1 AND regime = 'oss' AND issued_at >= ?2 AND issued_at < ?3
         GROUP BY country, rate_bps, currency
         ORDER BY country, rate_bps DESC",
        (company_id, from, to),
    )
    .await
}

/// One line of a return to HMRC: the sales under the United Kingdom's VAT
/// at a rate, in pence, credit notes deducted.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct UkVatRow {
    pub rate_bps: i64,
    pub base_pence: i64,
    pub vat_pence: i64,
}

/// What a company owes HMRC for `[from, to)` (Unix seconds), every tenant
/// of it together: the United Kingdom's VAT charged on the parcels to Great
/// Britain worth 135 £ or less, by rate, in pounds (a document in another
/// currency counts for what it stated in pounds).
pub async fn uk_vat_return(
    db: &Db,
    company_id: &str,
    from: i64,
    to: i64,
) -> anyhow::Result<Vec<UkVatRow>> {
    db.fetch_all(
        "SELECT rate_bps,
            SUM(CASE credit_note WHEN 1 THEN -base_pence ELSE base_pence END) AS base_pence,
            SUM(CASE credit_note WHEN 1 THEN -vat_pence ELSE vat_pence END) AS vat_pence
         FROM invoicing_uk_vat_lines
         WHERE company_id = ?1 AND issued_at >= ?2 AND issued_at < ?3
         GROUP BY rate_bps
         ORDER BY rate_bps DESC",
        (company_id, from, to),
    )
    .await
}

/// One line of a return to the Import One-Stop Shop: the goods sent from
/// outside the EU to consumers of a country, taxed there at a rate, in the
/// currency they were invoiced in, credit notes deducted.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct IossRow {
    pub country: String,
    pub rate_bps: i64,
    pub currency: String,
    pub base_cents: i64,
    pub vat_cents: i64,
}

/// What a company declares to the Import One-Stop Shop for `[from, to)`
/// (Unix seconds), every tenant of it together: the VAT of each EU country
/// charged on the goods sent there from outside the EU in parcels worth
/// 150 € or less, by country, rate and currency. The scheme is declared in
/// euros at one rate a currency, the one of the period's last day, not at
/// the rate each document states its own euros at: so the sums are kept
/// in the documents' currency, which their own row says, for
/// [`returns::declared`](crate::returns::declared) to turn (#1095).
pub async fn ioss_return(
    db: &Db,
    company_id: &str,
    from: i64,
    to: i64,
) -> anyhow::Result<Vec<IossRow>> {
    db.fetch_all(
        "SELECT l.country AS country, l.rate_bps AS rate_bps, d.currency AS currency,
            SUM(CASE l.credit_note WHEN 1 THEN -l.base_cents ELSE l.base_cents END) AS base_cents,
            SUM(CASE l.credit_note WHEN 1 THEN -l.vat_cents ELSE l.vat_cents END) AS vat_cents
         FROM invoicing_import_lines l INDEXED BY invoicing_import_lines_company
         JOIN invoicing_documents d ON d.tenant_id = l.tenant_id AND d.id = l.document_id
         WHERE l.company_id = ?1 AND l.regime = 'ioss' AND l.issued_at >= ?2 AND l.issued_at < ?3
         GROUP BY l.country, l.rate_bps, d.currency
         ORDER BY l.country, l.rate_bps DESC, d.currency",
        (company_id, from, to),
    )
    .await
}

/// How the goods of a document that were sent from outside the EU are
/// taxed.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct ImportedPart {
    /// `ioss` or `import`.
    pub regime: String,
    /// The country they went to.
    pub country: String,
    /// The document holds no other goods.
    pub alone: bool,
}

/// The goods of the document `document_id` that were sent from outside the
/// EU and taxed apart; `None` for a document with none such.
pub async fn imported_part(
    db: &Db,
    tenant_id: &str,
    document_id: &str,
) -> anyhow::Result<Option<ImportedPart>> {
    db.fetch_optional(
        "SELECT regime, country, alone FROM invoicing_import_lines
         WHERE tenant_id = ?1 AND document_id = ?2 LIMIT 1",
        (tenant_id, document_id),
    )
    .await
}

/// The invoice of an order, as an export names it: its number and the VAT
/// it carries.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct OrderInvoice {
    /// `F2026-000042`.
    pub label: String,
    /// All its rates together.
    pub vat_cents: i64,
}

/// The invoice of an order; `None` while it has none.
pub async fn invoice_of_order(
    db: &Db,
    tenant_id: &str,
    order_id: &str,
) -> anyhow::Result<Option<OrderInvoice>> {
    db.fetch_optional(
        "SELECT d.label AS label,
            coalesce((SELECT sum(v.vat_cents) FROM invoicing_vat_lines v
                WHERE v.tenant_id = d.tenant_id AND v.document_id = d.id), 0)
            + coalesce((SELECT sum(i.vat_cents) FROM invoicing_import_lines i
                WHERE i.tenant_id = d.tenant_id AND i.document_id = d.id AND i.alone = 0), 0)
                AS vat_cents
         FROM invoicing_documents d
         WHERE d.tenant_id = ?1 AND d.order_id = ?2 AND d.kind = 'invoice'
         ORDER BY d.issued_at LIMIT 1",
        (tenant_id, order_id),
    )
    .await
}
