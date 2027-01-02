use evento::WriteError;

#[derive(Debug, thiserror::Error)]
pub enum AliexpressError {
    #[error("give an AliExpress product number or its address")]
    InvalidProductId,
    #[error("this product is already imported")]
    AlreadyLinked,
    #[error("this product is being imported")]
    Importing,
    #[error("not imported from AliExpress")]
    NotFound,
    #[error("a price rule multiplies by 1 to 100 and adds at most 10,000")]
    InvalidPricingRule,
    #[error("AliExpress no longer offers this combination")]
    CombinationNotFound,
    #[error("this order is already placed on AliExpress")]
    AlreadyForwarded,
    #[error("this order is being placed on AliExpress")]
    Forwarding,
    #[error("this order has no AliExpress item")]
    NothingToForward,
    #[error("AliExpress order {ae_order_id} is recorded for another order")]
    ClaimedElsewhere { ae_order_id: String },
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl AliexpressError {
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

    /// Whether the message can be shown to the person who made the request.
    pub fn is_user_facing(&self) -> bool {
        !matches!(self, Self::Write(_) | Self::Other(_))
    }

    /// A stable code for a page to carry in a URL; `None` for an
    /// infrastructure failure.
    pub fn code(&self) -> Option<&'static str> {
        Some(match self {
            Self::InvalidProductId => "invalid_aliexpress_product",
            Self::AlreadyLinked => "aliexpress_already_linked",
            Self::Importing => "aliexpress_importing",
            Self::NotFound => "aliexpress_not_found",
            Self::InvalidPricingRule => "invalid_pricing_rule",
            Self::CombinationNotFound => "aliexpress_combination_not_found",
            Self::AlreadyForwarded => "aliexpress_already_forwarded",
            Self::Forwarding => "aliexpress_forwarding",
            Self::NothingToForward => "aliexpress_nothing_to_forward",
            Self::ClaimedElsewhere { .. } => "aliexpress_order_claimed_elsewhere",
            Self::Write(_) | Self::Other(_) => return None,
        })
    }
}
