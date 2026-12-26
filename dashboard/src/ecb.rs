//! Reads the European Central Bank's daily euro reference rates, for a sale
//! priced in another currency than the euro: what it counts for against the
//! EU distance-sales threshold and the VAT in euros its invoice states (see
//! `timada_invoicing::rates`). The Bank publishes one file with the day's
//! rates and one with the last ninety days; this client reads the history
//! once, then the day's file when a day it has not seen is asked for, at most
//! once an hour, and answers from what it has. A day older than the ninety
//! (a sales report that goes back a year) has it read the Bank's whole
//! history, once.

use std::time::{Duration, Instant};

use openidconnect::reqwest;
use timada_invoicing::rates::{ExchangeRate, RateTable};
use tokio::sync::Mutex;

/// Where the Bank publishes its reference rates.
pub const ECB_RATES_URL: &str = "https://www.ecb.europa.eu/stats/eurofxref";
/// The day's rates, under [`ECB_RATES_URL`].
const DAILY_FILE: &str = "eurofxref-daily.xml";
/// The last ninety days' rates, under [`ECB_RATES_URL`].
const HISTORY_FILE: &str = "eurofxref-hist-90d.xml";
/// Every day's rates since 1999, under [`ECB_RATES_URL`]: some megabytes,
/// read only when a day older than the ninety is asked for.
const WHOLE_HISTORY_FILE: &str = "eurofxref-hist.xml";
/// How long a reading that lacks the day asked for stands before the file
/// is read again (the Bank publishes once a day, around 16:00 CET).
const REREAD_AFTER: Duration = Duration::from_secs(3600);

/// What the rates say of a currency on a day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateAnswer {
    /// The rate of the day, or of the last day published before it.
    Rate(ExchangeRate),
    /// The Bank publishes no euro rate for this currency.
    NoSuchCurrency,
    /// The rates could not be read (or are too old to stand for the day).
    Unavailable(String),
}

#[async_trait::async_trait]
pub trait EuroRates: Send + Sync {
    /// The euro rate of `currency` (ISO 4217) for `day` (`YYYY-MM-DD`).
    async fn rate_on(&self, currency: &str, day: &str) -> RateAnswer;
}

/// A fixed table answers as it stands: the tests' source.
#[async_trait::async_trait]
impl EuroRates for RateTable {
    async fn rate_on(&self, currency: &str, day: &str) -> RateAnswer {
        answer_from(self, currency, day)
    }
}

/// What a table says of a currency on a day.
fn answer_from(table: &RateTable, currency: &str, day: &str) -> RateAnswer {
    match table.rate_on(currency, day) {
        Some(rate) => RateAnswer::Rate(rate),
        None if table.is_empty() => RateAnswer::Unavailable("no rates read yet".to_owned()),
        None if !table.knows(currency) => RateAnswer::NoSuchCurrency,
        None => RateAnswer::Unavailable(format!(
            "no rate of {currency} for {day}; the last day read is {}",
            table.latest_day().unwrap_or("none")
        )),
    }
}

/// One unit of a currency against itself, in millionths.
pub const SAME: u64 = 1_000_000;

/// How much of one currency another is worth on a day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cross {
    /// Units of the second currency for one of the first, in millionths.
    pub micros: u64,
    /// The day the rates were published; empty between a currency and
    /// itself.
    pub day: String,
}

impl Cross {
    /// `cents` of the first currency in the second's minor units, rounded
    /// to the nearest, halves up.
    pub fn convert(&self, cents: u64) -> Option<u64> {
        let exact = u128::from(cents) * u128::from(self.micros);
        u64::try_from((exact + u128::from(SAME) / 2) / u128::from(SAME)).ok()
    }
}

/// Why two currencies have no rate between them.
#[derive(Debug, PartialEq, Eq)]
pub enum NoCross {
    /// The Bank publishes no rate for one of them: nothing to wait for.
    NoSuchCurrency(String),
    /// The rates could not be read: to try again.
    Unavailable(String),
}

/// How many euros of a day's reference rates one unit of `currency` is, as
/// its millionths per euro and the day published.
async fn per_euro(
    rates: &dyn EuroRates,
    currency: &str,
    day: &str,
) -> Result<(u64, String), NoCross> {
    if currency.eq_ignore_ascii_case(timada_invoicing::rates::EURO) {
        return Ok((SAME, String::new()));
    }
    match rates.rate_on(currency, day).await {
        RateAnswer::Rate(rate) => match rate.per_euro_micros() {
            Some(micros) if micros > 0 => Ok((micros, rate.date)),
            _ => Err(NoCross::Unavailable(format!(
                "the rate of {currency} does not read as a number"
            ))),
        },
        RateAnswer::NoSuchCurrency => Err(NoCross::NoSuchCurrency(currency.to_owned())),
        RateAnswer::Unavailable(reason) => Err(NoCross::Unavailable(reason)),
    }
}

/// What one unit of `from` is worth in `to` at the euro reference rates of
/// `day`, through the euro.
pub async fn cross(
    rates: &dyn EuroRates,
    from: &str,
    to: &str,
    day: &str,
) -> Result<Cross, NoCross> {
    if from.eq_ignore_ascii_case(to) {
        return Ok(Cross {
            micros: SAME,
            day: String::new(),
        });
    }
    let (from_micros, from_day) = per_euro(rates, from, day).await?;
    let (to_micros, to_day) = per_euro(rates, to, day).await?;
    let micros = (u128::from(to_micros) * u128::from(SAME) + u128::from(from_micros) / 2)
        / u128::from(from_micros);
    Ok(Cross {
        micros: u64::try_from(micros)
            .map_err(|_| NoCross::Unavailable("a rate out of range".to_owned()))?,
        day: if to_day.is_empty() { from_day } else { to_day },
    })
}

struct Cache {
    table: RateTable,
    /// When the Bank's files were last read, whatever came of it.
    read_at: Option<Instant>,
    /// Whether the whole history was read, and when it was last tried.
    whole: bool,
    whole_tried_at: Option<Instant>,
}

pub struct EcbClient {
    url: String,
    client: reqwest::Client,
    cache: Mutex<Cache>,
}

impl EcbClient {
    /// `url`: where the Bank's files are; the Bank's own address when
    /// `None`.
    pub fn new(url: Option<String>) -> Self {
        Self {
            url: url
                .unwrap_or_else(|| ECB_RATES_URL.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            cache: Mutex::new(Cache {
                table: RateTable::default(),
                read_at: None,
                whole: false,
                whole_tried_at: None,
            }),
        }
    }

    /// Reads one of the Bank's files into a table.
    async fn read(&self, file: &str) -> anyhow::Result<RateTable> {
        self.read_within(file, None).await
    }

    /// Reads a file of some megabytes: given longer than a day's.
    async fn read_slowly(&self, file: &str) -> anyhow::Result<RateTable> {
        self.read_within(file, Some(Duration::from_secs(60))).await
    }

    async fn read_within(&self, file: &str, within: Option<Duration>) -> anyhow::Result<RateTable> {
        let mut request = self.client.get(format!("{}/{file}", self.url));
        if let Some(within) = within {
            request = request.timeout(within);
        }
        let response = request.send().await?;
        if !response.status().is_success() {
            anyhow::bail!("HTTP {}", response.status());
        }
        let body = response.text().await?;
        RateTable::from_ecb_xml(&body)
    }
}

#[async_trait::async_trait]
impl EuroRates for EcbClient {
    async fn rate_on(&self, currency: &str, day: &str) -> RateAnswer {
        let mut cache = self.cache.lock().await;
        let stale = cache
            .read_at
            .is_none_or(|read_at| read_at.elapsed() >= REREAD_AFTER);
        if !cache.table.has_day(day) && stale {
            // The history the first time, then the day's file.
            let file = if cache.table.is_empty() {
                HISTORY_FILE
            } else {
                DAILY_FILE
            };
            cache.read_at = Some(Instant::now());
            match self.read(file).await {
                Ok(table) => {
                    tracing::debug!(file, latest = table.latest_day(), "euro rates read");
                    cache.table.merge(table);
                }
                Err(err) => {
                    tracing::warn!(file, %err, "the euro reference rates could not be read");
                    if cache.table.is_empty() {
                        return RateAnswer::Unavailable(err.to_string());
                    }
                }
            }
        }
        // A day before the ninety held: the whole history, once. Read
        // without holding the rates: the others answer meanwhile.
        let older = cache
            .table
            .earliest_day()
            .is_some_and(|earliest| day < earliest);
        let tried = cache
            .whole_tried_at
            .is_some_and(|tried_at| tried_at.elapsed() < REREAD_AFTER);
        if older && !cache.whole && !tried {
            cache.whole_tried_at = Some(Instant::now());
            drop(cache);
            let read = self.read_slowly(WHOLE_HISTORY_FILE).await;
            cache = self.cache.lock().await;
            match read {
                Ok(mut table) => {
                    tracing::debug!(
                        earliest = table.earliest_day(),
                        "euro rates: whole history read"
                    );
                    // What was read since is the newer reading.
                    table.merge(std::mem::take(&mut cache.table));
                    cache.table = table;
                    cache.whole = true;
                }
                Err(err) => {
                    tracing::warn!(%err, "the euro rates' whole history could not be read");
                }
            }
        }
        answer_from(&cache.table, currency, day)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<Envelope><Cube>
        <Cube time='2026-10-14'><Cube currency='USD' rate='1.0850'/></Cube>
        <Cube time='2026-10-13'><Cube currency='USD' rate='1.0900'/><Cube currency='GBP' rate='0.86'/></Cube>
    </Cube></Envelope>"#;

    /// A fixed table is a rate source: the day's rate, the day before's for
    /// a day without one, and what it cannot say.
    #[tokio::test]
    async fn a_table_answers_as_a_rate_source() {
        let table = RateTable::from_ecb_xml(XML).unwrap();
        let source: &dyn EuroRates = &table;
        assert_eq!(
            source.rate_on("USD", "2026-10-14").await,
            RateAnswer::Rate(ExchangeRate::ecb("USD", "1.0850", "2026-10-14"))
        );
        assert_eq!(
            source.rate_on("GBP", "2026-10-15").await,
            RateAnswer::Rate(ExchangeRate::ecb("GBP", "0.86", "2026-10-13"))
        );
        assert_eq!(
            source.rate_on("AED", "2026-10-14").await,
            RateAnswer::NoSuchCurrency
        );
        assert!(matches!(
            source.rate_on("USD", "2026-11-14").await,
            RateAnswer::Unavailable(_)
        ));
        assert!(matches!(
            EuroRates::rate_on(&RateTable::default(), "USD", "2026-10-14").await,
            RateAnswer::Unavailable(_)
        ));
    }

    /// The Bank's files as a server on this machine gives them: the last
    /// days, and the whole history with an older one. Then how many times
    /// each file was asked for.
    async fn bank() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        const WHOLE: &str = r#"<Envelope><Cube>
            <Cube time='2026-10-14'><Cube currency='USD' rate='1.0850'/></Cube>
            <Cube time='2025-03-03'><Cube currency='USD' rate='1.2000'/></Cube>
        </Cube></Envelope>"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/rates", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = vec![0u8; 2048];
                let n = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]).into_owned();
                let file = request
                    .split_whitespace()
                    .nth(1)
                    .and_then(|path| path.rsplit('/').next())
                    .unwrap_or("")
                    .to_owned();
                let body = if file == WHOLE_HISTORY_FILE {
                    WHOLE
                } else {
                    XML
                };
                seen.lock().unwrap().push(file);
                let answer = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        (url, asked)
    }

    /// A day older than the ninety has the whole history read, once; the
    /// days read before stay.
    #[tokio::test]
    async fn an_older_day_is_answered_from_the_whole_history() {
        let (url, asked) = bank().await;
        let client = EcbClient::new(Some(url));
        assert_eq!(
            client.rate_on("USD", "2026-10-14").await,
            RateAnswer::Rate(ExchangeRate::ecb("USD", "1.0850", "2026-10-14"))
        );
        assert_eq!(*asked.lock().unwrap(), vec![HISTORY_FILE.to_owned()]);
        // Before the first day held.
        assert_eq!(
            client.rate_on("USD", "2025-03-04").await,
            RateAnswer::Rate(ExchangeRate::ecb("USD", "1.2000", "2025-03-03"))
        );
        // A pound of the ninety days is still there.
        assert_eq!(
            client.rate_on("GBP", "2026-10-13").await,
            RateAnswer::Rate(ExchangeRate::ecb("GBP", "0.86", "2026-10-13"))
        );
        // Older still: not read again.
        assert!(matches!(
            client.rate_on("USD", "2024-01-01").await,
            RateAnswer::Unavailable(_)
        ));
        let whole = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|file| *file == WHOLE_HISTORY_FILE)
            .count();
        assert_eq!(whole, 1);
    }

    /// Nothing listens there: the client says so and never panics.
    #[tokio::test]
    async fn an_unreachable_bank_is_unavailable() {
        let client = EcbClient::new(Some("http://127.0.0.1:9/rates".to_owned()));
        assert!(matches!(
            client.rate_on("USD", "2026-10-14").await,
            RateAnswer::Unavailable(_)
        ));
    }
}
