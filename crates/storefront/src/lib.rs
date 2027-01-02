//! The headless storefront library: what a merchant's own topcoat app depends
//! on to sell from its timada store.
//!
//! [`Store::connect`] opens the connection to the store API with the tenant's
//! key, keeps a local copy of the published catalog current in the app's own
//! database ([`StoreDb::open`]: one Turso file, SQLite's format in a
//! pure-Rust engine, opened for several writers at once), and
//! [`RouterBuilderStoreExt::store`] puts it in the app context. Pages then read the catalog with [`products`] and
//! [`require_product`] inside their own markup; the one component shipped,
//! [`price`], renders a formatted price and nothing else: every class and
//! attribute comes from the merchant. Every amount a person reads (a cart's
//! totals, a shipping price, an offer's price) is written the way the host
//! writes its own prices when it hands a [`MoneyFormat`] to
//! [`StoreConfig::money`], and as `12.50 €` otherwise.
//!
//! Events stay on the store; only the subscription's cursor, the projection
//! snapshots and the product rows live in the local database (one per replica
//! of the app), so replicas never fence each other out and nothing accumulates
//! on the store.
//!
//! The library declares no page of its own: a library's routes must be added
//! by the host (`#[page]` discovery is the host's), so the only HTTP endpoint,
//! `GET {prefix}/status`, is registered explicitly under the prefix the host
//! chooses.

mod addresses;
mod announcements;
mod articles;
mod automations;
/// What a browser holds for its shopper, in cookies: the cart, the orders
/// placed, the checkout form as last filled, who is signed in.
pub mod browser;
mod build;
mod cart;
mod cart_forms;
mod checkout;
mod components;
mod config;
mod consent;
mod context;
mod countries;
mod crawlers;
mod db;
mod delivery;
mod error;
mod filters;
mod google_tag;
mod head;
mod held;
mod invoice;
mod languages;
mod live;
mod markets;
mod meta_pixel;
mod migrations;
mod money;
mod newsletter;
mod newsletter_popup;
mod page_parts;
mod pages;
mod paths;
mod phone;
mod places;
/// A sample shop to look at, with no store behind it.
pub mod preview;
mod query;
mod read_in;
mod read_model;
mod redirects;
mod reviews;
mod router;
mod serve;
mod shoppers;
mod sitemap;
mod source;
mod speaking;
mod store;
mod support;
mod tags;
mod terms;
mod translations;
mod wordings;
mod words;

pub use addresses::*;
pub use announcements::*;
pub use articles::*;
pub use automations::*;
pub use build::{ADDRESS_HEADER, BUILD_HEADER, of_this_program as build_of_this_program};
pub use cart::*;
pub use cart_forms::*;
pub use checkout::*;
pub use components::*;
pub use config::*;
pub use consent::*;
pub use context::*;
pub use countries::*;
pub use crawlers::*;
pub use db::*;
pub use delivery::{delivery_follows_country, products_delivered_to};
pub use error::*;
pub use filters::*;
pub use google_tag::*;
pub use head::*;
pub use held::{HeldEvent, PassedOver};
pub use invoice::*;
pub use languages::*;
pub use live::*;
pub use markets::{
    ShopMarket, listing_currency, price_product, priced_for, published_country_prices,
    published_currency, published_markets, shop_markets,
};
pub use meta_pixel::*;
pub use migrations::*;
pub use money::*;
pub use newsletter::*;
pub use newsletter_popup::*;
pub use page_parts::*;
pub use pages::*;
pub use paths::*;
pub use phone::*;
pub use places::*;
pub use preview::{Preview, Sample};
pub use query::*;
pub use read_in::{
    AddressCountry, AddressLanguage, ReadIn, Slugs, address_country, read_in, shopper_language,
};
pub use read_model::*;
pub use redirects::*;
pub use reviews::*;
pub use router::*;
pub use serve::*;
pub use shoppers::*;
pub use sitemap::*;
pub use source::*;
pub use speaking::*;
pub use store::*;
pub use support::*;
pub use tags::*;
pub use terms::*;
/// How long delivery takes, as [`Product`] and [`CartView`] carry it.
pub use timada_catalog::DeliveryDays;
/// The first parts of an address no category may take: a host checks the
/// names it gives its pages against them.
pub use timada_catalog::RESERVED_SLUGS;
pub use timada_core::Rendition;
/// A day from Unix seconds, for a host to write an article's date its own
/// way: `(year, month, day)` in UTC, and `YYYY-MM-DD`.
pub use timada_core::civil::{civil_date, format_date};
pub use translations::*;
pub use words::*;
