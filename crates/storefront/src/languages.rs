//! The languages the shop's storefront is read in, as the merchant set
//! them in the back office (`timada-pages`): the main one, which the
//! products, the categories, the pages and the articles are written in, and
//! the others they are translated into. The catalog subscription copies
//! them into `storefront_languages`, with the languages worded for one
//! country (`en-gb`). The library gives the list; which
//! address shows which language is the host's.

use evento::{Executor, metadata::RawEvent, subscription::Context};
use timada_core::db::Db;
pub use timada_pages::ShopLanguages;
use timada_pages::aggregator::{LanguageCountries, Languages};
use timada_pages::{
    language_countries_id, language_countries_projection, languages_id, languages_projection,
};
use topcoat_core::context::Cx;
use topcoat_core::error::{Error, Result};

use crate::context::store;

/// The languages the storefront is read in; `None` while the shop never
/// set them, which leaves it in the host's own language.
pub async fn published_languages(db: &Db) -> anyhow::Result<Option<ShopLanguages>> {
    let row: Option<(String, String, String)> = db
        .fetch_optional(
            "SELECT main, others_json, countries_json FROM storefront_languages",
            (),
        )
        .await?;
    Ok(row.map(|(main, others, countries)| ShopLanguages {
        main,
        others: serde_json::from_str(&others).unwrap_or_default(),
        countries: serde_json::from_str(&countries).unwrap_or_default(),
    }))
}

/// The languages the storefront is read in; see [`published_languages`].
pub async fn shop_languages(cx: &Cx) -> Result<Option<ShopLanguages>> {
    published_languages(store(cx).db())
        .await
        .map_err(Error::from_anyhow)
}

/// Copies the shop's languages as they stand.
#[evento::subscription_all]
pub(crate) async fn on_languages_event<E: Executor>(
    context: &Context<'_, E>,
    _event: RawEvent<Languages>,
) -> anyhow::Result<()> {
    copy_languages(context).await
}

/// Copies the languages the shop is worded in for a country as they stand.
#[evento::subscription_all]
pub(crate) async fn on_language_countries_event<E: Executor>(
    context: &Context<'_, E>,
    _event: RawEvent<LanguageCountries>,
) -> anyhow::Result<()> {
    copy_languages(context).await
}

/// The one row, whole, from the two streams that say it: the languages and
/// the ones worded for a country. Whichever event comes first writes what
/// both say by then, so the order they arrive in does not matter. A shop
/// has countries only once it has languages: until those are set, nothing
/// is copied.
async fn copy_languages<E: Executor>(context: &Context<'_, E>) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = languages_projection()
        .load(languages_id())
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let countries = language_countries_projection()
        .load(language_countries_id())
        .execute(context.executor)
        .await?
        .map(|state| state.countries)
        .unwrap_or_default();
    db.execute(
        "INSERT INTO storefront_languages (id, main, others_json, countries_json)
         VALUES (1, ?1, ?2, ?3)
         ON CONFLICT (id) DO UPDATE SET main = excluded.main, others_json = excluded.others_json,
            countries_json = excluded.countries_json",
        (
            state.main.as_str(),
            serde_json::to_string(&state.others)?,
            serde_json::to_string(&countries)?,
        ),
    )
    .await?;
    // A language worded for a country reads what its language says from
    // its first day.
    crate::translations::follow_languages(&db, &countries).await
}
