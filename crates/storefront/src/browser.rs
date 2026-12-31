//! What this browser holds: its cart, the orders it placed (only those, and
//! the signed-in shopper's, may be looked at again), the address it last
//! checked out with, the token of the shopper signed in on it and, when the
//! visitor allowed it, what brought them to the shop. Each lives in a private
//! (encrypted, authenticated) cookie; the answer to the cookie banner alone
//! is kept in the clear.

use serde::{Deserialize, Serialize};
use topcoat_cookie::{
    Cookie, Cookies, SameSite, UnparsedCookieStore, cookie_store, cookies, private_cookies, time,
};
use topcoat_core::{context::Cx, error::Result};
use topcoat_core_macro::memoize;

use crate::{
    Added, CONSENT_COOKIE, CONSENT_MAX_AGE_DAYS, Click, Consent, OrderSource, SOURCE_MAX_AGE_DAYS,
    SavedAddress, ShippingAddress, Shopper, arriving_click, click_within, compose_phone,
    dial_code_of, is_store_unavailable, order, own_order_page, remember_click, shopper,
    source_within, split_phone, store, without_referrer,
};

/// How long a browser keeps its cart, its orders and its address.
const MAX_AGE_DAYS: i64 = 30;
/// How many of its orders a browser remembers.
const RECENT_ORDERS: usize = 10;

/// Whether an address is one browsers reach over HTTPS.
fn is_https(url: Option<&str>) -> bool {
    url.and_then(|url| url.trim_start().get(..8))
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// Whether the cookies are `Secure`, sent back over HTTPS only: when
/// shoppers reach the shop over it, as
/// [`StoreConfig::public_url`](crate::StoreConfig::public_url) says. A shop
/// with no address, or a plain HTTP one (the app on 127.0.0.1), keeps them
/// as they were, or its browsers would hold none.
fn secure(cx: &Cx) -> bool {
    is_https(store(cx).public_url())
}

fn jar(cx: &Cx) -> impl Cookies + '_ {
    private_cookies(cx)
        .default_secure(secure(cx))
        .default_same_site(SameSite::Lax)
        .default_path("/")
        .default_http_only(true)
        .default_max_age(time::Duration::days(MAX_AGE_DAYS))
}

/// What this visitor answered the cookie banner, if anything yet. The one
/// cookie kept in the clear: it holds no secret, and the visitor (or a
/// script of the shop's own) may read what was answered.
pub fn consent(cx: &Cx) -> Option<Consent> {
    cookies(cx)
        .get(CONSENT_COOKIE)
        .and_then(|cookie| Consent::parse(cookie.value()))
}

/// Keeps the answer until the banner is due to ask again.
pub fn set_consent(cx: &Cx, consent: Consent) {
    cookies(cx).add(
        Cookie::build((CONSENT_COOKIE, consent.cookie_value()))
            .path("/")
            .secure(secure(cx))
            .same_site(SameSite::Lax)
            .max_age(time::Duration::days(CONSENT_MAX_AGE_DAYS)),
    );
}

/// Forgets the answer, so the banner asks again.
pub fn forget_consent(cx: &Cx) {
    cookies(cx).remove(Cookie::build(CONSENT_COOKIE).path("/"));
}

/// The cookie that keeps the country a visitor chose, two letters. In the
/// clear: it holds no secret, and the shop's own scripts may read it.
pub const COUNTRY_COOKIE: &str = "country";
/// What an address carries to choose a country: `?country=GB`, on the
/// links of a country's feed and ads, and from the country chooser.
/// `?country=none` ([`OWN_PRICES`]) chooses none: the links of the shop's
/// own feed, whose prices are the shop's own.
pub use timada_catalog::{COUNTRY_PARAM, OWN_PRICES};
/// How long a browser keeps the country chosen.
const COUNTRY_MAX_AGE_DAYS: i64 = 365;

/// What an address says of the country its page is priced for.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    /// A country, two letters, upper case.
    Country(String),
    /// No country: the shop's own prices.
    OwnPrices,
}

/// What a query string says of the country (`country=gb`, `country=none`),
/// if it says anything that reads as one.
fn country_in(query: &str) -> Option<Asked> {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query).ok()?;
    let (_, asked) = pairs.into_iter().find(|(name, _)| name == COUNTRY_PARAM)?;
    let asked = asked.trim();
    if asked.eq_ignore_ascii_case(OWN_PRICES) {
        return Some(Asked::OwnPrices);
    }
    let country = asked.to_ascii_uppercase();
    crate::cart::is_country_code(&country).then_some(Asked::Country(country))
}

/// What the address of this request says of the country.
fn country_asked(cx: &Cx) -> Option<Asked> {
    country_in(topcoat_router::request::original_uri(cx).query()?)
}

/// The country this visitor is priced for, two letters, upper case: the
/// one the address's query names (the checkout priced again, a link from a
/// country's feed, the country chooser), else the one the address is for
/// (`/en-gb/…`, [`AddressCountry`](crate::AddressCountry)), else the one
/// their browser kept. `None` for a visitor who chose none, who reads the
/// shop's own prices, and for an address that asks for those, whatever the
/// browser kept. Nothing is guessed from where the request comes from.
///
/// A page shown at a country's address is priced for that country whatever
/// the browser kept: one address, one price. What the shopper then does
/// from it (a form posted: adding to the cart, paying) is priced for the
/// country their browser was last shown, which is the address's
/// ([`remember_country`]) unless they picked another at the checkout.
///
/// A layer that runs outside the cookies (the one that finds what an
/// address names) reads the address alone: it prices nothing.
pub fn shopper_country(cx: &Cx) -> Option<String> {
    let kept = || {
        topcoat_cookie::try_cookies(cx)?
            .get(COUNTRY_COOKIE)
            .map(|cookie| cookie.value().to_ascii_uppercase())
            .filter(|country| crate::cart::is_country_code(country))
    };
    let addressed = || crate::address_country(cx).map(str::to_owned);
    match country_asked(cx) {
        Some(Asked::Country(country)) => Some(country),
        Some(Asked::OwnPrices) => None,
        None if shown(cx) => addressed().or_else(kept),
        None => kept().or_else(addressed),
    }
}

/// Whether the request asks for a page to show, as opposed to posting what
/// a shopper did on one.
fn shown(cx: &Cx) -> bool {
    topcoat_router::request::try_method(cx).is_none_or(|method| {
        matches!(
            *method,
            topcoat_router::Method::GET | topcoat_router::Method::HEAD
        )
    })
}

/// Keeps what the address of this request says of the country, if it says
/// anything: the country its query names, or none any more when it asks
/// for the shop's own prices, else the country the address is for
/// (`/en-gb/…`) when the visitor went to the page
/// ([`navigating`](crate::navigating)), so what follows is priced as this
/// page. Called for every page asked for.
pub fn remember_country(cx: &Cx) {
    let asked = match country_asked(cx) {
        Some(asked) => asked,
        // A page the visitor went to: what a script of another page asks
        // for at the same address (a list of towns, the cart's drawer)
        // leaves the browser's country as it is, the one the checkout was
        // priced again for among them.
        None => match crate::address_country(cx) {
            Some(country) if crate::navigating(cx) => Asked::Country(country.to_owned()),
            _ => return,
        },
    };
    let Some(cookies) = topcoat_cookie::try_cookies(cx) else {
        return;
    };
    // Most pages of a country's address find the browser already holds it.
    if let Asked::Country(country) = &asked
        && cookies
            .get(COUNTRY_COOKIE)
            .is_some_and(|kept| kept.value() == country)
    {
        return;
    }
    match asked {
        Asked::Country(country) => cookies.add(
            Cookie::build((COUNTRY_COOKIE, country))
                .path("/")
                .secure(secure(cx))
                .same_site(SameSite::Lax)
                .max_age(time::Duration::days(COUNTRY_MAX_AGE_DAYS)),
        ),
        Asked::OwnPrices => cookies.remove(Cookie::build(COUNTRY_COOKIE).path("/")),
    }
}

/// The cookie that keeps the newsletter's pop-up from a visitor: `seen`
/// once it opened for them (the pop-up's own script writes that), `in`
/// once they gave their address. In the clear: it holds no secret, and no
/// one is told apart by it.
pub const NEWSLETTER_COOKIE: &str = "newsletter";
const NEWSLETTER_MAX_AGE_DAYS: i64 = 365;

/// Whether the newsletter was put to this visitor already: its pop-up
/// opened for them, or they subscribed.
pub fn invited(cx: &Cx) -> bool {
    cookies(cx).get(NEWSLETTER_COOKIE).is_some()
}

/// Notes that this visitor gave their address to the newsletter, so its
/// pop-up never opens for them.
pub fn note_subscribed(cx: &Cx) {
    cookies(cx).add(
        Cookie::build((NEWSLETTER_COOKIE, "in"))
            .path("/")
            .secure(secure(cx))
            .same_site(SameSite::Lax)
            .max_age(time::Duration::days(NEWSLETTER_MAX_AGE_DAYS)),
    );
}

/// The most a cookie holds is 4096 bytes, name and attributes included, and
/// encrypting the source grows it by a third.
const MAX_SOURCE_JSON_LEN: usize = 2400;

fn source_store(cx: &Cx) -> UnparsedCookieStore<OrderSource, impl Cookies + '_> {
    cookie_store(
        jar(cx).default_max_age(time::Duration::days(SOURCE_MAX_AGE_DAYS)),
        "source",
    )
}

fn kept_source(cx: &Cx) -> Option<OrderSource> {
    source_store(cx)
        .parse()
        .ok()
        .flatten()
        .map(|store| store.get())
}

/// What brought this visitor, as far as they allow it now: what the
/// checkout hands to the order.
pub fn source(cx: &Cx) -> Option<OrderSource> {
    source_within(kept_source(cx)?, consent(cx))
}

/// Keeps `click` as this browser's last arrival (and its first, when it
/// holds none), as far as `consent` covers it.
///
/// An arrival on the page of an order this browser placed is kept without
/// the site it was reached from: that is the bank's or the payment
/// provider's page sending the shopper back ([`without_referrer`]).
pub fn remember_arrival(cx: &Cx, click: Click, consent: Consent) -> Result<()> {
    let landed = click.landing.as_deref().unwrap_or_default();
    let click = if own_order_page(landed, &recent_orders(cx)) {
        without_referrer(click)
    } else {
        Some(click)
    };
    let Some(click) = click.and_then(|click| click_within(click, consent)) else {
        return Ok(());
    };
    let mut source = remember_click(kept_source(cx), click);
    // Two long arrivals would not fit: the last one alone does.
    if serde_json::to_string(&source)?.len() > MAX_SOURCE_JSON_LEN {
        source.first = source.last.clone();
        if serde_json::to_string(&source)?.len() > MAX_SOURCE_JSON_LEN {
            return Ok(());
        }
    }
    source_store(cx).set(source).commit()?;
    Ok(())
}

/// Keeps the arrival this request tells of, if it tells of one and the
/// visitor allowed it. Called for every page asked for.
pub fn remember_request(cx: &Cx) -> Result<()> {
    let Some(consent) = consent(cx) else {
        return Ok(());
    };
    match arriving_click(cx) {
        Some(click) => remember_arrival(cx, click, consent),
        None => Ok(()),
    }
}

/// Drops of the kept source what a new answer to the cookie banner no
/// longer covers.
pub fn keep_source_within(cx: &Cx, consent: Consent) -> Result<()> {
    let Some(source) = kept_source(cx) else {
        return Ok(());
    };
    match source_within(source.clone(), Some(consent)) {
        Some(allowed) if allowed == source => {}
        Some(allowed) => {
            source_store(cx).set(allowed).commit()?;
        }
        None => source_store(cx).remove(),
    }
    Ok(())
}

/// How long a note for the next page (an item added, a sale to count)
/// waits for that page.
const NOTE_MAX_AGE_MINUTES: i64 = 30;

fn note_jar(cx: &Cx) -> impl Cookies + '_ {
    jar(cx).default_max_age(time::Duration::minutes(NOTE_MAX_AGE_MINUTES))
}

fn added_store(cx: &Cx) -> UnparsedCookieStore<Added, impl Cookies + '_> {
    cookie_store(note_jar(cx), "added")
}

/// Notes what went into the cart, for the next page to tell the shop's tag.
pub fn remember_added(cx: &Cx, added: Added) -> Result<()> {
    added_store(cx).set(added).commit()?;
    Ok(())
}

/// What was noted as added, once: the note is gone with it.
pub fn take_added(cx: &Cx) -> Option<Added> {
    let added = added_store(cx).parse().ok().flatten()?.get();
    added_store(cx).remove();
    Some(added)
}

fn purchase_store(cx: &Cx) -> UnparsedCookieStore<String, impl Cookies + '_> {
    cookie_store(note_jar(cx), "purchase")
}

/// Notes that this order was just paid for: its page counts the sale on
/// its next showing, and only then.
pub fn remember_purchase(cx: &Cx, order_id: &str) -> Result<()> {
    purchase_store(cx).set(order_id.to_owned()).commit()?;
    Ok(())
}

/// Whether this order's sale is still to count, once: the note is gone
/// with the answer.
pub fn take_purchase(cx: &Cx, order_id: &str) -> bool {
    let Some(noted) = purchase_store(cx).parse().ok().flatten().map(|s| s.get()) else {
        return false;
    };
    if noted != order_id {
        return false;
    }
    purchase_store(cx).remove();
    true
}

fn cart_store(cx: &Cx) -> UnparsedCookieStore<String, impl Cookies + '_> {
    cookie_store(jar(cx), "cart")
}

fn orders_store(cx: &Cx) -> UnparsedCookieStore<Vec<String>, impl Cookies + '_> {
    cookie_store(jar(cx), "orders")
}

fn checkout_store(cx: &Cx) -> UnparsedCookieStore<CheckoutDraft, impl Cookies + '_> {
    cookie_store(jar(cx), "checkout")
}

/// The id of this browser's cart, if it has one.
pub fn cart_id(cx: &Cx) -> Option<String> {
    cart_store(cx)
        .parse()
        .ok()
        .flatten()
        .map(|store| store.get())
}

pub fn set_cart_id(cx: &Cx, cart_id: &str) -> Result<()> {
    cart_store(cx).set(cart_id.to_owned()).commit()?;
    Ok(())
}

/// Starts the next cart afresh: the last one became an order.
pub fn forget_cart(cx: &Cx) {
    cart_store(cx).remove();
}

/// Whether this browser placed that order.
pub fn placed(cx: &Cx, order_id: &str) -> bool {
    recent_orders(cx).iter().any(|id| id == order_id)
}

/// Whether this browser may look at that order: it placed it, or the
/// shopper signed in on it did (with the same e-mail address, guest orders
/// included).
pub async fn holds_order(cx: &Cx, order_id: &str) -> Result<bool> {
    if placed(cx, order_id) {
        return Ok(true);
    }
    let Some(shopper) = session(cx).await?.as_ref() else {
        return Ok(false);
    };
    let email = shopper.email.clone();
    Ok(order(cx, order_id)
        .await?
        .is_some_and(|order| order.email == email))
}

fn recent_orders(cx: &Cx) -> Vec<String> {
    orders_store(cx)
        .parse()
        .ok()
        .flatten()
        .map(|store| store.get())
        .unwrap_or_default()
}

pub fn remember_order(cx: &Cx, order_id: &str) -> Result<()> {
    let mut orders = recent_orders(cx);
    orders.retain(|id| id != order_id);
    orders.insert(0, order_id.to_owned());
    orders.truncate(RECENT_ORDERS);
    orders_store(cx).set(orders).commit()?;
    Ok(())
}

/// What the checkout form was last filled with, so a refused form or the
/// next order starts from it.
/// Every field has a default: the form posts only what it shows (a shop
/// without businesses, methods or a billing fieldset posts none of theirs,
/// and the number comes as `phone_code` + `phone_number`, `phone` whole
/// only from a wallet).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckoutDraft {
    pub email: String,
    pub name: String,
    pub line1: String,
    pub line2: String,
    pub postal_code: String,
    pub city: String,
    /// The province picked in the list a forwarding shop shows.
    #[serde(default)]
    pub region: String,
    pub country: String,
    /// The phone as ordered (`+33 6 12 34 56 78`): what the form's two
    /// fields compose, or what a wallet handed over whole.
    pub phone: String,
    /// The form's calling code (`33`) and national number, as typed.
    #[serde(default)]
    pub phone_code: String,
    #[serde(default)]
    pub phone_number: String,
    pub note: String,
    /// A business buyer's EU VAT number. The form has no such field in a
    /// shop that does not sell to businesses.
    #[serde(default)]
    pub vat_number: String,
    /// Not empty when the shopper is billed at another address than the
    /// delivery one; that address follows. Unticked, the billing fieldset is
    /// disabled and the browser sends none of it.
    #[serde(default)]
    pub billing_different: String,
    #[serde(default)]
    pub billing_name: String,
    #[serde(default)]
    pub billing_line1: String,
    #[serde(default)]
    pub billing_line2: String,
    #[serde(default)]
    pub billing_postal_code: String,
    #[serde(default)]
    pub billing_city: String,
    #[serde(default)]
    pub billing_country: String,
    /// The shipping method picked; the form has no methods in a shop that
    /// ships for free.
    #[serde(default)]
    pub shipping_method: String,
}

impl CheckoutDraft {
    /// The draft with a saved address in place of the one typed last.
    pub fn with_address(mut self, saved: &SavedAddress) -> Self {
        let address = &saved.address;
        self.name = address.name.clone();
        self.line1 = address.line1.clone();
        self.line2 = address.line2.clone().unwrap_or_default();
        self.postal_code = address.postal_code.clone();
        self.city = address.city.clone();
        self.region = address.region.clone().unwrap_or_default();
        self.country = address.country.clone();
        self.phone = address.phone.clone().unwrap_or_default();
        self.phone_code.clear();
        self.phone_number.clear();
        self
    }

    /// The phone as ordered: the form's two fields composed when the
    /// shopper typed a number, else the one handed over whole.
    pub fn phone_text(&self) -> String {
        if self.phone_number.trim().is_empty() {
            self.phone.trim().to_owned()
        } else {
            compose_phone(&self.phone_code, &self.phone_number)
        }
    }

    /// What the form's two phone fields show: the calling code and the
    /// national number, from the fields as typed or from a whole phone;
    /// the delivery country's code, or France's, before any.
    pub fn phone_parts(&self) -> (String, String) {
        if !self.phone_number.trim().is_empty() && !self.phone_code.is_empty() {
            return (self.phone_code.clone(), self.phone_number.clone());
        }
        let fallback = || {
            dial_code_of(&self.country.to_ascii_uppercase())
                .unwrap_or("33")
                .to_owned()
        };
        match split_phone(&self.phone) {
            (Some(code), national) => (code.to_owned(), national),
            (None, national) => (fallback(), national),
        }
    }

    /// The draft billed at a saved address.
    pub fn with_billing_address(mut self, saved: &SavedAddress) -> Self {
        let address = &saved.address;
        self.billing_different = "1".to_owned();
        self.billing_name = address.name.clone();
        self.billing_line1 = address.line1.clone();
        self.billing_line2 = address.line2.clone().unwrap_or_default();
        self.billing_postal_code = address.postal_code.clone();
        self.billing_city = address.city.clone();
        self.billing_country = address.country.clone();
        self
    }

    pub fn shipping(&self) -> ShippingAddress {
        let optional = |value: &str| (!value.trim().is_empty()).then(|| value.to_owned());
        ShippingAddress {
            name: self.name.clone(),
            line1: self.line1.clone(),
            line2: optional(&self.line2),
            postal_code: self.postal_code.clone(),
            city: self.city.clone(),
            region: optional(&self.region),
            country: self.country.clone(),
            phone: optional(&self.phone_text()),
        }
    }

    /// Whether the shopper ticked "a different billing address".
    pub fn bills_elsewhere(&self) -> bool {
        !self.billing_different.is_empty()
    }

    /// Where to bill, when not at the delivery address.
    pub fn billing(&self) -> Option<ShippingAddress> {
        let optional = |value: &str| (!value.trim().is_empty()).then(|| value.to_owned());
        self.bills_elsewhere().then(|| ShippingAddress {
            name: self.billing_name.clone(),
            line1: self.billing_line1.clone(),
            line2: optional(&self.billing_line2),
            postal_code: self.billing_postal_code.clone(),
            city: self.billing_city.clone(),
            region: None,
            country: self.billing_country.clone(),
            phone: None,
        })
    }
}

pub fn checkout_draft(cx: &Cx) -> CheckoutDraft {
    checkout_store(cx)
        .parse()
        .ok()
        .flatten()
        .map(|store| store.get())
        .unwrap_or_default()
}

pub fn save_checkout_draft(cx: &Cx, draft: CheckoutDraft) -> Result<()> {
    checkout_store(cx).set(draft).commit()?;
    Ok(())
}

pub fn forget_checkout_draft(cx: &Cx) {
    checkout_store(cx).remove();
}

/// The request to pay this browser is going through: the card form's page
/// reads its payment back by it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentInProgress {
    pub cart_id: String,
    pub request_id: String,
}

fn payment_store(cx: &Cx) -> UnparsedCookieStore<PaymentInProgress, impl Cookies + '_> {
    cookie_store(jar(cx), "payment")
}

pub fn payment_in_progress(cx: &Cx) -> Option<PaymentInProgress> {
    payment_store(cx)
        .parse()
        .ok()
        .flatten()
        .map(|store| store.get())
}

pub fn set_payment_in_progress(cx: &Cx, payment: PaymentInProgress) -> Result<()> {
    payment_store(cx).set(payment).commit()?;
    Ok(())
}

pub fn forget_payment(cx: &Cx) {
    payment_store(cx).remove();
}

fn shopper_store(cx: &Cx) -> UnparsedCookieStore<String, impl Cookies + '_> {
    cookie_store(jar(cx), "shopper")
}

/// The token of the shopper signed in on this browser, if any.
pub fn shopper_token(cx: &Cx) -> Option<String> {
    shopper_store(cx)
        .parse()
        .ok()
        .flatten()
        .map(|store| store.get())
}

pub fn set_shopper_token(cx: &Cx, token: &str) -> Result<()> {
    shopper_store(cx).set(token.to_owned()).commit()?;
    Ok(())
}

pub fn forget_shopper(cx: &Cx) {
    shopper_store(cx).remove();
}

/// Who the token on this browser signs in, as the dashboard says, read once
/// per request: `None` with no token, or one that no longer signs anyone in.
/// The error when the dashboard cannot be asked (it is away for the
/// moment, typically): for a page that needs the answer, which then shows
/// the shopper that rather than a sign-in form.
#[memoize(as_ref)]
pub async fn session(cx: &Cx) -> Result<Option<Shopper>> {
    let Some(token) = shopper_token(cx) else {
        return Ok(None);
    };
    shopper(cx, &token).await
}

/// The shopper signed in on this browser, for a page that only decorates
/// itself with it (the account link): nobody when the dashboard cannot say.
pub async fn signed_in(cx: &Cx) -> Option<&Shopper> {
    match session(cx).await {
        Ok(shopper) => shopper.as_ref(),
        Err(err) if is_store_unavailable(err) => {
            tracing::warn!(%err, "cannot read who is signed in: the dashboard is away");
            None
        }
        Err(err) => {
            tracing::error!(%err, "cannot read who is signed in");
            None
        }
    }
}

/// Whether this shop can sign shoppers in: it knows the dashboard's address.
pub fn accounts_enabled(cx: &Cx) -> bool {
    store(cx).signs_shoppers_in()
}

/// A sign-in on its way: the address the code went to, and where to go once
/// it is entered.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SignInFlow {
    pub email: String,
    pub next: String,
}

fn sign_in_store(cx: &Cx) -> UnparsedCookieStore<SignInFlow, impl Cookies + '_> {
    cookie_store(
        private_cookies(cx)
            .default_secure(secure(cx))
            .default_same_site(SameSite::Lax)
            .default_path("/")
            .default_http_only(true)
            // A code lives ten minutes; a little more to type it.
            .default_max_age(time::Duration::minutes(15)),
        "sign_in",
    )
}

pub fn sign_in_flow(cx: &Cx) -> Option<SignInFlow> {
    sign_in_store(cx)
        .parse()
        .ok()
        .flatten()
        .map(|store| store.get())
}

pub fn set_sign_in_flow(cx: &Cx, flow: SignInFlow) -> Result<()> {
    sign_in_store(cx).set(flow).commit()?;
    Ok(())
}

pub fn forget_sign_in_flow(cx: &Cx) {
    sign_in_store(cx).remove();
}

/// Where to go after signing in: a path on this site, else the account.
pub fn safe_next(next: Option<&str>, fallback: String) -> String {
    match next {
        Some(next) if next.starts_with('/') && !next.starts_with("//") && !next.contains('\\') => {
            next.to_owned()
        }
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cookies_are_secure_for_a_shop_reached_over_https() {
        assert!(is_https(Some("https://shop.example")));
        assert!(is_https(Some(" HTTPS://shop.example/")));
        assert!(!is_https(Some("http://127.0.0.1:3457")));
        assert!(!is_https(Some("https")));
        assert!(!is_https(Some("shop.example")));
        assert!(!is_https(None));
    }

    #[test]
    fn an_address_names_a_country_or_asks_for_the_shops_own_prices() {
        assert_eq!(
            country_in("v=v1&country=gb"),
            Some(Asked::Country("GB".into()))
        );
        assert_eq!(country_in("country=none"), Some(Asked::OwnPrices));
        assert_eq!(country_in("country=None"), Some(Asked::OwnPrices));
        // Nothing that reads as a country: the browser's own stands.
        assert_eq!(country_in("country=france"), None);
        assert_eq!(country_in("country="), None);
        assert_eq!(country_in("v=v1"), None);
    }

    #[test]
    fn the_form_posts_the_phone_in_two_fields_and_a_wallet_whole() {
        let typed: CheckoutDraft = serde_urlencoded::from_str(
            "email=ada%40example.org&name=Ada&line1=1+rue&postal_code=75002&city=Paris&country=FR&phone_code=33&phone_number=06+12+34+56+78&note=",
        )
        .unwrap();
        assert_eq!(typed.phone_text(), "+33 6 12 34 56 78");
        let wallet: CheckoutDraft =
            serde_urlencoded::from_str("email=a%40b.c&name=Ada&phone=%2B33612345678&country=FR")
                .unwrap();
        assert_eq!(wallet.phone_text(), "+33612345678");
    }

    #[test]
    fn a_draft_shows_its_phone_in_two_fields_and_orders_it_whole() {
        let draft = CheckoutDraft {
            country: "be".into(),
            phone: "+33 6 12 34 56 78".into(),
            ..Default::default()
        };
        assert_eq!(draft.phone_parts(), ("33".into(), "6 12 34 56 78".into()));
        assert_eq!(draft.phone_text(), "+33 6 12 34 56 78");
        let typed = CheckoutDraft {
            phone_code: "32".into(),
            phone_number: "0470 12 34 56".into(),
            ..draft.clone()
        };
        assert_eq!(typed.phone_parts(), ("32".into(), "0470 12 34 56".into()));
        assert_eq!(typed.phone_text(), "+32 470 12 34 56");
        let blank = CheckoutDraft {
            country: "be".into(),
            ..Default::default()
        };
        assert_eq!(blank.phone_parts(), ("32".into(), String::new()));
        assert_eq!(blank.phone_text(), "");
    }
}
