//! What a page or an article says in one more language of the shop.

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};
use timada_core::claim::claim_is_fresh;
use timada_core::{FormerSlug, leave_slug};

use crate::aggregator::translation::{
    Claimed, Dropped, Marked, Noted, SeoSet, SlugLanguages, Translation, TranslationPlaceholder,
    TranslationSlug, Written,
};
use crate::error::PageError;
use crate::value_object::{
    TextKind, article_slug, normalize_body, normalize_seo, normalize_slug, normalize_summary,
    normalize_title, slug_languages_id, text_translation_id, text_translation_slug_id,
};

use super::slug_index::CLAIM_ATTEMPTS;
use super::{Command, normalize_wording};

/// What a page or an article says in one language, as a merchant fills it
/// in. Only the title is needed; what is left empty is read in the main
/// language.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextTranslation {
    pub title: String,
    /// What an article's address goes by in this language. `None` or blank
    /// keeps the one the translation has, and takes the one its title
    /// gives the first time; one that is taken is refused. A page has
    /// none.
    pub slug: Option<String>,
    /// An article's, for the blog's list; a page has none.
    pub summary: String,
    /// Markdown.
    pub body: String,
    pub meta_title: String,
    pub meta_description: String,
}

/// The write model of one translation, and what a storefront copies of it.
#[evento::projection(id = id, name = "timada-pages/TranslationState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct TextTranslationState {
    pub id: String,
    /// `page` or `article` ([`TextKind`]).
    pub kind: String,
    pub subject_id: String,
    pub language: String,
    pub title: String,
    /// An article's slug in this language; empty for a page, and once
    /// dropped.
    pub slug: String,
    /// The slugs it went by in this language before, oldest first.
    pub former_slugs: Vec<FormerSlug>,
    pub summary: String,
    pub body: String,
    pub meta_title: String,
    pub meta_description: String,
    /// Gone: the text is read in the main language. The former slugs stay,
    /// for an old address to be answered from.
    pub dropped: bool,
    /// The version it was at after its last `Written`, or once dropped:
    /// what a placeholder's mark is made at.
    pub written_version: u16,
    /// What it holds says what to write, and is not the merchant's text
    /// yet: a seed's, until the title or the body is next written. Said
    /// by a stream of its own
    /// ([`TranslationPlaceholder`](crate::aggregator::translation::TranslationPlaceholder)),
    /// which [`Command::load_text_translation`] reads: a state loaded from
    /// the projection alone, as a storefront's is, says `false`.
    pub placeholder: bool,
    /// Unix seconds of the last event.
    pub updated_at: u64,
}

impl TextTranslationState {
    /// Whether the translation still goes by `slug`.
    pub fn holds_slug(&self, slug: &str) -> bool {
        !self.dropped && self.slug == slug
    }
}

pub fn text_translation_projection<E: Executor>() -> Projection<E, TextTranslationState> {
    text_translation_reading().strict()
}

/// [`text_translation_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn text_translation_reading<E: Executor>() -> Projection<E, TextTranslationState> {
    Projection::new::<Translation>()
        .handler(on_written())
        .handler(on_seo_set())
        .handler(on_dropped())
}

#[evento::handler]
async fn on_written(event: Event<Written>, state: &mut TextTranslationState) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.kind = event.data.kind.to_owned();
    state.subject_id = event.data.subject_id.to_owned();
    state.language = event.data.language.to_owned();
    state.title = event.data.title.to_owned();
    if state.slug.is_empty() {
        // The first slug, or the one after a drop: nothing is left for it,
        // and it is no former slug any more.
        state.former_slugs.retain(|was| was.slug != event.data.slug);
    } else {
        leave_slug(
            &mut state.former_slugs,
            &state.slug,
            &event.data.slug,
            event.timestamp,
        );
    }
    state.slug = event.data.slug.to_owned();
    state.summary = event.data.summary.to_owned();
    state.body = event.data.body.to_owned();
    state.dropped = false;
    state.written_version = event.version;
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_seo_set(event: Event<SeoSet>, state: &mut TextTranslationState) -> anyhow::Result<()> {
    state.meta_title = event.data.meta_title.to_owned();
    state.meta_description = event.data.meta_description.to_owned();
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_dropped(event: Event<Dropped>, state: &mut TextTranslationState) -> anyhow::Result<()> {
    let slug = std::mem::take(&mut state.slug);
    if !slug.is_empty() {
        leave_slug(&mut state.former_slugs, &slug, "", event.timestamp);
    }
    state.title.clear();
    state.summary.clear();
    state.body.clear();
    state.meta_title.clear();
    state.meta_description.clear();
    state.dropped = true;
    state.written_version = event.version;
    state.updated_at = event.timestamp;
    Ok(())
}

/// The last mark made on a translation as a placeholder.
#[evento::projection(id = id, name = "timada-pages/TranslationPlaceholderState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct TranslationPlaceholderState {
    pub id: String,
    /// The translation's [`written_version`](TextTranslationState::written_version)
    /// when it was marked.
    pub version: u16,
}

pub fn translation_placeholder_projection<E: Executor>()
-> Projection<E, TranslationPlaceholderState> {
    Projection::new::<TranslationPlaceholder>()
        .handler(on_placeholder_marked())
        .strict()
}

#[evento::handler]
async fn on_placeholder_marked(
    event: Event<Marked>,
    state: &mut TranslationPlaceholderState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.version = event.data.version;
    Ok(())
}

/// The index entry of an article's slug in one language.
#[evento::projection(id = id, name = "timada-pages/TranslationSlugState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct TextTranslationSlugState {
    pub id: String,
    pub subject_id: String,
    /// The version of the translation the last claim was made at.
    pub version: u16,
    /// Unix seconds of the last claim.
    pub claimed_at: u64,
}

pub fn text_translation_slug_projection<E: Executor>() -> Projection<E, TextTranslationSlugState> {
    Projection::new::<TranslationSlug>()
        .handler(on_slug_claimed())
        .strict()
}

#[evento::handler]
async fn on_slug_claimed(
    event: Event<Claimed>,
    index: &mut TextTranslationSlugState,
) -> anyhow::Result<()> {
    index.id = event.aggregate_id.to_owned();
    index.subject_id = event.data.subject_id.to_owned();
    index.version = event.data.version;
    index.claimed_at = event.timestamp;
    Ok(())
}

/// The languages an article slug has a translation entry in.
#[evento::projection(id = id, name = "timada-pages/SlugLanguagesState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct SlugLanguagesState {
    pub id: String,
    pub languages: Vec<String>,
}

pub fn slug_languages_projection<E: Executor>() -> Projection<E, SlugLanguagesState> {
    Projection::new::<SlugLanguages>()
        .handler(on_language_noted())
        .strict()
}

#[evento::handler]
async fn on_language_noted(
    event: Event<Noted>,
    state: &mut SlugLanguagesState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    if !state.languages.contains(&event.data.language) {
        state.languages.push(event.data.language.to_owned());
    }
    Ok(())
}

impl<E: Executor> Command<E> {
    /// What the text says in `language`; `None` when it has no translation
    /// there, or dropped it.
    pub async fn load_text_translation(
        &self,
        kind: TextKind,
        subject_id: &str,
        language: &str,
    ) -> anyhow::Result<Option<TextTranslationState>> {
        let Some(mut translation) = self
            .load_text_translation_any(kind, subject_id, language)
            .await?
            .filter(|translation| !translation.dropped)
        else {
            return Ok(None);
        };
        // The mark stands while the text is the one it was made at.
        translation.placeholder = self
            .load_translation_placeholder(&translation.id)
            .await?
            .is_some_and(|mark| mark.version == translation.written_version);
        Ok(Some(translation))
    }

    /// Whether `page`'s own text, in the shop's main language, is still a
    /// seed's placeholder: marked, and not written since.
    pub async fn page_is_placeholder(&self, page: &super::PageState) -> anyhow::Result<bool> {
        Ok(self
            .load_translation_placeholder(&page.id)
            .await?
            .is_some_and(|mark| mark.version == page.written_version))
    }

    async fn load_translation_placeholder(
        &self,
        translation_id: &str,
    ) -> anyhow::Result<Option<TranslationPlaceholderState>> {
        translation_placeholder_projection()
            .load(translation_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The translation, dropped or not, as its own stream has it: whether
    /// it is a placeholder is not read.
    pub async fn load_text_translation_any(
        &self,
        kind: TextKind,
        subject_id: &str,
        language: &str,
    ) -> anyhow::Result<Option<TextTranslationState>> {
        text_translation_projection()
            .load(text_translation_id(kind, subject_id, language))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// What the text says in each of `languages` it is translated into, in
    /// their order.
    pub async fn load_text_translations(
        &self,
        kind: TextKind,
        subject_id: &str,
        languages: &[String],
    ) -> anyhow::Result<Vec<TextTranslationState>> {
        let mut translations = Vec::new();
        for language in languages {
            if let Some(translation) = self
                .load_text_translation(kind, subject_id, language)
                .await?
            {
                translations.push(translation);
            }
        }
        Ok(translations)
    }

    /// Whether the article an entry names has let go of the slug in
    /// `language`: deleted, its translation dropped or moved to another
    /// slug past the claim, or never written once the claim is no longer
    /// fresh.
    async fn article_translation_slug_let_go(
        &self,
        language: &str,
        slug: &str,
        index: &TextTranslationSlugState,
    ) -> anyhow::Result<bool> {
        if self.load_article(&index.subject_id).await?.is_none() {
            return Ok(true);
        }
        let stale = !claim_is_fresh(index.claimed_at, timada_core::unix_now());
        let Some(translation) = self
            .load_text_translation_any(TextKind::Article, &index.subject_id, language)
            .await?
        else {
            return Ok(stale);
        };
        if translation.holds_slug(slug) {
            return Ok(false);
        }
        Ok(translation.aggregate_version()? > index.version || stale)
    }

    /// Whether another article goes by `slug` in the main language, or has
    /// claimed it and may yet. Its address in a language it has no
    /// translation in is that slug under the language's prefix, which a
    /// translation must not take.
    async fn main_slug_of_another_article(
        &self,
        slug: &str,
        article_id: &str,
    ) -> anyhow::Result<bool> {
        Ok(match self.load_article_slug_index(slug).await? {
            Some(index) if index.article_id != article_id => {
                !self.article_slug_let_go(slug, &index).await?
            }
            _ => false,
        })
    }

    /// Whether a translation of another article goes by `slug`, in any
    /// language, or has claimed it and may yet. Under that language's
    /// prefix the slug is the translation's address, so an article taking
    /// it as its main slug would have none there.
    pub(crate) async fn translation_slug_of_another_article(
        &self,
        slug: &str,
        article_id: &str,
    ) -> anyhow::Result<bool> {
        let Some(noted) = slug_languages_projection()
            .load(slug_languages_id(slug))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?
        else {
            return Ok(false);
        };
        for language in &noted.languages {
            let Some(index) = text_translation_slug_projection()
                .load(text_translation_slug_id(language, slug))
                .tenant(&self.tenant)
                .execute(&self.executor)
                .await?
            else {
                continue;
            };
            if index.subject_id != article_id
                && !self
                    .article_translation_slug_let_go(language, slug, &index)
                    .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Notes that `slug` is about to have an entry in `language`, for the
    /// claim of a main slug to find it. Noted once: a language already
    /// there, or noted by another writer meanwhile, is left as it is.
    async fn note_slug_language(
        &self,
        language: &str,
        slug: &str,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let id = slug_languages_id(slug);
        let noted = Noted {
            language: language.to_owned(),
        };
        for _ in 0..CLAIM_ATTEMPTS {
            let state = slug_languages_projection()
                .load(&id)
                .tenant(&self.tenant)
                .execute(&self.executor)
                .await?;
            let mut write = match &state {
                Some(state) if state.languages.iter().any(|known| known == language) => {
                    return Ok(());
                }
                Some(state) => state.write()?,
                None => {
                    let mut write = evento::append(&id);
                    write.original_version(0);
                    write
                }
            };
            let written = write
                .routing_key_opt(routing_key.clone())
                .event(&noted)
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }

    /// Points a normalized slug of `language` at the article, at the
    /// version of its translation the next write is made at. The entry is
    /// created, or taken over when it is already the article's or held by
    /// one that let go of it. Fails when another article holds it, in this
    /// language or as its main slug (its address in every language it is
    /// not translated into), or wins the race for it. The main slug is
    /// looked at before the claim and after it: the claim of a main slug
    /// does the same with the translations, so of two racing for one slug
    /// at least one sees the other. A claim refused that late stays, as
    /// one whose write failed does.
    async fn claim_article_translation_slug(
        &self,
        language: &str,
        slug: &str,
        article_id: &str,
        version: u16,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        if self.main_slug_of_another_article(slug, article_id).await? {
            return Err(PageError::ArticleSlugTaken);
        }
        self.note_slug_language(language, slug, routing_key.clone())
            .await?;
        self.take_article_translation_slug(language, slug, article_id, version, routing_key)
            .await?;
        if self.main_slug_of_another_article(slug, article_id).await? {
            return Err(PageError::ArticleSlugTaken);
        }
        Ok(())
    }

    /// Writes the entry of a slug in `language` for the article.
    async fn take_article_translation_slug(
        &self,
        language: &str,
        slug: &str,
        article_id: &str,
        version: u16,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let claimed = Claimed {
            subject_id: article_id.to_owned(),
            version,
        };
        let created = evento::append(text_translation_slug_id(language, slug))
            .original_version(0)
            .routing_key_opt(routing_key.clone())
            .event(&claimed)
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await;
        match created {
            Ok(_) => return Ok(()),
            Err(WriteError::InvalidOriginalVersion) => {}
            Err(err) => return Err(err.into()),
        }
        for _ in 0..CLAIM_ATTEMPTS {
            let Some(existing) = text_translation_slug_projection()
                .load(text_translation_slug_id(language, slug))
                .tenant(&self.tenant)
                .execute(&self.executor)
                .await?
            else {
                return Err(PageError::ArticleSlugTaken);
            };
            let free = existing.subject_id == article_id
                || self
                    .article_translation_slug_let_go(language, slug, &existing)
                    .await?;
            if !free {
                return Err(PageError::ArticleSlugTaken);
            }
            let taken = existing
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&claimed)
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match taken {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(PageError::ArticleSlugTaken)
    }
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Words a page or an article in `language`, whole: what `text` leaves
    /// empty is read in the main language, and only what changed is
    /// written. The text must not be deleted. A language is one of the
    /// list, whether the shop's storefront is read in it yet or not. A
    /// language worded for a country (`en-gb`) says only what differs: its
    /// title may stay empty too, read from its language's, and an article
    /// has no slug of its own there. An
    /// article's slug claimed for a write that then fails is not given
    /// back: the next claim takes it over once the translation is written
    /// past it, or the claim is no longer fresh.
    pub async fn translate_text(
        &self,
        actor: &str,
        kind: TextKind,
        subject_id: &str,
        language: &str,
        text: TextTranslation,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let language = normalize_wording(language)?;
        // A country's wording (`en-gb`) says only what differs from its
        // language's: its title may be left to it, and an article's
        // address is the language's own.
        let for_country = timada_core::languages::is_country_language(&language);
        let untitled = for_country && text.title.trim().is_empty();
        let title = if untitled {
            String::new()
        } else {
            normalize_title(&text.title)?
        };
        let body = normalize_body(&text.body)?;
        let (meta_title, meta_description) =
            normalize_seo(&text.meta_title, &text.meta_description)?;
        let summary = match kind {
            TextKind::Page => {
                self.load_page(subject_id)
                    .await?
                    .ok_or(PageError::NotFound)?;
                String::new()
            }
            TextKind::Article => {
                self.load_article(subject_id)
                    .await?
                    .ok_or(PageError::ArticleNotFound)?;
                normalize_summary(&text.summary)?
            }
        };
        let state = self
            .load_text_translation_any(kind, subject_id, &language)
            .await?;
        let version = match &state {
            Some(state) => state.aggregate_version()?,
            None => 0,
        };
        let live = state.as_ref().filter(|state| !state.dropped);
        let slug = match kind {
            TextKind::Page => String::new(),
            TextKind::Article if for_country => String::new(),
            TextKind::Article => {
                let given = text
                    .slug
                    .as_deref()
                    .map(str::trim)
                    .filter(|slug| !slug.is_empty())
                    .map(normalize_slug)
                    .transpose()?;
                let current = live.map(|state| state.slug.clone());
                match (given, current) {
                    (Some(given), Some(current)) if given == current => current,
                    (None, Some(current)) => current,
                    (given, _) => {
                        let slug = given.unwrap_or_else(|| article_slug(&title));
                        self.claim_article_translation_slug(
                            &language,
                            &slug,
                            subject_id,
                            version,
                            routing_key.clone(),
                        )
                        .await?;
                        slug
                    }
                }
            }
        };

        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(text_translation_id(kind, subject_id, &language));
                write.original_version(0);
                write
            }
        };
        let mut changed = false;
        // A country's wording that says nothing yet writes nothing.
        if live.is_none()
            && untitled
            && summary.is_empty()
            && body.is_empty()
            && meta_title.is_empty()
            && meta_description.is_empty()
        {
            return Ok(());
        }
        if live.is_none_or(|was| {
            was.title != title || was.slug != slug || was.summary != summary || was.body != body
        }) {
            write.event(&Written {
                kind: kind.as_str().to_owned(),
                subject_id: subject_id.to_owned(),
                language: language.clone(),
                title,
                slug,
                summary,
                body,
                written_by: actor.to_owned(),
            });
            changed = true;
        }
        // A dropped translation was emptied: only what is said is written.
        if live.map_or(
            !meta_title.is_empty() || !meta_description.is_empty(),
            |was| was.meta_title != meta_title || was.meta_description != meta_description,
        ) {
            write.event(&SeoSet {
                meta_title,
                meta_description,
                set_by: actor.to_owned(),
            });
            changed = true;
        }
        if !changed {
            return Ok(());
        }
        write
            .routing_key_opt(routing_key)
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Marks what the text says in `language` as a placeholder: words that
    /// say what to write there, as a seed file's, and not the merchant's
    /// text yet. The next write of its title or its body ends that. One
    /// that has no translation there, or is marked already, is a no-op.
    pub async fn mark_text_placeholder(
        &self,
        actor: &str,
        kind: TextKind,
        subject_id: &str,
        language: &str,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let language = normalize_wording(language)?;
        let Some(state) = self
            .load_text_translation(kind, subject_id, &language)
            .await?
            .filter(|state| !state.placeholder)
        else {
            return Ok(());
        };
        // On the mark's own stream, at the text as it stands: the next
        // `Written` leaves the mark behind.
        let mut write = match self.load_translation_placeholder(&state.id).await? {
            Some(mark) => mark.write()?,
            None => {
                let mut write = evento::append(&state.id);
                write.original_version(0);
                write
            }
        };
        write
            .routing_key_opt(routing_key)
            .event(&Marked {
                version: state.written_version,
                marked_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Marks the text of the page `page_id`, in the shop's main language,
    /// as a placeholder: a seed's words that say what to write, not the
    /// merchant's text yet (#1119). The mark is of the same kind as a
    /// translation's ([`Self::mark_text_placeholder`]), on a stream of its
    /// own, and the next write of the page's title or body ends it. A page
    /// that does not exist, or is marked already, is a no-op.
    pub async fn mark_page_placeholder(
        &self,
        actor: &str,
        page_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let Some(page) = self.load_page(page_id).await? else {
            return Ok(());
        };
        // On the mark's own stream, under the page's id, as a
        // translation's is under the translation's.
        let mut write = match self.load_translation_placeholder(&page.id).await? {
            Some(mark) if mark.version == page.written_version => return Ok(()),
            Some(mark) => mark.write()?,
            None => {
                let mut write = evento::append(&page.id);
                write.original_version(0);
                write
            }
        };
        write
            .routing_key_opt(routing_key)
            .event(&Marked {
                version: page.written_version,
                marked_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Drops what the text says in `language`: it is read in the main
    /// language there again, and an article's slug in it is free. One that
    /// has none is a no-op; the text itself may be deleted by then.
    pub async fn drop_text_translation(
        &self,
        actor: &str,
        kind: TextKind,
        subject_id: &str,
        language: &str,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let language = normalize_wording(language)?;
        let Some(state) = self
            .load_text_translation(kind, subject_id, &language)
            .await?
        else {
            return Ok(());
        };
        state
            .write()?
            .routing_key_opt(routing_key)
            .event(&Dropped {
                dropped_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }
}
