//! The shop's pages a language does not say yet: the ones its storefront
//! shows (published) that have no translation there, or one that still
//! holds a seed's placeholder, words that say what to write. A visitor in
//! that language reads the main language's text for the first, and the
//! placeholder for the second: neither is the legal notice or the terms of
//! sale a country asks for.
//!
//! A page's own text may be a seed's too, in the main language
//! ([`main_to_write`]).
//!
//! The pages come from the shared read model (few, a moment behind), each
//! translation from its own stream.

use futures_util::future::try_join_all;
use timada_core::db::Db;
use timada_pages::{Command, TextKind, pages_of_tenant};

use crate::cluster::Executor;

/// Why a page is still to write in a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToWrite {
    /// No translation: the main language's text is read.
    Missing,
    /// A seed's words that say what to write.
    Placeholder,
}

impl ToWrite {
    pub fn as_str(self) -> &'static str {
        match self {
            ToWrite::Missing => "missing",
            ToWrite::Placeholder => "placeholder",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ToWrite::Missing => "No translation",
            ToWrite::Placeholder => "Placeholder",
        }
    }
}

/// One page still to write in a language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageToWrite {
    pub id: String,
    pub title: String,
    pub why: ToWrite,
}

/// What one language still has to say of the shop's pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguagePages {
    pub language: String,
    /// The pages still to write, by title.
    pub to_write: Vec<PageToWrite>,
    /// How many pages the storefront shows.
    pub shown: usize,
}

/// For each of `languages`, in their order, the published pages still to
/// write in it.
pub async fn to_write(
    store: &Executor,
    db: &Db,
    tenant_id: &str,
    languages: &[String],
) -> anyhow::Result<Vec<LanguagePages>> {
    if languages.is_empty() {
        return Ok(Vec::new());
    }
    let shown: Vec<(String, String)> = pages_of_tenant(db, tenant_id)
        .await?
        .into_iter()
        .filter(|page| page.published)
        .map(|page| (page.id, page.title))
        .collect();
    let pages = Command::new(store.clone(), tenant_id);
    let pages = &pages;
    let shown = &shown;
    try_join_all(languages.iter().map(|language| async move {
        let held = try_join_all(
            shown
                .iter()
                .map(|(id, _)| pages.load_text_translation(TextKind::Page, id, language)),
        )
        .await?;
        let to_write = shown
            .iter()
            .zip(held)
            .filter_map(|((id, title), held)| {
                let why = match held {
                    None => ToWrite::Missing,
                    Some(held) if held.placeholder => ToWrite::Placeholder,
                    Some(_) => return None,
                };
                Some(PageToWrite {
                    id: id.clone(),
                    title: title.clone(),
                    why,
                })
            })
            .collect();
        anyhow::Ok(LanguagePages {
            language: language.clone(),
            to_write,
            shown: shown.len(),
        })
    }))
    .await
}

/// The published pages whose own text, in the main language `main`, is
/// still a seed's placeholder (#1119): what the storefront shows every
/// visitor who has no translation to read. `None` when there is none, so a
/// shop that wrote its pages is told nothing of its main language.
pub async fn main_to_write(
    store: &Executor,
    db: &Db,
    tenant_id: &str,
    main: &str,
) -> anyhow::Result<Option<LanguagePages>> {
    let pages = Command::new(store.clone(), tenant_id);
    let mut shown = 0;
    let mut to_write = Vec::new();
    for row in pages_of_tenant(db, tenant_id).await? {
        if !row.published {
            continue;
        }
        shown += 1;
        // The mark is read against the page's own stream: the read model
        // does not hold it.
        let Some(page) = pages.load_page(&row.id).await? else {
            continue;
        };
        if pages.page_is_placeholder(&page).await? {
            to_write.push(PageToWrite {
                id: row.id,
                title: row.title,
                why: ToWrite::Placeholder,
            });
        }
    }
    Ok((!to_write.is_empty()).then(|| LanguagePages {
        language: main.to_owned(),
        to_write,
        shown,
    }))
}

/// The names of the languages among `languages` that have a page still to
/// write, for a sentence: « German, Dutch ».
pub fn named(languages: &[LanguagePages]) -> String {
    languages
        .iter()
        .filter(|language| !language.to_write.is_empty())
        .map(|language| {
            timada_core::languages::language_name(&language.language).unwrap_or(&language.language)
        })
        .collect::<Vec<_>>()
        .join(", ")
}
