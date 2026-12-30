//! Write side: the command gateway, the strict write models it loads, and
//! the issuing of documents.
//!
//! Issuing a document goes in three steps, each safe to repeat:
//!
//! 1. *Reserve*: the document's index stream records the series it goes in
//!    and the chunk of the series open at the time (version 0, so one
//!    writer wins). A retry, even in another year, keeps looking in that
//!    series, from that chunk.
//! 2. *Issue*: the document is appended to the open chunk of the series
//!    with the version the chunk was read at, its number one more than the
//!    last. Two writers racing for a number: one append fails and reads
//!    again. Before taking a number, the chunks from the reserved one to
//!    the open one are searched for the document, so a retry after a crash
//!    between steps 2 and 3 never takes a second one.
//! 3. *Record*: the index points at the chunk and carries a copy of the
//!    document, so a page reads the document from its own small stream and
//!    never replays a book.
//!
//! # Chunks
//!
//! A series (a *book*) is written in chunks of at most [`BOOK_CHUNK`]
//! events, each a stream of its own, and the series' pointer stream names
//! the open one: issuing reads the pointer and that one chunk, however many
//! documents the series holds. The writer that finds the open chunk full
//! opens the next with `Opened`, carrying the last number, then rolls the
//! pointer, and reads again. Nothing is ever appended to a full chunk
//! (every writer checks the version it read against the cap before writing
//! with it), so every writer opening the next one carries the same number,
//! and either write losing its race is the work done. Loading a chunk
//! reads its last number and the ids of its documents, never the documents
//! themselves: a document is read from its chunk once, when a retry finds
//! it there and records it. The distance ledger ([`ledger`]) is chunked the
//! same way.

mod ledger;

pub use ledger::*;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};

use crate::aggregator::book::{
    Book, BookPointer, CreditNoteIssued, CreditNoteItemized, EuroRateRecorded, ImportedGoodsTaxed,
    InvoiceCompletes, InvoiceDiscounted, InvoiceIssued, InvoiceShippingCharged, Opened, Rolled,
    UkVatCharged,
};
use crate::aggregator::document::{Document, Filed, Reserved};
use crate::error::InvoicingError;
use crate::rates::{EURO, ExchangeRate, pence};
use crate::tax::{
    Charged, Decision, Destination, DistanceSales, TaxProfile, TaxRegime, is_distance_sale,
    needs_euro_rate, needs_euro_rate_for_imports, needs_pound_rate, rate_under,
};
use crate::value_object::{
    Address, BOOK_CHUNK, CREDIT_NOTE_PREFIX, DocumentKind, INVOICE_PREFIX, ImportedGoods,
    InvoiceDiscount, InvoiceLine, InvoiceShipping, Seller, TEMPLATE_VERSION, TaxDocument, UkVat,
    VatSubtotal, book_id, book_pointer_id, credit_note_id, document_label, exchange_credit_note_id,
    exchange_invoice_id, invoice_id, merge_vat, prorate, series_code, series_of, spread,
    vat_breakdown, without_vat, year_of,
};

/// How often a write lost to another writer is tried again.
const ATTEMPTS: usize = 10;

/// How many events a chunk holds: [`BOOK_CHUNK`], or three in the unit
/// tests so they can fill chunks.
const fn chunk_size() -> u16 {
    if cfg!(test) { 3 } else { BOOK_CHUNK }
}

/// The command gateway over a tenant's streams.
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
// Book
// =============================================================================

/// A chunk of a series as issuing reads it: the last number and which
/// documents it holds, never the documents themselves (see
/// [`BookDocuments`]).
#[evento::projection(id = id, name = "timada-invoicing/BookState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct BookState {
    pub id: String,
    /// The number of the last document; the one the chunk before ended
    /// with for a chunk with none yet, `0` in the first chunk.
    pub last_number: u64,
    /// The index streams of its documents.
    pub documents: BTreeSet<String>,
}

pub fn book_projection<E: Executor>() -> Projection<E, BookState> {
    Projection::new::<Book>()
        .handler(on_opened())
        .handler(on_invoice_issued())
        .handler(on_credit_note_issued())
        .skip::<InvoiceDiscounted>()
        .skip::<InvoiceShippingCharged>()
        .skip::<EuroRateRecorded>()
        .skip::<CreditNoteItemized>()
        .skip::<InvoiceCompletes>()
        .skip::<UkVatCharged>()
        .skip::<ImportedGoodsTaxed>()
        .strict()
}

#[evento::handler]
async fn on_opened(event: Event<Opened>, book: &mut BookState) -> anyhow::Result<()> {
    book.id = event.aggregate_id.to_owned();
    book.last_number = event.data.last_number;
    Ok(())
}

#[evento::handler]
async fn on_invoice_issued(
    event: Event<InvoiceIssued>,
    book: &mut BookState,
) -> anyhow::Result<()> {
    book.id = event.aggregate_id.to_owned();
    book.last_number = event.data.number;
    book.documents.insert(event.data.document_id.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_credit_note_issued(
    event: Event<CreditNoteIssued>,
    book: &mut BookState,
) -> anyhow::Result<()> {
    book.id = event.aggregate_id.to_owned();
    book.last_number = event.data.number;
    book.documents.insert(event.data.document_id.to_owned());
    Ok(())
}

/// The documents of a chunk, whole: read once, when a retry finds its
/// document in a chunk and records it.
#[evento::projection(id = id, name = "timada-invoicing/BookDocuments")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct BookDocuments {
    pub id: String,
    /// By index stream.
    pub documents: BTreeMap<String, TaxDocument>,
}

pub fn book_documents_projection<E: Executor>() -> Projection<E, BookDocuments> {
    Projection::new::<Book>()
        .skip::<Opened>()
        .handler(copy_invoice())
        .handler(copy_credit_note())
        .handler(copy_discount())
        .handler(copy_shipping())
        .handler(copy_euro_rate())
        .handler(copy_credit_lines())
        .handler(copy_completed())
        .handler(copy_uk_vat())
        .handler(copy_imported())
        .strict()
}

impl TaxDocument {
    /// The invoice as its `InvoiceIssued` says it, before the events written
    /// beside it (discount, shipping, euro rate) are applied.
    fn of_invoice(data: &InvoiceIssued) -> Self {
        Self {
            document_id: data.document_id.to_owned(),
            company_id: data.company_id.to_owned(),
            kind: DocumentKind::Invoice,
            series: data.series.to_owned(),
            number: data.number,
            label: document_label(&data.series, data.number),
            issued_at: data.issued_at,
            order_id: data.order_id.to_owned(),
            order_reference: data.order_reference.to_owned(),
            paid_at: Some(data.paid_at),
            payment_method: Some(data.payment_method.to_owned()),
            seller: data.seller.to_owned(),
            buyer: data.buyer.to_owned(),
            buyer_email: data.buyer_email.to_owned(),
            delivery: Some(data.delivery.to_owned()),
            currency: data.currency.to_owned(),
            lines: data.lines.to_owned(),
            vat: data.vat.to_owned(),
            total_excl_vat_cents: data.total_excl_vat_cents,
            total_vat_cents: data.total_vat_cents,
            total_cents: data.total_cents,
            template: data.template,
            regime: TaxRegime::parse(&data.regime).unwrap_or_default(),
            tax_country: data.tax_country.to_owned(),
            buyer_vat_number: data.buyer_vat_number.to_owned(),
            vies_reference: data.vies_reference.to_owned(),
            unchecked_vat_number: data.unchecked_vat_number.to_owned(),
            eu_distance_sales_cents: data.eu_distance_sales_cents,
            eu_threshold_passed: data.eu_threshold_passed,
            ..Self::default()
        }
    }

    /// The credit note as its `CreditNoteIssued` says it, before the euro
    /// rate written beside it is applied.
    fn of_credit_note(data: &CreditNoteIssued) -> Self {
        Self {
            document_id: data.document_id.to_owned(),
            company_id: data.company_id.to_owned(),
            kind: DocumentKind::CreditNote,
            series: data.series.to_owned(),
            number: data.number,
            label: document_label(&data.series, data.number),
            issued_at: data.issued_at,
            order_id: data.order_id.to_owned(),
            order_reference: data.order_reference.to_owned(),
            invoice_document_id: Some(data.invoice_document_id.to_owned()),
            invoice_label: Some(data.invoice_label.to_owned()),
            // None for goods taken back with no money given back.
            refund_id: Some(data.refund_id.to_owned()).filter(|id| !id.is_empty()),
            seller: data.seller.to_owned(),
            buyer: data.buyer.to_owned(),
            buyer_email: data.buyer_email.to_owned(),
            currency: data.currency.to_owned(),
            vat: data.vat.to_owned(),
            total_excl_vat_cents: data.total_excl_vat_cents,
            total_vat_cents: data.total_vat_cents,
            total_cents: data.total_cents,
            template: data.template,
            regime: TaxRegime::parse(&data.regime).unwrap_or_default(),
            tax_country: data.tax_country.to_owned(),
            buyer_vat_number: data.buyer_vat_number.to_owned(),
            ..Self::default()
        }
    }

    fn apply_discount(&mut self, data: &InvoiceDiscounted) {
        self.discount = Some(InvoiceDiscount {
            code: data.code.to_owned(),
            amount_cents: data.amount_cents,
        });
    }

    fn apply_shipping(&mut self, data: &InvoiceShippingCharged) {
        self.shipping = Some(InvoiceShipping {
            name: data.name.to_owned(),
            amount_cents: data.amount_cents,
        });
    }

    fn apply_euro_rate(&mut self, data: &EuroRateRecorded) {
        self.euro_rate = Some(data.rate.to_owned());
        self.total_vat_eur_cents = Some(data.total_vat_eur_cents);
    }

    fn apply_uk_vat(&mut self, data: &UkVatCharged) {
        self.uk_vat = Some(UkVat {
            vat_number: data.vat_number.to_owned(),
            vat: data.vat.to_owned(),
            pound_rate: data.pound_rate.to_owned(),
        });
    }

    /// The event that says the United Kingdom's VAT of this document,
    /// `uk_vat`, beside the one that issues it.
    fn uk_vat_charged(&self, uk_vat: &UkVat) -> UkVatCharged {
        UkVatCharged {
            document_id: self.document_id.clone(),
            company_id: self.company_id.clone(),
            issued_at: self.issued_at,
            credit_note: self.kind == DocumentKind::CreditNote,
            vat_number: uk_vat.vat_number.clone(),
            vat: uk_vat.vat.clone(),
            pound_rate: uk_vat.pound_rate.clone(),
        }
    }

    /// The goods sent from outside the EU, said beside the event that
    /// issues the document: when it holds other goods too, its `vat` is of
    /// those until this adds theirs.
    fn apply_imported(&mut self, data: &ImportedGoodsTaxed) {
        let regime = TaxRegime::parse(&data.regime).unwrap_or_default();
        if !data.alone {
            self.vat = merge_vat(&self.vat, &data.vat);
        }
        self.imported = Some(ImportedGoods {
            regime,
            tax_country: data.tax_country.to_owned(),
            lines: data.lines.to_owned(),
            vat: data.vat.to_owned(),
            total_cents: data.total_cents,
            consignment_eur_cents: data.consignment_eur_cents,
        });
    }

    /// The event that says the goods of this document sent from outside
    /// the EU, `imported`, beside the one that issues it. To write once
    /// the document's euro rate is applied.
    fn imported_taxed(&self, imported: &ImportedGoods) -> ImportedGoodsTaxed {
        ImportedGoodsTaxed {
            document_id: self.document_id.clone(),
            company_id: self.company_id.clone(),
            issued_at: self.issued_at,
            credit_note: self.kind == DocumentKind::CreditNote,
            regime: imported.regime.as_str().to_owned(),
            tax_country: imported.tax_country.clone(),
            alone: self.regime == imported.regime,
            lines: imported.lines.clone(),
            vat: imported.vat.clone(),
            total_cents: imported.total_cents,
            consignment_eur_cents: imported.consignment_eur_cents,
            euro_rate: self.euro_rate.clone(),
        }
    }

    /// The VAT of the document's goods that were not sent from outside the
    /// EU: all of it for a document with none such.
    pub fn vat_beside_imports(&self) -> Vec<VatSubtotal> {
        match &self.imported {
            Some(imported) if self.regime == imported.regime => Vec::new(),
            Some(imported) => without_vat(&self.vat, &imported.vat),
            None => self.vat.clone(),
        }
    }

    /// Whether the line `line` of a later document of this invoice's sale
    /// is of the goods it says were sent from outside the EU: all of them
    /// when the invoice holds no others, else the lines it names so, told
    /// by their name, their code and the price of one.
    fn names_imported(&self, line: &NewInvoiceLine) -> bool {
        let Some(imported) = &self.imported else {
            return false;
        };
        self.regime == imported.regime
            || imported.lines.iter().any(|at| {
                self.lines.get(*at as usize).is_some_and(|held| {
                    held.name == line.name
                        && held.variant_label == line.variant_label
                        && held.sku == line.sku
                        && held.unit_amount_cents == line.unit_amount_cents
                })
            })
    }

    fn apply_credit_lines(&mut self, data: &CreditNoteItemized) {
        self.lines = data.lines.to_owned();
    }

    fn apply_completed(&mut self, data: &InvoiceCompletes) {
        self.invoice_document_id = Some(data.invoice_document_id.to_owned());
        self.invoice_label = Some(data.invoice_label.to_owned());
    }

    /// Whether it is the credit note or the invoice of goods sent in place
    /// of others ([`Command::issue_exchange`]): the first names goods and
    /// no refund, the second the order's first invoice.
    pub fn is_exchange(&self) -> bool {
        match self.kind {
            DocumentKind::CreditNote => self.refund_id.is_none(),
            DocumentKind::Invoice => self.invoice_document_id.is_some(),
        }
    }
}

#[evento::handler]
async fn copy_uk_vat(event: Event<UkVatCharged>, book: &mut BookDocuments) -> anyhow::Result<()> {
    if let Some(document) = book.documents.get_mut(&event.data.document_id) {
        document.apply_uk_vat(&event.data);
    }
    Ok(())
}

#[evento::handler]
async fn copy_imported(
    event: Event<ImportedGoodsTaxed>,
    book: &mut BookDocuments,
) -> anyhow::Result<()> {
    if let Some(document) = book.documents.get_mut(&event.data.document_id) {
        document.apply_imported(&event.data);
    }
    Ok(())
}

/// What the documents of an order still charge: its invoice, with what the
/// documents issued since took back (the credit notes of its refunds and
/// of its exchanges) and added (the invoices of goods sent in place of
/// others). The goods sent from outside the EU apart from the others, each
/// by rate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Standing {
    /// What the goods beside those sent from outside the EU are still
    /// charged, VAT included, and its VAT by rate.
    beside_cents: u64,
    beside_vat: Vec<VatSubtotal>,
    /// The same for the goods sent from outside the EU.
    imported_cents: u64,
    imported_vat: Vec<VatSubtotal>,
}

impl Standing {
    /// What `invoice` charged, less and plus what the documents `later` of
    /// its sale say. A rate credited for more than it was charged (credit
    /// notes issued under an older rule) stands at nothing.
    fn of(invoice: &TaxDocument, later: &[TaxDocument]) -> Self {
        // (sum VAT included, base, VAT) by rate, signed.
        type ByRate = BTreeMap<u32, (i128, i128)>;
        let mut beside: (i128, ByRate) = (0, ByRate::new());
        let mut imported: (i128, ByRate) = (0, ByRate::new());
        let count = |into: &mut (i128, ByRate), sign: i128, cents: u64, vat: &[VatSubtotal]| {
            into.0 += sign * i128::from(cents);
            for subtotal in vat {
                let rate = into.1.entry(subtotal.rate_bps).or_default();
                rate.0 += sign * i128::from(subtotal.base_cents);
                rate.1 += sign * i128::from(subtotal.vat_cents);
            }
        };
        for document in std::iter::once(invoice).chain(later) {
            let sign = match document.kind {
                DocumentKind::Invoice => 1,
                DocumentKind::CreditNote => -1,
            };
            match &document.imported {
                None => count(&mut beside, sign, document.total_cents, &document.vat),
                Some(part) => {
                    count(&mut imported, sign, part.total_cents, &part.vat);
                    if document.regime != part.regime {
                        count(
                            &mut beside,
                            sign,
                            document.total_cents.saturating_sub(part.total_cents),
                            &document.vat_beside_imports(),
                        );
                    }
                }
            }
        }
        let settle = |(cents, rates): (i128, ByRate)| -> (u64, Vec<VatSubtotal>) {
            let mut vat: Vec<VatSubtotal> = rates
                .into_iter()
                .filter(|(_, (base, vat))| *base >= 0 && *vat >= 0 && base + vat > 0)
                .map(|(rate_bps, (base, vat))| VatSubtotal {
                    rate_bps,
                    base_cents: u64::try_from(base).unwrap_or(0),
                    vat_cents: u64::try_from(vat).unwrap_or(0),
                })
                .collect();
            // As an invoice lists them: the highest rate first.
            vat.sort_by_key(|subtotal| std::cmp::Reverse(subtotal.rate_bps));
            (u64::try_from(cents).unwrap_or(0), vat)
        };
        let (beside_cents, beside_vat) = settle(beside);
        let (imported_cents, imported_vat) = settle(imported);
        Self {
            beside_cents,
            beside_vat,
            imported_cents,
            imported_vat,
        }
    }
}

/// The VAT of a refund of `amount` given as an amount, spread over what
/// the documents of `invoice`'s sale still charge (`standing`): what its
/// event says (`vat` under the document's own regime), and the part of
/// goods sent from outside the EU, when the invoice has one. The two are
/// prorated apart, each over its own rates, in proportion to what is still
/// charged for each. Before any later document, that is the invoice
/// itself.
fn credited(
    invoice: &TaxDocument,
    standing: &Standing,
    amount: u64,
) -> (Vec<VatSubtotal>, Option<ImportedGoods>) {
    let Some(imported) = &invoice.imported else {
        return (prorate(&standing.beside_vat, amount), None);
    };
    let shares = spread(&[standing.beside_cents, standing.imported_cents], amount);
    if shares[1] == 0 && invoice.regime != imported.regime {
        // Nothing of those goods is charged any more: the refund is of
        // the others alone.
        return (prorate(&standing.beside_vat, amount), None);
    }
    let part = ImportedGoods {
        regime: imported.regime,
        tax_country: imported.tax_country.clone(),
        lines: Vec::new(),
        vat: prorate(&standing.imported_vat, shares[1]),
        total_cents: shares[1],
        consignment_eur_cents: None,
    };
    if invoice.regime == imported.regime {
        (part.vat.clone(), Some(part))
    } else {
        (prorate(&standing.beside_vat, shares[0]), Some(part))
    }
}

/// `lines` of a later document of `invoice`'s sale, taxed as the invoice
/// taxed such goods: each kind at its rate under the invoice's regime, or,
/// for the lines `of_imports` says are of the goods sent from outside the
/// EU, under the regime of those. `paid_of` says what each line counts
/// for, VAT included, from what the lines are worth at full price. The
/// lines with their rates, the VAT the document's event says (under the
/// invoice's own regime), and the part of goods sent from outside the EU.
fn taxed_as(
    invoice: &TaxDocument,
    lines: &[NewInvoiceLine],
    of_imports: &[bool],
    paid_of: impl Fn(&[u64]) -> Vec<u64>,
) -> (Vec<InvoiceLine>, Vec<VatSubtotal>, Option<ImportedGoods>) {
    let part = invoice.imported.as_ref();
    let lines: Vec<InvoiceLine> = lines
        .iter()
        .zip(of_imports)
        .map(|(line, of_imports)| InvoiceLine {
            name: line.name.clone(),
            variant_label: line.variant_label.clone(),
            sku: line.sku.clone(),
            quantity: line.quantity,
            unit_amount_cents: line.unit_amount_cents,
            vat_rate_bps: match part.filter(|_| *of_imports) {
                Some(part) => rate_under(part.regime, &part.tax_country, &line.tax_category),
                None => rate_under(invoice.regime, &invoice.tax_country, &line.tax_category),
            },
        })
        .collect();
    let gross: Vec<u64> = lines.iter().map(InvoiceLine::total_cents).collect();
    let paid = paid_of(&gross);
    let vat_of = |imports: bool| {
        vat_breakdown(lines.iter().zip(&paid).zip(of_imports).filter_map(
            |((line, paid), of_imports)| {
                line.vat_rate_bps
                    .filter(|_| *of_imports == imports)
                    .map(|rate| (rate, *paid))
            },
        ))
    };
    let imported = part
        .filter(|_| of_imports.iter().any(|imported| *imported))
        .map(|part| ImportedGoods {
            regime: part.regime,
            tax_country: part.tax_country.clone(),
            lines: (0u32..)
                .zip(of_imports)
                .filter_map(|(at, imported)| imported.then_some(at))
                .collect(),
            vat: vat_of(true),
            total_cents: paid
                .iter()
                .zip(of_imports)
                .filter_map(|(paid, imported)| imported.then_some(*paid))
                .sum(),
            consignment_eur_cents: None,
        });
    // What the event says: the VAT under the invoice's own regime.
    let vat = match &imported {
        Some(imported) if imported.regime == invoice.regime => imported.vat.clone(),
        _ => vat_of(false),
    };
    (lines, vat, imported)
}

/// The VAT of the whole of a document whose event says `vat` and whose
/// goods sent from outside the EU are `imported`, under `regime`.
fn whole_vat(
    regime: TaxRegime,
    vat: &[VatSubtotal],
    imported: Option<&ImportedGoods>,
) -> Vec<VatSubtotal> {
    match imported {
        Some(imported) if imported.regime != regime => merge_vat(vat, &imported.vat),
        _ => vat.to_vec(),
    }
}

/// The VAT `vat` of a document in `currency` as the United Kingdom is told
/// it: in pence, by rate, under the seller's number there. A document in
/// pounds says it already; another is converted at `pound_rate`, through
/// its own `euro_rate` when it is not in euros either. `None` when a rate
/// that needs is missing.
fn uk_vat_in_pounds(
    vat_number: &str,
    vat: &[VatSubtotal],
    currency: &str,
    euro_rate: Option<&ExchangeRate>,
    pound_rate: Option<&ExchangeRate>,
) -> Option<UkVat> {
    let in_pounds = currency.eq_ignore_ascii_case(crate::rates::POUND);
    let vat = vat
        .iter()
        .map(|subtotal| {
            Some(VatSubtotal {
                rate_bps: subtotal.rate_bps,
                base_cents: pence(subtotal.base_cents, currency, euro_rate, pound_rate)?,
                vat_cents: pence(subtotal.vat_cents, currency, euro_rate, pound_rate)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(UkVat {
        vat_number: vat_number.to_owned(),
        vat,
        pound_rate: pound_rate.filter(|_| !in_pounds).cloned(),
    })
}

#[evento::handler]
async fn copy_invoice(event: Event<InvoiceIssued>, book: &mut BookDocuments) -> anyhow::Result<()> {
    let data = &event.data;
    book.id = event.aggregate_id.to_owned();
    book.documents
        .insert(data.document_id.to_owned(), TaxDocument::of_invoice(data));
    Ok(())
}

#[evento::handler]
async fn copy_credit_note(
    event: Event<CreditNoteIssued>,
    book: &mut BookDocuments,
) -> anyhow::Result<()> {
    let data = &event.data;
    book.id = event.aggregate_id.to_owned();
    book.documents.insert(
        data.document_id.to_owned(),
        TaxDocument::of_credit_note(data),
    );
    Ok(())
}

#[evento::handler]
async fn copy_discount(
    event: Event<InvoiceDiscounted>,
    book: &mut BookDocuments,
) -> anyhow::Result<()> {
    // Written right after the `InvoiceIssued` it belongs to.
    if let Some(document) = book.documents.get_mut(&event.data.document_id) {
        document.apply_discount(&event.data);
    }
    Ok(())
}

#[evento::handler]
async fn copy_shipping(
    event: Event<InvoiceShippingCharged>,
    book: &mut BookDocuments,
) -> anyhow::Result<()> {
    // Written right after the `InvoiceIssued` it belongs to.
    if let Some(document) = book.documents.get_mut(&event.data.document_id) {
        document.apply_shipping(&event.data);
    }
    Ok(())
}

#[evento::handler]
async fn copy_euro_rate(
    event: Event<EuroRateRecorded>,
    book: &mut BookDocuments,
) -> anyhow::Result<()> {
    // Written right after the `InvoiceIssued` or `CreditNoteIssued` it
    // belongs to.
    if let Some(document) = book.documents.get_mut(&event.data.document_id) {
        document.apply_euro_rate(&event.data);
    }
    Ok(())
}

#[evento::handler]
async fn copy_credit_lines(
    event: Event<CreditNoteItemized>,
    book: &mut BookDocuments,
) -> anyhow::Result<()> {
    // Written right after the `CreditNoteIssued` it belongs to.
    if let Some(document) = book.documents.get_mut(&event.data.document_id) {
        document.apply_credit_lines(&event.data);
    }
    Ok(())
}

#[evento::handler]
async fn copy_completed(
    event: Event<InvoiceCompletes>,
    book: &mut BookDocuments,
) -> anyhow::Result<()> {
    // Written right after the `InvoiceIssued` it belongs to.
    if let Some(document) = book.documents.get_mut(&event.data.document_id) {
        document.apply_completed(&event.data);
    }
    Ok(())
}

/// Which chunk of a series is open.
#[evento::projection(id = id, name = "timada-invoicing/BookPointerState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct BookPointerState {
    pub id: String,
    pub chunk: u32,
}

pub fn book_pointer_projection<E: Executor>() -> Projection<E, BookPointerState> {
    Projection::new::<BookPointer>()
        .handler(on_rolled())
        .strict()
}

#[evento::handler]
async fn on_rolled(event: Event<Rolled>, pointer: &mut BookPointerState) -> anyhow::Result<()> {
    pointer.id = event.aggregate_id.to_owned();
    pointer.chunk = pointer.chunk.max(event.data.chunk);
    Ok(())
}

// =============================================================================
// Document (index)
// =============================================================================

#[evento::projection(id = id, name = "timada-invoicing/DocumentState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct DocumentState {
    pub id: String,
    /// The series it was reserved in.
    pub series: String,
    /// The calendar year of that series.
    pub year: u16,
    /// The chunk of the series open when it was reserved: it is in that
    /// one or a later one.
    pub chunk: u32,
    /// For an invoice, the chunk of the company's distance ledger open when
    /// it was reserved.
    pub ledger_chunk: Option<u32>,
    /// The book holding it, once recorded.
    pub book_id: Option<String>,
    /// The document itself, once recorded: what a page reads.
    pub document: Option<TaxDocument>,
}

pub fn document_projection<E: Executor>() -> Projection<E, DocumentState> {
    Projection::new::<Document>()
        .handler(on_reserved())
        .handler(on_filed())
        .strict()
}

#[evento::handler]
async fn on_reserved(event: Event<Reserved>, document: &mut DocumentState) -> anyhow::Result<()> {
    document.id = event.aggregate_id.to_owned();
    document.series = event.data.series.to_owned();
    document.year = event.data.year;
    document.chunk = event.data.chunk;
    document.ledger_chunk = event.data.ledger_chunk;
    Ok(())
}

#[evento::handler]
async fn on_filed(event: Event<Filed>, document: &mut DocumentState) -> anyhow::Result<()> {
    document.book_id = Some(event.data.book_id.to_owned());
    document.document = Some(event.data.document.to_owned());
    Ok(())
}

// =============================================================================
// Issuing
// =============================================================================

/// A line as it was sold, before its VAT is decided.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewInvoiceLine {
    pub name: String,
    pub variant_label: Option<String>,
    pub sku: Option<String>,
    pub quantity: u32,
    /// The price of one, VAT included, in minor units.
    pub unit_amount_cents: u64,
    /// The catalog's tax category of the product (`standard`, `books`…).
    pub tax_category: String,
    /// The goods are sent to the buyer from outside the EU: for a seller
    /// registered with the Import One-Stop Shop they are taxed apart
    /// ([`crate::tax::decide_imported`]).
    pub outside_eu: bool,
}

impl NewInvoiceLine {
    pub fn total_cents(&self) -> u64 {
        self.unit_amount_cents * u64::from(self.quantity)
    }
}

/// What an invoice says, gathered by the host when an order was paid. The
/// crate decides its VAT (see [`crate::tax`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewInvoice {
    /// The company selling, and the tenant of it that sold.
    pub company_id: String,
    pub tenant_id: String,
    /// The tenant's series code in the company (`""` for the plain series).
    pub series_code: String,
    pub order_id: String,
    pub order_reference: String,
    pub paid_at: u64,
    pub payment_method: String,
    pub seller: Seller,
    pub buyer: Address,
    pub buyer_email: String,
    pub delivery: Address,
    pub currency: String,
    pub lines: Vec<NewInvoiceLine>,
    /// The discount code the order was paid with, if any.
    pub discount: Option<InvoiceDiscount>,
    /// The shipping the order was charged, if any.
    pub shipping: Option<InvoiceShipping>,
    /// What was paid: the lines, less the discount, plus shipping, must add
    /// up to it.
    pub total_cents: u64,
    pub issued_by: String,
    /// The seller as far as VAT goes.
    pub tax: TaxProfile,
    /// The buyer's EU VAT number, only once VIES said it is valid, with
    /// VIES's reference for the check.
    pub buyer_vat_number: Option<String>,
    pub vies_reference: Option<String>,
    /// The number the buyer gave when VIES could not be asked about it
    /// (`buyer_vat_number` is then `None`): the sale is taxed as to a
    /// consumer, the safe side, and the invoice says the number was given
    /// and not checked, so the buyer knows why VAT was charged.
    pub unchecked_vat_number: Option<String>,
    /// The euro rate of `currency` on the day of issue, when it is not the
    /// euro: what the sale counts for against the yearly threshold of EU
    /// distance sales, and the VAT in euros the document also states. A
    /// distance sale from a seller without the One-Stop Shop cannot be
    /// issued without it ([`needs_euro_rate`]); any other sale is issued
    /// without, and then states no VAT in euros.
    pub euro_rate: Option<ExchangeRate>,
    /// The number HMRC registered the seller under, when it is registered
    /// for the United Kingdom's VAT: what makes a parcel to Great Britain
    /// worth 135 £ or less carry that VAT (`tax.uk_vat_registered` is read
    /// from it), and what its invoice names.
    pub uk_vat_number: Option<String>,
    /// The pound's euro rate on the day of issue, for such a sale in
    /// another currency: what the parcel is held against the 135 £ at, and
    /// the VAT in pounds the document states. It cannot be issued without
    /// ([`needs_pound_rate`]), nor, in a currency that is neither the pound
    /// nor the euro, without `euro_rate`.
    pub pound_rate: Option<ExchangeRate>,
}

/// Money given back against an order's invoice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewCreditNote {
    pub order_id: String,
    /// The provider's id of the refund: one credit note per refund.
    pub refund_id: String,
    pub amount_cents: u64,
    pub issued_by: String,
    /// The goods the refund is for, when it is for some (#1092): goods
    /// that did not go and whose money the shopper took back, as the
    /// document that invoiced them names them (the order's invoice, or the
    /// invoice of the exchange they were sent in), or the goods sent in
    /// place of dearer ones, whose difference goes back. The credit note
    /// then takes back their VAT, at their rate and under their regime,
    /// and no other's. Empty for a refund given as an amount, which is
    /// spread over what the order's documents still charge.
    pub goods: Vec<NewInvoiceLine>,
    /// The keys of the order's exchanges of goods so far
    /// ([`NewExchange::key`]): their documents say how goods sent in place
    /// of others were taxed, and what the first invoice still charges.
    pub exchanges: Vec<String>,
    /// The provider's ids of the order's refunds before this one: what
    /// their credit notes took back is no longer charged.
    pub refunds: Vec<String>,
}

/// Goods of an invoiced order that did not go, and those sent in their
/// place at the price paid for them: no money moves, the documents say what
/// was sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewExchange {
    pub order_id: String,
    /// What names the exchange among the order's: one credit note and one
    /// invoice per key, however often it is asked for.
    pub key: String,
    /// The keys of the order's exchanges before this one: goods sent in
    /// place of others then may be what does not go now.
    pub earlier: Vec<String>,
    /// What did not go, as the order's invoice names it, or the invoice of
    /// the earlier exchange they were sent in.
    pub returned: Vec<NewInvoiceLine>,
    /// What goes in its place: worth the same, VAT included.
    pub sent: Vec<NewInvoiceLine>,
    /// What the order's discount code had taken off those goods, VAT
    /// included: it comes off both documents.
    pub discount_cents: u64,
    pub issued_by: String,
}

/// The two documents of an exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// Takes back the goods that did not go.
    pub credit_note: TaxDocument,
    /// Names the goods sent in their place.
    pub invoice: TaxDocument,
}

/// The share of shipping each line carries: in proportion to what the line
/// was sold for, or evenly when the goods were all free.
pub fn shipping_shares(goods: &[u64], shipping_cents: u64) -> Vec<u64> {
    if goods.iter().any(|line| *line > 0) {
        spread(goods, shipping_cents)
    } else {
        spread(&vec![1; goods.len()], shipping_cents)
    }
}

/// The chunk of a series the next document goes in, as read for one
/// attempt.
struct OpenBook {
    /// The pointer, `None` while chunk 0 is open.
    pointer: Option<BookPointerState>,
    /// The chunk the pointer names (0 without one).
    chunk: u32,
    /// The stream of that chunk.
    id: String,
    /// Its state, `None` when nothing was ever written to it.
    state: Option<BookState>,
}

impl OpenBook {
    /// Whether nothing more may be written to it: the next write opens the
    /// chunk after it.
    fn full(&self) -> anyhow::Result<bool> {
        match &self.state {
            Some(book) => Ok(book.aggregate_version()? >= chunk_size()),
            None => Ok(false),
        }
    }

    /// The version a write to it is made at.
    fn version(&self) -> anyhow::Result<u16> {
        self.state
            .as_ref()
            .map_or(Ok(0), |book| book.aggregate_version())
    }

    /// The number the next document takes.
    fn next(&self) -> u64 {
        self.state.as_ref().map_or(0, |book| book.last_number) + 1
    }

    fn holds(&self, document_id: &str) -> bool {
        self.state
            .as_ref()
            .is_some_and(|book| book.documents.contains(document_id))
    }
}

impl<E: Executor> Command<E> {
    /// Issues the invoice of a paid order at `now` (Unix seconds); an order
    /// already invoiced returns its invoice unchanged. An EU distance sale
    /// is decided against its company's yearly total, kept in `ledger`
    /// (the default tenant of the store).
    pub async fn issue_invoice<P: Executor>(
        &self,
        invoice: NewInvoice,
        ledger: &Ledger<P>,
        now: u64,
    ) -> Result<TaxDocument, InvoicingError> {
        if invoice.lines.is_empty() {
            return Err(InvoicingError::EmptyInvoice);
        }
        let gross: Vec<u64> = invoice
            .lines
            .iter()
            .map(NewInvoiceLine::total_cents)
            .collect();
        let discount_cents = invoice.discount.as_ref().map_or(0, |d| d.amount_cents);
        let shipping_cents = invoice.shipping.as_ref().map_or(0, |s| s.amount_cents);
        let total = gross
            .iter()
            .sum::<u64>()
            .checked_sub(discount_cents)
            .and_then(|goods| goods.checked_add(shipping_cents))
            .ok_or(InvoicingError::TotalMismatch)?;
        if total != invoice.total_cents {
            return Err(InvoicingError::TotalMismatch);
        }
        let destination = Destination {
            country: invoice.delivery.country.clone(),
            postal_code: invoice.delivery.postal_code.clone(),
            vat_number: invoice.buyer_vat_number.clone(),
        };
        // The rate of the invoice's own currency, parsed, or nothing.
        let euro_rate = invoice.euro_rate.clone().filter(|rate| {
            !invoice.currency.eq_ignore_ascii_case(EURO) && rate.converts(&invoice.currency)
        });
        // Registered in the United Kingdom is having a number there.
        let tax = TaxProfile {
            uk_vat_registered: invoice.uk_vat_number.is_some(),
            ..invoice.tax
        };
        if euro_rate.is_none() && needs_euro_rate(tax, &destination, &invoice.currency) {
            return Err(InvoicingError::EuroRateMissing {
                currency: invoice.currency.clone(),
            });
        }
        // Goods sent from outside the EU are held against the 150 € in
        // euros.
        if euro_rate.is_none()
            && invoice.lines.iter().any(|line| line.outside_eu)
            && needs_euro_rate_for_imports(tax, &destination, &invoice.currency)
        {
            return Err(InvoicingError::EuroRateMissing {
                currency: invoice.currency.clone(),
            });
        }
        // A parcel to Great Britain in another currency is held against the
        // 135 £ in pounds: one cent of it must convert.
        if needs_pound_rate(tax, &destination, &invoice.currency)
            && pence(
                1,
                &invoice.currency,
                euro_rate.as_ref(),
                invoice.pound_rate.as_ref(),
            )
            .is_none()
        {
            return Err(InvoicingError::PoundRateMissing {
                currency: invoice.currency.clone(),
            });
        }
        // What each line was really sold for: the discount spread over the
        // lines in proportion, to the cent. Shipping is an accessory of the
        // goods it carries: it is spread over them the same way and taxed
        // with them. The VAT and the distance sales are of these, and so
        // is what a parcel is worth; the goods sent from outside the EU
        // are one parcel taxed apart, the rest of the sale decided without
        // them. An expectation of the sale's VAT goes the same way
        // (`tax::expected_vat`).
        let sold_at: Vec<(&str, u64)> = invoice
            .lines
            .iter()
            .zip(&gross)
            .map(|(line, gross)| (line.tax_category.as_str(), *gross))
            .collect();
        let outside: Vec<bool> = invoice.lines.iter().map(|line| line.outside_eu).collect();
        let charged = Charged {
            lines: &sold_at,
            outside: &outside,
            currency: &invoice.currency,
            discount_cents,
            shipping_cents,
            euro_rate: euro_rate.as_ref(),
            pound_rate: invoice.pound_rate.as_ref(),
        };
        let parcels = charged.parcels(tax, &destination);
        let net = &parcels.net;
        let beside = &parcels.beside;
        let document_id = invoice_id(&invoice.order_id);
        let year = year_of(now);
        // Where a retry starts looking for its count: the chunk of the
        // ledger open before the reservation.
        let ledger_chunk = ledger
            .open_chunk_number(&invoice.company_id, i64::from(year))
            .await?;
        let index = self
            .reserve(
                &document_id,
                series_of(INVOICE_PREFIX, &invoice.series_code, now),
                year,
                Some(ledger_chunk),
            )
            .await?;
        if let Some(document) = index.document {
            return Ok(document);
        }

        // The VAT, fixed before the number: for a distance sale, counted
        // in the company's ledger (a retry gets the same decision back).
        let imported = parcels.imported.clone();
        let decide_with = |before: DistanceSales| {
            parcels.decide_beside(tax, &destination, &charged, before, false)
        };
        let decision = if let (true, Some(imported)) = (beside.is_empty(), &imported) {
            // Nothing but goods sent from outside: the document is taxed
            // as they are, and counts for no EU distance sale.
            Decision {
                regime: imported.regime,
                tax_country: imported.tax_country.clone(),
                ..Decision::default()
            }
        } else if is_distance_sale(tax, &destination) {
            ledger
                .count(
                    &invoice.company_id,
                    i64::from(index.year),
                    &document_id,
                    &invoice.tenant_id,
                    index.ledger_chunk.unwrap_or(0),
                    decide_with,
                )
                .await?
        } else {
            decide_with(DistanceSales::default())
        };

        // The rate of each line, where it stands in the invoice.
        let rates = parcels.rates(&decision);
        let lines: Vec<InvoiceLine> = invoice
            .lines
            .iter()
            .zip(&rates)
            .map(|(line, rate)| InvoiceLine {
                name: line.name.clone(),
                variant_label: line.variant_label.clone(),
                sku: line.sku.clone(),
                quantity: line.quantity,
                unit_amount_cents: line.unit_amount_cents,
                vat_rate_bps: *rate,
            })
            .collect();
        let vat_of = |of: &[usize]| parcels.vat_of(&rates, of);
        // The goods sent from outside the EU, as the document says them.
        let imported = imported.map(|imported| ImportedGoods {
            regime: imported.regime,
            tax_country: imported.tax_country,
            vat: vat_of(&imported.lines),
            total_cents: imported.lines.iter().map(|line| net[*line]).sum(),
            lines: imported.lines.iter().map(|line| *line as u32).collect(),
            consignment_eur_cents: imported.consignment_eur_cents,
        });
        // What the event says: the VAT under the document's own regime,
        // which is of the other goods when it holds both.
        let vat = match &imported {
            Some(imported) if beside.is_empty() => imported.vat.clone(),
            _ => vat_of(beside),
        };
        let total_vat_cents: u64 = whole_vat(decision.regime, &vat, imported.as_ref())
            .iter()
            .map(|subtotal| subtotal.vat_cents)
            .sum();
        let reverse_charge = decision.regime == TaxRegime::ReverseCharge;
        // The rate the sale was counted at (a retry's is the ledger's), or
        // the day's for a sale that is not counted.
        let euro_rate = decision.euro_rate.clone().or(euro_rate);
        let in_euros = euro_rate
            .as_ref()
            .and_then(|rate| Some((rate.clone(), rate.to_euro_cents(total_vat_cents)?)));
        // Under the United Kingdom's VAT: the seller's number there, and
        // the VAT in pounds at the rates the parcel was measured at.
        let uk_vat = match (&decision.regime, &invoice.uk_vat_number) {
            (TaxRegime::UkVat, Some(vat_number)) => Some(
                uk_vat_in_pounds(
                    vat_number,
                    &vat,
                    &invoice.currency,
                    euro_rate.as_ref(),
                    invoice.pound_rate.as_ref(),
                )
                .ok_or_else(|| InvoicingError::PoundRateMissing {
                    currency: invoice.currency.clone(),
                })?,
            ),
            _ => None,
        };
        self.issue_reserved(&document_id, |book, series, number| {
            let mut write = evento::append(book);
            let issued = InvoiceIssued {
                document_id: document_id.clone(),
                series: series.to_owned(),
                number,
                issued_at: now,
                order_id: invoice.order_id.clone(),
                order_reference: invoice.order_reference.clone(),
                paid_at: invoice.paid_at,
                payment_method: invoice.payment_method.clone(),
                seller: invoice.seller.clone(),
                buyer: invoice.buyer.clone(),
                buyer_email: invoice.buyer_email.clone(),
                delivery: invoice.delivery.clone(),
                currency: invoice.currency.clone(),
                lines: lines.clone(),
                vat: vat.clone(),
                total_excl_vat_cents: total - total_vat_cents,
                total_vat_cents,
                total_cents: total,
                template: TEMPLATE_VERSION,
                issued_by: invoice.issued_by.clone(),
                company_id: invoice.company_id.clone(),
                regime: decision.regime.as_str().to_owned(),
                tax_country: decision.tax_country.clone(),
                buyer_vat_number: invoice.buyer_vat_number.clone().filter(|_| reverse_charge),
                vies_reference: invoice.vies_reference.clone().filter(|_| reverse_charge),
                unchecked_vat_number: invoice.unchecked_vat_number.clone(),
                eu_distance_sales_cents: decision.distance.sales_cents,
                eu_threshold_passed: decision.distance.passed,
            };
            let mut document = TaxDocument::of_invoice(&issued);
            write.event(&issued);
            if let Some(discount) = &invoice.discount {
                let discounted = InvoiceDiscounted {
                    document_id: document_id.clone(),
                    code: discount.code.clone(),
                    amount_cents: discount.amount_cents,
                };
                document.apply_discount(&discounted);
                write.event(&discounted);
            }
            if let Some(shipping) = &invoice.shipping {
                let charged = InvoiceShippingCharged {
                    document_id: document_id.clone(),
                    name: shipping.name.clone(),
                    amount_cents: shipping.amount_cents,
                };
                document.apply_shipping(&charged);
                write.event(&charged);
            }
            if let Some((rate, total_vat_eur_cents)) = &in_euros {
                let recorded = EuroRateRecorded {
                    document_id: document_id.clone(),
                    rate: rate.clone(),
                    total_vat_eur_cents: *total_vat_eur_cents,
                };
                document.apply_euro_rate(&recorded);
                write.event(&recorded);
            }
            if let Some(uk_vat) = &uk_vat {
                let charged = document.uk_vat_charged(uk_vat);
                document.apply_uk_vat(&charged);
                write.event(&charged);
            }
            if let Some(imported) = &imported {
                let taxed = document.imported_taxed(imported);
                document.apply_imported(&taxed);
                write.event(&taxed);
            }
            (write, document)
        })
        .await
    }

    /// Issues the credit note of a refund at `now`, against the order's
    /// invoice and in the credit-note series of the invoice's code; a
    /// refund already credited returns its credit note unchanged. A refund
    /// for named goods ([`NewCreditNote::goods`]) takes back the VAT of
    /// those goods, at their rate and under their regime; one given as an
    /// amount is spread over what the order's documents still charge, each
    /// rate in proportion: the invoice as its exchanges of goods and its
    /// earlier refunds left it, so that an order refunded whole gives back
    /// the VAT it was charged, no more.
    pub async fn issue_credit_note(
        &self,
        credit: NewCreditNote,
        now: u64,
    ) -> Result<TaxDocument, InvoicingError> {
        let invoice = self
            .load_invoice_of_order(&credit.order_id)
            .await?
            .ok_or(InvoicingError::InvoiceNotFound)?;
        if credit.amount_cents > invoice.total_cents {
            return Err(InvoicingError::CreditTooLarge);
        }
        // What the order's documents say since the invoice: the invoices of
        // its exchanges say how goods sent in place of others were taxed,
        // and all of them what the first invoice still charges.
        let mut named = vec![invoice.clone()];
        let mut later: Vec<TaxDocument> = Vec::new();
        for key in &credit.exchanges {
            let taken_back = exchange_credit_note_id(&credit.order_id, key);
            later.extend(self.load_document(&taken_back).await?);
            let sent = exchange_invoice_id(&credit.order_id, key);
            if let Some(sent) = self.load_document(&sent).await? {
                named.push(sent.clone());
                later.push(sent);
            }
        }
        for refund_id in &credit.refunds {
            later.extend(self.load_credit_note_of_refund(refund_id).await?);
        }
        let worth: u64 = credit.goods.iter().map(NewInvoiceLine::total_cents).sum();
        let (vat, imported) = if credit.goods.is_empty() || credit.amount_cents > worth {
            // A refund given as an amount: over everything still charged,
            // each rate in proportion. So is one said to be for goods
            // worth less than it gives back, which cannot be theirs alone.
            credited(
                &invoice,
                &Standing::of(&invoice, &later),
                credit.amount_cents,
            )
        } else {
            // A refund for named goods takes back their VAT alone, at
            // their rate and under their regime (#1092): goods delivered
            // and paid keep theirs. The amount is shared between the
            // goods in proportion to what each was sold for.
            let of_imports: Vec<bool> = credit
                .goods
                .iter()
                .map(|line| named.iter().any(|document| document.names_imported(line)))
                .collect();
            let (_, vat, imported) = taxed_as(&invoice, &credit.goods, &of_imports, |gross| {
                spread(gross, credit.amount_cents)
            });
            (
                vat,
                imported.map(|imported| ImportedGoods {
                    // A refund's credit note names no lines.
                    lines: Vec::new(),
                    ..imported
                }),
            )
        };
        let total_vat_cents: u64 = whole_vat(invoice.regime, &vat, imported.as_ref())
            .iter()
            .map(|subtotal| subtotal.vat_cents)
            .sum();
        // The VAT given back, in euros at the invoice's rate: the tax was
        // chargeable on the invoice's day.
        let in_euros = invoice
            .euro_rate
            .as_ref()
            .and_then(|rate| Some((rate.clone(), rate.to_euro_cents(total_vat_cents)?)));
        // The United Kingdom's VAT given back, in pounds at the invoice's
        // rates.
        let uk_vat = self.uk_vat_as(&invoice, &vat)?;
        let document_id = credit_note_id(&credit.refund_id);
        let index = self
            .reserve(
                &document_id,
                series_of(CREDIT_NOTE_PREFIX, series_code(&invoice.series), now),
                year_of(now),
                None,
            )
            .await?;
        if let Some(document) = index.document {
            return Ok(document);
        }
        self.issue_reserved(&document_id, |book, series, number| {
            let mut write = evento::append(book);
            let issued = CreditNoteIssued {
                document_id: document_id.clone(),
                series: series.to_owned(),
                number,
                issued_at: now,
                invoice_document_id: invoice.document_id.clone(),
                invoice_label: invoice.label.clone(),
                order_id: invoice.order_id.clone(),
                order_reference: invoice.order_reference.clone(),
                refund_id: credit.refund_id.clone(),
                seller: invoice.seller.clone(),
                buyer: invoice.buyer.clone(),
                buyer_email: invoice.buyer_email.clone(),
                currency: invoice.currency.clone(),
                vat: vat.clone(),
                total_excl_vat_cents: credit.amount_cents - total_vat_cents,
                total_vat_cents,
                total_cents: credit.amount_cents,
                template: TEMPLATE_VERSION,
                issued_by: credit.issued_by.clone(),
                company_id: invoice.company_id.clone(),
                regime: invoice.regime.as_str().to_owned(),
                tax_country: invoice.tax_country.clone(),
                buyer_vat_number: invoice.buyer_vat_number.clone(),
            };
            let mut document = TaxDocument::of_credit_note(&issued);
            write.event(&issued);
            if let Some((rate, total_vat_eur_cents)) = &in_euros {
                let recorded = EuroRateRecorded {
                    document_id: document_id.clone(),
                    rate: rate.clone(),
                    total_vat_eur_cents: *total_vat_eur_cents,
                };
                document.apply_euro_rate(&recorded);
                write.event(&recorded);
            }
            if let Some(uk_vat) = &uk_vat {
                let charged = document.uk_vat_charged(uk_vat);
                document.apply_uk_vat(&charged);
                write.event(&charged);
            }
            if let Some(imported) = &imported {
                let taxed = document.imported_taxed(imported);
                document.apply_imported(&taxed);
                write.event(&taxed);
            }
            (write, document)
        })
        .await
    }

    /// Issues the two documents of goods sent in place of others at `now`:
    /// a credit note that takes back what did not go, against the order's
    /// invoice, and an invoice for what goes instead, worth the same. Both
    /// are taxed as the order's invoice was (its regime and country, each
    /// kind of goods at its rate there), and the sale is not counted again
    /// against the threshold of EU distance sales: it is the same sale. An
    /// exchange already issued returns its documents unchanged. Refused
    /// without goods on either side (`EmptyInvoice`), when the two sides
    /// are not worth the same or the discount is more than they are or
    /// than the invoice's (`TotalMismatch`), when they are worth more than
    /// the invoice (`CreditTooLarge`), and for an order without invoice
    /// (`InvoiceNotFound`).
    pub async fn issue_exchange(
        &self,
        exchange: NewExchange,
        now: u64,
    ) -> Result<Exchange, InvoicingError> {
        let invoice = self
            .load_invoice_of_order(&exchange.order_id)
            .await?
            .ok_or(InvoicingError::InvoiceNotFound)?;
        if exchange.returned.is_empty() || exchange.sent.is_empty() {
            return Err(InvoicingError::EmptyInvoice);
        }
        let gross_of =
            |lines: &[NewInvoiceLine]| lines.iter().map(NewInvoiceLine::total_cents).sum::<u64>();
        let gross = gross_of(&exchange.returned);
        let discounted = invoice.discount.as_ref().map_or(0, |d| d.amount_cents);
        if gross != gross_of(&exchange.sent)
            || exchange.discount_cents > gross
            || exchange.discount_cents > discounted
        {
            return Err(InvoicingError::TotalMismatch);
        }
        let total = gross - exchange.discount_cents;
        if total > invoice.total_cents {
            return Err(InvoicingError::CreditTooLarge);
        }
        // Each side as the order's invoice would have said it: the kind of
        // goods at its rate under the invoice's regime, the discount spread
        // over the lines to the cent. Goods the invoice says were sent
        // from outside the EU are taxed as it taxed those, and so is what
        // goes in their place, line for line. Goods that were themselves
        // sent in place of others are named by the invoice of that
        // exchange, which says how it taxed them.
        let mut named = vec![invoice.clone()];
        for key in &exchange.earlier {
            let id = exchange_invoice_id(&exchange.order_id, key);
            named.extend(self.load_document(&id).await?);
        }
        let returned_imported: Vec<bool> = exchange
            .returned
            .iter()
            .map(|line| named.iter().any(|invoice| invoice.names_imported(line)))
            .collect();
        let sent_imported: Vec<bool> = if exchange.sent.len() == returned_imported.len() {
            returned_imported.clone()
        } else {
            vec![returned_imported.iter().all(|imported| *imported); exchange.sent.len()]
        };
        let side = |lines: &[NewInvoiceLine], of_imports: &[bool]| {
            taxed_as(&invoice, lines, of_imports, |gross| {
                gross
                    .iter()
                    .zip(spread(gross, exchange.discount_cents))
                    .map(|(gross, off)| gross - off)
                    .collect()
            })
        };
        let discount = invoice
            .discount
            .as_ref()
            .filter(|_| exchange.discount_cents > 0)
            .map(|discount| InvoiceDiscount {
                code: discount.code.clone(),
                amount_cents: exchange.discount_cents,
            });
        let in_euros = |total_vat_cents: u64| {
            invoice
                .euro_rate
                .as_ref()
                .and_then(|rate| Some((rate.clone(), rate.to_euro_cents(total_vat_cents)?)))
        };
        let code = series_code(&invoice.series);

        // The credit note first: were the pass to stop between the two, the
        // retry finds it and goes on to the invoice.
        let (returned, vat, imported) = side(&exchange.returned, &returned_imported);
        let total_vat_cents: u64 = whole_vat(invoice.regime, &vat, imported.as_ref())
            .iter()
            .map(|subtotal| subtotal.vat_cents)
            .sum();
        let uk_vat = self.uk_vat_as(&invoice, &vat)?;
        let document_id = exchange_credit_note_id(&exchange.order_id, &exchange.key);
        let index = self
            .reserve(
                &document_id,
                series_of(CREDIT_NOTE_PREFIX, code, now),
                year_of(now),
                None,
            )
            .await?;
        let credit_note = match index.document {
            Some(document) => document,
            None => {
                self.issue_reserved(&document_id, |book, series, number| {
                    let mut write = evento::append(book);
                    let issued = CreditNoteIssued {
                        document_id: document_id.clone(),
                        series: series.to_owned(),
                        number,
                        issued_at: now,
                        invoice_document_id: invoice.document_id.clone(),
                        invoice_label: invoice.label.clone(),
                        order_id: invoice.order_id.clone(),
                        order_reference: invoice.order_reference.clone(),
                        // No money goes back: the goods are replaced.
                        refund_id: String::new(),
                        seller: invoice.seller.clone(),
                        buyer: invoice.buyer.clone(),
                        buyer_email: invoice.buyer_email.clone(),
                        currency: invoice.currency.clone(),
                        vat: vat.clone(),
                        total_excl_vat_cents: total - total_vat_cents,
                        total_vat_cents,
                        total_cents: total,
                        template: TEMPLATE_VERSION,
                        issued_by: exchange.issued_by.clone(),
                        company_id: invoice.company_id.clone(),
                        regime: invoice.regime.as_str().to_owned(),
                        tax_country: invoice.tax_country.clone(),
                        buyer_vat_number: invoice.buyer_vat_number.clone(),
                    };
                    let mut document = TaxDocument::of_credit_note(&issued);
                    write.event(&issued);
                    let itemized = CreditNoteItemized {
                        document_id: document_id.clone(),
                        lines: returned.clone(),
                    };
                    document.apply_credit_lines(&itemized);
                    write.event(&itemized);
                    if let Some(discount) = &discount {
                        let discounted = InvoiceDiscounted {
                            document_id: document_id.clone(),
                            code: discount.code.clone(),
                            amount_cents: discount.amount_cents,
                        };
                        document.apply_discount(&discounted);
                        write.event(&discounted);
                    }
                    if let Some((rate, total_vat_eur_cents)) = in_euros(total_vat_cents) {
                        let recorded = EuroRateRecorded {
                            document_id: document_id.clone(),
                            rate,
                            total_vat_eur_cents,
                        };
                        document.apply_euro_rate(&recorded);
                        write.event(&recorded);
                    }
                    if let Some(uk_vat) = &uk_vat {
                        let charged = document.uk_vat_charged(uk_vat);
                        document.apply_uk_vat(&charged);
                        write.event(&charged);
                    }
                    if let Some(imported) = &imported {
                        let taxed = document.imported_taxed(imported);
                        document.apply_imported(&taxed);
                        write.event(&taxed);
                    }
                    (write, document)
                })
                .await?
            }
        };

        let (sent, vat, imported) = side(&exchange.sent, &sent_imported);
        let total_vat_cents: u64 = whole_vat(invoice.regime, &vat, imported.as_ref())
            .iter()
            .map(|subtotal| subtotal.vat_cents)
            .sum();
        let uk_vat = self.uk_vat_as(&invoice, &vat)?;
        let document_id = exchange_invoice_id(&exchange.order_id, &exchange.key);
        let index = self
            .reserve(
                &document_id,
                series_of(INVOICE_PREFIX, code, now),
                year_of(now),
                None,
            )
            .await?;
        let completing = match index.document {
            Some(document) => document,
            None => {
                self.issue_reserved(&document_id, |book, series, number| {
                    let mut write = evento::append(book);
                    let issued = InvoiceIssued {
                        document_id: document_id.clone(),
                        series: series.to_owned(),
                        number,
                        issued_at: now,
                        order_id: invoice.order_id.clone(),
                        order_reference: invoice.order_reference.clone(),
                        // The sale is the first invoice's: paid then, so.
                        paid_at: invoice.paid_at.unwrap_or(invoice.issued_at),
                        payment_method: invoice.payment_method.clone().unwrap_or_default(),
                        seller: invoice.seller.clone(),
                        buyer: invoice.buyer.clone(),
                        buyer_email: invoice.buyer_email.clone(),
                        delivery: invoice.delivery.clone().unwrap_or_default(),
                        currency: invoice.currency.clone(),
                        lines: sent.clone(),
                        vat: vat.clone(),
                        total_excl_vat_cents: total - total_vat_cents,
                        total_vat_cents,
                        total_cents: total,
                        template: TEMPLATE_VERSION,
                        issued_by: exchange.issued_by.clone(),
                        company_id: invoice.company_id.clone(),
                        regime: invoice.regime.as_str().to_owned(),
                        tax_country: invoice.tax_country.clone(),
                        buyer_vat_number: invoice.buyer_vat_number.clone(),
                        vies_reference: invoice.vies_reference.clone(),
                        unchecked_vat_number: invoice.unchecked_vat_number.clone(),
                        // Counted with the first invoice, not again.
                        eu_distance_sales_cents: invoice.eu_distance_sales_cents,
                        eu_threshold_passed: invoice.eu_threshold_passed,
                    };
                    let mut document = TaxDocument::of_invoice(&issued);
                    write.event(&issued);
                    let completes = InvoiceCompletes {
                        document_id: document_id.clone(),
                        invoice_document_id: invoice.document_id.clone(),
                        invoice_label: invoice.label.clone(),
                    };
                    document.apply_completed(&completes);
                    write.event(&completes);
                    if let Some(discount) = &discount {
                        let discounted = InvoiceDiscounted {
                            document_id: document_id.clone(),
                            code: discount.code.clone(),
                            amount_cents: discount.amount_cents,
                        };
                        document.apply_discount(&discounted);
                        write.event(&discounted);
                    }
                    if let Some((rate, total_vat_eur_cents)) = in_euros(total_vat_cents) {
                        let recorded = EuroRateRecorded {
                            document_id: document_id.clone(),
                            rate,
                            total_vat_eur_cents,
                        };
                        document.apply_euro_rate(&recorded);
                        write.event(&recorded);
                    }
                    if let Some(uk_vat) = &uk_vat {
                        let charged = document.uk_vat_charged(uk_vat);
                        document.apply_uk_vat(&charged);
                        write.event(&charged);
                    }
                    if let Some(imported) = &imported {
                        let taxed = document.imported_taxed(imported);
                        document.apply_imported(&taxed);
                        write.event(&taxed);
                    }
                    (write, document)
                })
                .await?
            }
        };
        Ok(Exchange {
            credit_note,
            invoice: completing,
        })
    }

    /// The two documents of the exchange `key` of an order, once both are
    /// issued.
    pub async fn load_exchange(
        &self,
        order_id: &str,
        key: &str,
    ) -> Result<Option<Exchange>, InvoicingError> {
        let credit_note = self
            .load_document(&exchange_credit_note_id(order_id, key))
            .await?;
        let invoice = self
            .load_document(&exchange_invoice_id(order_id, key))
            .await?;
        Ok(credit_note
            .zip(invoice)
            .map(|(credit_note, invoice)| Exchange {
                credit_note,
                invoice,
            }))
    }

    /// The United Kingdom's VAT of a later document of `invoice`'s sale (a
    /// credit note, goods sent in place of others) whose VAT is `vat`:
    /// under the invoice's number there and at its rates, when the invoice
    /// carries that VAT; `None` when it does not.
    fn uk_vat_as(
        &self,
        invoice: &TaxDocument,
        vat: &[VatSubtotal],
    ) -> Result<Option<UkVat>, InvoicingError> {
        let Some(charged) = &invoice.uk_vat else {
            return Ok(None);
        };
        uk_vat_in_pounds(
            &charged.vat_number,
            vat,
            &invoice.currency,
            invoice.euro_rate.as_ref(),
            charged.pound_rate.as_ref(),
        )
        .map(Some)
        .ok_or_else(|| InvoicingError::PoundRateMissing {
            currency: invoice.currency.clone(),
        })
    }

    /// Step 1 of the module doc: the document's index, reserved in `series`
    /// unless it was already (then in the series it was reserved in), noting
    /// the chunk of the series open now and `ledger_chunk`.
    async fn reserve(
        &self,
        document_id: &str,
        series: String,
        year: u16,
        ledger_chunk: Option<u32>,
    ) -> Result<DocumentState, InvoicingError> {
        for _ in 0..ATTEMPTS {
            if let Some(index) = document_projection()
                .load(document_id)
                .tenant(&self.tenant)
                .execute(&self.executor)
                .await?
            {
                return Ok(index);
            }
            // The document goes in this chunk or a later one: the pointer
            // only moves forward.
            let chunk = self.open_chunk_number(&series).await?;
            let reserved = evento::append(document_id)
                .original_version(0)
                .event(&Reserved {
                    series: series.clone(),
                    year,
                    chunk,
                    ledger_chunk,
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match reserved {
                Ok(_) | Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(InvoicingError::Busy)
    }

    /// Steps 2 and 3 of the module doc for a reserved document. `event`
    /// builds the write of the document numbered `number` in `series` to
    /// the book stream it is given (the version is set here), and the
    /// document as that write says it.
    async fn issue_reserved<F>(
        &self,
        document_id: &str,
        event: F,
    ) -> Result<TaxDocument, InvoicingError>
    where
        F: Fn(&str, &str, u64) -> (evento::WriteBuilder, TaxDocument),
    {
        for _ in 0..ATTEMPTS {
            let Some(index) = document_projection()
                .load(document_id)
                .tenant(&self.tenant)
                .execute(&self.executor)
                .await?
            else {
                return Err(anyhow::anyhow!("document {document_id} is not reserved").into());
            };
            if let Some(document) = index.document {
                return Ok(document);
            }

            // A retry: the document may be in a chunk already.
            let open = self.open_book(&index.series).await?;
            if let Some((book, document)) = self.find_issued(&index, &open, document_id).await? {
                self.record(&index, &book, &document).await?;
                return Ok(document);
            }

            // 2. Issue.
            let (mut write, document) = event(&open.id, &index.series, open.next());
            let committed = write
                .original_version(open.version()?)
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match committed {
                Ok(_) => {}
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }

            // 3. Record.
            self.record(&index, &open.id, &document).await?;
            return Ok(document);
        }
        Err(InvoicingError::Busy)
    }

    /// Points the index at its book, the document copied beside; another
    /// writer having done it already is fine.
    async fn record(
        &self,
        index: &DocumentState,
        book_id: &str,
        document: &TaxDocument,
    ) -> Result<(), InvoicingError> {
        let recorded = index
            .write()?
            .event(&Filed {
                book_id: book_id.to_owned(),
                document: document.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await;
        match recorded {
            Ok(_) | Err(WriteError::InvalidOriginalVersion) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// The document, with the chunk holding it, when a writer put it in
    /// one: looked for from the chunk open when it was reserved to the open
    /// one (`open`, read already), reading a chunk's documents only once
    /// their ids say it is there.
    async fn find_issued(
        &self,
        index: &DocumentState,
        open: &OpenBook,
        document_id: &str,
    ) -> Result<Option<(String, TaxDocument)>, InvoicingError> {
        for chunk in index.chunk..=open.chunk {
            let id = book_id(&index.series, chunk);
            let holds = if chunk == open.chunk {
                open.holds(document_id)
            } else {
                book_projection()
                    .load(&id)
                    .tenant(&self.tenant)
                    .execute(&self.executor)
                    .await?
                    .is_some_and(|book| book.documents.contains(document_id))
            };
            if !holds {
                continue;
            }
            let document = book_documents_projection()
                .load(&id)
                .tenant(&self.tenant)
                .execute(&self.executor)
                .await?
                .and_then(|book| book.documents.get(document_id).cloned())
                .ok_or_else(|| anyhow::anyhow!("document {document_id} is not in book {id}"))?;
            return Ok(Some((id, document)));
        }
        Ok(None)
    }

    /// The chunk of `series` the pointer names now: where a document
    /// reserved now is written, or a later one.
    async fn open_chunk_number(&self, series: &str) -> Result<u32, InvoicingError> {
        Ok(book_pointer_projection()
            .load(book_pointer_id(series))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?
            .map_or(0, |pointer| pointer.chunk))
    }

    /// The chunk of `series` the next document goes in: the one the pointer
    /// names, rolled past while full.
    async fn open_book(&self, series: &str) -> Result<OpenBook, InvoicingError> {
        loop {
            let open = self.read_open_book(series).await?;
            if !open.full()? {
                return Ok(open);
            }
            self.roll(series, open).await?;
        }
    }

    /// The chunk the pointer names, as it is now.
    async fn read_open_book(&self, series: &str) -> Result<OpenBook, InvoicingError> {
        let pointer = book_pointer_projection()
            .load(book_pointer_id(series))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?;
        let chunk = pointer.as_ref().map_or(0, |pointer| pointer.chunk);
        let id = book_id(series, chunk);
        let state = book_projection()
            .load(&id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?;
        if chunk > 0 && state.is_none() {
            // Its `Opened` is committed before the pointer names it: a read
            // that sees the one without the other is behind, and numbering
            // from nothing would start the chunk at 1.
            return Err(
                anyhow::anyhow!("chunk {chunk} of {series} is named but not opened").into(),
            );
        }
        Ok(OpenBook {
            pointer,
            chunk,
            id,
            state,
        })
    }

    /// Opens the chunk after the full one `open`, from the number it ended
    /// with, then points at it. Another writer doing the same at the same
    /// moment carries the same number, so either write losing its race is
    /// the work done.
    async fn roll(&self, series: &str, open: OpenBook) -> Result<(), InvoicingError> {
        let Some(full) = open.state else {
            return Ok(());
        };
        let next = open.chunk + 1;
        let opened = evento::append(book_id(series, next))
            .original_version(0)
            .event(&Opened {
                last_number: full.last_number,
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await;
        match opened {
            Ok(_) | Err(WriteError::InvalidOriginalVersion) => {}
            Err(err) => return Err(err.into()),
        }
        let rolled = Rolled { chunk: next };
        let pointed = match open.pointer {
            Some(pointer) => {
                pointer
                    .write()?
                    .event(&rolled)
                    .tenant(&self.tenant)
                    .commit(&self.executor)
                    .await
            }
            None => {
                evento::append(book_pointer_id(series))
                    .original_version(0)
                    .event(&rolled)
                    .tenant(&self.tenant)
                    .commit(&self.executor)
                    .await
            }
        };
        match pointed {
            Ok(_) | Err(WriteError::InvalidOriginalVersion) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// A document by its index stream, once issued: read from that stream
    /// alone, never from its book.
    pub async fn load_document(
        &self,
        document_id: &str,
    ) -> Result<Option<TaxDocument>, InvoicingError> {
        Ok(document_projection()
            .load(document_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?
            .and_then(|index| index.document))
    }

    /// The invoice of an order, once issued.
    pub async fn load_invoice_of_order(
        &self,
        order_id: &str,
    ) -> Result<Option<TaxDocument>, InvoicingError> {
        self.load_document(&invoice_id(order_id)).await
    }

    /// The credit note of a refund, once issued.
    pub async fn load_credit_note_of_refund(
        &self,
        refund_id: &str,
    ) -> Result<Option<TaxDocument>, InvoicingError> {
        self.load_document(&credit_note_id(refund_id)).await
    }
}

#[cfg(test)]
mod tests;
