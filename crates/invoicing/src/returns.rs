//! What a return to the One-Stop Shop or to the Import One-Stop Shop
//! declares, in euros, from what was sold in each currency (#1095).
//!
//! Both schemes are declared in euros, and ask for one rate a currency: the
//! European Central Bank's of the last day of the period, or of the next
//! day one was published (directive 2006/112/EC, art. 369h for the One-Stop
//! Shop, art. 369u for the import scheme). Not the rate each invoice
//! states its own VAT in euros at, which is the one of the day it was
//! issued (art. 91): a krona sold on the 3rd and one sold on the 28th are
//! declared at the same rate.
//!
//! So a return is summed in each document's own currency
//! ([`oss_return`](crate::oss_return), [`ioss_return`](crate::ioss_return))
//! and turned here, once the rates of the period are known
//! ([`PeriodRate`]). Reading the rates is the caller's: this module only
//! counts.

use std::collections::BTreeMap;

use crate::rates::{EURO, ExchangeRate};
use crate::{IossRow, OssRow};

/// The sales of a period taxed in a country at a rate, in one currency,
/// credit notes deducted: negative when they come to more than the sales.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sold {
    pub country: String,
    pub rate_bps: i64,
    pub currency: String,
    pub base_cents: i64,
    pub vat_cents: i64,
}

impl From<OssRow> for Sold {
    fn from(row: OssRow) -> Self {
        Self {
            country: row.country,
            rate_bps: row.rate_bps,
            currency: row.currency,
            base_cents: row.base_cents,
            vat_cents: row.vat_cents,
        }
    }
}

impl From<IossRow> for Sold {
    fn from(row: IossRow) -> Self {
        Self {
            country: row.country,
            rate_bps: row.rate_bps,
            currency: row.currency,
            base_cents: row.base_cents,
            vat_cents: row.vat_cents,
        }
    }
}

/// The rate a period's sales in a currency are declared at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeriodRate {
    /// The one the scheme asks for: published for the period's last day,
    /// or the next day one was.
    Closing(ExchangeRate),
    /// The last one known, while the period's own is not published yet:
    /// what the return would come to today.
    Estimate(ExchangeRate),
    /// None could be read (the source did not answer, or publishes none
    /// for the currency): the sales in it are not turned.
    Unread,
}

impl PeriodRate {
    pub fn rate(&self) -> Option<&ExchangeRate> {
        match self {
            Self::Closing(rate) | Self::Estimate(rate) => Some(rate),
            Self::Unread => None,
        }
    }
}

/// One line of a return: a country and a rate, in euro cents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub country: String,
    pub rate_bps: i64,
    pub base_eur_cents: i64,
    pub vat_eur_cents: i64,
}

/// What a period's sales in one other currency than the euro come to,
/// before they are turned, and the rate they are turned at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InCurrency {
    pub currency: String,
    pub base_cents: i64,
    pub vat_cents: i64,
    pub rate: PeriodRate,
}

/// A return in euros.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declared {
    /// By country, then rate (highest first): what was sold in euros and
    /// what was turned into them, together.
    pub lines: Vec<Line>,
    /// The other currencies sold in, by their letters.
    pub currencies: Vec<InCurrency>,
    /// What could not be turned for want of a rate, as it was summed: not
    /// in `lines`.
    pub unturned: Vec<Sold>,
}

impl Declared {
    /// Whether a figure is what the return would come to today rather than
    /// what it will: a rate is an estimate.
    pub fn estimated(&self) -> bool {
        self.currencies
            .iter()
            .any(|part| matches!(part.rate, PeriodRate::Estimate(_)))
    }

    pub fn base_eur_cents(&self) -> i64 {
        self.lines.iter().map(|line| line.base_eur_cents).sum()
    }

    pub fn vat_eur_cents(&self) -> i64 {
        self.lines.iter().map(|line| line.vat_eur_cents).sum()
    }
}

/// The other currencies than the euro among `sold`, once each, by their
/// letters: the ones a period's rate is asked for.
pub fn currencies_of(sold: &[Sold]) -> Vec<String> {
    let mut currencies: Vec<String> = sold
        .iter()
        .map(|row| row.currency.to_ascii_uppercase())
        .filter(|currency| currency != EURO)
        .collect();
    currencies.sort();
    currencies.dedup();
    currencies
}

/// `cents` of the rate's currency in euro cents, the sign kept: a
/// correction is turned as a sale is.
fn turned(rate: &ExchangeRate, cents: i64) -> Option<i64> {
    let euros = i64::try_from(rate.to_euro_cents(cents.unsigned_abs())?).ok()?;
    Some(if cents < 0 { -euros } else { euros })
}

/// `sold` as its return declares it, each currency at its rate of the
/// period (`rates`, by currency in capitals; one missing is
/// [`PeriodRate::Unread`]). Each line of a currency is turned alone, then
/// the lines of a country and a rate are added: a return is filed by
/// country and rate, so that is where a cent is rounded.
pub fn declared(sold: Vec<Sold>, rates: &BTreeMap<String, PeriodRate>) -> Declared {
    let mut lines: BTreeMap<(String, std::cmp::Reverse<i64>), (i64, i64)> = BTreeMap::new();
    let mut parts: BTreeMap<String, InCurrency> = BTreeMap::new();
    let mut unturned = Vec::new();
    for row in sold {
        let currency = row.currency.to_ascii_uppercase();
        let (base, vat) = if currency == EURO {
            (row.base_cents, row.vat_cents)
        } else {
            let rate = rates.get(&currency).cloned().unwrap_or(PeriodRate::Unread);
            let part = parts.entry(currency.clone()).or_insert_with(|| InCurrency {
                currency: currency.clone(),
                base_cents: 0,
                vat_cents: 0,
                rate: rate.clone(),
            });
            part.base_cents += row.base_cents;
            part.vat_cents += row.vat_cents;
            let euros = rate
                .rate()
                .filter(|rate| rate.converts(&currency))
                .and_then(|rate| turned(rate, row.base_cents).zip(turned(rate, row.vat_cents)));
            match euros {
                Some(euros) => euros,
                None => {
                    // A rate that does not read turns nothing.
                    part.rate = PeriodRate::Unread;
                    unturned.push(row);
                    continue;
                }
            }
        };
        let line = lines
            .entry((row.country, std::cmp::Reverse(row.rate_bps)))
            .or_default();
        line.0 += base;
        line.1 += vat;
    }
    Declared {
        lines: lines
            .into_iter()
            .map(|((country, rate_bps), (base, vat))| Line {
                country,
                rate_bps: rate_bps.0,
                base_eur_cents: base,
                vat_eur_cents: vat,
            })
            .collect(),
        currencies: parts.into_values().collect(),
        unturned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sold(country: &str, rate_bps: i64, currency: &str, base: i64, vat: i64) -> Sold {
        Sold {
            country: country.into(),
            rate_bps,
            currency: currency.into(),
            base_cents: base,
            vat_cents: vat,
        }
    }

    fn rates(of: &[(&str, PeriodRate)]) -> BTreeMap<String, PeriodRate> {
        of.iter()
            .map(|(currency, rate)| ((*currency).to_owned(), rate.clone()))
            .collect()
    }

    #[test]
    fn each_currency_is_declared_at_the_rate_of_the_period() {
        // 11.00 kronor a euro on the month's last day, whatever each
        // invoice stated its VAT in euros at.
        let krona = PeriodRate::Closing(ExchangeRate::ecb("SEK", "11.0000", "2026-12-31"));
        let said = declared(
            vec![
                sold("SE", 2500, "SEK", 110_000, 27_500),
                sold("SE", 2500, "EUR", 10_000, 2_500),
                sold("SE", 1200, "SEK", 22_000, 2_640),
                sold("DE", 1900, "EUR", 5_000, 950),
            ],
            &rates(&[("SEK", krona.clone())]),
        );
        assert_eq!(
            said.lines,
            vec![
                Line {
                    country: "DE".into(),
                    rate_bps: 1900,
                    base_eur_cents: 5_000,
                    vat_eur_cents: 950
                },
                Line {
                    country: "SE".into(),
                    rate_bps: 2500,
                    base_eur_cents: 10_000 + 10_000,
                    vat_eur_cents: 2_500 + 2_500
                },
                Line {
                    country: "SE".into(),
                    rate_bps: 1200,
                    base_eur_cents: 2_000,
                    vat_eur_cents: 240
                },
            ]
        );
        assert_eq!(
            said.currencies,
            vec![InCurrency {
                currency: "SEK".into(),
                base_cents: 132_000,
                vat_cents: 30_140,
                rate: krona,
            }]
        );
        assert!(said.unturned.is_empty());
        assert!(!said.estimated());
        assert_eq!(said.base_eur_cents(), 27_000);
        assert_eq!(said.vat_eur_cents(), 950 + 5_000 + 240);
    }

    #[test]
    fn a_correction_is_turned_with_its_sign() {
        let zloty = PeriodRate::Estimate(ExchangeRate::ecb("PLN", "4.0000", "2026-12-14"));
        let said = declared(
            vec![sold("PL", 2300, "PLN", -4_000, -920)],
            &rates(&[("PLN", zloty)]),
        );
        assert_eq!(said.lines[0].base_eur_cents, -1_000);
        assert_eq!(said.lines[0].vat_eur_cents, -230);
        assert!(said.estimated());
    }

    #[test]
    fn a_currency_without_a_rate_is_left_out_and_said() {
        let said = declared(
            vec![
                sold("SE", 2500, "SEK", 110_000, 27_500),
                sold("SE", 2500, "EUR", 10_000, 2_500),
                sold("CH", 810, "chf", 1_000, 81),
            ],
            // One never asked for, one that reads as no number.
            &rates(&[(
                "CHF",
                PeriodRate::Closing(ExchangeRate::ecb("CHF", "none", "2026-12-31")),
            )]),
        );
        assert_eq!(said.lines.len(), 1);
        assert_eq!(said.lines[0].base_eur_cents, 10_000);
        assert_eq!(said.unturned.len(), 2);
        assert!(
            said.currencies
                .iter()
                .all(|part| part.rate == PeriodRate::Unread)
        );
        assert_eq!(
            currencies_of(&said.unturned),
            vec!["CHF".to_owned(), "SEK".to_owned()]
        );
    }
}
