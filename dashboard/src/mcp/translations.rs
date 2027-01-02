//! What a shop's things say in its other languages, for an agent: the
//! list of what is still to translate in a language, and translations
//! proposed, one thing or many in a call.
//!
//! A translation is a proposal about the thing and the language
//! ([`crate::translating`]), so each is approved, edited, refused and
//! found out of date alone; the proposals of a call share a batch, which
//! the waiting list shows and answers together with the reason said once.
//! The agent writes the words itself here; nothing is asked of the
//! writer and nothing is spent.
//!
//! What is still to translate is read from each thing's own stream and
//! its translation's, a bounded number a call ([`SCANNED`]): the read
//! models keep no text of a translation.

use serde_json::{Value, json};
use timada_catalog::{ProductFilter, ProductStatus};
use timada_core::languages::language_name;
use timada_core::page::{Cursor, PageFrom};
use timada_proposals::{
    FIELD_QUESTIONS, KIND_ARTICLE_TRANSLATION, KIND_CATEGORY_TRANSLATION, KIND_PAGE_TRANSLATION,
    KIND_PRODUCT_TRANSLATION, KIND_SHIPPING_NAMES, KIND_WORDS, MAX_BATCH, described_picture,
    method_field, new_batch_id, translation_subject, word_field,
};
use timada_tenancy::TenantState;

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::proposals::{Draft, Refusal, prepare_marked};
use crate::translating::{fields, permissions, source, subject};

/// How many things a page of the list holds at most, and how many when
/// each comes with its texts.
const LISTED: usize = 100;
const LISTED_WITH_TEXTS: usize = 25;
/// How many things one call reads from their streams at most.
const SCANNED: usize = 100;

/// The things a list or an entry may be about: what the call names it,
/// the argument that carries its id, and the kind of its proposal.
pub(super) const THINGS: [(&str, &str, &str); 4] = [
    ("products", "product_id", KIND_PRODUCT_TRANSLATION),
    ("categories", "category_id", KIND_CATEGORY_TRANSLATION),
    ("pages", "page_id", KIND_PAGE_TRANSLATION),
    ("articles", "article_id", KIND_ARTICLE_TRANSLATION),
];

/// The language a call names, when the shop's storefront is read in it
/// besides its main one.
pub(super) async fn other_language(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<String, Refused> {
    language_of_call(caller, tenant_id, arguments, false).await
}

/// [`other_language`], or one of the wordings the shop has for a country
/// (`en-gb`): what a text is proposed in. A country's wording says only
/// what the country says differently, so nothing lists what it leaves
/// out: it reads its language for that.
pub(super) async fn worded_language(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<String, Refused> {
    language_of_call(caller, tenant_id, arguments, true).await
}

async fn language_of_call(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
    wordings: bool,
) -> Result<String, Refused> {
    let language = needed(arguments, "language")?.to_ascii_lowercase();
    let languages = timada_pages::Command::new(caller.store.clone(), tenant_id)
        .languages()
        .await?;
    if let Some(languages) = languages
        .as_ref()
        .filter(|languages| languages.countries.contains(&language))
    {
        if wordings {
            return Ok(language);
        }
        let read = timada_core::languages::fallback_of(&language).unwrap_or(&languages.main);
        return Err(Refused::Tool(format!(
            "« {language} » is worded for one country: it says only what that country says differently, and reads « {read} » for the rest, so nothing is left to translate in it. propose_translations, propose_words and propose_shipping_names take it for the texts that differ."
        )));
    }
    // A language the shop words for a country only (`en-gb` without `en`)
    // is translated into as well: its countries read what it says.
    let spoken = languages
        .as_ref()
        .map(|languages| languages.spoken())
        .unwrap_or_default();
    let others = spoken.as_slice();
    if others.contains(&language) {
        return Ok(language);
    }
    Err(Refused::Tool(match (languages.as_ref(), others) {
        (Some(languages), [_, ..]) => format!(
            "The shop is not read in « {language} ». Its main language is {}, which its things are written in; its other languages are: {}.",
            languages.main,
            others.join(", ")
        ),
        _ => "The shop is read in one language only: a person adds another on the dashboard, under Languages, before anything is translated.".to_owned(),
    }))
}

/// One thing still to translate, as the list says it.
fn listed(
    id_name: &str,
    id: &str,
    name: &str,
    said: &[(String, String)],
    missing: &[&str],
    with_texts: bool,
) -> Value {
    let mut row = json!({
        id_name: id,
        "name": name,
        // Nothing of it is said in the language yet.
        "untranslated": missing.len()
            == said.iter().filter(|(_, text)| !text.trim().is_empty()).count(),
        "missing": missing,
    });
    if with_texts {
        // What the main language says where the translation says nothing.
        let texts: serde_json::Map<String, Value> = said
            .iter()
            .filter(|(field, _)| missing.contains(&field.as_str()))
            .map(|(field, text)| (field.clone(), json!(text)))
            .collect();
        row["source"] = Value::Object(texts);
    }
    row
}

/// The things of one kind that a language does not say whole: each with
/// the fields its translation leaves empty where the main language says
/// something.
pub async fn untranslated_list(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.id.as_str();
    let what = text(arguments, "what").unwrap_or("products");
    if what == "words" {
        return unworded(caller, shop, arguments).await;
    }
    if what == "shipping_methods" {
        return unnamed_methods(caller, shop, arguments).await;
    }
    let Some((_, id_name, kind)) = THINGS.iter().find(|(named, _, _)| *named == what) else {
        return Err(Refused::Arguments(
            "« what » is products, categories, pages, articles, words or shipping_methods."
                .to_owned(),
        ));
    };
    if let Some((reads, _)) = permissions(kind) {
        caller.holds(shop, reads)?;
    }
    let language = other_language(caller, tenant_id, arguments).await?;
    let with_texts = arguments["texts"].as_bool().unwrap_or(false);
    let most = if with_texts {
        LISTED_WITH_TEXTS
    } else {
        LISTED
    };
    let mut cursor = match text(arguments, "cursor") {
        None => None,
        Some(given) => Some(Cursor::parse(given).ok_or_else(|| {
            Refused::Arguments("« cursor » is what an earlier answer gave.".to_owned())
        })?),
    };
    let store = caller.store;
    // One thing, when its translation leaves something out.
    let looked = async |id: &str, name: &str| -> anyhow::Result<Option<Value>> {
        let Some(said) = source(store, tenant_id, kind, id).await? else {
            return Ok(None);
        };
        let Some(held) =
            subject(store, tenant_id, kind, &translation_subject(id, &language)).await?
        else {
            return Ok(None);
        };
        // A page a seed worded says what to write, not the shop's text:
        // everything the main language says is still to translate. One
        // whose own text is a seed's is told so: there is nothing of the
        // shop's to translate from yet.
        let seeded = crate::translating::seeded(store, tenant_id, kind, id, &language).await?;
        let missing = crate::translating::to_translate(&said, &held, seeded);
        if missing.is_empty() {
            return Ok(None);
        }
        let mut row = listed(id_name, id, name, &said, &missing, with_texts);
        if seeded.translation {
            row["untranslated"] = json!(false);
            row["placeholder"] = json!(true);
        }
        if seeded.source {
            row["main_placeholder"] = json!(true);
        }
        Ok(Some(row))
    };
    let mut things: Vec<Value> = Vec::new();
    let mut read = 0;
    let mut next: Option<Cursor> = None;
    match *kind {
        KIND_PRODUCT_TRANSLATION | KIND_ARTICLE_TRANSLATION => 'pages: loop {
            let from = cursor.as_ref().map_or(PageFrom::First, PageFrom::Older);
            // The id, the name and when it last changed, of each row.
            let (rows, older): (Vec<(String, String, i64)>, Option<Cursor>) =
                if *kind == KIND_PRODUCT_TRANSLATION {
                    let page = timada_catalog::products_of_tenant(
                        caller.db,
                        tenant_id,
                        &ProductFilter::default(),
                        from,
                        LISTED as i64,
                    )
                    .await?;
                    let rows = page
                        .rows
                        .into_iter()
                        // What is retired is not translated.
                        .filter(|row| row.status != ProductStatus::Archived.as_str())
                        .map(|row| (row.id, row.name, row.updated_at))
                        .collect();
                    (rows, page.older)
                } else {
                    let page =
                        timada_pages::articles_of_tenant(caller.db, tenant_id, from, LISTED as i64)
                            .await?;
                    let rows = page
                        .rows
                        .into_iter()
                        .map(|row| (row.id, row.title, row.listed_at))
                        .collect();
                    (rows, page.older)
                };
            next = older;
            let count = rows.len();
            for (at, (id, name, changed_at)) in rows.into_iter().enumerate() {
                read += 1;
                if let Some(row) = looked(&id, &name).await? {
                    things.push(row);
                }
                let stops = things.len() >= most || read >= SCANNED;
                if stops && (at + 1 < count || next.is_some()) {
                    next = Some(Cursor { at: changed_at, id });
                    break 'pages;
                }
            }
            match &next {
                Some(older) if read < SCANNED => cursor = Some(older.clone()),
                _ => break,
            }
        },
        // A shop's categories and its pages are few: read whole, and what
        // one answer does not hold is said to be left.
        _ => {
            let rows: Vec<(String, String)> = if *kind == KIND_CATEGORY_TRANSLATION {
                timada_catalog::categories_of_tenant(caller.db, tenant_id)
                    .await?
                    .into_iter()
                    .map(|row| (row.id, row.name))
                    .collect()
            } else {
                timada_pages::pages_of_tenant(caller.db, tenant_id)
                    .await?
                    .into_iter()
                    .map(|row| (row.id, row.title))
                    .collect()
            };
            // Past the one the answer before ended on.
            let after = text(arguments, "cursor");
            let mut skipping = after.is_some();
            let mut left = false;
            for (id, name) in rows {
                if skipping {
                    skipping = after != Some(id.as_str());
                    continue;
                }
                if things.len() >= most || read >= SCANNED {
                    left = true;
                    break;
                }
                read += 1;
                if let Some(row) = looked(&id, &name).await? {
                    things.push(row);
                }
                next = Some(Cursor { at: 0, id });
            }
            if !left {
                next = None;
            }
            // These lists go on from an id alone.
            return Ok(answered(
                what,
                &language,
                things,
                read,
                next.map(|cursor| cursor.id),
            ));
        }
    }
    Ok(answered(
        what,
        &language,
        things,
        read,
        next.as_ref().map(Cursor::param),
    ))
}

/// The words the shop's products share that `language` does not read
/// yet: the names of their options, the values these take, the labels and
/// the values of their facts, each once, with a product that carries it.
async fn unworded(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.id.as_str();
    let language = other_language(caller, tenant_id, arguments).await?;
    let mut cursor = match text(arguments, "cursor") {
        None => None,
        Some(given) => Some(Cursor::parse(given).ok_or_else(|| {
            Refused::Arguments("« cursor » is what an earlier answer gave.".to_owned())
        })?),
    };
    let catalog = timada_catalog::Command::new(caller.store.clone(), tenant_id);
    let mut seen: std::collections::BTreeSet<String> = Default::default();
    let mut words: Vec<Value> = Vec::new();
    let mut read = 0;
    let mut next: Option<Cursor>;
    'pages: loop {
        let from = cursor.as_ref().map_or(PageFrom::First, PageFrom::Older);
        let page = timada_catalog::products_of_tenant(
            caller.db,
            tenant_id,
            &ProductFilter::default(),
            from,
            LISTED as i64,
        )
        .await?;
        next = page.older.clone();
        let count = page.rows.len();
        for (at, row) in page.rows.into_iter().enumerate() {
            if row.status == ProductStatus::Archived.as_str() {
                continue;
            }
            read += 1;
            if let Some(product) = catalog.load_product(&row.id).await? {
                // The ones this call has not looked up yet.
                let terms: Vec<String> = product
                    .words()
                    .into_iter()
                    .filter(|term| seen.insert(timada_catalog::word_key(term)))
                    .collect();
                let held = catalog.load_words(&language, &terms).await?;
                for term in terms {
                    if !held.contains_key(&timada_catalog::word_key(&term)) {
                        words.push(json!({ "word": term, "on": product.name }));
                    }
                }
            }
            let stops = words.len() >= LISTED || read >= SCANNED;
            if stops && (at + 1 < count || next.is_some()) {
                next = Some(Cursor {
                    at: row.updated_at,
                    id: row.id,
                });
                break 'pages;
            }
        }
        match &next {
            Some(older) if read < SCANNED => cursor = Some(older.clone()),
            _ => break,
        }
    }
    let mut answer = answered(
        "words",
        &language,
        words,
        read,
        next.as_ref().map(Cursor::param),
    );
    answer["note"] = json!(format!(
        "The words of options and facts {} does not read yet, on the {read} products read; a word is worded once for every product that carries it (propose_words). {}",
        language_name(&language).unwrap_or(&language),
        if next.is_some() {
            "There are more products to read: call again with the cursor."
        } else {
            "That is every product."
        }
    ));
    Ok(answer)
}

/// The shop's shipping methods `language` has no name for.
async fn unnamed_methods(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.id.as_str();
    if let Some((reads, _)) = crate::wording::permissions(KIND_SHIPPING_NAMES) {
        caller.holds(shop, reads)?;
    }
    let language = other_language(caller, tenant_id, arguments).await?;
    let orders = timada_orders::Command::new(caller.store.clone(), tenant_id);
    let names = orders.shipping_names(&language).await?;
    let methods = orders.shipping_methods().await?;
    let read = methods.len();
    let unnamed: Vec<Value> = methods
        .into_iter()
        .filter(|method| names.get(&method.id).is_none_or(String::is_empty))
        .map(|method| json!({ "method_id": method.id, "name": method.name }))
        .collect();
    Ok(answered("shipping_methods", &language, unnamed, read, None))
}

/// The entries of the list `name` of a call, each read by `entry`.
fn entries<T>(
    arguments: &Value,
    name: &str,
    shape: &str,
    entry: impl Fn(&Value) -> Option<T>,
) -> Result<Vec<T>, Refused> {
    arguments[name]
        .as_array()
        .filter(|list| !list.is_empty() && list.len() <= MAX_BATCH)
        .and_then(|list| list.iter().map(&entry).collect::<Option<Vec<T>>>())
        .ok_or_else(|| {
            Refused::Arguments(format!(
                "Give « {name} »: a list of {MAX_BATCH} entries at most, {shape}."
            ))
        })
}

/// Prepares one proposal of `kind` for the language a call names, with
/// the fields it gives.
async fn worded_proposal(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
    kind: &str,
    values: Vec<(String, String)>,
    facts: Vec<(String, String)>,
) -> Result<Draft, Refused> {
    if let Some((reads, _)) = crate::wording::permissions(kind) {
        caller.holds(shop, reads)?;
    }
    let language = worded_language(caller, &shop.id, arguments).await?;
    let mut fields = std::collections::BTreeSet::new();
    if !values
        .iter()
        .all(|(field, _)| fields.insert(field.as_str()))
    {
        return Err(Refused::Arguments("One entry is given twice.".to_owned()));
    }
    Ok(Draft {
        kind: kind.to_owned(),
        subject_id: language,
        values,
        facts,
        reason: needed(arguments, "reason")?.to_owned(),
        ..Draft::default()
    })
}

/// The proposal that words what the shop's products share in a language:
/// one field a word.
pub async fn words_draft(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let values = entries(
        arguments,
        "words",
        "each with a « word » as the main language writes it and its « wording » (empty to read it as the main language does)",
        |entry| {
            let word = text(entry, "word")?.trim();
            let wording = text(entry, "wording")?;
            (!word.is_empty()).then(|| (word_field(word), wording.to_owned()))
        },
    )?;
    worded_proposal(caller, shop, arguments, KIND_WORDS, values, Vec::new()).await
}

/// The proposal that names the shop's shipping methods in a language: one
/// field a method, with what the main language calls it said beside.
pub async fn shipping_names_draft(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let named: Vec<(String, String)> = entries(
        arguments,
        "names",
        "each with a « method_id » as list_shipping gives it and its « name » (empty to call it as the main language does)",
        |entry| {
            let id = text(entry, "method_id")?.trim();
            let name = text(entry, "name")?;
            (!id.is_empty()).then(|| (id.to_owned(), name.to_owned()))
        },
    )?;
    let methods = timada_orders::Command::new(caller.store.clone(), &shop.id)
        .shipping_methods()
        .await?;
    // What the main language calls each, for the person who answers.
    let facts = named
        .iter()
        .filter_map(|(id, name)| {
            let method = methods.iter().find(|method| &method.id == id)?;
            Some((method.name.clone(), name.trim().to_owned()))
        })
        .take(timada_proposals::MAX_FACTS)
        .collect();
    let values = named
        .into_iter()
        .map(|(id, name)| (method_field(&id), name))
        .collect();
    worded_proposal(caller, shop, arguments, KIND_SHIPPING_NAMES, values, facts).await
}

fn answered(
    what: &str,
    language: &str,
    things: Vec<Value>,
    read: usize,
    cursor: Option<String>,
) -> Value {
    let named = language_name(language).unwrap_or(language);
    let note = format!(
        "The {what} not said whole in {named} among the {read} read. {}",
        if cursor.is_some() {
            "There are more to read: call again with the cursor."
        } else {
            "That is the whole list."
        }
    );
    json!({
        "language": language,
        what: things,
        "read": read,
        "more": cursor.is_some(),
        "cursor": cursor,
        "note": note,
    })
}

/// One thing a call words, in the order it came.
struct Asked {
    id_name: &'static str,
    kind: &'static str,
    id: String,
    values: Vec<(String, String)>,
    /// Why it is left out before the shop is even asked.
    left_out: Option<String>,
}

/// What one entry of a call says of one thing.
fn asked(entry: &Value) -> Result<Asked, Refused> {
    let named: Vec<&(&str, &str, &str)> = THINGS
        .iter()
        .filter(|(_, id_name, _)| text(entry, id_name).is_some_and(|id| !id.trim().is_empty()))
        .collect();
    let [(_, id_name, kind)] = named.as_slice() else {
        return Err(Refused::Arguments(
            "Each translation names one thing: « product_id », « category_id », « page_id » or « article_id »."
                .to_owned(),
        ));
    };
    let mut asked = Asked {
        id_name,
        kind,
        id: text(entry, id_name).unwrap_or_default().trim().to_owned(),
        values: Vec::new(),
        left_out: None,
    };
    for field in fields(kind) {
        if *field == FIELD_QUESTIONS {
            match super::catalog::questions_given(entry) {
                Ok(Some(questions)) => asked.values.push((FIELD_QUESTIONS.to_owned(), questions)),
                Ok(None) => {}
                Err(Refused::Arguments(why)) => asked.left_out = Some(why),
                Err(other) => return Err(other),
            }
        } else if let Some(value) = text(entry, field) {
            asked.values.push(((*field).to_owned(), value.to_owned()));
        }
    }
    if *kind == KIND_PRODUCT_TRANSLATION {
        match super::products::facts_and_texts(entry) {
            Ok(values) => asked.values.extend(
                values
                    .into_iter()
                    .filter(|(field, _)| described_picture(field).is_some()),
            ),
            Err(Refused::Arguments(why)) => asked.left_out = Some(why),
            Err(other) => return Err(other),
        }
    }
    if asked.values.is_empty() && asked.left_out.is_none() {
        asked.left_out = Some(format!(
            "nothing is given for it: a {} takes {}",
            id_name.trim_end_matches("_id"),
            fields(kind).join(", ")
        ));
    }
    Ok(asked)
}

/// Prepares a proposal a thing for the translations the call gives, all
/// in one batch. A thing the shop would refuse is named in the answer and
/// left out; the others are prepared.
pub async fn propose(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.id.as_str();
    let Some(entries) = arguments["translations"]
        .as_array()
        .filter(|list| !list.is_empty())
    else {
        return Err(Refused::Arguments(
            "Give « translations »: a list with one entry a thing to word.".to_owned(),
        ));
    };
    if entries.len() > MAX_BATCH {
        return Err(Refused::Arguments(format!(
            "A call takes {MAX_BATCH} translations at most: this one gives {}.",
            entries.len()
        )));
    }
    let reason = needed(arguments, "reason")?.to_owned();
    let mut things: Vec<Asked> = Vec::new();
    for entry in entries {
        let mut thing = asked(entry)?;
        if things
            .iter()
            .any(|seen| seen.kind == thing.kind && seen.id == thing.id)
        {
            thing.left_out = Some("it is named twice in the call".to_owned());
        }
        things.push(thing);
    }
    // What each kind named asks of the key, once.
    for (_, _, kind) in THINGS {
        if let Some((reads, _)) =
            permissions(kind).filter(|_| things.iter().any(|t| t.kind == kind))
        {
            caller.holds(shop, reads)?;
        }
    }
    let language = worded_language(caller, tenant_id, arguments).await?;
    let batch_id = new_batch_id();
    let source = caller.source();
    let mut prepared = Vec::new();
    let mut left_out = Vec::new();
    for thing in things {
        if let Some(why) = thing.left_out {
            left_out.push(json!({ thing.id_name: thing.id, "why": why }));
            continue;
        }
        let draft = Draft {
            kind: thing.kind.to_owned(),
            subject_id: translation_subject(&thing.id, &language),
            values: thing.values,
            reason: reason.clone(),
            source: source.clone(),
            batch_id: Some(batch_id.clone()),
            ..Draft::default()
        };
        // What this key prepared before about the same fields of it.
        let earlier = match super::proposals::earlier(caller, tenant_id, &draft).await {
            Ok(earlier) => earlier,
            Err(why) => {
                left_out.push(json!({ thing.id_name: thing.id, "why": why }));
                continue;
            }
        };
        match prepare_marked(caller.store, tenant_id, caller.user_id, draft, caller.now).await {
            Ok((id, _)) => {
                let mut row = json!({ thing.id_name: thing.id, "proposal_id": id });
                let replaced = super::proposals::replace(caller, tenant_id, &earlier, &id).await?;
                if !replaced.is_empty() {
                    row["replaced"] = json!(replaced);
                }
                prepared.push(row);
            }
            // The store failed: what was prepared so far waits under the
            // batch, and the call says it failed.
            Err(Refusal::Other(err)) => return Err(Refused::Fault(err)),
            Err(refusal) => left_out.push(json!({
                thing.id_name: thing.id,
                "why": refusal.to_string(),
            })),
        }
    }
    let note = if prepared.is_empty() {
        "Nothing was prepared: left_out says why for each."
    } else {
        "Prepared. Nothing is said in the language until a person approves them on the dashboard, one by one or the batch together."
    };
    Ok(json!({
        "language": language,
        "batch_id": (!prepared.is_empty()).then_some(batch_id),
        "status": "waiting",
        "prepared": prepared,
        "left_out": left_out,
        "note": note,
    }))
}
