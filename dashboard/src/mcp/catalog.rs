//! Where a product or a category sits, and whether it stays: the category
//! a product moves to, the category above a category, the questions its
//! page answers, whether campaigns show its products, and taking a
//! product, some of its variants or a category out of the shop.
//!
//! Each is a field of the proposal about the product or the category, so
//! it is approved, edited and found out of date as a name or a price is.
//! A proposal names a category by its id, as the shop does; what it is
//! called is said beside the change, as a fact, for the person who reads
//! it.

use serde_json::Value;
use timada_catalog::CategoryQuestion;
use timada_proposals::{
    ADS_KEPT_OUT, ADS_SHOWN, FIELD_ADS, FIELD_CATEGORIES, FIELD_PARENT, FIELD_QUESTIONS,
    FIELD_REMOVED, KIND_CATEGORY, KIND_PRODUCT, VARIANT_REMOVED, YES, variant_field,
};

use super::tools::{is_given, needed, text};
use super::{Caller, Refused};
use crate::proposals::{Draft, TOP_LEVEL};
use crate::ui::translations::questions_text;

/// What the arguments of a call say of where its subject sits: the fields
/// they change, and what a person reads beside them.
#[derive(Default)]
pub struct Placed {
    pub values: Vec<(String, String)>,
    pub facts: Vec<(String, String)>,
}

/// What the shop calls the category `category_id`; `None` when it holds
/// none by that id, which preparing the proposal then refuses.
pub async fn category_name(
    caller: &Caller<'_>,
    tenant_id: &str,
    category_id: &str,
) -> anyhow::Result<Option<String>> {
    Ok(
        timada_catalog::Command::new(caller.store.clone(), tenant_id)
            .load_category(category_id.trim())
            .await?
            .map(|category| category.name),
    )
}

/// The category a product moves to, when the call names one.
pub async fn product_place(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Placed, Refused> {
    let mut placed = Placed::default();
    if let Some(category_id) = text(arguments, "category_id") {
        placed
            .values
            .push((FIELD_CATEGORIES.to_owned(), category_id.to_owned()));
        if let Some(name) = category_name(caller, tenant_id, category_id).await? {
            placed.facts.push(("Moves to".to_owned(), name));
        }
    }
    Ok(placed)
}

/// The questions a call gives for a category's page, as the field of a
/// proposal keeps them; `None` when it gives none.
pub fn questions_given(arguments: &Value) -> Result<Option<String>, Refused> {
    if !is_given(arguments, "questions") {
        return Ok(None);
    }
    let asked = arguments["questions"].as_array().and_then(|list| {
        list.iter()
            .map(|entry| {
                Some(CategoryQuestion {
                    question: text(entry, "question")?.to_owned(),
                    answer: text(entry, "answer")?.to_owned(),
                })
            })
            .collect::<Option<Vec<_>>>()
    });
    match asked {
        Some(asked) => Ok(Some(questions_text(&asked))),
        None => Err(Refused::Arguments(
            "« questions » is a list, each entry with a « question » and its « answer »."
                .to_owned(),
        )),
    }
}

/// The category a category moves under, the questions its page answers
/// and whether campaigns show its products, for those the call gives.
pub async fn category_place(
    caller: &Caller<'_>,
    tenant_id: &str,
    category_id: &str,
    arguments: &Value,
) -> Result<Placed, Refused> {
    let mut placed = Placed::default();
    if is_given(arguments, "parent_id") {
        let Some(parent_id) = text(arguments, "parent_id").map(str::trim) else {
            return Err(Refused::Arguments(
                "« parent_id » is a category's id, or empty for the top level.".to_owned(),
            ));
        };
        if parent_id == category_id {
            return Err(Refused::Tool(
                "A category does not go under itself.".to_owned(),
            ));
        }
        placed
            .values
            .push((FIELD_PARENT.to_owned(), parent_id.to_owned()));
        let above = match parent_id {
            "" => Some(TOP_LEVEL.to_owned()),
            parent_id => category_name(caller, tenant_id, parent_id).await?,
        };
        if let Some(above) = above {
            placed.facts.push(("Moves under".to_owned(), above));
        }
    }
    if let Some(questions) = questions_given(arguments)? {
        placed.values.push((FIELD_QUESTIONS.to_owned(), questions));
    }
    if is_given(arguments, "kept_out_of_ads") {
        let Some(kept_out) = arguments["kept_out_of_ads"].as_bool() else {
            return Err(Refused::Arguments(
                "« kept_out_of_ads » is true or false.".to_owned(),
            ));
        };
        let ads = if kept_out { ADS_KEPT_OUT } else { ADS_SHOWN };
        placed.values.push((FIELD_ADS.to_owned(), ads.to_owned()));
    }
    Ok(placed)
}

/// The proposal that retires a category, and how many products are filed
/// under it. Refused while live categories sit under it, as its own page
/// refuses to archive it.
pub async fn category_removal(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<(Draft, i64), Refused> {
    let category_id = needed(arguments, "category_id")?;
    let below = timada_catalog::live_child_count(caller.db, tenant_id, category_id).await?;
    if below > 0 {
        return Err(Refused::Tool(format!(
            "Not prepared: {below} live categories sit under it. Move them (propose_category_change with parent_id) or retire them first."
        )));
    }
    let products = timada_catalog::categories_of_tenant(caller.db, tenant_id)
        .await?
        .iter()
        .find(|category| category.id == category_id)
        .map_or(0, |category| category.product_count);
    let warnings = match products {
        0 => Vec::new(),
        products => vec![format!(
            "{products} products are filed under it. They stay in the shop, filed under a category that is gone: move them first."
        )],
    };
    let draft = Draft {
        kind: KIND_CATEGORY.to_owned(),
        subject_id: category_id.to_owned(),
        values: vec![(FIELD_REMOVED.to_owned(), YES.to_owned())],
        reason: needed(arguments, "reason")?.to_owned(),
        warnings,
        ..Draft::default()
    };
    Ok((draft, products))
}

/// The proposal that archives a product, or removes the variants of it
/// the call names.
pub async fn product_removal(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let product_id = needed(arguments, "product_id")?;
    let reason = needed(arguments, "reason")?.to_owned();
    let Some(product) = timada_catalog::Command::new(caller.store.clone(), tenant_id)
        .load_product(product_id)
        .await?
    else {
        return Err(Refused::Tool("No such product.".to_owned()));
    };
    let mut draft = Draft {
        kind: KIND_PRODUCT.to_owned(),
        subject_id: product_id.to_owned(),
        reason,
        ..Draft::default()
    };
    if !is_given(arguments, "variant_ids") {
        draft.values = vec![(FIELD_REMOVED.to_owned(), YES.to_owned())];
        draft
            .facts
            .push(("It is".to_owned(), product.status.as_str().to_owned()));
        return Ok(draft);
    }
    let named = arguments["variant_ids"].as_array().and_then(|list| {
        list.iter()
            .map(|id| id.as_str().map(str::trim))
            .collect::<Option<Vec<_>>>()
    });
    let Some(mut named) = named.filter(|named| !named.is_empty()) else {
        return Err(Refused::Arguments(
            "« variant_ids » is a list of variants' ids, one at least.".to_owned(),
        ));
    };
    named.sort_unstable();
    named.dedup();
    let currency = product.currency().unwrap_or_default();
    let mut removed = Vec::with_capacity(named.len());
    for variant_id in &named {
        let Some(variant) = product.variant(variant_id) else {
            return Err(Refused::Tool(format!(
                "Not prepared: the product has no variant « {variant_id} »."
            )));
        };
        let price = timada_core::format_amount(variant.price.amount_cents);
        removed.push(match product.variant_label(variant) {
            Some(label) => format!("{label}, {price} {currency}"),
            None => format!("{price} {currency}"),
        });
        draft
            .values
            .push((variant_field(variant_id), VARIANT_REMOVED.to_owned()));
    }
    let kept = product.variants.len() - named.len();
    if kept == 0 {
        return Err(Refused::Tool(
            "Not prepared: that is every variant of the product, which would leave nothing to sell. Leave variant_ids out to remove the product."
                .to_owned(),
        ));
    }
    draft
        .facts
        .push(("Variants removed".to_owned(), removed.join(" · ")));
    draft
        .facts
        .push(("Variants it keeps".to_owned(), kept.to_string()));
    Ok(draft)
}
