use super::*;
use crate::rates::ExchangeRate;
use crate::tax::{TaxProfile, TaxRegime};
use crate::value_object::{PAYMENT_METHOD_CARD, VatSubtotal, book_id, ledger_pointer_id};

/// The tenant the tests act in, unless they say otherwise.
const TENANT: &str = "tenant-1";

async fn command() -> Command<evento::Turso> {
    command_in(TENANT).await
}

/// A gateway of `tenant` over a fresh store.
async fn command_in(tenant: &str) -> Command<evento::Turso> {
    Command::new(evento::Turso::in_memory_concurrent().await.unwrap(), tenant)
}

/// 2026-10-14T21:00:00Z.
const NOW: u64 = 1_792_011_600;

/// Issues with the ledger in the same store (its default tenant): one
/// tenant, one company.
trait IssueHere {
    async fn issue_invoice_here(
        &self,
        invoice: NewInvoice,
        now: u64,
    ) -> Result<TaxDocument, InvoicingError>;
}

impl IssueHere for Command<evento::Turso> {
    async fn issue_invoice_here(
        &self,
        invoice: NewInvoice,
        now: u64,
    ) -> Result<TaxDocument, InvoicingError> {
        self.issue_invoice(invoice, &Ledger(self.executor.clone()), now)
            .await
    }
}

fn invoice(order_id: &str) -> NewInvoice {
    NewInvoice {
        company_id: "company-1".into(),
        tenant_id: "tenant-1".into(),
        series_code: String::new(),
        order_id: order_id.to_owned(),
        order_reference: "K7Q4-MZP2".to_owned(),
        paid_at: NOW - 5,
        payment_method: PAYMENT_METHOD_CARD.to_owned(),
        seller: Seller {
            address: Address {
                name: "Acme SAS".into(),
                ..Default::default()
            },
            siret: "12002701600092".into(),
            vat_number: Some("FR85120027016".into()),
            ..Default::default()
        },
        buyer: Address {
            name: "Ada Lovelace".into(),
            ..Default::default()
        },
        buyer_email: "ada@example.org".into(),
        delivery: Address {
            name: "Ada Lovelace".into(),
            postal_code: "75002".into(),
            city: "Paris".into(),
            country: "FR".into(),
            ..Default::default()
        },
        currency: "EUR".into(),
        lines: vec![
            NewInvoiceLine {
                name: "Mug".into(),
                quantity: 2,
                unit_amount_cents: 1250,
                tax_category: "standard".into(),
                ..Default::default()
            },
            NewInvoiceLine {
                name: "Book".into(),
                quantity: 1,
                unit_amount_cents: 1999,
                tax_category: "books".into(),
                ..Default::default()
            },
        ],
        discount: None,
        shipping: None,
        total_cents: 4499,
        issued_by: "test".into(),
        tax: TaxProfile {
            vat_registered: true,
            oss_registered: false,
            uk_vat_registered: false,
            ioss_registered: false,
        },
        buyer_vat_number: None,
        vies_reference: None,
        unchecked_vat_number: None,
        euro_rate: None,
        uk_vat_number: None,
        pound_rate: None,
    }
}

/// 1 € = 1.25 $ on the day of the tests.
fn dollar_rate() -> ExchangeRate {
    ExchangeRate::ecb("USD", "1.25", "2026-10-14")
}

/// [`to_germany`], priced in dollars with the day's rate.
fn to_germany_in_dollars(order_id: &str, amount_cents: u64) -> NewInvoice {
    NewInvoice {
        currency: "USD".into(),
        euro_rate: Some(dollar_rate()),
        ..to_germany(order_id, amount_cents)
    }
}

/// An order of `amount_cents` (VAT included, standard goods) shipped to
/// Germany.
fn to_germany(order_id: &str, amount_cents: u64) -> NewInvoice {
    let base = invoice(order_id);
    NewInvoice {
        delivery: Address {
            country: "DE".into(),
            postal_code: "10115".into(),
            ..base.delivery.clone()
        },
        lines: vec![NewInvoiceLine {
            name: "Lamp".into(),
            quantity: 1,
            unit_amount_cents: amount_cents,
            tax_category: "standard".into(),
            ..Default::default()
        }],
        total_cents: amount_cents,
        ..base
    }
}

#[tokio::test]
async fn invoices_are_numbered_in_turn_and_once_per_order() {
    let cmd = command().await;
    let first = cmd.issue_invoice_here(invoice("o1"), NOW).await.unwrap();
    assert_eq!(first.label, "F2026-000001");
    assert_eq!(first.total_cents, 4499);
    assert_eq!(first.vat.len(), 2);
    assert_eq!(first.total_excl_vat_cents + first.total_vat_cents, 4499);

    // The same order again: the same invoice, no number taken.
    let again = cmd
        .issue_invoice_here(invoice("o1"), NOW + 60)
        .await
        .unwrap();
    assert_eq!(again, first);
    let second = cmd.issue_invoice_here(invoice("o2"), NOW).await.unwrap();
    assert_eq!(second.label, "F2026-000002");
    assert_eq!(
        cmd.load_invoice_of_order("o2").await.unwrap().unwrap(),
        second
    );
    assert!(cmd.load_invoice_of_order("o3").await.unwrap().is_none());

    let wrong = NewInvoice {
        total_cents: 1,
        ..invoice("o3")
    };
    assert!(matches!(
        cmd.issue_invoice_here(wrong, NOW).await.unwrap_err(),
        InvoicingError::TotalMismatch
    ));
}

#[tokio::test]
async fn an_issued_document_is_copied_into_its_index_stream() {
    let cmd = command().await;
    let first = cmd.issue_invoice_here(invoice("o1"), NOW).await.unwrap();
    let index = document_projection()
        .load(invoice_id("o1"))
        .tenant(&cmd.tenant)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(index.book_id.as_deref(), Some(book_id("F2026", 0).as_str()));
    assert_eq!(index.document, Some(first));
}

#[tokio::test]
async fn a_document_is_read_from_its_index_alone() {
    // An index whose book is nowhere in this store: what a page reads is the
    // index's own copy, so the book is never replayed to show one document.
    let cmd = command().await;
    let document_id = invoice_id("o1");
    let document = TaxDocument {
        document_id: document_id.clone(),
        kind: DocumentKind::Invoice,
        series: "F2026".into(),
        number: 1,
        label: "F2026-000001".into(),
        order_id: "o1".into(),
        total_cents: 4499,
        ..TaxDocument::default()
    };
    evento::append(&document_id)
        .original_version(0)
        .event(&Reserved {
            series: "F2026".into(),
            year: 2026,
            chunk: 0,
            ledger_chunk: Some(0),
        })
        .event(&Filed {
            book_id: book_id("F2026", 0),
            document: document.clone(),
        })
        .tenant(&cmd.tenant)
        .commit(&cmd.executor)
        .await
        .unwrap();
    assert_eq!(
        cmd.load_invoice_of_order("o1").await.unwrap(),
        Some(document)
    );
}

/// A document recorded before the United Kingdom's VAT was held (#969)
/// reads as the same document, in the shape of today.
#[tokio::test]
async fn a_document_recorded_in_the_shape_of_before_reads_the_same() {
    use crate::aggregator::document::Recorded;
    use crate::tax::Regime;
    use crate::value_object::IssuedDocument;

    let cmd = command().await;
    let document_id = invoice_id("o1");
    let recorded = IssuedDocument {
        document_id: document_id.clone(),
        kind: DocumentKind::Invoice,
        series: "F2026".into(),
        number: 1,
        label: "F2026-000001".into(),
        order_id: "o1".into(),
        currency: "GBP".into(),
        vat: vec![VatSubtotal {
            rate_bps: 1900,
            base_cents: 3781,
            vat_cents: 718,
        }],
        total_cents: 4499,
        regime: Regime::Oss,
        tax_country: "DE".into(),
        euro_rate: Some(ExchangeRate::ecb("GBP", "0.86", "2026-10-14")),
        total_vat_eur_cents: Some(835),
        ..IssuedDocument::default()
    };
    evento::append(&document_id)
        .original_version(0)
        .event(&Reserved {
            series: "F2026".into(),
            year: 2026,
            chunk: 0,
            ledger_chunk: Some(0),
        })
        .event(&Recorded {
            book_id: book_id("F2026", 0),
            document: recorded.clone(),
        })
        .tenant(&cmd.tenant)
        .commit(&cmd.executor)
        .await
        .unwrap();
    let read = cmd.load_invoice_of_order("o1").await.unwrap().unwrap();
    assert_eq!(read, TaxDocument::from(recorded));
    assert_eq!(read.regime, TaxRegime::Oss);
    assert_eq!(read.tax_country, "DE");
    assert_eq!(read.total_vat_eur_cents, Some(835));
    assert_eq!(read.uk_vat, None);
    // Every regime of before is the same one today.
    for (old, new) in [
        (Regime::Domestic, TaxRegime::Domestic),
        (Regime::Franchise, TaxRegime::Franchise),
        (Regime::DistanceOrigin, TaxRegime::DistanceOrigin),
        (Regime::Oss, TaxRegime::Oss),
        (Regime::ReverseCharge, TaxRegime::ReverseCharge),
        (Regime::Export, TaxRegime::Export),
    ] {
        assert_eq!(TaxRegime::from(old), new);
    }
}

#[tokio::test]
async fn books_fill_and_the_series_carries_on_in_the_next() {
    let cmd = command().await;
    let mut labels = Vec::new();
    for i in 0..8 {
        let document = cmd
            .issue_invoice_here(invoice(&format!("o{i}")), NOW)
            .await
            .unwrap();
        labels.push(document.label);
    }
    let expected: Vec<String> = (1..=8).map(|n| format!("F2026-{n:06}")).collect();
    assert_eq!(labels, expected);
    // Chunks of three events: three documents in the first, then two after
    // the `Opened` each later chunk starts with. The pointer names the open
    // one, which numbers on from the one before.
    let pointer = book_pointer_projection()
        .load(book_pointer_id("F2026"))
        .tenant(&cmd.tenant)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pointer.chunk, 3);
    let load = |chunk: u32| {
        let cmd = &cmd;
        async move {
            book_projection()
                .load(book_id("F2026", chunk))
                .tenant(&cmd.tenant)
                .execute(&cmd.executor)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let third = load(2).await;
    assert_eq!(third.documents.len(), 2);
    assert_eq!(third.last_number, 7);
    let fourth = load(3).await;
    assert_eq!(fourth.documents.len(), 1);
    assert_eq!(fourth.last_number, 8);
    assert_eq!(fourth.aggregate_version().unwrap(), 2);
    // An old one is still found through its index.
    let first = cmd.load_invoice_of_order("o0").await.unwrap().unwrap();
    assert_eq!(first.label, "F2026-000001");
}

#[tokio::test]
async fn a_document_written_before_a_roll_is_found_from_its_reserved_chunk() {
    let cmd = command().await;
    cmd.issue_invoice_here(invoice("o1"), NOW).await.unwrap();
    cmd.issue_invoice_here(invoice("o2"), NOW).await.unwrap();
    // A writer reserved o3 while chunk 0 was open, wrote it there (filling
    // the chunk) and stopped before recording the index.
    let document_id = invoice_id("o3");
    evento::append(&document_id)
        .original_version(0)
        .event(&Reserved {
            series: "F2026".into(),
            year: 2026,
            chunk: 0,
            ledger_chunk: Some(0),
        })
        .tenant(&cmd.tenant)
        .commit(&cmd.executor)
        .await
        .unwrap();
    evento::append(book_id("F2026", 0))
        .original_version(2)
        .event(&issued_in_book(&document_id, "o3", 3))
        .tenant(&cmd.tenant)
        .commit(&cmd.executor)
        .await
        .unwrap();
    // The series rolled on without it.
    for order in ["o4", "o5", "o6"] {
        cmd.issue_invoice_here(invoice(order), NOW).await.unwrap();
    }
    let sixth = cmd.load_invoice_of_order("o6").await.unwrap().unwrap();
    assert_eq!(sixth.label, "F2026-000006");
    assert_eq!(
        document_projection()
            .load(invoice_id("o6"))
            .tenant(&cmd.tenant)
            .execute(&cmd.executor)
            .await
            .unwrap()
            .unwrap()
            .chunk,
        1,
        "o6 was reserved while chunk 1 was open"
    );

    // The retry looks from chunk 0, where it reserved, and takes no number.
    let retried = cmd.issue_invoice_here(invoice("o3"), NOW).await.unwrap();
    assert_eq!(retried.label, "F2026-000003");
    assert_eq!(retried.total_cents, 4499);
    let index = document_projection()
        .load(&document_id)
        .tenant(&cmd.tenant)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(index.book_id.as_deref(), Some(book_id("F2026", 0).as_str()));
    let seventh = cmd.issue_invoice_here(invoice("o7"), NOW).await.unwrap();
    assert_eq!(seventh.label, "F2026-000007");
}

/// An invoice of `order_id` as a book holds it, numbered `number`.
fn issued_in_book(document_id: &str, order_id: &str, number: u64) -> InvoiceIssued {
    let data = invoice(order_id);
    InvoiceIssued {
        document_id: document_id.to_owned(),
        series: "F2026".into(),
        number,
        issued_at: NOW,
        order_id: data.order_id,
        order_reference: data.order_reference,
        paid_at: data.paid_at,
        payment_method: data.payment_method,
        seller: data.seller,
        buyer: data.buyer,
        buyer_email: data.buyer_email,
        delivery: data.delivery,
        currency: data.currency,
        vat: Vec::new(),
        lines: Vec::new(),
        total_excl_vat_cents: 0,
        total_vat_cents: 0,
        total_cents: 4499,
        template: TEMPLATE_VERSION,
        issued_by: data.issued_by,
        company_id: data.company_id,
        regime: "domestic".into(),
        tax_country: "FR".into(),
        buyer_vat_number: None,
        vies_reference: None,
        unchecked_vat_number: None,
        eu_distance_sales_cents: 0,
        eu_threshold_passed: false,
    }
}

#[tokio::test]
async fn a_new_year_starts_a_new_series() {
    let cmd = command().await;
    cmd.issue_invoice_here(invoice("o1"), NOW).await.unwrap();
    let next_year = NOW + 90 * 86_400;
    let document = cmd
        .issue_invoice_here(invoice("o2"), next_year)
        .await
        .unwrap();
    assert_eq!(document.label, "F2027-000001");
}

#[tokio::test]
async fn a_crash_after_the_number_never_takes_a_second_one() {
    let cmd = command().await;
    cmd.issue_invoice_here(invoice("o1"), NOW).await.unwrap();
    // A writer reserved o2 and wrote it into the book, then stopped before
    // recording the index.
    let document_id = invoice_id("o2");
    evento::append(&document_id)
        .original_version(0)
        .event(&Reserved {
            series: "F2026".into(),
            year: 2026,
            chunk: 0,
            ledger_chunk: Some(0),
        })
        .tenant(&cmd.tenant)
        .commit(&cmd.executor)
        .await
        .unwrap();
    let book = book_projection()
        .load(book_id("F2026", 0))
        .tenant(&cmd.tenant)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    evento::append(book_id("F2026", 0))
        .original_version(book.aggregate_version().unwrap())
        .event(&issued_in_book(&document_id, "o2", 2))
        .tenant(&cmd.tenant)
        .commit(&cmd.executor)
        .await
        .unwrap();
    assert!(cmd.load_invoice_of_order("o2").await.unwrap().is_none());

    // The retry finds it and records it, in the series it reserved, even a
    // year later.
    let retried = cmd
        .issue_invoice_here(invoice("o2"), NOW + 365 * 86_400)
        .await
        .unwrap();
    assert_eq!(retried.label, "F2026-000002");
    let third = cmd.issue_invoice_here(invoice("o3"), NOW).await.unwrap();
    assert_eq!(third.label, "F2026-000003");
}

#[tokio::test]
async fn writers_racing_never_share_or_skip_a_number() {
    let cmd = command().await;
    // Two issued already: the race fills chunk 0 and rolls into chunk 1.
    cmd.issue_invoice_here(invoice("o0"), NOW).await.unwrap();
    cmd.issue_invoice_here(invoice("o1"), NOW).await.unwrap();
    let issues = (0..6).map(|i| {
        let cmd = Command::new(cmd.executor.clone(), &cmd.tenant);
        async move {
            // Two writers per order, as when two nodes answer the same event.
            let order = format!("o{}", 2 + i / 2);
            cmd.issue_invoice_here(invoice(&order), NOW).await.unwrap()
        }
    });
    let documents = futures_join(issues).await;
    let mut by_order: BTreeMap<String, String> = BTreeMap::new();
    for document in &documents {
        let label = by_order
            .entry(document.order_id.clone())
            .or_insert_with(|| document.label.clone());
        assert_eq!(*label, document.label, "one number per order");
    }
    let mut labels: Vec<&String> = by_order.values().collect();
    labels.sort();
    assert_eq!(labels, ["F2026-000003", "F2026-000004", "F2026-000005"]);
    let pointer = book_pointer_projection()
        .load(book_pointer_id("F2026"))
        .tenant(&cmd.tenant)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pointer.chunk, 1);
}

async fn futures_join<F>(futures: impl Iterator<Item = F>) -> Vec<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let handles: Vec<_> = futures.map(tokio::spawn).collect();
    let mut out = Vec::new();
    for handle in handles {
        out.push(handle.await.unwrap());
    }
    out
}

#[tokio::test]
async fn a_refund_is_credited_against_the_invoice() {
    let cmd = command().await;
    let missing = NewCreditNote {
        order_id: "o1".into(),
        refund_id: "re_1".into(),
        amount_cents: 100,
        issued_by: "test".into(),
        ..Default::default()
    };
    assert!(matches!(
        cmd.issue_credit_note(missing.clone(), NOW)
            .await
            .unwrap_err(),
        InvoicingError::InvoiceNotFound
    ));
    let invoice = cmd.issue_invoice_here(invoice("o1"), NOW).await.unwrap();
    let credit = cmd.issue_credit_note(missing.clone(), NOW).await.unwrap();
    assert_eq!(credit.label, "A2026-000001");
    assert_eq!(credit.kind, DocumentKind::CreditNote);
    assert_eq!(
        credit.invoice_label.as_deref(),
        Some(invoice.label.as_str())
    );
    assert_eq!(credit.total_cents, 100);
    assert_eq!(credit.total_excl_vat_cents + credit.total_vat_cents, 100);
    // The same refund again: the same credit note.
    assert_eq!(cmd.issue_credit_note(missing, NOW).await.unwrap(), credit);

    let whole = NewCreditNote {
        order_id: "o1".into(),
        refund_id: "re_2".into(),
        amount_cents: invoice.total_cents,
        issued_by: "test".into(),
        ..Default::default()
    };
    let whole = cmd.issue_credit_note(whole, NOW).await.unwrap();
    assert_eq!(whole.label, "A2026-000002");
    assert_eq!(whole.vat, invoice.vat);
    let too_much = NewCreditNote {
        order_id: "o1".into(),
        refund_id: "re_3".into(),
        amount_cents: invoice.total_cents + 1,
        issued_by: "test".into(),
        ..Default::default()
    };
    assert!(matches!(
        cmd.issue_credit_note(too_much, NOW).await.unwrap_err(),
        InvoicingError::CreditTooLarge
    ));
}

fn exchange_line(name: &str, unit_amount_cents: u64, tax_category: &str) -> NewInvoiceLine {
    NewInvoiceLine {
        name: name.into(),
        quantity: 2,
        unit_amount_cents,
        tax_category: tax_category.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn goods_sent_in_place_of_others_get_a_credit_note_and_an_invoice() {
    let cmd = command().await;
    let exchange = NewExchange {
        order_id: "o1".into(),
        key: "7".into(),
        earlier: Vec::new(),
        returned: vec![exchange_line("Mug", 1250, "standard")],
        sent: vec![exchange_line("Cup", 1250, "standard")],
        discount_cents: 0,
        issued_by: "test".into(),
    };
    assert!(matches!(
        cmd.issue_exchange(exchange.clone(), NOW).await.unwrap_err(),
        InvoicingError::InvoiceNotFound
    ));
    let first = cmd.issue_invoice_here(invoice("o1"), NOW).await.unwrap();
    let later = NOW + 86_400;
    let issued = cmd.issue_exchange(exchange.clone(), later).await.unwrap();

    // The credit note takes back the goods, by name, and no money.
    let credit = &issued.credit_note;
    assert_eq!(credit.label, "A2026-000001");
    assert_eq!(credit.kind, DocumentKind::CreditNote);
    assert_eq!(credit.invoice_label.as_deref(), Some(first.label.as_str()));
    assert_eq!(credit.refund_id, None);
    assert!(credit.is_exchange());
    assert_eq!(credit.lines.len(), 1);
    assert_eq!(credit.lines[0].name, "Mug");
    assert_eq!(credit.lines[0].vat_rate_bps, Some(2000));
    assert_eq!(credit.total_cents, 2500);
    assert_eq!(
        credit.vat,
        vec![VatSubtotal {
            rate_bps: 2000,
            base_cents: 2083,
            vat_cents: 417,
        }]
    );

    // The invoice names what goes instead, worth the same, taxed as the
    // first one, and says which invoice it completes.
    let sent = &issued.invoice;
    assert_eq!(sent.label, "F2026-000002");
    assert_eq!(sent.kind, DocumentKind::Invoice);
    assert_eq!(sent.invoice_label.as_deref(), Some(first.label.as_str()));
    assert_eq!(
        sent.invoice_document_id.as_deref(),
        Some(first.document_id.as_str())
    );
    assert!(sent.is_exchange());
    assert_eq!(sent.lines[0].name, "Cup");
    assert_eq!(sent.total_cents, credit.total_cents);
    assert_eq!(sent.vat, credit.vat);
    assert_eq!(sent.regime, first.regime);
    assert_eq!(sent.paid_at, first.paid_at);
    assert_eq!(sent.buyer, first.buyer);
    assert_eq!(sent.delivery, first.delivery);
    assert_eq!(sent.issued_at, later);

    // Asked again: the same two documents, no number taken.
    assert_eq!(
        cmd.issue_exchange(exchange.clone(), later).await.unwrap(),
        issued
    );
    assert_eq!(
        cmd.load_exchange("o1", "7").await.unwrap(),
        Some(issued.clone())
    );
    assert_eq!(cmd.load_exchange("o1", "8").await.unwrap(), None);
    // The order's invoice is still the first: a refund is credited against it.
    assert_eq!(
        cmd.load_invoice_of_order("o1").await.unwrap().as_ref(),
        Some(&first)
    );
    assert!(!first.is_exchange());
    let refund = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 300,
                issued_by: "test".into(),
                ..Default::default()
            },
            later,
        )
        .await
        .unwrap();
    assert_eq!(refund.label, "A2026-000002");
    assert!(!refund.is_exchange());

    // The documents are in their books as their index streams say them.
    let book = book_documents_projection()
        .load(book_id("A2026", 0))
        .tenant(TENANT)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        book.documents.get(&credit.document_id),
        Some(credit),
        "the book's copy names the goods too"
    );
    let book = book_documents_projection()
        .load(book_id("F2026", 0))
        .tenant(TENANT)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(book.documents.get(&sent.document_id), Some(sent));
}

#[tokio::test]
async fn an_exchange_keeps_the_discount_and_each_kind_of_goods_its_rate() {
    let cmd = command().await;
    // 44.99 at full price, 4.50 off with a code: 40.49 paid.
    let first = cmd
        .issue_invoice_here(
            NewInvoice {
                discount: Some(InvoiceDiscount {
                    code: "TEN".into(),
                    amount_cents: 450,
                }),
                total_cents: 4049,
                ..invoice("o1")
            },
            NOW,
        )
        .await
        .unwrap();
    // The two mugs (25.00, 2.50 of the code) go as a book instead.
    let exchange = NewExchange {
        order_id: "o1".into(),
        key: "9".into(),
        earlier: Vec::new(),
        returned: vec![exchange_line("Mug", 1250, "standard")],
        sent: vec![exchange_line("Atlas", 1250, "books")],
        discount_cents: 250,
        issued_by: "test".into(),
    };
    let issued = cmd.issue_exchange(exchange.clone(), NOW).await.unwrap();
    let discount = Some(InvoiceDiscount {
        code: "TEN".into(),
        amount_cents: 250,
    });
    assert_eq!(issued.credit_note.discount, discount);
    assert_eq!(issued.invoice.discount, discount);
    assert_eq!(issued.credit_note.total_cents, 2250);
    assert_eq!(issued.invoice.total_cents, 2250);
    // What goes back was taxed at 20 %, what is sent is a book at 5.5 %.
    assert_eq!(issued.credit_note.vat[0].rate_bps, 2000);
    assert_eq!(issued.credit_note.vat[0].total_cents(), 2250);
    assert_eq!(issued.invoice.lines[0].vat_rate_bps, Some(550));
    assert_eq!(issued.invoice.vat[0].rate_bps, 550);
    assert_eq!(issued.invoice.vat[0].total_cents(), 2250);
    assert_eq!(first.discount.as_ref().unwrap().amount_cents, 450);

    let refused = |change: fn(&mut NewExchange)| {
        let mut exchange = NewExchange {
            key: "10".into(),
            ..exchange.clone()
        };
        change(&mut exchange);
        exchange
    };
    // Not worth the same.
    let err = cmd
        .issue_exchange(refused(|e| e.sent[0].unit_amount_cents = 1200), NOW)
        .await
        .unwrap_err();
    assert!(matches!(err, InvoicingError::TotalMismatch));
    // More of the code than the invoice took off.
    let err = cmd
        .issue_exchange(refused(|e| e.discount_cents = 451), NOW)
        .await
        .unwrap_err();
    assert!(matches!(err, InvoicingError::TotalMismatch));
    // Nothing sent.
    let err = cmd
        .issue_exchange(refused(|e| e.sent.clear()), NOW)
        .await
        .unwrap_err();
    assert!(matches!(err, InvoicingError::EmptyInvoice));
    // Worth more than the invoice.
    let err = cmd
        .issue_exchange(
            refused(|e| {
                e.discount_cents = 0;
                e.returned[0].unit_amount_cents = 5000;
                e.sent[0].unit_amount_cents = 5000;
            }),
            NOW,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, InvoicingError::CreditTooLarge));
    assert_eq!(cmd.load_exchange("o1", "10").await.unwrap(), None);
}

#[tokio::test]
async fn an_exchange_is_taxed_as_its_sale_was_and_counts_no_distance_sale() {
    let cmd = command().await;
    // A distance sale to Germany, counted once.
    let first = cmd
        .issue_invoice_here(to_germany("o1", 12_000), NOW)
        .await
        .unwrap();
    assert_eq!(first.regime, TaxRegime::DistanceOrigin);
    let lamp = |name: &str| NewInvoiceLine {
        name: name.into(),
        quantity: 1,
        unit_amount_cents: 12_000,
        tax_category: "standard".into(),
        ..Default::default()
    };
    let issued = cmd
        .issue_exchange(
            NewExchange {
                order_id: "o1".into(),
                key: "3".into(),
                earlier: Vec::new(),
                returned: vec![lamp("Lamp")],
                sent: vec![lamp("Lantern")],
                discount_cents: 0,
                issued_by: "test".into(),
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(issued.invoice.regime, TaxRegime::DistanceOrigin);
    assert_eq!(issued.invoice.tax_country, first.tax_country);
    assert_eq!(issued.invoice.lines[0].vat_rate_bps, Some(2000));
    assert_eq!(
        issued.invoice.eu_distance_sales_cents,
        first.eu_distance_sales_cents
    );
    // The next sale counts from the first invoice's total: the exchange
    // added nothing to the year's distance sales.
    let next = cmd
        .issue_invoice_here(to_germany("o2", 12_000), NOW)
        .await
        .unwrap();
    assert_eq!(
        next.eu_distance_sales_cents,
        2 * first.eu_distance_sales_cents
    );

    let abroad = NewInvoice {
        delivery: Address {
            country: "US".into(),
            postal_code: "10001".into(),
            ..Address::default()
        },
        ..invoice("o3")
    };
    let abroad = cmd.issue_invoice_here(abroad, NOW).await.unwrap();
    assert_eq!(abroad.regime, TaxRegime::Export);
    let line = |name: &str| NewInvoiceLine {
        name: name.into(),
        quantity: 1,
        unit_amount_cents: 1000,
        tax_category: "standard".into(),
        ..Default::default()
    };
    let issued = cmd
        .issue_exchange(
            NewExchange {
                order_id: abroad.order_id.clone(),
                key: "1".into(),
                earlier: Vec::new(),
                returned: vec![line("A")],
                sent: vec![line("B")],
                discount_cents: 0,
                issued_by: "test".into(),
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(issued.invoice.lines[0].vat_rate_bps, None);
    assert!(issued.invoice.vat.is_empty());
    assert!(issued.credit_note.vat.is_empty());
    assert_eq!(issued.invoice.total_vat_cents, 0);
}

#[tokio::test]
async fn a_discount_is_spread_over_the_rates_to_the_cent() {
    let cmd = command().await;
    // 10 % off 25.00 at 20 % and 19.99 at 5.5 %.
    let discounted = NewInvoice {
        discount: Some(InvoiceDiscount {
            code: "TEN".into(),
            amount_cents: 450,
        }),
        total_cents: 4049,
        ..invoice("o1")
    };
    let mismatch = NewInvoice {
        total_cents: 4499,
        ..discounted.clone()
    };
    assert!(matches!(
        cmd.issue_invoice_here(mismatch, NOW).await.unwrap_err(),
        InvoicingError::TotalMismatch
    ));

    let issued = cmd
        .issue_invoice_here(discounted.clone(), NOW)
        .await
        .unwrap();
    // The lines stay at full price; the discount sits beside them.
    assert_eq!(issued.lines[0].total_cents(), 2500);
    assert_eq!(
        issued.discount,
        Some(InvoiceDiscount {
            code: "TEN".into(),
            amount_cents: 450
        })
    );
    // 250 off the mugs, 200 off the book (the cent left over goes to the
    // larger remainder): 2250 at 20 %, 1799 at 5.5 %.
    assert_eq!(
        issued.vat,
        vec![
            VatSubtotal {
                rate_bps: 2000,
                base_cents: 1875,
                vat_cents: 375
            },
            VatSubtotal {
                rate_bps: 550,
                base_cents: 1705,
                vat_cents: 94
            },
        ]
    );
    assert_eq!(issued.total_cents, 4049);
    assert_eq!(issued.total_excl_vat_cents, 3580);
    assert_eq!(issued.total_vat_cents, 469);
    // Read back the same, and a retry finds it.
    assert_eq!(
        cmd.issue_invoice_here(discounted, NOW).await.unwrap(),
        issued
    );

    // A full refund credits what was paid, at the rates it was paid at.
    let whole = NewCreditNote {
        order_id: "o1".into(),
        refund_id: "re_1".into(),
        amount_cents: 4049,
        issued_by: "test".into(),
        ..Default::default()
    };
    let credit = cmd.issue_credit_note(whole, NOW).await.unwrap();
    assert_eq!(credit.vat, issued.vat);
    assert_eq!(credit.discount, None);
}

#[tokio::test]
async fn eu_distance_sales_pass_the_threshold_in_the_series_order() {
    let cmd = command().await;
    // 6,000 € then 4,800 € excluding VAT: French VAT, then the one that
    // passes 10,000 € is German already, and so is every one after.
    let first = cmd
        .issue_invoice_here(to_germany("o1", 720_000), NOW)
        .await
        .unwrap();
    assert_eq!(first.regime, TaxRegime::DistanceOrigin);
    assert_eq!(first.vat[0].rate_bps, 2000);
    assert_eq!(first.eu_distance_sales_cents, 600_000);
    let domestic = cmd.issue_invoice_here(invoice("o2"), NOW).await.unwrap();
    assert_eq!(domestic.regime, TaxRegime::Domestic);
    assert_eq!(
        domestic.eu_distance_sales_cents, 0,
        "a French sale does not count"
    );
    let second = cmd
        .issue_invoice_here(to_germany("o3", 600_000), NOW)
        .await
        .unwrap();
    assert_eq!(second.regime, TaxRegime::Oss);
    assert_eq!(second.tax_country, "DE");
    assert_eq!(second.vat[0].rate_bps, 1900);
    assert!(second.eu_threshold_passed);
    let small = cmd
        .issue_invoice_here(to_germany("o4", 1_000), NOW)
        .await
        .unwrap();
    assert_eq!(small.regime, TaxRegime::Oss);

    // Passed this year: German VAT all next year too, counting from zero.
    let next_year = NOW + 90 * 86_400;
    let january = cmd
        .issue_invoice_here(to_germany("o5", 1_000), next_year)
        .await
        .unwrap();
    assert!(january.label.starts_with("F2027-"));
    assert_eq!(january.regime, TaxRegime::Oss);
    assert_eq!(january.eu_distance_sales_cents, 840);
}

#[tokio::test]
async fn racing_writers_count_every_distance_sale_once() {
    let cmd = command().await;
    let issues = (0..6).map(|i| {
        let cmd = Command::new(cmd.executor.clone(), &cmd.tenant);
        async move {
            cmd.issue_invoice_here(to_germany(&format!("o{i}"), 240_000), NOW)
                .await
                .unwrap()
        }
    });
    let mut documents = futures_join(issues).await;
    documents.sort_by_key(|document| document.number);
    // 2,000 € each excluding VAT: the sixth passes 10,000 €.
    let totals: Vec<u64> = documents
        .iter()
        .map(|d| d.eu_distance_sales_cents)
        .collect();
    assert_eq!(totals[..4], [200_000, 400_000, 600_000, 800_000]);
    assert_eq!(totals[4], 1_000_000);
    let regimes: Vec<TaxRegime> = documents.iter().map(|d| d.regime).collect();
    assert_eq!(&regimes[..5], &[TaxRegime::DistanceOrigin; 5]);
    assert_eq!(regimes[5], TaxRegime::Oss);
}

#[tokio::test]
async fn a_valid_business_number_reverse_charges_and_its_credit_note_too() {
    let cmd = command().await;
    let business = NewInvoice {
        buyer_vat_number: Some("DE123456789".into()),
        vies_reference: Some("WAPIAAAAW1".into()),
        ..to_germany("o1", 12_000)
    };
    let invoice = cmd.issue_invoice_here(business, NOW).await.unwrap();
    assert_eq!(invoice.regime, TaxRegime::ReverseCharge);
    assert!(invoice.vat.is_empty());
    assert_eq!(invoice.total_excl_vat_cents, 12_000);
    assert_eq!(invoice.buyer_vat_number.as_deref(), Some("DE123456789"));
    assert_eq!(invoice.vies_reference.as_deref(), Some("WAPIAAAAW1"));
    assert_eq!(invoice.eu_distance_sales_cents, 0);

    let credit = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 2_000,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(credit.regime, TaxRegime::ReverseCharge);
    assert_eq!(credit.total_excl_vat_cents, 2_000);
    assert_eq!(credit.buyer_vat_number.as_deref(), Some("DE123456789"));

    // Exported: no VAT either.
    let export = NewInvoice {
        delivery: Address {
            country: "US".into(),
            postal_code: "10001".into(),
            ..Address::default()
        },
        ..invoice_for_export()
    };
    let export = cmd.issue_invoice_here(export, NOW).await.unwrap();
    assert_eq!(export.regime, TaxRegime::Export);
    assert!(export.vat.is_empty());
}

/// A seller registered for the One-Stop Shop invoices a Latvian shopper for
/// a book and a mug: the book at Latvia's 5 %, a rate the `world-tax` table
/// lacks and `tax_categories.json` overrides, the mug at its 21 %.
#[tokio::test]
async fn a_latvian_book_is_taxed_at_five_percent() {
    let cmd = command().await;
    let base = invoice("o1");
    let latvia = NewInvoice {
        delivery: Address {
            country: "LV".into(),
            postal_code: "LV-1050".into(),
            city: "Riga".into(),
            ..base.delivery.clone()
        },
        tax: TaxProfile {
            vat_registered: true,
            oss_registered: true,
            uk_vat_registered: false,
            ioss_registered: false,
        },
        lines: vec![
            NewInvoiceLine {
                name: "Book".into(),
                quantity: 1,
                unit_amount_cents: 2100,
                tax_category: "books".into(),
                ..Default::default()
            },
            NewInvoiceLine {
                name: "Mug".into(),
                quantity: 1,
                unit_amount_cents: 1210,
                tax_category: "standard".into(),
                ..Default::default()
            },
        ],
        total_cents: 3310,
        ..base
    };
    let issued = cmd.issue_invoice_here(latvia, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::Oss);
    assert_eq!(issued.tax_country, "LV");
    assert_eq!(issued.lines[0].vat_rate_bps, Some(500));
    assert_eq!(issued.lines[1].vat_rate_bps, Some(2100));
    // Highest rate first: 12.10 at 21 %: 10.00 + 2.10; 21.00 at 5 %: 20.00 + 1.00.
    assert_eq!(
        issued.vat,
        vec![
            VatSubtotal {
                rate_bps: 2100,
                base_cents: 1000,
                vat_cents: 210
            },
            VatSubtotal {
                rate_bps: 500,
                base_cents: 2000,
                vat_cents: 100
            },
        ]
    );
    assert_eq!(issued.total_excl_vat_cents, 3000);
    assert_eq!(issued.total_vat_cents, 310);
}

fn invoice_for_export() -> NewInvoice {
    invoice("o2")
}

#[tokio::test]
async fn tenants_of_one_company_share_its_threshold_in_series_of_their_own() {
    let shop = command_in("shop").await;
    let pro = command_in("pro").await;
    let platform = Ledger(command().await.executor);
    let of = |tenant: &str, code: &str, order: &str, amount: u64| NewInvoice {
        tenant_id: tenant.into(),
        series_code: code.into(),
        ..to_germany(order, amount)
    };

    // 6,000 € from one shop, then 5,000 € from the other: the company
    // passed 10,000 € with the second, which is taxed in Germany.
    let first = shop
        .issue_invoice(of("shop", "", "o1", 720_000), &platform, NOW)
        .await
        .unwrap();
    assert_eq!(first.label, "F2026-000001");
    assert_eq!(first.regime, TaxRegime::DistanceOrigin);
    let second = pro
        .issue_invoice(of("pro", "PRO", "o1", 600_000), &platform, NOW)
        .await
        .unwrap();
    assert_eq!(second.label, "PRO-F2026-000001");
    assert_eq!(second.regime, TaxRegime::Oss);
    assert_eq!(second.eu_distance_sales_cents, 600_000 + 504_202);

    // Their credit notes follow their invoices' series.
    let credit = pro
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 100,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(credit.label, "PRO-A2026-000001");
    assert_eq!(credit.company_id, "company-1");

    let total = platform.total("company-1", 2026).await.unwrap();
    assert!(total.passed);
    // Another company counts on its own.
    let other = platform.total("company-2", 2026).await.unwrap();
    assert_eq!(other, DistanceSales::default());
}

#[tokio::test]
async fn tenants_racing_for_one_ledger_count_every_sale_once() {
    let platform = command().await.executor;
    let issues = (0..6).map(|i| {
        let platform = platform.clone();
        async move {
            let tenant = command_in(&format!("t{i}")).await;
            let invoice = NewInvoice {
                tenant_id: format!("t{i}"),
                series_code: format!("T{i}"),
                ..to_germany(&format!("o{i}"), 240_000)
            };
            tenant
                .issue_invoice(invoice, &Ledger(platform), NOW)
                .await
                .unwrap()
        }
    });
    let mut documents = futures_join(issues).await;
    documents.sort_by_key(|document| document.eu_distance_sales_cents);
    let totals: Vec<u64> = documents
        .iter()
        .map(|d| d.eu_distance_sales_cents)
        .collect();
    assert_eq!(
        totals,
        [200_000, 400_000, 600_000, 800_000, 1_000_000, 1_201_681]
    );
    assert_eq!(
        documents
            .iter()
            .filter(|d| d.regime == TaxRegime::Oss)
            .count(),
        1,
        "only the sale that passes 10,000 € is taxed at destination"
    );
}

#[tokio::test]
async fn a_crash_after_counting_reuses_the_decision() {
    let cmd = command().await;
    let platform = Ledger(cmd.executor.clone());
    // Counted in the ledger (with the decision of the time), then nothing.
    platform
        .count("company-1", 2026, &invoice_id("o1"), "tenant-1", 0, |_| {
            crate::tax::Decision {
                regime: TaxRegime::Oss,
                tax_country: "DE".into(),
                rates: vec![Some(1900)],
                distance: DistanceSales {
                    sales_cents: 1_100_000,
                    passed: true,
                },
                euro_rate: None,
                ..Default::default()
            }
        })
        .await
        .unwrap();
    let invoice = cmd
        .issue_invoice(to_germany("o1", 12_000), &platform, NOW)
        .await
        .unwrap();
    assert_eq!(invoice.regime, TaxRegime::Oss);
    assert_eq!(invoice.eu_distance_sales_cents, 1_100_000);
    assert_eq!(
        platform.total("company-1", 2026).await.unwrap().sales_cents,
        1_100_000
    );
}

#[tokio::test]
async fn a_sale_counted_before_a_roll_is_found_from_its_reserved_chunk() {
    let cmd = command().await;
    let platform = Ledger(cmd.executor.clone());
    // Two sales counted, then o3 reserved while ledger chunk 0 was open and
    // counted there (filling the chunk), and nothing more.
    for order in ["o1", "o2"] {
        cmd.issue_invoice(to_germany(order, 120_000), &platform, NOW)
            .await
            .unwrap();
    }
    let document_id = invoice_id("o3");
    evento::append(&document_id)
        .original_version(0)
        .event(&Reserved {
            series: "F2026".into(),
            year: 2026,
            chunk: 0,
            ledger_chunk: Some(0),
        })
        .tenant(&cmd.tenant)
        .commit(&cmd.executor)
        .await
        .unwrap();
    let counted = platform
        .count("company-1", 2026, &document_id, TENANT, 0, |before| {
            crate::tax::Decision {
                regime: TaxRegime::DistanceOrigin,
                tax_country: "FR".into(),
                rates: vec![Some(2000)],
                distance: DistanceSales {
                    sales_cents: before.sales_cents + 100_000,
                    passed: false,
                },
                euro_rate: None,
                ..Default::default()
            }
        })
        .await
        .unwrap();
    assert_eq!(counted.distance.sales_cents, 300_000);
    // The ledger rolled on without it.
    for order in ["o4", "o5"] {
        cmd.issue_invoice(to_germany(order, 120_000), &platform, NOW)
            .await
            .unwrap();
    }
    let pointer = ledger_pointer_projection()
        .load(ledger_pointer_id("company-1", 2026))
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pointer.chunk, 1);
    assert_eq!(
        platform.total("company-1", 2026).await.unwrap().sales_cents,
        500_000
    );

    // The retry gets the decision it was counted with, not a second count.
    let retried = cmd
        .issue_invoice(to_germany("o3", 120_000), &platform, NOW)
        .await
        .unwrap();
    assert_eq!(retried.eu_distance_sales_cents, 300_000);
    assert_eq!(retried.label, "F2026-000005");
    assert_eq!(
        platform.total("company-1", 2026).await.unwrap().sales_cents,
        500_000
    );
}

#[tokio::test]
async fn shipping_is_taxed_at_the_rates_of_the_goods_it_carries() {
    let cmd = command().await;
    // 6.90 shipping on 25.00 at 20 % and 19.99 at 5.5 %.
    let shipped = NewInvoice {
        shipping: Some(InvoiceShipping {
            name: "VIP".into(),
            amount_cents: 690,
        }),
        total_cents: 4499 + 690,
        ..invoice("o1")
    };
    let mismatch = NewInvoice {
        total_cents: 4499,
        ..shipped.clone()
    };
    assert!(matches!(
        cmd.issue_invoice_here(mismatch, NOW).await.unwrap_err(),
        InvoicingError::TotalMismatch
    ));

    let issued = cmd.issue_invoice_here(shipped.clone(), NOW).await.unwrap();
    // The lines stay what the goods cost; shipping sits beside them.
    assert_eq!(issued.lines[0].total_cents(), 2500);
    assert_eq!(
        issued.shipping,
        Some(InvoiceShipping {
            name: "VIP".into(),
            amount_cents: 690
        })
    );
    // 383 rides with the mugs, 307 with the book (the cent left over goes
    // to the larger remainder): 2883 at 20 %, 2306 at 5.5 %.
    assert_eq!(
        issued.vat,
        vec![
            VatSubtotal {
                rate_bps: 2000,
                base_cents: 2403,
                vat_cents: 480
            },
            VatSubtotal {
                rate_bps: 550,
                base_cents: 2186,
                vat_cents: 120
            },
        ]
    );
    assert_eq!(issued.total_cents, 5189);
    assert_eq!(issued.total_excl_vat_cents, 4589);
    assert_eq!(issued.total_vat_cents, 600);
    assert_eq!(cmd.issue_invoice_here(shipped, NOW).await.unwrap(), issued);
}

#[test]
fn shipping_on_free_goods_is_shared_evenly() {
    assert_eq!(shipping_shares(&[0, 0], 491), vec![246, 245]);
    assert_eq!(shipping_shares(&[300, 100], 400), vec![300, 100]);
    assert_eq!(shipping_shares(&[300, 100], 0), vec![0, 0]);
}

#[tokio::test]
async fn a_distance_sale_in_dollars_counts_at_the_euro_rate() {
    let cmd = command().await;
    // 7,200 $ at 20 %: 6,000 $ excluding VAT, 4,800 € at 1.25; the VAT,
    // 1,200 $, is 960 €.
    let first = cmd
        .issue_invoice_here(to_germany_in_dollars("o1", 720_000), NOW)
        .await
        .unwrap();
    assert_eq!(first.regime, TaxRegime::DistanceOrigin);
    assert_eq!(first.currency, "USD");
    assert_eq!(first.vat[0].rate_bps, 2000);
    assert_eq!(first.total_vat_cents, 120_000);
    assert_eq!(first.eu_distance_sales_cents, 480_000);
    assert_eq!(first.euro_rate, Some(dollar_rate()));
    assert_eq!(first.total_vat_eur_cents, Some(96_000));
    // The same again: 9,600 €, still under.
    let second = cmd
        .issue_invoice_here(to_germany_in_dollars("o2", 720_000), NOW)
        .await
        .unwrap();
    assert_eq!(second.regime, TaxRegime::DistanceOrigin);
    assert_eq!(second.eu_distance_sales_cents, 960_000);
    // 1,200 $: 1,000 $ excluding VAT, 800 €, passes 10,000 €: German VAT,
    // and counted at the German rate (1,008.40 $, 806.72 €).
    let crossing = cmd
        .issue_invoice_here(to_germany_in_dollars("o3", 120_000), NOW)
        .await
        .unwrap();
    assert_eq!(crossing.regime, TaxRegime::Oss);
    assert_eq!(crossing.tax_country, "DE");
    assert_eq!(crossing.vat[0].rate_bps, 1900);
    assert!(crossing.eu_threshold_passed);
    assert_eq!(crossing.eu_distance_sales_cents, 960_000 + 80_672);
    assert_eq!(crossing.euro_rate, Some(dollar_rate()));
    // Its VAT, 191.60 $, is 153.28 € at the day's rate.
    assert_eq!(crossing.total_vat_cents, 19_160);
    assert_eq!(crossing.total_vat_eur_cents, Some(15_328));
    // Mixed with euros, every sale counts in euros.
    let euros = cmd
        .issue_invoice_here(to_germany("o4", 1_200), NOW)
        .await
        .unwrap();
    assert_eq!(euros.eu_distance_sales_cents, 960_000 + 80_672 + 1_008);
    assert_eq!(euros.euro_rate, None);
    assert_eq!(euros.total_vat_eur_cents, None);

    // A credit note gives the VAT back in dollars and in euros at the
    // invoice's rate: 120 $ of the first invoice is 20 $ of VAT, 16 €.
    let credit = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 12_000,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW + 86_400,
        )
        .await
        .unwrap();
    assert_eq!(credit.currency, "USD");
    assert_eq!(credit.total_vat_cents, 2_000);
    assert_eq!(credit.euro_rate, Some(dollar_rate()));
    assert_eq!(credit.total_vat_eur_cents, Some(1_600));
}

#[tokio::test]
async fn a_distance_sale_in_a_currency_without_a_euro_rate_is_not_issued() {
    let cmd = command().await;
    let without = NewInvoice {
        euro_rate: None,
        ..to_germany_in_dollars("o1", 12_000)
    };
    assert!(matches!(
        cmd.issue_invoice_here(without, NOW).await.unwrap_err(),
        InvoicingError::EuroRateMissing { ref currency } if currency == "USD"
    ));
    // The rate of another currency is no rate of this one.
    let wrong = NewInvoice {
        euro_rate: Some(ExchangeRate::ecb("GBP", "0.86", "2026-10-14")),
        ..to_germany_in_dollars("o1", 12_000)
    };
    assert!(matches!(
        cmd.issue_invoice_here(wrong, NOW).await.unwrap_err(),
        InvoicingError::EuroRateMissing { .. }
    ));
    // Nothing was reserved or numbered.
    assert!(cmd.load_invoice_of_order("o1").await.unwrap().is_none());
    let next = cmd
        .issue_invoice_here(to_germany_in_dollars("o2", 12_000), NOW)
        .await
        .unwrap();
    assert_eq!(next.label, "F2026-000001");

    // Registered for the One-Stop Shop, the sale goes ahead without a rate,
    // taxed in Germany and not counted; with one, counted.
    let oss = TaxProfile {
        vat_registered: true,
        oss_registered: true,
        uk_vat_registered: false,
        ioss_registered: false,
    };
    let joined = cmd
        .issue_invoice_here(
            NewInvoice {
                tax: oss,
                euro_rate: None,
                ..to_germany_in_dollars("o3", 12_000)
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(joined.regime, TaxRegime::Oss);
    assert_eq!(joined.vat[0].rate_bps, 1900);
    assert_eq!(joined.eu_distance_sales_cents, 8_000, "o2 alone counted");
    assert_eq!(joined.euro_rate, None);
    assert_eq!(joined.total_vat_eur_cents, None);
    let counted = cmd
        .issue_invoice_here(
            NewInvoice {
                tax: oss,
                ..to_germany_in_dollars("o4", 12_000)
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(counted.regime, TaxRegime::Oss);
    assert_eq!(counted.eu_distance_sales_cents, 8_000 + 8_067);
    assert_eq!(counted.euro_rate, Some(dollar_rate()));

    // A French sale in dollars needs no rate; given one, the invoice states
    // its VAT in euros and counts nothing.
    let domestic = cmd
        .issue_invoice_here(
            NewInvoice {
                currency: "USD".into(),
                ..invoice("o5")
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(domestic.regime, TaxRegime::Domestic);
    assert_eq!(domestic.euro_rate, None);
    let converted = cmd
        .issue_invoice_here(
            NewInvoice {
                currency: "USD".into(),
                euro_rate: Some(dollar_rate()),
                ..invoice("o6")
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(converted.regime, TaxRegime::Domestic);
    assert_eq!(converted.eu_distance_sales_cents, 0);
    assert_eq!(converted.euro_rate, Some(dollar_rate()));
    assert_eq!(
        converted.total_vat_eur_cents,
        dollar_rate().to_euro_cents(converted.total_vat_cents)
    );
    // In euros, a rate is noise.
    let euros = cmd
        .issue_invoice_here(
            NewInvoice {
                euro_rate: Some(dollar_rate()),
                ..invoice("o7")
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(euros.euro_rate, None);
}

#[tokio::test]
async fn a_retry_records_the_rate_the_sale_was_counted_at() {
    let cmd = command().await;
    let platform = Ledger(cmd.executor.clone());
    let yesterday = ExchangeRate::ecb("USD", "1.20", "2026-10-13");
    // Counted at yesterday's rate (with the decision of the time), then
    // nothing: the node went down before the number.
    platform
        .count("company-1", 2026, &invoice_id("o1"), "tenant-1", 0, |_| {
            crate::tax::Decision {
                regime: TaxRegime::DistanceOrigin,
                tax_country: "FR".into(),
                rates: vec![Some(2000)],
                distance: DistanceSales {
                    sales_cents: 500_000,
                    passed: false,
                },
                euro_rate: Some(yesterday.clone()),
                ..Default::default()
            }
        })
        .await
        .unwrap();
    // The retry comes with today's rate and gets yesterday's back.
    let invoice = cmd
        .issue_invoice(to_germany_in_dollars("o1", 720_000), &platform, NOW)
        .await
        .unwrap();
    assert_eq!(invoice.regime, TaxRegime::DistanceOrigin);
    assert_eq!(invoice.eu_distance_sales_cents, 500_000);
    assert_eq!(invoice.euro_rate, Some(yesterday.clone()));
    // 1,200 $ of VAT at 1.20: 1,000 €.
    assert_eq!(invoice.total_vat_eur_cents, Some(100_000));
}

/// The order of the fixture, delivered in London by a company registered
/// for the United Kingdom's VAT: 25.00 of mugs and a book at 19.99.
fn to_britain(order_id: &str, currency: &str) -> NewInvoice {
    let mut invoice = invoice(order_id);
    invoice.delivery.postal_code = "SW1A 1AA".into();
    invoice.delivery.city = "London".into();
    invoice.delivery.country = "GB".into();
    invoice.currency = currency.into();
    invoice.uk_vat_number = Some("GB123456782".into());
    invoice
}

#[tokio::test]
async fn a_parcel_to_great_britain_is_invoiced_with_uk_vat() {
    let cmd = command().await;
    let issued = cmd
        .issue_invoice_here(to_britain("o1", "GBP"), NOW)
        .await
        .unwrap();
    assert_eq!(issued.regime, TaxRegime::UkVat);
    assert_eq!(issued.tax_country, "GB");
    // The mugs at 20 %, the book at none: the same prices, split the
    // United Kingdom's way.
    assert_eq!(issued.lines[0].vat_rate_bps, Some(2000));
    assert_eq!(issued.lines[1].vat_rate_bps, Some(0));
    let vat = vec![
        VatSubtotal {
            rate_bps: 2000,
            base_cents: 2083,
            vat_cents: 417,
        },
        VatSubtotal {
            rate_bps: 0,
            base_cents: 1999,
            vat_cents: 0,
        },
    ];
    assert_eq!(issued.vat, vat);
    assert_eq!(issued.total_cents, 4499);
    assert_eq!(issued.total_vat_cents, 417);
    // In pounds already: the VAT HMRC is told is the document's own.
    assert_eq!(
        issued.uk_vat,
        Some(UkVat {
            vat_number: "GB123456782".into(),
            vat: vat.clone(),
            pound_rate: None,
        })
    );
    // No EU distance sale, nothing counted.
    assert_eq!(issued.eu_distance_sales_cents, 0);
    // Its index and its book say the same.
    assert_eq!(
        cmd.load_invoice_of_order("o1").await.unwrap().as_ref(),
        Some(&issued)
    );
    let book = book_documents_projection()
        .load(book_id("F2026", 0))
        .tenant(TENANT)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(book.documents.get(&issued.document_id), Some(&issued));

    // A refund gives back the United Kingdom's VAT in proportion, under
    // the same number.
    let credit = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 4499,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(credit.regime, TaxRegime::UkVat);
    assert_eq!(credit.vat, vat);
    assert_eq!(credit.uk_vat, issued.uk_vat);
    // Goods sent in place of others are taxed as the sale was: a book in
    // place of the mugs carries no VAT there.
    let exchange = cmd
        .issue_exchange(
            NewExchange {
                order_id: "o1".into(),
                key: "1".into(),
                earlier: Vec::new(),
                returned: vec![exchange_line("Mug", 1250, "standard")],
                sent: vec![exchange_line("Atlas", 1250, "books")],
                discount_cents: 0,
                issued_by: "test".into(),
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(exchange.credit_note.regime, TaxRegime::UkVat);
    assert_eq!(
        exchange
            .credit_note
            .uk_vat
            .as_ref()
            .map(UkVat::total_vat_pence),
        Some(417)
    );
    assert_eq!(exchange.invoice.lines[0].vat_rate_bps, Some(0));
    assert_eq!(
        exchange.invoice.uk_vat.as_ref().map(UkVat::total_vat_pence),
        Some(0)
    );
    assert_eq!(
        exchange
            .invoice
            .uk_vat
            .as_ref()
            .map(|uk| uk.vat_number.as_str()),
        Some("GB123456782")
    );
}

#[tokio::test]
async fn a_parcel_above_135_pounds_or_from_an_unregistered_seller_is_an_export() {
    let cmd = command().await;
    // 180.00 £ of mugs: 150.00 £ without VAT.
    let mut dear = to_britain("o1", "GBP");
    dear.lines.truncate(1);
    dear.lines[0].unit_amount_cents = 9_000;
    dear.total_cents = 18_000;
    let issued = cmd.issue_invoice_here(dear, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::Export);
    assert_eq!(issued.tax_country, "GB");
    assert!(issued.vat.is_empty());
    assert_eq!(issued.total_vat_cents, 0);
    assert_eq!(issued.uk_vat, None);

    // 160.00 £ of mugs and 10.00 £ of delivery: the goods are worth
    // 133.33 £, the delivery is not held against the limit, and is taxed
    // with them.
    let mut carried = to_britain("o2", "GBP");
    carried.lines.truncate(1);
    carried.lines[0].unit_amount_cents = 8_000;
    carried.shipping = Some(InvoiceShipping {
        name: "Tracked".into(),
        amount_cents: 1_000,
    });
    carried.total_cents = 17_000;
    let issued = cmd.issue_invoice_here(carried, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::UkVat);
    assert_eq!(
        issued.vat,
        vec![VatSubtotal {
            rate_bps: 2000,
            base_cents: 14_167,
            vat_cents: 2_833,
        }]
    );

    // Not registered there: an export whatever the parcel is worth.
    let mut unregistered = to_britain("o3", "GBP");
    unregistered.uk_vat_number = None;
    let issued = cmd.issue_invoice_here(unregistered, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::Export);
    assert_eq!(issued.uk_vat, None);
    // Northern Ireland is no parcel to Great Britain: an EU distance sale,
    // French VAT under the threshold.
    let mut belfast = to_britain("o4", "EUR");
    belfast.delivery.postal_code = "BT1 1AA".into();
    let issued = cmd.issue_invoice_here(belfast, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::DistanceOrigin);
    assert_eq!(issued.tax_country, "FR");
    assert_eq!(issued.uk_vat, None);
    assert!(issued.eu_distance_sales_cents > 0);
}

/// Priced in euros, the parcel is held against the 135 £ at the pound's
/// rate of the day, and the invoice states its VAT in pounds at that rate;
/// without the rate it is not issued.
#[tokio::test]
async fn a_parcel_to_great_britain_in_euros_states_its_vat_in_pounds() {
    let cmd = command().await;
    let err = cmd
        .issue_invoice_here(to_britain("o1", "EUR"), NOW)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, InvoicingError::PoundRateMissing { currency } if currency == "EUR"),
        "{err}"
    );
    assert!(!err.is_store_fault());
    // The rate of another currency is no pound rate.
    let mut wrong = to_britain("o1", "EUR");
    wrong.pound_rate = Some(dollar_rate());
    assert!(matches!(
        cmd.issue_invoice_here(wrong, NOW).await.unwrap_err(),
        InvoicingError::PoundRateMissing { .. }
    ));

    let pound = ExchangeRate::ecb("GBP", "0.86", "2026-10-14");
    let mut in_euros = to_britain("o1", "EUR");
    in_euros.pound_rate = Some(pound.clone());
    let issued = cmd.issue_invoice_here(in_euros, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::UkVat);
    assert_eq!(issued.total_vat_cents, 417);
    assert_eq!(issued.euro_rate, None);
    // 20.83 € and 4.17 € at 0.86, and the book's 19.99 €.
    let in_pounds = UkVat {
        vat_number: "GB123456782".into(),
        vat: vec![
            VatSubtotal {
                rate_bps: 2000,
                base_cents: 1_791,
                vat_cents: 359,
            },
            VatSubtotal {
                rate_bps: 0,
                base_cents: 1_719,
                vat_cents: 0,
            },
        ],
        pound_rate: Some(pound.clone()),
    };
    assert_eq!(issued.uk_vat.as_ref(), Some(&in_pounds));
    // A credit note converts at the invoice's rate, whatever the day.
    let credit = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 4499,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW + 30 * 86_400,
        )
        .await
        .unwrap();
    assert_eq!(credit.uk_vat.as_ref(), Some(&in_pounds));

    // In dollars, through the euro: both rates are needed.
    let mut in_dollars = to_britain("o2", "USD");
    in_dollars.pound_rate = Some(pound.clone());
    assert!(matches!(
        cmd.issue_invoice_here(in_dollars.clone(), NOW)
            .await
            .unwrap_err(),
        InvoicingError::PoundRateMissing { .. }
    ));
    in_dollars.euro_rate = Some(dollar_rate());
    let issued = cmd.issue_invoice_here(in_dollars, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::UkVat);
    assert_eq!(issued.euro_rate, Some(dollar_rate()));
    let uk_vat = issued.uk_vat.unwrap();
    assert_eq!(uk_vat.pound_rate, Some(pound));
    // 4.17 $ at 0.86 / 1.25.
    assert_eq!(uk_vat.total_vat_pence(), 287);

    // A parcel dearer than 135 £ at the day's rate is an export: 400.00 €
    // of mugs.
    let mut dear = to_britain("o3", "EUR");
    dear.lines.truncate(1);
    dear.lines[0].unit_amount_cents = 20_000;
    dear.total_cents = 40_000;
    dear.pound_rate = Some(ExchangeRate::ecb("GBP", "0.86", "2026-10-14"));
    let issued = cmd.issue_invoice_here(dear, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::Export);
    assert_eq!(issued.uk_vat, None);
}

/// [`invoice`] delivered to Berlin by a seller registered with the Import
/// One-Stop Shop, the lines named in `outside` sent from outside the EU.
fn to_berlin_with_ioss(order_id: &str, outside: [bool; 2]) -> NewInvoice {
    let mut invoice = invoice(order_id);
    invoice.delivery.postal_code = "10115".into();
    invoice.delivery.city = "Berlin".into();
    invoice.delivery.country = "DE".into();
    invoice.tax.ioss_registered = true;
    for (line, outside) in invoice.lines.iter_mut().zip(outside) {
        line.outside_eu = outside;
    }
    invoice
}

fn subtotal(rate_bps: u32, base_cents: u64, vat_cents: u64) -> VatSubtotal {
    VatSubtotal {
        rate_bps,
        base_cents,
        vat_cents,
    }
}

#[tokio::test]
async fn goods_sent_from_outside_the_eu_are_invoiced_under_the_import_one_stop_shop() {
    let cmd = command().await;
    let issued = cmd
        .issue_invoice_here(to_berlin_with_ioss("o1", [true, true]), NOW)
        .await
        .unwrap();
    // Germany's VAT from the first euro, whatever the threshold of EU
    // distance sales says: 19 % on the mugs, 7 % on the book.
    assert_eq!(issued.regime, TaxRegime::Ioss);
    assert_eq!(issued.tax_country, "DE");
    assert_eq!(issued.lines[0].vat_rate_bps, Some(1900));
    assert_eq!(issued.lines[1].vat_rate_bps, Some(700));
    let vat = vec![subtotal(1900, 2101, 399), subtotal(700, 1868, 131)];
    assert_eq!(issued.vat, vat);
    assert_eq!(issued.total_vat_cents, 530);
    assert_eq!(issued.total_excl_vat_cents, 3969);
    assert_eq!(
        issued.imported,
        Some(ImportedGoods {
            regime: TaxRegime::Ioss,
            tax_country: "DE".into(),
            lines: vec![0, 1],
            vat: vat.clone(),
            total_cents: 4499,
            consignment_eur_cents: Some(3969),
        })
    );
    // No EU distance sale: nothing is counted against the threshold.
    assert_eq!(issued.eu_distance_sales_cents, 0);
    assert!(!issued.eu_threshold_passed);
    // Its index and its book say the same.
    assert_eq!(
        cmd.load_invoice_of_order("o1").await.unwrap().as_ref(),
        Some(&issued)
    );
    let book = book_documents_projection()
        .load(book_id("F2026", 0))
        .tenant(TENANT)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(book.documents.get(&issued.document_id), Some(&issued));

    // A refund gives that VAT back in proportion, under the same scheme.
    let credit = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 4499,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(credit.regime, TaxRegime::Ioss);
    assert_eq!(credit.vat, vat);
    assert_eq!(
        credit.imported,
        Some(ImportedGoods {
            regime: TaxRegime::Ioss,
            tax_country: "DE".into(),
            lines: Vec::new(),
            vat,
            total_cents: 4499,
            consignment_eur_cents: None,
        })
    );
    assert_eq!(
        cmd.load_credit_note_of_refund("re_1")
            .await
            .unwrap()
            .as_ref(),
        Some(&credit)
    );

    // A buyer in France is under the scheme too, at France's rates; a
    // seller without a French VAT number charges it all the same.
    let mut home = invoice("o2");
    home.tax = TaxProfile {
        ioss_registered: true,
        ..TaxProfile::default()
    };
    home.lines[0].outside_eu = true;
    home.lines[1].outside_eu = true;
    let home = cmd.issue_invoice_here(home, NOW).await.unwrap();
    assert_eq!(home.regime, TaxRegime::Ioss);
    assert_eq!(home.tax_country, "FR");
    assert_eq!(home.lines[0].vat_rate_bps, Some(2000));
    assert_eq!(home.lines[1].vat_rate_bps, Some(550));
}

#[tokio::test]
async fn an_invoice_tells_its_goods_from_outside_the_eu_from_the_others() {
    let cmd = command().await;
    // The mugs leave from outside the EU, the book from a warehouse in it.
    let issued = cmd
        .issue_invoice_here(to_berlin_with_ioss("o1", [true, false]), NOW)
        .await
        .unwrap();
    // The book is an EU distance sale under the threshold, at France's
    // 5.5 %; the mugs carry Germany's 19 % under the scheme.
    assert_eq!(issued.regime, TaxRegime::DistanceOrigin);
    assert_eq!(issued.tax_country, "FR");
    assert_eq!(issued.lines[0].vat_rate_bps, Some(1900));
    assert_eq!(issued.lines[1].vat_rate_bps, Some(550));
    assert_eq!(
        issued.vat,
        vec![subtotal(1900, 2101, 399), subtotal(550, 1895, 104)]
    );
    assert_eq!(issued.total_vat_cents, 503);
    assert_eq!(issued.total_excl_vat_cents, 3996);
    assert_eq!(issued.total_cents, 4499);
    let imported = issued.imported.clone().expect("goods from outside");
    assert_eq!(
        imported,
        ImportedGoods {
            regime: TaxRegime::Ioss,
            tax_country: "DE".into(),
            lines: vec![0],
            vat: vec![subtotal(1900, 2101, 399)],
            total_cents: 2500,
            consignment_eur_cents: Some(2101),
        }
    );
    assert_eq!(issued.vat_beside_imports(), vec![subtotal(550, 1895, 104)]);
    // The book alone counts against the threshold of EU distance sales.
    assert_eq!(issued.eu_distance_sales_cents, 1895);
    // The book's event says the other goods' VAT, the document the whole.
    let book = book_documents_projection()
        .load(book_id("F2026", 0))
        .tenant(TENANT)
        .execute(&cmd.executor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(book.documents.get(&issued.document_id), Some(&issued));
    assert_eq!(
        cmd.load_invoice_of_order("o1").await.unwrap().as_ref(),
        Some(&issued)
    );

    // The whole given back: each part gets its own VAT back.
    let whole = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 4499,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(whole.regime, TaxRegime::DistanceOrigin);
    assert_eq!(whole.vat, issued.vat);
    assert_eq!(whole.total_vat_cents, 503);
    let part = whole.imported.clone().unwrap();
    assert_eq!(part.vat, imported.vat);
    assert_eq!(part.total_cents, 2500);
    // A part given back is shared between the two as the invoice was.
    let some = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_2".into(),
                amount_cents: 900,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    let part = some.imported.clone().unwrap();
    assert_eq!(part.total_cents, 500);
    assert_eq!(part.vat, vec![subtotal(1900, 420, 80)]);
    assert_eq!(some.vat_beside_imports(), vec![subtotal(550, 379, 21)]);
    assert_eq!(some.total_vat_cents, 101);
    assert_eq!(some.total_excl_vat_cents + some.total_vat_cents, 900);

    // Cups in place of the mugs are taxed as the mugs were; a pen in place
    // of the book as the book was.
    let exchange = cmd
        .issue_exchange(
            NewExchange {
                order_id: "o1".into(),
                key: "1".into(),
                earlier: Vec::new(),
                returned: vec![exchange_line("Mug", 1250, "standard")],
                sent: vec![exchange_line("Cup", 1250, "standard")],
                discount_cents: 0,
                issued_by: "test".into(),
            },
            NOW,
        )
        .await
        .unwrap();
    for document in [&exchange.credit_note, &exchange.invoice] {
        assert_eq!(document.regime, TaxRegime::DistanceOrigin);
        assert_eq!(document.lines[0].vat_rate_bps, Some(1900));
        assert_eq!(document.vat, vec![subtotal(1900, 2101, 399)]);
        assert_eq!(document.total_vat_cents, 399);
        let part = document.imported.clone().unwrap();
        assert_eq!(part.regime, TaxRegime::Ioss);
        assert_eq!(part.lines, vec![0]);
        assert_eq!(part.total_cents, 2500);
        assert!(document.vat_beside_imports().is_empty());
    }
    let exchange = cmd
        .issue_exchange(
            NewExchange {
                order_id: "o1".into(),
                key: "2".into(),
                earlier: Vec::new(),
                returned: vec![NewInvoiceLine {
                    quantity: 1,
                    ..exchange_line("Book", 1999, "books")
                }],
                sent: vec![NewInvoiceLine {
                    quantity: 1,
                    ..exchange_line("Pen", 1999, "standard")
                }],
                discount_cents: 0,
                issued_by: "test".into(),
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(exchange.invoice.imported, None);
    assert_eq!(exchange.invoice.lines[0].vat_rate_bps, Some(2000));
    assert_eq!(exchange.credit_note.lines[0].vat_rate_bps, Some(550));

    // The cups do not go either: bowls in their place are taxed as the
    // cups were, which the first invoice never named.
    let exchange = cmd
        .issue_exchange(
            NewExchange {
                order_id: "o1".into(),
                key: "3".into(),
                earlier: vec!["1".into(), "2".into()],
                returned: vec![exchange_line("Cup", 1250, "standard")],
                sent: vec![exchange_line("Bowl", 1250, "standard")],
                discount_cents: 0,
                issued_by: "test".into(),
            },
            NOW,
        )
        .await
        .unwrap();
    for document in [&exchange.credit_note, &exchange.invoice] {
        assert_eq!(document.lines[0].vat_rate_bps, Some(1900));
        assert_eq!(document.vat, vec![subtotal(1900, 2101, 399)]);
        let part = document.imported.clone().unwrap();
        assert_eq!(part.regime, TaxRegime::Ioss);
        assert_eq!(part.total_cents, 2500);
    }
    // And a glass in place of the pen as the pen was: from inside the EU.
    let exchange = cmd
        .issue_exchange(
            NewExchange {
                order_id: "o1".into(),
                key: "4".into(),
                earlier: vec!["1".into(), "2".into(), "3".into()],
                returned: vec![NewInvoiceLine {
                    quantity: 1,
                    ..exchange_line("Pen", 1999, "standard")
                }],
                sent: vec![NewInvoiceLine {
                    quantity: 1,
                    ..exchange_line("Glass", 1999, "standard")
                }],
                discount_cents: 0,
                issued_by: "test".into(),
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(exchange.invoice.imported, None);
    assert_eq!(exchange.credit_note.lines[0].vat_rate_bps, Some(2000));
}

#[tokio::test]
async fn a_parcel_from_outside_the_eu_above_150_euros_carries_no_vat() {
    let cmd = command().await;
    // A lamp of 238.00 € from outside the EU, 200.00 € without Germany's
    // VAT; a book from inside it; 5.00 € of delivery.
    let mut dear = to_berlin_with_ioss("o1", [true, false]);
    dear.lines[0] = NewInvoiceLine {
        name: "Lamp".into(),
        quantity: 1,
        unit_amount_cents: 23_800,
        tax_category: "standard".into(),
        outside_eu: true,
        ..Default::default()
    };
    dear.shipping = Some(InvoiceShipping {
        name: "Colis".into(),
        amount_cents: 500,
    });
    dear.total_cents = 23_800 + 1_999 + 500;
    let issued = cmd.issue_invoice_here(dear, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::DistanceOrigin);
    assert_eq!(issued.lines[0].vat_rate_bps, None);
    assert_eq!(issued.lines[1].vat_rate_bps, Some(550));
    let imported = issued.imported.clone().unwrap();
    assert_eq!(imported.regime, TaxRegime::Import);
    assert_eq!(imported.tax_country, "DE");
    assert_eq!(imported.lines, vec![0]);
    assert!(imported.vat.is_empty());
    assert_eq!(imported.consignment_eur_cents, Some(20_000));
    // The lamp with its share of the delivery; the book's VAT alone.
    assert_eq!(imported.total_cents, 23_800 + 461);
    assert_eq!(issued.vat, vec![subtotal(550, 1932, 106)]);
    assert_eq!(issued.total_vat_cents, 106);
    // Half given back takes half the book's VAT with it, no more: the
    // lamp's share carries none.
    let half = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 13_150,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(half.total_vat_cents, 53);
    assert_eq!(half.imported.as_ref().unwrap().regime, TaxRegime::Import);
    assert!(half.imported.as_ref().unwrap().vat.is_empty());

    // 178.50 € is 150.00 € of goods, the limit itself: delivery is left
    // out of what the parcel is worth.
    let mut at = to_berlin_with_ioss("o2", [true, true]);
    at.lines.truncate(1);
    at.lines[0].quantity = 1;
    at.lines[0].unit_amount_cents = 17_850;
    at.shipping = Some(InvoiceShipping {
        name: "Colis".into(),
        amount_cents: 1_000,
    });
    at.total_cents = 18_850;
    let at = cmd.issue_invoice_here(at, NOW).await.unwrap();
    assert_eq!(at.regime, TaxRegime::Ioss);
    assert_eq!(
        at.imported.as_ref().unwrap().consignment_eur_cents,
        Some(15_000)
    );
    assert_eq!(at.vat, vec![subtotal(1900, 15_840, 3_010)]);
}

#[tokio::test]
async fn goods_from_outside_the_eu_are_taxed_like_the_rest_without_the_scheme() {
    let cmd = command().await;
    // Not registered: the sale is the EU distance sale it was before.
    let mut unregistered = to_berlin_with_ioss("o1", [true, true]);
    unregistered.tax.ioss_registered = false;
    let issued = cmd.issue_invoice_here(unregistered, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::DistanceOrigin);
    assert_eq!(issued.imported, None);
    assert_eq!(issued.eu_distance_sales_cents, 3978);
    // A business that gave a valid number buys as before.
    let mut business = to_berlin_with_ioss("o2", [true, true]);
    business.buyer_vat_number = Some("DE123456789".into());
    let issued = cmd.issue_invoice_here(business, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::ReverseCharge);
    assert_eq!(issued.imported, None);
    // Goods that leave the EU are an export, wherever they start from.
    let mut export = to_berlin_with_ioss("o3", [true, true]);
    export.delivery.country = "US".into();
    let issued = cmd.issue_invoice_here(export, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::Export);
    assert_eq!(issued.imported, None);
    // In another currency the parcel is measured in euros: without the
    // rate the invoice waits.
    let mut dollars = to_berlin_with_ioss("o4", [true, true]);
    dollars.currency = "USD".into();
    assert!(matches!(
        cmd.issue_invoice_here(dollars.clone(), NOW)
            .await
            .unwrap_err(),
        InvoicingError::EuroRateMissing { .. }
    ));
    dollars.euro_rate = Some(dollar_rate());
    let issued = cmd.issue_invoice_here(dollars, NOW).await.unwrap();
    assert_eq!(issued.regime, TaxRegime::Ioss);
    // 39.69 $ of goods at 1.25.
    assert_eq!(
        issued.imported.as_ref().unwrap().consignment_eur_cents,
        Some(3175)
    );
    assert_eq!(issued.total_vat_eur_cents, Some(424));
}

/// A refund for named goods takes back the VAT of those goods, not a
/// share of every rate's (#1092): the sofa taxed at import goes back
/// without touching the French VAT of the mug that was delivered.
#[tokio::test]
async fn a_refund_of_named_goods_takes_back_their_vat_alone() {
    let cmd = command().await;
    let sold = |order_id: &str| {
        let mut sale = to_berlin_with_ioss(order_id, [false, true]);
        sale.lines[0] = NewInvoiceLine {
            name: "Mug".into(),
            quantity: 1,
            unit_amount_cents: 1_250,
            tax_category: "standard".into(),
            ..Default::default()
        };
        sale.lines[1] = NewInvoiceLine {
            name: "Sofa".into(),
            quantity: 1,
            unit_amount_cents: 24_000,
            tax_category: "standard".into(),
            outside_eu: true,
            ..Default::default()
        };
        sale.total_cents = 25_250;
        sale
    };
    let sofa = || NewInvoiceLine {
        name: "Sofa".into(),
        quantity: 1,
        unit_amount_cents: 24_000,
        tax_category: "standard".into(),
        ..Default::default()
    };
    let invoice = cmd.issue_invoice_here(sold("o1"), NOW).await.unwrap();
    assert_eq!(invoice.regime, TaxRegime::DistanceOrigin);
    assert_eq!(invoice.total_vat_cents, 208);
    assert_eq!(invoice.imported.as_ref().unwrap().regime, TaxRegime::Import);

    // Given as an amount, the 240.00 € are spread over the whole invoice:
    // 11.88 € of them fall on the mug, with 1.98 € of French VAT.
    cmd.issue_invoice_here(sold("o2"), NOW).await.unwrap();
    let spread_over = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o2".into(),
                refund_id: "re_amount".into(),
                amount_cents: 24_000,
                issued_by: "test".into(),
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(spread_over.total_vat_cents, 198);

    // Said to be for the sofa, they take back the sofa: no VAT.
    let credit = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 24_000,
                issued_by: "test".into(),
                goods: vec![sofa()],
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(credit.total_cents, 24_000);
    assert_eq!(credit.total_vat_cents, 0);
    assert!(credit.vat.is_empty(), "{:?}", credit.vat);
    let part = credit.imported.as_ref().unwrap();
    assert_eq!(part.regime, TaxRegime::Import);
    assert_eq!(part.total_cents, 24_000);
    assert!(part.vat.is_empty());
    assert!(credit.lines.is_empty());

    // The mug refunded afterwards, as an amount: over what the order's
    // documents still charge, which is the mug alone, with all its VAT.
    let rest = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_2".into(),
                amount_cents: 1_250,
                issued_by: "test".into(),
                refunds: vec!["re_1".into()],
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(rest.total_vat_cents, 208);
    assert_eq!(rest.imported, None);
    assert_eq!(
        credit.total_vat_cents + rest.total_vat_cents,
        invoice.total_vat_cents
    );

    // Goods said for less than the refund gives back are not all it is
    // for: it is spread as an amount.
    cmd.issue_invoice_here(sold("o3"), NOW).await.unwrap();
    let more = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o3".into(),
                refund_id: "re_3".into(),
                amount_cents: 25_250,
                issued_by: "test".into(),
                goods: vec![sofa()],
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(more.total_vat_cents, 208);
}

/// An order refunded whole after an exchange of goods gives back the VAT
/// its documents charged, no more (#1092): the refund is credited against
/// the invoice as the exchange left it.
#[tokio::test]
async fn a_full_refund_after_an_exchange_gives_back_the_vat_charged() {
    let cmd = command().await;
    let goods = |name: &str, unit_amount_cents: u64, tax_category: &str| NewInvoiceLine {
        name: name.into(),
        quantity: 1,
        unit_amount_cents,
        tax_category: tax_category.into(),
        ..Default::default()
    };
    // 100.00 € at 20 %: 16.67 € of VAT.
    let sold = |order_id: &str| NewInvoice {
        lines: vec![
            goods("Lamp", 4_000, "standard"),
            goods("Vase", 6_000, "standard"),
        ],
        total_cents: 10_000,
        ..invoice(order_id)
    };
    let exchange = |order_id: &str| NewExchange {
        order_id: order_id.into(),
        key: "5".into(),
        earlier: Vec::new(),
        returned: vec![goods("Vase", 6_000, "standard")],
        sent: vec![goods("Atlas", 6_000, "books")],
        discount_cents: 0,
        issued_by: "test".into(),
    };
    let first = cmd.issue_invoice_here(sold("o1"), NOW).await.unwrap();
    assert_eq!(first.total_vat_cents, 1_667);
    // The vase goes as a book: 10.00 € of VAT taken back, 3.13 € charged.
    let swapped = cmd.issue_exchange(exchange("o1"), NOW).await.unwrap();
    assert_eq!(swapped.credit_note.total_vat_cents, 1_000);
    assert_eq!(swapped.invoice.total_vat_cents, 313);
    let whole = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o1".into(),
                refund_id: "re_1".into(),
                amount_cents: 10_000,
                issued_by: "test".into(),
                exchanges: vec!["5".into()],
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(
        whole.vat,
        vec![subtotal(2000, 3_333, 667), subtotal(550, 5_687, 313)]
    );
    // Everything charged is given back, to the cent.
    assert_eq!(
        first.total_vat_cents + swapped.invoice.total_vat_cents,
        swapped.credit_note.total_vat_cents + whole.total_vat_cents
    );

    // A cheaper book in place of the vase: the 10.00 € that go back are
    // the book's, at its rate.
    cmd.issue_invoice_here(sold("o2"), NOW).await.unwrap();
    cmd.issue_exchange(exchange("o2"), NOW).await.unwrap();
    let difference = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o2".into(),
                refund_id: "re_2".into(),
                amount_cents: 1_000,
                issued_by: "test".into(),
                goods: vec![goods("Atlas", 6_000, "books")],
                exchanges: vec!["5".into()],
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(difference.vat, vec![subtotal(550, 948, 52)]);
    // What is left then goes back whole: 40.00 € at 20 %, 50.00 € of book.
    let rest = cmd
        .issue_credit_note(
            NewCreditNote {
                order_id: "o2".into(),
                refund_id: "re_3".into(),
                amount_cents: 9_000,
                issued_by: "test".into(),
                exchanges: vec!["5".into()],
                refunds: vec!["re_2".into()],
                ..Default::default()
            },
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(
        rest.vat,
        vec![subtotal(2000, 3_333, 667), subtotal(550, 4_739, 261)]
    );
}
