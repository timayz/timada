//! What a product, a category, a page or an article says in one of the
//! shop's other languages, proposed: its name and its address there, its
//! texts, what search engines show, a category's questions, what a
//! product's pictures show.
//!
//! The subject of such a proposal is the thing and the language
//! ([`timada_proposals::translation_subject`]), so each language of a thing
//! is prepared, answered and found out of date alone. A thing that has no
//! translation there yet holds nothing in every field: the proposal is
//! what first words it, and has to name it. Only a language the shop's
//! storefront is read in besides its main one is proposed for; the main
//! language's texts are the thing's own (`product`, `category`, `page`).
//!
//! Each is applied through the command the translations pages use
//! (`translate`, `translate_text`), under the name of the member who
//! approved, the translation written whole: what the proposal changes,
//! over what the translation holds. Dropping a translation stays a
//! person's.

use std::collections::BTreeMap;

use timada_catalog::{ImageAlt, MachineWritten, TranslationKind, TranslationText};
use timada_pages::{TextKind, TextTranslation};
use timada_proposals::aggregator::Change;
use timada_proposals::{
    FIELD_BODY, FIELD_DESCRIPTION, FIELD_META_DESCRIPTION, FIELD_META_TITLE, FIELD_NAME,
    FIELD_QUESTIONS, FIELD_SLUG, FIELD_SUMMARY, FIELD_TEXT, FIELD_TITLE, KIND_ARTICLE_TRANSLATION,
    KIND_CATEGORY_TRANSLATION, KIND_PAGE_TRANSLATION, KIND_PRODUCT_TRANSLATION, ProposalState,
    TRANSLATION_KINDS, alt_field, described_picture, translated,
};
use timada_tenancy::{
    PERMISSION_PAGES_MANAGE, PERMISSION_PAGES_READ, PERMISSION_PRODUCTS_MANAGE,
    PERMISSION_PRODUCTS_READ,
};

use crate::campaigns::{Made, refused};
use crate::cluster::Executor;
use crate::proposals::Subject;
use crate::shop_setup::NotTaken;
use crate::ui::translations::{parse_questions, questions_text};

/// The texts a product's translation holds, its pictures' aside.
pub const PRODUCT_FIELDS: [&str; 5] = [
    FIELD_NAME,
    FIELD_SLUG,
    FIELD_DESCRIPTION,
    FIELD_META_TITLE,
    FIELD_META_DESCRIPTION,
];
/// The texts a category's translation holds.
pub const CATEGORY_FIELDS: [&str; 7] = [
    FIELD_NAME,
    FIELD_SLUG,
    FIELD_DESCRIPTION,
    FIELD_BODY,
    FIELD_META_TITLE,
    FIELD_META_DESCRIPTION,
    FIELD_QUESTIONS,
];
/// The texts a page's translation holds: its address is the storefront's.
pub const PAGE_FIELDS: [&str; 4] = [
    FIELD_TITLE,
    FIELD_TEXT,
    FIELD_META_TITLE,
    FIELD_META_DESCRIPTION,
];
/// The texts an article's translation holds.
pub const ARTICLE_FIELDS: [&str; 6] = [
    FIELD_TITLE,
    FIELD_SLUG,
    FIELD_SUMMARY,
    FIELD_TEXT,
    FIELD_META_TITLE,
    FIELD_META_DESCRIPTION,
];

/// Whether `kind` is one this module reads and applies.
pub fn is_kind(kind: &str) -> bool {
    TRANSLATION_KINDS.contains(&kind)
}

/// The texts a translation of `kind` holds, in the order a page shows
/// them; a product's pictures come after.
pub fn fields(kind: &str) -> &'static [&'static str] {
    match kind {
        KIND_PRODUCT_TRANSLATION => &PRODUCT_FIELDS,
        KIND_CATEGORY_TRANSLATION => &CATEGORY_FIELDS,
        KIND_PAGE_TRANSLATION => &PAGE_FIELDS,
        KIND_ARTICLE_TRANSLATION => &ARTICLE_FIELDS,
        _ => &[],
    }
}

/// The field that names a translation of `kind`: the one it cannot do
/// without, but for a country's wording ([`is_for_a_country`]).
pub fn naming_field(kind: &str) -> &'static str {
    match kind {
        KIND_PAGE_TRANSLATION | KIND_ARTICLE_TRANSLATION => FIELD_TITLE,
        _ => FIELD_NAME,
    }
}

/// What a change of `kind` needs: to see its subject, and to make it. What
/// the translations pages ask.
pub fn permissions(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        KIND_PRODUCT_TRANSLATION | KIND_CATEGORY_TRANSLATION => {
            (PERMISSION_PRODUCTS_READ, PERMISSION_PRODUCTS_MANAGE)
        }
        KIND_PAGE_TRANSLATION | KIND_ARTICLE_TRANSLATION => {
            (PERMISSION_PAGES_READ, PERMISSION_PAGES_MANAGE)
        }
        _ => return None,
    })
}

pub fn kind_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        KIND_PRODUCT_TRANSLATION => "Product translation",
        KIND_CATEGORY_TRANSLATION => "Category translation",
        KIND_PAGE_TRANSLATION => "Page translation",
        KIND_ARTICLE_TRANSLATION => "Article translation",
        _ => return None,
    })
}

/// A field only these proposals have, for a person.
pub fn field_label(field: &str) -> Option<&'static str> {
    Some(match field {
        FIELD_SLUG => "Address in this language (empty: from the name)",
        FIELD_TITLE => "Title",
        FIELD_SUMMARY => "Summary",
        FIELD_TEXT => "Text (Markdown)",
        _ => return None,
    })
}

/// Whether a field holds a long text, for the form that answers it.
pub fn is_long(field: &str) -> bool {
    field == FIELD_TEXT
}

fn not_taken(err: impl std::fmt::Display) -> NotTaken {
    NotTaken(err.to_string())
}

/// Whether the translation `subject_id` names is one of a country's wording
/// (`en-gb`): it says only what the country says differently, so its name
/// may be left to its language's, and it goes by its language's address.
pub fn is_for_a_country(subject_id: &str) -> bool {
    translated(subject_id)
        .is_some_and(|(_, language)| timada_core::languages::is_country_language(language))
}

/// `value` as the translation `subject_id`, of `kind`, keeps it in `field`:
/// as the command that writes it would keep it.
pub fn normalized(
    kind: &str,
    subject_id: &str,
    field: &str,
    value: &str,
) -> Result<String, NotTaken> {
    let catalog = matches!(kind, KIND_PRODUCT_TRANSLATION | KIND_CATEGORY_TRANSLATION);
    let product = kind == KIND_PRODUCT_TRANSLATION;
    match field {
        // Left to the language's own.
        FIELD_NAME | FIELD_TITLE if value.trim().is_empty() && is_for_a_country(subject_id) => {
            Ok(String::new())
        }
        FIELD_NAME if product => timada_catalog::normalize_name(value).map_err(not_taken),
        FIELD_NAME => timada_catalog::normalize_category_name(value).map_err(not_taken),
        FIELD_DESCRIPTION if product => {
            timada_catalog::normalize_description(value).map_err(not_taken)
        }
        FIELD_DESCRIPTION => {
            timada_catalog::normalize_category_description(value).map_err(not_taken)
        }
        FIELD_BODY => timada_catalog::normalize_category_body(value).map_err(not_taken),
        FIELD_QUESTIONS => timada_catalog::normalize_category_questions(&parse_questions(value))
            .map(|questions| questions_text(&questions))
            .map_err(not_taken),
        FIELD_SLUG if value.trim().is_empty() => Ok(String::new()),
        FIELD_SLUG if catalog => timada_catalog::normalize_slug(value).map_err(not_taken),
        FIELD_SLUG => timada_pages::normalize_slug(value).map_err(not_taken),
        FIELD_TITLE => timada_pages::normalize_title(value).map_err(not_taken),
        FIELD_SUMMARY => timada_pages::normalize_summary(value).map_err(not_taken),
        FIELD_TEXT => timada_pages::normalize_body(value).map_err(not_taken),
        FIELD_META_TITLE if catalog => timada_catalog::normalize_seo(value, "")
            .map(|(title, _)| title)
            .map_err(not_taken),
        FIELD_META_TITLE => timada_pages::normalize_seo(value, "")
            .map(|(title, _)| title)
            .map_err(not_taken),
        FIELD_META_DESCRIPTION if catalog => timada_catalog::normalize_seo("", value)
            .map(|(_, description)| description)
            .map_err(not_taken),
        FIELD_META_DESCRIPTION => timada_pages::normalize_seo("", value)
            .map(|(_, description)| description)
            .map_err(not_taken),
        _ if product && described_picture(field).is_some() => {
            timada_catalog::normalize_alt(value).map_err(not_taken)
        }
        _ => Ok(value.trim().to_owned()),
    }
}

/// What the list calls a thing in a language: « Gants (English) ».
pub fn named_in(name: &str, language: &str) -> String {
    format!(
        "{name} ({})",
        timada_core::languages::wording_name(language)
    )
}

/// Whether the shop's storefront is read in `language` besides its main
/// one: the languages a translation is proposed for.
pub async fn is_other_language(
    store: &Executor,
    tenant_id: &str,
    language: &str,
) -> anyhow::Result<bool> {
    Ok(timada_pages::Command::new(store.clone(), tenant_id)
        .languages()
        .await?
        .is_some_and(|languages| languages.spoken().iter().any(|other| other == language)))
}

/// [`is_other_language`], or one of the wordings the shop has for a
/// country (`en-gb`): what a text may be proposed in. A country's wording
/// says only what the country says differently.
pub async fn is_worded_language(
    store: &Executor,
    tenant_id: &str,
    language: &str,
) -> anyhow::Result<bool> {
    Ok(timada_pages::Command::new(store.clone(), tenant_id)
        .languages()
        .await?
        .is_some_and(|languages| languages.worded().iter().any(|other| other == language)))
}

/// What a translation's proposal is about, as the shop holds it now: the
/// thing's translation in the language, every field empty while it has
/// none. `None` when the thing is gone or retired, or the shop's
/// storefront is not read in the language.
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
) -> anyhow::Result<Option<Subject>> {
    let Some((thing_id, language)) = translated(subject_id) else {
        return Ok(None);
    };
    if !is_worded_language(store, tenant_id, language).await? {
        return Ok(None);
    }
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let pages = timada_pages::Command::new(store.clone(), tenant_id);
    let mut values: BTreeMap<String, String> = fields(kind)
        .iter()
        .map(|field| ((*field).to_owned(), String::new()))
        .collect();
    let mut hold = |field: &str, value: String| {
        values.insert(field.to_owned(), value);
    };
    let name = match kind {
        KIND_PRODUCT_TRANSLATION => {
            let Some(product) = catalog
                .load_product(thing_id)
                .await?
                .filter(|product| !product.is_archived())
            else {
                return Ok(None);
            };
            let held = catalog
                .load_translation(TranslationKind::Product, thing_id, language)
                .await?;
            // One field a picture the product has, said or not.
            for image in &product.images {
                let said = held
                    .as_ref()
                    .and_then(|held| held.alts.iter().find(|alt| alt.image_id == image.id))
                    .map(|alt| alt.alt.clone())
                    .unwrap_or_default();
                hold(&alt_field(&image.id), said);
            }
            if let Some(held) = held {
                hold(FIELD_NAME, held.name);
                hold(FIELD_SLUG, held.slug);
                hold(FIELD_DESCRIPTION, held.description);
                hold(FIELD_META_TITLE, held.meta_title);
                hold(FIELD_META_DESCRIPTION, held.meta_description);
            }
            product.name
        }
        KIND_CATEGORY_TRANSLATION => {
            let Some(category) = catalog
                .load_category(thing_id)
                .await?
                .filter(|category| !category.archived)
            else {
                return Ok(None);
            };
            if let Some(held) = catalog
                .load_translation(TranslationKind::Category, thing_id, language)
                .await?
            {
                hold(FIELD_NAME, held.name);
                hold(FIELD_SLUG, held.slug);
                hold(FIELD_DESCRIPTION, held.description);
                hold(FIELD_BODY, held.body);
                hold(FIELD_META_TITLE, held.meta_title);
                hold(FIELD_META_DESCRIPTION, held.meta_description);
                hold(FIELD_QUESTIONS, questions_text(&held.questions));
            }
            category.name
        }
        KIND_PAGE_TRANSLATION | KIND_ARTICLE_TRANSLATION => {
            let article = kind == KIND_ARTICLE_TRANSLATION;
            let (text_kind, title) = if article {
                match pages.load_article(thing_id).await? {
                    Some(article) => (TextKind::Article, article.title),
                    None => return Ok(None),
                }
            } else {
                match pages.load_page(thing_id).await? {
                    Some(page) => (TextKind::Page, page.title),
                    None => return Ok(None),
                }
            };
            if let Some(held) = pages
                .load_text_translation(text_kind, thing_id, language)
                .await?
            {
                hold(FIELD_TITLE, held.title);
                hold(FIELD_TEXT, held.body);
                hold(FIELD_META_TITLE, held.meta_title);
                hold(FIELD_META_DESCRIPTION, held.meta_description);
                if article {
                    hold(FIELD_SLUG, held.slug);
                    hold(FIELD_SUMMARY, held.summary);
                }
            }
            title
        }
        _ => return Ok(None),
    };
    Ok(Some(Subject {
        name: named_in(&name, language),
        values,
        currency: None,
    }))
}

/// What `field` ends at: the approved value when the proposal changes it,
/// what the translation holds otherwise.
fn ends_at<'a>(held: &'a Subject, changes: &'a [Change], field: &str) -> &'a str {
    changes
        .iter()
        .find(|change| change.field == field)
        .map(|change| change.after.as_str())
        .or_else(|| held.value(field))
        .unwrap_or_default()
}

/// What the values of a proposal must say together: a translation has a
/// name, which the first proposal for a language gives. A country's wording
/// (`en-gb`) needs none, and takes no address: the shop would leave one out
/// without a word, and the proposal would read as applied.
pub fn whole(
    kind: &str,
    subject_id: &str,
    held: &Subject,
    changes: &[Change],
) -> Result<(), NotTaken> {
    if is_for_a_country(subject_id) {
        let addressed = changes
            .iter()
            .any(|change| change.field == FIELD_SLUG && !change.after.is_empty());
        return if addressed {
            Err(NotTaken(
                "a wording for one country goes by its language's address: leave the slug out"
                    .to_owned(),
            ))
        } else {
            Ok(())
        };
    }
    let naming = naming_field(kind);
    if ends_at(held, changes, naming).is_empty() {
        return Err(NotTaken(format!(
            "a translation has a {naming}: this one has none yet, so give it"
        )));
    }
    Ok(())
}

/// Writes the translation the approved `proposal` words, as the member
/// who approved. `held` is its subject as just read. `Err` only when the
/// store failed.
pub async fn apply(
    store: &Executor,
    tenant_id: &str,
    proposal: &ProposalState,
    held: &Subject,
) -> anyhow::Result<Made> {
    let Some((thing_id, language)) = translated(&proposal.subject_id) else {
        return refused("Nothing applies this change.");
    };
    let actor = proposal.answered_by.as_str();
    let changes = proposal.changes.as_slice();
    let ends = |field: &str| ends_at(held, changes, field).to_owned();
    // An address is asked for only where the proposal gives one: any other
    // write keeps the one the translation has, or takes its name's.
    let slug = changes
        .iter()
        .find(|change| change.field == FIELD_SLUG)
        .map(|change| change.after.clone())
        .filter(|slug| !slug.is_empty());
    let said = |err: &dyn std::fmt::Display| refused(format!("The shop refused it: {err}."));
    let kind = proposal.kind.as_str();
    if matches!(kind, KIND_PRODUCT_TRANSLATION | KIND_CATEGORY_TRANSLATION) {
        let product = kind == KIND_PRODUCT_TRANSLATION;
        let alts = held
            .values
            .keys()
            .filter_map(|field| {
                let image_id = described_picture(field)?;
                Some(ImageAlt {
                    image_id: image_id.to_owned(),
                    alt: ends(field),
                })
            })
            .collect();
        let translation_kind = if product {
            TranslationKind::Product
        } else {
            TranslationKind::Category
        };
        let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
        // A name or a description the writer drafted, or an agent wrote, is
        // declared as written by a machine, so the shopping feed of that
        // language says so, as Merchant Center asks. In the write of the
        // texts themselves: an approval seen twice finds both or neither.
        // Any other proposal keeps what the translation says.
        let by_a_machine = timada_writer::is_writer_source(&proposal.source)
            || crate::mcp::is_agent_source(&proposal.source);
        let changes_field = |field: &str| changes.iter().any(|change| change.field == field);
        let by_machine = if product && by_a_machine {
            let was = catalog
                .load_translation(translation_kind, thing_id, language)
                .await?;
            Some(MachineWritten {
                name: changes_field(FIELD_NAME) || was.as_ref().is_some_and(|was| was.ai_name),
                description: changes_field(FIELD_DESCRIPTION)
                    || was.as_ref().is_some_and(|was| was.ai_description),
            })
        } else {
            None
        };
        let text = TranslationText {
            name: ends(FIELD_NAME),
            slug,
            description: ends(FIELD_DESCRIPTION),
            meta_title: ends(FIELD_META_TITLE),
            meta_description: ends(FIELD_META_DESCRIPTION),
            body: ends(FIELD_BODY),
            questions: parse_questions(&ends(FIELD_QUESTIONS)),
            alts,
            by_machine,
        };
        let written = catalog
            .translate(actor, translation_kind, thing_id, language, text)
            .await;
        return match written {
            Ok(()) => Ok(Made::Done),
            Err(err) if err.is_store_fault() => Err(err.into()),
            Err(err) => said(&err),
        };
    }
    let text_kind = if kind == KIND_ARTICLE_TRANSLATION {
        TextKind::Article
    } else {
        TextKind::Page
    };
    let written = timada_pages::Command::new(store.clone(), tenant_id)
        .translate_text(
            actor,
            text_kind,
            thing_id,
            language,
            TextTranslation {
                title: ends(FIELD_TITLE),
                slug,
                summary: ends(FIELD_SUMMARY),
                body: ends(FIELD_TEXT),
                meta_title: ends(FIELD_META_TITLE),
                meta_description: ends(FIELD_META_DESCRIPTION),
            },
        )
        .await;
    match written {
        Ok(()) => Ok(Made::Done),
        Err(err) if !err.is_user_facing() => Err(err.into()),
        Err(err) => said(&err),
    }
}

/// What a thing says in the shop's main language, under the fields its
/// translation would hold them in: what a translation is written from.
/// The address is left out, which each language has its own of. `None`
/// when the thing is gone or retired.
pub async fn source(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    thing_id: &str,
) -> anyhow::Result<Option<Vec<(String, String)>>> {
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let pages = timada_pages::Command::new(store.clone(), tenant_id);
    let texts = |pairs: Vec<(&str, String)>| -> Vec<(String, String)> {
        pairs
            .into_iter()
            .map(|(field, text)| (field.to_owned(), text))
            .collect()
    };
    Ok(match kind {
        KIND_PRODUCT_TRANSLATION => catalog
            .load_product(thing_id)
            .await?
            .filter(|product| !product.is_archived())
            .map(|product| {
                let mut said = texts(vec![
                    (FIELD_NAME, product.name),
                    (FIELD_DESCRIPTION, product.description),
                    (FIELD_META_TITLE, product.meta_title),
                    (FIELD_META_DESCRIPTION, product.meta_description),
                ]);
                said.extend(
                    product
                        .images
                        .into_iter()
                        .map(|image| (alt_field(&image.id), image.alt)),
                );
                said
            }),
        KIND_CATEGORY_TRANSLATION => catalog
            .load_category(thing_id)
            .await?
            .filter(|category| !category.archived)
            .map(|category| {
                texts(vec![
                    (FIELD_NAME, category.name),
                    (FIELD_DESCRIPTION, category.description),
                    (FIELD_BODY, category.body),
                    (FIELD_META_TITLE, category.meta_title),
                    (FIELD_META_DESCRIPTION, category.meta_description),
                    (FIELD_QUESTIONS, questions_text(&category.questions)),
                ])
            }),
        KIND_PAGE_TRANSLATION => pages.load_page(thing_id).await?.map(|page| {
            texts(vec![
                (FIELD_TITLE, page.title),
                (FIELD_TEXT, page.body),
                (FIELD_META_TITLE, page.meta_title),
                (FIELD_META_DESCRIPTION, page.meta_description),
            ])
        }),
        KIND_ARTICLE_TRANSLATION => pages.load_article(thing_id).await?.map(|article| {
            texts(vec![
                (FIELD_TITLE, article.title),
                (FIELD_SUMMARY, article.summary),
                (FIELD_TEXT, article.body),
                (FIELD_META_TITLE, article.meta_title),
                (FIELD_META_DESCRIPTION, article.meta_description),
            ])
        }),
        _ => None,
    })
}

/// Which of a page's texts are still a seed's placeholder, words that say
/// what to write and not the shop's text (#1119).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Seeded {
    /// The page itself, in the main language: a translation of it would
    /// say what to write in one more language.
    pub source: bool,
    /// What it says in the language asked about: nothing of it is the
    /// shop's, so everything is still to translate.
    pub translation: bool,
}

/// How the texts of `thing_id` stand as a seed's, for a translation of
/// `kind` into `language`. Only a page is seeded: nothing is read for
/// any other kind.
pub async fn seeded(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    thing_id: &str,
    language: &str,
) -> anyhow::Result<Seeded> {
    if kind != KIND_PAGE_TRANSLATION {
        return Ok(Seeded::default());
    }
    let pages = timada_pages::Command::new(store.clone(), tenant_id);
    let source = match pages.load_page(thing_id).await? {
        Some(page) => pages.page_is_placeholder(&page).await?,
        None => false,
    };
    let translation = pages
        .load_text_translation(timada_pages::TextKind::Page, thing_id, language)
        .await?
        .is_some_and(|held| held.placeholder);
    Ok(Seeded {
        source,
        translation,
    })
}

/// What is still to translate of `said` into a language whose translation
/// is `held`: every text the main language has when the translation is a
/// seed's placeholder, else the ones it leaves empty ([`untranslated`]).
pub fn to_translate<'a>(
    said: &'a [(String, String)],
    held: &Subject,
    seeded: Seeded,
) -> Vec<&'a str> {
    if seeded.translation {
        return said
            .iter()
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(field, _)| field.as_str())
            .collect();
    }
    untranslated(said, held)
}

/// The fields of `said`, what a thing says in the main language, that
/// `held`, its translation, leaves empty: what is still to translate.
pub fn untranslated<'a>(said: &'a [(String, String)], held: &Subject) -> Vec<&'a str> {
    said.iter()
        .filter(|(field, text)| {
            !text.trim().is_empty() && held.value(field).is_none_or(str::is_empty)
        })
        .map(|(field, _)| field.as_str())
        .collect()
}

/// The most characters `field` of a translation of `kind` may be
/// proposed with: what the shop takes there, and never more than a
/// proposal carries in one field.
pub fn limit_of(kind: &str, field: &str) -> usize {
    let product = kind == KIND_PRODUCT_TRANSLATION;
    let most = timada_proposals::MAX_VALUE_LEN;
    let shop = match field {
        FIELD_NAME if product => timada_catalog::MAX_NAME_LEN,
        FIELD_NAME => timada_catalog::MAX_CATEGORY_NAME_LEN,
        FIELD_DESCRIPTION if product => timada_catalog::MAX_DESCRIPTION_LEN,
        FIELD_DESCRIPTION => timada_catalog::MAX_CATEGORY_DESCRIPTION_LEN,
        FIELD_BODY => timada_catalog::MAX_CATEGORY_BODY_LEN,
        FIELD_SLUG => timada_catalog::MAX_SLUG_LEN,
        FIELD_TITLE => timada_pages::MAX_TITLE_LEN,
        FIELD_SUMMARY => timada_pages::MAX_SUMMARY_LEN,
        FIELD_META_TITLE => timada_core::seo::MAX_META_TITLE_LEN,
        FIELD_META_DESCRIPTION => timada_core::seo::MAX_META_DESCRIPTION_LEN,
        FIELD_TEXT => timada_pages::MAX_BODY_LEN,
        _ if described_picture(field).is_some() => timada_catalog::MAX_ALT_LEN,
        _ => most,
    };
    shop.min(most)
}

/// What a translation of `kind` words, for the writer: `product`,
/// `category`, `page` or `article`.
pub fn thing_of(kind: &str) -> &'static str {
    match kind {
        KIND_PRODUCT_TRANSLATION => "product",
        KIND_CATEGORY_TRANSLATION => "category",
        KIND_PAGE_TRANSLATION => "page",
        _ => "article",
    }
}
