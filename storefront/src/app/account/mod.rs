//! `/account`: the signed-in shopper's account, a page per part so that each
//! asks the dashboard only for what it shows. This one says who is signed
//! in, signs out (here, or every other browser) and leads to deleting the
//! account; the orders are at `/account/orders` ([`orders`]), the saved
//! addresses at `/account/addresses` ([`addresses`]) and the newsletter
//! switch at `/account/newsletter` ([`newsletter`]). Signed out, each sends
//! to the sign-in page, which comes back to it.

pub mod addresses;
pub mod delete;
pub mod newsletter;
pub mod orders;
pub mod sign_in;
pub mod sign_out;
pub mod sign_out_everywhere;

use timada_storefront::{Shopper, menu};
use topcoat::{
    Result,
    context::Cx,
    router::{error::RouterErrorExt, href, page, query_params},
    view::{View, view},
};

use crate::app::words::{Worded, t};
use crate::app::{document, say};
use timada_storefront::browser::{session, shopper_token};

/// What a page of the account was sent back with: a refusal to tell, or
/// what was just done.
#[topcoat::router::query_params(error = bad_request)]
pub struct AccountQuery {
    pub error: Option<String>,
    pub done: Option<String>,
}

/// A page of the account, as its menu lists them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Profile,
    Orders,
    Addresses,
    Newsletter,
}

impl Part {
    const ALL: [Part; 4] = [
        Part::Profile,
        Part::Orders,
        Part::Addresses,
        Part::Newsletter,
    ];

    /// The name the menu and the page's heading give it.
    pub fn title(self) -> Worded<'static> {
        match self {
            Part::Profile => t!(shell_account),
            Part::Orders => t!(account_orders_title),
            Part::Addresses => t!(account_addresses_title),
            Part::Newsletter => t!(footer_newsletter),
        }
    }

    /// What the tests and a theme tell the menu's links apart with.
    fn key(self) -> &'static str {
        match self {
            Part::Profile => "profile",
            Part::Orders => "orders",
            Part::Addresses => "addresses",
            Part::Newsletter => "newsletter",
        }
    }

    fn link(self, cx: &Cx, error: Option<&str>, done: Option<&str>) -> String {
        #[derive(serde::Serialize)]
        struct Link<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            error: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            done: Option<&'a str>,
        }
        let query = Link { error, done };
        match self {
            Part::Profile => href!(index).query(query).resolve(cx),
            Part::Orders => href!(orders::index).query(query).resolve(cx),
            Part::Addresses => href!(addresses::index).query(query).resolve(cx),
            Part::Newsletter => href!(newsletter::index).query(query).resolve(cx),
        }
    }

    /// The page, saying the refusal `error` when there is one.
    pub fn url(self, cx: &Cx, error: Option<&str>) -> String {
        self.link(cx, error, None)
    }

    /// The page, saying what was just `done` (see [`say_done`]).
    pub fn done_url(self, cx: &Cx, done: &str) -> String {
        self.link(cx, None, Some(done))
    }
}

/// The account's first page; see [`Part::url`].
pub fn account_url(cx: &Cx, error: Option<&str>) -> String {
    Part::Profile.url(cx, error)
}

/// What a page of the account says once something is done.
fn say_done(code: &str) -> Option<Worded<'static>> {
    match code {
        sign_out_everywhere::DONE => Some(t!(account_done_signed_out_elsewhere)),
        newsletter::SUBSCRIBED => Some(t!(account_done_newsletter_on)),
        newsletter::UNSUBSCRIBED => Some(t!(account_done_newsletter_off)),
        _ => None,
    }
}

/// Who is signed in, and where a page of the account sends whoever is not.
pub struct SignedIn {
    pub shopper: Shopper,
    pub token: String,
    /// The sign-in page, coming back to the page asked for.
    pub to_sign_in: String,
}

/// The shopper signed in on this browser, or the way to the sign-in page
/// that comes back to `part`. The dashboard away is told as such, not as a
/// sign-in to do again.
pub async fn signed_in(cx: &Cx, part: Part) -> Result<SignedIn> {
    let to_sign_in = sign_in::sign_in_url(cx, Some(&part.url(cx, None)), None);
    let shopper = session(cx)
        .await?
        .clone()
        .ok_or_redirect(to_sign_in.clone())?;
    let token = shopper_token(cx).ok_or_redirect(to_sign_in.clone())?;
    Ok(SignedIn {
        shopper,
        token,
        to_sign_in,
    })
}

/// What every page of the account starts with: its heading, the menu of the
/// account's pages and what the page was sent back with.
#[topcoat::view::component]
pub async fn account_head(cx: &Cx, part: Part, query: &AccountQuery) -> Result<impl View> {
    Ok(view! {
        <h1>(part.title())</h1>
        <nav class="account-nav" aria-label=(t!(shell_account)) data-account-nav="">
            <ul>
                for other in Part::ALL {
                    <li>
                        <a href=(other.url(cx, None)) data-account-part=(other.key())
                            aria-current=(if other == part { Some("page") } else { None })>
                            (other.title())
                        </a>
                    </li>
                }
            </ul>
        </nav>
        if let Some(code) = query.error.as_deref() {
            <p class="notice" role="alert">(say(code))</p>
        }
        if let Some(done) = query.done.as_deref().and_then(say_done) {
            <p class="notice" role="status">(done)</p>
        }
    })
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let SignedIn { shopper, .. } = signed_in(cx, Part::Profile).await?;
    let query = query_params::<AccountQuery>(cx)?;
    let nav = menu(cx).await?;
    let title = Part::Profile.title().resolve(cx);
    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            <div class="wrap">
                account_head(part: Part::Profile, query: &query)
                <p>(t!(account_signed_in_as)) " " <strong data-account-email="">(&shopper.email)</strong></p>
                <form method="post" action=(href!(sign_out::sign_out))>
                    <button>(t!(account_sign_out))</button>
                </form>
                <section data-account-sessions="">
                    <h2>(t!(account_sessions_title))</h2>
                    <p>(t!(account_sessions_text))</p>
                    <form method="post" action=(href!(sign_out_everywhere::sign_out_everywhere))>
                        <button>(t!(account_sign_out_elsewhere))</button>
                    </form>
                </section>
                <section data-account-delete="">
                    <h2>(t!(account_delete_title))</h2>
                    <p>(t!(account_delete_text))</p>
                    <a href=(href!(delete::index))>(t!(account_delete_link))</a>
                </section>
            </div>
        )
    })
}
