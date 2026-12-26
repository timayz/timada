use evento::WriteError;
use timada_core::{MAX_META_DESCRIPTION_LEN, MAX_META_TITLE_LEN};

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("the name must be between 1 and 120 characters")]
    InvalidName,
    #[error("a slug is 2 to 64 lowercase letters, digits and dashes")]
    InvalidSlug,
    #[error("this slug is already taken")]
    SlugTaken,
    #[error("this slug is the address of one of the shop's own pages")]
    SlugReserved,
    #[error("a language is one of the list")]
    InvalidLanguage,
    #[error("a word and what a language reads for it are at most 400 characters")]
    InvalidWord,
    #[error("the description must be at most 4000 characters")]
    InvalidDescription,
    #[error(
        "the search engines' title is at most {MAX_META_TITLE_LEN} characters, the description {MAX_META_DESCRIPTION_LEN}"
    )]
    InvalidSeo,
    #[error("a brand is at most 70 characters")]
    InvalidBrand,
    #[error("a GTIN is the 8, 12, 13 or 14 digits under a barcode")]
    InvalidGtin,
    #[error("a manufacturer's part number is at most 70 characters")]
    InvalidMpn,
    #[error("a product said to have no identifier carries no GTIN and no part number")]
    IdentifierConflict,
    #[error("a product carries five labels, each at most 100 characters")]
    InvalidFeedLabel,
    #[error("a Google product category is at most 750 characters")]
    InvalidGoogleCategory,
    #[error("unknown age group or gender")]
    InvalidAudience,
    #[error("an option is a colour, a size, a material, a pattern or none of them")]
    InvalidOptionKind,
    #[error("another option of this product is already of this kind")]
    OptionKindTaken,
    #[error("the price before a reduction is higher than the price")]
    CompareAtNotAbove,
    #[error(
        "no earlier price to compare with: it was on sale at no other price in the 30 days before this one"
    )]
    NoEarlierPrice,
    #[error(
        "the price before a reduction is at most the lowest it was on sale at in the 30 days before this one"
    )]
    CompareAtAboveEarlier,
    #[error("the amount must be a positive number with at most two decimals")]
    InvalidAmount,
    #[error("a product sold through its combinations is costed on each of them")]
    CostOnVariants,
    #[error("a payment provider keeps between 0 and 100 % of a payment")]
    InvalidFee,
    #[error("the border charges between 0 and 1000 % of what goods are worth")]
    InvalidImportShare,
    #[error("a supplier adds between 0 and 100 % of what goods cost as tax")]
    InvalidSupplierTax,
    #[error("turning a payment into the shop's currency costs between 0 and 100 % of it")]
    InvalidConversion,
    #[error("the shop says what a sale costs before what one costs in a country")]
    SaleCostsMissing,
    #[error("a shop says the costs of at most 60 countries apart")]
    TooManyCostCountries,
    #[error("a shop gives at most 60 countries a delivery time of their own")]
    TooManyDeliveryCountries,
    #[error(
        "a high margin starts above a medium one, both under 100 %, and a feed has labels 0 to 4"
    )]
    InvalidMarginTiers,
    #[error("unknown currency")]
    InvalidCurrency,
    #[error("a country is two letters")]
    InvalidCountry,
    #[error("a market multiplies the shop's price by 0.5 to 5")]
    InvalidMarketMultiplier,
    #[error("a market's prices end in any cent, .90, .99, a whole unit or a 9")]
    InvalidPriceEnding,
    #[error("a shop prices at most forty countries apart")]
    TooManyMarkets,
    #[error("the shop does not price this country apart")]
    MarketNotFound,
    #[error("a price a reduction is shown against is above the price")]
    InvalidCountryCompareAt,
    #[error("product not found")]
    NotFound,
    #[error("this product is archived")]
    Archived,
    #[error("this product was ordered, so it stays on record: archive it instead")]
    Ordered,
    #[error("a product needs a price before it is published")]
    NotPriced,
    #[error("category not found")]
    CategoryNotFound,
    #[error("this category is archived")]
    CategoryArchived,
    #[error("a category cannot be moved under one of its own sub-categories")]
    CategoryCycle,
    #[error("categories nest at most three levels deep")]
    CategoryTooDeep,
    #[error("the category above it is a draft: publish that one first")]
    CategoryParentDraft,
    #[error("this label of the feed already says something else")]
    FeedLabelTaken,
    #[error(
        "a category answers at most twenty questions, each of at most 200 characters with an answer of at most 1500"
    )]
    InvalidCategoryQuestions,
    #[error("a category shows at most eight products first")]
    TooManyPinnedProducts,
    #[error("listings are narrowed by at most eight options")]
    TooManyListingFilters,
    #[error("a product belongs to at most ten categories")]
    TooManyCategories,
    #[error("a product carries at most twenty pictures")]
    TooManyImages,
    #[error("this is not a picture of a kind the shop accepts")]
    InvalidImage,
    #[error("the text describing a picture is at most 200 characters")]
    InvalidAlt,
    #[error("picture not found")]
    ImageNotFound,
    #[error("the new order must list every picture of the product exactly once")]
    InvalidImageOrder,
    #[error("a product varies in at most three ways")]
    TooManyOptions,
    #[error("an option's name must be between 1 and 40 characters")]
    InvalidOptionName,
    #[error("this option is already there")]
    OptionExists,
    #[error("an option takes 1 to 20 values, each at most 40 characters")]
    InvalidOptionValues,
    #[error("option not found")]
    OptionNotFound,
    #[error("the options cannot change while the product has variants")]
    OptionInUse,
    #[error("a variant still uses one of the values being dropped")]
    OptionValueInUse,
    #[error("a product sells at most a hundred variants")]
    TooManyVariants,
    #[error("a variant names a value for every option, exactly once")]
    InvalidSelection,
    #[error("this combination is already sold as another variant")]
    VariantExists,
    #[error("variant not found")]
    VariantNotFound,
    #[error("every price of a product is in the same currency")]
    CurrencyMismatch,
    #[error("a code is 1 to 64 of letters, digits, dot, dash and underscore")]
    InvalidSku,
    #[error("another variant already uses this code")]
    SkuTaken,
    #[error("a label is at most 40 characters")]
    InvalidOptionLabel,
    #[error("the option does not take this value")]
    OptionValueNotFound,
    #[error("no variant would be on sale at this value")]
    OptionValueNotSold,
    #[error("the option is hidden from shoppers at a value being dropped")]
    OptionHiddenAtValue,
    #[error("a fact needs a name of at most 40 characters and a value of at most 400")]
    InvalidAttribute,
    #[error("a product's table holds at most thirty facts")]
    TooManyAttributes,
    #[error("unknown tax category")]
    InvalidTaxCategory,
    #[error("a delivery time is 1 to 365 days, the shortest first")]
    InvalidDeliveryDays,
    #[error("a stock is a whole number between 0 and 1,000,000")]
    InvalidStock,
    #[error("only {available} left")]
    OutOfStock {
        product_id: String,
        variant_id: Option<String>,
        available: u32,
    },
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl CatalogError {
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

    /// A stable code for the refusal, for a page or a storefront to word in
    /// its own language; `None` for an infrastructure failure. A category
    /// page rewords the codes a category shares with a product.
    pub fn code(&self) -> Option<&'static str> {
        Some(match self {
            Self::InvalidName => "invalid_product_name",
            Self::InvalidSlug => "invalid_product_slug",
            Self::SlugTaken => "product_slug_taken",
            Self::SlugReserved => "slug_reserved",
            Self::InvalidDescription => "invalid_description",
            Self::InvalidSeo => "invalid_seo",
            Self::InvalidBrand => "invalid_brand",
            Self::InvalidGtin => "invalid_gtin",
            Self::InvalidMpn => "invalid_mpn",
            Self::IdentifierConflict => "identifier_conflict",
            Self::InvalidFeedLabel => "invalid_feed_label",
            Self::InvalidGoogleCategory => "invalid_google_category",
            Self::InvalidAudience => "invalid_audience",
            Self::InvalidOptionKind => "invalid_option_kind",
            Self::OptionKindTaken => "option_kind_taken",
            Self::CompareAtNotAbove => "compare_at_not_above",
            Self::NoEarlierPrice => "no_earlier_price",
            Self::CompareAtAboveEarlier => "compare_at_above_earlier",
            Self::InvalidAmount => "invalid_amount",
            Self::CostOnVariants => "cost_on_variants",
            Self::InvalidFee => "invalid_fee",
            Self::InvalidImportShare => "invalid_import_share",
            Self::InvalidSupplierTax => "invalid_supplier_tax",
            Self::InvalidConversion => "invalid_conversion",
            Self::SaleCostsMissing => "sale_costs_missing",
            Self::TooManyCostCountries => "too_many_cost_countries",
            Self::TooManyDeliveryCountries => "too_many_delivery_countries",
            Self::InvalidMarginTiers => "invalid_margin_tiers",
            Self::InvalidCurrency => "invalid_currency",
            Self::InvalidCountry => "invalid_country",
            Self::InvalidMarketMultiplier => "invalid_market_multiplier",
            Self::InvalidPriceEnding => "invalid_price_ending",
            Self::TooManyMarkets => "too_many_markets",
            Self::MarketNotFound => "market_not_found",
            Self::InvalidCountryCompareAt => "invalid_country_compare_at",
            Self::NotFound => "product_not_found",
            Self::Archived => "product_archived",
            Self::Ordered => "product_ordered",
            Self::NotPriced => "product_not_priced",
            Self::CategoryNotFound => "category_not_found",
            Self::CategoryArchived => "category_archived",
            Self::CategoryCycle => "category_cycle",
            Self::CategoryTooDeep => "category_too_deep",
            Self::CategoryParentDraft => "category_parent_draft",
            Self::FeedLabelTaken => "feed_label_taken",
            Self::InvalidCategoryQuestions => "category_invalid_questions",
            Self::TooManyPinnedProducts => "too_many_pinned_products",
            Self::TooManyListingFilters => "too_many_listing_filters",
            Self::TooManyCategories => "too_many_categories",
            Self::TooManyImages => "too_many_images",
            Self::InvalidImage => "unsupported_image",
            Self::InvalidAlt => "invalid_alt",
            Self::ImageNotFound => "image_not_found",
            Self::InvalidImageOrder => "invalid_image_order",
            Self::TooManyOptions => "too_many_options",
            Self::InvalidOptionName => "invalid_option_name",
            Self::InvalidLanguage => "language_invalid",
            Self::InvalidWord => "invalid_word",
            Self::OptionExists => "option_exists",
            Self::InvalidOptionValues => "invalid_option_values",
            Self::OptionNotFound => "option_not_found",
            Self::OptionInUse => "option_in_use",
            Self::OptionValueInUse => "option_value_in_use",
            Self::TooManyVariants => "too_many_variants",
            Self::InvalidSelection => "invalid_selection",
            Self::VariantExists => "variant_exists",
            Self::VariantNotFound => "variant_not_found",
            Self::CurrencyMismatch => "currency_mismatch",
            Self::InvalidSku => "invalid_sku",
            Self::SkuTaken => "sku_taken",
            Self::InvalidOptionLabel => "invalid_option_label",
            Self::OptionValueNotFound => "option_value_not_found",
            Self::OptionValueNotSold => "option_value_not_sold",
            Self::OptionHiddenAtValue => "option_hidden_at_value",
            Self::InvalidAttribute => "invalid_attribute",
            Self::TooManyAttributes => "too_many_attributes",
            Self::InvalidTaxCategory => "invalid_tax_category",
            Self::InvalidDeliveryDays => "invalid_delivery_days",
            Self::InvalidStock => "invalid_stock",
            Self::OutOfStock { .. } => "out_of_stock",
            Self::Write(err) => return timada_core::write_refusal(err),
            Self::Other(_) => return None,
        })
    }
}
