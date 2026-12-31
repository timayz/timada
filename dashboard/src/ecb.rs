//! Reads the European Central Bank's daily euro reference rates, for a sale
//! priced in another currency than the euro: what it counts for against the
//! EU distance-sales threshold and the VAT in euros its invoice states (see
//! `timada_invoicing::rates`). The Bank publishes one file with the day's
//! rates and one with the last ninety days; this client reads the history
//! once, then the day's file when a day later than the ones it holds is
//! asked for, at most once an hour, and answers from what it has. A day
//! older than the ninety (a sales report that goes back a year) has it read
//! the Bank's whole history, once.
//!
//! The day's file says one day. A process that asked on 1 December and
//! next on 20 December would hold 18 December alone of the days in
//! between, and a report over the month would count a week of sales at
//! the rate of 30 November and leave the rest out (#1128). So the client
//! keeps which days it holds without a gap ([`Cache::held`]): a day's file
//! that does not follow them has the ninety days read again, and what
//! those do not reach back to is the whole history's, when a day of it is
//! asked for.
//!
//! While nothing is held, a read that failed is tried again after a
//! minute, not an hour: the sagas that price in another currency wait on
//! it for every shop.

use std::time::{Duration, Instant};

use openidconnect::reqwest;
use timada_invoicing::rates::{ExchangeRate, RateTable};
use timada_invoicing::returns::PeriodRate;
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
/// How long a read that failed stands while no rate is held at all: every
/// answer is "unavailable" until one succeeds.
const RETRY_EMPTY_AFTER: Duration = Duration::from_secs(60);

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

/// The rate a return to the One-Stop Shop or to the Import One-Stop Shop
/// declares `currency` at, for a period whose last day is `last_day`, asked
/// on `today` (both `YYYY-MM-DD`): the one published for that day, or for
/// the next day one was (directive 2006/112/EC, art. 369h and 369u; #1095).
///
/// A day's own answer is the last rate published on or before it, so the
/// days from the last one on are asked in turn until one says a rate of
/// its own day: the Bank is never silent longer than
/// [`RATE_MAX_AGE_DAYS`](timada_invoicing::rates::RATE_MAX_AGE_DAYS). While
/// none is out yet (the period is not over, or its last day's rate is
/// published tomorrow), the last one known stands in, as an estimate.
pub async fn period_rate(
    rates: &dyn EuroRates,
    currency: &str,
    last_day: &str,
    today: &str,
) -> PeriodRate {
    let mut day = last_day.to_owned();
    for _ in 0..=timada_invoicing::rates::RATE_MAX_AGE_DAYS {
        if day.as_str() > today {
            // Not published yet: what the return would come to today.
            return match rates.rate_on(currency, today).await {
                RateAnswer::Rate(rate) => PeriodRate::Estimate(rate),
                RateAnswer::NoSuchCurrency | RateAnswer::Unavailable(_) => PeriodRate::Unread,
            };
        }
        match rates.rate_on(currency, &day).await {
            RateAnswer::Rate(rate) if rate.date.as_str() >= last_day => {
                return PeriodRate::Closing(rate);
            }
            RateAnswer::NoSuchCurrency => return PeriodRate::Unread,
            RateAnswer::Rate(_) | RateAnswer::Unavailable(_) => {}
        }
        let Some(next) = day_after(&day) else {
            return PeriodRate::Unread;
        };
        day = next;
    }
    // A week of days past the period, and none the source has a rate of:
    // it cannot say.
    PeriodRate::Unread
}

/// [`period_rate`] for each of `currencies`, by its letters in capitals.
pub async fn period_rates(
    rates: &dyn EuroRates,
    currencies: &[String],
    last_day: &str,
    today: &str,
) -> std::collections::BTreeMap<String, PeriodRate> {
    let mut read = std::collections::BTreeMap::new();
    for currency in currencies {
        let currency = currency.to_ascii_uppercase();
        let rate = period_rate(rates, &currency, last_day, today).await;
        read.insert(currency, rate);
    }
    read
}

struct Cache {
    table: RateTable,
    /// The days held without a gap, the first and the last: every day the
    /// Bank published between them is in the table. A history file read
    /// gives its own span; a day's file adds its day when it follows.
    /// Days of the table outside it (an earlier span a long silence cut
    /// off, a day's file whose history could not be read) are answered
    /// from, and what lies between is read when asked for.
    held: Option<(String, String)>,
    /// When the Bank's files were last read, whatever came of it.
    read_at: Option<Instant>,
    /// Whether the whole history was read since the days held were last
    /// cut off from the older ones, and when it was last tried.
    whole: bool,
    whole_tried_at: Option<Instant>,
}

/// The day after `day` (`YYYY-MM-DD`); `None` for what is no day.
fn day_after(day: &str) -> Option<String> {
    let at = timada_core::civil::parse_date(day)?;
    Some(timada_core::civil::format_date(at + 86_400))
}

impl Cache {
    /// Whether `day` is later than every day held without a gap: only a
    /// read can say what it was worth.
    fn is_ahead(&self, day: &str) -> bool {
        self.held
            .as_ref()
            .is_none_or(|(_, last)| day > last.as_str())
    }

    /// Whether `day` is before the days held without a gap.
    fn is_behind(&self, day: &str) -> bool {
        self.held
            .as_ref()
            .is_some_and(|(first, _)| day < first.as_str())
    }

    /// Takes a history file in: its days are held without a gap, with the
    /// ones held before when they reach it.
    fn take_history(&mut self, history: RateTable) {
        let span = history
            .earliest_day()
            .zip(history.latest_day())
            .map(|(first, last)| (first.to_owned(), last.to_owned()));
        self.table.merge(history);
        let Some((first, last)) = span else {
            return;
        };
        self.held = Some(match self.held.take() {
            // They touch: one span.
            Some((before, until)) if first <= until && last >= before => {
                (first.min(before), last.max(until))
            }
            // Cut off from the ones held before: what lies between is
            // the whole history's to say, when a day of it is asked for.
            Some((_, until)) if first > until => {
                self.whole = false;
                (first, last)
            }
            Some(held) => held,
            None => (first, last),
        });
    }

    /// Takes a day's file in. Whether its day follows the days held: the
    /// same one again, or the one after the last. The Bank publishes
    /// nothing on a day its markets are closed, so a Monday's does not
    /// follow a Friday's here, and the ninety days are read to be sure:
    /// one read more a week.
    fn take_day(&mut self, day: RateTable) -> bool {
        let latest = day.latest_day().map(str::to_owned);
        self.table.merge(day);
        let (Some(latest), Some((_, last))) = (latest, self.held.as_mut()) else {
            return false;
        };
        if latest <= *last {
            return true;
        }
        if day_after(last).as_deref() == Some(latest.as_str()) {
            *last = latest;
            return true;
        }
        false
    }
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
                held: None,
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
        // With nothing held every answer waits on a read: one that failed
        // is tried again soon.
        let patience = if cache.table.is_empty() {
            RETRY_EMPTY_AFTER
        } else {
            REREAD_AFTER
        };
        let stale = cache
            .read_at
            .is_none_or(|read_at| read_at.elapsed() >= patience);
        if cache.is_ahead(day) && stale {
            cache.read_at = Some(Instant::now());
            // The history the first time, then the day's file; and the
            // history again when that day does not follow the ones held.
            let mut history = cache.held.is_none();
            if !history {
                match self.read(DAILY_FILE).await {
                    Ok(table) => {
                        tracing::debug!(
                            file = DAILY_FILE,
                            latest = table.latest_day(),
                            "euro rates read"
                        );
                        history = !cache.take_day(table);
                    }
                    Err(err) => {
                        tracing::warn!(file = DAILY_FILE, %err, "the euro reference rates could not be read");
                    }
                }
            }
            if history {
                match self.read(HISTORY_FILE).await {
                    Ok(table) => {
                        tracing::debug!(
                            file = HISTORY_FILE,
                            latest = table.latest_day(),
                            "euro rates read"
                        );
                        cache.take_history(table);
                    }
                    Err(err) => {
                        tracing::warn!(file = HISTORY_FILE, %err, "the euro reference rates could not be read");
                        if cache.table.is_empty() {
                            return RateAnswer::Unavailable(err.to_string());
                        }
                    }
                }
            }
        }
        // A day before the ones held without a gap: the whole history,
        // once. Read without holding the rates: the others answer
        // meanwhile.
        let older = cache.is_behind(day);
        let tried = cache
            .whole_tried_at
            .is_some_and(|tried_at| tried_at.elapsed() < REREAD_AFTER);
        if older && !cache.whole && !tried {
            cache.whole_tried_at = Some(Instant::now());
            drop(cache);
            let read = self.read_slowly(WHOLE_HISTORY_FILE).await;
            cache = self.cache.lock().await;
            match read {
                Ok(table) => {
                    tracing::debug!(
                        earliest = table.earliest_day(),
                        "euro rates: whole history read"
                    );
                    // What was read since is the newer reading.
                    let read = std::mem::take(&mut cache.table);
                    cache.take_history(table);
                    cache.table.merge(read);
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

    /// What a return declares a currency at: the rate of the period's
    /// last day, the next one published when that day had none, and the
    /// last one known while neither is out.
    #[tokio::test]
    async fn a_period_is_declared_at_the_rate_of_its_last_day() {
        let mut table = RateTable::default();
        // Thursday the 31st has none (the Bank is closed), nor the 1st nor
        // the weekend: Monday the 4th is the next.
        table.insert("2026-12-30", "SEK", "11.1000");
        table.insert("2027-01-04", "SEK", "11.3000");
        table.insert("2026-11-30", "SEK", "10.9000");
        let source: &dyn EuroRates = &table;
        let asked =
            async |last_day: &str, today: &str| period_rate(source, "SEK", last_day, today).await;
        // A month that ends on a day with a rate.
        assert_eq!(
            asked("2026-11-30", "2026-12-20").await,
            PeriodRate::Closing(ExchangeRate::ecb("SEK", "10.9000", "2026-11-30"))
        );
        // One that ends on a day without: the next published, not the last
        // before.
        assert_eq!(
            asked("2026-12-31", "2027-01-10").await,
            PeriodRate::Closing(ExchangeRate::ecb("SEK", "11.3000", "2027-01-04"))
        );
        // Asked before it is out, during the month or just after it: the
        // last known, as an estimate.
        assert_eq!(
            asked("2026-12-31", "2026-12-30").await,
            PeriodRate::Estimate(ExchangeRate::ecb("SEK", "11.1000", "2026-12-30"))
        );
        assert_eq!(
            asked("2026-12-31", "2027-01-02").await,
            PeriodRate::Estimate(ExchangeRate::ecb("SEK", "11.1000", "2026-12-30"))
        );
        // A currency the Bank does not publish, and a period the source
        // has nothing of.
        assert_eq!(
            period_rate(source, "AED", "2026-12-31", "2027-01-10").await,
            PeriodRate::Unread
        );
        assert_eq!(asked("2026-06-30", "2027-01-10").await, PeriodRate::Unread);
        let both = period_rates(
            source,
            &["sek".to_owned(), "AED".to_owned()],
            "2026-11-30",
            "2026-12-20",
        )
        .await;
        assert!(matches!(both["SEK"], PeriodRate::Closing(_)));
        assert_eq!(both["AED"], PeriodRate::Unread);
    }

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

    /// The Bank as a process that stays up for weeks finds it: `days` is
    /// what each file holds now, the day's file its first alone. Then the
    /// files asked for, and whether the Bank answers at all.
    struct Bank {
        url: String,
        days: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
        asked: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        up: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Bank {
        async fn start(days: Vec<&'static str>) -> Self {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let bank = Self {
                url: format!("http://{}/rates", listener.local_addr().unwrap()),
                days: std::sync::Arc::new(std::sync::Mutex::new(days)),
                asked: Default::default(),
                up: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            };
            let (days, asked, up) = (bank.days.clone(), bank.asked.clone(), bank.up.clone());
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
                    let held = days.lock().unwrap().clone();
                    // The day's file: the last day. The ninety days': all
                    // but the oldest, which only the whole history has.
                    let said: Vec<&str> = match file.as_str() {
                        DAILY_FILE => held.iter().take(1).copied().collect(),
                        HISTORY_FILE => held[..held.len() - 1].to_vec(),
                        _ => held,
                    };
                    asked.lock().unwrap().push(file);
                    let body = format!(
                        "<Envelope><Cube>{}</Cube></Envelope>",
                        said.iter()
                            .map(|day| format!(
                                "<Cube time='{day}'><Cube currency='USD' rate='1.1'/></Cube>"
                            ))
                            .collect::<String>()
                    );
                    let answer = if up.load(std::sync::atomic::Ordering::SeqCst) {
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    } else {
                        "HTTP/1.1 503 Down\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                            .to_owned()
                    };
                    let _ = socket.write_all(answer.as_bytes()).await;
                }
            });
            bank
        }

        /// The files asked for since the last look.
        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut *self.asked.lock().unwrap())
        }
    }

    /// As if the last read were `ago` old.
    async fn later(client: &EcbClient, ago: Duration) {
        client.cache.lock().await.read_at = Instant::now().checked_sub(ago);
    }

    fn usd(day: &str) -> RateAnswer {
        RateAnswer::Rate(ExchangeRate::ecb("USD", "1.1", day))
    }

    /// A process that asked on 1 December, then on 20 December: the days
    /// in between are in the Bank's ninety days' file, which the day's
    /// file that does not follow the days held has read again (#1128).
    #[tokio::test]
    async fn a_day_nobody_asked_for_at_the_time_has_its_rate() {
        let bank = Bank::start(vec!["2026-11-30", "2026-11-27", "2026-10-01"]).await;
        let client = EcbClient::new(Some(bank.url.clone()));
        assert_eq!(client.rate_on("USD", "2026-12-01").await, usd("2026-11-30"));
        assert_eq!(bank.asked(), vec![HISTORY_FILE]);

        // Nineteen days later, in the same process.
        *bank.days.lock().unwrap() = vec![
            "2026-12-18",
            "2026-12-17",
            "2026-12-11",
            "2026-12-10",
            "2026-11-30",
            "2026-10-01",
        ];
        later(&client, REREAD_AFTER).await;
        assert_eq!(client.rate_on("USD", "2026-12-20").await, usd("2026-12-18"));
        assert_eq!(bank.asked(), vec![DAILY_FILE, HISTORY_FILE]);
        // The days in between, without another read: 12 December at the
        // rate of the 11th, not left out for a rate of 30 November too old.
        later(&client, REREAD_AFTER).await;
        assert_eq!(client.rate_on("USD", "2026-12-12").await, usd("2026-12-11"));
        assert_eq!(client.rate_on("USD", "2026-12-10").await, usd("2026-12-10"));
        assert!(bank.asked().is_empty());

        // The next day's file follows the days held: read alone.
        bank.days.lock().unwrap().insert(0, "2026-12-19");
        assert_eq!(client.rate_on("USD", "2026-12-19").await, usd("2026-12-19"));
        assert_eq!(bank.asked(), vec![DAILY_FILE]);
        // And a day the Bank's markets were closed asks for nothing more
        // within the hour, nor the history when it does.
        assert_eq!(client.rate_on("USD", "2026-12-20").await, usd("2026-12-19"));
        assert!(bank.asked().is_empty());
        later(&client, REREAD_AFTER).await;
        assert_eq!(client.rate_on("USD", "2026-12-20").await, usd("2026-12-19"));
        assert_eq!(bank.asked(), vec![DAILY_FILE]);
    }

    /// A process silent for longer than the ninety days: what they do not
    /// reach back to is read from the whole history when a day of it is
    /// asked for, though that history was read once before.
    #[tokio::test]
    async fn days_the_ninety_do_not_reach_back_to_are_the_whole_historys() {
        let bank = Bank::start(vec!["2026-03-02", "2026-02-27", "2025-03-03"]).await;
        let client = EcbClient::new(Some(bank.url.clone()));
        assert_eq!(client.rate_on("USD", "2026-03-02").await, usd("2026-03-02"));
        assert_eq!(client.rate_on("USD", "2025-03-04").await, usd("2025-03-03"));
        assert_eq!(bank.asked(), vec![HISTORY_FILE, WHOLE_HISTORY_FILE]);

        *bank.days.lock().unwrap() = vec!["2026-12-18", "2026-12-17", "2026-05-04"];
        later(&client, REREAD_AFTER).await;
        assert_eq!(client.rate_on("USD", "2026-12-18").await, usd("2026-12-18"));
        assert_eq!(bank.asked(), vec![DAILY_FILE, HISTORY_FILE]);
        // 5 May is between the days held in March and the ninety read
        // now, which only the whole history holds.
        client.cache.lock().await.whole_tried_at = None;
        assert_eq!(client.rate_on("USD", "2026-05-05").await, usd("2026-05-04"));
        assert_eq!(bank.asked(), vec![WHOLE_HISTORY_FILE]);
        assert_eq!(client.rate_on("USD", "2026-05-06").await, usd("2026-05-04"));
        assert!(bank.asked().is_empty());
    }

    /// A first read that fails leaves nothing to answer from: it is tried
    /// again after a minute, not an hour.
    #[tokio::test]
    async fn a_first_read_that_failed_is_tried_again_after_a_minute() {
        let bank = Bank::start(vec!["2026-12-18", "2026-12-17", "2026-10-01"]).await;
        bank.up.store(false, std::sync::atomic::Ordering::SeqCst);
        let client = EcbClient::new(Some(bank.url.clone()));
        assert!(matches!(
            client.rate_on("USD", "2026-12-18").await,
            RateAnswer::Unavailable(_)
        ));
        assert_eq!(bank.asked(), vec![HISTORY_FILE]);
        bank.up.store(true, std::sync::atomic::Ordering::SeqCst);
        // Not hammered meanwhile.
        later(&client, Duration::from_secs(30)).await;
        assert!(matches!(
            client.rate_on("USD", "2026-12-18").await,
            RateAnswer::Unavailable(_)
        ));
        assert!(bank.asked().is_empty());
        later(&client, RETRY_EMPTY_AFTER).await;
        assert_eq!(client.rate_on("USD", "2026-12-18").await, usd("2026-12-18"));
        assert_eq!(bank.asked(), vec![HISTORY_FILE]);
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
