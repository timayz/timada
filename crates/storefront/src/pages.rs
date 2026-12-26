//! The text of the shop's own pages (legal notice, terms of sale, about
//! us), as the merchant published it in the back office (`timada-pages`).
//! The host decides which pages it has and where (`/mentions-legales`), and
//! each of its routes asks for its text by slug with [`page`]. The catalog
//! subscription copies each published page into `storefront_pages`, and
//! drops it once unpublished or deleted. The body is kept
//! as Markdown and turned into HTML on each read, with the pictures served
//! from [`StoreConfig::media_url`](crate::StoreConfig::media_url).

use evento::{Executor, metadata::RawEvent, subscription::Context};
use timada_core::db::{Db, FromRow, execute};
use timada_pages::aggregator::Page;
use timada_pages::{PageState, markdown_text, page_projection, render_markdown};
use topcoat_core::context::Cx;
use topcoat_core::error::{Error, Result};
use topcoat_router::error::not_found;

use crate::context::store;
use crate::query::search_key;
use crate::redirects::{MAIN, PAGE, write_former_slugs};

/// The longest description a page gives search engines when the merchant
/// wrote none: the start of its text.
pub(crate) const DESCRIPTION_CHARS: usize = 160;

/// A published page, ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicPage {
    pub id: String,
    pub slug: String,
    pub title: String,
    /// The body as HTML, cleaned: safe to write into the page unescaped.
    pub html: String,
    /// The title search engines show (the page's own unless one was set).
    pub meta_title: String,
    /// The description search engines show: the merchant's, or the start of
    /// the text.
    pub meta_description: String,
}

/// A link to a published page: what a search lists.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct PageLink {
    pub slug: String,
    pub title: String,
}

#[derive(FromRow)]
struct PageRow {
    id: String,
    slug: String,
    title: String,
    body: String,
    text: String,
    meta_title: String,
    meta_description: String,
}

/// A published page by slug, if any.
pub async fn published_page(
    db: &Db,
    slug: &str,
    media_url: Option<&str>,
) -> anyhow::Result<Option<PublicPage>> {
    // A slug moving from one page to another is briefly on both: the one
    // that moved last wins.
    let row: Option<PageRow> = db
        .fetch_optional(
            "SELECT id, slug, title, body, text, meta_title, meta_description
             FROM storefront_pages WHERE slug = ?1 ORDER BY updated_at DESC LIMIT 1",
            (slug,),
        )
        .await?;
    Ok(row.map(|row| PublicPage {
        html: render_markdown(&row.body, media_url.unwrap_or_default()),
        meta_title: if row.meta_title.is_empty() {
            row.title.clone()
        } else {
            row.meta_title
        },
        meta_description: if row.meta_description.is_empty() {
            excerpt(&row.text, DESCRIPTION_CHARS)
        } else {
            row.meta_description
        },
        id: row.id,
        slug: row.slug,
        title: row.title,
    }))
}

/// The published pages a word of whose title or text starts with `q`,
/// accents and case aside ("livrais" finds "livraison", "lit" does not find
/// "politique"), title matches first, at most `limit`.
pub async fn search_published_pages(
    db: &Db,
    q: &str,
    limit: usize,
) -> anyhow::Result<Vec<PageLink>> {
    search_published_pages_in(db, None, q, limit).await
}

/// [`search_published_pages`] read in `language`, one of the shop's other
/// languages: a page worded in it is matched by, and listed under, the
/// title and the text it has there, the others by their main ones.
pub async fn search_published_pages_in(
    db: &Db,
    language: Option<&str>,
    q: &str,
    limit: usize,
) -> anyhow::Result<Vec<PageLink>> {
    let key = search_key(q);
    if key.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    // A shop has a handful of pages: they are matched here rather than in
    // SQL, which has no accent folding.
    let mut pages: Vec<(String, String, String, String)> = db
        .fetch_all("SELECT id, slug, title, text FROM storefront_pages", ())
        .await?;
    if let Some(language) = language {
        let worded: Vec<(String, String, String)> = db
            .fetch_all(
                "SELECT subject_id, title, body FROM storefront_text_translations
                    INDEXED BY storefront_text_translations_slug
                 WHERE kind = 'page' AND language = ?1",
                (language,),
            )
            .await?;
        for (id, title, body) in worded {
            if let Some(page) = pages.iter_mut().find(|page| page.0 == id) {
                if !title.is_empty() {
                    page.2 = title;
                }
                // A translation that leaves the text empty reads the main one.
                if !body.trim().is_empty() {
                    page.3 = timada_pages::markdown_text(&body);
                }
            }
        }
    }
    pages.sort_by(|a, b| (a.2.to_lowercase(), &a.0).cmp(&(b.2.to_lowercase(), &b.0)));
    let rows = pages
        .into_iter()
        .map(|(_, slug, title, text)| (slug, title, text));
    let starts_a_word = |text: &str| {
        search_key(text).split(' ').any(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .starts_with(&key)
        })
    };
    let (mut by_title, mut by_text) = (Vec::new(), Vec::new());
    for (slug, title, text) in rows {
        if starts_a_word(&title) {
            by_title.push(PageLink { slug, title });
        } else if starts_a_word(&text) {
            by_text.push(PageLink { slug, title });
        }
    }
    by_title.extend(by_text);
    by_title.truncate(limit);
    Ok(by_title)
}

/// A published page by slug, if any.
///
/// A request read in another language ([`read_in`](crate::read_in)) gets
/// the page worded in it, where it has a translation. `slug` is the page's
/// own in every language: where a page is is the host's choice.
pub async fn page(cx: &Cx, slug: &str) -> Result<Option<PublicPage>> {
    let store = store(cx);
    let mut page = published_page(store.db(), slug, store.media_url())
        .await
        .map_err(Error::from_anyhow)?;
    if let (Some(language), Some(page)) = (crate::read_in(cx), &mut page) {
        crate::read_in::page_in(store.db(), language, store.media_url(), page)
            .await
            .map_err(Error::from_anyhow)?;
    }
    Ok(page)
}

/// A published page by slug, or 404.
pub async fn require_page(cx: &Cx, slug: &str) -> Result<PublicPage> {
    page(cx, slug).await?.ok_or_else(|| not_found().into())
}

/// The pages a search finds, in the language the request is read in; see
/// [`search_published_pages_in`].
pub async fn search_pages(cx: &Cx, q: &str, limit: usize) -> Result<Vec<PageLink>> {
    search_published_pages_in(store(cx).db(), crate::read_in(cx), q, limit)
        .await
        .map_err(Error::from_anyhow)
}

/// Copies a page that is published, and drops one that is not (any more).
#[evento::subscription_all]
pub(crate) async fn on_page_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Page>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(page) = page_projection()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    upsert_page(&db, &page).await
}

async fn upsert_page(db: &Db, page: &PageState) -> anyhow::Result<()> {
    db.write(page, |tx, page| {
        Box::pin(async move {
            if !page.published || page.deleted {
                execute(
                    tx,
                    "DELETE FROM storefront_pages WHERE id = ?1",
                    (page.id.as_str(),),
                )
                .await?;
                // A page nobody reads is not redirected to.
                return write_former_slugs(tx, PAGE, MAIN, &page.id, &[]).await;
            }
            execute(
                tx,
                "INSERT INTO storefront_pages (id, slug, title, body, text, meta_title,
                    meta_description, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (id) DO UPDATE SET
                    slug = excluded.slug, title = excluded.title, body = excluded.body,
                    text = excluded.text, meta_title = excluded.meta_title,
                    meta_description = excluded.meta_description,
                    updated_at = excluded.updated_at",
                (
                    page.id.as_str(),
                    page.slug.as_str(),
                    page.title.as_str(),
                    page.body.as_str(),
                    markdown_text(&page.body),
                    page.meta_title.as_str(),
                    page.meta_description.as_str(),
                    page.updated_at as i64,
                ),
            )
            .await?;
            // The slugs it left: where an old address is redirected from.
            write_former_slugs(tx, PAGE, MAIN, &page.id, &page.former_slugs).await
        })
    })
    .await
}

/// The first `max` characters of `text`, cut at a word and marked as cut.
pub(crate) fn excerpt(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max - 1).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end_matches([',', ';', ':', '.']))
}

#[cfg(test)]
mod tests {
    use super::excerpt;

    #[test]
    fn an_excerpt_ends_at_a_word() {
        assert_eq!(excerpt("short", 10), "short");
        assert_eq!(excerpt("one two, three four", 12), "one two…");
    }
}
