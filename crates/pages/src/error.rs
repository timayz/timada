use evento::WriteError;

use crate::value_object::{
    MAX_ANNOUNCEMENT_LEN, MAX_ANNOUNCEMENTS, MAX_BODY_LEN, MAX_IMAGES_PER_PAGE,
    MAX_LANGUAGE_COUNTRIES, MAX_META_DESCRIPTION_LEN, MAX_META_TITLE_LEN, MAX_OTHER_LANGUAGES,
    MAX_POPUP_DELAY_SECS, MAX_POPUP_TEXT_LEN, MAX_POPUP_TITLE_LEN, MAX_REDIRECT_PATH_LEN,
    MAX_REDIRECTS, MAX_SUMMARY_LEN, MAX_TITLE_LEN,
};

#[derive(Debug, thiserror::Error)]
pub enum PageError {
    #[error("a title is 1 to {MAX_TITLE_LEN} characters")]
    InvalidTitle,
    #[error("a page is at most {MAX_BODY_LEN} characters")]
    InvalidBody,
    #[error(
        "the search engines' title is at most {MAX_META_TITLE_LEN} characters, the description {MAX_META_DESCRIPTION_LEN}"
    )]
    InvalidSeo,
    #[error("a slug is 2 to 64 lowercase letters, digits or dashes")]
    InvalidSlug,
    #[error("another page has this slug")]
    SlugTaken,
    #[error("a page carries at most {MAX_IMAGES_PER_PAGE} pictures")]
    TooManyImages,
    #[error("a page takes JPEG, PNG, WebP or GIF pictures")]
    UnsupportedImage,
    /// Unknown, or deleted.
    #[error("page not found")]
    NotFound,
    #[error("picture not found")]
    ImageNotFound,
    #[error("a summary is at most {MAX_SUMMARY_LEN} characters")]
    InvalidSummary,
    #[error("an article is dated today or before")]
    InvalidArticleDate,
    #[error("another article has this slug")]
    ArticleSlugTaken,
    /// Unknown, or deleted.
    #[error("article not found")]
    ArticleNotFound,
    #[error("an announcement is 1 to {MAX_ANNOUNCEMENT_LEN} characters")]
    InvalidAnnouncement,
    #[error("an announcement links at most once, to a page of the shop or an https address")]
    InvalidAnnouncementLink,
    #[error("an announcement ends after it starts")]
    InvalidAnnouncementWindow,
    #[error("the bar holds at most {MAX_ANNOUNCEMENTS} announcements")]
    TooManyAnnouncements,
    #[error("announcement not found")]
    AnnouncementNotFound,
    #[error(
        "a redirect goes from an old path (/…, no query) to a path of the shop, each at most {MAX_REDIRECT_PATH_LEN} characters"
    )]
    InvalidRedirect,
    #[error("this old path already redirects")]
    RedirectExists,
    #[error("a redirect cannot lead to another redirect")]
    RedirectChain,
    #[error("a shop keeps at most {MAX_REDIRECTS} redirects")]
    TooManyRedirects,
    #[error("redirect not found")]
    RedirectNotFound,
    #[error("a Google tag id is G-… or GT-… for Analytics and AW-… for Google Ads")]
    InvalidGoogleTagId,
    #[error("a conversion label is letters, digits, dashes and underscores")]
    InvalidConversionLabel,
    #[error("conversion labels and enhanced conversions need the Google Ads id")]
    GoogleAdsIdMissing,
    #[error("a Meta pixel id is 5 to 20 digits")]
    InvalidMetaPixelId,
    #[error("the Conversions API token needs the pixel it belongs to")]
    MetaPixelMissing,
    #[error(
        "a pop-up shown has a title of 1 to {MAX_POPUP_TITLE_LEN} characters, a text of at most {MAX_POPUP_TEXT_LEN} and opens within {MAX_POPUP_DELAY_SECS} seconds"
    )]
    InvalidPopup,
    #[error("a language is one of the list")]
    InvalidLanguage,
    #[error("a storefront is read in at most {MAX_OTHER_LANGUAGES} languages beside its main one")]
    TooManyLanguages,
    #[error("a storefront is worded for a country at most {MAX_LANGUAGE_COUNTRIES} times")]
    TooManyLanguageCountries,
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl PageError {
    /// Whether the failure is the store's rather than the request's: a write
    /// it is not taking for the moment, a write that kept losing to another
    /// on the same stream, a read that failed. A saga fails its pass on
    /// these, and on these only (see `timada_core::is_store_write_fault`).
    pub fn is_store_fault(&self) -> bool {
        match self {
            Self::Write(err) => timada_core::is_store_write_fault(err),
            Self::Other(_) => true,
            _ => false,
        }
    }

    /// Whether the message can be shown to the person who made the request
    /// (as opposed to an infrastructure failure).
    pub fn is_user_facing(&self) -> bool {
        match self {
            // A write the store is not taking right now is told to the person.
            Self::Write(err) => timada_core::write_refusal(err).is_some(),
            Self::Other(_) => false,
            _ => true,
        }
    }

    /// A stable code for the refusal, for a page to carry in a URL and word
    /// in its own language; `None` for an infrastructure failure.
    pub fn code(&self) -> Option<&'static str> {
        Some(match self {
            Self::InvalidTitle => "page_invalid_title",
            Self::InvalidBody => "page_invalid_body",
            Self::InvalidSeo => "page_invalid_seo",
            Self::InvalidSlug => "page_invalid_slug",
            Self::SlugTaken => "page_slug_taken",
            Self::TooManyImages => "page_too_many_images",
            Self::UnsupportedImage => "unsupported_image",
            Self::NotFound => "page_not_found",
            Self::ImageNotFound => "page_image_not_found",
            Self::InvalidSummary => "article_invalid_summary",
            Self::InvalidArticleDate => "article_invalid_date",
            Self::ArticleSlugTaken => "article_slug_taken",
            Self::ArticleNotFound => "article_not_found",
            Self::InvalidAnnouncement => "announcement_invalid",
            Self::InvalidAnnouncementLink => "announcement_invalid_link",
            Self::InvalidAnnouncementWindow => "announcement_invalid_window",
            Self::TooManyAnnouncements => "too_many_announcements",
            Self::AnnouncementNotFound => "announcement_not_found",
            Self::InvalidRedirect => "redirect_invalid",
            Self::RedirectExists => "redirect_exists",
            Self::RedirectChain => "redirect_chain",
            Self::TooManyRedirects => "too_many_redirects",
            Self::RedirectNotFound => "redirect_not_found",
            Self::InvalidGoogleTagId => "google_tag_invalid_id",
            Self::InvalidConversionLabel => "google_tag_invalid_label",
            Self::GoogleAdsIdMissing => "google_ads_id_missing",
            Self::InvalidMetaPixelId => "meta_pixel_invalid_id",
            Self::MetaPixelMissing => "meta_pixel_missing",
            Self::InvalidPopup => "newsletter_popup_invalid",
            Self::InvalidLanguage => "language_invalid",
            Self::TooManyLanguages => "too_many_languages",
            Self::TooManyLanguageCountries => "too_many_language_countries",
            Self::Write(err) => return timada_core::write_refusal(err),
            Self::Other(_) => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_the_store_did_not_take_is_the_stores_fault() {
        let away = PageError::Write(WriteError::Unavailable(anyhow::anyhow!("paused")));
        // Told to a person, and tried again by a saga.
        assert!(away.is_user_facing() && away.is_store_fault());
        assert!(PageError::Write(WriteError::InvalidOriginalVersion).is_store_fault());
        assert!(!PageError::SlugTaken.is_store_fault());
    }
}
