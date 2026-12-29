//! `/companies/{company_id}/uk-vat-return`: what the company declares on
//! its United Kingdom VAT return for three months: that VAT charged on the
//! parcels to Great Britain worth 135 £ or less by every tenant of it, by
//! rate, in pounds, credit notes deducted. From the shared read model.
//!
//! HMRC gives a company the months its quarters end in, so a period is
//! named by its last month (`2026-12` is October to December 2026) and
//! moves by three months, or by one for a company whose quarters end in
//! other months than the page first shows.

use timada_core::civil::{civil_date, unix_of_date};
use timada_invoicing::rates::POUND;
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
use crate::ui::{LINK, Shell, document, fact, facts, page_header, section_card};

#[topcoat::router::query_params(error = bad_request)]
struct ReturnQuery {
    /// The last month of the three, `2026-12`; the calendar quarter of
    /// today when absent or unreadable.
    ending: Option<String>,
}

#[derive(serde::Serialize)]
struct ReturnLink {
    ending: String,
}

/// Three months that end with a month.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Period {
    /// Months since year 0 of the last one (`year × 12 + month − 1`).
    last: i64,
}

impl Period {
    /// The calendar quarter `at` (Unix seconds) falls in.
    fn calendar_quarter(at: u64) -> Self {
        let (year, month, _) = civil_date(at);
        Self {
            last: year * 12 + i64::from(month.div_ceil(3) * 3) - 1,
        }
    }

    /// `2026-12`; `None` for anything else.
    fn parse(ending: &str) -> Option<Self> {
        let (year, month) = ending.split_once('-')?;
        let year: i64 = year
            .parse()
            .ok()
            .filter(|year| (2000..=9999).contains(year))?;
        let month: i64 = month
            .parse()
            .ok()
            .filter(|month| (1..=12).contains(month))?;
        Some(Self {
            last: year * 12 + month - 1,
        })
    }

    fn moved(self, months: i64) -> Self {
        Self {
            last: self.last + months,
        }
    }

    /// `2026-12`.
    fn ending(self) -> String {
        format!(
            "{}-{:02}",
            self.last.div_euclid(12),
            self.last.rem_euclid(12) + 1
        )
    }

    /// Unix seconds of the first day of the month `months` after its last.
    fn start_of(self, months: i64) -> i64 {
        let month = self.last + months;
        unix_of_date(month.div_euclid(12), month.rem_euclid(12) as u32 + 1, 1).unwrap_or_default()
    }

    /// `[from, to)` in Unix seconds.
    fn bounds(self) -> (i64, i64) {
        (self.start_of(-2), self.start_of(1))
    }

    /// `October to December 2026`, `December 2026 to February 2027`.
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
        let name = |month: i64| MONTHS[month.rem_euclid(12) as usize];
        let (first, last) = (self.last - 2, self.last);
        let (first_year, last_year) = (first.div_euclid(12), last.div_euclid(12));
        if first_year == last_year {
            format!("{} to {} {last_year}", name(first), name(last))
        } else {
            format!("{} {first_year} to {} {last_year}", name(first), name(last))
        }
    }
}

#[page]
pub async fn uk_vat_return(cx: &Cx) -> Result<impl View> {
    let (company, _) = require_owned(cx).await?;
    let query = query_params::<ReturnQuery>(cx)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let period = query
        .ending
        .as_deref()
        .and_then(Period::parse)
        .unwrap_or_else(|| Period::calendar_quarter(now));
    let (from, to) = period.bounds();
    let rows = timada_invoicing::uk_vat_return(context::<Db>(cx), &company.id, from, to)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // Signed: three months whose credit notes come to more than their
    // sales at a rate are written as what they are.
    let pounds = |pence: i64| format_signed_amount_fr(pence, POUND);
    let corrects = rows
        .iter()
        .any(|row| row.base_pence < 0 || row.vat_pence < 0);
    let sales: i64 = rows.iter().map(|row| row.base_pence).sum();
    let vat: i64 = rows.iter().map(|row| row.vat_pence).sum();
    let id = company.id.clone();
    let link = |period: Period| {
        href!(uk_vat_return, company_id: id.clone())
            .query(ReturnLink {
                ending: period.ending(),
            })
            .resolve(cx)
    };
    let previous = link(period.moved(-3));
    let next = link(period.moved(3));
    let earlier = link(period.moved(-1));
    let later = link(period.moved(1));
    let name = company.name().to_owned();
    let label = period.label();
    let title = format!("United Kingdom VAT, {label} · {name}");
    let listens = href!(super::live::live, company_id: company.id.clone()).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::page("companies").follows("invoicing").listens(&listens),
            page_header(
                title: "United Kingdom VAT return",
                subtitle: Some(&name),
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(href!(super::index, company_id: company.id.clone()))>"Back to " (&name)</a>
            )
            if company.uk_vat_number.is_none() {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-6" data-uk-vat-unregistered="" },
                    alert_description(
                        "The company has no United Kingdom VAT number: its sales to Great Britain are invoiced as exports, and nothing is counted here. Enter the number on the company's page once it is registered with HMRC."
                    )
                )
            }
            section_card(
                description: Some("Sales of every tenant of the company delivered to Great Britain in parcels worth 135 £ or less, under the United Kingdom's VAT, as invoiced in the three months (UTC), credit notes deducted, in pounds. Sales to Northern Ireland are on the One-Stop Shop return."),
                <nav class="mb-2 flex flex-wrap items-center gap-3 text-sm" aria-label="Periods">
                    <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(previous)>"Previous three months"</a>
                    <strong class="px-2 text-base" data-uk-vat-period=(period.ending())>(&label)</strong>
                    <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(next)>"Next three months"</a>
                </nav>
                <p class="mb-4 text-sm text-muted-foreground">
                    "Your quarters end in another month? Move the period "
                    <a class=(LINK) href=(earlier)>"a month earlier"</a>
                    " or "
                    <a class=(LINK) href=(later)>"a month later"</a>
                    "."
                </p>
                <div class="mb-6">
                    facts(
                        fact(
                            term: "VAT due on sales (box 1)",
                            attrs: attributes! { class="tabular-nums font-semibold" data-uk-vat-due=(vat) },
                            (pounds(vat))
                        )
                        fact(
                            term: "Sales excluding VAT (box 6)",
                            attrs: attributes! { class="tabular-nums" data-uk-vat-sales=(sales) },
                            (pounds(sales))
                        )
                    )
                </div>
                table(
                    table_header(
                        table_row(
                            table_head("Rate")
                            table_head(attrs: attributes! { class="text-right" }, "Sales excluding VAT")
                            table_head(attrs: attributes! { class="text-right" }, "VAT")
                        )
                    )
                    table_body(
                        if rows.is_empty() {
                            table_row(
                                table_cell(attrs: attributes! { colspan="3" class="text-muted-foreground" data-uk-vat-empty="" }, "Nothing to declare for these three months.")
                            )
                        }
                        for row in &rows {
                            table_row(
                                attrs: attributes! { data-uk-vat-row=(row.rate_bps) },
                                table_cell(
                                    (format_rate_fr(row.rate_bps.max(0) as u32))
                                    if row.base_pence < 0 || row.vat_pence < 0 {
                                        <span class="ml-2 text-xs text-muted-foreground" data-uk-vat-correction="">"correction"</span>
                                    }
                                )
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (pounds(row.base_pence)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (pounds(row.vat_pence)))
                            )
                        }
                    )
                )
                if corrects {
                    <p class="mt-4 text-sm text-muted-foreground" data-uk-vat-corrections="">
                        "A negative figure is a correction of an earlier period: the credit notes issued in these three months for sales declared before come to more than the period's sales at that rate. A VAT return takes a credit note in the period it is issued in, so the boxes above count it; a box may be negative."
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
    fn a_period_is_three_months_named_by_its_last() {
        // 2026-12-26.
        let today = Period::calendar_quarter(1_798_243_200);
        assert_eq!(today.ending(), "2026-12");
        assert_eq!(today.label(), "October to December 2026");
        let (from, to) = today.bounds();
        assert_eq!(civil_date(from as u64), (2026, 10, 1));
        assert_eq!(civil_date(to as u64), (2027, 1, 1));
        assert_eq!(today.moved(3).ending(), "2027-03");
        assert_eq!(today.moved(-3).ending(), "2026-09");
        // A company whose quarters end in February, May, August, November.
        let staggered = today.moved(2);
        assert_eq!(staggered.ending(), "2027-02");
        assert_eq!(staggered.label(), "December 2026 to February 2027");
        let (from, to) = staggered.bounds();
        assert_eq!(civil_date(from as u64), (2026, 12, 1));
        assert_eq!(civil_date(to as u64), (2027, 3, 1));
        assert_eq!(Period::parse("2027-02"), Some(staggered));
        for unreadable in ["", "2026", "2026-13", "2026-00", "26-12", "2026-Q4"] {
            assert_eq!(Period::parse(unreadable), None, "{unreadable}");
        }
    }
}
