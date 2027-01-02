//! The vocabulary of a proposal: its kinds, their fields, its limits and
//! where it stands.

use crate::error::ProposalError;

/// A change to a product: its texts, what search engines show, a price.
pub const KIND_PRODUCT: &str = "product";
/// A change to a category: its texts and what search engines show.
pub const KIND_CATEGORY: &str = "category";
/// A category to create as a draft, under the proposal's subject (the
/// category above it; none for a top-level one).
pub const KIND_NEW_CATEGORY: &str = "new_category";
/// A bid of a campaign, an ad group or a product group.
pub const KIND_ADS_BID: &str = "ads_bid";
/// A product kept out of a campaign.
pub const KIND_ADS_EXCLUSION: &str = "ads_exclusion";
/// A search term a campaign is no longer to show for.
pub const KIND_ADS_NEGATIVE_TERM: &str = "ads_negative_term";

/// A campaign to create in the shop's Google Ads account: its subject is
/// the kind of campaign, its fields the campaign's settings.
pub const KIND_ADS_CAMPAIGN: &str = "ads_campaign";
/// Where the ad of a campaign on the shop's name, or of a Demand Gen
/// campaign, leads: its subject is the campaign's (its kind and its
/// country), its one field the address. Approved, the ad's final URL is
/// changed at Google Ads.
pub const KIND_ADS_ADDRESS: &str = "ads_address";

/// A checkout offer to create: its subject is the product one unit of
/// which it prices, its fields what the offer says.
pub const KIND_NEW_OFFER: &str = "new_offer";
/// A discount code to create: its subject is the code.
pub const KIND_NEW_DISCOUNT: &str = "new_discount";
/// An offer that exists, to stop offering.
pub const KIND_OFFER: &str = "offer";
/// A discount that exists, to stop shoppers from using.
pub const KIND_DISCOUNT: &str = "discount";

/// A supplier's item to import as a draft: its subject is the item's
/// number at the supplier, its one field the category the draft goes in.
pub const KIND_IMPORT: &str = "import";

/// The products a shopper is offered in place of goods of an order its
/// supplier cannot fill: its subject is the order and the goods
/// (`{order id}:{product id}`, with `:{variant id}` for one combination),
/// its fields the up to three choices, in the order they are offered.
pub const KIND_ORDER_REPLACEMENT: &str = "order_replacement";

/// A niche study to link to the shop, so the shop's launch path reads its
/// verdict: its subject is the study's id, its one field [`FIELD_LINK`].
pub const KIND_STUDY_LINK: &str = "study_link";
/// Whether a study is linked to the shop: [`NOT_LINKED`] or [`LINKED`].
pub const FIELD_LINK: &str = "link";
pub const LINKED: &str = "linked";
pub const NOT_LINKED: &str = "not linked";

/// The shop's name: its subject is [`SUBJECT_SHOP`], its one field
/// [`FIELD_NAME`].
pub const KIND_SHOP_NAME: &str = "shop_name";
/// The shop's return terms: its subject is [`SUBJECT_SHOP`].
pub const KIND_RETURNS: &str = "returns";
/// A way to ship to add: no subject, its fields what the method says.
pub const KIND_NEW_SHIPPING_METHOD: &str = "new_shipping_method";
/// A page to write as a draft: no subject, its fields the page's.
pub const KIND_NEW_PAGE: &str = "new_page";
/// A change to a page: its subject is the page's id.
pub const KIND_PAGE: &str = "page";
/// How the shop prices what it imports: its subject is [`SUBJECT_SHOP`],
/// its one field the rule by cost band, a line a band.
pub const KIND_PRICING_RULE: &str = "pricing_rule";
/// What a proposal about the shop itself is about.
pub const SUBJECT_SHOP: &str = "shop";
/// How the shop prices a country apart: its subject is the country's two
/// letters, its fields the market's currency, multiplier and ending. A
/// country that is no market yet is opened as one.
pub const KIND_MARKET: &str = "market";
/// What a product costs in a country the shop prices apart, typed: its
/// subject is the product then the country (`{product id}:{country}`), its
/// fields `price`, or `price:{variant id}` for each variant; an empty
/// value leaves the thing to the country's rule.
pub const KIND_COUNTRY_PRICE: &str = "country_price";
/// What a sale to a country costs the shop where that is not its usual:
/// its subject is the country's two letters, its fields the costs the
/// Costs page asks of a country, each empty for the shop's usual.
pub const KIND_COUNTRY_COSTS: &str = "country_costs";
/// What the shop tells the crawlers that gather pages to train AI models:
/// its subject is [`SUBJECT_SHOP`], its one field the choice.
pub const KIND_CRAWLERS: &str = "crawlers";
/// One more language the storefront is read in, or one worded for a
/// country (`en-gb`): its subject is the language's code, its one field
/// whether the shop is read in it.
pub const KIND_LANGUAGE: &str = "language";

/// What a product says in one of the shop's other languages: its subject
/// is the product and the language ([`translation_subject`]), its fields
/// the translation's.
pub const KIND_PRODUCT_TRANSLATION: &str = "product_translation";
/// The same for a category.
pub const KIND_CATEGORY_TRANSLATION: &str = "category_translation";
/// The same for a page.
pub const KIND_PAGE_TRANSLATION: &str = "page_translation";
/// The same for an article of the blog.
pub const KIND_ARTICLE_TRANSLATION: &str = "article_translation";
/// The kinds that word a thing in another language.
pub const TRANSLATION_KINDS: [&str; 4] = [
    KIND_PRODUCT_TRANSLATION,
    KIND_CATEGORY_TRANSLATION,
    KIND_PAGE_TRANSLATION,
    KIND_ARTICLE_TRANSLATION,
];

/// What one of the shop's other languages reads for the words its
/// products share (the names of their options, the values these take, the
/// labels and the values of their facts): its subject is the language, its
/// fields the words ([`word_field`]).
pub const KIND_WORDS: &str = "words";
/// What one of the shop's other languages calls its shipping methods: its
/// subject is the language, its fields the methods ([`method_field`]).
pub const KIND_SHIPPING_NAMES: &str = "shipping_names";

/// What the field of one shared word starts with; the word as the main
/// language writes it follows ([`word_field`]). It holds what the language
/// reads for it, empty while the shop has not worded it there.
pub const WORD_PREFIX: &str = "word:";
/// The longest word a field names: a fact's value at its longest.
pub const MAX_WORD_LEN: usize = 400;
/// What the field of one shipping method's name starts with; the method's
/// id follows ([`method_field`]).
pub const METHOD_PREFIX: &str = "method:";

/// The field of what a language reads for the word `term`.
pub fn word_field(term: &str) -> String {
    format!("{WORD_PREFIX}{}", term.trim())
}

/// The word a field words, when it is one's.
pub fn worded(field: &str) -> Option<&str> {
    field
        .strip_prefix(WORD_PREFIX)
        .filter(|term| !term.is_empty() && term.trim() == *term)
}

/// The field of what a language calls the shipping method `method_id`.
pub fn method_field(method_id: &str) -> String {
    format!("{METHOD_PREFIX}{method_id}")
}

/// The shipping method a field names, when it is one's name.
pub fn named_method(field: &str) -> Option<&str> {
    field
        .strip_prefix(METHOD_PREFIX)
        .filter(|id| !id.is_empty() && !id.contains(char::is_whitespace))
}

/// The subject of a translation's proposal: the thing, and the language
/// it is worded in.
pub fn translation_subject(thing_id: &str, language: &str) -> String {
    format!("{thing_id}:{language}")
}

/// The thing and the language a translation's proposal is about.
pub fn translated(subject_id: &str) -> Option<(&str, &str)> {
    subject_id
        .rsplit_once(':')
        .filter(|(thing_id, language)| !thing_id.is_empty() && !language.is_empty())
}

/// Every kind a proposal can be of.
pub const KINDS: [&str; 32] = [
    KIND_PRODUCT,
    KIND_CATEGORY,
    KIND_NEW_CATEGORY,
    KIND_ADS_BID,
    KIND_ADS_EXCLUSION,
    KIND_ADS_NEGATIVE_TERM,
    KIND_ADS_CAMPAIGN,
    KIND_ADS_ADDRESS,
    KIND_NEW_OFFER,
    KIND_NEW_DISCOUNT,
    KIND_OFFER,
    KIND_DISCOUNT,
    KIND_IMPORT,
    KIND_STUDY_LINK,
    KIND_SHOP_NAME,
    KIND_RETURNS,
    KIND_NEW_SHIPPING_METHOD,
    KIND_NEW_PAGE,
    KIND_PAGE,
    KIND_PRICING_RULE,
    KIND_MARKET,
    KIND_COUNTRY_PRICE,
    KIND_COUNTRY_COSTS,
    KIND_CRAWLERS,
    KIND_LANGUAGE,
    KIND_PRODUCT_TRANSLATION,
    KIND_CATEGORY_TRANSLATION,
    KIND_PAGE_TRANSLATION,
    KIND_ARTICLE_TRANSLATION,
    KIND_WORDS,
    KIND_SHIPPING_NAMES,
    KIND_ORDER_REPLACEMENT,
];

pub const FIELD_NAME: &str = "name";
pub const FIELD_DESCRIPTION: &str = "description";
/// The text below a category's products.
pub const FIELD_BODY: &str = "body";
pub const FIELD_META_TITLE: &str = "meta_title";
pub const FIELD_META_DESCRIPTION: &str = "meta_description";
/// The price of a product sold as is, as a person types it (`19.90`), in
/// the product's currency.
pub const FIELD_PRICE: &str = "price";
/// What the field of one variant's price starts with; the variant's id
/// follows ([`variant_price_field`]).
pub const VARIANT_PRICE_PREFIX: &str = "price:";
/// The price a reduction on a product sold as is is shown against, struck
/// through beside its price (`24.90`); empty for none.
pub const FIELD_COMPARE_AT: &str = "compare_at";
/// What the field of the same for one variant starts with; the variant's
/// id follows ([`variant_compare_at_field`]).
pub const VARIANT_COMPARE_AT_PREFIX: &str = "compare_at:";

/// The categories a product is filed under, by id, in the ids' order, a
/// comma and a space apart; empty for none.
pub const FIELD_CATEGORIES: &str = "categories";
/// Whether a product or a category was retired for good: [`YES`] or
/// [`NO`]. A proposal only ever takes it to [`YES`].
pub const FIELD_REMOVED: &str = "removed";
/// The category above a category, by id; empty at the top level.
pub const FIELD_PARENT: &str = "parent";
/// Whether campaigns show a category's products: [`ADS_SHOWN`] or
/// [`ADS_KEPT_OUT`].
pub const FIELD_ADS: &str = "ads";
/// The questions a category's page answers: blocks an empty line apart,
/// each a question on its first line, then its answer.
pub const FIELD_QUESTIONS: &str = "questions";
/// What a translation's address goes by in its language; empty for the
/// one its name gives.
pub const FIELD_SLUG: &str = "slug";
/// The title of a page or an article, in a translation.
pub const FIELD_TITLE: &str = "title";
/// An article's summary, in a translation.
pub const FIELD_SUMMARY: &str = "summary";
/// The text of a page or an article, in Markdown, in a translation.
pub const FIELD_TEXT: &str = "text";
/// What the field of one variant's place in a product starts with; the
/// variant's id follows ([`variant_field`]). It holds [`VARIANT_KEPT`]
/// while the product sells the variant.
pub const VARIANT_PREFIX: &str = "variant:";

/// What the field of one fact of a product's table starts with; the
/// fact's name follows ([`attribute_field`]). It holds the fact's value,
/// empty while the product has no fact by that name.
pub const ATTRIBUTE_PREFIX: &str = "attribute:";
/// What the field of what one picture of a product is said to show starts
/// with; the picture's id follows ([`alt_field`]).
pub const ALT_PREFIX: &str = "alt:";

pub const YES: &str = "yes";
pub const NO: &str = "no";
pub const ADS_SHOWN: &str = "shown";
pub const ADS_KEPT_OUT: &str = "kept out";
pub const VARIANT_KEPT: &str = "kept";
/// What a field of a variant holds once the variant is no longer there:
/// its price, and its place in the product.
pub const VARIANT_REMOVED: &str = "(removed)";

/// What a proposal about a product may change besides
/// [`PRODUCT_FIELDS`] and its variants: where it is filed, and whether it
/// is retired. A form a member fills by hand does not offer them.
pub const PRODUCT_STRUCTURE_FIELDS: [&str; 2] = [FIELD_CATEGORIES, FIELD_REMOVED];
/// The same for a category: where it sits, whether campaigns show its
/// products, the questions its page answers, and whether it is retired.
pub const CATEGORY_STRUCTURE_FIELDS: [&str; 4] =
    [FIELD_PARENT, FIELD_ADS, FIELD_QUESTIONS, FIELD_REMOVED];

/// The fields a proposal about a product may change, a variant's price
/// aside.
pub const PRODUCT_FIELDS: [&str; 5] = [
    FIELD_NAME,
    FIELD_DESCRIPTION,
    FIELD_META_TITLE,
    FIELD_META_DESCRIPTION,
    FIELD_PRICE,
];
/// The fields a proposal about a category may change.
pub const CATEGORY_FIELDS: [&str; 5] = [
    FIELD_NAME,
    FIELD_DESCRIPTION,
    FIELD_BODY,
    FIELD_META_TITLE,
    FIELD_META_DESCRIPTION,
];
/// What a proposal to create a category gives of it.
pub const NEW_CATEGORY_FIELDS: [&str; 2] = [FIELD_NAME, FIELD_META_TITLE];

/// The field of the price of the variant `variant_id`.
pub fn variant_price_field(variant_id: &str) -> String {
    format!("{VARIANT_PRICE_PREFIX}{variant_id}")
}

/// The variant a field prices, when it is one's price.
pub fn priced_variant(field: &str) -> Option<&str> {
    field
        .strip_prefix(VARIANT_PRICE_PREFIX)
        .filter(|id| !id.is_empty())
}

/// The field of the price a reduction on the variant `variant_id` is shown
/// against.
pub fn variant_compare_at_field(variant_id: &str) -> String {
    format!("{VARIANT_COMPARE_AT_PREFIX}{variant_id}")
}

/// The variant whose crossed-out price a field holds, when it is one's.
pub fn compared_variant(field: &str) -> Option<&str> {
    field
        .strip_prefix(VARIANT_COMPARE_AT_PREFIX)
        .filter(|id| !id.is_empty())
}

/// Whether a field holds a price a reduction is shown against: a
/// product's own, or a variant's.
pub fn is_compare_at(field: &str) -> bool {
    field == FIELD_COMPARE_AT || compared_variant(field).is_some()
}

/// The field of the place of the variant `variant_id` in its product.
pub fn variant_field(variant_id: &str) -> String {
    format!("{VARIANT_PREFIX}{variant_id}")
}

/// The variant a field keeps or removes, when it is one's place.
pub fn placed_variant(field: &str) -> Option<&str> {
    field
        .strip_prefix(VARIANT_PREFIX)
        .filter(|id| !id.is_empty())
}

/// The field of the fact `name` of a product's table.
pub fn attribute_field(name: &str) -> String {
    format!("{ATTRIBUTE_PREFIX}{name}")
}

/// The fact a field holds the value of, when it is one's.
pub fn attributed(field: &str) -> Option<&str> {
    field
        .strip_prefix(ATTRIBUTE_PREFIX)
        .filter(|name| !name.is_empty() && name.trim() == *name)
}

/// The field of what the picture `image_id` is said to show.
pub fn alt_field(image_id: &str) -> String {
    format!("{ALT_PREFIX}{image_id}")
}

/// The picture a field describes, when it is one's text.
pub fn described_picture(field: &str) -> Option<&str> {
    field.strip_prefix(ALT_PREFIX).filter(|id| !id.is_empty())
}

/// Whether a proposal of `kind` may change `field`. The fields of the ads
/// kinds, and of an offer's and a discount's, are the host's to name: any
/// short name of lowercase letters, digits, `_` and `:` is one.
pub fn is_field_of(kind: &str, field: &str) -> bool {
    match kind {
        KIND_PRODUCT => {
            PRODUCT_FIELDS.contains(&field)
                || PRODUCT_STRUCTURE_FIELDS.contains(&field)
                || priced_variant(field).is_some()
                || is_compare_at(field)
                || placed_variant(field).is_some()
                || described_picture(field).is_some()
                || attributed(field).is_some_and(|name| name.chars().count() <= MAX_FIELD_LEN)
        }
        KIND_CATEGORY => {
            CATEGORY_FIELDS.contains(&field) || CATEGORY_STRUCTURE_FIELDS.contains(&field)
        }
        KIND_NEW_CATEGORY => NEW_CATEGORY_FIELDS.contains(&field),
        KIND_COUNTRY_PRICE => {
            field == FIELD_PRICE || priced_variant(field).is_some() || is_compare_at(field)
        }
        KIND_STUDY_LINK => field == FIELD_LINK,
        KIND_WORDS => worded(field).is_some_and(|term| term.chars().count() <= MAX_WORD_LEN),
        KIND_SHIPPING_NAMES => named_method(field).is_some_and(|id| id.len() <= MAX_FIELD_LEN),
        // What a product's picture shows, said in the language: the
        // picture's id is the shop's own, capitals and all.
        KIND_PRODUCT_TRANSLATION if described_picture(field).is_some() => {
            field.len() <= MAX_FIELD_LEN
                && described_picture(field).is_some_and(|id| {
                    id.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                })
        }
        KIND_ADS_BID
        | KIND_ADS_EXCLUSION
        | KIND_ADS_NEGATIVE_TERM
        | KIND_ADS_CAMPAIGN
        | KIND_ADS_ADDRESS
        | KIND_NEW_OFFER
        | KIND_NEW_DISCOUNT
        | KIND_OFFER
        | KIND_DISCOUNT
        | KIND_SHOP_NAME
        | KIND_RETURNS
        | KIND_NEW_SHIPPING_METHOD
        | KIND_NEW_PAGE
        | KIND_PAGE
        | KIND_PRICING_RULE
        | KIND_MARKET
        | KIND_COUNTRY_COSTS
        | KIND_CRAWLERS
        | KIND_LANGUAGE
        | KIND_PRODUCT_TRANSLATION
        | KIND_CATEGORY_TRANSLATION
        | KIND_PAGE_TRANSLATION
        | KIND_ARTICLE_TRANSLATION
        | KIND_ORDER_REPLACEMENT
        | KIND_IMPORT => {
            !field.is_empty()
                && field.len() <= MAX_FIELD_LEN
                && field
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == ':')
        }
        _ => false,
    }
}

/// What prepared a proposal a member wrote by hand.
pub const SOURCE_PERSON: &str = "person";

/// The most fields one proposal changes: a product's texts and the price
/// of every variant it may have.
pub const MAX_CHANGES: usize = 104;
/// The most proposals one batch holds.
pub const MAX_BATCH: usize = 100;
/// The most a proposal is marked with, and how long each mark is.
pub const MAX_WARNINGS: usize = 4;
pub const MAX_WARNING_LEN: usize = 300;
/// The most facts a proposal says, and how long each may be.
pub const MAX_FACTS: usize = 12;
pub const MAX_FACT_LABEL_LEN: usize = 80;
pub const MAX_FACT_VALUE_LEN: usize = 500;
pub const MAX_FIELD_LEN: usize = 80;
/// The longest value a field takes: a category's body is the longest text
/// a proposal carries.
pub const MAX_VALUE_LEN: usize = 20_000;
pub const MAX_REASON_LEN: usize = 1_000;
pub const MAX_SOURCE_LEN: usize = 40;
pub const MAX_SUBJECT_ID_LEN: usize = 128;
/// The subject's name is a label for the list: cut to this.
pub const MAX_SUBJECT_NAME_LEN: usize = 120;
/// What ending a proposal may be explained with.
pub const MAX_NOTE_LEN: usize = 500;

/// How long a proposal is worth reading when whoever prepared it gave no
/// end: thirty days.
pub const DEFAULT_VALID_SECS: u64 = 30 * 24 * 60 * 60;
/// The longest a proposal may wait: ninety days.
pub const MAX_VALID_SECS: u64 = 90 * 24 * 60 * 60;

/// How long the notice that proposals wait is worth sending: a day, the
/// day it is about.
pub const NOTICE_WINDOW_SECS: u64 = 24 * 60 * 60;

/// Who the host's own writes say made them.
pub const PROPOSALS_ACTOR: &str = "timada-proposals";

/// Where a proposal stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ProposalStatus {
    /// Prepared, and nobody answered yet.
    #[default]
    Waiting,
    /// A member said yes; the change is being applied.
    Approved,
    /// The change was made.
    Applied,
    /// A member said no.
    Refused,
    /// Whoever prepared it took it back, or replaced it with another.
    Withdrawn,
    /// The target changed since the proposal was prepared: not applied.
    OutOfDate,
    /// Approved, and the shop refused the change (a name too long, a
    /// product archived meanwhile).
    Failed,
}

impl ProposalStatus {
    pub const ALL: [Self; 7] = [
        Self::Waiting,
        Self::Approved,
        Self::Applied,
        Self::Refused,
        Self::Withdrawn,
        Self::OutOfDate,
        Self::Failed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Approved => "approved",
            Self::Applied => "applied",
            Self::Refused => "refused",
            Self::Withdrawn => "withdrawn",
            Self::OutOfDate => "out_of_date",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
    }
}

pub fn new_proposal_id() -> String {
    ulid::Ulid::generate().to_string()
}

/// The id of a batch: what the proposals of one call share.
pub fn new_batch_id() -> String {
    ulid::Ulid::generate().to_string()
}

/// The id of the category a proposal to create one makes: the proposal's
/// own, so applying it twice makes one category. A tenant's stream ids are
/// one space whatever the aggregate, so it is not the proposal's id itself.
pub fn proposed_category_id(proposal_id: &str) -> String {
    evento::hash_ids(vec!["proposed-category", proposal_id])
}

/// The id of the offer a proposal to create one makes: the proposal's own,
/// so applying it twice makes one offer.
pub fn proposed_offer_id(proposal_id: &str) -> String {
    evento::hash_ids(vec!["proposed-offer", proposal_id])
}

/// The id of the page a proposal to write one makes.
pub fn proposed_page_id(proposal_id: &str) -> String {
    evento::hash_ids(vec!["proposed-page", proposal_id])
}

/// The id of the shipping method a proposal to add one makes.
pub fn proposed_shipping_method_id(proposal_id: &str) -> String {
    evento::hash_ids(vec!["proposed-shipping-method", proposal_id])
}

/// The id of the discount a proposal to create one makes.
pub fn proposed_discount_id(proposal_id: &str) -> String {
    evento::hash_ids(vec!["proposed-discount", proposal_id])
}

/// The UTC day `now` (unix seconds) falls on, as `2026-11-24`: what a
/// shop's notice of waiting proposals is keyed by, so the members are told
/// once a day at most.
pub fn notice_day(now: u64) -> String {
    timada_core::civil::format_date(now)
}

/// The id of the notice of a day ([`Notice`](crate::aggregator::Notice)).
pub fn notice_id(day: &str) -> String {
    evento::hash_ids(vec!["proposal-notice", day])
}

/// The id of the claim on the changes of the proposal `proposal_id`
/// ([`Applying`](crate::aggregator::Applying)).
pub fn applying_id(proposal_id: &str) -> String {
    evento::hash_ids(vec!["proposal-applying", proposal_id])
}

/// A short text: trimmed, at most `max` characters.
pub(crate) fn checked(
    value: &str,
    max: usize,
    err: ProposalError,
) -> Result<String, ProposalError> {
    let value = value.trim();
    if value.chars().count() > max {
        return Err(err);
    }
    Ok(value.to_owned())
}

/// A note as an event keeps it: trimmed and cut to [`MAX_NOTE_LEN`].
pub(crate) fn note(value: &str) -> String {
    value.trim().chars().take(MAX_NOTE_LEN).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_names_its_fields() {
        assert!(is_field_of(KIND_PRODUCT, FIELD_PRICE));
        assert!(is_field_of(KIND_PRODUCT, &variant_price_field("v1")));
        assert!(!is_field_of(KIND_PRODUCT, VARIANT_PRICE_PREFIX));
        assert!(!is_field_of(KIND_PRODUCT, FIELD_BODY));
        assert!(is_field_of(KIND_CATEGORY, FIELD_BODY));
        assert!(!is_field_of(KIND_CATEGORY, FIELD_PRICE));
        assert!(is_field_of(KIND_PRODUCT, FIELD_CATEGORIES));
        assert!(is_field_of(KIND_PRODUCT, &variant_field("v1")));
        assert!(!is_field_of(KIND_PRODUCT, VARIANT_PREFIX));
        assert!(!is_field_of(KIND_PRODUCT, FIELD_PARENT));
        assert!(is_field_of(KIND_CATEGORY, FIELD_PARENT));
        assert!(is_field_of(KIND_CATEGORY, FIELD_REMOVED));
        assert!(!is_field_of(KIND_CATEGORY, FIELD_CATEGORIES));
        assert_eq!(placed_variant("variant:v1"), Some("v1"));
        assert!(is_field_of(KIND_PRODUCT, &attribute_field("Matière")));
        assert!(!is_field_of(KIND_PRODUCT, &attribute_field(" Matière")));
        assert!(!is_field_of(KIND_CATEGORY, &attribute_field("Matière")));
        assert_eq!(
            attributed("attribute:Hauteur du talon"),
            Some("Hauteur du talon")
        );
        assert!(is_field_of(KIND_PRODUCT, &alt_field("i1")));
        assert_eq!(described_picture("alt:i1"), Some("i1"));
        assert_eq!(placed_variant("price:v1"), None);
        // A translation's subject is the thing and the language.
        let subject = translation_subject("01J", "de");
        assert_eq!(translated(&subject), Some(("01J", "de")));
        assert_eq!(translated("01J"), None);
        assert_eq!(translated(":de"), None);
        // A shared word is a field by its own text, spaces and capitals
        // and all; a shipping method by its id.
        assert_eq!(worded(&word_field(" Rose foncé ")), Some("Rose foncé"));
        assert!(is_field_of(KIND_WORDS, "word:Rose foncé"));
        assert!(!is_field_of(KIND_WORDS, "word:"));
        assert!(!is_field_of(KIND_WORDS, "name"));
        assert!(!is_field_of(KIND_WORDS, &word_field(&"x".repeat(401))));
        assert_eq!(named_method(&method_field("01JABC")), Some("01JABC"));
        assert!(is_field_of(KIND_SHIPPING_NAMES, "method:01JABC"));
        assert!(!is_field_of(KIND_SHIPPING_NAMES, "method:a b"));
        for kind in TRANSLATION_KINDS {
            assert!(KINDS.contains(&kind));
            assert!(is_field_of(kind, FIELD_SLUG));
            assert!(is_field_of(kind, &alt_field("i1")));
        }
        // A picture's id is a ULID, in capitals: a product's translation
        // words it, and no other kind has pictures.
        let picture = alt_field("01JABCDEFGHJKMNPQRSTVWXYZ0");
        assert!(is_field_of(KIND_PRODUCT, &picture));
        assert!(is_field_of(KIND_PRODUCT_TRANSLATION, &picture));
        assert!(!is_field_of(KIND_CATEGORY_TRANSLATION, &picture));
        assert!(!is_field_of(KIND_PRODUCT_TRANSLATION, "alt:a b"));
        assert!(!is_field_of(KIND_PRODUCT_TRANSLATION, "Name"));
        assert!(is_field_of(KIND_NEW_CATEGORY, FIELD_NAME));
        assert!(!is_field_of(KIND_NEW_CATEGORY, FIELD_DESCRIPTION));
        assert!(is_field_of(KIND_ADS_BID, "max_cpc"));
        assert!(!is_field_of(KIND_ADS_BID, "Max CPC"));
        assert!(is_field_of(KIND_NEW_OFFER, "min_subtotal"));
        assert!(is_field_of(KIND_DISCOUNT, "state"));
        assert!(is_field_of(KIND_STUDY_LINK, FIELD_LINK));
        assert!(!is_field_of(KIND_STUDY_LINK, FIELD_NAME));
        assert!(!is_field_of("order", FIELD_NAME));
        assert_eq!(priced_variant("price:v1"), Some("v1"));
        assert_eq!(priced_variant("price"), None);
    }

    #[test]
    fn a_status_round_trips() {
        for status in ProposalStatus::ALL {
            assert_eq!(ProposalStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(ProposalStatus::parse("gone"), None);
    }

    #[test]
    fn a_notice_is_keyed_by_the_day() {
        assert_eq!(notice_day(1_700_000_000), "2023-11-14");
        assert_ne!(notice_id("2023-11-14"), notice_id("2023-11-15"));
        assert_ne!(proposed_category_id("a"), "a");
    }
}
