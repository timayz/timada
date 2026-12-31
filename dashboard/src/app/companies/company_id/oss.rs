//! `/companies/{company_id}/oss`: what the company declares on its quarterly
//! One-Stop Shop return: the VAT of other EU countries charged to their
//! consumers by every tenant of it, by country and rate, credit notes
//! deducted. From the shared read model.
//!
//! The return is declared in euros: what was invoiced in another currency
//! is turned at the rate of the quarter's last day, as the scheme asks,
//! and the page says which rate and which day; a quarter that is not over
//! is told at the last rate known, as an estimate (#1095,
//! [`crate::vat_returns`]).

use timada_invoicing::rates::EURO;
use timada_invoicing::returns::{PeriodRate, Sold};
use timada_invoicing::{
    format_rate_fr, format_signed_amount_fr, oss_return, quarter_bounds, quarter_of,
};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::{company_id, require_owned};
use crate::components::button::{ButtonSize, ButtonVariant, button_variants};
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::ui::{Shell, document, page_header, section_card};

#[topcoat::router::query_params(error = bad_request)]
struct OssQuery {
    /// `2026-Q4`; the current quarter when absent or unreadable.
    quarter: Option<String>,
}

#[derive(serde::Serialize)]
struct OssLink {
    quarter: String,
}

/// The quarter before or after `quarter`.
fn step(quarter: &str, forward: bool) -> String {
    let (from, to) = quarter_bounds(quarter).unwrap_or_default();
    let at = if forward { to } else { from - 1 };
    quarter_of(at.max(0) as u64)
}

#[page]
pub async fn oss(cx: &Cx) -> Result<impl View> {
    let (company, _) = require_owned(cx).await?;
    let query = query_params::<OssQuery>(cx)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let quarter = query
        .quarter
        .clone()
        .filter(|quarter| quarter_bounds(quarter).is_some())
        .unwrap_or_else(|| quarter_of(now));
    let (from, to) = quarter_bounds(&quarter).unwrap_or_default();
    let rows = oss_return(context::<Db>(cx), &company.id, from, to)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // In euros, each other currency at the rate of the quarter's last day.
    let rates = context::<std::sync::Arc<dyn crate::ecb::EuroRates>>(cx);
    let sold: Vec<Sold> = rows.into_iter().map(Sold::from).collect();
    let said = crate::vat_returns::declared_at(&**rates, sold, (from, to), now).await;
    let last_day = said.last_day;
    let said = said.declared;
    let vat_head = if said.estimated() {
        "VAT (estimate)"
    } else {
        "VAT"
    };
    let timada_invoicing::returns::Declared {
        lines: rows,
        currencies,
        unturned,
    } = said;
    let corrects = rows
        .iter()
        .any(|row| row.base_eur_cents < 0 || row.vat_eur_cents < 0);
    let id = company.id.clone();
    let link = |quarter: String| {
        href!(oss, company_id: id.clone())
            .query(OssLink { quarter })
            .resolve(cx)
    };
    let previous = link(step(&quarter, false));
    let next = link(step(&quarter, true));
    let name = company.name().to_owned();
    let title = format!("One-Stop Shop {quarter} · {name}");
    let listens = href!(super::live::live, company_id: company.id.clone()).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::page("companies").follows("invoicing").listens(&listens),
            page_header(
                title: "One-Stop Shop return",
                subtitle: Some(&name),
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(href!(super::index, company_id: company.id.clone()))>"Back to " (&name)</a>
            )
            section_card(
                description: Some("Sales of every tenant of the company to consumers in other EU countries, taxed at their rates, as invoiced in the quarter (UTC), credit notes deducted, in euros. What was invoiced in another currency counts at the European Central Bank's rate of the last day of the quarter, as the scheme asks. Declare them on the OSS return of impots.gouv.fr."),
                <nav class="mb-4 flex flex-wrap items-center gap-3 text-sm" aria-label="Quarters">
                    <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(previous)>"Previous quarter"</a>
                    <strong class="px-2 text-base tabular-nums" data-oss-quarter="">(&quarter)</strong>
                    <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(next)>"Next quarter"</a>
                </nav>
                table(
                    table_header(
                        table_row(
                            table_head("Country")
                            table_head("Rate")
                            table_head(attrs: attributes! { class="text-right" }, "Taxable amount")
                            table_head(attrs: attributes! { class="text-right" }, (vat_head))
                        )
                    )
                    table_body(
                        if rows.is_empty() && unturned.is_empty() {
                            table_row(
                                table_cell(attrs: attributes! { colspan="4" class="text-muted-foreground" data-oss-empty="" }, "Nothing to declare this quarter.")
                            )
                        }
                        for row in &rows {
                            table_row(
                                attrs: attributes! { data-oss-row=(format!("{}-{}", row.country, row.rate_bps)) },
                                table_cell(
                                    (&row.country)
                                    if row.base_eur_cents < 0 || row.vat_eur_cents < 0 {
                                        <span class="ml-2 text-xs text-muted-foreground" data-oss-correction="">"correction"</span>
                                    }
                                )
                                table_cell((format_rate_fr(row.rate_bps.max(0) as u32)))
                                // Signed: a quarter whose credit notes
                                // come to more than its sales in a country
                                // is a correction of an earlier one.
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (format_signed_amount_fr(row.base_eur_cents, EURO)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-oss-vat="" }, (format_signed_amount_fr(row.vat_eur_cents, EURO)))
                            )
                        }
                    )
                )
                if !currencies.is_empty() {
                    <div class="mt-4 text-sm" data-return-currencies="">
                        <p class="font-medium">"Invoiced in another currency, and the rate it is declared at"</p>
                        <ul class="mt-1 space-y-1 text-muted-foreground">
                            for part in &currencies {
                                <li data-return-currency=(&part.currency) data-return-rate=(part.rate.rate().map_or("", |rate| rate.per_euro.as_str())) data-return-estimate=(matches!(part.rate, PeriodRate::Estimate(_)))>
                                    <span class="tabular-nums">(format_signed_amount_fr(part.base_cents, &part.currency)) " taxable, " (format_signed_amount_fr(part.vat_cents, &part.currency)) " of VAT. "</span>
                                    (crate::vat_returns::rate_said(part, &last_day))
                                </li>
                            }
                        </ul>
                    </div>
                }
                if !unturned.is_empty() {
                    <div class="mt-4 text-sm" data-return-unturned="">
                        <p class="font-medium">"Not in the figures in euros, for want of a rate"</p>
                        <ul class="mt-1 space-y-1 text-muted-foreground">
                            for row in &unturned {
                                <li class="tabular-nums">
                                    (&row.country) ", " (format_rate_fr(row.rate_bps.max(0) as u32)) ": "
                                    (format_signed_amount_fr(row.base_cents, &row.currency)) " taxable, " (format_signed_amount_fr(row.vat_cents, &row.currency)) " of VAT"
                                </li>
                            }
                        </ul>
                    </div>
                }
                if corrects {
                    <p class="mt-4 text-sm text-muted-foreground" data-oss-corrections="">
                        "A negative figure is a correction of an earlier quarter: the credit notes issued this quarter for sales to that country declared before come to more than the quarter's sales there. The scheme takes it by country and by the period the sale was declared in: enter it among the return's corrections of earlier periods, not as a negative sale."
                    </p>
                }
            )
        )
    })
}
