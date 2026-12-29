//! Identifiers, the persisted value types, the VAT arithmetic and the
//! French way of writing money, rates and dates.

use std::collections::BTreeMap;

use crate::rates::ExchangeRate;
use crate::tax::{Regime, TaxRegime};

/// How many events one book stream (or one distance-ledger stream) holds
/// before the series carries on in the next; a document is one to five
/// events. Far below the 65 535 events a stream can take, so loading a
/// book stays cheap.
pub const BOOK_CHUNK: u16 = 1000;
/// The prefix of the invoice series (`F2026-000042`).
pub const INVOICE_PREFIX: &str = "F";
/// The prefix of the credit-note series (`A2026-000003`, for *avoir*).
pub const CREDIT_NOTE_PREFIX: &str = "A";
/// The layout a document is drawn with. Recorded in the document: a new
/// layout is a new version, and a document keeps the one it was issued with.
pub const TEMPLATE_VERSION: u16 = 1;
/// How a storefront order was paid: through the provider, by card. An
/// order paid through the provider with anything else carries the
/// provider's own name of it (`ideal`, `paypal`): see [`payment_wording`].
pub const PAYMENT_METHOD_CARD: &str = "card";
/// How a storefront order was paid: through the provider, which did not
/// say with what (an order placed before orders kept it).
pub const PAYMENT_METHOD_ONLINE: &str = "online";
/// How a storefront order was paid: settled between the merchant and the
/// shopper outside the platform, once the card hold had lapsed.
pub const PAYMENT_METHOD_OUTSIDE: &str = "outside";

/// The methods a provider names that are written under a name of their own
/// on an invoice: the provider's name, then the name a buyer knows it by,
/// the same in every language.
const PAYMENT_METHOD_NAMES: &[(&str, &str)] = &[
    ("affirm", "Affirm"),
    ("afterpay_clearpay", "Afterpay / Clearpay"),
    ("alipay", "Alipay"),
    ("alma", "Alma"),
    ("amazon_pay", "Amazon Pay"),
    ("bancontact", "Bancontact"),
    ("billie", "Billie"),
    ("bizum", "Bizum"),
    ("blik", "BLIK"),
    ("cashapp", "Cash App Pay"),
    ("eps", "EPS"),
    ("giropay", "giropay"),
    ("ideal", "iDEAL"),
    ("kakao_pay", "Kakao Pay"),
    ("klarna", "Klarna"),
    ("link", "Link"),
    ("mb_way", "MB WAY"),
    ("mobilepay", "MobilePay"),
    ("naver_pay", "Naver Pay"),
    ("p24", "Przelewy24"),
    ("payco", "PAYCO"),
    ("paypal", "PayPal"),
    ("revolut_pay", "Revolut Pay"),
    ("samsung_pay", "Samsung Pay"),
    ("satispay", "Satispay"),
    ("scalapay", "Scalapay"),
    ("sunbit", "Sunbit"),
    ("swish", "Swish"),
    ("twint", "TWINT"),
    ("vipps", "Vipps"),
    ("wechat_pay", "WeChat Pay"),
    ("zip", "Zip"),
];

/// The name a buyer knows a provider's payment method by (`ideal`:
/// *iDEAL*), for those written under a name of their own.
pub fn payment_method_name(method: &str) -> Option<&'static str> {
    PAYMENT_METHOD_NAMES
        .iter()
        .find(|(name, _)| *name == method)
        .map(|(_, known)| *known)
}

/// How an invoice says it was paid, after *payée* : *par carte bancaire*,
/// *par iDEAL*, *en ligne*. `method` is the document's `payment_method`:
/// one of the `PAYMENT_METHOD_*` values, or the provider's name of what
/// paid it. A document with none was issued when every order was read as
/// paid by card, and keeps that wording; a name this does not know is not
/// printed, the invoice then only says it was paid online.
pub fn payment_wording(method: Option<&str>) -> String {
    match method {
        Some(PAYMENT_METHOD_CARD) | None => "par carte bancaire".to_owned(),
        Some(PAYMENT_METHOD_OUTSIDE) => "par règlement direct auprès du vendeur".to_owned(),
        Some(other) => payment_method_name(other)
            .map_or_else(|| "en ligne".to_owned(), |known| format!("par {known}")),
    }
}

/// The index stream of an order's invoice.
pub fn invoice_id(order_id: &str) -> String {
    evento::hash_ids(vec!["invoice", order_id])
}

/// The index stream of the credit note for one refund.
pub fn credit_note_id(refund_id: &str) -> String {
    evento::hash_ids(vec!["credit-note", refund_id])
}

/// The index stream of the credit note that takes back goods of an order
/// replaced by others: one per order and `key` (what names the exchange
/// among the order's).
pub fn exchange_credit_note_id(order_id: &str, key: &str) -> String {
    evento::hash_ids(vec!["exchange-credit-note", order_id, key])
}

/// The index stream of the invoice for the goods sent in place of those.
pub fn exchange_invoice_id(order_id: &str, key: &str) -> String {
    evento::hash_ids(vec!["exchange-invoice", order_id, key])
}

/// The stream of one chunk of a series (`F2026`, chunk 0, 1…).
pub fn book_id(series: &str, chunk: u32) -> String {
    evento::hash_ids(vec![
        "invoice-book".to_owned(),
        series.to_owned(),
        chunk.to_string(),
    ])
}

/// The stream naming the open chunk of a series.
pub fn book_pointer_id(series: &str) -> String {
    evento::hash_ids(vec!["invoice-book-pointer", series])
}

/// The series of a document issued at `at` (Unix seconds) by a tenant
/// numbering under `code` (`""` for the plain series): `F2026`, or
/// `PRO-F2026`; the calendar year is UTC's.
pub fn series_of(prefix: &str, code: &str, at: u64) -> String {
    let year = civil_date(at).0;
    if code.is_empty() {
        format!("{prefix}{year}")
    } else {
        format!("{code}-{prefix}{year}")
    }
}

/// The UTC calendar year of Unix seconds.
pub fn year_of(at: u64) -> u16 {
    civil_date(at).0 as u16
}

/// The code a series is numbered under: `PRO` of `PRO-F2026`, `""` of
/// `F2026`.
pub fn series_code(series: &str) -> &str {
    series.rsplit_once('-').map_or("", |(code, _)| code)
}

/// The stream of one chunk of a company's EU distance sales of a year.
pub fn ledger_id(company_id: &str, year: i64, chunk: u32) -> String {
    evento::hash_ids(vec![
        "distance-ledger".to_owned(),
        company_id.to_owned(),
        year.to_string(),
        chunk.to_string(),
    ])
}

/// The stream naming the open chunk of a company's EU distance sales of a
/// year.
pub fn ledger_pointer_id(company_id: &str, year: i64) -> String {
    evento::hash_ids(vec![
        "distance-ledger-pointer".to_owned(),
        company_id.to_owned(),
        year.to_string(),
    ])
}

/// What a document's number reads as: `F2026-000042`.
pub fn document_label(series: &str, number: u64) -> String {
    format!("{series}-{number:06}")
}

/// A postal address as a document prints it. Frozen in `events.lock`: the
/// fields never change.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct Address {
    /// The person or company.
    pub name: String,
    pub line1: String,
    pub line2: Option<String>,
    pub postal_code: String,
    pub city: String,
    /// ISO 3166-1 alpha-2, uppercase.
    pub country: String,
}

/// The merchant as the law asks a document to name it, copied when it was
/// issued. Frozen in `events.lock`: the fields never change.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct Seller {
    /// The registered name and address.
    pub address: Address,
    pub legal_form: String,
    /// In euro cents.
    pub share_capital_cents: Option<u64>,
    pub siret: String,
    pub rcs_city: Option<String>,
    pub contact_email: String,
    /// `None` under the VAT exemption for small businesses.
    pub vat_number: Option<String>,
}

impl Seller {
    /// The first nine digits of the SIRET.
    pub fn siren(&self) -> &str {
        &self.siret[..9.min(self.siret.len())]
    }
}

/// One line of an invoice, as it was sold. Frozen in `events.lock`: the
/// fields never change.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct InvoiceLine {
    pub name: String,
    pub variant_label: Option<String>,
    pub sku: Option<String>,
    pub quantity: u32,
    /// The price of one, VAT included, in minor units.
    pub unit_amount_cents: u64,
    /// In basis points (`550` is 5.5 %); `None` when no VAT is charged.
    pub vat_rate_bps: Option<u32>,
}

impl InvoiceLine {
    /// The price of the whole line, VAT included.
    pub fn total_cents(&self) -> u64 {
        self.unit_amount_cents * u64::from(self.quantity)
    }

    /// The price of one without VAT, rounded to the cent: what the line
    /// shows. The totals by rate are computed on the sums, not from this.
    pub fn unit_excl_vat_cents(&self) -> u64 {
        match self.vat_rate_bps {
            Some(rate) => excl_vat(self.unit_amount_cents, rate),
            None => self.unit_amount_cents,
        }
    }
}

/// What a document says about one VAT rate: the base it applies to and the
/// tax. Frozen in `events.lock`: the fields never change.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct VatSubtotal {
    /// In basis points.
    pub rate_bps: u32,
    /// Without VAT, in minor units.
    pub base_cents: u64,
    pub vat_cents: u64,
}

impl VatSubtotal {
    /// The sum, VAT included.
    pub fn total_cents(&self) -> u64 {
        self.base_cents + self.vat_cents
    }
}

/// Whether a document is an invoice or a credit note. Frozen in
/// `events.lock`: the variants never change.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum DocumentKind {
    #[default]
    Invoice,
    CreditNote,
}

impl DocumentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invoice => "invoice",
            Self::CreditNote => "credit_note",
        }
    }
}

/// A discount code taken off an invoice's lines. Frozen in `events.lock`:
/// the fields never change.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct InvoiceDiscount {
    pub code: String,
    /// VAT included, in minor units.
    pub amount_cents: u64,
}

/// What shipping an invoice's order was charged. Frozen in `events.lock`:
/// the fields never change.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct InvoiceShipping {
    /// The shipping method, as the shop names it.
    pub name: String,
    /// VAT included, in minor units.
    pub amount_cents: u64,
}

/// An issued document as it reads: an invoice or a credit note (the fields
/// of the other kind are empty). Written whole into the document's index
/// stream once it has its number ([`Filed`](crate::aggregator::document::Filed)),
/// so a page reads it from that one small stream. Frozen in `events.lock`:
/// the fields never change.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct TaxDocument {
    pub document_id: String,
    /// The company that issued it.
    pub company_id: String,
    pub kind: DocumentKind,
    pub series: String,
    pub number: u64,
    /// `F2026-000042`.
    pub label: String,
    pub issued_at: u64,
    pub order_id: String,
    pub order_reference: String,
    /// Invoice: when and how it was paid.
    pub paid_at: Option<u64>,
    pub payment_method: Option<String>,
    /// Credit note: the invoice it corrects and the refund it records
    /// (`refund_id` is `None` for one that takes back goods replaced by
    /// others, no money given back). An invoice for goods sent in place of
    /// others names the order's first invoice here too.
    pub invoice_document_id: Option<String>,
    pub invoice_label: Option<String>,
    pub refund_id: Option<String>,
    pub seller: Seller,
    pub buyer: Address,
    pub buyer_email: String,
    /// Invoice: where the goods go.
    pub delivery: Option<Address>,
    pub currency: String,
    /// Invoice: what was sold, at full price. Credit note: the goods it
    /// takes back, when it names any (empty for a refund).
    pub lines: Vec<InvoiceLine>,
    /// Invoice: the discount code taken off the lines, if any; `vat` and
    /// the totals are of what was paid.
    pub discount: Option<InvoiceDiscount>,
    /// Invoice: the shipping charged on top of the goods, if any; taxed at
    /// the rates of the goods it carries, in proportion.
    pub shipping: Option<InvoiceShipping>,
    pub vat: Vec<VatSubtotal>,
    pub total_excl_vat_cents: u64,
    pub total_vat_cents: u64,
    pub total_cents: u64,
    pub template: u16,
    /// How it is taxed.
    pub regime: TaxRegime,
    /// The country whose VAT applies, or where the goods went.
    pub tax_country: String,
    /// The buyer's EU VAT number, when it bought as a business.
    pub buyer_vat_number: Option<String>,
    /// Invoice: VIES's reference for the check of that number.
    pub vies_reference: Option<String>,
    /// Invoice: the EU VAT number the buyer gave when VIES could not be
    /// asked about it; VAT was charged as to a consumer.
    pub unchecked_vat_number: Option<String>,
    /// Invoice: the year's EU distance sales, this one included.
    pub eu_distance_sales_cents: u64,
    pub eu_threshold_passed: bool,
    /// For a document in another currency than the euro: the euro rate of
    /// the day it was issued (a credit note's is its invoice's), and its VAT
    /// at that rate, in euro cents.
    pub euro_rate: Option<ExchangeRate>,
    pub total_vat_eur_cents: Option<u64>,
    /// For a document under the United Kingdom's VAT
    /// ([`TaxRegime::UkVat`]): the seller's number there and the VAT in
    /// pounds.
    #[serde(default)]
    pub uk_vat: Option<UkVat>,
    /// The part of the document that is of goods sent from outside the EU
    /// and taxed apart from the rest ([`TaxRegime::Ioss`],
    /// [`TaxRegime::Import`]); `None` when none of it is.
    #[serde(default)]
    pub imported: Option<ImportedGoods>,
}

/// The goods of a document that were sent from outside the EU to a
/// consumer in it, taxed as one parcel apart from the document's other
/// goods (#1063). Frozen in `events.lock`.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct ImportedGoods {
    /// [`TaxRegime::Ioss`]: the VAT of the country they go to, declared
    /// through the Import One-Stop Shop. [`TaxRegime::Import`]: none, the
    /// parcel is taxed when it is imported. The document's own `regime` is
    /// this one when all its goods are such, and the one of its other
    /// goods when it holds both.
    pub regime: TaxRegime,
    /// The country they go to, whose VAT they carry under the scheme.
    pub tax_country: String,
    /// Which of the document's `lines` they are, by their place in it;
    /// empty for a credit note that names no goods.
    pub lines: Vec<u32>,
    /// Their VAT by rate, highest rate first, with the share of delivery
    /// they carry: a part of the document's `vat`. Empty when the parcel
    /// is taxed at import.
    pub vat: Vec<VatSubtotal>,
    /// What was paid for them, VAT and their share of delivery included: a
    /// part of the document's `total_cents`.
    pub total_cents: u64,
    /// Invoice: what the goods are worth in euro cents, excluding VAT and
    /// delivery, which is what the 150 € of the scheme are held against.
    pub consignment_eur_cents: Option<u64>,
}

impl ImportedGoods {
    /// The VAT of those goods, in the document's currency.
    pub fn total_vat_cents(&self) -> u64 {
        self.vat.iter().map(|subtotal| subtotal.vat_cents).sum()
    }
}

/// Two breakdowns by rate as one, highest rate first: the bases and the
/// taxes of a rate both have are added, so the whole is the sum of its
/// parts to the cent.
pub fn merge_vat(one: &[VatSubtotal], other: &[VatSubtotal]) -> Vec<VatSubtotal> {
    let mut merged: Vec<VatSubtotal> = one.to_vec();
    for subtotal in other {
        match merged
            .iter_mut()
            .find(|held| held.rate_bps == subtotal.rate_bps)
        {
            Some(held) => {
                held.base_cents += subtotal.base_cents;
                held.vat_cents += subtotal.vat_cents;
            }
            None => merged.push(subtotal.clone()),
        }
    }
    merged.sort_by_key(|subtotal| std::cmp::Reverse(subtotal.rate_bps));
    merged
}

/// What is left of the breakdown `whole` once `part`, which [`merge_vat`]
/// put in it, is taken out; a rate left with nothing is dropped.
pub fn without_vat(whole: &[VatSubtotal], part: &[VatSubtotal]) -> Vec<VatSubtotal> {
    whole
        .iter()
        .filter_map(|subtotal| {
            let taken = part
                .iter()
                .find(|taken| taken.rate_bps == subtotal.rate_bps);
            let left = VatSubtotal {
                rate_bps: subtotal.rate_bps,
                base_cents: subtotal
                    .base_cents
                    .saturating_sub(taken.map_or(0, |taken| taken.base_cents)),
                vat_cents: subtotal
                    .vat_cents
                    .saturating_sub(taken.map_or(0, |taken| taken.vat_cents)),
            };
            (left.total_cents() > 0 || taken.is_none()).then_some(left)
        })
        .collect()
}

/// What a document under the United Kingdom's VAT says beside its French
/// mentions. Frozen in `events.lock`.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct UkVat {
    /// The number HMRC registered the seller under (`GB` and nine digits).
    pub vat_number: String,
    /// The document's VAT by rate in pence, highest rate first: its own
    /// `vat` for a document in pounds, and that at the day's rates for one
    /// in another currency. What the seller's return to HMRC sums.
    pub vat: Vec<VatSubtotal>,
    /// For a document in another currency than the pound: the pound's euro
    /// rate of the day it was issued (a credit note's is its invoice's),
    /// which `vat` was converted at, through the document's own
    /// `euro_rate` when it is not in euros either.
    pub pound_rate: Option<ExchangeRate>,
}

impl UkVat {
    /// The VAT of the document in pence.
    pub fn total_vat_pence(&self) -> u64 {
        self.vat.iter().map(|subtotal| subtotal.vat_cents).sum()
    }
}

impl From<IssuedDocument> for TaxDocument {
    fn from(old: IssuedDocument) -> Self {
        Self {
            document_id: old.document_id,
            company_id: old.company_id,
            kind: old.kind,
            series: old.series,
            number: old.number,
            label: old.label,
            issued_at: old.issued_at,
            order_id: old.order_id,
            order_reference: old.order_reference,
            paid_at: old.paid_at,
            payment_method: old.payment_method,
            invoice_document_id: old.invoice_document_id,
            invoice_label: old.invoice_label,
            refund_id: old.refund_id,
            seller: old.seller,
            buyer: old.buyer,
            buyer_email: old.buyer_email,
            delivery: old.delivery,
            currency: old.currency,
            lines: old.lines,
            discount: old.discount,
            shipping: old.shipping,
            vat: old.vat,
            total_excl_vat_cents: old.total_excl_vat_cents,
            total_vat_cents: old.total_vat_cents,
            total_cents: old.total_cents,
            template: old.template,
            regime: old.regime.into(),
            tax_country: old.tax_country,
            buyer_vat_number: old.buyer_vat_number,
            vies_reference: old.vies_reference,
            unchecked_vat_number: old.unchecked_vat_number,
            eu_distance_sales_cents: old.eu_distance_sales_cents,
            eu_threshold_passed: old.eu_threshold_passed,
            euro_rate: old.euro_rate,
            total_vat_eur_cents: old.total_vat_eur_cents,
            uk_vat: None,
            imported: None,
        }
    }
}

/// A document as its index stream recorded it before the United Kingdom's
/// VAT was held (#969, [`Recorded`](crate::aggregator::document::Recorded)):
/// read as a [`TaxDocument`]. Frozen in `events.lock`: the fields never
/// change, and nothing new is written with it.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct IssuedDocument {
    pub document_id: String,
    /// The company that issued it.
    pub company_id: String,
    pub kind: DocumentKind,
    pub series: String,
    pub number: u64,
    /// `F2026-000042`.
    pub label: String,
    pub issued_at: u64,
    pub order_id: String,
    pub order_reference: String,
    /// Invoice: when and how it was paid.
    pub paid_at: Option<u64>,
    pub payment_method: Option<String>,
    /// Credit note: the invoice it corrects and the refund it records
    /// (`refund_id` is `None` for one that takes back goods replaced by
    /// others, no money given back). An invoice for goods sent in place of
    /// others names the order's first invoice here too.
    pub invoice_document_id: Option<String>,
    pub invoice_label: Option<String>,
    pub refund_id: Option<String>,
    pub seller: Seller,
    pub buyer: Address,
    pub buyer_email: String,
    /// Invoice: where the goods go.
    pub delivery: Option<Address>,
    pub currency: String,
    /// Invoice: what was sold, at full price. Credit note: the goods it
    /// takes back, when it names any (empty for a refund).
    pub lines: Vec<InvoiceLine>,
    /// Invoice: the discount code taken off the lines, if any; `vat` and
    /// the totals are of what was paid.
    pub discount: Option<InvoiceDiscount>,
    /// Invoice: the shipping charged on top of the goods, if any; taxed at
    /// the rates of the goods it carries, in proportion.
    pub shipping: Option<InvoiceShipping>,
    pub vat: Vec<VatSubtotal>,
    pub total_excl_vat_cents: u64,
    pub total_vat_cents: u64,
    pub total_cents: u64,
    pub template: u16,
    /// How it is taxed.
    pub regime: Regime,
    /// The country whose VAT applies, or where the goods went.
    pub tax_country: String,
    /// The buyer's EU VAT number, when it bought as a business.
    pub buyer_vat_number: Option<String>,
    /// Invoice: VIES's reference for the check of that number.
    pub vies_reference: Option<String>,
    /// Invoice: the EU VAT number the buyer gave when VIES could not be
    /// asked about it; VAT was charged as to a consumer.
    pub unchecked_vat_number: Option<String>,
    /// Invoice: the year's EU distance sales, this one included.
    pub eu_distance_sales_cents: u64,
    pub eu_threshold_passed: bool,
    /// For a document in another currency than the euro: the euro rate of
    /// the day it was issued (a credit note's is its invoice's), and its VAT
    /// at that rate, in euro cents.
    pub euro_rate: Option<ExchangeRate>,
    pub total_vat_eur_cents: Option<u64>,
}

/// The price without VAT of `incl` (VAT included at `rate_bps`), rounded to
/// the nearest cent, halves up.
pub fn excl_vat(incl: u64, rate_bps: u32) -> u64 {
    let divisor = 10_000 + u64::from(rate_bps);
    (incl * 10_000 + divisor / 2) / divisor
}

/// Splits sums VAT included by rate into base and tax. Each rate is worked
/// out on its whole sum (rounding once per rate, never per line), and the
/// tax is what remains of the sum, so base plus tax is always the sum.
pub fn vat_breakdown<I>(sums: I) -> Vec<VatSubtotal>
where
    I: IntoIterator<Item = (u32, u64)>,
{
    let mut by_rate: BTreeMap<u32, u64> = BTreeMap::new();
    for (rate, incl) in sums {
        *by_rate.entry(rate).or_default() += incl;
    }
    by_rate
        .into_iter()
        .rev()
        .map(|(rate_bps, incl)| {
            let base_cents = excl_vat(incl, rate_bps);
            VatSubtotal {
                rate_bps,
                base_cents,
                vat_cents: incl - base_cents,
            }
        })
        .collect()
}

/// The VAT of an invoice's lines; empty when none carries a rate.
pub fn lines_breakdown(lines: &[InvoiceLine]) -> Vec<VatSubtotal> {
    vat_breakdown(
        lines
            .iter()
            .filter_map(|line| line.vat_rate_bps.map(|rate| (rate, line.total_cents()))),
    )
}

/// Spreads `amount` over `parts` in proportion to each, the cents left by
/// rounding going to the largest remainders: the shares add up to `amount`
/// exactly, and none is more than its part when `amount` is at most their
/// sum.
pub fn spread(parts: &[u64], amount: u64) -> Vec<u64> {
    let total: u64 = parts.iter().sum();
    if total == 0 {
        return vec![0; parts.len()];
    }
    let mut shares: Vec<(u64, u128)> = parts
        .iter()
        .map(|part| {
            let exact = u128::from(amount) * u128::from(*part);
            (
                (exact / u128::from(total)) as u64,
                exact % u128::from(total),
            )
        })
        .collect();
    let mut left = amount - shares.iter().map(|(share, _)| share).sum::<u64>();
    let mut order: Vec<usize> = (0..shares.len()).collect();
    order.sort_by(|a, b| shares[*b].1.cmp(&shares[*a].1));
    for index in order {
        if left == 0 {
            break;
        }
        shares[index].0 += 1;
        left -= 1;
    }
    shares.into_iter().map(|(share, _)| share).collect()
}

/// Spreads `amount` (VAT included) over the rates of an invoice in
/// proportion to what each was for, the cents left by rounding going to the
/// largest remainders, so the parts add up to `amount` exactly; each part is
/// then split into base and tax.
pub fn prorate(invoice: &[VatSubtotal], amount: u64) -> Vec<VatSubtotal> {
    let totals: Vec<u64> = invoice.iter().map(VatSubtotal::total_cents).collect();
    if totals.iter().sum::<u64>() == 0 {
        return Vec::new();
    }
    let shares = spread(&totals, amount);
    vat_breakdown(invoice.iter().map(|subtotal| subtotal.rate_bps).zip(shares))
}

/// `1250` as `12,50 €`: what a French reader expects, the thousands
/// separated by a no-break space.
pub fn format_amount_fr(cents: u64, currency: &str) -> String {
    let whole = (cents / 100).to_string();
    let mut grouped = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            grouped.push('\u{a0}');
        }
        grouped.push(digit);
    }
    let symbol = timada_core::currency_symbol(currency);
    format!("{grouped},{:02}\u{a0}{symbol}", cents % 100)
}

/// The same for a figure that may be negative, as a return's is when the
/// credit notes of a period come to more than its sales: `-4167` as
/// `−41,67 €`, with a true minus sign.
pub fn format_signed_amount_fr(cents: i64, currency: &str) -> String {
    let amount = format_amount_fr(cents.unsigned_abs(), currency);
    if cents < 0 {
        format!("\u{2212}{amount}")
    } else {
        amount
    }
}

/// `2000` as `20 %`, `550` as `5,5 %`.
pub fn format_rate_fr(rate_bps: u32) -> String {
    let whole = rate_bps / 100;
    match rate_bps % 100 {
        0 => format!("{whole}\u{a0}%"),
        part if part.is_multiple_of(10) => format!("{whole},{}\u{a0}%", part / 10),
        part => format!("{whole},{part:02}\u{a0}%"),
    }
}

/// Unix seconds as `14/10/2026`, the UTC day.
pub fn format_date_fr(at: u64) -> String {
    let (year, month, day) = civil_date(at);
    format!("{day:02}/{month:02}/{year}")
}

pub use timada_core::civil::{civil_date, unix_of_date};

/// The `[from, to)` Unix seconds of a quarter written `2026-Q4`.
pub fn quarter_bounds(quarter: &str) -> Option<(i64, i64)> {
    let (year, q) = quarter.split_once("-Q")?;
    let year: i64 = year.parse().ok()?;
    let q: u32 = q.parse().ok().filter(|q| (1..=4).contains(q))?;
    let from = unix_of_date(year, 3 * q - 2, 1)?;
    let to = if q == 4 {
        unix_of_date(year + 1, 1, 1)?
    } else {
        unix_of_date(year, 3 * q + 1, 1)?
    };
    Some((from, to))
}

/// The quarter of Unix seconds, written `2026-Q4`.
pub fn quarter_of(at: u64) -> String {
    let (year, month, _) = civil_date(at);
    format!("{year}-Q{}", month.div_ceil(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(unit: u64, quantity: u32, rate: Option<u32>) -> InvoiceLine {
        InvoiceLine {
            name: "x".into(),
            quantity,
            unit_amount_cents: unit,
            vat_rate_bps: rate,
            ..Default::default()
        }
    }

    #[test]
    fn vat_is_worked_out_once_per_rate() {
        // 3 × 0.99 at 20 % rounds once on 2.97, not three times on 0.99.
        let lines = [
            line(99, 3, Some(2000)),
            line(1250, 2, Some(2000)),
            line(1999, 1, Some(550)),
        ];
        let breakdown = lines_breakdown(&lines);
        assert_eq!(
            breakdown,
            vec![
                VatSubtotal {
                    rate_bps: 2000,
                    base_cents: 2331,
                    vat_cents: 466
                },
                VatSubtotal {
                    rate_bps: 550,
                    base_cents: 1895,
                    vat_cents: 104
                },
            ]
        );
        let total: u64 = breakdown.iter().map(VatSubtotal::total_cents).sum();
        assert_eq!(
            total,
            lines.iter().map(InvoiceLine::total_cents).sum::<u64>()
        );
        assert_eq!(lines[1].unit_excl_vat_cents(), 1042);
        assert!(lines_breakdown(&[line(1000, 1, None)]).is_empty());
    }

    #[test]
    fn spread_shares_add_up_and_follow_the_parts() {
        assert_eq!(spread(&[2500, 1999], 450), vec![250, 200]);
        assert_eq!(spread(&[1, 1, 1], 2), vec![1, 1, 0]);
        assert_eq!(spread(&[0, 0], 0), vec![0, 0]);
        assert_eq!(spread(&[300], 300), vec![300]);
    }

    #[test]
    fn a_partial_credit_is_spread_over_the_rates_to_the_cent() {
        let invoice = vat_breakdown([(2000, 2000), (550, 1000)]);
        let part = prorate(&invoice, 1001);
        let total: u64 = part.iter().map(VatSubtotal::total_cents).sum();
        assert_eq!(total, 1001);
        assert_eq!(part[0].total_cents(), 667);
        assert_eq!(part[1].total_cents(), 334);
        // The whole amount gives the invoice back exactly.
        assert_eq!(prorate(&invoice, 3000), invoice);
    }

    #[test]
    fn numbers_money_and_dates_read_the_french_way() {
        assert_eq!(document_label("F2026", 42), "F2026-000042");
        assert_eq!(format_amount_fr(1250, "EUR"), "12,50\u{a0}€");
        // A return's figure may be negative, and is written as one.
        assert_eq!(format_signed_amount_fr(4167, "EUR"), "41,67\u{a0}€");
        assert_eq!(format_signed_amount_fr(0, "EUR"), "0,00\u{a0}€");
        assert_eq!(
            format_signed_amount_fr(-4167, "EUR"),
            "\u{2212}41,67\u{a0}€"
        );
        assert_eq!(
            format_signed_amount_fr(-123_456, "GBP"),
            "\u{2212}1\u{a0}234,56\u{a0}£"
        );
        assert_eq!(
            format_amount_fr(123_456_789, "EUR"),
            "1\u{a0}234\u{a0}567,89\u{a0}€"
        );
        assert_eq!(format_rate_fr(550), "5,5\u{a0}%");
        assert_eq!(format_rate_fr(2000), "20\u{a0}%");
        // 2026-10-14T21:00:00Z
        assert_eq!(format_date_fr(1_792_011_600), "14/10/2026");
        assert_eq!(series_of(INVOICE_PREFIX, "", 1_792_011_600), "F2026");
        assert_eq!(series_of(INVOICE_PREFIX, "PRO", 1_792_011_600), "PRO-F2026");
        assert_eq!(series_code("PRO-F2026"), "PRO");
        assert_eq!(series_code("F2026"), "");
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(951_782_400), (2000, 2, 29));
        assert_eq!(unix_of_date(2000, 2, 29), Some(951_782_400));
        assert_eq!(unix_of_date(1970, 1, 1), Some(0));
        assert_eq!(quarter_of(1_792_011_600), "2026-Q4");
        let (from, to) = quarter_bounds("2026-Q4").unwrap();
        assert_eq!(civil_date(from as u64), (2026, 10, 1));
        assert_eq!(civil_date(to as u64), (2027, 1, 1));
        assert!(quarter_bounds("2026-Q5").is_none());
    }
}
