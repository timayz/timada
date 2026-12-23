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

use topcoat_core::{
    context::{Cx, context, try_context},
    error::{Error, Result},
};
use topcoat_core_macro::memoize;
use topcoat_l10n::{Locale, try_locale};
use topcoat_router::{
    Body, HeaderValue, Layer, LayerFuture, Method, Next, Path,
    error::{RedirectError, SeeOther, redirect_permanent, rewrite},
    header::{CONTENT_LENGTH, CONTENT_TYPE, LOCATION},
    request::{method, original_uri, uri},
    response::{IntoResponse, Response},
    to_bytes,
};

use crate::{
    AddressLanguage, Category, MoneyFormat, ReadIn, absolute_url, paths_in, shop_languages,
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
/// without a prefix, and the ones under theirs.
#[derive(Clone)]
pub struct Languages {
    pub main: &'static str,
    pub others: Vec<&'static str>,
    spoken: Spoken,
}

impl Languages {
    /// What the merchant chose, kept to the languages this storefront has
    /// words for. A main language it has none for leaves the shop in
    /// the base.
    pub fn of(spoken: Spoken, main: &str, others: &[String]) -> Self {
        let known = |code: &str| {
            spoken
                .languages
                .iter()
                .copied()
                .find(|known| *known == code)
        };
        let main = known(main).unwrap_or(spoken.base);
        Languages {
            main,
            others: others
                .iter()
                .filter_map(|code| known(code))
                .filter(|code| *code != main)
                .collect(),
            spoken,
        }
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
    fn plain(&self) -> bool {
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
            format!("{}{rest}", renamed(self.spoken, language, &path, false)),
        )
    }

    /// The address `language` reads the French path `internal` at. An
    /// address already in that language, or one that is the same in every
    /// language, comes back as it is.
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
        let path = renamed(self.spoken, language, path, true);
        let path = if path == "/" { String::new() } else { path };
        format!("/{language}{path}{rest}")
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
        if spoken.languages.contains(&language) {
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
            unspoken(spoken, &set.main, &set.others);
            Languages::of(spoken, &set.main, &set.others)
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
    /// The visitor's.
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
/// `language`: its own, else the base's.
fn wording(spoken: Spoken, language: &str) -> Option<Locale> {
    language.parse().ok().or_else(|| spoken.base.parse().ok())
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

/// The code of the language the pages word this request in.
pub fn spoken(cx: &Cx) -> String {
    try_locale(cx).map_or_else(
        || context::<Spoken>(cx).base.to_owned(),
        |locale| locale.to_string(),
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
                priced = cx.with((spoken.amounts)(cx, language));
                &priced
            };
            if languages.plain() {
                return next.run(cx, body).await;
            }
            // In a shop read in several languages, the one of the address
            // is the one the shop writes to the shopper in.
            let addressed;
            let cx = if languages.others.is_empty() || try_context::<AddressLanguage>(cx).is_some()
            {
                cx
            } else {
                addressed = cx.with(AddressLanguage::new(language));
                &addressed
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
        assert!(Languages::base_only(SPOKEN).plain());
        assert!(!french_and_english().plain());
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
}
