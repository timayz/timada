//! The languages a shop's storefront is read in.

use evento::{Executor, ProjectionAggregate, WriteError, metadata::Event};
use timada_core::languages::{
    country_of, is_country_language, is_language, is_wording, language_of, language_rank,
    wording_rank,
};

use crate::aggregator::{CountriesSet, LanguageCountries, LanguagesSet};
use crate::error::PageError;
use crate::value_object::{
    MAX_LANGUAGE_COUNTRIES, MAX_OTHER_LANGUAGES, language_countries_id, languages_id,
};

/// How many times opening a language is tried again when another change of
/// the list is written first.
const MAX_OPEN_ATTEMPTS: usize = 5;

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

    /// The languages a visitor in `country` (two letters, upper case) has
    /// an address in beside the main one, in the list's order: the others,
    /// and the language of each wording that is for that very country. A
    /// language worded for other countries only (`en-gb` without `en`) has
    /// no address for this one: `/en/…` is not there, and `/en-gb/…` is
    /// the United Kingdom's.
    pub fn spoken_for(&self, country: &str) -> Vec<String> {
        let mut spoken = self.others.clone();
        for code in &self.countries {
            let language = language_of(code);
            if country_of(code).as_deref() == Some(country)
                && language != self.main
                && !spoken.iter().any(|known| known == language)
            {
                spoken.push(language.to_owned());
            }
        }
        spoken.sort_by_key(|code| language_rank(code));
        spoken
    }

    /// Whether a visitor in `country` has an address in `language`: the
    /// main one, or one of [`spoken_for`](Self::spoken_for).
    pub fn addresses(&self, language: &str, country: &str) -> bool {
        self.main == language
            || self
                .spoken_for(country)
                .iter()
                .any(|spoken| spoken == language)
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
/// it. The ones worded for a country are beside it
/// ([`LanguageCountriesState`]).
#[evento::projection(id = id, name = "timada-pages/LanguagesState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct LanguagesState {
    pub id: String,
    pub main: String,
    pub others: Vec<String>,
}

pub fn languages_projection<E: Executor>() -> evento::Projection<E, LanguagesState> {
    languages_reading().strict()
}

/// [`languages_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn languages_reading<E: Executor>() -> evento::Projection<E, LanguagesState> {
    evento::Projection::new::<crate::aggregator::Languages>().handler(on_languages_set())
}

/// The write model of the languages the shop is worded in for one country,
/// and what a storefront copies of it.
#[evento::projection(id = id, name = "timada-pages/LanguageCountriesState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct LanguageCountriesState {
    pub id: String,
    pub countries: Vec<String>,
}

pub fn language_countries_projection<E: Executor>() -> evento::Projection<E, LanguageCountriesState>
{
    language_countries_reading().strict()
}

/// [`language_countries_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn language_countries_reading<E: Executor>() -> evento::Projection<E, LanguageCountriesState> {
    evento::Projection::new::<LanguageCountries>().handler(on_countries_set())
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
    state: &mut LanguageCountriesState,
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

    async fn load_language_countries_state(
        &self,
    ) -> anyhow::Result<Option<LanguageCountriesState>> {
        language_countries_projection()
            .load(language_countries_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The languages the storefront is read in; `None` while the shop never
    /// set them, which leaves it in its storefront's own language.
    pub async fn languages(&self) -> anyhow::Result<Option<ShopLanguages>> {
        let Some(state) = self.load_languages_state().await? else {
            return Ok(None);
        };
        let countries = self.load_language_countries_state().await?;
        Ok(Some(ShopLanguages {
            main: state.main,
            others: state.others,
            countries: countries.map(|state| state.countries).unwrap_or_default(),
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
        // The languages first: a shop has countries only once it has
        // languages. Each write is its own, on its own stream, and the same
        // call again finishes what a failure left undone.
        if !same_languages {
            let mut write = match &state {
                Some(state) => state.write()?,
                None => {
                    let mut write = evento::append(languages_id());
                    write.original_version(0);
                    write
                }
            };
            write
                .routing_key_opt(routing_key.clone())
                .event(&LanguagesSet {
                    main,
                    others: wanted,
                    set_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await?;
        }
        let worded = self.load_language_countries_state().await?;
        let same_countries = match &worded {
            Some(worded) => worded.countries == countries,
            None => countries.is_empty(),
        };
        if !same_countries {
            let mut write = match &worded {
                Some(worded) => worded.write()?,
                None => {
                    let mut write = evento::append(language_countries_id());
                    write.original_version(0);
                    write
                }
            };
            write
                .routing_key_opt(routing_key)
                .event(&CountriesSet {
                    countries,
                    set_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await?;
        }
        Ok(())
    }

    /// Opens one more language beside the ones the storefront is read in
    /// already, or one worded for a country (`en-gb`), whatever else of
    /// the list changes meanwhile: it is added to the list as it is when
    /// it is written, never to one read before. One it is read in already
    /// is a no-op. A shop that said no language yet has no main one to
    /// open another beside ([`PageError::InvalidLanguage`]).
    pub async fn open_language(
        &self,
        actor: &str,
        language: &str,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let language = normalize_wording(language)?;
        for _ in 0..MAX_OPEN_ATTEMPTS {
            let Some(state) = self.load_languages_state().await? else {
                return Err(PageError::InvalidLanguage);
            };
            if state.main == language {
                return Ok(());
            }
            let written = if is_country_language(&language) {
                let worded = self.load_language_countries_state().await?;
                let mut countries = worded
                    .as_ref()
                    .map(|worded| worded.countries.clone())
                    .unwrap_or_default();
                if countries.contains(&language) {
                    return Ok(());
                }
                if countries.len() >= MAX_LANGUAGE_COUNTRIES {
                    return Err(PageError::TooManyLanguageCountries);
                }
                countries.push(language.clone());
                countries.sort_by_key(|code| wording_rank(code));
                let mut write = match &worded {
                    Some(worded) => worded.write()?,
                    None => {
                        let mut write = evento::append(language_countries_id());
                        write.original_version(0);
                        write
                    }
                };
                write
                    .routing_key_opt(routing_key.clone())
                    .event(&CountriesSet {
                        countries,
                        set_by: actor.to_owned(),
                    })
                    .tenant(&self.tenant)
                    .commit(&self.executor)
                    .await
            } else {
                let mut others = state.others.clone();
                if others.contains(&language) {
                    return Ok(());
                }
                if others.len() >= MAX_OTHER_LANGUAGES {
                    return Err(PageError::TooManyLanguages);
                }
                others.push(language.clone());
                others.sort_by_key(|code| language_rank(code));
                state
                    .write()?
                    .routing_key_opt(routing_key.clone())
                    .event(&LanguagesSet {
                        main: state.main.clone(),
                        others,
                        set_by: actor.to_owned(),
                    })
                    .tenant(&self.tenant)
                    .commit(&self.executor)
                    .await
            };
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }
}
