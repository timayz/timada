//! The persisted shapes. Every variant is frozen once merged (`events.lock`):
//! a change of shape is a new variant, never a changed field. Each event
//! carries who did it, so the stream is its own audit trail. No field is an
//! enum, so the lock never freezes one.

/// A discount code of the tenant. Its id is a ULID.
#[evento::aggregate(name = "timada-discounts/Discount")]
pub enum Discount {
    /// Exactly one of `percent_bps` and `amount_cents` is set: a percentage
    /// in basis points (`1000` is 10 %), or minor units of `currency` off.
    Created {
        code: String,
        percent_bps: Option<u32>,
        amount_cents: Option<u64>,
        currency: Option<String>,
        /// Unix seconds; `None` is from the start.
        starts_at: Option<u64>,
        /// Unix seconds, excluded; `None` is no end.
        ends_at: Option<u64>,
        /// How many orders it serves at most; `None` is no limit.
        max_uses: Option<u32>,
        /// One order per shopper e-mail.
        once_per_email: bool,
        created_by: String,
    },
    /// Shoppers cannot use it until it is reactivated.
    Deactivated {
        deactivated_by: String,
    },
    Reactivated {
        reactivated_by: String,
    },
    /// Final: no more edits and its code is free again.
    Archived {
        archived_by: String,
    },
    /// What a fixed amount is worth in another currency, worked out once
    /// from the amount at a day's rate and kept: it does not follow the
    /// rate after.
    AmountWorkedOut {
        currency: String,
        amount_cents: u64,
        /// Units of `currency` for one of the discount's own, in millionths.
        rate_micros: u64,
        /// The day the rate was published.
        rate_day: String,
        worked_by: String,
    },
    /// What a person says a fixed amount is worth in another currency,
    /// which stands before the one worked out; `None` goes back to that
    /// one.
    AmountSetByHand {
        currency: String,
        amount_cents: Option<u64>,
        set_by: String,
    },
}

/// The index `code → discount`: one stream per code, with the deterministic
/// id [`discount_code_id`](crate::discount_code_id).
#[evento::aggregate(name = "timada-discounts/DiscountCode")]
pub enum DiscountCode {
    Claimed { discount_id: String },
    Released,
}

/// The uses of a code with a cap, written in generations: one stream per
/// discount and generation, with the deterministic id
/// [`discount_usage_id`](crate::discount_usage_id), each holding at most
/// [`USAGE_CHUNK`](crate::USAGE_CHUNK) events so a popular code never runs
/// out of stream versions; [`DiscountUsagePointer`] names the current one.
/// A cart holds at most one use.
pub mod usage {
    use crate::value_object::{CarriedReservation, CarriedUse};

    #[evento::aggregate(name = "timada-discounts/DiscountUsage")]
    pub enum DiscountUsage {
        /// The first event of every generation after the first: what the
        /// full generation before it ended with. `reserved` are the
        /// reservations not lapsed when it was opened, `consumed_count` the
        /// uses orders spent over every generation, `recent` the last orders
        /// (so one delivered again is still told apart).
        Opened {
            reserved: Vec<CarriedReservation>,
            consumed_count: u32,
            recent: Vec<CarriedUse>,
            opened_by: String,
        },
        /// Held for a checkout until `expires_at` (unix seconds, excluded),
        /// unless the order consumes it first. Reserving again moves the
        /// expiry. The buyer is not named here: the once-per-e-mail rule has
        /// its own stream (`DiscountBuyer`), and this one is read by every
        /// storefront key that sells.
        Reserved {
            cart_id: String,
            expires_at: u64,
            reserved_by: String,
        },
        Released {
            cart_id: String,
            released_by: String,
        },
        /// The order the checkout made: the use is spent.
        Consumed {
            cart_id: String,
            order_id: String,
            consumed_by: String,
        },
        /// The order that spent a use was cancelled before its money was
        /// taken: the use counts no more.
        Returned {
            cart_id: String,
            order_id: String,
            returned_by: String,
        },
    }

    /// Which generation of a code's uses is current: one stream per
    /// discount, with the deterministic id
    /// [`discount_usage_pointer_id`](crate::discount_usage_pointer_id). No
    /// stream means generation 0. The writer that finds a generation full
    /// opens the next one, then rolls the pointer.
    #[evento::aggregate(name = "timada-discounts/DiscountUsagePointer")]
    pub enum DiscountUsagePointer {
        Rolled { generation: u32, rolled_by: String },
    }
}

/// The use of a code good once per e-mail by one shopper: one stream per
/// discount and e-mail, with the deterministic id
/// [`discount_buyer_id`](crate::discount_buyer_id).
pub mod buyer {
    #[evento::aggregate(name = "timada-discounts/DiscountBuyer")]
    pub enum DiscountBuyer {
        Reserved {
            cart_id: String,
            expires_at: u64,
            reserved_by: String,
        },
        Released {
            cart_id: String,
            released_by: String,
        },
        Consumed {
            cart_id: String,
            order_id: String,
            consumed_by: String,
        },
        /// The order that spent it was cancelled before its money was
        /// taken: the e-mail may use the code again.
        Returned {
            order_id: String,
            returned_by: String,
        },
    }
}

/// What one order spent of a code it used: one stream per order, with the
/// deterministic id [`discount_spend_id`](crate::discount_spend_id),
/// written once the uses are, so giving the use back happens once however
/// often it is told, long after the usage generations forgot the order.
pub mod spend {
    #[evento::aggregate(name = "timada-discounts/DiscountSpend")]
    pub enum DiscountSpend {
        Spent {
            discount_id: String,
            cart_id: String,
            email: String,
            spent_by: String,
        },
        Returned {
            returned_by: String,
        },
    }
}

/// The checkout offers of the tenant: one stream per tenant store, with the
/// deterministic id [`offers_id`](crate::offers_id). An offer prices one
/// unit of a product (one variant of it, when it sells variants) below its
/// price while its conditions hold.
#[evento::aggregate(name = "timada-discounts/Offers")]
pub enum Offers {
    OfferCreated {
        offer_id: String,
        product_id: String,
        /// Set exactly when the product sells variants.
        variant_id: Option<String>,
        /// What the one unit costs, in minor units of `currency`: below the
        /// product's price.
        price_cents: u64,
        currency: String,
        /// What the checkout says above it; `None` is the product's name.
        title: Option<String>,
        /// Only while the cart holds this product too.
        requires_product_id: Option<String>,
        /// Only while the rest of the cart is worth this much at least.
        min_subtotal_cents: Option<u64>,
        /// Unix seconds; `None` is from the start.
        starts_at: Option<u64>,
        /// Unix seconds, excluded; `None` is no end.
        ends_at: Option<u64>,
        created_by: String,
    },
    /// Shoppers are not offered it until it is reactivated.
    OfferDeactivated {
        offer_id: String,
        deactivated_by: String,
    },
    OfferReactivated {
        offer_id: String,
        reactivated_by: String,
    },
    /// Final: the offer is gone.
    OfferArchived {
        offer_id: String,
        archived_by: String,
    },
    /// What the offer costs in countries the shop prices apart, as each
    /// country's rule gave it: a country named replaces the price worked
    /// out for it before.
    OfferWorkedOut {
        offer_id: String,
        prices: Vec<crate::value_object::OfferCountryPrice>,
        worked_by: String,
    },
    /// What a person says the offer costs in a country, in the currency
    /// its shoppers pay in, which stands before the one worked out; `None`
    /// goes back to that one.
    OfferSetByHand {
        offer_id: String,
        country: String,
        currency: String,
        price_cents: Option<u64>,
        set_by: String,
    },
}
