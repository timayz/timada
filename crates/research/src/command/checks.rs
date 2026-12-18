//! What an agent of the owner's suggests for the checks a study's owner
//! makes by hand: brands to drop, how many products the supplier has, who
//! holds the first results. A study belongs to a user and to no shop, so
//! the suggestion waits on the study itself, where its owner reads it,
//! takes it or dismisses it. Nothing of it counts before.

use evento::Executor;

use crate::aggregator::{ChecksDismissed, ChecksSuggested, ChecksTaken, InputsSet, SuggestedSite};
use crate::error::ResearchError;
use crate::value_object::{
    MAX_SUGGESTED_SITES, MAX_SUGGESTION_REASON_LEN, MAX_SUGGESTION_SOURCE_LEN, normalize_domain,
    normalize_words,
};

use super::inputs::room_for_a_change;
use super::{Command, Step};
use crate::aggregator::{SaleDismissed, SaleSuggested, SaleTaken};
use crate::score::Sale;

/// A suggestion for a study's typical sale.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SuggestSale {
    pub sale: Sale,
    /// Why, for the owner.
    pub reason: String,
    /// What suggests it.
    pub source: String,
}

/// A suggestion for a study's hand checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SuggestChecks {
    /// Brands whose keywords to drop, beside the ones the owner listed.
    pub brands: Vec<String>,
    pub supplier_products: Option<u32>,
    /// Each site of the first results with whether it is a specialist
    /// shop of the niche.
    pub sites: Vec<(String, bool)>,
    /// Why, for the owner.
    pub reason: String,
    /// What suggests it.
    pub source: String,
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Records a suggestion on a study of the actor's, in place of one that
    /// still waited. Nothing of it counts until the owner takes it.
    pub async fn suggest_checks(
        &self,
        actor_user_id: &str,
        study_id: &str,
        input: SuggestChecks,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        let brands = normalize_words(&input.brands)?;
        if input.sites.len() > MAX_SUGGESTED_SITES {
            return Err(ResearchError::TooManySites);
        }
        let mut sites: Vec<SuggestedSite> = Vec::with_capacity(input.sites.len());
        for (domain, specialist) in &input.sites {
            let domain = normalize_domain(domain)?;
            // The last word on a site given twice stands.
            sites.retain(|site| site.domain != domain);
            sites.push(SuggestedSite {
                domain,
                specialist: *specialist,
            });
        }
        let reason: String = input
            .reason
            .trim()
            .chars()
            .take(MAX_SUGGESTION_REASON_LEN)
            .collect();
        let source: String = input
            .source
            .trim()
            .chars()
            .take(MAX_SUGGESTION_SOURCE_LEN)
            .collect();
        if reason.is_empty()
            || (brands.is_empty() && sites.is_empty() && input.supplier_products.is_none())
        {
            return Err(ResearchError::EmptySuggestion);
        }
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            room_for_a_change(study)?;
            write.event(&ChecksSuggested {
                brands: brands.clone(),
                supplier_products: input.supplier_products,
                sites: sites.clone(),
                reason: reason.clone(),
                source: source.clone(),
                suggested_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }

    /// Takes the suggestion that waits on the study: its brands join the
    /// ones the owner listed and its count of products replaces theirs, in
    /// the same write, so the study is scored from them at once. Its sites
    /// are handed to the host in the event, to mark for the owner.
    pub async fn take_checks(
        &self,
        actor_user_id: &str,
        study_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            let Some(suggested) = &study.suggested else {
                return Err(ResearchError::NothingSuggested);
            };
            room_for_a_change(study)?;
            let said = &study.inputs;
            let mut brands = said.brands.clone();
            brands.extend(suggested.brands.iter().cloned());
            let brands = normalize_words(&brands)?;
            let supplier_products = suggested.supplier_products.or(said.supplier_products);
            if brands != said.brands || supplier_products != said.supplier_products {
                // A study nothing was said of yet has no currency: the
                // first the shop prices in, as its form starts from.
                let currency = if said.sale.currency.is_empty() {
                    timada_core::CURRENCIES[0].to_owned()
                } else {
                    said.sale.currency.clone()
                };
                write.event(&InputsSet {
                    currency,
                    price_cents: said.sale.price_cents,
                    cost_cents: said.sale.cost_cents,
                    shipping_cents: said.sale.shipping_cents,
                    import_cents: said.sale.import_cents,
                    import_bps: said.sale.import_bps,
                    vat_bps: said.sale.vat_bps,
                    fixed_cents: said.sale.fixed_cents,
                    payment_fee_bps: said.sale.payment_fee_bps,
                    payment_fee_cents: said.sale.payment_fee_cents,
                    brands,
                    excluded_words: said.excluded_words.clone(),
                    supplier_products,
                    usd_micros: said.usd_micros,
                    set_by: actor_user_id.to_owned(),
                });
            }
            write.event(&ChecksTaken {
                sites: suggested.sites.clone(),
                taken_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }

    /// Dismisses the suggestion that waits on the study; none waiting is a
    /// no-op.
    pub async fn dismiss_checks(
        &self,
        actor_user_id: &str,
        study_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            if study.suggested.is_none() {
                return Ok(Step::Leave(()));
            }
            write.event(&ChecksDismissed {
                dismissed_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Records a sale suggested for a study of the actor's, in place of
    /// one that still waited. Nothing of it counts until the owner takes
    /// it. It must say a price and what the supplier charges: a sale
    /// without both works nothing out.
    pub async fn suggest_sale(
        &self,
        actor_user_id: &str,
        study_id: &str,
        input: SuggestSale,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        let currency = input.sale.currency.trim().to_ascii_uppercase();
        if !timada_core::CURRENCIES.contains(&currency.as_str()) {
            return Err(ResearchError::InvalidCurrency);
        }
        let sale = &input.sale;
        if sale.vat_bps > timada_catalog::MAX_FEE_BPS
            || sale.payment_fee_bps > timada_catalog::MAX_FEE_BPS
        {
            return Err(ResearchError::InvalidRate);
        }
        if sale.import_bps > timada_catalog::MAX_IMPORT_BPS {
            return Err(ResearchError::InvalidImportShare);
        }
        let reason: String = input
            .reason
            .trim()
            .chars()
            .take(MAX_SUGGESTION_REASON_LEN)
            .collect();
        let source: String = input
            .source
            .trim()
            .chars()
            .take(MAX_SUGGESTION_SOURCE_LEN)
            .collect();
        if reason.is_empty() || sale.price_cents.is_none() || sale.cost_cents.is_none() {
            return Err(ResearchError::EmptySuggestion);
        }
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            room_for_a_change(study)?;
            write.event(&SaleSuggested {
                currency: currency.clone(),
                price_cents: sale.price_cents,
                cost_cents: sale.cost_cents,
                shipping_cents: sale.shipping_cents,
                import_cents: sale.import_cents,
                import_bps: sale.import_bps,
                vat_bps: sale.vat_bps,
                fixed_cents: sale.fixed_cents,
                payment_fee_bps: sale.payment_fee_bps,
                payment_fee_cents: sale.payment_fee_cents,
                reason: reason.clone(),
                source: source.clone(),
                suggested_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }

    /// Takes the sale that waits on the study: it replaces the one the
    /// owner said, in the same write, so the study is scored from it at
    /// once. The brands, the excluded words and the count of products stay
    /// as they are. `usd_micros` is what one unit of its currency is worth
    /// today, when the caller knows.
    pub async fn take_sale(
        &self,
        actor_user_id: &str,
        study_id: &str,
        usd_micros: Option<u64>,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        let usd_micros = usd_micros.filter(|rate| *rate > 0);
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            let Some(suggested) = &study.suggested_sale else {
                return Err(ResearchError::NothingSuggested);
            };
            room_for_a_change(study)?;
            let said = &study.inputs;
            let sale = &suggested.sale;
            // The rate kept goes with the currency it was read for.
            let usd_micros = usd_micros.or(said
                .usd_micros
                .filter(|_| said.sale.currency == sale.currency));
            write.event(&InputsSet {
                currency: sale.currency.clone(),
                price_cents: sale.price_cents,
                cost_cents: sale.cost_cents,
                shipping_cents: sale.shipping_cents,
                import_cents: sale.import_cents,
                import_bps: sale.import_bps,
                vat_bps: sale.vat_bps,
                fixed_cents: sale.fixed_cents,
                payment_fee_bps: sale.payment_fee_bps,
                payment_fee_cents: sale.payment_fee_cents,
                brands: said.brands.clone(),
                excluded_words: said.excluded_words.clone(),
                supplier_products: said.supplier_products,
                usd_micros,
                set_by: actor_user_id.to_owned(),
            });
            write.event(&SaleTaken {
                taken_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }

    /// Dismisses the sale that waits on the study; none waiting is a
    /// no-op.
    pub async fn dismiss_sale(
        &self,
        actor_user_id: &str,
        study_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            if study.suggested_sale.is_none() {
                return Ok(Step::Leave(()));
            }
            write.event(&SaleDismissed {
                dismissed_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }
}
