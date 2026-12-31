//! The languages the shop is read in, and the addresses of each.
//!
//! The host routes its pages at the addresses of one language, its base
//! (`/boutique`, `/mentions-legales` for a storefront written in French).
//! The shop's main language is read at an address without a prefix, and
//! each of its other languages under its own (`/en/…`); a language that is
//! not the base may also name the pages its own way (`/en/shop`,
//! `/en/legal-notice`). [`Localized`] turns the address a visitor asked for
//! into the one the router knows, and the addresses in the answer back into
//! the visitor's language: every link, form and redirect of a page, the
//! merchant's own links in a page or an announcement among them.
//!
//! Which languages a shop is read in is the merchant's choice
//! ([`shop_languages`]); a storefront serves those it has words for
//! ([`Spoken`], which the host puts in the router's context) and leaves the
//! others out.
//!
//! A language may also be worded for one country (`en-gb`): one more set of
//! addresses, under the code (`/en-gb/…`), which names the pages as its
//! language does, shows what the country says where it says something of
//! its own, and is priced for that country ([`AddressCountry`]). A search
//! engine is told which country it is for by [`hreflang`].

pub use timada_core::languages::{country_of, hreflang, language_of};
use timada_core::languages::{is_country_language, wording_rank};
use topcoat_core::{
    context::{Cx, context, try_context},
    error::{Error, Result},
};
use topcoat_core_macro::memoize;
use topcoat_l10n::{Locale, try_locale};
use topcoat_router::{
    Body, HeaderValue, Layer, LayerFuture, Method, Next, Path,
    error::{RedirectError, SeeOther, redirect, redirect_permanent, rewrite},
    header::{CONTENT_LENGTH, CONTENT_TYPE, LOCATION},
    request::{method, original_uri, uri},
    response::{IntoResponse, Response},
    to_bytes,
};

use crate::browser::{COUNTRY_PARAM, OWN_PRICES};
use crate::{
    AddressCountry, AddressLanguage, Category, MoneyFormat, ReadIn, absolute_url, paths_in,
    shop_languages,
};

/// What a storefront speaks: the languages it has words for, and how it
/// names its pages in each. The host puts it in the router's context
/// (`.with(spoken)`), for [`Localized`] and [`speaking`] to read.
#[derive(Clone, Copy)]
pub struct Spoken {
    /// The language the pages are routed in, and the one a shop that set
    /// no language is read in.
    pub base: &'static str,
    /// The languages the storefront has words for, the base among them.
    pub languages: &'static [&'static str],
    /// The pages a language names its own way: the first part of the path,
    /// as the base names it then as that language does. Nothing for the
    /// base.
    pub routes: fn(&str) -> &'static [(&'static str, &'static str)],
    /// The attributes of a page that hold an address of the shop, besides
    /// `href`, `action` and `formaction`: the ones the host's scripts read
    /// (`data-search`).
    pub attributes: &'static [&'static str],
    /// How an amount is written for a visitor reading a language, by the
    /// pages and by the library's totals alike. The context it is given
    /// already carries the language's locale.
    pub amounts: fn(&Cx, &str) -> MoneyFormat,
}

/// The first parts of a path that are the same address in every language:
/// what search engines and the library's own callers read. The sitemap's
/// index is one of them; the files it lists are a language's each.
const UNLOCALIZED: &[&str] = &["robots.txt", "sitemap.xml", "store", "favicon.ico"];

/// The attributes of a page that hold an address of the shop, in any
/// storefront.
const ADDRESS_ATTRIBUTES: &[&str] = &["href", "action", "formaction"];

/// The languages the shop is read in here: the one at the addresses
/// without a prefix, and the ones under theirs, a language worded for a
/// country (`en-gb`) among them.
#[derive(Clone)]
pub struct Languages {
    pub main: &'static str,
    pub others: Vec<&'static str>,
    spoken: Spoken,
}

/// A language worded for a country, kept for as long as the program runs:
/// there are only so many (a language of the list and a country), and the
/// rest of the library names a language by a `&'static str`.
fn kept(code: &str) -> &'static str {
    static KEPT: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut kept = KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match kept.iter().find(|known| **known == code) {
        Some(known) => known,
        None => {
            let code: &'static str = Box::leak(code.to_owned().into_boxed_str());
            kept.push(code);
            code
        }
    }
}

impl Languages {
    /// What the merchant chose, kept to the languages this storefront has
    /// words for. A main language it has none for leaves the shop in
    /// the base. `others` may name a language worded for a country
    /// (`en-gb`), which is kept when the storefront has words for its
    /// language; they come by language, each before its countries.
    pub fn of(spoken: Spoken, main: &str, others: &[String]) -> Self {
        let known = |code: &str| {
            spoken
                .languages
                .iter()
                .copied()
                .find(|known| *known == code)
        };
        let main = known(main).unwrap_or(spoken.base);
        let mut others: Vec<&'static str> = others
            .iter()
            .filter_map(|code| {
                if is_country_language(code) {
                    known(language_of(code)).map(|_| kept(code))
                } else {
                    known(code)
                }
            })
            .filter(|code| *code != main)
            .collect();
        others.sort_by_key(|code| wording_rank(code));
        others.dedup();
        Languages {
            main,
            others,
            spoken,
        }
    }

    /// The address that is for `country` (two letters, upper case) in the
    /// language of `beside`, if the shop has one. The country's address in
    /// another language is no answer: a page goes by other slugs there, so
    /// the same path under it names nothing (#1136), and a visitor reading
    /// Dutch is not moved to French for having said they are in Belgium.
    pub fn for_country(&self, country: &str, beside: &str) -> Option<&'static str> {
        self.others.iter().copied().find(|code| {
            country_of(code).as_deref() == Some(country) && language_of(code) == language_of(beside)
        })
    }

    /// The address in the language of `code` that is for no country, if
    /// the shop has one.
    pub fn plain(&self, code: &str) -> Option<&'static str> {
        let language = language_of(code);
        self.all().find(|known| *known == language)
    }

    /// A shop that set no language: read in the storefront's base alone.
    pub fn base_only(spoken: Spoken) -> Self {
        Languages {
            main: spoken.base,
            others: Vec::new(),
            spoken,
        }
    }

    /// Every language, the main one first.
    pub fn all(&self) -> impl Iterator<Item = &'static str> + '_ {
        std::iter::once(self.main).chain(self.others.iter().copied())
    }

    /// Whether every address is its French one: nothing to turn.
    fn untouched(&self) -> bool {
        self.main == self.spoken.base && self.others.is_empty()
    }

    /// The language an address a visitor asked for is in, and the French
    /// path the router knows it by. A query or a fragment stays on.
    pub fn read(&self, visible: &str) -> (&'static str, String) {
        let (path, rest) = split(visible);
        let mut segments = path.trim_start_matches('/').splitn(2, '/');
        let first = segments.next().unwrap_or_default();
        let (language, path) = match self.others.iter().find(|code| **code == first) {
            Some(language) => (
                *language,
                format!("/{}", segments.next().unwrap_or_default()),
            ),
            None => (self.main, path.to_owned()),
        };
        (
            language,
            format!(
                "{}{rest}",
                renamed(self.spoken, language_of(language), &path, false)
            ),
        )
    }

    /// The address `language` reads the French path `internal` at. An
    /// address already in that language, or one that is the same in every
    /// language, comes back as it is; so does one written under another
    /// language of the shop, but for the visitor's own language read at
    /// its country's address, which stays there.
    pub fn write(&self, language: &str, internal: &str) -> String {
        let (path, rest) = split(internal);
        let first = path
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or_default();
        if !path.starts_with('/') || path.starts_with("//") || UNLOCALIZED.contains(&first) {
            return internal.to_owned();
        }
        if language == self.main {
            return format!("{}{rest}", renamed(self.spoken, language, path, true));
        }
        if first == language {
            return internal.to_owned();
        }
        // A link written with a language of the shop (`/en/shop` in an
        // English text) is already an address. Read at a country's
        // address of that very language (`/en-gb`), it stays under the
        // country's; any other is where its writer meant it to lead.
        if self.others.contains(&first) {
            return if first == language_of(language) {
                format!("/{language}{}{rest}", &path[1 + first.len()..])
            } else {
                internal.to_owned()
            };
        }
        let path = renamed(self.spoken, language_of(language), path, true);
        let path = if path == "/" { String::new() } else { path };
        format!("/{language}{path}{rest}")
    }

    /// The addresses every language of the shop reads the French paths
    /// `internal` at, each once, the main language's first: what a
    /// `robots.txt` keeps crawlers out of. Written for the main language
    /// alone, the cart and the accounts of every other language stay open
    /// to them (#1116).
    pub fn in_every_language(&self, internal: &[&str]) -> Vec<String> {
        let mut addresses = Vec::new();
        for language in self.all() {
            for path in internal {
                let there = self.write(language, path);
                if !addresses.contains(&there) {
                    addresses.push(there);
                }
            }
        }
        addresses
    }
}

/// An address under a language, or a language worded for a country, the
/// shop is not read in (any more): see [`Languages::left`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftAddress {
    /// What its addresses were under: `en`, `en-gb`.
    pub code: String,
    /// The country it was for, two letters, upper case, when it was a
    /// country's.
    pub country: Option<String>,
    /// The same page where the shop still reads that language, a country's
    /// address going by its language's names and slugs: `/en/cats/collar`
    /// for `/en-gb/cats/collar`, `/chats/collier` for `/fr-be/chats/collier`
    /// in a French shop. `None` when the language went whole.
    pub same_page: Option<String>,
    /// The rest of the path, its first part named as French names it: what
    /// the main language may still read (`/boutique` for `/en/shop`).
    pub internal: String,
}

impl Languages {
    /// What `path` (no query) was, when its first part is a language, or
    /// one worded for a country, that the shop is not read in: the
    /// addresses of a language the merchant took off, which search
    /// engines, ads and links still lead to. `None` for any other path.
    pub fn left(&self, path: &str) -> Option<LeftAddress> {
        let trimmed = path.trim_start_matches('/');
        let (first, rest) = trimmed.split_once('/').unwrap_or((trimmed, ""));
        if !timada_core::languages::is_wording(first) || self.all().any(|known| known == first) {
            return None;
        }
        let internal = renamed(self.spoken, language_of(first), &format!("/{rest}"), false);
        let country = country_of(first);
        let same_page = country
            .as_ref()
            .and_then(|_| self.plain(first))
            .map(|plain| self.write(plain, &internal));
        Some(LeftAddress {
            code: first.to_owned(),
            country,
            same_page,
            internal,
        })
    }
}

/// A path apart from its query and its fragment.
fn split(address: &str) -> (&str, &str) {
    let end = address.find(['?', '#']).unwrap_or(address.len());
    address.split_at(end)
}

/// `path` with its first part named as `language` names it (`to_language`)
/// or as French does.
fn renamed(spoken: Spoken, language: &str, path: &str, to_language: bool) -> String {
    let trimmed = path.trim_start_matches('/');
    let (first, rest) = match trimmed.split_once('/') {
        Some((first, rest)) => (first, Some(rest)),
        None => (trimmed, None),
    };
    let name = (spoken.routes)(language)
        .iter()
        .find(|(french, theirs)| first == if to_language { *french } else { *theirs })
        .map(|(french, theirs)| if to_language { *theirs } else { *french });
    match (name, rest) {
        (Some(name), Some(rest)) => format!("/{name}/{rest}"),
        (Some(name), None) => format!("/{name}"),
        (None, _) => path.to_owned(),
    }
}

/// Says, once a language, that the merchant chose one this storefront has
/// no words for: it has no address here until the host words it.
fn unspoken(spoken: Spoken, main: &str, others: &[String]) {
    static TOLD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    for language in std::iter::once(main).chain(others.iter().map(String::as_str)) {
        if spoken.languages.contains(&language_of(language)) {
            continue;
        }
        let mut told = TOLD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !told.iter().any(|known| known == language) {
            told.push(language.to_owned());
            tracing::warn!(
                language,
                "the shop is read in a language this storefront has no words for: it is left out"
            );
        }
    }
}

/// The languages the shop is read in here, read once per request. A copy
/// that cannot say leaves the shop in French, as one that was never told.
#[memoize]
pub async fn languages(cx: &Cx) -> Languages {
    let spoken = *context::<Spoken>(cx);
    match shop_languages(cx).await {
        Ok(Some(set)) => {
            let others = set.addressed();
            unspoken(spoken, &set.main, &others);
            Languages::of(spoken, &set.main, &others)
        }
        Ok(None) => Languages::base_only(spoken),
        Err(err) => {
            tracing::warn!(error = %err, "cannot read the shop's languages: answering in the base one");
            Languages::base_only(spoken)
        }
    }
}

/// The language a visitor reads this page in, as its address says, and
/// the shop's other ones.
pub struct Speaking<'a> {
    languages: &'a Languages,
    /// The visitor's: a language, or one worded for a country (`en-gb`).
    pub language: &'static str,
    /// The French path of the address they asked for, without its query.
    pub internal: String,
}

/// What the address of this request says of the visitor's language.
pub async fn speaking(cx: &Cx) -> Speaking<'_> {
    let languages = languages(cx).await;
    let (language, internal) = languages.read(original_uri(cx).path());
    Speaking {
        languages,
        language,
        internal,
    }
}

impl Speaking<'_> {
    /// The country the address is for, two letters, upper case: none at a
    /// language's own.
    pub fn country(&self) -> Option<String> {
        country_of(self.language)
    }

    /// Whether a visitor here who picks `country` has somewhere to read
    /// its prices in the language they are reading: anywhere from a
    /// language's own address, which shows any country's; from a
    /// country's address, at the picked country's own in that language or
    /// at the language's.
    pub fn leads_to(&self, country: &str) -> bool {
        self.country().is_none_or(|here| here == country)
            || self.languages.for_country(country, self.language).is_some()
            || self.languages.plain(self.language).is_some()
    }

    /// The address the visitor's language reads the French path
    /// `internal` at. The links of a page need none of this, [`Localized`]
    /// turns them; an address written elsewhere (in data for a search
    /// engine, in an answer a script reads) does.
    pub fn path(&self, internal: &str) -> String {
        self.languages.write(self.language, internal)
    }

    /// [`path`](Self::path), as a whole address: what a search engine or
    /// a shared link is given.
    pub fn absolute(&self, cx: &Cx, internal: &str) -> String {
        absolute_url(cx, &self.path(internal))
    }

    /// The whole address of the French path `internal` in each language
    /// of the shop, the main one first: none for a shop read in one
    /// language. `elsewhere` gives the French path of the languages that
    /// read the page at another one (a product goes by another slug in
    /// each).
    pub fn alternates(
        &self,
        cx: &Cx,
        internal: &str,
        elsewhere: &[(&'static str, String)],
    ) -> Vec<(&'static str, String)> {
        if self.languages.others.is_empty() {
            return Vec::new();
        }
        self.languages
            .all()
            .map(|language| {
                let path = elsewhere
                    .iter()
                    .find(|(theirs, _)| *theirs == language)
                    .map_or(internal, |(_, path)| path.as_str());
                (
                    language,
                    absolute_url(cx, &self.languages.write(language, path)),
                )
            })
            .collect()
    }

    /// The whole address of the French path `internal` in every language
    /// of the shop, the main one first: one for a shop read in one.
    pub fn in_each(&self, cx: &Cx, internal: &str) -> Vec<String> {
        self.languages
            .all()
            .map(|language| absolute_url(cx, &self.languages.write(language, internal)))
            .collect()
    }

    /// The French path each language reads a page at, when it is `path`
    /// of the language's own slug: `canonical`'s query stays on.
    pub fn elsewhere(
        &self,
        canonical: &str,
        path: impl Fn(&str) -> String,
    ) -> Vec<(&'static str, String)> {
        let query = split(canonical).1;
        self.languages
            .all()
            .map(|language| (language, format!("{}{query}", path(language))))
            .collect()
    }
}

/// The locale the pages take their sentences from for a visitor reading
/// `language`: its own, else the base's. A country's (`en-GB`) reads its
/// language's sentences where the host has none for the country.
fn wording(spoken: Spoken, language: &str) -> Option<Locale> {
    hreflang(language)
        .parse()
        .ok()
        .or_else(|| spoken.base.parse().ok())
}

/// Whether the request is a browser going to a page, as opposed to a
/// script of a page asking for something: what the browser says
/// (`Sec-Fetch-Mode: navigate`), and for one that does not say, whether it
/// asks for a page the way a navigation does (`Accept` names
/// `application/xhtml+xml`, which a script's request never does unasked).
pub fn navigating(cx: &Cx) -> bool {
    let Some(headers) = topcoat_router::request::try_headers(cx) else {
        return false;
    };
    match headers.get("sec-fetch-mode") {
        Some(mode) => mode.as_bytes() == b"navigate",
        None => headers
            .get(topcoat_router::header::ACCEPT)
            .and_then(|accept| accept.to_str().ok())
            .is_some_and(|accept| accept.contains("application/xhtml+xml")),
    }
}

/// `address` without what chooses a country in its query (`country=GB`),
/// and what that was.
fn without_country(address: &str) -> (String, Option<String>) {
    let (path, rest) = split(address);
    let Some(query) = rest.strip_prefix('?') else {
        return (address.to_owned(), None);
    };
    let (query, fragment) = match query.find('#') {
        Some(at) => query.split_at(at),
        None => (query, ""),
    };
    let mut asked = None;
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            if name == COUNTRY_PARAM {
                asked = Some(value.trim().to_owned());
                false
            } else {
                !pair.is_empty()
            }
        })
        .collect();
    let query = if kept.is_empty() {
        String::new()
    } else {
        format!("?{}", kept.join("&"))
    };
    (format!("{path}{query}{fragment}"), asked)
}

impl Languages {
    /// Where a visitor at `language`'s address who asks for another
    /// country (`?country=DE` on the French path `internal`, from the
    /// country chooser, a feed or an older link) is sent: that country's
    /// own address in their language when the shop has one, and away from
    /// a country's address to its language's own, still asking, when the
    /// shop has that. `None` leaves them where they are, the page priced
    /// for the country asked: the language never changes, so the path
    /// names the same page where they land.
    pub fn elsewhere_for(&self, language: &'static str, internal: &str) -> Option<String> {
        let (bare, asked) = without_country(internal);
        let asked = asked?;
        let here = country_of(language);
        if !asked.eq_ignore_ascii_case(OWN_PRICES) {
            let country = asked.to_ascii_uppercase();
            if here.as_deref() == Some(country.as_str()) {
                // Already there: the address says it.
                return Some(self.write(language, &bare));
            }
            if let Some(theirs) = self.for_country(&country, language) {
                return Some(self.write(theirs, &bare));
            }
        }
        // No address of its own: a country's address cannot show it.
        here?;
        let plain = self.plain(language)?;
        Some(self.write(plain, internal))
    }
}

/// Where each language of the shop reads a category's page: the language,
/// then the French path of its page there (each part of it the slug of
/// that language). Nothing for a shop read in one language.
pub async fn category_elsewhere(
    cx: &Cx,
    category: &Category,
) -> Result<Vec<(&'static str, String)>> {
    let languages = languages(cx).await;
    let mut there = Vec::new();
    if languages.others.is_empty() {
        return Ok(there);
    }
    for language in languages.all() {
        let paths = paths_in(cx, (language != languages.main).then_some(language)).await?;
        if let Some(path) = paths.category(&category.id) {
            there.push((language, path.to_owned()));
        }
    }
    Ok(there)
}

/// The path `language` reads the page at among `there`, else `fallback`.
pub fn there(there: &[(&'static str, String)], language: &str, fallback: &str) -> String {
    there
        .iter()
        .find(|(theirs, _)| *theirs == language)
        .map_or(fallback, |(_, path)| path.as_str())
        .to_owned()
}

/// The code of the language the pages word this request in: the
/// language alone at a country's address (`en` at `/en-gb/…`).
pub fn spoken(cx: &Cx) -> String {
    try_locale(cx).map_or_else(
        || context::<Spoken>(cx).base.to_owned(),
        |locale| language_of(&locale.to_string()).to_ascii_lowercase(),
    )
}

/// Wraps every request; register it on the router with no path.
pub struct Localized;

impl Layer for Localized {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            let spoken = *context::<Spoken>(cx);
            let languages = languages(cx).await;
            let asked = original_uri(cx);
            let visible = asked
                .path_and_query()
                .map_or(asked.path(), |whole| whole.as_str());
            let (language, internal) = languages.read(visible);
            // A visitor who picks another country goes to its address, or
            // leaves a country's: a page a script asks for (the checkout,
            // priced again in place) stays where it is.
            if uri(cx) == asked
                && navigating(cx)
                && matches!(*method(cx), Method::GET | Method::HEAD)
                && let Some(there) = languages.elsewhere_for(language, &internal)
                && there != visible
            {
                return Err(redirect(there).into());
            }
            // What the pages word their own sentences in, from here on.
            let worded;
            let cx = match wording(spoken, language) {
                Some(locale) if try_locale(cx).is_none() => {
                    worded = cx.with(locale);
                    &worded
                }
                _ => cx,
            };
            // And how they, and the library, write an amount.
            let priced;
            let cx = if try_context::<MoneyFormat>(cx).is_some() {
                cx
            } else {
                priced = cx.with((spoken.amounts)(cx, language_of(language)));
                &priced
            };
            if languages.untouched() {
                return next.run(cx, body).await;
            }
            // In a shop read in several languages, the one of the address
            // is the one the shop writes to the shopper in.
            let addressed;
            let cx = if languages.others.is_empty() || try_context::<AddressLanguage>(cx).is_some()
            {
                cx
            } else {
                addressed = cx.with(AddressLanguage::new(language_of(language)));
                &addressed
            };
            // And the country of the address is the one its pages are
            // priced for.
            let country = country_of(language);
            let placed;
            let cx = match &country {
                Some(country) if try_context::<AddressCountry>(cx).is_none() => {
                    placed = cx.with(AddressCountry::new(country.clone()));
                    &placed
                }
                _ => cx,
            };
            // The first time through, the address is still the visitor's.
            if uri(cx) == asked {
                let proper = languages.write(language, &internal);
                if proper != visible && matches!(*method(cx), Method::GET | Method::HEAD) {
                    // One address a page and a language: `/en/boutique`
                    // is read at `/en/shop`.
                    return Err(redirect_permanent(proper).into());
                }
                if internal != visible {
                    let sent = rewrite(internal, body);
                    // What the library's readers word the catalogue in:
                    // the main language needs no saying.
                    let sent = match wording(spoken, language) {
                        Some(locale) => sent.with(locale),
                        None => sent,
                    };
                    let sent = sent.with(context::<MoneyFormat>(cx).clone());
                    let sent = match try_context::<AddressLanguage>(cx) {
                        Some(addressed) => sent.with(addressed.clone()),
                        None => sent,
                    };
                    let sent = match try_context::<AddressCountry>(cx) {
                        Some(placed) => sent.with(placed.clone()),
                        None => sent,
                    };
                    return Err(if language == languages.main {
                        sent.into()
                    } else {
                        sent.with(ReadIn::new(language)).into()
                    });
                }
            }
            let answer = next.run(cx, body).await;
            if language == spoken.base && languages.main == spoken.base {
                return answer;
            }
            let mut response = match answer {
                Ok(response) => response,
                Err(err) => redirection(cx, err)?,
            };
            if let Some(to) = response
                .headers()
                .get(LOCATION)
                .and_then(|to| to.to_str().ok())
                .map(|to| languages.write(language, to))
                && let Ok(to) = HeaderValue::from_str(&to)
            {
                response.headers_mut().insert(LOCATION, to);
            }
            let html = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|kind| kind.to_str().ok())
                .is_some_and(|kind| kind.starts_with("text/html"));
            if !html {
                return Ok(response);
            }
            let (mut parts, body) = response.into_parts();
            let bytes = to_bytes(body, usize::MAX).await?;
            let page = match std::str::from_utf8(&bytes) {
                Ok(page) => {
                    with_addresses(page, spoken.attributes, |to| languages.write(language, to))
                }
                Err(_) => return Ok(Response::from_parts(parts, Body::from(bytes))),
            };
            parts.headers.remove(CONTENT_LENGTH);
            Ok(Response::from_parts(parts, Body::from(page)))
        })
    }
}

/// The answer a redirect raised as an error stands for; any other error
/// comes back as it was.
fn redirection(cx: &Cx, err: Error) -> Result<Response> {
    let err = match err.downcast_cloned::<RedirectError>() {
        Ok(redirect) => return redirect.into_response(cx),
        Err(err) => err,
    };
    match err.downcast_cloned::<SeeOther>() {
        Ok(redirect) => redirect.into_response(cx),
        Err(err) => Err(err),
    }
}

/// `page` with every address of the shop it holds turned by `write`: the
/// values of [`ADDRESS_ATTRIBUTES`] and of the host's own `attributes` that
/// are a path of this site.
fn with_addresses(page: &str, attributes: &[&str], write: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(page.len() + page.len() / 50);
    let mut rest = page;
    while let Some(at) = rest.find("=\"/") {
        let (before, after) = rest.split_at(at);
        let value = &after[2..];
        let end = value.find('"').unwrap_or(value.len());
        // A link that names its language (`hreflang`) goes to another
        // one's address on purpose.
        let tag = before.rfind('<').map_or(before, |open| &before[open..]);
        let named = !tag.contains(" hreflang=")
            && ADDRESS_ATTRIBUTES.iter().chain(attributes).any(|name| {
                before
                    .strip_suffix(name)
                    .is_some_and(|ahead| ahead.ends_with(|c: char| c.is_ascii_whitespace()))
            });
        out.push_str(before);
        out.push_str("=\"");
        if named {
            out.push_str(&write(&value[..end]));
        } else {
            out.push_str(&value[..end]);
        }
        rest = &value[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGLISH_ROUTES: &[(&str, &str)] = &[
        ("boutique", "shop"),
        ("mentions-legales", "legal-notice"),
        ("support-client", "support"),
    ];

    const SPOKEN: Spoken = Spoken {
        base: "fr",
        languages: &["fr", "en"],
        routes: |language| match language {
            "en" => ENGLISH_ROUTES,
            _ => &[],
        },
        attributes: &["data-search"],
        amounts: |_, _| MoneyFormat::default(),
    };

    fn french_and_english() -> Languages {
        Languages::of(
            SPOKEN,
            "fr",
            &["en".to_owned(), "de".to_owned(), "fr".to_owned()],
        )
    }

    #[test]
    fn a_shop_is_read_in_the_languages_the_storefront_has_words_for() {
        let shop = french_and_english();
        assert_eq!((shop.main, shop.others), ("fr", vec!["en"]));
        // A main language without words here leaves the shop in French.
        let german = Languages::of(SPOKEN, "de", &["en".to_owned()]);
        assert_eq!((german.main, german.others), ("fr", vec!["en"]));
        assert!(Languages::base_only(SPOKEN).untouched());
        assert!(!french_and_english().untouched());
    }

    #[test]
    fn an_address_says_its_language_and_its_french_path() {
        let shop = french_and_english();
        let read = |visible: &str| {
            let (language, internal) = shop.read(visible);
            (language, internal)
        };
        assert_eq!(read("/"), ("fr", "/".to_owned()));
        assert_eq!(
            read("/boutique?page=2"),
            ("fr", "/boutique?page=2".to_owned())
        );
        assert_eq!(read("/en"), ("en", "/".to_owned()));
        assert_eq!(read("/en/"), ("en", "/".to_owned()));
        assert_eq!(
            read("/en/shop?page=2"),
            ("en", "/boutique?page=2".to_owned())
        );
        assert_eq!(
            read("/en/legal-notice"),
            ("en", "/mentions-legales".to_owned())
        );
        assert_eq!(read("/en/p/cat-tree"), ("en", "/p/cat-tree".to_owned()));
        // English names mean nothing in French, nor a language the shop
        // is not read in.
        assert_eq!(read("/shop"), ("fr", "/shop".to_owned()));
        assert_eq!(read("/de/p/x"), ("fr", "/de/p/x".to_owned()));
        // Only the first part of a path is a page's name.
        assert_eq!(read("/en/p/shop"), ("en", "/p/shop".to_owned()));
    }

    #[test]
    fn what_crawlers_stay_out_of_is_said_in_every_language() {
        let shop = french_and_english();
        assert_eq!(
            shop.in_every_language(&["/cart", "/support-client", "/store"]),
            [
                "/cart",
                "/support-client",
                "/store",
                "/en/cart",
                "/en/support"
            ]
        );
        // A shop read in one language says each once.
        assert_eq!(
            Languages::base_only(SPOKEN).in_every_language(&["/cart"]),
            ["/cart"]
        );
    }

    #[test]
    fn a_french_path_is_written_in_each_language() {
        let shop = french_and_english();
        assert_eq!(shop.write("fr", "/boutique"), "/boutique");
        assert_eq!(shop.write("en", "/"), "/en");
        assert_eq!(shop.write("en", "/?q=1"), "/en?q=1");
        assert_eq!(
            shop.write("en", "/boutique?page=2#top"),
            "/en/shop?page=2#top"
        );
        assert_eq!(shop.write("en", "/support-client"), "/en/support");
        assert_eq!(shop.write("en", "/p/arbre-a-chat"), "/en/p/arbre-a-chat");
        // Already written, it stays; so does what has one address.
        assert_eq!(shop.write("en", "/en/shop"), "/en/shop");
        assert_eq!(shop.write("en", "/en"), "/en");
        assert_eq!(shop.write("en", "/robots.txt"), "/robots.txt");
        assert_eq!(shop.write("en", "/sitemap.xml"), "/sitemap.xml");
        assert_eq!(
            shop.write("en", "/sitemap-products.xml?part=1"),
            "/en/sitemap-products.xml?part=1"
        );
        assert_eq!(shop.write("en", "/store/status"), "/store/status");
        assert_eq!(shop.write("en", "//cdn.example/x"), "//cdn.example/x");
        assert_eq!(
            shop.write("en", "https://example.com/boutique"),
            "https://example.com/boutique"
        );
        // What a visitor asked for reads back to the same address.
        for visible in ["/en", "/en/shop", "/en/p/x?v=1", "/boutique", "/"] {
            let (language, internal) = shop.read(visible);
            assert_eq!(shop.write(language, &internal), visible);
        }
    }

    #[test]
    fn a_shop_whose_main_language_is_english_names_its_pages_in_english() {
        let shop = Languages::of(SPOKEN, "en", &["fr".to_owned()]);
        assert_eq!(
            shop.read("/legal-notice"),
            ("en", "/mentions-legales".to_owned())
        );
        assert_eq!(
            shop.read("/fr/mentions-legales"),
            ("fr", "/mentions-legales".to_owned())
        );
        assert_eq!(shop.write("en", "/mentions-legales"), "/legal-notice");
        assert_eq!(
            shop.write("fr", "/mentions-legales"),
            "/fr/mentions-legales"
        );
        assert_eq!(shop.write("fr", "/"), "/fr");
        // The French name is not the page's address in English.
        let (language, internal) = shop.read("/mentions-legales");
        assert_eq!(shop.write(language, &internal), "/legal-notice");
    }

    #[test]
    fn the_addresses_of_a_page_follow_the_language() {
        let shop = french_and_english();
        let page = r#"<a class="x" href="/boutique?page=2">A</a><form method="post" action="/cart/add"><button formaction="/cart/remove"></button></form><img src="/media/a.webp"><a href="https://else.example/boutique">B</a><div data-href="/boutique" data-search="/search"></div><a href="/en/shop">C</a><input value="/boutique"><a hreflang="fr" href="/boutique">Français</a>"#;
        assert_eq!(
            with_addresses(page, SPOKEN.attributes, |to| shop.write("en", to)),
            r#"<a class="x" href="/en/shop?page=2">A</a><form method="post" action="/en/cart/add"><button formaction="/en/cart/remove"></button></form><img src="/media/a.webp"><a href="https://else.example/boutique">B</a><div data-href="/boutique" data-search="/en/search"></div><a href="/en/shop">C</a><input value="/boutique"><a hreflang="fr" href="/boutique">Français</a>"#
        );
        assert_eq!(
            with_addresses("no address", &[], |to| to.to_owned()),
            "no address"
        );
    }

    fn with_countries() -> Languages {
        Languages::of(
            SPOKEN,
            "fr",
            &[
                "en-us".to_owned(),
                "en".to_owned(),
                "fr-be".to_owned(),
                "en-gb".to_owned(),
                // German has no words here: neither has Switzerland's.
                "de-ch".to_owned(),
            ],
        )
    }

    #[test]
    fn a_language_worded_for_a_country_has_its_own_addresses() {
        let shop = with_countries();
        assert_eq!(shop.others, ["en", "en-gb", "en-us", "fr-be"]);
        assert_eq!(shop.read("/en-gb"), ("en-gb", "/".to_owned()));
        // It names the pages as its language does.
        assert_eq!(
            shop.read("/en-gb/shop?page=2"),
            ("en-gb", "/boutique?page=2".to_owned())
        );
        assert_eq!(
            shop.read("/fr-be/boutique"),
            ("fr-be", "/boutique".to_owned())
        );
        assert_eq!(shop.read("/de-ch/p/x"), ("fr", "/de-ch/p/x".to_owned()));
        assert_eq!(shop.write("en-gb", "/"), "/en-gb");
        assert_eq!(shop.write("en-gb", "/boutique"), "/en-gb/shop");
        assert_eq!(
            shop.write("en-us", "/p/cat-tree?v=1"),
            "/en-us/p/cat-tree?v=1"
        );
        assert_eq!(shop.write("fr-be", "/boutique"), "/fr-be/boutique");
        assert_eq!(shop.write("en-gb", "/en-gb/shop"), "/en-gb/shop");
        for visible in ["/en-gb", "/en-gb/shop", "/en-us/p/x?v=1", "/fr-be/boutique"] {
            let (language, internal) = shop.read(visible);
            assert_eq!(shop.write(language, &internal), visible);
        }
        assert_eq!(hreflang("en-gb"), "en-GB");
        // The same code is the same string, however often it is read.
        assert!(std::ptr::eq(kept("en-gb"), kept("en-gb")));
    }

    #[test]
    fn a_link_written_with_its_language_is_left_an_address() {
        let shop = with_countries();
        // Read at the country's address of that language, it stays there
        // (#1120): `/en-gb/en/shop` named nothing.
        assert_eq!(shop.write("en-gb", "/en/shop?page=2"), "/en-gb/shop?page=2");
        assert_eq!(shop.write("en-gb", "/en"), "/en-gb");
        assert_eq!(shop.write("en-us", "/en/p/cat-tree"), "/en-us/p/cat-tree");
        // Another language's, or another country's, is where it leads.
        assert_eq!(shop.write("en", "/fr-be/boutique"), "/fr-be/boutique");
        assert_eq!(shop.write("en-gb", "/en-us/shop"), "/en-us/shop");
        assert_eq!(shop.write("fr-be", "/en/shop"), "/en/shop");
        assert_eq!(shop.write("fr", "/en/shop"), "/en/shop");
        assert_eq!(shop.write("en", "/en-gb/shop"), "/en-gb/shop");
        // A path that only starts like one is a French path.
        assert_eq!(shop.write("en-gb", "/enfants"), "/en-gb/enfants");
    }

    #[test]
    fn an_address_of_a_language_taken_off_is_known_for_what_it_was() {
        // English stayed, the United Kingdom's own went: the same page in
        // English, by the same names and slugs.
        let shop = french_and_english();
        let left = shop.left("/en-gb/shop").unwrap();
        assert_eq!(left.code, "en-gb");
        assert_eq!(left.country.as_deref(), Some("GB"));
        assert_eq!(left.same_page.as_deref(), Some("/en/shop"));
        assert_eq!(left.internal, "/boutique");
        assert_eq!(
            shop.left("/en-gb/cats/cat-tree")
                .unwrap()
                .same_page
                .as_deref(),
            Some("/en/cats/cat-tree")
        );
        assert_eq!(
            shop.left("/en-gb").unwrap().same_page.as_deref(),
            Some("/en")
        );
        // A country of the main language: its address without a prefix.
        assert_eq!(
            shop.left("/fr-be/boutique").unwrap().same_page.as_deref(),
            Some("/boutique")
        );
        // A language that went whole has no such page: what is left is
        // its path as the main language may read it.
        let left = shop.left("/de/p/kratzbaum").unwrap();
        assert_eq!((left.country, left.same_page), (None, None));
        assert_eq!(left.internal, "/p/kratzbaum");
        let only = Languages::base_only(SPOKEN);
        let left = only.left("/en/shop").unwrap();
        assert_eq!(
            (left.same_page, left.internal.as_str()),
            (None, "/boutique")
        );
        assert_eq!(only.left("/en").unwrap().internal, "/");
        // A language the shop is read in, and a path that names none.
        for path in [
            "/en/shop",
            "/boutique",
            "/",
            "/enfants/x",
            "/zz/x",
            "/en-zz/x",
        ] {
            assert_eq!(shop.left(path), None, "{path}");
        }
    }

    #[test]
    fn a_country_picked_leads_to_its_address() {
        let shop = with_countries();
        assert_eq!(shop.for_country("GB", "en"), Some("en-gb"));
        assert_eq!(shop.for_country("GB", "en-us"), Some("en-gb"));
        assert_eq!(shop.for_country("BE", "fr"), Some("fr-be"));
        // In the visitor's language alone: Belgium's French address is
        // not where an English reader's path leads.
        assert_eq!(shop.for_country("BE", "en"), None);
        assert_eq!(shop.for_country("GB", "fr"), None);
        assert_eq!(shop.for_country("DE", "en"), None);
        assert_eq!(
            (shop.plain("en-gb"), shop.plain("fr-be")),
            (Some("en"), Some("fr"))
        );
        // From a language's address to the country's in that language.
        assert_eq!(
            shop.elsewhere_for("en", "/boutique?page=2&country=gb")
                .as_deref(),
            Some("/en-gb/shop?page=2")
        );
        assert_eq!(
            shop.elsewhere_for("fr", "/p/x?country=BE#top").as_deref(),
            Some("/fr-be/p/x#top")
        );
        // A country worded in another language only: the visitor stays
        // where they are, the page priced for it (#1136). The slugs of
        // the path are their language's, which the other does not know.
        assert_eq!(shop.elsewhere_for("fr", "/p/x?country=US#top"), None);
        assert_eq!(shop.elsewhere_for("en", "/cats/collar?country=BE"), None);
        // From a country's address, which shows that country's prices
        // alone, to the language's own, still asking.
        assert_eq!(
            shop.elsewhere_for("en-gb", "/boutique?country=BE")
                .as_deref(),
            Some("/en/shop?country=BE")
        );
        assert_eq!(
            shop.elsewhere_for("fr-be", "/?country=GB").as_deref(),
            Some("/?country=GB")
        );
        assert_eq!(
            shop.elsewhere_for("en-gb", "/?country=US").as_deref(),
            Some("/en-us")
        );
        // The address already says it.
        assert_eq!(
            shop.elsewhere_for("en-gb", "/boutique?country=GB")
                .as_deref(),
            Some("/en-gb/shop")
        );
        // A country without an address: away from another country's, to
        // the language's own, still asking; and nowhere from there.
        assert_eq!(
            shop.elsewhere_for("en-gb", "/boutique?country=DE")
                .as_deref(),
            Some("/en/shop?country=DE")
        );
        assert_eq!(
            shop.elsewhere_for("fr-be", "/?country=none").as_deref(),
            Some("/?country=none")
        );
        assert_eq!(shop.elsewhere_for("en", "/boutique?country=DE"), None);
        assert_eq!(shop.elsewhere_for("en", "/boutique?country=none"), None);
        assert_eq!(shop.elsewhere_for("en-gb", "/boutique?page=2"), None);
        // Without the language alone, a country's address keeps them.
        let only = Languages::of(SPOKEN, "fr", &["en-gb".to_owned()]);
        assert_eq!(only.elsewhere_for("en-gb", "/?country=DE"), None);
    }
}
