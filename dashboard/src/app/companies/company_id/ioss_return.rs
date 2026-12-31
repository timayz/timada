//! `/companies/{company_id}/ioss-return`: what the company declares to the
//! EU's Import One-Stop Shop for a month: the VAT of each EU country
//! charged by every tenant of it on the goods sent there from outside the
//! EU in parcels worth 150 € or less, by country and rate, in euros,
//! credit notes deducted (#1063). From the shared read model.
//!
//! What was invoiced in another currency is turned at the rate of the
//! month's last day, as the scheme asks, and the page says which rate and
//! which day; a month that is not over is told at the last rate known, as
//! an estimate (#1095, [`crate::vat_returns`]).
//!
//! The scheme's return is monthly: a period is a calendar month
//! (`2026-12`).

use timada_core::civil::{civil_date, unix_of_date};
use timada_invoicing::rates::EURO;
use timada_invoicing::returns::Sold;
use timada_invoicing::{format_rate_fr, format_signed_amount_fr};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::{company_id, require_owned};
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button_variants};
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::sales_report::countries::country_name;
use crate::ui::{Shell, document, fact, facts, page_header, section_card};

#[topcoat::router::query_params(error = bad_request)]
struct ReturnQuery {
    /// `2026-12`; the month of today when absent or unreadable.
    month: Option<String>,
}

#[derive(serde::Serialize)]
struct ReturnLink {
    month: String,
}

/// A calendar month.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Month {
    /// Months since year 0 (`year × 12 + month − 1`).
    at: i64,
}

impl Month {
    /// The month `at` (Unix seconds) falls in.
    fn of(at: u64) -> Self {
        let (year, month, _) = civil_date(at);
        Self {
            at: year * 12 + i64::from(month) - 1,
        }
    }

    /// `2026-12`; `None` for anything else.
    fn parse(month: &str) -> Option<Self> {
        let (year, month) = month.split_once('-')?;
        let year: i64 = year
            .parse()
            .ok()
            .filter(|year| (2000..=9999).contains(year))?;
        let month: i64 = month
            .parse()
            .ok()
            .filter(|month| (1..=12).contains(month))?;
        Some(Self {
            at: year * 12 + month - 1,
        })
    }

    fn moved(self, months: i64) -> Self {
        Self {
            at: self.at + months,
        }
    }

    /// `2026-12`.
    fn code(self) -> String {
        format!(
            "{}-{:02}",
            self.at.div_euclid(12),
            self.at.rem_euclid(12) + 1
        )
    }

    /// Unix seconds of the first day of the month `months` after it.
    fn start_of(self, months: i64) -> i64 {
        let month = self.at + months;
        unix_of_date(month.div_euclid(12), month.rem_euclid(12) as u32 + 1, 1).unwrap_or_default()
    }

    /// `[from, to)` in Unix seconds.
    fn bounds(self) -> (i64, i64) {
        (self.start_of(0), self.start_of(1))
    }

    /// `December 2026`.
    fn label(self) -> String {
        const MONTHS: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        format!(
            "{} {}",
            MONTHS[self.at.rem_euclid(12) as usize],
            self.at.div_euclid(12)
        )
    }
}

#[page]
pub async fn ioss_return(cx: &Cx) -> Result<impl View> {
    let (company, _) = require_owned(cx).await?;
    let query = query_params::<ReturnQuery>(cx)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let month = query
        .month
        .as_deref()
        .and_then(Month::parse)
        .unwrap_or_else(|| Month::of(now));
    let (from, to) = month.bounds();
    let rows = timada_invoicing::ioss_return(context::<Db>(cx), &company.id, from, to)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // In euros, each other currency at the rate of the month's last day.
    let rates = context::<std::sync::Arc<dyn crate::ecb::EuroRates>>(cx);
    let sold: Vec<Sold> = rows.into_iter().map(Sold::from).collect();
    let said = crate::vat_returns::declared_at(&**rates, sold, (from, to), now).await;
    let last_day = said.last_day;
    let said = said.declared;
    let due_term = if said.estimated() {
        "VAT due (estimate)"
    } else {
        "VAT due"
    };
    // Signed: a month whose credit notes come to more than its sales in a
    // country is a correction of an earlier one, and is written as one.
    let euros = |cents: i64| format_signed_amount_fr(cents, EURO);
    let sales = said.base_eur_cents();
    let vat = said.vat_eur_cents();
    let timada_invoicing::returns::Declared {
        lines: rows,
        currencies,
        unturned,
    } = said;
    let corrects = rows
        .iter()
        .any(|row| row.base_eur_cents < 0 || row.vat_eur_cents < 0);
    let id = company.id.clone();
    let link = |month: Month| {
        href!(ioss_return, company_id: id.clone())
            .query(ReturnLink {
                month: month.code(),
            })
            .resolve(cx)
    };
    let previous = link(month.moved(-1));
    let next = link(month.moved(1));
    let name = company.name().to_owned();
    let label = month.label();
    let title = format!("IOSS, {label} · {name}");
    let listens = href!(super::live::live, company_id: company.id.clone()).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::page("companies").follows("invoicing").listens(&listens),
            page_header(
                title: "IOSS return",
                subtitle: Some(&name),
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(href!(super::index, company_id: company.id.clone()))>"Back to " (&name)</a>
            )
            if company.ioss_number.is_none() {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-6" data-ioss-unregistered="" },
                    alert_description(
                        "The company has no IOSS number: goods it sends into the EU from outside it are invoiced like the rest, and nothing is counted here. Enter the number on the company's page once it is registered with the Import One-Stop Shop."
                    )
                )
            }
            section_card(
                description: Some("Goods every tenant of the company sent to consumers in the EU from outside it, in parcels worth 150 € or less, under the Import One-Stop Shop, as invoiced in the month (UTC), credit notes deducted, in euros. What was invoiced in another currency counts at the European Central Bank's rate of the last day of the month, as the scheme asks, not at the rate each invoice states its own VAT in euros at. Parcels worth more are taxed at import and are not here."),
                <nav class="mb-4 flex flex-wrap items-center gap-3 text-sm" aria-label="Months">
                    <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(previous)>"Previous month"</a>
                    <strong class="px-2 text-base" data-ioss-month=(month.code())>(&label)</strong>
                    <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(next)>"Next month"</a>
                </nav>
                <div class="mb-6">
                    facts(
                        fact(
                            term: due_term,
                            attrs: attributes! { class="tabular-nums font-semibold" data-ioss-due=(vat) },
                            (euros(vat))
                        )
                        fact(
                            term: "Sales excluding VAT",
                            attrs: attributes! { class="tabular-nums" data-ioss-sales=(sales) },
                            (euros(sales))
                        )
                    )
                </div>
                table(
                    table_header(
                        table_row(
                            table_head("Country")
                            table_head("Rate")
                            table_head(attrs: attributes! { class="text-right" }, "Sales excluding VAT")
                            table_head(attrs: attributes! { class="text-right" }, "VAT")
                        )
                    )
                    table_body(
                        if rows.is_empty() && unturned.is_empty() {
                            table_row(
                                table_cell(attrs: attributes! { colspan="4" class="text-muted-foreground" data-ioss-empty="" }, "Nothing to declare for this month.")
                            )
                        }
                        for row in &rows {
                            table_row(
                                attrs: attributes! { data-ioss-row=(format!("{}:{}", row.country, row.rate_bps)) },
                                table_cell(
                                    (country_name(&row.country))
                                    if row.base_eur_cents < 0 || row.vat_eur_cents < 0 {
                                        <span class="ml-2 text-xs text-muted-foreground" data-ioss-correction="">"correction"</span>
                                    }
                                )
                                table_cell((format_rate_fr(row.rate_bps.max(0) as u32)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (euros(row.base_eur_cents)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (euros(row.vat_eur_cents)))
                            )
                        }
                    )
                )
                if !currencies.is_empty() {
                    <div class="mt-4 text-sm" data-return-currencies="">
                        <p class="font-medium">"Invoiced in another currency, and the rate it is declared at"</p>
                        <ul class="mt-1 space-y-1 text-muted-foreground">
                            for part in &currencies {
                                <li data-return-currency=(&part.currency) data-return-rate=(part.rate.rate().map_or("", |rate| rate.per_euro.as_str())) data-return-estimate=(matches!(part.rate, timada_invoicing::returns::PeriodRate::Estimate(_)))>
                                    <span class="tabular-nums">(format_signed_amount_fr(part.base_cents, &part.currency)) " excluding VAT, " (format_signed_amount_fr(part.vat_cents, &part.currency)) " of VAT. "</span>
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
                                    (country_name(&row.country)) ", " (format_rate_fr(row.rate_bps.max(0) as u32)) ": "
                                    (format_signed_amount_fr(row.base_cents, &row.currency)) " excluding VAT, " (format_signed_amount_fr(row.vat_cents, &row.currency)) " of VAT"
                                </li>
                            }
                        </ul>
                    </div>
                }
                if corrects {
                    <p class="mt-4 text-sm text-muted-foreground" data-ioss-corrections="">
                        "A negative figure is a correction of an earlier month: the credit notes issued this month for sales to that country declared before come to more than the month's sales there. The scheme takes it by country and by the period the sale was declared in: enter it among the return's corrections of earlier periods, not as a negative sale. The totals above count it."
                    </p>
                }
            )
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_period_is_a_calendar_month() {
        // 2026-12-26.
        let today = Month::of(1_798_243_200);
        assert_eq!(today.code(), "2026-12");
        assert_eq!(today.label(), "December 2026");
        let (from, to) = today.bounds();
        assert_eq!(civil_date(from as u64), (2026, 12, 1));
        assert_eq!(civil_date(to as u64), (2027, 1, 1));
        assert_eq!(today.moved(1).code(), "2027-01");
        assert_eq!(today.moved(1).label(), "January 2027");
        assert_eq!(today.moved(-12).code(), "2025-12");
        assert_eq!(Month::parse("2027-01"), Some(today.moved(1)));
        for unreadable in ["", "2026", "2026-13", "2026-00", "26-12", "2026-Q4"] {
            assert_eq!(Month::parse(unreadable), None, "{unreadable}");
        }
    }
}
