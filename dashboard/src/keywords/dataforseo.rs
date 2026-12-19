//! DataForSEO as the [`KeywordSource`]: its Labs, Google Ads and SERP APIs
//! for Google, under the platform's own login (`[dataforseo]` in the
//! configuration).
//!
//! Labs is DataForSEO's own keyword database: one call gives every figure,
//! for the countries it holds (94 on 2026-12-18). Anywhere else Google has
//! search volumes for (Martinique, #927), the keywords are read from its
//! Google Ads API, which answers with Google's own planner: volumes, in
//! Google's steps, and costs per click, with neither difficulty nor intent
//! ([`Coverage::VolumeOnly`]).
//!
//! These calls are made:
//!
//! - `dataforseo_labs/google/keyword_suggestions/live`, paid: the keywords
//!   that contain a seed's words, with what its database holds for each;
//! - `keywords_data/google_ads/keywords_for_keywords/live`, paid, for a
//!   country Labs does not hold: the keywords Google's planner ties to a
//!   seed. Google lets an account ask twelve times a minute;
//! - `serp/google/organic/live/regular`, paid: the first two pages of a
//!   search, made as it is asked. DataForSEO also takes searches in a queue at a
//!   third of the price and answers them minutes later; the live call is
//!   the one made, since its answer is recorded by the pass that asked;
//! - `dataforseo_labs/locations_and_languages`, free: the countries it has
//!   keywords for. Read once a day ([`PLACES_FRESH_FOR`]) and kept, since a
//!   suggestion call names its country by the code this list gives;
//! - `keywords_data/google_ads/locations/{country}` and
//!   `serp/google/locations/{country}`, free: the code of a country Labs
//!   does not hold, each API by its own list. Read country by country when
//!   one is asked for, and kept a day: the lists whole are 78 and 33 MB,
//!   down to the postal code;
//! - `keywords_data/google_ads/languages`, free: the languages Google Ads
//!   takes, read once a day.
//!
//! Each takes at most [`DATAFORSEO_TIMEOUT`]. DataForSEO answers most
//! failures with HTTP 200 and says what went wrong in the body, once for the
//! call and once for its one task, so the body's codes decide what a failure
//! is ([`failure`]), and the HTTP status only when there is no body to read.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use super::{
    Coverage, FirstResults, Intent, Keyword, KeywordError, KeywordSource, Language, MAX_RESULTS,
    MAX_ROWS, Place, SearchResult, Suggestions,
};

/// DataForSEO's API.
pub const DATAFORSEO_API_URL: &str = "https://api.dataforseo.com";

/// How long one call may take, connection and answer together. A thousand
/// keywords come back in a few seconds; DataForSEO itself gives a call up
/// to two minutes before failing it, which nothing here waits for.
pub const DATAFORSEO_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the list of countries is kept before it is read again.
pub const PLACES_FRESH_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// How long a list that could not be read again goes on being used before
/// the next try.
const PLACES_RETRY_AFTER: Duration = Duration::from_secs(60);

/// The search engine the keywords are read for, among those a country's
/// language lists.
const SOURCE: &str = "google";

/// What a call and a keyword returned cost, in millionths of a US dollar, as
/// read on 2026-11-18. Only the bound on a call not made yet is reckoned
/// from them; what a call did cost is read from its answer.
const CALL_USD_MICROS: u64 = 12_000;
const ROW_USD_MICROS: u64 = 120;

/// What a call to Google Ads' planner costs whatever it returns, in
/// millionths of a US dollar: 0.09 USD was charged on 2026-12-18 for 2,564
/// keywords.
const ADS_CALL_USD_MICROS: u64 = 90_000;

/// The most one call may cost, whichever API answers it: 0.132 USD, for the
/// thousand keywords Labs may return.
pub const MOST_USD_MICROS: u64 = {
    let labs = CALL_USD_MICROS + ROW_USD_MICROS * MAX_ROWS as u64;
    if labs > ADS_CALL_USD_MICROS {
        labs
    } else {
        ADS_CALL_USD_MICROS
    }
};

/// What a live search costs for each page of ten results asked for, in
/// millionths of a US dollar, as read on 2026-11-23 (0.0006 in the queue,
/// 0.0012 in its priority lane). A page is the unit: a search of twenty
/// results was charged two on 2026-11-25, and one of thirty three.
const PAGE_USD_MICROS: u64 = 2_000;
const PAGE_RESULTS: usize = 10;

/// The most a search may cost: 0.004 USD, for the [`MAX_RESULTS`] asked for.
pub const SEARCH_USD_MICROS: u64 = PAGE_USD_MICROS * MAX_RESULTS.div_ceil(PAGE_RESULTS) as u64;

const OK: u32 = 20000;
/// "No search results": an answer, with no rows.
const NO_RESULTS: u32 = 40102;
/// "Invalid Field": what a list of locations answers for a country it does
/// not have.
const INVALID_FIELD: u32 = 40501;

/// A country with the code DataForSEO knows it by.
struct Located {
    place: Place,
    code: u32,
}

#[derive(Default)]
struct Held {
    located: Arc<Vec<Located>>,
    fresh_until: Option<Instant>,
}

/// The APIs that name a country Labs does not hold, each by its own list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Api {
    Ads,
    Serp,
}

impl Api {
    fn path(self) -> &'static str {
        match self {
            Self::Ads => "keywords_data/google_ads",
            Self::Serp => "serp/google",
        }
    }
}

/// What was read for the countries Labs does not hold.
#[derive(Default)]
struct Elsewhere {
    /// The languages Google Ads takes, and until when they are fresh.
    languages: Option<(Arc<Vec<Language>>, Instant)>,
    /// The code an API knows a country (`MQ`) by, `None` when it does not
    /// know it, and until when that is fresh. Two letters a country: a few
    /// hundred entries at most.
    codes: HashMap<(Api, String), (Option<u32>, Instant)>,
}

/// Where a country's keywords are read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Spot {
    /// In Labs, under this code.
    Labs(u32),
    /// At Google Ads, under this code, in the language as Google Ads
    /// spells it (`zh_CN`).
    Ads { code: u32, language: String },
}

pub struct DataforseoClient {
    url: String,
    login: String,
    password: String,
    client: reqwest::Client,
    held: tokio::sync::Mutex<Held>,
    elsewhere: tokio::sync::Mutex<Elsewhere>,
}

impl DataforseoClient {
    /// `url`: DataForSEO's own ([`DATAFORSEO_API_URL`]) when `None`.
    pub fn new(login: &str, password: &str, url: Option<String>) -> Self {
        Self {
            url: url
                .unwrap_or_else(|| DATAFORSEO_API_URL.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            login: login.to_owned(),
            password: password.to_owned(),
            client: reqwest::Client::builder()
                .timeout(DATAFORSEO_TIMEOUT)
                .build()
                .unwrap_or_default(),
            held: tokio::sync::Mutex::default(),
            elsewhere: tokio::sync::Mutex::default(),
        }
    }

    /// Sends `request` under the login and opens the answer.
    async fn call<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<Answer<T>, KeywordError> {
        let response = request
            .basic_auth(&self.login, Some(&self.password))
            .send()
            .await
            // The error names the address, never the login.
            .map_err(|err| KeywordError::Unavailable(err.without_url().to_string()))?;
        let status = response.status().as_u16();
        let body = response
            .bytes()
            .await
            .map_err(|err| KeywordError::Unavailable(err.without_url().to_string()))?;
        open(status, &body)
    }

    /// The countries, read again when the list held is a day old. A list
    /// that cannot be read again goes on being used: the countries change a
    /// few times a year.
    async fn located(&self) -> Result<Arc<Vec<Located>>, KeywordError> {
        let mut held = self.held.lock().await;
        if held.fresh_until.is_some_and(|until| Instant::now() < until) {
            return Ok(held.located.clone());
        }
        let request = self.client.get(format!(
            "{}/v3/dataforseo_labs/locations_and_languages",
            self.url
        ));
        match self.call::<LocationEntry>(request).await {
            Ok(answer) => {
                held.located = Arc::new(located(answer.result));
                held.fresh_until = Some(Instant::now() + PLACES_FRESH_FOR);
                tracing::debug!(countries = held.located.len(), "keyword countries read");
            }
            Err(err) if held.fresh_until.is_some() => {
                tracing::warn!(%err, "the keyword countries could not be read again");
                held.fresh_until = Some(Instant::now() + PLACES_RETRY_AFTER);
            }
            Err(err) => return Err(err),
        }
        Ok(held.located.clone())
    }

    /// The code Labs knows `country` by when it holds it: with the code
    /// when it holds `language` for it too, refused when it does not.
    /// `None` for a country Labs does not hold.
    async fn labs_code(&self, country: &str, language: &str) -> Result<Option<u32>, KeywordError> {
        let located = self.located().await?;
        let Some(located) = located
            .iter()
            .find(|located| located.place.country.eq_ignore_ascii_case(country))
        else {
            return Ok(None);
        };
        if located.place.languages.iter().any(|l| l.code == language) {
            Ok(Some(located.code))
        } else {
            Err(nothing_for(country, language))
        }
    }

    /// The languages Google Ads takes, read again when a day old.
    async fn ads_languages(&self) -> Result<Arc<Vec<Language>>, KeywordError> {
        let mut elsewhere = self.elsewhere.lock().await;
        if let Some((languages, until)) = &elsewhere.languages
            && Instant::now() < *until
        {
            return Ok(languages.clone());
        }
        let request = self
            .client
            .get(format!("{}/v3/{}/languages", self.url, Api::Ads.path()));
        match self.call::<AdsLanguage>(request).await {
            Ok(answer) => {
                let mut languages: Vec<Language> = answer
                    .result
                    .into_iter()
                    .filter_map(|language| {
                        Some(Language {
                            code: language.language_code?,
                            name: language.language_name?,
                        })
                    })
                    .collect();
                languages.sort_by(|a, b| a.name.cmp(&b.name));
                let languages = Arc::new(languages);
                elsewhere.languages = Some((languages.clone(), Instant::now() + PLACES_FRESH_FOR));
                Ok(languages)
            }
            // A list that cannot be read again goes on being used.
            Err(err) => match &mut elsewhere.languages {
                Some((languages, until)) => {
                    tracing::warn!(%err, "the Google Ads languages could not be read again");
                    *until = Instant::now() + PLACES_RETRY_AFTER;
                    Ok(languages.clone())
                }
                None => Err(err),
            },
        }
    }

    /// The code `api` knows `country` by, from its own list of that
    /// country's places; `None` when it has none. Kept a day either way.
    async fn code_elsewhere(&self, api: Api, country: &str) -> Result<Option<u32>, KeywordError> {
        // The country goes into the address asked.
        if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Ok(None);
        }
        let country = country.to_ascii_uppercase();
        let key = (api, country.clone());
        let mut elsewhere = self.elsewhere.lock().await;
        if let Some((code, until)) = elsewhere.codes.get(&key)
            && Instant::now() < *until
        {
            return Ok(*code);
        }
        let request = self.client.get(format!(
            "{}/v3/{}/locations/{}",
            self.url,
            api.path(),
            country.to_ascii_lowercase()
        ));
        let code = match self.call::<PlaceEntry>(request).await {
            Ok(answer) => country_code(answer.result, &country),
            Err(KeywordError::Refused(reason)) if reason.ends_with(&invalid_field()) => None,
            Err(err) => match elsewhere.codes.get(&key) {
                Some((code, _)) => {
                    tracing::warn!(%err, %country, "a country's code could not be read again");
                    *code
                }
                None => return Err(err),
            },
        };
        elsewhere
            .codes
            .insert(key, (code, Instant::now() + PLACES_FRESH_FOR));
        Ok(code)
    }

    /// Where the keywords of `country` in `language` are read; refused
    /// unasked when nowhere. Labs when it holds the country, and then only
    /// in the languages it holds for it.
    async fn spot_of(&self, country: &str, language: &str) -> Result<Spot, KeywordError> {
        let country = country.trim();
        if let Some(code) = self.labs_code(country, language).await? {
            return Ok(Spot::Labs(code));
        }
        let languages = self.ads_languages().await?;
        let Some(spelled) = languages
            .iter()
            .find(|held| study_language(&held.code) == language)
        else {
            return Err(nothing_for(country, language));
        };
        match self.code_elsewhere(Api::Ads, country).await? {
            Some(code) => Ok(Spot::Ads {
                code,
                language: spelled.code.clone(),
            }),
            None => Err(nothing_for(country, language)),
        }
    }

    /// The code a search is made from `country` under: the one Labs knows
    /// it by, which the search API shares (#791), else the one the search
    /// API's own list gives.
    async fn search_code(&self, country: &str, language: &str) -> Result<u32, KeywordError> {
        let country = country.trim();
        if let Some(code) = self.labs_code(country, language).await? {
            return Ok(code);
        }
        self.code_elsewhere(Api::Serp, country)
            .await?
            .ok_or_else(|| nothing_for(country, language))
    }
}

/// A language of Google Ads (`zh_CN`) as a study writes it (`zh-cn`).
fn study_language(code: &str) -> String {
    code.trim().to_lowercase().replace('_', "-")
}

fn nothing_for(country: &str, language: &str) -> KeywordError {
    KeywordError::Refused(format!(
        "no keywords for the country '{country}' in the language '{language}'"
    ))
}

/// How [`failure`] ends the reason of an [`INVALID_FIELD`].
fn invalid_field() -> String {
    format!("(code {INVALID_FIELD})")
}

#[async_trait::async_trait]
impl KeywordSource for DataforseoClient {
    async fn suggestions(
        &self,
        seed: &str,
        country: &str,
        language: &str,
    ) -> Result<Suggestions, KeywordError> {
        let seed = seed.trim();
        if seed.is_empty() {
            return Err(KeywordError::Refused("no seed keyword".to_owned()));
        }
        let language = language.trim().to_lowercase();
        let code = match self.spot_of(country, &language).await? {
            Spot::Labs(code) => code,
            Spot::Ads { code, language } => {
                // One task a call, and one seed a task: a second seed would
                // mix its keywords with the first's.
                let body = json!([{
                    "keywords": [seed],
                    "location_code": code,
                    "language_code": language,
                    "sort_by": "search_volume",
                }]);
                let request = self
                    .client
                    .post(format!(
                        "{}/v3/{}/keywords_for_keywords/live",
                        self.url,
                        Api::Ads.path()
                    ))
                    .json(&body);
                let answer = self.call::<AdsItem>(request).await?;
                return Ok(Suggestions {
                    rows: ads_rows(seed, answer.result),
                    cost_usd_micros: answer.cost_usd_micros,
                });
            }
        };
        // One task a call: DataForSEO refuses more.
        let body = json!([{
            "keyword": seed,
            "location_code": code,
            "language_code": language,
            "include_seed_keyword": true,
            "limit": MAX_ROWS,
        }]);
        let request = self
            .client
            .post(format!(
                "{}/v3/dataforseo_labs/google/keyword_suggestions/live",
                self.url
            ))
            .json(&body);
        let answer = self.call::<SuggestionsResult>(request).await?;
        Ok(Suggestions {
            rows: rows(answer.result),
            cost_usd_micros: answer.cost_usd_micros,
        })
    }

    fn most_usd_micros(&self) -> u64 {
        MOST_USD_MICROS
    }

    async fn first_results(
        &self,
        keyword: &str,
        country: &str,
        language: &str,
    ) -> Result<FirstResults, KeywordError> {
        let keyword = keyword.trim();
        if keyword.is_empty() {
            return Err(KeywordError::Refused("no keyword to search".to_owned()));
        }
        let language = language.trim().to_lowercase();
        let code = self.search_code(country, &language).await?;
        let body = json!([{
            "keyword": keyword,
            "location_code": code,
            "language_code": language,
            "device": "desktop",
            "depth": MAX_RESULTS,
        }]);
        let request = self
            .client
            .post(format!("{}/v3/serp/google/organic/live/regular", self.url))
            .json(&body);
        let answer = self.call::<SearchPage>(request).await?;
        Ok(FirstResults {
            results: results(answer.result),
            cost_usd_micros: answer.cost_usd_micros,
        })
    }

    fn most_results_usd_micros(&self) -> u64 {
        SEARCH_USD_MICROS
    }

    async fn places(&self) -> Result<Vec<Place>, KeywordError> {
        let located = self.located().await?;
        Ok(located.iter().map(|l| l.place.clone()).collect())
    }

    async fn other_languages(&self) -> Result<Vec<Language>, KeywordError> {
        // By the code a study keeps, not Google Ads' spelling of it.
        Ok(self
            .ads_languages()
            .await?
            .iter()
            .map(|language| Language {
                code: study_language(&language.code),
                name: language.name.clone(),
            })
            .collect())
    }

    async fn coverage(&self, country: &str, language: &str) -> Result<Coverage, KeywordError> {
        let language = language.trim().to_lowercase();
        Ok(match self.spot_of(country, &language).await? {
            Spot::Labs(_) => Coverage::Whole,
            Spot::Ads { .. } => Coverage::VolumeOnly,
        })
    }
}

/// What every answer is wrapped in: the call's own verdict, then its task's.
#[derive(Deserialize)]
#[serde(bound = "T: DeserializeOwned")]
struct Envelope<T> {
    status_code: Option<u32>,
    status_message: Option<String>,
    cost: Option<f64>,
    tasks: Option<Vec<Task<T>>>,
}

#[derive(Deserialize)]
#[serde(bound = "T: DeserializeOwned")]
struct Task<T> {
    status_code: Option<u32>,
    status_message: Option<String>,
    cost: Option<f64>,
    result: Option<Vec<T>>,
}

/// A task that went through: what it gave and what it cost.
#[derive(Debug)]
struct Answer<T> {
    result: Vec<T>,
    cost_usd_micros: u64,
}

/// What DataForSEO's code for a failure means here. Asked too often
/// (40202, 40209), the search engine's failure (40101), a task not yet
/// taken (40601) and its own failures (5xxxx) may pass; every other one
/// (the login, the balance, a field it does not take) it will say again.
fn failure(code: u32, message: Option<String>) -> KeywordError {
    let reason = match message.filter(|m| !m.trim().is_empty()) {
        Some(message) => format!("{} (code {code})", message.trim()),
        None => format!("code {code}"),
    };
    if matches!(code, 40101 | 40202 | 40209 | 40601) || code >= 50000 {
        KeywordError::Unavailable(reason)
    } else {
        KeywordError::Refused(reason)
    }
}

/// The same from the HTTP status alone, for an answer with no body to read.
fn http_failure(status: u16, reason: String) -> KeywordError {
    if (400..500).contains(&status) && status != 408 && status != 429 {
        KeywordError::Refused(reason)
    } else {
        KeywordError::Unavailable(reason)
    }
}

/// Opens an answer: the result of its task and the cost, or what failed.
fn open<T: DeserializeOwned>(status: u16, body: &[u8]) -> Result<Answer<T>, KeywordError> {
    let envelope = match serde_json::from_slice::<Envelope<T>>(body) {
        Ok(envelope) => envelope,
        Err(_) if !(200..300).contains(&status) => {
            return Err(http_failure(status, format!("HTTP {status}")));
        }
        Err(err) => {
            return Err(KeywordError::Unavailable(format!(
                "an answer that cannot be read: {err}"
            )));
        }
    };
    match envelope.status_code {
        Some(OK) => {}
        Some(code) => return Err(failure(code, envelope.status_message)),
        None => return Err(http_failure(status, format!("HTTP {status}"))),
    }
    let Some(task) = envelope.tasks.and_then(|tasks| tasks.into_iter().next()) else {
        return Err(KeywordError::Unavailable(
            "an answer without its task".to_owned(),
        ));
    };
    match task.status_code {
        Some(OK | NO_RESULTS) => {}
        Some(code) => return Err(failure(code, task.status_message)),
        None => {
            return Err(KeywordError::Unavailable(
                "a task without its status".to_owned(),
            ));
        }
    }
    let cost = task.cost.or(envelope.cost).unwrap_or(0.0);
    Ok(Answer {
        result: task.result.unwrap_or_default(),
        cost_usd_micros: (cost.max(0.0) * 1_000_000.0).round() as u64,
    })
}

#[derive(Deserialize)]
struct SuggestionsResult {
    seed_keyword_data: Option<Item>,
    items: Option<Vec<Item>>,
}

// The figures are read as floats whatever they are: a whole number written
// `1900.0` one day must not lose the thousand rows around it.
#[derive(Deserialize)]
struct Item {
    keyword: Option<String>,
    keyword_info: Option<KeywordInfo>,
    keyword_properties: Option<KeywordProperties>,
    search_intent_info: Option<SearchIntentInfo>,
}

#[derive(Deserialize)]
struct KeywordInfo {
    search_volume: Option<f64>,
    cpc: Option<f64>,
}

#[derive(Deserialize)]
struct KeywordProperties {
    keyword_difficulty: Option<f64>,
}

#[derive(Deserialize)]
struct SearchIntentInfo {
    main_intent: Option<String>,
}

fn keyword(item: Item) -> Option<Keyword> {
    let keyword = item.keyword.filter(|k| !k.trim().is_empty())?;
    let whole = |figure: f64| figure.is_finite().then(|| figure.max(0.0).round() as u64);
    let info = item.keyword_info;
    Some(Keyword {
        keyword,
        volume: info.as_ref().and_then(|i| i.search_volume).and_then(whole),
        cpc_usd_cents: info
            .as_ref()
            .and_then(|i| i.cpc)
            .and_then(|cpc| whole(cpc * 100.0)),
        difficulty: item
            .keyword_properties
            .and_then(|p| p.keyword_difficulty)
            .and_then(whole)
            .map(|d| d.min(100) as u8),
        intent: item
            .search_intent_info
            .and_then(|i| i.main_intent)
            .and_then(|intent| Intent::parse(&intent)),
    })
}

/// The seed first, when DataForSEO knows it, then its suggestions in the
/// order they came (the most searched first), [`MAX_ROWS`] at most.
fn rows(result: Vec<SuggestionsResult>) -> Vec<Keyword> {
    let Some(result) = result.into_iter().next() else {
        return Vec::new();
    };
    let seed = result.seed_keyword_data.and_then(keyword);
    let mut rows: Vec<Keyword> = result
        .items
        .unwrap_or_default()
        .into_iter()
        .filter_map(keyword)
        .filter(|row| seed.as_ref().is_none_or(|seed| seed.keyword != row.keyword))
        .collect();
    if let Some(seed) = seed {
        rows.insert(0, seed);
    }
    rows.truncate(MAX_ROWS);
    rows
}

/// One keyword of Google's planner. It comes with more (the competition
/// among advertisers, the searches month by month) that nothing reads.
#[derive(Deserialize)]
struct AdsItem {
    keyword: Option<String>,
    search_volume: Option<f64>,
    cpc: Option<f64>,
}

/// The seed first, when the planner knows it, then the keywords it has a
/// volume for, the most searched first, [`MAX_ROWS`] at most. Most of what
/// the planner ties to a seed comes without any volume in a small country
/// (1,525 keywords of 2,564 in Martinique on 2026-12-18): those say nothing
/// and are left out.
fn ads_rows(seed: &str, items: Vec<AdsItem>) -> Vec<Keyword> {
    let whole = |figure: f64| figure.is_finite().then(|| figure.max(0.0).round() as u64);
    let mut own = None;
    let mut rows: Vec<Keyword> = Vec::new();
    for item in items {
        let Some(keyword) = item.keyword.filter(|k| !k.trim().is_empty()) else {
            continue;
        };
        let row = Keyword {
            volume: item.search_volume.and_then(whole),
            cpc_usd_cents: item.cpc.and_then(|cpc| whole(cpc * 100.0)),
            difficulty: None,
            intent: None,
            keyword,
        };
        if row.keyword.to_lowercase() == seed.to_lowercase() {
            own.get_or_insert(row);
        } else if row.volume.is_some() {
            rows.push(row);
        }
    }
    // Asked for in this order; sorted again in case it was not given so.
    rows.sort_by_key(|row| std::cmp::Reverse(row.volume));
    if let Some(own) = own {
        rows.insert(0, own);
    }
    rows.truncate(MAX_ROWS);
    rows
}

#[derive(Deserialize)]
struct AdsLanguage {
    language_name: Option<String>,
    language_code: Option<String>,
}

/// One place of a country in an API's list: the country itself, then its
/// regions, cities and postal codes.
#[derive(Deserialize)]
struct PlaceEntry {
    location_code: Option<u32>,
    location_code_parent: Option<u32>,
    country_iso_code: Option<String>,
}

/// The code of `country` itself among its places: the one under no other.
/// Google calls some of them a region (Martinique), which changes nothing.
fn country_code(entries: Vec<PlaceEntry>, country: &str) -> Option<u32> {
    entries
        .into_iter()
        .find(|entry| {
            entry.location_code_parent.is_none()
                && entry
                    .country_iso_code
                    .as_deref()
                    .is_some_and(|iso| iso.eq_ignore_ascii_case(country))
        })
        .and_then(|entry| entry.location_code)
}

#[derive(Deserialize)]
struct SearchPage {
    items: Option<Vec<SearchItem>>,
}

#[derive(Deserialize)]
struct SearchItem {
    /// `organic`, `paid`, `featured_snippet`.
    #[serde(rename = "type")]
    kind: Option<String>,
    /// Its place among the items of its type.
    rank_group: Option<f64>,
    domain: Option<String>,
    url: Option<String>,
    title: Option<String>,
    /// The page's address as the search engine shows it under the title:
    /// `https://www.zooplus.fr › chats`.
    breadcrumb: Option<String>,
}

/// The search engine's own host, which DataForSEO has answered as the
/// `domain` of every result since 2026-11 (#791): the `url` is then an
/// opaque `google.com/goto` address and the site is only in the breadcrumb.
const SEARCH_ENGINE_HOST: &str = "google.com";

fn is_search_engine(host: &str) -> bool {
    let host = host.trim().to_lowercase();
    host.strip_prefix("www.").unwrap_or(&host) == SEARCH_ENGINE_HOST
}

/// The address a breadcrumb starts with, when it starts with one: a video's
/// reads "Plus de 14,9 k vues · il y a 5 ans".
fn breadcrumb_address(breadcrumb: &str) -> Option<reqwest::Url> {
    let first = breadcrumb.split('›').next()?.trim();
    let address = reqwest::Url::parse(first).ok()?;
    matches!(address.scheme(), "http" | "https").then_some(address)
}

/// A result's site and address. The `domain` and `url` of the answer when
/// they name a site; when they are the search engine's own, the site at the
/// start of the breadcrumb, with its address as far as the breadcrumb gives
/// it. `None` when neither names a site.
fn site(item: &SearchItem) -> Option<(String, String)> {
    let domain = item.domain.as_deref().map(str::trim).unwrap_or_default();
    if !domain.is_empty() && !is_search_engine(domain) {
        return Some((domain.to_owned(), item.url.clone().unwrap_or_default()));
    }
    let address = breadcrumb_address(item.breadcrumb.as_deref()?)?;
    let host = address.host_str()?.to_owned();
    Some((host, address.as_str().trim_end_matches('/').to_owned()))
}

/// The organic results of a page in their order, [`MAX_RESULTS`] at most;
/// ads and the search engine's own boxes are passed over.
fn results(result: Vec<SearchPage>) -> Vec<SearchResult> {
    let Some(page) = result.into_iter().next() else {
        return Vec::new();
    };
    let mut organic: Vec<(u64, SearchItem)> = page
        .items
        .unwrap_or_default()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some("organic"))
        .filter_map(|item| {
            let rank = item
                .rank_group
                .filter(|rank| rank.is_finite() && *rank >= 1.0)?;
            Some((rank.round() as u64, item))
        })
        .collect();
    organic.sort_by_key(|(rank, _)| *rank);
    organic
        .into_iter()
        .filter_map(|(rank, item)| {
            let (domain, url) = site(&item)?;
            Some(SearchResult {
                position: u8::try_from(rank).ok()?,
                domain,
                url,
                title: item.title.unwrap_or_default(),
            })
        })
        .take(MAX_RESULTS)
        .collect()
}

#[derive(Deserialize)]
struct LocationEntry {
    location_code: Option<u32>,
    location_name: Option<String>,
    country_iso_code: Option<String>,
    available_languages: Option<Vec<LanguageEntry>>,
}

#[derive(Deserialize)]
struct LanguageEntry {
    available_sources: Option<Vec<String>>,
    language_name: Option<String>,
    language_code: Option<String>,
}

/// The countries with at least one language Google's keywords are held in,
/// by name.
fn located(entries: Vec<LocationEntry>) -> Vec<Located> {
    let mut located: Vec<Located> = entries
        .into_iter()
        .filter_map(|entry| {
            let languages: Vec<Language> = entry
                .available_languages
                .unwrap_or_default()
                .into_iter()
                .filter(|language| {
                    language
                        .available_sources
                        .as_ref()
                        .is_some_and(|sources| sources.iter().any(|s| s == SOURCE))
                })
                .filter_map(|language| {
                    Some(Language {
                        code: language.language_code?.to_lowercase(),
                        name: language.language_name?,
                    })
                })
                .collect();
            if languages.is_empty() {
                return None;
            }
            Some(Located {
                code: entry.location_code?,
                place: Place {
                    country: entry.country_iso_code?.to_uppercase(),
                    name: entry.location_name?,
                    languages,
                },
            })
        })
        .collect();
    located.sort_by(|a, b| a.place.name.cmp(&b.place.name));
    located
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use base64::Engine;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    const PLACES: &str = r#"{
        "status_code": 20000, "status_message": "Ok.", "cost": 0, "tasks_count": 1,
        "tasks": [{
            "status_code": 20000, "status_message": "Ok.", "cost": 0,
            "result": [
                {"location_code": 2840, "location_name": "United States",
                 "location_code_parent": null, "country_iso_code": "US",
                 "location_type": "Country", "available_languages": [
                    {"available_sources": ["google", "bing"], "language_name": "English",
                     "language_code": "en", "keywords": 1, "serps": 1},
                    {"available_sources": ["bing"], "language_name": "Spanish",
                     "language_code": "es", "keywords": 1, "serps": 1}]},
                {"location_code": 2250, "location_name": "France",
                 "location_code_parent": null, "country_iso_code": "FR",
                 "location_type": "Country", "available_languages": [
                    {"available_sources": ["google"], "language_name": "French",
                     "language_code": "fr", "keywords": 1, "serps": 1}]},
                {"location_code": 2999, "location_name": "Bingland",
                 "location_code_parent": null, "country_iso_code": "BL",
                 "location_type": "Country", "available_languages": [
                    {"available_sources": ["bing"], "language_name": "English",
                     "language_code": "en", "keywords": 1, "serps": 1}]}
            ]
        }]
    }"#;

    const SUGGESTIONS: &str = r#"{
        "version": "0.1.20260101", "status_code": 20000, "status_message": "Ok.",
        "time": "0.4 sec.", "cost": 0.01236, "tasks_count": 1, "tasks_error": 0,
        "tasks": [{
            "id": "11181418-1535-0387-0000-8a36a3e3e2e1",
            "status_code": 20000, "status_message": "Ok.", "cost": 0.01236,
            "result_count": 1,
            "result": [{
                "se_type": "google", "seed_keyword": "arbre à chat",
                "seed_keyword_data": {
                    "keyword": "arbre à chat",
                    "keyword_info": {"search_volume": 110000, "cpc": 0.38},
                    "keyword_properties": {"keyword_difficulty": 41},
                    "search_intent_info": {"main_intent": "commercial"}
                },
                "location_code": 2250, "language_code": "fr",
                "total_count": 4821, "items_count": 3,
                "items": [
                    {"keyword": "arbre à chat xxl",
                     "keyword_info": {"search_volume": 9900, "cpc": 0.295,
                                      "competition_level": "HIGH"},
                     "keyword_properties": {"core_keyword": null, "keyword_difficulty": 12},
                     "serp_info": null,
                     "search_intent_info": {"main_intent": "transactional",
                                            "foreign_intent": ["commercial"]}},
                    {"keyword": "arbre à chat",
                     "keyword_info": {"search_volume": 110000, "cpc": 0.38},
                     "keyword_properties": {"keyword_difficulty": 41},
                     "search_intent_info": {"main_intent": "commercial"}},
                    {"keyword": "fabriquer un arbre à chat",
                     "keyword_info": {"search_volume": 1900.0, "cpc": null},
                     "keyword_properties": {"keyword_difficulty": null},
                     "search_intent_info": null}
                ]
            }]
        }]
    }"#;

    const SEARCH: &str = r#"{
        "version": "0.1.20260101", "status_code": 20000, "status_message": "Ok.",
        "time": "3.1 sec.", "cost": 0.002, "tasks_count": 1, "tasks_error": 0,
        "tasks": [{
            "id": "11231418-1535-0139-0000-8a36a3e3e2e1",
            "status_code": 20000, "status_message": "Ok.", "cost": 0.002,
            "result_count": 1,
            "path": ["v3", "serp", "google", "organic", "live", "regular"],
            "result": [{
                "keyword": "arbre à chat", "type": "organic", "se_domain": "google.fr",
                "location_code": 2250, "language_code": "fr",
                "item_types": ["paid", "organic", "featured_snippet"],
                "se_results_count": 85600000, "items_count": 5,
                "items": [
                    {"type": "paid", "rank_group": 1, "rank_absolute": 1,
                     "domain": "www.ads.example", "title": "An ad", "url": "https://www.ads.example/"},
                    {"type": "organic", "rank_group": 2, "rank_absolute": 4, "page": 1,
                     "domain": "www.zooplus.fr", "title": "Arbres à chat pas chers",
                     "description": "…", "url": "https://www.zooplus.fr/shop/chats/arbre_a_chat",
                     "breadcrumb": "https://www.zooplus.fr › chats"},
                    {"type": "featured_snippet", "rank_group": 1, "rank_absolute": 2,
                     "domain": "www.wikipedia.org", "title": "Arbre à chat", "url": "https://fr.wikipedia.org/"},
                    {"type": "organic", "rank_group": 1.0, "rank_absolute": 3, "page": 1,
                     "domain": "www.amazon.fr", "title": "Arbre à chat : Amazon.fr",
                     "url": "https://www.amazon.fr/arbre-chat/s?k=arbre+chat"},
                    {"type": "organic", "rank_group": 3, "rank_absolute": 5,
                     "domain": null, "title": "No site", "url": null}
                ]
            }]
        }]
    }"#;

    /// The languages Google Ads takes, as it spells them.
    const ADS_LANGUAGES: &str = r#"{
        "status_code": 20000, "status_message": "Ok.", "cost": 0, "tasks_count": 1,
        "tasks": [{
            "status_code": 20000, "status_message": "Ok.", "cost": 0,
            "result": [
                {"language_name": "French", "language_code": "fr"},
                {"language_name": "Chinese (Simplified)", "language_code": "zh_CN"},
                {"language_name": "English", "language_code": "en"}
            ]
        }]
    }"#;

    /// Martinique's places as `keywords_data/google_ads/locations/mq` and
    /// `serp/google/locations/mq` both answered on 2026-12-18: Google calls
    /// it a region, under no other place.
    const MQ_PLACES: &str = r#"{
        "status_code": 20000, "status_message": "Ok.", "cost": 0, "tasks_count": 1,
        "tasks": [{
            "status_code": 20000, "status_message": "Ok.", "cost": 0, "result_count": 3,
            "result": [
                {"location_code": 1011054, "location_name": "Fort-de-France,Martinique",
                 "location_code_parent": 2474, "country_iso_code": "MQ", "location_type": "City"},
                {"location_code": 2474, "location_name": "Martinique",
                 "location_code_parent": null, "country_iso_code": "MQ", "location_type": "Region"},
                {"location_code": 9069526, "location_name": "97200,Martinique",
                 "location_code_parent": 2474, "country_iso_code": "MQ",
                 "location_type": "Postal Code"}
            ]
        }]
    }"#;

    /// `keywords_data/google_ads/keywords_for_keywords/live` for « arbre à
    /// chat » in Martinique as answered on 2026-12-18, cut down from 2,564
    /// keywords: the result is the keywords themselves.
    const ADS_KEYWORDS: &str = r#"{
        "version": "0.1.20261210", "status_code": 20000, "status_message": "Ok.",
        "time": "4.9228 sec.", "cost": 0.09, "tasks_count": 1, "tasks_error": 0,
        "tasks": [{
            "id": "12190124-3276-0367-0000-5fd4253d107e",
            "status_code": 20000, "status_message": "Ok.", "cost": 0.09, "result_count": 6,
            "path": ["v3", "keywords_data", "google_ads", "keywords_for_keywords", "live"],
            "result": [
                {"keyword": "arbre a chat", "location_code": 2474, "language_code": "fr",
                 "search_partners": false, "competition": "LOW", "competition_index": 8,
                 "search_volume": 70, "low_top_of_page_bid": 0.05,
                 "high_top_of_page_bid": 0.11, "cpc": 0.11,
                 "monthly_searches": [{"year": 2026, "month": 11, "search_volume": 70}],
                 "keyword_annotations": {"concepts": null}},
                {"keyword": "arbre à chat", "location_code": 2474, "language_code": "fr",
                 "competition": "LOW", "competition_index": 8, "search_volume": 10,
                 "low_top_of_page_bid": null, "high_top_of_page_bid": null, "cpc": null},
                {"keyword": "griffoir chat", "location_code": 2474, "language_code": "fr",
                 "competition": "LOW", "competition_index": 14, "search_volume": 10,
                 "cpc": null},
                {"keyword": "arbre a chat geant", "competition": null,
                 "competition_index": null, "search_volume": null, "cpc": null,
                 "monthly_searches": null},
                {"keyword": "arbre a chat xxl", "search_volume": 0, "cpc": null},
                {"keyword": "arbre a chat mural", "search_volume": 30.0, "cpc": 0.2}
            ]
        }]
    }"#;

    fn volume_only(keyword: &str, volume: u64, cpc_usd_cents: Option<u64>) -> Keyword {
        Keyword {
            keyword: keyword.into(),
            volume: Some(volume),
            cpc_usd_cents,
            difficulty: None,
            intent: None,
        }
    }

    #[tokio::test]
    async fn a_country_labs_does_not_hold_is_read_from_google_ads() {
        let (url, requests) = stand_in(SUGGESTIONS).await;
        let client = DataforseoClient::new("ops@example.com", "s3cret", Some(url));
        assert_eq!(client.coverage("FR", "fr").await, Ok(Coverage::Whole));
        assert_eq!(
            client.coverage(" mq ", "FR").await,
            Ok(Coverage::VolumeOnly)
        );

        let found = client
            .suggestions(" arbre à chat ", "MQ", "fr")
            .await
            .unwrap();
        assert_eq!(found.cost_usd_micros, 90_000);
        assert!(found.cost_usd_micros <= client.most_usd_micros());
        // The seed first, then the keywords with a volume, the most
        // searched first; one without any volume is left out.
        assert_eq!(
            found.rows,
            vec![
                volume_only("arbre à chat", 10, None),
                volume_only("arbre a chat", 70, Some(11)),
                volume_only("arbre a chat mural", 30, Some(20)),
                volume_only("griffoir chat", 10, None),
                volume_only("arbre a chat xxl", 0, None),
            ]
        );
        // A second seed reads nothing again but its keywords.
        client.suggestions("griffoir", "MQ", "fr").await.unwrap();

        let requests = requests.lock().unwrap();
        let lines: Vec<_> = requests.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(
            lines,
            vec![
                "GET /v3/dataforseo_labs/locations_and_languages HTTP/1.1",
                "GET /v3/keywords_data/google_ads/languages HTTP/1.1",
                "GET /v3/keywords_data/google_ads/locations/mq HTTP/1.1",
                "POST /v3/keywords_data/google_ads/keywords_for_keywords/live HTTP/1.1",
                "POST /v3/keywords_data/google_ads/keywords_for_keywords/live HTTP/1.1",
            ]
        );
        let sent: serde_json::Value = serde_json::from_str(&requests[3].body).unwrap();
        assert_eq!(
            sent,
            json!([{
                "keywords": ["arbre à chat"],
                "location_code": 2474,
                "language_code": "fr",
                "sort_by": "search_volume",
            }])
        );
    }

    #[tokio::test]
    async fn a_language_is_asked_as_google_ads_spells_it() {
        let (url, requests) = stand_in(SUGGESTIONS).await;
        let client = DataforseoClient::new("login", "password", Some(url));
        let languages = client.other_languages().await.unwrap();
        let codes: Vec<_> = languages.iter().map(|l| l.code.as_str()).collect();
        assert_eq!(codes, vec!["zh-cn", "en", "fr"]);
        client.suggestions("猫爬架", "MQ", "zh-cn").await.unwrap();
        // A language Google Ads does not take is refused unasked, as is a
        // country it does not know and one that is no country.
        for (country, language) in [("MQ", "tlh"), ("ZZ", "fr"), ("M/", "fr"), ("MTQ", "fr")] {
            let err = client.coverage(country, language).await.unwrap_err();
            assert!(matches!(err, KeywordError::Refused(_)), "{err}");
        }
        // What a country is not known by is kept as its code is.
        client.coverage("ZZ", "fr").await.unwrap_err();
        let requests = requests.lock().unwrap();
        let posts: Vec<_> = requests
            .iter()
            .filter(|r| r.line.starts_with("POST "))
            .collect();
        assert_eq!(posts.len(), 1);
        let sent: serde_json::Value = serde_json::from_str(&posts[0].body).unwrap();
        assert_eq!(sent[0]["language_code"], "zh_CN");
        let asked_zz = requests
            .iter()
            .filter(|r| r.line.contains("/locations/zz"))
            .count();
        assert_eq!(asked_zz, 1);
    }

    #[tokio::test]
    async fn a_search_from_a_country_labs_does_not_hold_reads_the_search_apis_own_list() {
        let (url, requests) = stand_in(SEARCH).await;
        let client = DataforseoClient::new("login", "password", Some(url));
        let found = client
            .first_results("arbre à chat", "MQ", "fr")
            .await
            .unwrap();
        assert_eq!(found.results.len(), 2);
        client.first_results("griffoir", "MQ", "fr").await.unwrap();
        let requests = requests.lock().unwrap();
        let lines: Vec<_> = requests.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(
            lines,
            vec![
                "GET /v3/dataforseo_labs/locations_and_languages HTTP/1.1",
                "GET /v3/serp/google/locations/mq HTTP/1.1",
                "POST /v3/serp/google/organic/live/regular HTTP/1.1",
                "POST /v3/serp/google/organic/live/regular HTTP/1.1",
            ]
        );
        let sent: serde_json::Value = serde_json::from_str(&requests[2].body).unwrap();
        assert_eq!(sent[0]["location_code"], 2474);
        assert_eq!(sent[0]["language_code"], "fr");
    }

    #[test]
    fn the_organic_results_are_kept_in_their_order() {
        let answer = open::<SearchPage>(200, SEARCH.as_bytes()).unwrap();
        assert_eq!(answer.cost_usd_micros, 2_000);
        assert_eq!(
            results(answer.result),
            vec![
                SearchResult {
                    position: 1,
                    domain: "www.amazon.fr".into(),
                    url: "https://www.amazon.fr/arbre-chat/s?k=arbre+chat".into(),
                    title: "Arbre à chat : Amazon.fr".into(),
                },
                SearchResult {
                    position: 2,
                    domain: "www.zooplus.fr".into(),
                    url: "https://www.zooplus.fr/shop/chats/arbre_a_chat".into(),
                    title: "Arbres à chat pas chers".into(),
                },
            ]
        );
        // A search nothing answers: a task with no result, or no items.
        let none = body(40102, "No Search Results.");
        let answer = open::<SearchPage>(200, none.as_bytes()).unwrap();
        assert!(results(answer.result).is_empty());
        let empty = r#"{"status_code": 20000, "cost": 0.002, "tasks": [{"status_code": 20000,
            "cost": 0.002, "result": [{"items": null}]}]}"#;
        let answer = open::<SearchPage>(200, empty.as_bytes()).unwrap();
        assert_eq!(answer.cost_usd_micros, 2_000);
        assert!(results(answer.result).is_empty());
        // No more than the first page, whatever comes back.
        let items: Vec<_> = (1..=25)
            .map(|rank| json!({"type": "organic", "rank_group": rank, "domain": format!("site{rank}.fr")}))
            .collect();
        let long = json!({"status_code": 20000, "cost": 0.004, "tasks": [{"status_code": 20000,
            "cost": 0.004, "result": [{"items": items}]}]})
        .to_string();
        let kept = results(open::<SearchPage>(200, long.as_bytes()).unwrap().result);
        assert_eq!(kept.len(), MAX_RESULTS);
        assert_eq!(kept[19].domain, "site20.fr");
    }

    /// Organic results as DataForSEO answered them on 2026-11-25 (#791).
    #[test]
    fn a_result_under_the_search_engines_own_address_is_its_breadcrumbs_site() {
        let goto = "https://google.com/goto?url=CAESewHEIkXX&gsessionid=q_XsxJmv";
        let items = json!([
            {"type": "organic", "rank_group": 1, "rank_absolute": 2, "page": 1,
             "domain": "google.com", "title": "5 arbres à chat design", "url": goto,
             "breadcrumb": "https://www.jardiland.com › Conseil & idées › Animaux"},
            // A video names no site.
            {"type": "organic", "rank_group": 2, "rank_absolute": 3, "page": 1,
             "domain": "google.com", "title": "Nos arbres à chat", "url": goto,
             "breadcrumb": "Plus de 14,9 k vues  ·  il y a 5 ans"},
            // The title is sometimes the address, cut short.
            {"type": "organic", "rank_group": 3, "rank_absolute": 4, "page": 1,
             "domain": "google.com", "title": "https://ma-deco-feline.fr/products/arbre-a-chat-or...",
             "url": goto, "breadcrumb": "https://ma-deco-feline.fr › products › arbre-a-chat-original"},
            {"type": "organic", "rank_group": 4, "rank_absolute": 5, "page": 1,
             "domain": "google.com", "title": "Arbre à chat", "url": goto,
             "breadcrumb": "https://arbreachat.net"},
            {"type": "organic", "rank_group": 5, "rank_absolute": 6, "page": 1,
             "domain": "www.google.com", "title": "No breadcrumb", "url": goto},
            // A page of the search engine's own sites is a site like another.
            {"type": "organic", "rank_group": 6, "rank_absolute": 7, "page": 1,
             "domain": "google.com", "title": "Aide", "url": goto,
             "breadcrumb": "https://support.google.com › websearch"},
        ]);
        let answer = json!({"status_code": 20000, "cost": 0.002, "tasks": [{"status_code": 20000,
            "cost": 0.002, "result": [{"items": items}]}]})
        .to_string();
        let kept = results(open::<SearchPage>(200, answer.as_bytes()).unwrap().result);
        let sites: Vec<_> = kept
            .iter()
            .map(|result| (result.position, result.domain.as_str(), result.url.as_str()))
            .collect();
        assert_eq!(
            sites,
            vec![
                (1, "www.jardiland.com", "https://www.jardiland.com"),
                (3, "ma-deco-feline.fr", "https://ma-deco-feline.fr"),
                (4, "arbreachat.net", "https://arbreachat.net"),
                (6, "support.google.com", "https://support.google.com"),
            ]
        );
    }

    #[tokio::test]
    async fn a_search_is_asked_for_the_first_page_from_the_country() {
        let (url, requests) = stand_in(SEARCH).await;
        let client = DataforseoClient::new("ops@example.com", "s3cret", Some(url));
        let found = client
            .first_results(" arbre à chat ", "fr", "FR")
            .await
            .unwrap();
        assert_eq!(found.results.len(), 2);
        assert_eq!(found.cost_usd_micros, 2_000);
        assert_eq!(client.most_results_usd_micros(), 4_000);

        {
            let requests = requests.lock().unwrap();
            assert_eq!(
                requests[1].line,
                "POST /v3/serp/google/organic/live/regular HTTP/1.1"
            );
            let sent: serde_json::Value = serde_json::from_str(&requests[1].body).unwrap();
            assert_eq!(
                sent,
                json!([{
                    "keyword": "arbre à chat",
                    "location_code": 2250,
                    "language_code": "fr",
                    "device": "desktop",
                    "depth": 20,
                }])
            );
        }
        for (keyword, country, language) in [("griffoir", "ZZ", "fr"), (" ", "FR", "fr")] {
            let err = client
                .first_results(keyword, country, language)
                .await
                .unwrap_err();
            assert!(matches!(err, KeywordError::Refused(_)), "{err}");
        }
    }

    fn body(code: u32, message: &str) -> String {
        json!({
            "status_code": 20000, "status_message": "Ok.", "cost": 0,
            "tasks": [{"status_code": code, "status_message": message, "cost": 0, "result": null}],
        })
        .to_string()
    }

    #[test]
    fn the_seed_comes_first_and_a_missing_figure_stays_missing() {
        let answer = open::<SuggestionsResult>(200, SUGGESTIONS.as_bytes()).unwrap();
        assert_eq!(answer.cost_usd_micros, 12_360);
        let rows = rows(answer.result);
        assert_eq!(
            rows,
            vec![
                Keyword {
                    keyword: "arbre à chat".into(),
                    volume: Some(110_000),
                    cpc_usd_cents: Some(38),
                    difficulty: Some(41),
                    intent: Some(Intent::Commercial),
                },
                Keyword {
                    keyword: "arbre à chat xxl".into(),
                    volume: Some(9_900),
                    cpc_usd_cents: Some(30),
                    difficulty: Some(12),
                    intent: Some(Intent::Transactional),
                },
                Keyword {
                    keyword: "fabriquer un arbre à chat".into(),
                    volume: Some(1_900),
                    cpc_usd_cents: None,
                    difficulty: None,
                    intent: None,
                },
            ]
        );
    }

    #[test]
    fn a_seed_nobody_searches_gives_no_rows() {
        // Said either as a task with no result, or as a result with no items.
        let none = body(40102, "No Search Results.");
        let answer = open::<SuggestionsResult>(200, none.as_bytes()).unwrap();
        assert!(rows(answer.result).is_empty());
        let empty = r#"{"status_code": 20000, "cost": 0.012, "tasks": [{"status_code": 20000,
            "cost": 0.012, "result": [{"seed_keyword_data": null, "items": null}]}]}"#;
        let answer = open::<SuggestionsResult>(200, empty.as_bytes()).unwrap();
        assert_eq!(answer.cost_usd_micros, 12_000);
        assert!(rows(answer.result).is_empty());
    }

    #[test]
    fn a_failure_is_one_to_ask_again_or_one_it_will_say_again() {
        let fails = |status: u16, body: &str| {
            open::<SuggestionsResult>(status, body.as_bytes())
                .err()
                .expect("a failure")
        };
        let again = |err: KeywordError| matches!(err, KeywordError::Unavailable(_));
        let refused = |err: KeywordError| matches!(err, KeywordError::Refused(_));

        // The task's own verdict, under HTTP 200.
        assert!(again(fails(200, &body(40202, "Rate limit exceeded."))));
        assert!(again(fails(200, &body(40209, "Too many queries."))));
        assert!(again(fails(200, &body(50000, "Internal Error."))));
        assert!(again(fails(200, &body(50401, "Timeout."))));
        assert!(refused(fails(200, &body(40501, "Invalid Field: 'x'."))));
        assert!(refused(fails(200, &body(40210, "Insufficient Funds."))));
        assert_eq!(
            fails(200, &body(40501, "Invalid Field: 'language_code'.")),
            KeywordError::Refused("Invalid Field: 'language_code'. (code 40501)".into())
        );

        // The call's verdict, whatever the HTTP status beside it.
        let unauthorized = r#"{"status_code": 40100, "status_message":
            "You are not authorized to access this resource.", "cost": 0, "tasks": null}"#;
        assert!(refused(fails(401, unauthorized)));
        assert!(refused(fails(200, unauthorized)));
        let payment = r#"{"status_code": 40200, "status_message": "Payment Required."}"#;
        assert!(refused(fails(402, payment)));

        // No body to read: the HTTP status alone.
        assert!(again(fails(502, "<html>Bad Gateway</html>")));
        assert!(again(fails(429, "")));
        assert!(refused(fails(403, "Forbidden")));
        assert!(again(fails(200, "<html>a proxy's page</html>")));
        assert!(again(fails(200, r#"{"status_code": 20000, "tasks": []}"#)));
    }

    #[test]
    fn only_the_countries_google_is_read_for_are_offered() {
        let answer = open::<LocationEntry>(200, PLACES.as_bytes()).unwrap();
        let located = located(answer.result);
        let places: Vec<_> = located
            .iter()
            .map(|l| {
                let languages: Vec<_> = l.place.languages.iter().map(|l| l.code.as_str()).collect();
                (l.place.country.as_str(), l.code, languages)
            })
            .collect();
        assert_eq!(
            places,
            vec![("FR", 2250, vec!["fr"]), ("US", 2840, vec!["en"])]
        );
    }

    /// One request as the stand-in read it.
    struct Request {
        line: String,
        authorization: String,
        body: String,
    }

    /// A stand-in for DataForSEO: the countries on a GET, Google Ads'
    /// languages, Martinique's places and its keywords at their addresses,
    /// `suggestions` on any other POST, keeping what it was sent.
    async fn stand_in(suggestions: &'static str) -> (String, Arc<Mutex<Vec<Request>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn({
            let requests = requests.clone();
            async move {
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut read = Vec::new();
                    let mut chunk = [0; 4096];
                    // The head, then as much body as it announces.
                    let (head, body) = loop {
                        let n = socket.read(&mut chunk).await.unwrap();
                        read.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&read).into_owned();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    line.to_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            if body.len() >= length || n == 0 {
                                break (head.to_owned(), body.to_owned());
                            }
                        }
                    };
                    let line = head.lines().next().unwrap_or_default().to_owned();
                    let authorization = head
                        .lines()
                        .find_map(|line| {
                            line.to_lowercase()
                                .starts_with("authorization:")
                                .then(|| line["authorization:".len()..].trim().to_owned())
                        })
                        .unwrap_or_default();
                    let path = line.split(' ').nth(1).unwrap_or_default();
                    let answer = if path.ends_with("/google_ads/languages") {
                        ADS_LANGUAGES.to_owned()
                    } else if path.ends_with("/locations/mq") {
                        MQ_PLACES.to_owned()
                    } else if path.contains("/locations/") {
                        // As answered for `zz` on 2026-12-18.
                        self::body(40501, "Invalid Field: 'country'.")
                    } else if line.starts_with("GET ") {
                        PLACES.to_owned()
                    } else if path.ends_with("/keywords_for_keywords/live") {
                        ADS_KEYWORDS.to_owned()
                    } else {
                        suggestions.to_owned()
                    };
                    requests.lock().unwrap().push(Request {
                        line,
                        authorization,
                        body,
                    });
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
            }
        });
        (url, requests)
    }

    #[tokio::test]
    async fn a_seed_is_asked_under_the_login_for_the_country_by_its_code() {
        let (url, requests) = stand_in(SUGGESTIONS).await;
        let client = DataforseoClient::new("ops@example.com", "s3cret", Some(format!("{url}/")));

        let found = client
            .suggestions(" arbre à chat ", "fr", "FR")
            .await
            .unwrap();
        assert_eq!(found.rows.len(), 3);
        assert_eq!(found.cost_usd_micros, 12_360);
        // A second seed reads the countries from what the first kept.
        client.suggestions("griffoir", "FR", "fr").await.unwrap();

        let requests = requests.lock().unwrap();
        let lines: Vec<_> = requests.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(
            lines,
            vec![
                "GET /v3/dataforseo_labs/locations_and_languages HTTP/1.1",
                "POST /v3/dataforseo_labs/google/keyword_suggestions/live HTTP/1.1",
                "POST /v3/dataforseo_labs/google/keyword_suggestions/live HTTP/1.1",
            ]
        );
        let login = base64::engine::general_purpose::STANDARD.encode("ops@example.com:s3cret");
        for request in requests.iter() {
            assert_eq!(request.authorization, format!("Basic {login}"));
        }
        let sent: serde_json::Value = serde_json::from_str(&requests[1].body).unwrap();
        assert_eq!(
            sent,
            json!([{
                "keyword": "arbre à chat",
                "location_code": 2250,
                "language_code": "fr",
                "include_seed_keyword": true,
                "limit": 1000,
            }])
        );
    }

    #[tokio::test]
    async fn a_country_or_a_language_it_has_nothing_for_is_refused_unasked() {
        let (url, requests) = stand_in(SUGGESTIONS).await;
        let client = DataforseoClient::new("login", "password", Some(url));
        for (seed, country, language) in [
            ("griffoir", "ZZ", "fr"),
            ("griffoir", "FR", "en"),
            // Spanish in the United States is held for Bing alone.
            ("griffoir", "US", "es"),
            (" ", "FR", "fr"),
        ] {
            let err = client
                .suggestions(seed, country, language)
                .await
                .unwrap_err();
            assert!(matches!(err, KeywordError::Refused(_)), "{err}");
        }
        let posts = requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.line.starts_with("POST "))
            .count();
        assert_eq!(posts, 0);
    }

    #[tokio::test]
    async fn a_source_that_does_not_answer_is_unavailable() {
        // Bound, then closed: nothing listens there.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let client = DataforseoClient::new("login", "s3cret", Some(url));
        let err = client.places().await.unwrap_err();
        assert!(matches!(err, KeywordError::Unavailable(_)), "{err}");
        assert!(!err.to_string().contains("s3cret"), "{err}");
        let err = client
            .suggestions("griffoir", "FR", "fr")
            .await
            .unwrap_err();
        assert!(matches!(err, KeywordError::Unavailable(_)), "{err}");
    }

    #[tokio::test]
    async fn the_countries_are_read_once_and_kept() {
        let (url, requests) = stand_in(SUGGESTIONS).await;
        let client = DataforseoClient::new("login", "password", Some(url));
        for _ in 0..3 {
            let places = client.places().await.unwrap();
            assert_eq!(places.len(), 2);
            assert_eq!(places[0].name, "France");
        }
        assert_eq!(requests.lock().unwrap().len(), 1);
    }
}
