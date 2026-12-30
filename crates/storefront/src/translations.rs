//! What the shop's products and categories say in its other languages, as
//! the merchant worded them in the back office (`timada-catalog`): one row
//! per thing and language in `storefront_translations`, which the catalog
//! subscription keeps. Its pages and its articles (`timada-pages`) have
//! theirs in `storefront_text_translations`, kept the same way. A thing with no row in a language is read in the
//! shop's main one, and so is each part a row leaves empty.
//!
//! The rows follow the translations alone, whatever the thing they word is
//! (a draft's wording is copied too): a reader joins them to the things it
//! lists, so a row of an unlisted thing is never shown.

use std::collections::HashMap;

use evento::{Executor, metadata::RawEvent, subscription::Context};
pub use timada_catalog::TranslationKind;
use timada_catalog::aggregator::translation::Translation as Stream;
use timada_catalog::translation_reading;
use timada_core::db::{Db, FromRow};
pub use timada_pages::TextKind;
use timada_pages::aggregator::translation::Translation as TextStream;
use timada_pages::text_translation_reading;

use crate::query::{CategoryQuestion, search_key};
use crate::redirects::write_former_slugs;

/// What a product or a category says in one language. Each part is as the
/// merchant wrote it, empty where the main language's stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    pub name: String,
    /// The slug its address goes by in this language.
    pub slug: String,
    pub description: String,
    /// The buying guide below a category's products.
    pub body: String,
    pub meta_title: String,
    pub meta_description: String,
    /// The questions a category's page answers.
    pub questions: Vec<CategoryQuestion>,
    /// What a product's pictures show, by picture id, for the ones said in
    /// this language.
    pub alts: HashMap<String, String>,
}

#[derive(FromRow)]
struct Row {
    name: String,
    slug: String,
    description: String,
    body: String,
    meta_title: String,
    meta_description: String,
    questions_json: String,
    alts_json: String,
}

impl From<Row> for Translation {
    fn from(row: Row) -> Self {
        Translation {
            name: row.name,
            slug: row.slug,
            description: row.description,
            body: row.body,
            meta_title: row.meta_title,
            meta_description: row.meta_description,
            questions: serde_json::from_str(&row.questions_json).unwrap_or_default(),
            alts: serde_json::from_str(&row.alts_json).unwrap_or_default(),
        }
    }
}

/// The key of `storefront_translations`, named wherever a statement reads
/// a thing's rows by it: left to itself the planner takes the slug's
/// index, led by `kind` as the key is, and reads every row of the kind and
/// the language for each thing looked up.
pub(crate) const TRANSLATIONS_KEY: &str = "sqlite_autoindex_storefront_translations_1";
/// The same for `storefront_text_translations`.
pub(crate) const TEXT_TRANSLATIONS_KEY: &str = "sqlite_autoindex_storefront_text_translations_1";

const COLUMNS: &str =
    "name, slug, description, body, meta_title, meta_description, questions_json, alts_json";

/// What the thing says in `language`; `None` where it has no translation.
pub async fn translation_of(
    db: &Db,
    kind: TranslationKind,
    subject_id: &str,
    language: &str,
) -> anyhow::Result<Option<Translation>> {
    let row: Option<Row> = db
        .fetch_optional(
            &format!(
                "SELECT {COLUMNS} FROM storefront_translations INDEXED BY {TRANSLATIONS_KEY}
                 WHERE kind = ?1 AND subject_id = ?2 AND language = ?3"
            ),
            (kind.as_str(), subject_id, language),
        )
        .await?;
    Ok(row.map(Translation::from))
}

/// The id of the thing whose address in `language` goes by `slug`, as a
/// translation says; `None` when no translation holds it (a thing with none
/// goes by its main slug there).
pub async fn translated_slug(
    db: &Db,
    kind: TranslationKind,
    language: &str,
    slug: &str,
) -> anyhow::Result<Option<String>> {
    let row: Option<(String,)> = db
        .fetch_optional(
            "SELECT subject_id FROM storefront_translations
             WHERE kind = ?1 AND language = ?2 AND slug = ?3
             ORDER BY subject_id LIMIT 1",
            (kind.as_str(), language, slug),
        )
        .await?;
    Ok(row.map(|(id,)| id))
}

/// Whether the copy holds anything worded in `language` (`en`, `en-gb`): a
/// product, a category, a page or an article. A language the merchant took
/// off keeps its translations, so this tells one the shop was read in from
/// one it never had.
pub(crate) async fn was_worded(db: &Db, language: &str) -> anyhow::Result<bool> {
    for kind in ["product", "category"] {
        let found: Option<(String,)> = db
            .fetch_optional(
                "SELECT subject_id FROM storefront_translations
                    INDEXED BY storefront_translations_slug
                 WHERE kind = ?1 AND language = ?2 LIMIT 1",
                (kind, language),
            )
            .await?;
        if found.is_some() {
            return Ok(true);
        }
    }
    for kind in ["page", "article"] {
        let found: Option<(String,)> = db
            .fetch_optional(
                "SELECT subject_id FROM storefront_text_translations
                    INDEXED BY storefront_text_translations_slug
                 WHERE kind = ?1 AND language = ?2 LIMIT 1",
                (kind, language),
            )
            .await?;
        if found.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a row of `storefront_translations` is written from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Worded {
    name: String,
    slug: String,
    description: String,
    body: String,
    meta_title: String,
    meta_description: String,
    questions: Vec<CategoryQuestion>,
    alts: HashMap<String, String>,
}

impl Worded {
    fn of(state: &timada_catalog::TranslationState) -> Self {
        Worded {
            name: state.name.clone(),
            slug: state.slug.clone(),
            description: state.description.clone(),
            body: state.body.clone(),
            meta_title: state.meta_title.clone(),
            meta_description: state.meta_description.clone(),
            questions: state
                .questions
                .iter()
                .map(|asked| CategoryQuestion {
                    question: asked.question.clone(),
                    answer: asked.answer.clone(),
                })
                .collect(),
            alts: state
                .alts
                .iter()
                .map(|said| (said.image_id.clone(), said.alt.clone()))
                .collect(),
        }
    }

    /// What a country reads: each part as the country words it, else as its
    /// language does. The address is the language's: a country has none of
    /// its own.
    fn over(self, shared: Worded) -> Worded {
        let mut alts = shared.alts;
        alts.extend(self.alts);
        Worded {
            name: or(self.name, shared.name),
            slug: shared.slug,
            description: or(self.description, shared.description),
            body: or(self.body, shared.body),
            meta_title: or(self.meta_title, shared.meta_title),
            meta_description: or(self.meta_description, shared.meta_description),
            questions: if self.questions.is_empty() {
                shared.questions
            } else {
                self.questions
            },
            alts,
        }
    }
}

/// `theirs` unless it says nothing.
fn or(theirs: String, shared: String) -> String {
    if theirs.is_empty() { shared } else { theirs }
}

/// What a country's wording reads when both it and its language may say
/// something: its own over the language's, either alone, or nothing.
fn country_reads<T>(own: Option<T>, shared: Option<T>, over: impl Fn(T, T) -> T) -> Option<T> {
    match (own, shared) {
        (Some(own), Some(shared)) => Some(over(own, shared)),
        (own, shared) => own.or(shared),
    }
}

/// The languages worded for a country (`en-gb`) that read what `language`
/// says of a thing where they say nothing: the ones the shop is read in,
/// and any that has a row of the thing in `table` already, which was
/// written from what `language` said then.
async fn followers(
    db: &Db,
    table: &str,
    key: &str,
    kind: &str,
    subject_id: &str,
    language: &str,
) -> anyhow::Result<Vec<String>> {
    if timada_core::languages::is_country_language(language) {
        return Ok(Vec::new());
    }
    let follows = |code: &String| timada_core::languages::fallback_of(code) == Some(language);
    let mut codes: Vec<String> = crate::languages::published_languages(db)
        .await?
        .map(|languages| languages.countries)
        .unwrap_or_default();
    let held: Vec<(String,)> = db
        .fetch_all(
            &format!(
                "SELECT language FROM {table} INDEXED BY {key}
                 WHERE kind = ?1 AND subject_id = ?2"
            ),
            (kind, subject_id),
        )
        .await?;
    codes.extend(held.into_iter().map(|(code,)| code));
    codes.retain(follows);
    codes.sort_unstable();
    codes.dedup();
    Ok(codes)
}

/// Copies a translation as it stands, with the slugs it left, and drops
/// the row of one that was dropped. A country's wording (`en-gb`) is
/// copied over what its language says (`en`), part by part, so every
/// reader finds what the country reads in one row; and what a language
/// says is copied again into the rows of its countries.
#[evento::subscription_all]
pub(crate) async fn on_translation_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Stream>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = translation_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let Some(kind) = TranslationKind::parse(&state.kind) else {
        return Ok(());
    };
    copy_translation(
        context.executor,
        &db,
        kind,
        &state.subject_id,
        &state.language,
    )
    .await?;
    for code in followers(
        &db,
        "storefront_translations",
        TRANSLATIONS_KEY,
        &state.kind,
        &state.subject_id,
        &state.language,
    )
    .await?
    {
        copy_translation(context.executor, &db, kind, &state.subject_id, &code).await?;
    }
    Ok(())
}

/// Makes the row of what a product or a category says in `code` what its
/// streams say now.
async fn copy_translation<E: Executor>(
    executor: &E,
    db: &Db,
    kind: TranslationKind,
    subject_id: &str,
    code: &str,
) -> anyhow::Result<()> {
    let own = translation_reading()
        .load(timada_catalog::translation_id(kind, subject_id, code))
        .execute(executor)
        .await?;
    let shared = match timada_core::languages::fallback_of(code) {
        Some(language) => {
            translation_reading()
                .load(timada_catalog::translation_id(kind, subject_id, language))
                .execute(executor)
                .await?
        }
        None => None,
    };
    let for_country = timada_core::languages::is_country_language(code);
    // The slugs it left in this language, a dropped one's last among
    // them: where an old address there is redirected from. A country's
    // addresses are its language's.
    let former = if for_country { &shared } else { &own }
        .as_ref()
        .map(|state| state.former_slugs.clone())
        .unwrap_or_default();
    let key = (
        kind.as_str(),
        subject_id.to_owned(),
        code.to_owned(),
        former,
    );
    db.write(&key, |tx, (kind, subject_id, code, former)| {
        Box::pin(async move { write_former_slugs(tx, kind, code, subject_id, former).await })
    })
    .await?;
    let live = |state: Option<timada_catalog::TranslationState>| {
        state
            .filter(|state| !state.dropped)
            .map(|state| Worded::of(&state))
    };
    let worded = if for_country {
        country_reads(live(own), live(shared), Worded::over)
    } else {
        live(own)
    };
    let Some(worded) = worded else {
        db.execute(
            &format!(
                "DELETE FROM storefront_translations INDEXED BY {TRANSLATIONS_KEY}
                 WHERE kind = ?1 AND subject_id = ?2 AND language = ?3"
            ),
            (kind.as_str(), subject_id, code),
        )
        .await?;
        return Ok(());
    };
    let alts: HashMap<&str, &str> = worded
        .alts
        .iter()
        .map(|(id, alt)| (id.as_str(), alt.as_str()))
        .collect();
    db.execute(
        "INSERT INTO storefront_translations
            (kind, subject_id, language, name, slug, description, body, meta_title,
             meta_description, questions_json, slug_search, name_search, alts_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT (kind, subject_id, language) DO UPDATE SET
            name = excluded.name, slug = excluded.slug, description = excluded.description,
            body = excluded.body, meta_title = excluded.meta_title,
            meta_description = excluded.meta_description,
            questions_json = excluded.questions_json, alts_json = excluded.alts_json,
            slug_search = excluded.slug_search, name_search = excluded.name_search",
        (
            kind.as_str(),
            subject_id,
            code,
            worded.name.as_str(),
            worded.slug.as_str(),
            worded.description.as_str(),
            worded.body.as_str(),
            worded.meta_title.as_str(),
            worded.meta_description.as_str(),
            serde_json::to_string(&worded.questions)?,
            // What a search in this language finds it by.
            search_key(&worded.slug),
            search_key(&worded.name),
            serde_json::to_string(&alts)?,
        ),
    )
    .await?;
    Ok(())
}

/// Gives each language worded for a country the rows of its language it
/// has none of yet, with the slugs these left: what its addresses show
/// from the moment the shop is read in it. A row it has already is what
/// the country reads, and stays.
pub(crate) async fn follow_languages(db: &Db, countries: &[String]) -> anyhow::Result<()> {
    for code in countries {
        let Some(language) = timada_core::languages::fallback_of(code) else {
            continue;
        };
        for kind in ["product", "category"] {
            db.execute(
                "INSERT OR IGNORE INTO storefront_translations
                    (kind, subject_id, language, name, slug, description, body, meta_title,
                     meta_description, questions_json, slug_search, name_search, alts_json)
                 SELECT t.kind, t.subject_id, ?1, t.name, t.slug, t.description, t.body,
                        t.meta_title, t.meta_description, t.questions_json, t.slug_search,
                        t.name_search, t.alts_json
                 FROM storefront_translations t INDEXED BY storefront_translations_slug
                 WHERE t.kind = ?2 AND t.language = ?3",
                (code.as_str(), kind, language),
            )
            .await?;
        }
        for kind in ["page", "article"] {
            db.execute(
                "INSERT OR IGNORE INTO storefront_text_translations
                    (kind, subject_id, language, title, slug, summary, body, meta_title,
                     meta_description)
                 SELECT t.kind, t.subject_id, ?1, t.title, t.slug, t.summary, t.body,
                        t.meta_title, t.meta_description
                 FROM storefront_text_translations t
                    INDEXED BY storefront_text_translations_slug
                 WHERE t.kind = ?2 AND t.language = ?3",
                (code.as_str(), kind, language),
            )
            .await?;
        }
        for kind in ["product", "category", "article"] {
            db.execute(
                "INSERT OR IGNORE INTO storefront_former_slugs (kind, language, slug, id, left_at)
                 SELECT f.kind, ?1, f.slug, f.id, f.left_at FROM storefront_former_slugs f
                 WHERE f.kind = ?2 AND f.language = ?3",
                (code.as_str(), kind, language),
            )
            .await?;
        }
    }
    Ok(())
}

/// What a page or an article says in one language. Each part is as the
/// merchant wrote it, empty where the main language's stands.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct TextTranslation {
    pub title: String,
    /// The slug an article's address goes by in this language; empty for a
    /// page, whose address is the host's.
    pub slug: String,
    /// An article's summary.
    pub summary: String,
    /// Markdown, as written.
    pub body: String,
    pub meta_title: String,
    pub meta_description: String,
}

/// What the page or the article says in `language`; `None` where it has no
/// translation.
pub async fn text_translation_of(
    db: &Db,
    kind: TextKind,
    subject_id: &str,
    language: &str,
) -> anyhow::Result<Option<TextTranslation>> {
    db.fetch_optional(
        &format!(
            "SELECT title, slug, summary, body, meta_title, meta_description
             FROM storefront_text_translations INDEXED BY {TEXT_TRANSLATIONS_KEY}
             WHERE kind = ?1 AND subject_id = ?2 AND language = ?3"
        ),
        (kind.as_str(), subject_id, language),
    )
    .await
}

/// The id of the article whose address in `language` goes by `slug`, as a
/// translation says; `None` when no translation holds it (an article with
/// none goes by its main slug there).
pub async fn translated_article_slug(
    db: &Db,
    language: &str,
    slug: &str,
) -> anyhow::Result<Option<String>> {
    let row: Option<(String,)> = db
        .fetch_optional(
            "SELECT subject_id FROM storefront_text_translations
             WHERE kind = 'article' AND language = ?1 AND slug = ?2
             ORDER BY subject_id LIMIT 1",
            (language, slug),
        )
        .await?;
    Ok(row.map(|(id,)| id))
}

/// What a row of `storefront_text_translations` is written from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct WordedText {
    title: String,
    slug: String,
    summary: String,
    body: String,
    meta_title: String,
    meta_description: String,
}

impl WordedText {
    fn of(state: &timada_pages::TextTranslationState) -> Self {
        WordedText {
            title: state.title.clone(),
            slug: state.slug.clone(),
            summary: state.summary.clone(),
            body: state.body.clone(),
            meta_title: state.meta_title.clone(),
            meta_description: state.meta_description.clone(),
        }
    }

    /// What a country reads: each part as the country words it, else as its
    /// language does, at the language's address.
    fn over(self, shared: WordedText) -> WordedText {
        WordedText {
            title: or(self.title, shared.title),
            slug: shared.slug,
            summary: or(self.summary, shared.summary),
            body: if self.body.trim().is_empty() {
                shared.body
            } else {
                self.body
            },
            meta_title: or(self.meta_title, shared.meta_title),
            meta_description: or(self.meta_description, shared.meta_description),
        }
    }
}

/// Copies a page's or an article's translation as it stands, and drops the
/// row of one that was dropped; a country's wording over its language's,
/// as [`on_translation_event`] does.
#[evento::subscription_all]
pub(crate) async fn on_text_translation_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<TextStream>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = text_translation_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let Some(kind) = TextKind::parse(&state.kind) else {
        return Ok(());
    };
    copy_text_translation(
        context.executor,
        &db,
        kind,
        &state.subject_id,
        &state.language,
    )
    .await?;
    for code in followers(
        &db,
        "storefront_text_translations",
        TEXT_TRANSLATIONS_KEY,
        &state.kind,
        &state.subject_id,
        &state.language,
    )
    .await?
    {
        copy_text_translation(context.executor, &db, kind, &state.subject_id, &code).await?;
    }
    Ok(())
}

/// Makes the row of what a page or an article says in `code` what its
/// streams say now.
async fn copy_text_translation<E: Executor>(
    executor: &E,
    db: &Db,
    kind: TextKind,
    subject_id: &str,
    code: &str,
) -> anyhow::Result<()> {
    let own = text_translation_reading()
        .load(timada_pages::text_translation_id(kind, subject_id, code))
        .execute(executor)
        .await?;
    let shared = match timada_core::languages::fallback_of(code) {
        Some(language) => {
            text_translation_reading()
                .load(timada_pages::text_translation_id(
                    kind, subject_id, language,
                ))
                .execute(executor)
                .await?
        }
        None => None,
    };
    let for_country = timada_core::languages::is_country_language(code);
    // A page has no slug of its own in a language; an article does, and
    // leaves it as a product does.
    if kind == TextKind::Article {
        let former = if for_country { &shared } else { &own }
            .as_ref()
            .map(|state| state.former_slugs.clone())
            .unwrap_or_default();
        let key = (
            kind.as_str(),
            subject_id.to_owned(),
            code.to_owned(),
            former,
        );
        db.write(&key, |tx, (kind, subject_id, code, former)| {
            Box::pin(async move { write_former_slugs(tx, kind, code, subject_id, former).await })
        })
        .await?;
    }
    let live = |state: Option<timada_pages::TextTranslationState>| {
        state
            .filter(|state| !state.dropped)
            .map(|state| WordedText::of(&state))
    };
    let worded = if for_country {
        country_reads(live(own), live(shared), WordedText::over)
    } else {
        live(own)
    };
    let Some(worded) = worded else {
        db.execute(
            &format!(
                "DELETE FROM storefront_text_translations INDEXED BY {TEXT_TRANSLATIONS_KEY}
                 WHERE kind = ?1 AND subject_id = ?2 AND language = ?3"
            ),
            (kind.as_str(), subject_id, code),
        )
        .await?;
        return Ok(());
    };
    db.execute(
        "INSERT INTO storefront_text_translations
            (kind, subject_id, language, title, slug, summary, body, meta_title,
             meta_description)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (kind, subject_id, language) DO UPDATE SET
            title = excluded.title, slug = excluded.slug, summary = excluded.summary,
            body = excluded.body, meta_title = excluded.meta_title,
            meta_description = excluded.meta_description",
        (
            kind.as_str(),
            subject_id,
            code,
            worded.title.as_str(),
            worded.slug.as_str(),
            worded.summary.as_str(),
            worded.body.as_str(),
            worded.meta_title.as_str(),
            worded.meta_description.as_str(),
        ),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A thing's translation is read by its key, one row, not by a pass
    /// over every row of its kind and language: the plans of the lookups
    /// the readers make for each product of a listing.
    #[tokio::test]
    async fn a_things_translation_is_read_by_its_key() {
        let db = Db::from(
            timada_core::db::Turso::in_memory_concurrent()
                .await
                .unwrap(),
        );
        crate::migrate(&db).await.unwrap();
        let slug_of = crate::sitemap::slug_in("storefront_translations", "product", "p", 1);
        for (sql, binds, key, columns) in [
            (
                format!(
                    "SELECT {COLUMNS} FROM storefront_translations INDEXED BY {TRANSLATIONS_KEY}
                     WHERE kind = ?1 AND subject_id = ?2 AND language = ?3"
                ),
                3,
                TRANSLATIONS_KEY,
                "kind=? AND subject_id=? AND language=?",
            ),
            (
                format!(
                    "SELECT title FROM storefront_text_translations
                        INDEXED BY {TEXT_TRANSLATIONS_KEY}
                     WHERE kind = ?1 AND subject_id = ?2 AND language = ?3"
                ),
                3,
                TEXT_TRANSLATIONS_KEY,
                "kind=? AND subject_id=? AND language=?",
            ),
            (
                format!(
                    "DELETE FROM storefront_translations INDEXED BY {TRANSLATIONS_KEY}
                     WHERE kind = ?1 AND subject_id = ?2 AND language = ?3"
                ),
                3,
                TRANSLATIONS_KEY,
                "kind=? AND subject_id=? AND language=?",
            ),
            (
                format!(
                    "SELECT language, slug FROM storefront_translations
                        INDEXED BY {TRANSLATIONS_KEY}
                     WHERE kind = ?1 AND subject_id = ?2"
                ),
                2,
                TRANSLATIONS_KEY,
                "kind=? AND subject_id=?",
            ),
            (
                format!("SELECT {slug_of} FROM storefront_products p WHERE p.id = ?2"),
                2,
                TRANSLATIONS_KEY,
                "kind=? AND subject_id=? AND language=?",
            ),
        ] {
            let plan: Vec<(i64, i64, i64, String)> = db
                .fetch_all(
                    &format!("EXPLAIN QUERY PLAN {sql}"),
                    timada_core::db::params_from_iter(
                        ["product", "a", "en"].into_iter().take(binds),
                    ),
                )
                .await
                .unwrap();
            assert!(
                plan.iter().any(|(_, _, _, step)| step.starts_with("SEARCH")
                    && step.contains(&format!("{key} ({columns})"))),
                "{sql}: {plan:?}"
            );
        }
    }
}
