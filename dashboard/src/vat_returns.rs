//! The returns to the One-Stop Shop and to the Import One-Stop Shop, in
//! the euros they are declared in (#1095): what a company's pages show.
//!
//! The read models sum a period in each document's own currency; the rate
//! of the period's last day turns each currency
//! ([`crate::ecb::period_rate`], [`timada_invoicing::returns`]). The pages
//! say which rate and which day, and when a figure is still an estimate.

use timada_core::civil::format_date;
use timada_invoicing::returns::{Declared, InCurrency, PeriodRate, Sold, currencies_of, declared};

use crate::ecb::{EuroRates, period_rates};

/// A period's return in euros, and the day its rates are the ones of.
pub struct Return {
    pub declared: Declared,
    /// The period's last day, `YYYY-MM-DD`.
    pub last_day: String,
}

/// `sold` over `[from, to)` (Unix seconds, whole UTC days) as its return
/// declares it at `now`: each other currency at the rate of the period's
/// last day.
pub async fn declared_at(
    rates: &dyn EuroRates,
    sold: Vec<Sold>,
    (from, to): (i64, i64),
    now: u64,
) -> Return {
    let last_day = format_date((to - 1).max(from).max(0) as u64);
    let today = format_date(now);
    let read = period_rates(rates, &currencies_of(&sold), &last_day, &today).await;
    Return {
        declared: declared(sold, &read),
        last_day,
    }
}

/// What a page says of the rate `part` is turned at, for a period whose
/// last day is `last_day`.
pub fn rate_said(part: &InCurrency, last_day: &str) -> String {
    let currency = &part.currency;
    match &part.rate {
        PeriodRate::Closing(rate) if rate.date == last_day => format!(
            "1 € = {} {currency}, the European Central Bank's reference rate of {}, the period's last day.",
            rate.per_euro, rate.date
        ),
        PeriodRate::Closing(rate) => format!(
            "1 € = {} {currency}, the European Central Bank's reference rate of {}: none was published on {last_day}, the period's last day, and the next one stands for it.",
            rate.per_euro, rate.date
        ),
        PeriodRate::Estimate(rate) => format!(
            "1 € = {} {currency}, the last rate known ({}). An estimate: the return is declared at the rate of {last_day}, which is not published yet.",
            rate.per_euro, rate.date
        ),
        PeriodRate::Unread => format!(
            "No rate of {currency} could be read for {last_day}: what was sold in it is not in the figures in euros, and is listed apart."
        ),
    }
}

#[cfg(test)]
mod tests {
    use timada_invoicing::rates::{ExchangeRate, RateTable};

    use super::*;

    fn sold(currency: &str, base: i64, vat: i64) -> Sold {
        Sold {
            country: "SE".into(),
            rate_bps: 2500,
            currency: currency.into(),
            base_cents: base,
            vat_cents: vat,
        }
    }

    /// 2026-12-01 and 2027-01-01, UTC.
    const DECEMBER: (i64, i64) = (1_796_083_200, 1_798_761_600);

    #[tokio::test]
    async fn a_month_is_declared_at_the_rate_of_its_last_day() {
        let mut table = RateTable::default();
        table.insert("2026-12-03", "SEK", "10.0000");
        table.insert("2026-12-31", "SEK", "11.0000");
        // Asked in January: the 31st's, whatever the invoices of the 3rd
        // stated their own euros at.
        let january = DECEMBER.1 as u64 + 10 * 86_400;
        let said = declared_at(
            &table,
            vec![sold("SEK", 110_000, 27_500), sold("EUR", 1_000, 250)],
            DECEMBER,
            january,
        )
        .await;
        assert_eq!(said.last_day, "2026-12-31");
        assert_eq!(said.declared.lines.len(), 1);
        assert_eq!(said.declared.base_eur_cents(), 10_000 + 1_000);
        assert_eq!(said.declared.vat_eur_cents(), 2_500 + 250);
        assert!(!said.declared.estimated());
        assert_eq!(
            rate_said(&said.declared.currencies[0], &said.last_day),
            "1 € = 11.0000 SEK, the European Central Bank's reference rate of 2026-12-31, the period's last day."
        );

        // Asked on the 5th of December: at the last rate known, and said
        // to be an estimate.
        let early = DECEMBER.0 as u64 + 4 * 86_400;
        let said = declared_at(&table, vec![sold("SEK", 110_000, 27_500)], DECEMBER, early).await;
        assert_eq!(said.declared.base_eur_cents(), 11_000);
        assert!(said.declared.estimated());
        assert!(
            rate_said(&said.declared.currencies[0], &said.last_day)
                .contains("the last rate known (2026-12-03). An estimate")
        );
    }

    #[tokio::test]
    async fn what_no_rate_turns_is_listed_apart() {
        let table = RateTable::default();
        let said = declared_at(
            &table,
            vec![sold("SEK", 110_000, 27_500), sold("EUR", 1_000, 250)],
            DECEMBER,
            DECEMBER.1 as u64 + 86_400,
        )
        .await;
        assert_eq!(said.declared.base_eur_cents(), 1_000);
        assert_eq!(said.declared.unturned.len(), 1);
        assert!(
            rate_said(&said.declared.currencies[0], &said.last_day)
                .starts_with("No rate of SEK could be read for 2026-12-31")
        );
        // The rate of a later day standing for a last day without one.
        let part = InCurrency {
            currency: "SEK".into(),
            base_cents: 0,
            vat_cents: 0,
            rate: PeriodRate::Closing(ExchangeRate::ecb("SEK", "11.3000", "2027-01-04")),
        };
        assert!(rate_said(&part, "2026-12-31").contains("none was published on 2026-12-31"));
    }
}
