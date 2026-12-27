//! Schema of the read models: its migrations, applied by the composition root
//! in the store's database next to evento's own.

use evento::turso::migrate::{Migration, Migrations};

/// The app name under which these migrations are recorded.
pub const MIGRATION_APP: &str = "invoicing";

/// The read models of this context, one table each (see the columns).
pub const MIGRATIONS: Migrations<'static> = Migrations::new(
    MIGRATION_APP,
    &[
        Migration::up(
            "0001_documents",
        "CREATE TABLE invoicing_documents (
                tenant_id TEXT NOT NULL,
                id TEXT NOT NULL,
                kind TEXT NOT NULL,
                series TEXT NOT NULL,
                number INTEGER NOT NULL,
                label TEXT NOT NULL,
                order_id TEXT NOT NULL,
                order_reference TEXT NOT NULL,
                buyer_name TEXT NOT NULL,
                total_cents INTEGER NOT NULL,
                currency TEXT NOT NULL,
                issued_at INTEGER NOT NULL,
                regime TEXT NOT NULL,
                tax_country TEXT NOT NULL,
                eu_distance_sales_cents INTEGER NOT NULL,
                eu_threshold_passed INTEGER NOT NULL,
                company_id TEXT NOT NULL,
                PRIMARY KEY (tenant_id, id)
            );
        CREATE INDEX invoicing_documents_issued ON invoicing_documents (tenant_id, issued_at);
        CREATE INDEX invoicing_documents_order ON invoicing_documents (tenant_id, order_id);
        CREATE TABLE invoicing_vat_lines (
                tenant_id TEXT NOT NULL,
                document_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                regime TEXT NOT NULL,
                country TEXT NOT NULL,
                rate_bps INTEGER NOT NULL,
                base_cents INTEGER NOT NULL,
                vat_cents INTEGER NOT NULL,
                currency TEXT NOT NULL,
                issued_at INTEGER NOT NULL,
                company_id TEXT NOT NULL,
                PRIMARY KEY (tenant_id, document_id, rate_bps)
            );
        CREATE INDEX invoicing_vat_lines_issued ON invoicing_vat_lines (tenant_id, regime, issued_at);
        CREATE INDEX invoicing_vat_lines_company ON invoicing_vat_lines (company_id, regime, issued_at);
        CREATE TABLE invoicing_tallies (
                tenant_id TEXT NOT NULL,
                name TEXT NOT NULL,
                n INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, name)
            );",
        ),
        // The United Kingdom's VAT, by document and rate, in pence: what a
        // company's return to HMRC sums (#969).
        Migration::up(
            "0002_uk_vat",
            "CREATE TABLE invoicing_uk_vat_lines (
                tenant_id TEXT NOT NULL,
                document_id TEXT NOT NULL,
                credit_note INTEGER NOT NULL,
                rate_bps INTEGER NOT NULL,
                base_pence INTEGER NOT NULL,
                vat_pence INTEGER NOT NULL,
                issued_at INTEGER NOT NULL,
                company_id TEXT NOT NULL,
                PRIMARY KEY (tenant_id, document_id, rate_bps)
            );
        CREATE INDEX invoicing_uk_vat_lines_company ON invoicing_uk_vat_lines (company_id, issued_at);",
        ),
        // The goods of a document sent from outside the EU, by document
        // and rate: under the Import One-Stop Shop (`ioss`), what a
        // company's monthly return sums, in euros; taxed at import
        // (`import`), one row without VAT, for the order's page (#1063).
        // `alone` is 0 for a document that holds other goods too, whose
        // rows of `invoicing_vat_lines` are of those alone.
        Migration::up(
            "0003_import_lines",
            "CREATE TABLE invoicing_import_lines (
                tenant_id TEXT NOT NULL,
                document_id TEXT NOT NULL,
                credit_note INTEGER NOT NULL,
                regime TEXT NOT NULL,
                country TEXT NOT NULL,
                alone INTEGER NOT NULL,
                rate_bps INTEGER NOT NULL,
                base_cents INTEGER NOT NULL,
                vat_cents INTEGER NOT NULL,
                base_eur_cents INTEGER,
                vat_eur_cents INTEGER,
                issued_at INTEGER NOT NULL,
                company_id TEXT NOT NULL,
                PRIMARY KEY (tenant_id, document_id, rate_bps)
            );
        CREATE INDEX invoicing_import_lines_company ON invoicing_import_lines (company_id, regime, issued_at);",
        ),
    ],
);

/// The tables the migration creates: what a node empties before copying its
/// store from a peer, so the subscriptions fill them again.
pub const TABLES: &[&str] = &[
    "invoicing_documents",
    "invoicing_vat_lines",
    "invoicing_tallies",
    "invoicing_uk_vat_lines",
    "invoicing_import_lines",
];
