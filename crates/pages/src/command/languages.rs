//! The languages a shop's storefront is read in.

use evento::{Executor, ProjectionAggregate, metadata::Event};
use timada_core::languages::{
    is_country_language, is_language, is_wording, language_of, language_rank, wording_rank,
};

use crate::aggregator::{CountriesSet, LanguagesSet};
use crate::error::PageError;
use crate::value_object::{MAX_LANGUAGE_COUNTRIES, MAX_OTHER_LANGUAGES, languages_id};

/// The languages a storefront is read in, as ISO 639-1 codes from
/// [`LANGUAGES`](timada_core::languages::LANGUAGES), and the ones it is
/// worded in for one country (`en-gb`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShopLanguages {
    /// The one the products, the categories, the pages and the articles
    /// are written in on their own streams.
    pub main: String,
    /// The ones they are translated into, in the list's order; never
    /// `main`.
    pub others: Vec<String>,
    /// The languages worded for a country, as `en-gb`, by language then
    /// country. One may be of the main language (`fr-be` beside `fr`), or
    /// of a language the shop is not read in alone (`en-gb` and `en-us`
    /// without `en`).
    pub countries: Vec<String>,
}

impl ShopLanguages {
    /// Whether the storefront is read in `language`: alone, or for a
    /// country at least. `en-gb` asks for that very wording.
    pub fn has(&self, language: &str) -> bool {
        self.main == language
            || self.others.iter().any(|other| other == language)
            || self
                .countries
                .iter()
                .any(|code| code == language || language_of(code) == language)
    }

    /// The languages a visitor reads the shop in beside the main one,
    /// each once, in the list's order: the others, and the language of
    /// each country's wording.
    pub fn spoken(&self) -> Vec<String> {
        let mut spoken = self.others.clone();
        for code in &self.countries {
            let language = language_of(code);
            if language != self.main && !spoken.iter().any(|known| known == language) {
                spoken.push(language.to_owned());
            }
        }
        spoken.sort_by_key(|code| language_rank(code));
        spoken
    }

    /// Everything a translation may be written in for this shop, by
    /// language then country: [`spoken`](Self::spoken), where the wording
    /// a language's countries share is kept even when the shop has no
    /// address in that language alone, and each country's own.
    pub fn worded(&self) -> Vec<String> {
        let mut worded = self.spoken();
        worded.extend(self.countries.iter().cloned());
        worded.sort_by_key(|code| wording_rank(code));
        worded
    }

    /// What the storefront has addresses under a prefix for, by language
    /// then country: the other languages and the countries' wordings.
    pub fn addressed(&self) -> Vec<String> {
        let mut addressed = self.others.clone();
        addressed.extend(self.countries.iter().cloned());
        addressed.sort_by_key(|code| wording_rank(code));
        addressed
    }
}

/// The write model of the shop's languages, and what a storefront copies of
/// it.
#[evento::projection(id = id, name = "timada-pages/LanguagesState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct LanguagesState {
    pub id: String,
    pub main: String,
    pub others: Vec<String>,
    pub countries: Vec<String>,
}

pub fn languages_projection<E: Executor>() -> evento::Projection<E, LanguagesState> {
    evento::Projection::new::<crate::aggregator::Languages>()
        .handler(on_languages_set())
        .handler(on_countries_set())
        .strict()
}

#[evento::handler]
async fn on_languages_set(
    event: Event<LanguagesSet>,
    state: &mut LanguagesState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.main = event.data.main.clone();
    state.others = event.data.others.clone();
    Ok(())
}

#[evento::handler]
async fn on_countries_set(
    event: Event<CountriesSet>,
    state: &mut LanguagesState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.countries = event.data.countries.clone();
    Ok(())
}

/// A language code from the list, lowercased; `InvalidLanguage` for any
/// other.
pub fn normalize_language(code: &str) -> Result<String, PageError> {
    let code = code.trim().to_ascii_lowercase();
    if is_language(&code) {
        Ok(code)
    } else {
        Err(PageError::InvalidLanguage)
    }
}

/// What a text may be worded in, lowercased: a language of the list, or
/// one for a country (`en-gb`); `InvalidLanguage` for anything else.
pub fn normalize_wording(code: &str) -> Result<String, PageError> {
    let code = code.trim().to_ascii_lowercase();
    if is_wording(&code) {
        Ok(code)
    } else {
        Err(PageError::InvalidLanguage)
    }
}

impl<E: Executor> super::Command<E> {
    async fn load_languages_state(&self) -> anyhow::Result<Option<LanguagesState>> {
        languages_projection()
            .load(languages_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The languages the storefront is read in; `None` while the shop never
    /// set them, which leaves it in its storefront's own language.
    pub async fn languages(&self) -> anyhow::Result<Option<ShopLanguages>> {
        Ok(self
            .load_languages_state()
            .await?
            .map(|state| ShopLanguages {
                main: state.main,
                others: state.others,
                countries: state.countries,
            }))
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Sets the languages the storefront is read in: the main one, and the
    /// others in the list's order, the main one and repeats among them
    /// dropped, [`MAX_OTHER_LANGUAGES`] at most. `others` may also name a
    /// language worded for a country (`en-gb`), of any language, the main
    /// one included, [`MAX_LANGUAGE_COUNTRIES`] at most: each is one more
    /// set of addresses. A language taken off keeps its translations, out
    /// of use, for the day it comes back. The same languages are a no-op.
    pub async fn set_languages(
        &self,
        actor: &str,
        main: &str,
        others: &[String],
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let main = normalize_language(main)?;
        let mut wanted: Vec<String> = Vec::new();
        let mut countries: Vec<String> = Vec::new();
        for other in others {
            let other = normalize_wording(other)?;
            let list = if is_country_language(&other) {
                &mut countries
            } else {
                &mut wanted
            };
            if other != main && !list.contains(&other) {
                list.push(other);
            }
        }
        if wanted.len() > MAX_OTHER_LANGUAGES {
            return Err(PageError::TooManyLanguages);
        }
        if countries.len() > MAX_LANGUAGE_COUNTRIES {
            return Err(PageError::TooManyLanguageCountries);
        }
        wanted.sort_by_key(|code| language_rank(code));
        countries.sort_by_key(|code| wording_rank(code));
        let state = self.load_languages_state().await?;
        let same_languages = state
            .as_ref()
            .is_some_and(|state| state.main == main && state.others == wanted);
        let same_countries = match &state {
            Some(state) => state.countries == countries,
            None => countries.is_empty(),
        };
        if same_languages && same_countries {
            return Ok(());
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(languages_id());
                write.original_version(0);
                write
            }
        };
        let mut write = write.routing_key_opt(routing_key);
        if !same_languages {
            write = write.event(&LanguagesSet {
                main,
                others: wanted,
                set_by: actor.to_owned(),
            });
        }
        if !same_countries {
            write = write.event(&CountriesSet {
                countries,
                set_by: actor.to_owned(),
            });
        }
        write.tenant(&self.tenant).commit(&self.executor).await?;
        Ok(())
    }
}
