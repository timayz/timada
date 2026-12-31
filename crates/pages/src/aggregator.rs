//! The persisted shapes. Every variant is frozen once merged (`events.lock`):
//! a change of shape is a new variant, never a changed field. Each event
//! carries who did it, so the stream is its own audit trail. No field is an
//! enum, so the lock never freezes one.

/// One page of the shop. Its id is a fresh [`new_page_id`](crate::new_page_id).
#[evento::aggregate(name = "timada-pages/Page")]
pub enum Page {
    /// Written as a draft: nobody outside the back office sees it.
    Created {
        slug: String,
        title: String,
        /// Markdown, as the merchant wrote it.
        body: String,
        created_by: String,
    },
    Edited {
        title: String,
        body: String,
        edited_by: String,
    },
    /// What search engines show for it; empty falls back to the title and
    /// the start of the body.
    SeoSet {
        meta_title: String,
        meta_description: String,
        set_by: String,
    },
    /// Moved to another slug, which [`PageSlug`] holds from then on.
    Renamed {
        slug: String,
        renamed_by: String,
    },
    Published {
        published_by: String,
    },
    /// Back to a draft.
    Unpublished {
        unpublished_by: String,
    },
    /// A picture uploaded for the body, kept in the two renditions
    /// `picture` describes ([`timada_core::Picture`]) and named in the
    /// body as `{image_id}.webp`.
    ImageAdded {
        image_id: String,
        picture: timada_core::Picture,
        added_by: String,
    },
    ImageRemoved {
        image_id: String,
        removed_by: String,
    },
    /// Gone for good: its slug is free again and its pictures deleted.
    Deleted {
        deleted_by: String,
    },
}

/// The index `slug → page`: one stream per slug, with the deterministic id
/// [`page_slug_id`](crate::page_slug_id).
#[evento::aggregate(name = "timada-pages/PageSlug")]
pub enum PageSlug {
    /// `page_version` is the version of the page the claim was made at: the
    /// page's next write moves it to the slug or fails, so a page past it
    /// has used the claim or never will.
    Claimed {
        page_id: String,
        page_version: u16,
    },
    Released,
}

/// The short messages the storefront's top bar cycles through ("-10% with
/// the code WELCOME10"): one stream per shop, with the id
/// [`announcements_id`](crate::announcements_id). Times are Unix seconds;
/// a message shows from `starts_at` (none: at once) until `ends_at` (none:
/// for as long as it is not hidden).
#[evento::aggregate(name = "timada-pages/Announcements")]
pub enum Announcements {
    /// Shown, last in the bar.
    AnnouncementAdded {
        announcement_id: String,
        /// Text with `**bold**` and at most one `[link](/path)`.
        text: String,
        starts_at: Option<u64>,
        ends_at: Option<u64>,
        added_by: String,
    },
    /// Replaces the text and the window.
    AnnouncementChanged {
        announcement_id: String,
        text: String,
        starts_at: Option<u64>,
        ends_at: Option<u64>,
        changed_by: String,
    },
    /// Kept in the back office, off the bar.
    AnnouncementHidden {
        announcement_id: String,
        hidden_by: String,
    },
    AnnouncementShown {
        announcement_id: String,
        shown_by: String,
    },
    /// Moved to `position` (0 is first) in the order the bar shows them.
    AnnouncementMoved {
        announcement_id: String,
        position: u32,
        moved_by: String,
    },
    AnnouncementRemoved {
        announcement_id: String,
        removed_by: String,
    },
}

/// The old addresses the shop still answers, each with a permanent
/// redirect to where its content is now: one stream per shop, with the id
/// [`redirects_id`](crate::redirects_id). For a shop moved from another
/// platform, whose addresses a rename here never knew.
#[evento::aggregate(name = "timada-pages/Redirects")]
pub enum Redirects {
    /// `from` is a path with no query (`/products/blue-mug`), `to` a path
    /// of the shop (`/p/blue-mug`).
    RedirectAdded {
        redirect_id: String,
        from: String,
        to: String,
        added_by: String,
    },
    RedirectRemoved {
        redirect_id: String,
        removed_by: String,
    },
}

/// How the storefront's Google tag is set up: one stream per shop, with the
/// id [`google_tag_id`](crate::google_tag_id). The storefront writes the tag
/// into its pages from it, and holds it back as the visitor's answer to the
/// cookie banner says.
#[evento::aggregate(name = "timada-pages/GoogleTag")]
pub enum GoogleTag {
    /// The settings whole, as they stand from now on; all of them empty
    /// takes the tag off the storefront.
    GoogleTagSet {
        /// `G-…` or `GT-…`.
        analytics_id: Option<String>,
        /// `AW-…`.
        ads_id: Option<String>,
        purchase_label: Option<String>,
        add_to_cart_label: Option<String>,
        begin_checkout_label: Option<String>,
        enhanced_conversions: bool,
        set_by: String,
    },
    /// What a sale is worth to Google Ads from now on: its profit
    /// (`profit`), so the shop bids on what a sale leaves it, or its total.
    /// The total until this is first written.
    GoogleSaleValueSet { profit: bool, set_by: String },
}

/// The shop's Meta pixel: one stream per shop, with the id
/// [`meta_pixel_id`](crate::meta_pixel_id). The storefront writes the pixel
/// into its pages from the pixel's id, for the visitors who allowed
/// advertising; the host sends each sale to Meta's Conversions API as well,
/// under the token, so Meta counts it even when the browser's event is lost.
#[evento::aggregate(name = "timada-pages/MetaPixel")]
pub enum MetaPixel {
    /// The pixel the storefront writes from now on; `None` takes it off,
    /// and the token with it.
    MetaPixelSet {
        /// Digits, as Meta's Events Manager shows it.
        pixel_id: Option<String>,
        set_by: String,
    },
    /// The Conversions API token of the pixel, sealed by the host before it
    /// gets here, as the payment keys are.
    ConversionsTokenSet {
        token_sealed: Vec<u8>,
        set_by: String,
    },
    /// The token was taken off: sales are told by the browser only.
    ConversionsTokenRemoved { removed_by: String },
    /// Meta refused the sale of `order_id` sent under the token (a token
    /// revoked, a pixel it does not belong to), in Meta's words. Written by
    /// the host, once per reason; the next pixel or token set clears it.
    ConversionRefused {
        order_id: String,
        reason: String,
        refused_by: String,
    },
    /// What a sale is worth to Meta from now on, from the browser and from
    /// the server alike: its profit (`profit`) or its total. The total
    /// until this is first written.
    MetaSaleValueSet { profit: bool, set_by: String },
}

/// The pop-up that invites a visitor of the storefront to its newsletter:
/// one stream per shop, with the id
/// [`newsletter_popup_id`](crate::newsletter_popup_id). The storefront shows
/// it once to a visitor, never to one who subscribed, and its form is the
/// newsletter's own: the address is confirmed by mail as from any other.
#[evento::aggregate(name = "timada-pages/NewsletterPopup")]
pub enum NewsletterPopup {
    /// The pop-up whole, as it stands from now on.
    PopupSet {
        /// Whether the storefront shows it.
        shown: bool,
        /// What it offers, in a few words ("-10 % sur votre première
        /// commande").
        title: String,
        /// A sentence or two under the title; may be empty.
        text: String,
        /// Seconds on a page before it opens.
        delay_secs: u32,
        /// Whether it also opens when the pointer leaves the page upwards,
        /// before the delay.
        on_leave: bool,
        set_by: String,
    },
}

/// What the shop tells the crawlers of AI companies in its `robots.txt`:
/// one stream per shop, with the id [`crawlers_id`](crate::crawlers_id).
/// Search engines' crawlers, and the ones an AI assistant sends to answer
/// its user, are welcome whatever it says.
#[evento::aggregate(name = "timada-pages/Crawlers")]
pub enum Crawlers {
    /// The choice whole, as it stands from now on.
    CrawlersSet {
        /// Whether the crawlers that gather pages to train AI models are
        /// asked to stay out of the whole shop.
        training_refused: bool,
        set_by: String,
    },
}

/// What the shop's short texts say in one more language: the messages of
/// its top bar and its newsletter pop-up. One stream per language, with the
/// id [`shop_wording_id`](crate::shop_wording_id). Their own streams keep
/// the main language and everything that is no wording (a message's
/// window and place, when the pop-up opens); what has no wording here is
/// read in the main language.
#[evento::aggregate(name = "timada-pages/ShopWording")]
pub enum ShopWording {
    /// A message of the bar in `language`; an empty `text` goes back to
    /// the main language's.
    AnnouncementWorded {
        language: String,
        announcement_id: String,
        text: String,
        worded_by: String,
    },
    /// The pop-up's title and the text under it in `language`; an empty
    /// one goes back to the main language's.
    PopupWorded {
        language: String,
        title: String,
        text: String,
        worded_by: String,
    },
}

/// The languages a shop's storefront is read in: one stream per shop, with
/// the id [`languages_id`](crate::languages_id). What a product, a category,
/// a page or an article says on its own stream is in the `main` one; each of
/// the `others` has its translations beside it, and falls back to the main
/// wording where it has none. A shop that never set them is read in its
/// storefront's own language and no other.
#[evento::aggregate(name = "timada-pages/Languages")]
pub enum Languages {
    /// The languages whole, as ISO 639-1 codes: `others` never names
    /// `main`, nor a language twice.
    LanguagesSet {
        main: String,
        others: Vec<String>,
        set_by: String,
    },
}

/// The languages a shop's storefront is also worded in for one country
/// (« English, United Kingdom »): one stream per shop, with the id
/// [`language_countries_id`](crate::language_countries_id). A stream of its
/// own, not one more event of [`Languages`]: a storefront built before it
/// reads that one whole, and would stop at an event it does not know.
#[evento::aggregate(name = "timada-pages/LanguageCountries")]
pub enum LanguageCountries {
    /// The list whole, each as `en-gb`
    /// ([`country_language`](timada_core::languages::country_language)),
    /// none twice. Each has its own addresses (`/en-gb/…`) and may have its
    /// own translations; what it leaves unsaid is read from its language's
    /// (`en`), whether the shop is read in that one or not, then from the
    /// main wording.
    CountriesSet {
        countries: Vec<String>,
        set_by: String,
    },
}

/// The translations' events, in their own module: the macro names an event
/// struct after its variant, and `SeoSet` and `Claimed` already belong to
/// the page above.
pub mod translation {
    /// What a page or an article says in one more language of the shop: one
    /// stream per text and language, with the deterministic id
    /// [`text_translation_id`](crate::text_translation_id). The text's own
    /// stream keeps the shop's main language, its pictures and whether it
    /// is published; what a translation leaves empty is read in the main
    /// language.
    #[evento::aggregate(name = "timada-pages/Translation")]
    pub enum Translation {
        /// The text in `language`, whole. `kind` is `page` or `article`,
        /// `subject_id` its id. `slug` is what an article's address goes by
        /// in this language, which [`TranslationSlug`] holds from then on;
        /// a page has none (the storefront decides where its pages are),
        /// and no `summary`. The body may name the pictures of the text it
        /// translates.
        Written {
            kind: String,
            subject_id: String,
            language: String,
            title: String,
            slug: String,
            summary: String,
            body: String,
            written_by: String,
        },
        /// What search engines show for it in this language; empty falls
        /// back to the translated title and text.
        SeoSet {
            meta_title: String,
            meta_description: String,
            set_by: String,
        },
        /// The translation is gone, whole: the text is read in the main
        /// language again, and its slug in this one is free.
        Dropped { dropped_by: String },
    }

    /// Whether what a translation holds is not the merchant's text yet,
    /// words that say what to write there, as a seed file's: one stream
    /// per translation, with the translation's own id
    /// ([`text_translation_id`](crate::text_translation_id)). A stream of
    /// its own, not one more event of [`Translation`]: a storefront built
    /// before it reads that one whole, and would stop at an event it does
    /// not know; and a placeholder is the back office's business, shoppers
    /// read it as it stands. A page's own text, in the shop's main
    /// language, is marked the same way, on the stream of the page's id:
    /// `version` is then the page's version at the last write of its title
    /// or body (#1119).
    #[evento::aggregate(name = "timada-pages/TranslationPlaceholder")]
    pub enum TranslationPlaceholder {
        /// `version` is the version of the translation at its last
        /// `Written` when the mark was made: the mark stands while the
        /// translation is still at that text, and falls by itself at the
        /// next `Written` or once it is dropped, with nothing more to
        /// write here.
        Marked { version: u16, marked_by: String },
    }

    /// The index `(language, slug) → article`: one stream per slug of a
    /// language, with the deterministic id
    /// [`text_translation_slug_id`](crate::text_translation_slug_id).
    #[evento::aggregate(name = "timada-pages/TranslationSlug")]
    pub enum TranslationSlug {
        /// `version` is the version of the translation the claim was made
        /// at: the translation's next write moves it to the slug or fails,
        /// so a translation past it has used the claim or never will. No
        /// release: a slug whose holder let go of it is taken over at once.
        Claimed { subject_id: String, version: u16 },
    }

    /// The languages an article slug has an entry of [`TranslationSlug`]
    /// in: one stream per slug, with the deterministic id
    /// [`slug_languages_id`](crate::slug_languages_id). The claim of a main
    /// slug reads it to find the translations that may hold the slug, in
    /// one read whatever the number of languages. A language is noted
    /// before its entry is claimed, once, and never taken back: an entry
    /// nobody holds any more is what its reader finds out.
    #[evento::aggregate(name = "timada-pages/SlugLanguages")]
    pub enum SlugLanguages {
        Noted { language: String },
    }
}

/// The blog's events, in their own module: the macro names an event struct
/// after its variant, and `Created`, `Edited`, `Renamed`… already belong to
/// the page above.
pub mod article {
    /// One article of the shop's blog. Its id is a fresh
    /// [`new_article_id`](crate::new_article_id).
    #[evento::aggregate(name = "timada-pages/Article")]
    pub enum Article {
        /// Written as a draft: nobody outside the back office sees it.
        Created {
            slug: String,
            title: String,
            /// What the blog's list and a shared link say of it, in a
            /// sentence or two; empty falls back to the start of the body.
            summary: String,
            /// Markdown, as the merchant wrote it.
            body: String,
            created_by: String,
        },
        Edited {
            title: String,
            summary: String,
            body: String,
            edited_by: String,
        },
        /// What search engines show for it; empty falls back to the title
        /// and the summary.
        SeoSet {
            meta_title: String,
            meta_description: String,
            set_by: String,
        },
        /// Moved to another slug, which [`ArticleSlug`] holds from then on.
        Renamed { slug: String, renamed_by: String },
        /// Shown on the blog. The first time dates the article, unless
        /// [`Dated`](Article::Dated) did.
        Published { published_by: String },
        /// Back to a draft; it keeps its date.
        Unpublished { unpublished_by: String },
        /// The day the article says it was published (Unix seconds), which
        /// the blog sorts by: an article brought from another blog keeps
        /// the day it first came out.
        Dated { published_at: u64, dated_by: String },
        /// A picture uploaded for the article, kept in the two renditions
        /// `picture` describes ([`timada_core::Picture`]) and named in the
        /// body as `{image_id}.webp`.
        ImageAdded {
            image_id: String,
            picture: timada_core::Picture,
            added_by: String,
        },
        /// Taken off; the cover goes with it when it was this picture.
        ImageRemoved {
            image_id: String,
            removed_by: String,
        },
        /// The picture, one of the article's own, the blog's list and a
        /// shared link show; `None` leaves the article without one.
        CoverSet {
            image_id: Option<String>,
            set_by: String,
        },
        /// Gone for good: its slug is free again and its pictures deleted.
        Deleted { deleted_by: String },
    }

    /// The index `slug → article`: one stream per slug, with the
    /// deterministic id [`article_slug_id`](crate::article_slug_id).
    #[evento::aggregate(name = "timada-pages/ArticleSlug")]
    pub enum ArticleSlug {
        /// `article_version` is the version of the article the claim was
        /// made at: its next write moves it to the slug or fails, so an
        /// article past it has used the claim or never will.
        Claimed {
            article_id: String,
            article_version: u16,
        },
        Released,
    }
}
