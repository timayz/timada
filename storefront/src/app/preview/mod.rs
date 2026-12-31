//! `/preview`: every page of the shop, in each state it can be in, one link
//! each. Served by `storefront preview` only, on the library's sample shop
//! ([`timada_storefront::preview`]): a real shop answers 404 here.
//!
//! The list is this storefront's, as the pages are: a page added to the
//! shop is added below, with the states worth a look. A link either goes
//! straight to a page, or through [`go`] when the page shows what the
//! browser holds (a cart, an order it placed, who is signed in).
//!
//! While a preview is served, every page carries the same list in a bar on
//! its left ([`sidebar`]), with a step to the previous and the next state,
//! so the pages are gone through without coming back here.
//!
//! Its own words are not in `l10n/`: the list is read by whoever makes the
//! shop, never by a shopper.

pub mod away;
pub mod go;

use timada_storefront::preview::TRACKING_KEY;
use timada_storefront::{Preview, Sample, drawer_url, languages, menu, store};
use topcoat::{
    Result,
    context::Cx,
    router::{error::not_found, href, page},
    view::{Unescaped, View, view},
};

use crate::app::{
    account, blog, boutique, c, cart, checkout, conditions_generales_de_vente, cookies, document,
    emails, mentions_legales, newsletter, orders, own_page, p, politique_de_confidentialite,
    politique_de_livraison, politique_de_remboursement, qui_sommes_nous, reviews, support_client,
};
use go::{NONE, Scene};

/// The starting texts of the shop's own pages (`pages/`), by the slug each
/// page reads its text by: what the back office holds once the merchant
/// pasted them there.
const OWN_PAGES: &[(&str, &str)] = &[
    (
        own_page::MENTIONS_LEGALES,
        include_str!("../../../pages/mentions-legales.md"),
    ),
    (
        own_page::CONDITIONS_GENERALES_DE_VENTE,
        include_str!("../../../pages/conditions-generales-de-vente.md"),
    ),
    (
        own_page::POLITIQUE_DE_CONFIDENTIALITE,
        include_str!("../../../pages/politique-de-confidentialite.md"),
    ),
    (
        own_page::POLITIQUE_DE_REMBOURSEMENT,
        include_str!("../../../pages/politique-de-remboursement.md"),
    ),
    (
        own_page::POLITIQUE_DE_LIVRAISON,
        include_str!("../../../pages/politique-de-livraison.md"),
    ),
    (
        own_page::QUI_SOMMES_NOUS,
        include_str!("../../../pages/qui-sommes-nous.md"),
    ),
];

/// The same starting texts in the other languages the storefront speaks
/// (`pages/{language}/`), by language and slug: the sample shop's pages
/// read in each language as a seeded shop's do, not in French everywhere
/// (#1119).
const OWN_PAGES_WORDED: &[(&str, &str, &str)] = &[
    (
        "en",
        own_page::MENTIONS_LEGALES,
        include_str!("../../../pages/en/mentions-legales.md"),
    ),
    (
        "en",
        own_page::CONDITIONS_GENERALES_DE_VENTE,
        include_str!("../../../pages/en/conditions-generales-de-vente.md"),
    ),
    (
        "en",
        own_page::POLITIQUE_DE_CONFIDENTIALITE,
        include_str!("../../../pages/en/politique-de-confidentialite.md"),
    ),
    (
        "en",
        own_page::POLITIQUE_DE_REMBOURSEMENT,
        include_str!("../../../pages/en/politique-de-remboursement.md"),
    ),
    (
        "en",
        own_page::POLITIQUE_DE_LIVRAISON,
        include_str!("../../../pages/en/politique-de-livraison.md"),
    ),
    (
        "en",
        own_page::QUI_SOMMES_NOUS,
        include_str!("../../../pages/en/qui-sommes-nous.md"),
    ),
    (
        "de",
        own_page::MENTIONS_LEGALES,
        include_str!("../../../pages/de/mentions-legales.md"),
    ),
    (
        "de",
        own_page::CONDITIONS_GENERALES_DE_VENTE,
        include_str!("../../../pages/de/conditions-generales-de-vente.md"),
    ),
    (
        "de",
        own_page::POLITIQUE_DE_CONFIDENTIALITE,
        include_str!("../../../pages/de/politique-de-confidentialite.md"),
    ),
    (
        "de",
        own_page::POLITIQUE_DE_REMBOURSEMENT,
        include_str!("../../../pages/de/politique-de-remboursement.md"),
    ),
    (
        "de",
        own_page::POLITIQUE_DE_LIVRAISON,
        include_str!("../../../pages/de/politique-de-livraison.md"),
    ),
    (
        "de",
        own_page::QUI_SOMMES_NOUS,
        include_str!("../../../pages/de/qui-sommes-nous.md"),
    ),
    (
        "nl",
        own_page::MENTIONS_LEGALES,
        include_str!("../../../pages/nl/mentions-legales.md"),
    ),
    (
        "nl",
        own_page::CONDITIONS_GENERALES_DE_VENTE,
        include_str!("../../../pages/nl/conditions-generales-de-vente.md"),
    ),
    (
        "nl",
        own_page::POLITIQUE_DE_CONFIDENTIALITE,
        include_str!("../../../pages/nl/politique-de-confidentialite.md"),
    ),
    (
        "nl",
        own_page::POLITIQUE_DE_REMBOURSEMENT,
        include_str!("../../../pages/nl/politique-de-remboursement.md"),
    ),
    (
        "nl",
        own_page::POLITIQUE_DE_LIVRAISON,
        include_str!("../../../pages/nl/politique-de-livraison.md"),
    ),
    (
        "nl",
        own_page::QUI_SOMMES_NOUS,
        include_str!("../../../pages/nl/qui-sommes-nous.md"),
    ),
    (
        "it",
        own_page::MENTIONS_LEGALES,
        include_str!("../../../pages/it/mentions-legales.md"),
    ),
    (
        "it",
        own_page::CONDITIONS_GENERALES_DE_VENTE,
        include_str!("../../../pages/it/conditions-generales-de-vente.md"),
    ),
    (
        "it",
        own_page::POLITIQUE_DE_CONFIDENTIALITE,
        include_str!("../../../pages/it/politique-de-confidentialite.md"),
    ),
    (
        "it",
        own_page::POLITIQUE_DE_REMBOURSEMENT,
        include_str!("../../../pages/it/politique-de-remboursement.md"),
    ),
    (
        "it",
        own_page::POLITIQUE_DE_LIVRAISON,
        include_str!("../../../pages/it/politique-de-livraison.md"),
    ),
    (
        "it",
        own_page::QUI_SOMMES_NOUS,
        include_str!("../../../pages/it/qui-sommes-nous.md"),
    ),
    (
        "es",
        own_page::MENTIONS_LEGALES,
        include_str!("../../../pages/es/mentions-legales.md"),
    ),
    (
        "es",
        own_page::CONDITIONS_GENERALES_DE_VENTE,
        include_str!("../../../pages/es/conditions-generales-de-vente.md"),
    ),
    (
        "es",
        own_page::POLITIQUE_DE_CONFIDENTIALITE,
        include_str!("../../../pages/es/politique-de-confidentialite.md"),
    ),
    (
        "es",
        own_page::POLITIQUE_DE_REMBOURSEMENT,
        include_str!("../../../pages/es/politique-de-remboursement.md"),
    ),
    (
        "es",
        own_page::POLITIQUE_DE_LIVRAISON,
        include_str!("../../../pages/es/politique-de-livraison.md"),
    ),
    (
        "es",
        own_page::QUI_SOMMES_NOUS,
        include_str!("../../../pages/es/qui-sommes-nous.md"),
    ),
];

/// The sample shop with this storefront's own pages in it.
pub fn pages(mut preview: Preview) -> Preview {
    for (slug, text) in OWN_PAGES {
        let (title, body) = titled(text);
        preview = preview.page(*slug, title.unwrap_or(slug), body);
    }
    for (language, slug, text) in OWN_PAGES_WORDED {
        let (title, body) = titled(text);
        preview = preview.page_in(slug, *language, title.unwrap_or(slug), body);
    }
    preview
}

/// A starting text's title and its body: the file opens with `title:`
/// between two `---` lines.
fn titled(text: &str) -> (Option<&str>, &str) {
    let Some((head, body)) = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
    else {
        return (None, text);
    };
    let title = head
        .lines()
        .find_map(|line| line.strip_prefix("title:"))
        .map(str::trim);
    (title, body)
}

/// A page in one state.
struct Case {
    name: &'static str,
    /// What to look for, when the name does not say.
    note: &'static str,
    href: String,
    /// The language the link leads to, when it is not the page's own.
    language: Option<&'static str>,
}

fn case(name: &'static str, note: &'static str, href: String) -> Case {
    Case {
        name,
        note,
        href,
        language: None,
    }
}

/// The pages of one part of the shop.
struct Group {
    title: &'static str,
    cases: Vec<Case>,
}

/// `path` with `query` after it.
fn with(path: String, query: &str) -> String {
    format!("{path}?{query}")
}

/// The link that sets the browser as `scene` says, then shows its page.
fn through(cx: &Cx, scene: Scene) -> String {
    href!(go::go).query(scene).resolve(cx)
}

/// Everything there is to look at.
async fn groups(cx: &Cx, sample: &Sample) -> Vec<Group> {
    let home = || href!(crate::app::index).resolve(cx);
    let shop = || href!(boutique::index).resolve(cx);
    let product = |slug: &str| href!(p::slug::index, p::slug::slug: slug.to_owned()).resolve(cx);
    let category = |slug: &str| href!(c::slug::index, c::slug::slug: slug.to_owned()).resolve(cx);
    let article =
        |slug: &str| href!(blog::slug::index, blog::slug::slug: slug.to_owned()).resolve(cx);
    let order = |id: &str| {
        href!(orders::order_id::index, orders::order_id::order_id: id.to_owned()).resolve(cx)
    };
    let tracking = |id: &str| {
        with(
            href!(orders::order_id::tracking::index, orders::order_id::order_id: id.to_owned())
                .resolve(cx),
            &format!("key={TRACKING_KEY}"),
        )
    };
    let regular = || Some(sample.shoppers.regular.to_owned());
    let nobody = || Some(NONE.to_owned());
    // A page that shows the cart the browser holds.
    let with_cart = |cart: &str, to: String| {
        through(
            cx,
            Scene {
                cart: Some(cart.to_owned()),
                to,
                ..Default::default()
            },
        )
    };
    // An order's page, for the shopper who placed it.
    let placed = |id: &str, query: &str| {
        let to = order(id);
        through(
            cx,
            Scene {
                shopper: regular(),
                order: Some(id.to_owned()),
                to: if query.is_empty() {
                    to
                } else {
                    with(to, query)
                },
                ..Default::default()
            },
        )
    };
    let cart_page = || href!(cart::index).resolve(cx);
    let checkout_page = || href!(checkout::index).resolve(cx);
    let account_page = || href!(account::index).resolve(cx);
    let english = languages(cx).await;
    let in_english = |name, note, internal: &str| Case {
        name,
        note,
        href: english.write("en", internal),
        language: Some("en"),
    };
    let in_british = |name, note, internal: &str| Case {
        name,
        note,
        href: english.write("en-gb", internal),
        language: Some("en-GB"),
    };

    vec![
        Group {
            title: "Home and listings",
            cases: vec![
                case("Home", "", home()),
                case(
                    "Home, cookie banner",
                    "The banner asks again.",
                    through(
                        cx,
                        Scene {
                            ask_consent: Some("1".into()),
                            to: home(),
                            ..Default::default()
                        },
                    ),
                ),
                case("Whole shop", "More products than a page holds.", shop()),
                case("Whole shop, second page", "", with(shop(), "page=2")),
                case(
                    "Whole shop, one price band",
                    "The filters are open.",
                    with(shop(), "min_price=0&max_price=50"),
                ),
                case("Whole shop, one colour", "", with(shop(), "couleur=sable")),
                case(
                    "Whole shop, filters that match nothing",
                    "",
                    with(shop(), "min_price=50000&max_price=200000"),
                ),
                case(
                    "Category with subcategories",
                    "Pinned products, a guide and questions below the products.",
                    category(&sample.categories.parent),
                ),
                case(
                    "Category, cheapest first",
                    "",
                    with(category(&sample.categories.leaf), "sort=price_asc"),
                ),
                case(
                    "Category, narrowed by a fact",
                    "",
                    with(category(&sample.categories.leaf), "matiere=coton"),
                ),
                case("Empty category", "", category(&sample.categories.empty)),
                case(
                    "Search, several results",
                    "Type in the search box for the dropdown.",
                    with(shop(), &format!("q={}", sample.search)),
                ),
                case(
                    "Search, nothing found",
                    "",
                    with(shop(), &format!("q={}", sample.search_none)),
                ),
            ],
        },
        Group {
            title: "Product",
            cases: vec![
                case(
                    "One picture, one price",
                    "Reviews on two pages, with photos and a reply from the shop.",
                    product(&sample.products.simple),
                ),
                case(
                    "Second page of reviews",
                    "",
                    with(product(&sample.products.simple), "reviews=2"),
                ),
                case(
                    "Options and variants",
                    "A price and a picture per variant, one sold out, one nearly, one \
                     reduced; facts and a delivery time.",
                    product(&sample.products.with_options),
                ),
                case("Reduced, two left", "", product(&sample.products.few_left)),
                case("Sold out", "", product(&sample.products.sold_out)),
                case(
                    "Sold out, the nearest products",
                    "Where a cart line of it leads.",
                    p::slug::retire::retire_href(cx, &sample.products.sold_out),
                ),
                case(
                    "Taken off sale, the nearest products",
                    "Where its own address leads since.",
                    p::slug::retire::retire_href(cx, &sample.products.retired),
                ),
                case("No picture", "", product(&sample.products.without_picture)),
                case(
                    "Long name, long text, eight pictures",
                    "Pictures of every shape, many facts.",
                    product(&sample.products.long),
                ),
                case("No review yet", "", product(&sample.products.unreviewed)),
                case(
                    "Refused when added to the cart",
                    "",
                    with(product(&sample.products.simple), "error=out_of_stock"),
                ),
            ],
        },
        Group {
            title: "Cart",
            cases: vec![
                case("Empty", "", with_cart(NONE, cart_page())),
                case(
                    "Several lines",
                    "A variant among them, and an offer to add.",
                    with_cart(&sample.carts.full, cart_page()),
                ),
                case(
                    "Promo code applied",
                    "",
                    with_cart(&sample.carts.discounted, cart_page()),
                ),
                case(
                    "Promo code that no longer works",
                    "",
                    with_cart(&sample.carts.code_refused, cart_page()),
                ),
                case(
                    "A line no longer on sale",
                    "",
                    with_cart(&sample.carts.off_sale, cart_page()),
                ),
                case(
                    "A change refused",
                    "",
                    with_cart(&sample.carts.full, with(cart_page(), "error=out_of_stock")),
                ),
                case(
                    "Drawer open",
                    "Over the home page.",
                    with_cart(&sample.carts.full, drawer_url(&home(), None)),
                ),
                case(
                    "Drawer open, empty",
                    "",
                    with_cart(NONE, drawer_url(&home(), None)),
                ),
            ],
        },
        Group {
            title: "Checkout",
            cases: vec![
                case(
                    "As a guest",
                    "No card form unless the preview was given a Stripe key.",
                    through(
                        cx,
                        Scene {
                            cart: Some(sample.carts.full.clone()),
                            shopper: nobody(),
                            to: checkout_page(),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "Signed in",
                    "Saved addresses to deliver and to bill to.",
                    through(
                        cx,
                        Scene {
                            cart: Some(sample.carts.full.clone()),
                            shopper: regular(),
                            to: checkout_page(),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "With a promo code",
                    "",
                    with_cart(&sample.carts.discounted, checkout_page()),
                ),
                case(
                    "Payment refused",
                    "",
                    with_cart(
                        &sample.carts.full,
                        with(checkout_page(), "error=payment_failed"),
                    ),
                ),
                case(
                    "A line no longer on sale",
                    "",
                    with_cart(&sample.carts.off_sale, checkout_page()),
                ),
                case(
                    "Waiting for the payment",
                    "The page a shopper is sent back to by their bank.",
                    through(
                        cx,
                        Scene {
                            cart: Some(sample.carts.paying.clone()),
                            paying: Some(sample.carts.paying_request.clone()),
                            to: href!(checkout::complete::index).resolve(cx),
                            ..Default::default()
                        },
                    ),
                ),
            ],
        },
        Group {
            title: "Order",
            cases: vec![
                case(
                    "Recorded, the card not charged yet",
                    "The shopper can still cancel it.",
                    placed(&sample.orders.held, ""),
                ),
                case(
                    "Recorded, the payment in progress",
                    "",
                    placed(&sample.orders.authorized, ""),
                ),
                case(
                    "Paid a moment ago",
                    "No invoice yet.",
                    placed(&sample.orders.paid, ""),
                ),
                case(
                    "Paid, with everything an order can carry",
                    "An invoice, a promo code, shipping, another billing address, a note.",
                    placed(&sample.orders.invoiced, ""),
                ),
                case(
                    "Shipped, two parcels",
                    "One on its way, one out for delivery.",
                    placed(&sample.orders.shipped, ""),
                ),
                case(
                    "Shipped, no news of the parcel",
                    "",
                    placed(&sample.orders.shipped_no_news, ""),
                ),
                case(
                    "Shipped, late",
                    "A parcel in trouble.",
                    placed(&sample.orders.late, ""),
                ),
                case(
                    "Delivered, with reviews",
                    "One waiting, one published with a reply, one not published, one to \
                     write.",
                    placed(&sample.orders.delivered, ""),
                ),
                case(
                    "Cancellation in progress",
                    "",
                    placed(&sample.orders.cancelling, ""),
                ),
                case(
                    "Cancelled, nothing charged",
                    "",
                    placed(&sample.orders.cancelled, ""),
                ),
                case(
                    "Just cancelled by the shopper",
                    "",
                    placed(&sample.orders.cancelled, "cancelled=1"),
                ),
                case(
                    "Cancelled and refunded",
                    "An invoice and a credit note.",
                    placed(&sample.orders.refunded, ""),
                ),
                case(
                    "Someone else's order",
                    "Sent to sign in first.",
                    through(
                        cx,
                        Scene {
                            shopper: nobody(),
                            to: order(&sample.orders.someone_elses),
                            ..Default::default()
                        },
                    ),
                ),
            ],
        },
        Group {
            title: "Parcel tracking",
            cases: vec![
                case(
                    "Two parcels on their way",
                    "",
                    tracking(&sample.orders.shipped),
                ),
                case(
                    "Shipped, no news",
                    "",
                    tracking(&sample.orders.shipped_no_news),
                ),
                case("Late", "", tracking(&sample.orders.late)),
                case("Delivered", "", tracking(&sample.orders.delivered)),
                case("Not shipped yet", "", tracking(&sample.orders.paid)),
                case("Cancelled", "", tracking(&sample.orders.cancelled)),
            ],
        },
        Group {
            title: "Account",
            cases: vec![
                case(
                    "Signing in",
                    "Any address; the code is any six digits.",
                    through(
                        cx,
                        Scene {
                            shopper: nobody(),
                            to: account::sign_in::sign_in_url(cx, None, None),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "Entering the code",
                    "",
                    through(
                        cx,
                        Scene {
                            shopper: nobody(),
                            code_sent_to: Some("camille.martin@example.com".into()),
                            to: href!(account::sign_in::code::index).resolve(cx),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "A wrong code",
                    "",
                    through(
                        cx,
                        Scene {
                            shopper: nobody(),
                            code_sent_to: Some("camille.martin@example.com".into()),
                            to: with(
                                href!(account::sign_in::code::index).resolve(cx),
                                "error=wrong_code",
                            ),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "The account",
                    "Who is signed in, signing out, deleting the account.",
                    through(
                        cx,
                        Scene {
                            shopper: regular(),
                            to: account_page(),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "Orders of a regular shopper",
                    "Orders in every state.",
                    through(
                        cx,
                        Scene {
                            shopper: regular(),
                            to: href!(account::orders::index).resolve(cx),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "Orders of a new account",
                    "No order.",
                    through(
                        cx,
                        Scene {
                            shopper: Some(sample.shoppers.new.to_owned()),
                            to: href!(account::orders::index).resolve(cx),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "Addresses of a regular shopper",
                    "Two saved addresses.",
                    through(
                        cx,
                        Scene {
                            shopper: regular(),
                            to: href!(account::addresses::index).resolve(cx),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "Addresses of a new account",
                    "No address.",
                    through(
                        cx,
                        Scene {
                            shopper: Some(sample.shoppers.new.to_owned()),
                            to: href!(account::addresses::index).resolve(cx),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "Newsletter",
                    "The switch, on for this shopper.",
                    through(
                        cx,
                        Scene {
                            shopper: regular(),
                            to: href!(account::newsletter::index).resolve(cx),
                            ..Default::default()
                        },
                    ),
                ),
                case(
                    "Deleting the account",
                    "",
                    through(
                        cx,
                        Scene {
                            shopper: regular(),
                            to: href!(account::delete::index).resolve(cx),
                            ..Default::default()
                        },
                    ),
                ),
            ],
        },
        Group {
            title: "Blog and the shop's own pages",
            cases: vec![
                case("Blog", "", href!(blog::index).resolve(cx)),
                case(
                    "Article with a cover",
                    "Headings, a list, a quote, a link.",
                    article(&sample.articles.with_cover),
                ),
                case(
                    "Article without a cover",
                    "",
                    article(&sample.articles.without_cover),
                ),
                case(
                    "Legal notice",
                    "",
                    href!(mentions_legales::index).resolve(cx),
                ),
                case(
                    "Terms of sale",
                    "",
                    href!(conditions_generales_de_vente::index).resolve(cx),
                ),
                case(
                    "Privacy policy",
                    "",
                    href!(politique_de_confidentialite::index).resolve(cx),
                ),
                case(
                    "Shipping policy",
                    "",
                    href!(politique_de_livraison::index).resolve(cx),
                ),
                case(
                    "Refund policy",
                    "",
                    href!(politique_de_remboursement::index).resolve(cx),
                ),
                case("About", "", href!(qui_sommes_nous::index).resolve(cx)),
            ],
        },
        Group {
            title: "Forms and mailed links",
            cases: vec![
                case("Contact form", "", href!(support_client::index).resolve(cx)),
                case(
                    "Contact form, message sent",
                    "",
                    with(href!(support_client::index).resolve(cx), "sent=1"),
                ),
                case("Cookie choices", "", href!(cookies::index).resolve(cx)),
                case(
                    "Newsletter, confirming a sign-up",
                    "",
                    href!(
                        newsletter::confirm::token::index,
                        newsletter::confirm::token::token: sample.newsletter_token.to_owned()
                    )
                    .resolve(cx),
                ),
                case(
                    "Newsletter, unsubscribing",
                    "",
                    href!(
                        newsletter::unsubscribe::token::index,
                        newsletter::unsubscribe::token::token: sample.newsletter_token.to_owned()
                    )
                    .resolve(cx),
                ),
                case(
                    "Automated mails, opting out",
                    "",
                    href!(
                        emails::opt_out::token::index,
                        emails::opt_out::token::token: sample.newsletter_token.to_owned()
                    )
                    .resolve(cx),
                ),
                case(
                    "Review link from a mail",
                    "Opens the order to review, once signed in.",
                    href!(reviews::token::index, reviews::token::token: sample.review_link.clone())
                        .resolve(cx),
                ),
                case(
                    "Review link, expired",
                    "",
                    href!(
                        reviews::token::index,
                        reviews::token::token: sample.review_link_expired.to_owned()
                    )
                    .resolve(cx),
                ),
            ],
        },
        Group {
            title: "When the dashboard is away",
            cases: vec![case(
                "The dashboard is away",
                "What the cart, the checkout and the account answer meanwhile.",
                href!(away::index).resolve(cx),
            )],
        },
        Group {
            title: "In English",
            cases: vec![
                in_english("Home", "", "/"),
                in_english(
                    "A product worded in English",
                    "",
                    &format!("/p/{}", sample.in_english.product),
                ),
                in_english(
                    "A product that is not",
                    "Reads in French: the shop's main language.",
                    &format!("/p/{}", sample.products.few_left),
                ),
                in_english(
                    "A category worded in English",
                    "",
                    &format!("/c/{}", sample.in_english.category),
                ),
                in_english(
                    "An article worded in English",
                    "",
                    &format!("/blog/{}", sample.in_english.article),
                ),
                in_english("Cart", "Holds what the browser's cart holds.", "/cart"),
                in_english(
                    "This list",
                    "Its links then lead to English pages.",
                    "/preview",
                ),
            ],
        },
        Group {
            title: "In English, for the United Kingdom",
            cases: vec![
                in_british(
                    "Home",
                    "Its own addresses, told to search engines as en-GB.",
                    "/",
                ),
                in_british(
                    "A product the country words its own way",
                    "Its description is the United Kingdom's, its name English's.",
                    &format!("/p/{}", sample.in_english.product),
                ),
                in_british(
                    "A product it does not",
                    "Reads as English does.",
                    &format!("/p/{}", sample.in_english.other_product),
                ),
                in_british(
                    "A product worded in neither",
                    "Reads in French: the shop's main language.",
                    &format!("/p/{}", sample.products.few_left),
                ),
                in_british(
                    "A category",
                    "At English's address.",
                    &format!("/c/{}", sample.in_english.category),
                ),
                // The country is priced apart: its address shows its
                // prices, in pounds.
                in_british(
                    "Whole shop, in pounds",
                    "The country's own prices, and the country chooser in the footer.",
                    "/boutique",
                ),
                in_british(
                    "Whole shop, one price band",
                    "The bands are worded in pounds.",
                    "/boutique?min_price=0&max_price=50",
                ),
                in_british(
                    "Cart",
                    "Holds what the browser's cart holds, in pounds.",
                    "/cart",
                ),
                Case {
                    name: "Checkout",
                    note: "Priced in pounds, delivered in the United Kingdom; another \
                           country prices it again.",
                    href: through(
                        cx,
                        Scene {
                            cart: Some(sample.carts.full.clone()),
                            shopper: nobody(),
                            to: english.write("en-gb", "/checkout"),
                            ..Default::default()
                        },
                    ),
                    language: Some("en-GB"),
                },
            ],
        },
    ]
}

/// The bar's look: its own rules and the system's colours, so it stands
/// apart from the shop whatever the shop's sheet does. Beside the page on
/// a wide screen, which keeps its own width less the bar's; over it on a
/// narrow one.
const BAR_CSS: &str = "
.preview-bar { position: fixed; inset: 0 auto 0 0; z-index: 2147483000; width: 17rem; box-sizing: border-box; overflow-y: auto; padding: 0 0.75rem 2rem; background: Canvas; color: CanvasText; border-right: 1px solid; font: 13px/1.35 system-ui, sans-serif; text-align: left; }
.preview-bar * { font: inherit; color: inherit; }
.preview-bar-head { position: sticky; top: 0; display: flex; gap: 0.25rem; align-items: center; padding: 0.6rem 0; background: Canvas; border-bottom: 1px solid; }
.preview-bar-head a { flex: 1; font-weight: 700; }
.preview-bar button, .preview-bar-show { cursor: pointer; padding: 0.2rem 0.5rem; border: 1px solid; border-radius: 0; background: Canvas; color: CanvasText; font: 13px/1.35 system-ui, sans-serif; }
.preview-bar details { margin-top: 0.75rem; }
.preview-bar summary { cursor: pointer; font-weight: 700; }
.preview-bar ul { list-style: none; margin: 0.25rem 0 0; padding: 0; }
.preview-bar li a { display: block; padding: 0.2rem 0.4rem; text-decoration: none; }
.preview-bar li a:hover { text-decoration: underline; }
.preview-bar li a[aria-current] { font-weight: 700; outline: 2px solid; outline-offset: -2px; }
.preview-bar-show { position: fixed; left: 0; bottom: 1rem; z-index: 2147483000; border-left: 0; }
.preview-closed .preview-bar, html:not(.preview-closed) .preview-bar-show { display: none; }
@media (min-width: 900px) { html:not(.preview-closed) body { margin-left: 17rem; } }
@media print { .preview-bar, .preview-bar-show { display: none; } html body { margin-left: 0; } }
";

/// Hides and shows the bar, as last left (hidden at first on a narrow
/// screen); remembers which state was opened, a link through [`go`] ending
/// at an address that does not say; and steps to the one before or after.
const BAR_SCRIPT: &str = r#"
(() => {
  const root = document.documentElement;
  const bar = document.querySelector("[data-preview-bar]");
  const read = (store, key) => { try { return store.getItem(key); } catch { return null; } };
  const write = (store, key, value) => { try { store.setItem(key, value); } catch {} };
  const kept = read(localStorage, "preview-bar");
  const closed = kept ? kept === "closed" : innerWidth < 900;
  root.classList.toggle("preview-closed", closed);
  for (const button of document.querySelectorAll("[data-preview-toggle]")) {
    button.addEventListener("click", () => {
      const now = root.classList.toggle("preview-closed");
      write(localStorage, "preview-bar", now ? "closed" : "open");
    });
  }
  const links = [...bar.querySelectorAll("[data-preview-go]")];
  const at = Number(read(sessionStorage, "preview-at") ?? -1);
  const open = (index) => {
    const link = links[index];
    if (!link) return;
    write(sessionStorage, "preview-at", String(index));
    write(sessionStorage, "preview-scroll", String(bar.scrollTop));
    location.assign(link.href);
  };
  links.forEach((link, index) => link.addEventListener("click", (event) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.button) return;
    event.preventDefault();
    open(index);
  }));
  // The list's own links are the same ones, in the same order.
  document.querySelectorAll("[data-preview-case]").forEach((link, index) =>
    link.addEventListener("click", () => write(sessionStorage, "preview-at", String(index))));
  bar.querySelector("[data-preview-previous]").addEventListener("click", () => open(at - 1));
  bar.querySelector("[data-preview-next]").addEventListener("click", () => open(at + 1));
  bar.querySelector("[data-preview-previous]").disabled = at < 1;
  bar.querySelector("[data-preview-next]").disabled = at >= links.length - 1;
  const current = links[at];
  if (current) {
    current.setAttribute("aria-current", "page");
    bar.querySelector("[data-preview-position]").textContent = `${at + 1} / ${links.length}`;
  }
  bar.scrollTop = Number(read(sessionStorage, "preview-scroll") ?? 0);
  current?.scrollIntoView({ block: "nearest" });
})();
"#;

/// The list beside every page of a preview, for the shell to carry: one
/// link per page and state, as [`index`] lists them, and nothing at all in
/// a shop that is a merchant's.
#[topcoat::view::component]
pub async fn sidebar(cx: &Cx) -> Result<impl View> {
    let groups = match store(cx).sample() {
        Some(sample) => groups(cx, sample).await,
        None => Vec::new(),
    };
    Ok(view! {
        if !groups.is_empty() {
            <style>(Unescaped::new_unchecked(BAR_CSS))</style>
            <aside class="preview-bar" aria-label="Preview" data-preview-bar="">
                <div class="preview-bar-head">
                    <a href=(href!(index))>"Preview"</a>
                    <span data-preview-position=""></span>
                    <button type="button" data-preview-previous="" aria-label="Previous state">"←"</button>
                    <button type="button" data-preview-next="" aria-label="Next state">"→"</button>
                    <button type="button" data-preview-toggle="">"Hide"</button>
                </div>
                <nav aria-label="Pages and states">
                    for group in &groups {
                        <details open="">
                            <summary>(group.title)</summary>
                            <ul>
                                for case in &group.cases {
                                    <li>
                                        <a href=(&case.href) hreflang=(case.language) title=(case.note) data-preview-go="">(case.name)</a>
                                    </li>
                                }
                            </ul>
                        </details>
                    }
                </nav>
            </aside>
            <button type="button" class="preview-bar-show" data-preview-toggle="">"Preview"</button>
            <script>(Unescaped::new_unchecked(BAR_SCRIPT))</script>
        }
    })
}

/// What the list looks like: its own few rules, so it reads the same
/// whatever the shop's sheet does.
const LIST_CSS: &str = "
.preview-list h2 { margin: 2rem 0 0.5rem; }
.preview-list ul { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.25rem 2rem; grid-template-columns: repeat(auto-fill, minmax(18rem, 1fr)); }
.preview-list li { padding: 0.35rem 0; }
.preview-list small { display: block; opacity: 0.7; }
";

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let Some(sample) = store(cx).sample() else {
        return Err(not_found().into());
    };
    let nav = menu(cx).await?;
    let groups = groups(cx, sample).await;
    let pages: usize = groups.iter().map(|group| group.cases.len()).sum();
    Ok(view! {
        document(
            title: "Preview",
            nav: &nav,
            noindex: true,
            <div class="wrap preview-list" data-preview="">
                <style>(LIST_CSS)</style>
                <h1>"Preview"</h1>
                <p>
                    "A sample shop: " (pages) " pages and states to look at. Nothing here \
                     is sold, charged or mailed, and everything is as it was when the \
                     preview next starts. The promo code is "
                    <code>(sample.discount_code)</code> "."
                </p>
                for group in &groups {
                    <section data-preview-group=(group.title)>
                        <h2>(group.title)</h2>
                        <ul>
                            for case in &group.cases {
                                <li>
                                    <a href=(&case.href) hreflang=(case.language) data-preview-case="">(case.name)</a>
                                    if !case.note.is_empty() {
                                        <small>(case.note)</small>
                                    }
                                </li>
                            }
                        </ul>
                    </section>
                }
            </div>
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use timada_storefront::Store;
    use topcoat::{cookie::Key, router::RouterService};

    /// The preview served on a port of its own, and every link of its list
    /// followed as a browser follows it, cookies kept from one to the next.
    #[tokio::test(flavor = "multi_thread")]
    async fn every_page_of_the_list_shows() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let store = Store::preview(pages(Preview::at(&url))).await.unwrap();
        let service = RouterService::new(crate::app::router(
            store.clone(),
            Key::generate(),
            Vec::new(),
        ));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(topcoat::serve_until(listener, service, async {
            let _ = stopped.await;
        }));

        let browser = reqwest::Client::builder()
            .cookie_store(true)
            .build()
            .unwrap();
        let list = browser.get(format!("{url}/preview")).send().await.unwrap();
        assert_eq!(list.status(), 200);
        let list = list.text().await.unwrap();
        let links: Vec<String> = list
            .split("<a href=\"")
            .skip(1)
            .filter_map(|rest| {
                let (href, rest) = rest.split_once('"')?;
                let (tag, _) = rest.split_once('>')?;
                tag.contains("data-preview-case")
                    .then(|| href.replace("&amp;", "&"))
            })
            .collect();
        assert!(links.len() > 80, "{} links", links.len());
        for link in &links {
            let page = browser.get(format!("{url}{link}")).send().await.unwrap();
            // The one page that says the dashboard is away says so as it
            // would for good.
            let expected = if link.ends_with("/preview/away") {
                503
            } else {
                200
            };
            assert_eq!(page.status(), expected, "{link} -> {}", page.url());
            let html = page.text().await.unwrap();
            assert!(html.contains("</html>"), "{link}");
        }

        let _ = stop.send(());
        server.await.unwrap().unwrap();
        store.shutdown().await;
    }

    /// English as the United Kingdom reads it has its own addresses: what
    /// the country says its own way over what English says, at English's
    /// slug, told to search engines as `en-GB`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_language_worded_for_a_country_has_its_own_pages() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let store = Store::preview(pages(Preview::at(&url))).await.unwrap();
        let service = RouterService::new(crate::app::router(
            store.clone(),
            Key::generate(),
            Vec::new(),
        ));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(topcoat::serve_until(listener, service, async {
            let _ = stopped.await;
        }));
        let browser = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        // As a browser going to a page asks for it.
        let page = async |path: &str| {
            let answer = browser
                .get(format!("{url}{path}"))
                .header("sec-fetch-mode", "navigate")
                .send()
                .await
                .unwrap();
            let status = answer.status().as_u16();
            let to = answer
                .headers()
                .get("location")
                .map(|to| to.to_str().unwrap().to_owned());
            (status, to, answer.text().await.unwrap())
        };
        // A product's page is read at its address under its category: the
        // one a slug leads to, and what it shows.
        let product = async |path: &str| {
            let mut path = path.to_owned();
            loop {
                match page(&path).await {
                    (308, Some(to), _) => path = to,
                    (status, _, html) => {
                        assert_eq!(status, 200, "{path}");
                        return (path, html);
                    }
                }
            }
        };

        let (at, british) = product("/en-gb/p/stoneware-mug").await;
        assert!(
            at.starts_with("/en-gb/") && at.ends_with("/stoneware-mug"),
            "{at}"
        );
        assert!(british.contains(r#"<html lang="en-GB">"#), "{british}");
        // The country's description, English's name.
        assert!(british.contains("half a pint"), "{british}");
        assert!(british.contains("Stoneware mug"), "{british}");
        // Each address of the page, by what it is for: the country's is
        // English's under its own code.
        let (english_at, _) = product("/en/p/stoneware-mug").await;
        let (french_at, _) = product("/p/tasse-en-gres").await;
        assert_eq!(at, english_at.replacen("/en/", "/en-gb/", 1));
        for (code, path) in [
            ("fr", &french_at),
            ("en", &english_at),
            ("en-GB", &at),
            ("x-default", &french_at),
        ] {
            // The preview has no public address: its links are paths.
            let link = format!(r#"<link rel="alternate" hreflang="{code}" href="{path}">"#);
            assert!(british.contains(&link), "{link}\n{british}");
        }
        assert!(
            british.contains(&format!(r#"<link rel="canonical" href="{at}">"#)),
            "{british}"
        );
        // Its links stay under the country's address, named as English
        // names the pages.
        assert!(british.contains(r#"href="/en-gb/shop""#), "{british}");
        assert!(!british.contains(r#"href="/en/shop""#), "{british}");
        assert!(british.contains("English (United Kingdom)"), "{british}");

        // English alone keeps its own description.
        let (_, english) = product("/en/p/stoneware-mug").await;
        assert!(english.contains(r#"<html lang="en">"#));
        assert!(english.contains("Holds 25 cl"), "{english}");
        assert!(!english.contains("half a pint"), "{english}");

        // A product the country does not word reads as English does, and
        // one worded in neither as the main language does.
        let (_, lamp) = product("/en-gb/p/desk-lamp").await;
        assert!(lamp.contains("Articulated desk lamp"), "{lamp}");
        // The pages are named as English names them, one address a page.
        let (status, to, _) = page("/en-gb/boutique").await;
        assert_eq!((status, to.as_deref()), (308, Some("/en-gb/shop")));
        let (status, _, _) = page("/en-gb/shop").await;
        assert_eq!(status, 200);
        // Its own files for search engines, listed with the others.
        let (status, _, files) = page("/sitemap.xml").await;
        assert_eq!(status, 200);
        assert!(files.contains("/en-gb/sitemap-pages.xml</loc>"), "{files}");
        let (status, _, products) = page("/en-gb/sitemap-products.xml?part=1").await;
        assert_eq!(status, 200);
        assert!(products.contains("/en-gb/"), "{products}");
        assert!(products.contains("stoneware-mug"), "{products}");

        // Asked for by its country from English's address, the page is
        // the country's own; an address already the country's drops the
        // question.
        let (status, to, _) = page("/en/p/stoneware-mug?country=GB").await;
        assert_eq!(
            (status, to.as_deref()),
            (307, Some("/en-gb/p/stoneware-mug"))
        );
        let (status, to, _) = page("/en-gb/shop?country=gb&page=2").await;
        assert_eq!((status, to.as_deref()), (307, Some("/en-gb/shop?page=2")));
        // The United Kingdom has no address in French nor in German: a
        // reader of those who says they are there stays where they are,
        // priced for it, and the product they asked for is still the one
        // they read (#1136). Under `/en-gb` its French slug names nothing.
        for home in ["/?country=GB", "/de?country=GB"] {
            let (status, to, _) = page(home).await;
            assert_eq!((status, to), (200, None), "{home}");
        }
        let french = &store.sample().unwrap().products.simple;
        let (at, _) = product(&format!("/p/{french}?country=GB")).await;
        assert!(
            !at.starts_with("/en") && at.ends_with(&format!("/{french}?country=GB")),
            "{at}"
        );
        // Another country's prices are read at English's own address.
        let (status, to, _) = page("/en-gb/shop?country=DE").await;
        assert_eq!((status, to.as_deref()), (307, Some("/en/shop?country=DE")));
        // A script that asks stays where it is (the checkout priced
        // again), whether the browser says what the request is or not; a
        // browser that does not say is known by what a navigation accepts.
        for (name, value, status) in [
            ("sec-fetch-mode", "cors", 200),
            ("accept", "text/html", 200),
            ("accept", "*/*", 200),
            (
                "accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                307,
            ),
        ] {
            let asked = browser
                .get(format!("{url}/en-gb/shop?country=DE"))
                .header(name, value)
                .send()
                .await
                .unwrap();
            assert_eq!(asked.status(), status, "{name}: {value}");
        }

        // The country is priced apart (#1119): its address shows its own
        // prices, in pounds, and words the price bands in them; the shop's
        // own address stays in euros.
        let (_, british_shop) = product("/en-gb/shop").await;
        assert!(british_shop.contains("data-price-band"), "{british_shop}");
        assert!(british_shop.contains("£50"), "{british_shop}");
        assert!(
            british_shop.contains(r#"data-cart-total="">£0.00"#),
            "{british_shop}"
        );
        // No price of it is left in euros; the shop's announcement names
        // euros in its own words.
        assert!(!british_shop.contains("€0.00"), "{british_shop}");
        assert_eq!(british_shop.matches('€').count(), 1, "{british_shop}");
        let (_, french_shop) = product("/boutique").await;
        assert!(french_shop.contains("€"), "{french_shop}");
        assert!(!french_shop.contains("£"), "{french_shop}");

        // The shop's own pages read in each language, not in French
        // everywhere.
        let (_, german) = product("/de/mentions-legales").await;
        assert!(german.contains("Impressum"), "{german}");
        assert!(german.contains("Geben Sie hier"), "{german}");
        let (_, french) = product("/mentions-legales").await;
        assert!(french.contains("Indiquez ici"), "{french}");

        let _ = stop.send(());
        server.await.unwrap().unwrap();
        store.shutdown().await;
    }

    /// A product taken off sale sends its shoppers to the nearest ones
    /// still on sale from the address it was sold at, under its category,
    /// as from its own route (#1134); one whose shelf is empty has that
    /// page too, for the cart to link, and one to buy does not.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_product_off_sale_leads_to_the_nearest_from_every_address_it_had() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let store = Store::preview(pages(Preview::at(&url))).await.unwrap();
        let service = RouterService::new(crate::app::router(
            store.clone(),
            Key::generate(),
            Vec::new(),
        ));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(topcoat::serve_until(listener, service, async {
            let _ = stopped.await;
        }));
        let browser = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let page = async |path: &str| {
            let answer = browser.get(format!("{url}{path}")).send().await.unwrap();
            let status = answer.status().as_u16();
            let to = answer
                .headers()
                .get("location")
                .map(|to| to.to_str().unwrap().to_owned());
            (status, to, answer.text().await.unwrap())
        };
        let sample = store.sample().unwrap().clone();

        // The sample's candlestick was taken off sale; it was filed under
        // a category, so its address was under that category's path.
        let gone = "bougeoir-en-laiton";
        let retired = format!("/p/{gone}/retire");
        for asked in [
            format!("/p/{gone}"),
            format!("/decoration/{gone}"),
            format!("/decoration/{gone}?utm_source=mail"),
        ] {
            let (status, to, _) = page(&asked).await;
            assert_eq!(
                (status, to.as_deref()),
                (307, Some(retired.as_str())),
                "{asked}"
            );
        }
        let (status, _, html) = page(&retired).await;
        assert_eq!(status, 200);
        assert!(html.contains(r#"data-off-sale="off_sale""#), "{html}");
        assert!(html.contains("data-off-sale-nearest"), "{html}");
        // Nothing the shop ever had: a 404, at a path as at the route.
        for never in [
            "/decoration/jamais-vu",
            "/p/jamais-vu",
            "/p/jamais-vu/retire",
        ] {
            assert_eq!(page(never).await.0, 404, "{never}");
        }

        // On sale with nothing left: the page says so. To buy: its own.
        let sold_out = &sample.products.sold_out;
        let (status, _, html) = page(&format!("/p/{sold_out}/retire")).await;
        assert_eq!(status, 200);
        assert!(html.contains(r#"data-off-sale="sold_out""#), "{html}");
        let simple = &sample.products.simple;
        let (status, to, _) = page(&format!("/p/{simple}/retire")).await;
        assert_eq!(status, 307);
        assert!(to.is_some_and(|to| to.ends_with(&format!("/{simple}"))));

        let _ = stop.send(());
        server.await.unwrap().unwrap();
        store.shutdown().await;
    }

    /// The addresses of a country's wording the shop is not read in lead
    /// to the same page in its language (#1120): the sample shop has
    /// neither `en-us` nor `fr-be`. Portuguese, which it was never worded
    /// in, stays a 404.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_address_of_a_language_the_shop_left_leads_somewhere() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let store = Store::preview(pages(Preview::at(&url))).await.unwrap();
        let service = RouterService::new(crate::app::router(
            store.clone(),
            Key::generate(),
            Vec::new(),
        ));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(topcoat::serve_until(listener, service, async {
            let _ = stopped.await;
        }));
        let browser = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let leads = async |path: &str| {
            let answer = browser.get(format!("{url}{path}")).send().await.unwrap();
            let to = answer
                .headers()
                .get("location")
                .map(|to| to.to_str().unwrap().to_owned());
            (answer.status().as_u16(), to)
        };
        for (asked, to) in [
            // A country's own, its language still there: the same page in
            // it, at the country's prices, the rest of the query kept.
            ("/en-us/shop?page=2", "/en/shop?country=US&page=2"),
            ("/en-us", "/en?country=US"),
            ("/fr-be/boutique", "/boutique?country=BE"),
            // Unless the address asks for another country itself.
            ("/en-us/shop?country=none", "/en/shop?country=none"),
        ] {
            let (status, there) = leads(asked).await;
            assert_eq!((status, there.as_deref()), (307, Some(to)), "{asked}");
        }
        // Where they lead answers.
        for there in ["/en/shop?country=US&page=2", "/boutique?country=BE"] {
            assert_eq!(leads(there).await.0, 200, "{there}");
        }
        // A language the shop is read in, one it never had, and a path
        // that names no language.
        assert_eq!(leads("/en/shop").await, (200, None));
        for never in [
            "/pt",
            "/pt/boutique?q=bougie",
            "/pt-br/boutique",
            "/zz/boutique",
        ] {
            assert_eq!(leads(never).await.0, 404, "{never}");
        }

        let _ = stop.send(());
        server.await.unwrap().unwrap();
        store.shutdown().await;
    }

    #[test]
    fn every_starting_text_has_a_title_and_a_body() {
        for (slug, text) in OWN_PAGES {
            let (title, body) = titled(text);
            assert!(title.is_some_and(|title| !title.is_empty()), "{slug}");
            assert!(!body.trim().is_empty(), "{slug}");
            assert!(!body.starts_with("---"), "{slug}");
        }
    }
}
