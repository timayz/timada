//! A shop's mails follow the languages its storefront is read in until the
//! merchant picks the mails' own (#1108): opening German on the Languages
//! page is enough for a shopper who reads `/de/…` to get their sign-in
//! code, their order's confirmation and their parcels' news in German.
//!
//! The storefront's languages live on streams of their own
//! (`timada-pages/Languages`, `timada-pages/LanguageCountries`), the mails'
//! on the tenant's, which every send already reads. A saga copies the first
//! to the second each time they change (`Tenant::MailLanguagesFollowed`),
//! so a send reads one stream, not three. The copy is kept beside the
//! languages a merchant picks, never over them: picked ones go before, and
//! the saga need not know whether any are.

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_pages::aggregator::{CountriesSet, LanguagesSet};

use crate::cluster::Executor;

pub const SUBSCRIPTION: &str = "timada-dashboard/mail-languages";

/// Records the languages the storefront of `tenant_id` is read in today
/// for its mails to follow: its main one, and the others, a country's
/// wording (`en-gb`) counted as its language. Today's, not an event's: the
/// saga replayed from an old event writes what the shop is read in now.
/// Whether anything was written.
pub async fn follow<E: evento::Executor + Clone>(
    store: &E,
    tenant_id: &str,
) -> anyhow::Result<bool> {
    let Some(languages) = timada_pages::Command::new(store.clone(), tenant_id)
        .languages()
        .await?
    else {
        return Ok(false);
    };
    let written = timada_tenancy::Command(store.clone())
        .follow_storefront_languages(tenant_id, &languages.main, &languages.spoken())
        .await?;
    if written {
        tracing::debug!(tenant = %tenant_id, main = %languages.main, "the mails follow the storefront's languages");
    }
    Ok(written)
}

/// Copies a storefront's languages to its shop's mails each time they
/// change. A saga: it follows the node's own work group, in every shop.
pub fn subscription<E: evento::Executor>(store: Executor) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(store)
        .handler(on_languages_set())
        .handler(on_countries_set())
        .retry(5)
}

#[evento::subscription]
async fn on_languages_set<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<LanguagesSet>,
) -> anyhow::Result<()> {
    let store: Executor = context.extract();
    follow(&store, &event.tenant).await?;
    Ok(())
}

/// A country's wording brings its language to the storefront (`en-gb` in a
/// shop not read in English alone), or takes it away.
#[evento::subscription]
async fn on_countries_set<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<CountriesSet>,
) -> anyhow::Result<()> {
    let store: Executor = context.extract();
    follow(&store, &event.tenant).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use evento::Evento;
    use timada_tenancy::{CreateTenant, SetMailLanguages};

    use super::*;

    const ALICE: &str = "user-alice";

    #[tokio::test]
    async fn the_mails_follow_the_storefront_until_the_shop_picks_its_own() {
        let turso = evento::Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&turso).await.unwrap();
        let store = Evento::new(turso);
        let tenancy = timada_tenancy::Command(store.clone());
        let tenant = tenancy
            .create_tenant(CreateTenant {
                name: "Acme".to_owned(),
                owner_user_id: ALICE.to_owned(),
            })
            .await
            .unwrap();
        let settle = || async {
            subscription::<Evento>(store.clone())
                .run_once(&store)
                .await
                .unwrap();
            tenancy.load_tenant(&tenant.id).await.unwrap().unwrap()
        };
        // A storefront that never said its languages: English, as before.
        assert_eq!(settle().await.mail_languages(), ["en"]);

        // French, German too, and English for the United Kingdom: a
        // country's wording counts as its language.
        let pages = timada_pages::Command::new(store.clone(), &tenant.id);
        pages
            .set_languages(ALICE, "fr", &["de".to_owned(), "en-gb".to_owned()])
            .await
            .unwrap();
        let shop = settle().await;
        assert!(shop.mails_follow_storefront());
        assert_eq!(shop.mail_languages(), ["fr", "en", "de"]);
        // Caught up, the saga has nothing more to write.
        assert!(!follow(&store, &tenant.id).await.unwrap());

        // The country's wording taken off: English goes with it.
        pages
            .set_languages(ALICE, "fr", &["de".to_owned()])
            .await
            .unwrap();
        assert_eq!(settle().await.mail_languages(), ["fr", "de"]);

        // The merchant's own list goes before, and stays.
        tenancy
            .set_mail_languages(
                ALICE,
                &tenant.id,
                SetMailLanguages {
                    default: "fr".to_owned(),
                    others: Vec::new(),
                },
            )
            .await
            .unwrap();
        pages
            .set_languages(ALICE, "fr", &["de".to_owned(), "nl".to_owned()])
            .await
            .unwrap();
        let shop = settle().await;
        assert!(!shop.mails_follow_storefront());
        assert_eq!(shop.mail_languages(), ["fr"]);
    }
}
