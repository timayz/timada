use evento::WriteError;

#[derive(Debug, thiserror::Error)]
pub enum DiscountError {
    #[error("a code is 3 to 32 letters, digits, dashes and underscores")]
    InvalidCode,
    #[error("this code is already taken")]
    CodeTaken,
    #[error("a percentage is more than 0 and at most 100, with at most two decimals")]
    InvalidPercent,
    #[error("the amount must be a positive number with at most two decimals")]
    InvalidAmount,
    #[error("unknown currency")]
    InvalidCurrency,
    #[error("give either a percentage or an amount off")]
    InvalidValue,
    #[error("the end must come after the start")]
    InvalidWindow,
    #[error("a code serves 1 to 10000 orders")]
    InvalidMaxUses,
    #[error("discount not found")]
    NotFound,
    #[error("this discount is archived")]
    Archived,
    /// An amount in another currency was given for a percentage, which is
    /// the same in every currency.
    #[error("only a fixed amount is worth something else in another currency")]
    NotAnAmount,
    /// The currency is the one the discount's amount is in already.
    #[error("this is the currency the discount is in already")]
    OwnCurrency,
    /// No live discount has this code.
    #[error("this code is not valid")]
    Unknown,
    /// Deactivated, not started yet, or over.
    #[error("this code cannot be used now")]
    Inactive,
    /// A fixed amount worth nothing in the cart's currency: neither its
    /// own, nor one an amount was worked out or typed for.
    #[error("this code is for another currency")]
    Currency,
    #[error("this code has been used as many times as it can be")]
    Exhausted,
    #[error("this code has already been used with this e-mail")]
    AlreadyUsed,
    #[error("offer not found")]
    OfferNotFound,
    #[error("this product does not exist")]
    OfferProductNotFound,
    /// The product sells variants and none was named, or one it does not
    /// sell, or one was named for a product without variants.
    #[error("choose one of the product's variants")]
    OfferVariant,
    #[error("the offer price must be more than 0 and below the product's price")]
    InvalidOfferPrice,
    #[error("the offer must be priced in the product's currency")]
    OfferCurrency,
    /// A price was given for a country the shop does not price apart,
    /// whose shoppers pay the offer's own.
    #[error("the shop does not price this country apart")]
    OfferCountry,
    #[error("an offer title is at most 80 characters")]
    InvalidOfferTitle,
    #[error("the minimum must be a positive amount")]
    InvalidMinSubtotal,
    #[error("a shop has at most 20 offers")]
    TooManyOffers,
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl DiscountError {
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
            Self::InvalidCode => "invalid_code",
            Self::CodeTaken => "code_taken",
            Self::InvalidPercent => "invalid_percent",
            Self::InvalidAmount => "invalid_amount",
            Self::InvalidCurrency => "invalid_currency",
            Self::InvalidValue => "invalid_value",
            Self::InvalidWindow => "invalid_window",
            Self::InvalidMaxUses => "invalid_max_uses",
            Self::NotFound => "discount_not_found",
            Self::Archived => "discount_archived",
            Self::NotAnAmount => "discount_not_an_amount",
            Self::OwnCurrency => "discount_own_currency",
            Self::Unknown => DISCOUNT_UNKNOWN,
            Self::Inactive => DISCOUNT_INACTIVE,
            Self::Currency => DISCOUNT_CURRENCY,
            Self::Exhausted => DISCOUNT_EXHAUSTED,
            Self::AlreadyUsed => DISCOUNT_ALREADY_USED,
            Self::OfferNotFound => "offer_not_found",
            Self::OfferProductNotFound => "offer_product_not_found",
            Self::OfferVariant => "offer_variant",
            Self::InvalidOfferPrice => "invalid_offer_price",
            Self::OfferCurrency => "offer_currency",
            Self::OfferCountry => "offer_country",
            Self::InvalidOfferTitle => "invalid_offer_title",
            Self::InvalidMinSubtotal => "invalid_min_subtotal",
            Self::TooManyOffers => "too_many_offers",
            Self::Write(err) => return timada_core::write_refusal(err),
            Self::Other(_) => return None,
        })
    }
}

/// The codes a shopper may meet, which a checkout refusal carries.
pub const DISCOUNT_UNKNOWN: &str = "discount_unknown";
pub const DISCOUNT_INACTIVE: &str = "discount_inactive";
pub const DISCOUNT_CURRENCY: &str = "discount_currency";
pub const DISCOUNT_EXHAUSTED: &str = "discount_exhausted";
pub const DISCOUNT_ALREADY_USED: &str = "discount_already_used";

/// Every code above, so one read back from the store maps to a
/// `&'static str` again.
pub const SHOPPER_CODES: &[&str] = &[
    DISCOUNT_UNKNOWN,
    DISCOUNT_INACTIVE,
    DISCOUNT_CURRENCY,
    DISCOUNT_EXHAUSTED,
    DISCOUNT_ALREADY_USED,
];
