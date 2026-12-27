//! A document drawn as PDF/A, from its event alone: the same document draws
//! the same PDF for as long as it is kept, so the PDF itself is never
//! stored. Values are written the French way here; the Typst template of
//! the document's layout version places them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use typst::foundations::{Array, Dict, IntoValue, Value};
use typst_as_lib::{TypstEngine, TypstTemplateMainFile};
use typst_pdf::{PdfOptions, PdfStandard, PdfStandards};

use crate::countries::country_name_fr;
use crate::rates::{ECB_SOURCE, EURO, POUND};
use crate::tax::TaxRegime;
use crate::value_object::{
    Address, DocumentKind, InvoiceLine, TaxDocument, civil_date, excl_vat, format_amount_fr,
    format_date_fr, format_rate_fr, lines_breakdown, payment_wording, spread,
};

/// Layout version 1 (see [`TEMPLATE_VERSION`](crate::TEMPLATE_VERSION)).
const TEMPLATE_V1: &str = include_str!("../templates/invoice.typ");

/// The engine of layout version 1, with its fonts loaded once.
fn engine_v1() -> &'static TypstEngine<TypstTemplateMainFile> {
    static ENGINE: OnceLock<TypstEngine<TypstTemplateMainFile>> = OnceLock::new();
    ENGINE.get_or_init(|| {
        TypstEngine::builder()
            .main_file(TEMPLATE_V1)
            .fonts(typst_assets::fonts())
            .build()
    })
}

/// The file name a browser saves it under: `F2026-000042.pdf`.
pub fn file_name(document: &TaxDocument) -> String {
    format!("{}.pdf", document.label)
}

/// Draws a document as PDF/A-2b. Typst works synchronously and takes some
/// milliseconds: a server calls it off its async threads.
pub fn render(document: &TaxDocument) -> anyhow::Result<Vec<u8>> {
    let engine = match document.template {
        1 => engine_v1(),
        other => anyhow::bail!("no layout version {other}"),
    };
    let compiled = engine
        .compile_with_input(inputs(document))
        .output
        .map_err(|err| anyhow::anyhow!("the document does not compile: {err:?}"))?;
    let options = PdfOptions {
        standards: PdfStandards::new(&[PdfStandard::A_2b])
            .map_err(|err| anyhow::anyhow!("{err:?}"))?,
        ..PdfOptions::default()
    };
    typst_pdf::pdf(&compiled, &options).map_err(|err| anyhow::anyhow!("no PDF: {err:?}"))
}

/// How many bytes of PDFs [`render_cached`] keeps: a few hundred
/// documents.
const CACHE_BYTES: usize = 32 * 1024 * 1024;

/// The PDFs drawn last, so a document opened again is not drawn again: up
/// to a number of bytes of them, the one asked for longest ago dropped
/// first. Keyed by document id and layout version, which say the whole PDF:
/// an issued document never changes. It is only asked after the caller
/// has read the document, so it never decides who sees one.
#[derive(Debug)]
pub struct PdfCache {
    max_bytes: usize,
    /// Most recently asked for last.
    entries: Mutex<VecDeque<Cached>>,
}

#[derive(Debug)]
struct Cached {
    document_id: String,
    template: u16,
    bytes: Arc<[u8]>,
}

impl PdfCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            entries: Mutex::new(VecDeque::new()),
        }
    }

    /// The PDF of a document drawn before, now the most recently asked for.
    pub fn get(&self, document: &TaxDocument) -> Option<Arc<[u8]>> {
        let mut entries = self.entries.lock().expect("pdf cache poisoned");
        let at = entries.iter().position(|cached| {
            cached.document_id == document.document_id && cached.template == document.template
        })?;
        let cached = entries.remove(at)?;
        let bytes = cached.bytes.clone();
        entries.push_back(cached);
        Some(bytes)
    }

    /// Keeps the PDF of a document, dropping the ones asked for longest ago
    /// past the size. A PDF larger than the whole cache is not kept.
    pub fn put(&self, document: &TaxDocument, bytes: Arc<[u8]>) {
        if bytes.len() > self.max_bytes {
            return;
        }
        let mut entries = self.entries.lock().expect("pdf cache poisoned");
        entries.retain(|cached| {
            cached.document_id != document.document_id || cached.template != document.template
        });
        entries.push_back(Cached {
            document_id: document.document_id.clone(),
            template: document.template,
            bytes,
        });
        let mut total: usize = entries.iter().map(|cached| cached.bytes.len()).sum();
        while total > self.max_bytes {
            let Some(oldest) = entries.pop_front() else {
                break;
            };
            total -= oldest.bytes.len();
        }
    }
}

/// [`render`], off the async threads, through the process's [`PdfCache`]: a
/// document opened again is served from memory.
pub async fn render_cached(document: TaxDocument) -> anyhow::Result<Arc<[u8]>> {
    static CACHE: OnceLock<PdfCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| PdfCache::new(CACHE_BYTES));
    if let Some(bytes) = cache.get(&document) {
        return Ok(bytes);
    }
    let (document, bytes) = tokio::task::spawn_blocking(move || {
        let bytes = render(&document);
        (document, bytes)
    })
    .await?;
    let bytes: Arc<[u8]> = Arc::from(bytes?);
    cache.put(&document, bytes.clone());
    Ok(bytes)
}

/// What a document in another currency says of its VAT in euros, as French
/// law asks (CGI art. 289; directive 2006/112/CE art. 230): the amount, the
/// rate it was converted at and the day of that rate. Empty for a document
/// in euros, one without VAT, or one issued without a rate.
fn vat_in_euros(document: &TaxDocument) -> String {
    // The United Kingdom's VAT is told in pounds ([`vat_in_pounds`]).
    if document.regime == TaxRegime::UkVat {
        return String::new();
    }
    let (Some(rate), Some(eur_cents)) = (&document.euro_rate, document.total_vat_eur_cents) else {
        return String::new();
    };
    if document.currency.eq_ignore_ascii_case(EURO) || document.total_vat_cents == 0 {
        return String::new();
    }
    let source = if rate.source == ECB_SOURCE {
        "taux de référence de la Banque centrale européenne"
    } else {
        "taux de change"
    };
    format!(
        "TVA en euros : {} (1\u{a0}€ = {}\u{a0}{}, {} du {}).",
        format_amount_fr(eur_cents, EURO),
        rate.per_euro.replace('.', ","),
        rate.currency,
        source,
        iso_date_fr(&rate.date)
    )
}

/// What a document under the United Kingdom's VAT in another currency than
/// the pound says of that VAT in pounds; empty for every other document.
fn vat_in_pounds(document: &TaxDocument) -> String {
    let Some(uk_vat) = &document.uk_vat else {
        return String::new();
    };
    let Some(rate) = &uk_vat.pound_rate else {
        return String::new();
    };
    if uk_vat.total_vat_pence() == 0 {
        return String::new();
    }
    let source = if rate.source == ECB_SOURCE {
        "taux de référence de la Banque centrale européenne"
    } else {
        "taux de change"
    };
    // Through the euro for a document that is in neither currency.
    let through = match &document.euro_rate {
        Some(euro) if !document.currency.eq_ignore_ascii_case(EURO) => format!(
            "1\u{a0}€ = {}\u{a0}{} = {}\u{a0}{}",
            euro.per_euro.replace('.', ","),
            euro.currency,
            rate.per_euro.replace('.', ","),
            rate.currency
        ),
        _ => format!(
            "1\u{a0}€ = {}\u{a0}{}",
            rate.per_euro.replace('.', ","),
            rate.currency
        ),
    };
    format!(
        "TVA du Royaume-Uni en livres sterling : {} ({through}, {source} du {}).",
        format_amount_fr(uk_vat.total_vat_pence(), POUND),
        iso_date_fr(&rate.date)
    )
}

/// What a document says of its goods sent from outside the EU to a
/// consumer in it: under the Import One-Stop Shop, the VAT of the country
/// they go to; in a parcel the scheme does not take, none, and who is asked
/// for it. A document that holds other goods too names the ones it speaks
/// of. Empty for a document with none such. The seller's number with the
/// scheme is not printed: it is for customs alone.
fn imports_mention(document: &TaxDocument) -> String {
    let Some(imported) = &document.imported else {
        return String::new();
    };
    let said = match imported.regime {
        TaxRegime::Ioss => format!(
            "TVA due en {} au taux de ce pays, déclarée au guichet unique à l'importation (IOSS) : biens expédiés depuis un pays tiers dans un envoi d'une valeur intrinsèque de 150\u{a0}€ au plus.",
            country_name_fr(&imported.tax_country)
        ),
        TaxRegime::Import => "Vente hors TVA : biens expédiés depuis un pays tiers dans un envoi d'une valeur intrinsèque supérieure à 150\u{a0}€. La TVA à l'importation et les droits de douane sont demandés au destinataire à la livraison.".to_owned(),
        _ => return String::new(),
    };
    if document.regime == imported.regime {
        return said;
    }
    let named: Vec<String> = imported
        .lines
        .iter()
        .filter_map(|at| document.lines.get(*at as usize))
        .map(|line| format!("«\u{a0}{}\u{a0}»", line.name))
        .collect();
    if named.is_empty() {
        format!("Pour les biens expédiés depuis un pays tiers : {said}")
    } else {
        format!("Pour {} : {said}", named.join(", "))
    }
}

/// `2026-10-14` as `14/10/2026`.
fn iso_date_fr(date: &str) -> String {
    match date.split('-').collect::<Vec<_>>()[..] {
        [year, month, day] => format!("{day}/{month}/{year}"),
        _ => date.to_owned(),
    }
}

fn text(value: impl Into<String>) -> Value {
    value.into().into_value()
}

fn lines(values: impl IntoIterator<Item = String>) -> Value {
    Value::Array(values.into_iter().map(text).collect::<Array>())
}

/// The lines of an address: name, street, postal code and city, country.
fn address_lines(address: &Address) -> Vec<String> {
    let mut out = vec![address.name.clone(), address.line1.clone()];
    out.extend(address.line2.clone());
    out.push(format!("{} {}", address.postal_code, address.city));
    if address.country != "FR" {
        out.push(country_name_fr(&address.country).to_owned());
    }
    out
}

/// `SAS au capital de 10 000,00 €`, or the form alone.
fn form_and_capital(document: &TaxDocument) -> String {
    let seller = &document.seller;
    match seller.share_capital_cents {
        Some(capital) => format!(
            "{} au capital de {}",
            seller.legal_form,
            format_amount_fr(capital, "EUR")
        ),
        None => seller.legal_form.clone(),
    }
}

fn inputs(document: &TaxDocument) -> Dict {
    let money = |cents: u64| format_amount_fr(cents, &document.currency);
    let seller = &document.seller;
    let credit = document.kind == DocumentKind::CreditNote;
    let mut d = Dict::new();
    let mut put = |key: &str, value: Value| {
        d.insert(key.into(), value);
    };
    let kind_title = if credit { "AVOIR" } else { "FACTURE" };
    put(
        "title",
        text(format!(
            "{} {}",
            if credit { "Avoir" } else { "Facture" },
            document.label
        )),
    );
    put("kind_title", text(kind_title));
    put("label", text(&document.label));
    put("issued_on", text(format_date_fr(document.issued_at)));
    // The PDF's own date (PDF/A asks for one): the day of issue, never the
    // day it is drawn, so the file stays the same.
    let (year, month, day) = civil_date(document.issued_at);
    put("issued_year", Value::Int(year));
    put("issued_month", Value::Int(i64::from(month)));
    put("issued_day", Value::Int(i64::from(day)));
    put(
        "sale_on",
        text(document.paid_at.map(format_date_fr).unwrap_or_default()),
    );
    put(
        "corrects",
        text(document.invoice_label.clone().unwrap_or_default()),
    );
    put("order_reference", text(&document.order_reference));
    put("seller_name", text(&seller.address.name));
    put(
        "seller_address",
        lines(address_lines(&seller.address).into_iter().skip(1)),
    );
    put("seller_email", text(&seller.contact_email));
    put("seller_siret", text(&seller.siret));
    put(
        "seller_rcs",
        text(
            seller
                .rcs_city
                .as_ref()
                .map(|city| format!("RCS {city} {}", seller.siren()))
                .unwrap_or_default(),
        ),
    );
    put(
        "seller_vat",
        text(seller.vat_number.clone().unwrap_or_default()),
    );
    put("seller_form_capital", text(form_and_capital(document)));
    put("buyer_address", lines(address_lines(&document.buyer)));
    put("buyer_email", text(&document.buyer_email));
    put(
        "delivery_address",
        lines(
            document
                .delivery
                .as_ref()
                .map(address_lines)
                .unwrap_or_default(),
        ),
    );
    put("category", text("livraison de biens"));

    // A credit note for a refund is one row, the money given back; one
    // that takes back goods replaced by others lists them as an invoice
    // lists what it sells.
    let refund = credit && document.lines.is_empty();
    let rows: Vec<Value> = if refund {
        vec![
            Dict::from_iter([
                (
                    "name".into(),
                    text(format!(
                        "Remboursement sur la facture {}",
                        document.invoice_label.as_deref().unwrap_or_default()
                    )),
                ),
                (
                    "detail".into(),
                    text(format!("Commande {}", document.order_reference)),
                ),
                ("quantity".into(), text("1")),
                (
                    "unit_excl".into(),
                    text(money(document.total_excl_vat_cents)),
                ),
                (
                    "rate".into(),
                    text(if document.vat.is_empty() {
                        "—".to_owned()
                    } else {
                        "selon taux".to_owned()
                    }),
                ),
                ("total".into(), text(money(document.total_cents))),
            ])
            .into_value(),
        ]
    } else {
        document
            .lines
            .iter()
            .map(|line| {
                let detail = [
                    line.variant_label.clone(),
                    line.sku.as_ref().map(|sku| format!("Réf. {sku}")),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                Dict::from_iter([
                    ("name".into(), text(&line.name)),
                    ("detail".into(), text(detail)),
                    ("quantity".into(), text(line.quantity.to_string())),
                    ("unit_excl".into(), text(money(line.unit_excl_vat_cents()))),
                    (
                        "rate".into(),
                        text(line.vat_rate_bps.map_or("—".to_owned(), format_rate_fr)),
                    ),
                    ("total".into(), text(money(line.total_cents()))),
                ])
                .into_value()
            })
            .collect()
    };
    let mut rows = rows;
    // Shipping reads as one more row, taxed at the rates of the goods it
    // carries: its share on each line, before that line's VAT.
    let shipping_excl = document.shipping.as_ref().map(|shipping| {
        let gross: Vec<u64> = document
            .lines
            .iter()
            .map(InvoiceLine::total_cents)
            .collect();
        let off = spread(
            &gross,
            document.discount.as_ref().map_or(0, |d| d.amount_cents),
        );
        let goods: Vec<u64> = gross
            .iter()
            .zip(off)
            .map(|(line, off)| line - off)
            .collect();
        document
            .lines
            .iter()
            .zip(crate::command::shipping_shares(
                &goods,
                shipping.amount_cents,
            ))
            .map(|(line, share)| {
                line.vat_rate_bps
                    .map_or(share, |rate| excl_vat(share, rate))
            })
            .sum::<u64>()
    });
    // A discount code reads as one more row, negative, under the lines it
    // came off: what it took before VAT is the lines' base (and shipping's)
    // less what was paid's.
    if let Some(discount) = &document.discount {
        let gross_excl: u64 = lines_breakdown(&document.lines)
            .iter()
            .map(|subtotal| subtotal.base_cents)
            .sum::<u64>()
            + document
                .lines
                .iter()
                .filter(|line| line.vat_rate_bps.is_none())
                .map(InvoiceLine::total_cents)
                .sum::<u64>();
        let off_excl =
            (gross_excl + shipping_excl.unwrap_or(0)).saturating_sub(document.total_excl_vat_cents);
        rows.push(
            Dict::from_iter([
                ("name".into(), text(format!("Remise {}", discount.code))),
                ("detail".into(), text("Code de réduction")),
                ("quantity".into(), text("1")),
                ("unit_excl".into(), text(format!("−{}", money(off_excl)))),
                (
                    "rate".into(),
                    text(if document.vat.is_empty() {
                        "—"
                    } else {
                        "selon taux"
                    }),
                ),
                (
                    "total".into(),
                    text(format!("−{}", money(discount.amount_cents))),
                ),
            ])
            .into_value(),
        );
    }
    if let (Some(shipping), Some(excl)) = (&document.shipping, shipping_excl) {
        rows.push(
            Dict::from_iter([
                (
                    "name".into(),
                    text(format!("Livraison — {}", shipping.name)),
                ),
                ("detail".into(), text("Frais de port")),
                ("quantity".into(), text("1")),
                ("unit_excl".into(), text(money(excl))),
                (
                    "rate".into(),
                    text(if document.vat.is_empty() {
                        "—"
                    } else {
                        "selon taux"
                    }),
                ),
                ("total".into(), text(money(shipping.amount_cents))),
            ])
            .into_value(),
        );
    }
    put("lines", Value::Array(rows.into_iter().collect()));
    let vat: Vec<Value> = document
        .vat
        .iter()
        .map(|subtotal| {
            Dict::from_iter([
                ("rate".into(), text(format_rate_fr(subtotal.rate_bps))),
                ("base".into(), text(money(subtotal.base_cents))),
                ("vat".into(), text(money(subtotal.vat_cents))),
                ("total".into(), text(money(subtotal.total_cents()))),
            ])
            .into_value()
        })
        .collect();
    put("vat", Value::Array(vat.into_iter().collect()));
    put("total_excl", text(money(document.total_excl_vat_cents)));
    put("total_vat", text(money(document.total_vat_cents)));
    put("total", text(money(document.total_cents)));
    put(
        "total_title",
        text(if refund {
            "Total remboursé TTC"
        } else if credit {
            "Total de l'avoir TTC"
        } else {
            "Total TTC"
        }),
    );
    let mention = match document.regime {
        TaxRegime::Oss => format!(
            "TVA due en {} au taux de ce pays (guichet unique OSS).",
            country_name_fr(&document.tax_country)
        ),
        // The United Kingdom's VAT, under the seller's number there; for
        // France the goods are exported all the same.
        TaxRegime::UkVat => format!(
            "TVA du Royaume-Uni{} : envoi d'une valeur de 135\u{a0}£ au plus. {}.",
            document
                .uk_vat
                .as_ref()
                .map(|uk_vat| format!(", n° de TVA du vendeur {}", uk_vat.vat_number))
                .unwrap_or_default(),
            TaxRegime::Export.mention().unwrap_or_default()
        ),
        TaxRegime::Ioss | TaxRegime::Import => String::new(),
        regime => regime.mention().unwrap_or_default().to_owned(),
    };
    // What it says of its goods sent from outside the EU, after what it
    // says of the others when it holds both.
    let mention = [mention, imports_mention(document)]
        .into_iter()
        .filter(|said| !said.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    put("vat_mention", text(mention));
    put("vat_in_euros", text(vat_in_euros(document)));
    put("vat_in_pounds", text(vat_in_pounds(document)));
    put(
        "buyer_vat",
        text(document.buyer_vat_number.clone().unwrap_or_default()),
    );
    put(
        "buyer_vat_unchecked",
        text(document.unchecked_vat_number.clone().unwrap_or_default()),
    );
    let settlement = if refund {
        format!(
            "Montant remboursé le {} sur le moyen de paiement d'origine.",
            format_date_fr(document.issued_at)
        )
    } else if credit {
        // Goods replaced by others: nothing goes back, the invoice issued
        // with it is for what was sent instead.
        "Articles non expédiés, remplacés par ceux de la facture émise le même jour : avoir sans remboursement."
            .to_owned()
    } else {
        let method = payment_wording(document.payment_method.as_deref());
        let paid = format!(
            "Facture acquittée : payée {method} le {}.",
            format_date_fr(document.paid_at.unwrap_or(document.issued_at))
        );
        if document.is_exchange() {
            // Goods sent in place of others the first invoice named.
            format!(
                "Articles envoyés en remplacement de ceux repris par l'avoir émis le même jour. {paid}"
            )
        } else {
            paid
        }
    };
    put("settlement", text(settlement));
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rates::ExchangeRate;
    use crate::value_object::{
        InvoiceLine, PAYMENT_METHOD_CARD, PAYMENT_METHOD_ONLINE, PAYMENT_METHOD_OUTSIDE, Seller,
        VatSubtotal, lines_breakdown,
    };

    #[test]
    fn the_cache_keeps_the_last_asked_within_its_size() {
        let cache = PdfCache::new(10);
        let mut first = invoice(None);
        first.document_id = "first".into();
        let mut second = invoice(None);
        second.document_id = "second".into();
        let mut third = invoice(None);
        third.document_id = "third".into();
        cache.put(&first, Arc::from(vec![1u8; 4]));
        cache.put(&second, Arc::from(vec![2u8; 4]));
        // Asking for the first makes the second the oldest.
        assert_eq!(cache.get(&first).as_deref(), Some(&[1u8; 4][..]));
        cache.put(&third, Arc::from(vec![3u8; 4]));
        assert!(cache.get(&second).is_none(), "dropped past the size");
        assert!(cache.get(&first).is_some());
        assert!(cache.get(&third).is_some());
        // Another layout version is another PDF.
        let mut redrawn = first.clone();
        redrawn.template += 1;
        assert!(cache.get(&redrawn).is_none());
        // Larger than the whole cache: not kept.
        cache.put(&second, Arc::from(vec![2u8; 11]));
        assert!(cache.get(&second).is_none());
    }

    fn invoice(vat_number: Option<&str>) -> TaxDocument {
        let rate = vat_number.map(|_| 2000);
        let lines = vec![
            InvoiceLine {
                name: "Mug bleu".into(),
                variant_label: Some("Grand".into()),
                sku: Some("MUG-L".into()),
                quantity: 2,
                unit_amount_cents: 1250,
                vat_rate_bps: rate,
            },
            InvoiceLine {
                name: "Livre".into(),
                quantity: 1,
                unit_amount_cents: 1999,
                vat_rate_bps: vat_number.map(|_| 550),
                ..Default::default()
            },
        ];
        let vat = lines_breakdown(&lines);
        let total_vat_cents: u64 = vat.iter().map(|v| v.vat_cents).sum();
        TaxDocument {
            document_id: "doc".into(),
            kind: DocumentKind::Invoice,
            series: "F2026".into(),
            number: 42,
            label: "F2026-000042".into(),
            issued_at: 1_792_011_600,
            order_id: "order".into(),
            order_reference: "K7Q4-MZP2".into(),
            paid_at: Some(1_792_011_590),
            payment_method: Some(PAYMENT_METHOD_CARD.into()),
            seller: Seller {
                address: Address {
                    name: "Acme Boutique SAS".into(),
                    line1: "1 rue de la Paix".into(),
                    postal_code: "75002".into(),
                    city: "Paris".into(),
                    country: "FR".into(),
                    ..Default::default()
                },
                legal_form: "SAS".into(),
                share_capital_cents: Some(1_000_000),
                siret: "12002701600092".into(),
                rcs_city: Some("Paris".into()),
                contact_email: "hello@acme.example".into(),
                vat_number: vat_number.map(str::to_owned),
            },
            buyer: Address {
                name: "Ada Lovelace".into(),
                line1: "12 Baker Street".into(),
                postal_code: "NW1".into(),
                city: "London".into(),
                country: "GB".into(),
                ..Default::default()
            },
            buyer_email: "ada@example.org".into(),
            delivery: Some(Address {
                name: "Ada Lovelace".into(),
                line1: "12 Baker Street".into(),
                postal_code: "NW1".into(),
                city: "London".into(),
                country: "GB".into(),
                ..Default::default()
            }),
            currency: "EUR".into(),
            total_excl_vat_cents: 4499 - total_vat_cents,
            total_vat_cents,
            total_cents: 4499,
            lines,
            vat,
            template: 1,
            regime: if vat_number.is_some() {
                TaxRegime::Domestic
            } else {
                TaxRegime::Franchise
            },
            tax_country: "FR".into(),
            ..Default::default()
        }
    }

    fn get(d: &Dict, key: &str) -> String {
        match d.get(key).unwrap() {
            Value::Str(s) => s.to_string(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn an_address_names_its_country() {
        let mut document = invoice(None);
        document.buyer.country = "MQ".into();
        let d = inputs(&document);
        let lines = |key: &str| format!("{:?}", d.get(key).unwrap());
        assert!(lines("buyer_address").contains("Martinique"));
        assert!(!lines("buyer_address").contains("MQ"));
        assert!(lines("delivery_address").contains("Royaume-Uni"));
        // The seller's own country goes without saying.
        assert!(!lines("seller_address").contains("France"));
    }

    #[test]
    fn an_invoice_says_what_the_law_asks() {
        let d = inputs(&invoice(Some("FR85120027016")));
        assert_eq!(get(&d, "kind_title"), "FACTURE");
        assert_eq!(get(&d, "label"), "F2026-000042");
        assert_eq!(get(&d, "issued_on"), "14/10/2026");
        assert_eq!(get(&d, "sale_on"), "14/10/2026");
        assert_eq!(get(&d, "seller_siret"), "12002701600092");
        assert_eq!(get(&d, "seller_rcs"), "RCS Paris 120027016");
        assert_eq!(get(&d, "seller_vat"), "FR85120027016");
        assert_eq!(
            get(&d, "seller_form_capital"),
            "SAS au capital de 10\u{a0}000,00\u{a0}€"
        );
        assert_eq!(get(&d, "category"), "livraison de biens");
        assert_eq!(get(&d, "vat_mention"), "");
        assert_eq!(get(&d, "total"), "44,99\u{a0}€");
        assert!(
            get(&d, "settlement")
                .starts_with("Facture acquittée : payée par carte bancaire le 14/10/2026")
        );
        assert!(get(&d, "vat").contains("5,5"));

        // Money the merchant collected outside the platform.
        let outside = TaxDocument {
            payment_method: Some(PAYMENT_METHOD_OUTSIDE.into()),
            ..invoice(Some("FR85120027016"))
        };
        let settlement = get(&inputs(&outside), "settlement");
        assert!(
            settlement.contains("payée par règlement direct auprès du vendeur le 14/10/2026"),
            "{settlement}"
        );
    }

    #[test]
    fn an_invoice_names_what_the_order_was_paid_with() {
        let paid = |method: Option<&str>| {
            let document = TaxDocument {
                payment_method: method.map(str::to_owned),
                ..invoice(Some("FR85120027016"))
            };
            get(&inputs(&document), "settlement")
        };
        for (method, wording) in [
            ("ideal", "payée par iDEAL le 14/10/2026"),
            ("bancontact", "payée par Bancontact le 14/10/2026"),
            ("paypal", "payée par PayPal le 14/10/2026"),
            ("klarna", "payée par Klarna le 14/10/2026"),
            ("twint", "payée par TWINT le 14/10/2026"),
            ("card", "payée par carte bancaire le 14/10/2026"),
            // The provider did not say, or names one this does not know:
            // no card is claimed, and no provider's word is printed raw.
            (PAYMENT_METHOD_ONLINE, "payée en ligne le 14/10/2026"),
            ("some_new_method", "payée en ligne le 14/10/2026"),
        ] {
            let settlement = paid(Some(method));
            assert_eq!(
                settlement,
                format!("Facture acquittée : {wording}."),
                "{method}"
            );
        }
        // Issued when every order was read as paid by card: as it was drawn.
        assert!(paid(None).contains("payée par carte bancaire le"));
    }

    #[test]
    fn an_exempt_seller_says_so() {
        let d = inputs(&invoice(None));
        assert_eq!(
            get(&d, "vat_mention"),
            "TVA non applicable, art. 293 B du CGI"
        );
        assert_eq!(get(&d, "seller_vat"), "");
        assert_eq!(get(&d, "total_vat"), "0,00\u{a0}€");
    }

    #[test]
    fn each_regime_says_why_its_vat_is_what_it_is() {
        let oss = TaxDocument {
            regime: TaxRegime::Oss,
            tax_country: "DE".into(),
            ..invoice(Some("FR85120027016"))
        };
        assert_eq!(
            get(&inputs(&oss), "vat_mention"),
            "TVA due en Allemagne au taux de ce pays (guichet unique OSS)."
        );
        let business = TaxDocument {
            regime: TaxRegime::ReverseCharge,
            tax_country: "DE".into(),
            buyer_vat_number: Some("DE123456789".into()),
            ..invoice(Some("FR85120027016"))
        };
        let d = inputs(&business);
        assert!(get(&d, "vat_mention").starts_with("Autoliquidation"));
        assert_eq!(get(&d, "buyer_vat"), "DE123456789");
        assert_eq!(get(&d, "buyer_vat_unchecked"), "");
        // VIES could not be asked: taxed as to a consumer, the number given
        // shown as not checked.
        let unchecked = TaxDocument {
            regime: TaxRegime::DistanceOrigin,
            tax_country: "FR".into(),
            unchecked_vat_number: Some("DE123456789".into()),
            ..invoice(Some("FR85120027016"))
        };
        let d = inputs(&unchecked);
        assert_eq!(get(&d, "buyer_vat"), "");
        assert_eq!(get(&d, "buyer_vat_unchecked"), "DE123456789");
        assert!(render(&unchecked).unwrap().starts_with(b"%PDF-"));
        let export = TaxDocument {
            regime: TaxRegime::Export,
            ..invoice(Some("FR85120027016"))
        };
        assert!(get(&inputs(&export), "vat_mention").contains("art. 262 I du CGI"));
        assert!(render(&business).unwrap().starts_with(b"%PDF-"));
    }

    /// An invoice in dollars says its VAT in euros too, at the day's rate;
    /// one in euros, or without VAT, says nothing of the kind.
    #[test]
    fn a_document_in_another_currency_says_its_vat_in_euros() {
        let rate = ExchangeRate::ecb("USD", "1.0850", "2026-10-14");
        let usd = TaxDocument {
            currency: "USD".into(),
            euro_rate: Some(rate.clone()),
            total_vat_eur_cents: Some(480),
            ..invoice(Some("FR85120027016"))
        };
        let d = inputs(&usd);
        assert_eq!(get(&d, "total_vat"), "5,21\u{a0}$");
        assert_eq!(
            get(&d, "vat_in_euros"),
            "TVA en euros : 4,80\u{a0}€ (1\u{a0}€ = 1,0850\u{a0}USD, taux de référence de la \
             Banque centrale européenne du 14/10/2026)."
        );
        let euros = inputs(&invoice(Some("FR85120027016")));
        assert_eq!(get(&euros, "vat_in_euros"), "");
        let unconverted = TaxDocument {
            currency: "USD".into(),
            ..invoice(Some("FR85120027016"))
        };
        assert_eq!(get(&inputs(&unconverted), "vat_in_euros"), "");
        let exempt = TaxDocument {
            currency: "USD".into(),
            euro_rate: Some(rate),
            total_vat_eur_cents: Some(0),
            ..invoice(None)
        };
        assert_eq!(get(&inputs(&exempt), "vat_in_euros"), "");
        assert!(render(&usd).is_ok());
    }

    /// An invoice of goods sent from outside the EU says how they are
    /// taxed, and names them when it holds other goods too.
    #[test]
    fn a_document_says_how_its_goods_from_outside_the_eu_are_taxed() {
        use crate::value_object::ImportedGoods;
        let base = invoice(Some("FR85120027016"));
        let named = base.lines[0].name.clone();
        let whole = TaxDocument {
            regime: TaxRegime::Ioss,
            tax_country: "DE".into(),
            imported: Some(ImportedGoods {
                regime: TaxRegime::Ioss,
                tax_country: "DE".into(),
                lines: vec![0],
                ..ImportedGoods::default()
            }),
            ..base.clone()
        };
        assert_eq!(
            get(&inputs(&whole), "vat_mention"),
            "TVA due en Allemagne au taux de ce pays, déclarée au guichet unique à \
             l'importation (IOSS) : biens expédiés depuis un pays tiers dans un envoi d'une \
             valeur intrinsèque de 150\u{a0}€ au plus."
        );
        assert!(render(&whole).unwrap().starts_with(b"%PDF-"));
        // Beside goods under the One-Stop Shop, a parcel taxed at import.
        let both = TaxDocument {
            regime: TaxRegime::Oss,
            tax_country: "DE".into(),
            imported: Some(ImportedGoods {
                regime: TaxRegime::Import,
                tax_country: "DE".into(),
                lines: vec![0],
                ..ImportedGoods::default()
            }),
            ..base.clone()
        };
        assert_eq!(
            get(&inputs(&both), "vat_mention"),
            format!(
                "TVA due en Allemagne au taux de ce pays (guichet unique OSS). Pour \
                 «\u{a0}{named}\u{a0}» : Vente hors TVA : biens expédiés depuis un pays tiers \
                 dans un envoi d'une valeur intrinsèque supérieure à 150\u{a0}€. La TVA à \
                 l'importation et les droits de douane sont demandés au destinataire à la \
                 livraison."
            )
        );
        // A credit note names no goods.
        let credit = TaxDocument {
            imported: Some(ImportedGoods {
                regime: TaxRegime::Ioss,
                tax_country: "DE".into(),
                ..ImportedGoods::default()
            }),
            ..base
        };
        assert!(
            get(&inputs(&credit), "vat_mention")
                .starts_with("Pour les biens expédiés depuis un pays tiers : TVA due en Allemagne")
        );
    }

    /// An invoice under the United Kingdom's VAT names the seller's number
    /// there and says why; in euros, it says that VAT in pounds, not in
    /// euros.
    #[test]
    fn a_document_under_uk_vat_names_the_number_and_says_it_in_pounds() {
        use crate::value_object::UkVat;
        let pounds = TaxDocument {
            currency: "GBP".into(),
            regime: TaxRegime::UkVat,
            tax_country: "GB".into(),
            // What every document in another currency than the euro holds.
            euro_rate: Some(ExchangeRate::ecb("GBP", "0.86", "2026-12-26")),
            total_vat_eur_cents: Some(606),
            uk_vat: Some(UkVat {
                vat_number: "GB123456782".into(),
                vat: vec![VatSubtotal {
                    rate_bps: 2000,
                    base_cents: 2604,
                    vat_cents: 521,
                }],
                pound_rate: None,
            }),
            ..invoice(Some("FR85120027016"))
        };
        let d = inputs(&pounds);
        assert_eq!(
            get(&d, "vat_mention"),
            "TVA du Royaume-Uni, n° de TVA du vendeur GB123456782 : envoi d'une valeur de \
             135\u{a0}£ au plus. Exonération de TVA, art. 262 I du CGI (exportation)."
        );
        assert_eq!(get(&d, "vat_in_euros"), "");
        assert_eq!(get(&d, "vat_in_pounds"), "");
        assert!(render(&pounds).is_ok());

        let pound = ExchangeRate::ecb("GBP", "0.86", "2026-12-26");
        let euros = TaxDocument {
            currency: "EUR".into(),
            euro_rate: None,
            total_vat_eur_cents: None,
            uk_vat: Some(UkVat {
                vat_number: "GB123456782".into(),
                vat: vec![VatSubtotal {
                    rate_bps: 2000,
                    base_cents: 2239,
                    vat_cents: 448,
                }],
                pound_rate: Some(pound.clone()),
            }),
            ..pounds.clone()
        };
        assert_eq!(
            get(&inputs(&euros), "vat_in_pounds"),
            "TVA du Royaume-Uni en livres sterling : 4,48\u{a0}£ (1\u{a0}€ = 0,86\u{a0}GBP, taux \
             de référence de la Banque centrale européenne du 26/12/2026)."
        );
        assert!(render(&euros).is_ok());
        // In dollars, through the euro.
        let dollars = TaxDocument {
            currency: "USD".into(),
            euro_rate: Some(ExchangeRate::ecb("USD", "1.25", "2026-12-26")),
            total_vat_eur_cents: Some(417),
            ..euros.clone()
        };
        let d = inputs(&dollars);
        assert_eq!(get(&d, "vat_in_euros"), "");
        assert_eq!(
            get(&d, "vat_in_pounds"),
            "TVA du Royaume-Uni en livres sterling : 4,48\u{a0}£ (1\u{a0}€ = 1,25\u{a0}USD = \
             0,86\u{a0}GBP, taux de référence de la Banque centrale européenne du 26/12/2026)."
        );
        // No other document says anything in pounds.
        assert_eq!(
            get(&inputs(&invoice(Some("FR85120027016"))), "vat_in_pounds"),
            ""
        );
    }

    #[test]
    fn shipping_reads_as_a_row_after_the_discount() {
        let full = invoice(Some("FR85120027016"));
        // 10 % off and 6.90 shipping: 2250 + 383 at 20 %, 1799 + 307 at 5.5 %.
        let document = TaxDocument {
            discount: Some(crate::value_object::InvoiceDiscount {
                code: "TEN".into(),
                amount_cents: 450,
            }),
            shipping: Some(crate::value_object::InvoiceShipping {
                name: "VIP".into(),
                amount_cents: 690,
            }),
            vat: vec![
                VatSubtotal {
                    rate_bps: 2000,
                    base_cents: 2194,
                    vat_cents: 439,
                },
                VatSubtotal {
                    rate_bps: 550,
                    base_cents: 1996,
                    vat_cents: 110,
                },
            ],
            total_excl_vat_cents: 4190,
            total_vat_cents: 549,
            total_cents: 4739,
            ..full
        };
        let d = inputs(&document);
        let Value::Array(rows) = d.get("lines").unwrap() else {
            panic!("lines are rows");
        };
        assert_eq!(rows.len(), 4);
        let row = |index: usize| match &rows.as_slice()[index] {
            Value::Dict(row) => row.clone(),
            _ => panic!("a row is a dict"),
        };
        assert_eq!(get(&row(2), "name"), "Remise TEN");
        assert_eq!(get(&row(3), "name"), "Livraison — VIP");
        assert_eq!(get(&row(3), "total"), "6,90\u{a0}€");
        // Each line's share before its VAT: 3.19 + 2.91.
        assert_eq!(get(&row(3), "unit_excl"), "6,10\u{a0}€");
        // 39.78 + 6.10 before VAT, 41.90 paid.
        assert_eq!(get(&row(2), "unit_excl"), "−3,98\u{a0}€");
        assert!(render(&document).unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn a_discount_reads_as_a_negative_row_under_the_lines() {
        let full = invoice(Some("FR85120027016"));
        let document = TaxDocument {
            discount: Some(crate::value_object::InvoiceDiscount {
                code: "TEN".into(),
                amount_cents: 450,
            }),
            vat: vec![
                VatSubtotal {
                    rate_bps: 2000,
                    base_cents: 1875,
                    vat_cents: 375,
                },
                VatSubtotal {
                    rate_bps: 550,
                    base_cents: 1705,
                    vat_cents: 94,
                },
            ],
            total_excl_vat_cents: 3580,
            total_vat_cents: 469,
            total_cents: 4049,
            ..full
        };
        let d = inputs(&document);
        let Value::Array(rows) = d.get("lines").unwrap() else {
            panic!("lines are rows");
        };
        assert_eq!(rows.len(), 3);
        let Value::Dict(row) = rows.as_slice().last().unwrap() else {
            panic!("a row is a dict");
        };
        assert_eq!(get(row, "name"), "Remise TEN");
        // 20.83 + 18.95 before VAT at full price, 35.80 paid.
        assert_eq!(get(row, "unit_excl"), "−3,98\u{a0}€");
        assert_eq!(get(row, "total"), "−4,50\u{a0}€");
        assert_eq!(get(&d, "total"), "40,49\u{a0}€");
        assert!(render(&document).unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn goods_replaced_read_as_a_credit_note_of_them_and_an_invoice_of_the_others() {
        let first = invoice(Some("FR85120027016"));
        let line = first.lines[0].clone();
        let vat = lines_breakdown(std::slice::from_ref(&line));
        let total = line.total_cents();
        let total_vat_cents: u64 = vat.iter().map(|subtotal| subtotal.vat_cents).sum();
        let credit = TaxDocument {
            kind: DocumentKind::CreditNote,
            label: "A2026-000001".into(),
            invoice_document_id: Some(first.document_id.clone()),
            invoice_label: Some(first.label.clone()),
            refund_id: None,
            lines: vec![line.clone()],
            delivery: None,
            paid_at: None,
            discount: None,
            shipping: None,
            vat: vat.clone(),
            total_excl_vat_cents: total - total_vat_cents,
            total_vat_cents,
            total_cents: total,
            ..first.clone()
        };
        assert!(credit.is_exchange());
        let d = inputs(&credit);
        let Value::Array(rows) = d.get("lines").unwrap() else {
            panic!("lines are rows");
        };
        assert_eq!(rows.len(), 1, "the goods taken back, no refund row");
        let Value::Dict(row) = &rows.as_slice()[0] else {
            panic!("a row is a dict");
        };
        assert_eq!(get(row, "name"), line.name);
        assert_eq!(get(&d, "total_title"), "Total de l'avoir TTC");
        assert_eq!(get(&d, "corrects"), first.label);
        assert!(get(&d, "settlement").contains("avoir sans remboursement"));
        assert!(render(&credit).unwrap().starts_with(b"%PDF-"));

        let sent = TaxDocument {
            label: "F2026-000043".into(),
            invoice_document_id: Some(first.document_id.clone()),
            invoice_label: Some(first.label.clone()),
            lines: vec![InvoiceLine {
                name: "Autre mug".into(),
                ..line
            }],
            discount: None,
            shipping: None,
            vat,
            total_excl_vat_cents: total - total_vat_cents,
            total_vat_cents,
            total_cents: total,
            ..first.clone()
        };
        assert!(sent.is_exchange());
        assert!(!first.is_exchange());
        let d = inputs(&sent);
        assert_eq!(get(&d, "corrects"), first.label);
        assert_eq!(get(&d, "total_title"), "Total TTC");
        let settlement = get(&d, "settlement");
        assert!(settlement.starts_with("Articles envoyés en remplacement"));
        assert!(settlement.contains("Facture acquittée"));
        assert!(render(&sent).unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn a_document_draws_the_same_pdf_every_time() {
        let document = invoice(Some("FR85120027016"));
        let first = render(&document).unwrap();
        assert!(first.starts_with(b"%PDF-"));
        assert_eq!(render(&document).unwrap(), first);
        assert_eq!(file_name(&document), "F2026-000042.pdf");

        let credit = TaxDocument {
            kind: DocumentKind::CreditNote,
            label: "A2026-000001".into(),
            invoice_label: Some("F2026-000042".into()),
            refund_id: Some("re_1".into()),
            lines: Vec::new(),
            delivery: None,
            paid_at: None,
            vat: vec![VatSubtotal {
                rate_bps: 2000,
                base_cents: 1000,
                vat_cents: 200,
            }],
            ..document
        };
        assert!(render(&credit).unwrap().starts_with(b"%PDF-"));
        let d = inputs(&credit);
        assert_eq!(get(&d, "total_title"), "Total remboursé TTC");
        assert!(get(&d, "settlement").starts_with("Montant remboursé"));
        if let Ok(dir) = std::env::var("INVOICE_PDF_DIR") {
            std::fs::write(format!("{dir}/invoice.pdf"), &first).unwrap();
            std::fs::write(format!("{dir}/credit.pdf"), render(&credit).unwrap()).unwrap();
            std::fs::write(
                format!("{dir}/franchise.pdf"),
                render(&invoice(None)).unwrap(),
            )
            .unwrap();
        }
    }
}
