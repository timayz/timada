//! `/t/{slug}/invoices`: the invoices and credit notes the tenant issued,
//! for members with `orders:read` (an accountant's view of the sales). The
//! list comes from the shared read model (a moment behind); each document
//! downloads as the PDF it was issued as.

pub mod document_id;

use timada_invoicing::{count_documents, documents_of_tenant};
use timada_tenancy::PERMISSION_ORDERS_READ;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page, query_params},
    view::{View, attributes, class, view},
};

use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::cluster::Executor;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::ui::{
    LINK, Shell, Tone, document, empty_row, format_time, page_header, pager, section_card,
    status_badge,
};

const PAGE_SIZE: i64 = 50;

#[topcoat::router::query_params(error = bad_request)]
struct InvoicesQuery {
    /// 1-based.
    page: Option<i64>,
}

#[derive(serde::Serialize)]
struct InvoicesLink {
    page: i64,
}

/// The invoicing gateway in the tenant's streams (403 while suspended).
pub fn invoicing(access: &TenantAccess) -> Result<timada_invoicing::Command<Executor>> {
    Ok(timada_invoicing::Command::new(
        access.executor()?.clone(),
        access.tenant_id(),
    ))
}

/// What an order's page says of the United Kingdom's VAT on its invoice,
/// taxed under `regime` in `tax_country`, for a company that is
/// `registered` there today or not: that it carries it, or plainly why it
/// does not (#969). `None` for a sale that is nothing of the United
/// Kingdom's.
pub fn uk_vat_note(regime: &str, tax_country: &str, registered: bool) -> Option<&'static str> {
    match (regime, tax_country) {
        ("uk_vat", _) => Some(
            "This sale carries the United Kingdom's VAT, taken out of the price the shopper paid: it is counted on the company's United Kingdom VAT return.",
        ),
        ("export", "GB" | "IM") if registered => Some(
            "No United Kingdom VAT on this sale: the goods of its parcel were worth more than 135 £ when it was invoiced (or the company was not registered yet). Its VAT and duty are asked of the shopper at the border, unless the supplier sends it duty paid.",
        ),
        ("export", "GB" | "IM") => Some(
            "No United Kingdom VAT on this sale: the company is not registered for it. The United Kingdom asks a seller from abroad to charge its VAT on every parcel worth 135 £ or less: register with HMRC, then enter the number on the company's page.",
        ),
        _ => None,
    }
}

/// What an order's page says of the goods of its invoice that were sent
/// from outside the EU, taxed under `regime` for `country` (#1063): that
/// they carry that country's VAT under the Import One-Stop Shop, or that
/// the parcel is taxed when imported. `alone` is whether the invoice holds
/// no other goods. `None` for any other regime.
pub fn imports_note(regime: &str, country: &str, alone: bool) -> Option<String> {
    let goods = if alone {
        "The goods of this sale were"
    } else {
        "Some goods of this sale were"
    };
    let there = crate::sales_report::countries::country_name(country);
    match regime {
        "ioss" => Some(format!(
            "{goods} sent from outside the EU in a parcel worth 150 € or less: they carry the VAT of {there}, taken out of the price the shopper paid, and are counted on the company's IOSS return."
        )),
        "import" => Some(format!(
            "{goods} sent from outside the EU in a parcel worth more than 150 €: they carry no VAT on the invoice. Import VAT and duty are asked of the shopper when the parcel reaches {there}, unless the supplier sends it duty paid."
        )),
        _ => None,
    }
}

/// How a document is taxed, as a page says it.
pub fn regime_label(regime: &str, country: &str) -> String {
    match regime {
        "domestic" => "France".to_owned(),
        "distance_origin" => format!("France (sold to {country})"),
        "oss" => format!("{country}, One-Stop Shop"),
        "reverse_charge" => format!("Reverse charge ({country})"),
        "export" => format!("Export ({country})"),
        "uk_vat" => "United Kingdom VAT".to_owned(),
        "ioss" => format!("{country}, Import One-Stop Shop"),
        "import" => format!("Taxed at import ({country})"),
        "franchise" => "Exempt".to_owned(),
        other => other.to_owned(),
    }
}

/// Where a document's PDF downloads from.
pub fn pdf_href(cx: &Cx, slug: &str, document_id: &str) -> String {
    href!(
        document_id::pdf::pdf,
        slug: slug.to_owned(),
        document_id::document_id: document_id.to_owned()
    )
    .resolve(cx)
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ORDERS_READ)
        .await?;
    let query = query_params::<InvoicesQuery>(cx)?;
    let page_number = query.page.unwrap_or(1).max(1);
    let nav = TenantNav::of(cx, &access).await?;
    let TenantAccess { tenant, .. } = access;
    let pool = context::<Db>(cx);
    let total = count_documents(pool, &tenant.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let rows = documents_of_tenant(pool, &tenant.id, (page_number - 1) * PAGE_SIZE, PAGE_SIZE)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let pages = (total + PAGE_SIZE - 1) / PAGE_SIZE;
    let slug = tenant.slug.clone();
    let page_link = {
        let slug = slug.clone();
        move |page: i64| {
            href!(index, slug: slug.clone())
                .query(InvoicesLink { page })
                .resolve(cx)
        }
    };
    let title = format!("Invoices · {}", tenant.name);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "invoices").follows("invoicing"),
            page_header(title: "Invoices", subtitle: Some("The invoices and credit notes the shop issued."))

            section_card(
                description: Some("Every paid order gets an invoice, every refund a credit note, numbered in one series per year and kind. They never change once issued. The company's One-Stop Shop return is on its page."),
                table(
                    table_header(
                        table_row(
                            table_head("Number")
                            table_head("Kind")
                            table_head("Issued")
                            table_head("Order")
                            table_head("Customer")
                            table_head("VAT")
                            table_head(attrs: attributes! { class="text-right" }, "Total")
                        )
                    )
                    table_body(
                        if rows.is_empty() {
                            empty_row(colspan: 7, text: "No invoice yet.")
                        }
                        for row in &rows {
                            table_row(
                                attrs: attributes! { data-document=(&row.label) },
                                table_cell(
                                    <a class=(class!(LINK, "font-mono")) href=(pdf_href(cx, &slug, &row.id))>(&row.label)</a>
                                )
                                table_cell(
                                    status_badge(
                                        tone: if row.is_credit_note() { Tone::Warning } else { Tone::Success },
                                        (if row.is_credit_note() { "Credit note" } else { "Invoice" })
                                    )
                                )
                                table_cell(<time datetime=(row.issued_at)>(format_time(row.issued_at as u64))</time>)
                                table_cell(
                                    <a class=(class!(LINK, "font-mono")) href=(href!(super::orders::order_id::index, slug: slug.clone(), super::orders::order_id::order_id: row.order_id.clone()))>(&row.order_reference)</a>
                                )
                                table_cell((&row.buyer_name))
                                table_cell(attrs: attributes! { data-document-regime=(&row.regime) }, (regime_label(&row.regime, &row.tax_country)))
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" },
                                    if row.is_credit_note() { "−" }
                                    (row.total_label())
                                )
                            )
                        }
                    )
                )
                pager(
                    page: page_number,
                    pages: pages,
                    previous: (page_number > 1).then(|| page_link(page_number - 1)),
                    next: (page_number < pages).then(|| page_link(page_number + 1)),
                )
            )
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sale_to_great_britain_says_what_became_of_its_vat() {
        let charged = uk_vat_note("uk_vat", "GB", true).unwrap();
        assert!(charged.contains("carries the United Kingdom's VAT"));
        let dear = uk_vat_note("export", "GB", true).unwrap();
        assert!(dear.contains("more than 135 £"));
        let unregistered = uk_vat_note("export", "GB", false).unwrap();
        assert!(unregistered.contains("not registered"));
        assert!(uk_vat_note("export", "IM", false).is_some());
        // Nothing of the United Kingdom's: another export, Northern
        // Ireland through the One-Stop Shop, a sale at home.
        assert_eq!(uk_vat_note("export", "US", true), None);
        assert_eq!(uk_vat_note("oss", "XI", true), None);
        assert_eq!(uk_vat_note("distance_origin", "FR", false), None);
        assert_eq!(uk_vat_note("domestic", "FR", true), None);
        assert_eq!(regime_label("uk_vat", "GB"), "United Kingdom VAT");
        assert_eq!(regime_label("ioss", "DE"), "DE, Import One-Stop Shop");
        assert!(
            imports_note("ioss", "DE", true)
                .unwrap()
                .starts_with("The goods of this sale were sent from outside the EU in a parcel worth 150 € or less: they carry the VAT of Germany")
        );
        assert!(
            imports_note("import", "DE", false)
                .unwrap()
                .starts_with("Some goods of this sale were sent from outside the EU in a parcel worth more than 150 €")
        );
        assert_eq!(imports_note("oss", "DE", true), None);
        assert_eq!(regime_label("import", "DE"), "Taxed at import (DE)");
    }
}
