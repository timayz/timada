//! The persisted shapes. Every variant is frozen once merged (`events.lock`).

/// One AliExpress combination a catalog product (or one of its variants)
/// sells, and what it cost when last read. What AliExpress has of it is the
/// variant's stock in the catalog, whose streams are made for a count that
/// moves with every sale. Serialized too, as the `skus` column of the
/// `aliexpress_products` read model holds the list.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct SkuLink {
    pub sku_id: String,
    /// `None` for a product that does not vary.
    pub variant_id: Option<String>,
    /// In minor units of the product's currency.
    pub cost_cents: u64,
}

/// A combination AliExpress sells that the shop does not: one a read found
/// after the import, offered to the merchant as a new variant.
#[derive(Debug, Clone, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub struct NewSku {
    pub sku_id: String,
    /// `(option, value)` as an import names them, in AliExpress's order.
    pub selections: Vec<(String, String)>,
    /// In minor units of the product's currency.
    pub cost_cents: u64,
    pub available: u32,
    /// The address of its picture, when it has one of its own.
    pub image: Option<String>,
}

/// An AliExpress item the shop imported: one stream per item, with the
/// deterministic id [`aliexpress_product_id`](crate::aliexpress_product_id),
/// so a shop imports an item once. It lives under the tenant, next to
/// the catalog product it filled. A read asked for is no event of it: the
/// node an item belongs to reads it when the sweep, a cart or a member asks,
/// and the stream hears only of what a read found (#472), so an item read
/// every day for years stays far from the 65,535 versions a stream holds.
#[evento::aggregate(name = "timada-aliexpress/Product")]
pub enum AliexpressProduct {
    /// The merchant asked for it; the dashboard fetches and imports it.
    ImportRequested {
        ae_product_id: String,
        requested_by: String,
    },
    /// One node took the import on, so no other fills a second product.
    ImportStarted { started_by: String },
    /// The draft it filled, and the combinations each variant is.
    Imported {
        product_id: String,
        skus: Vec<SkuLink>,
        imported_by: String,
    },
    /// Nothing was imported; `reason` says why, for the merchant.
    ImportFailed { reason: String, failed_by: String },
    /// The attempt imported nothing, for a reason that may pass (AliExpress
    /// did not answer, the store failed): the item stays to import, and the
    /// node it belongs to tries again on its own, a few times over a day
    /// ([`IMPORT_RETRY_DELAYS_SECS`](crate::IMPORT_RETRY_DELAYS_SECS)).
    /// Past the last try, `ImportFailed` (#923).
    ImportDeferred { reason: String, deferred_by: String },
    /// A read found something the link did not hold, or a member waits for
    /// its outcome; `offline` once AliExpress no longer sells it. A read that
    /// changes nothing else writes nothing: the read model keeps when it was.
    Synced {
        skus: Vec<SkuLink>,
        offline: bool,
        synced_by: String,
    },
    /// The read failed, for another reason than the last one; the product
    /// kept what it had.
    SyncFailed { reason: String, failed_by: String },
    /// The product's own pricing, by cost band; `None` follows the shop's.
    PricingSet {
        pricing: Option<timada_tenancy::Pricing>,
        set_by: String,
    },
    /// No longer kept in step; the catalog product stays as it is.
    Unlinked { unlinked_by: String },
    /// What the last read found that the shop does not sell, replacing what
    /// an earlier read found. Written with the read's `Synced`.
    CombinationsFound { found: Vec<NewSku> },
    /// Combinations found earlier, now variants of the product.
    CombinationsAdded {
        skus: Vec<SkuLink>,
        added_by: String,
    },
    /// The merchant does not want this combination offered.
    CombinationIgnored { sku_id: String, ignored_by: String },
    /// Offered again after being ignored.
    CombinationRestored { sku_id: String, restored_by: String },
}

/// One renewal of an account's tokens: one stream per token, with the
/// deterministic id [`token_refresh_id`](crate::token_refresh_id), so a
/// single node renews it (AliExpress may retire a refresh token once used).
pub mod refresh {
    /// The renewal of one company token: one stream per token, with the
    /// deterministic id [`token_refresh_id`](crate::token_refresh_id), in
    /// the platform's own streams.
    #[evento::aggregate(name = "timada-aliexpress/TokenRefresh")]
    pub enum TokenRefresh {
        /// A node takes the renewal on, or takes it over from one that went
        /// quiet before AliExpress answered it.
        Claimed { claimed_by: String },
        /// What AliExpress handed back, recorded before the company hears
        /// of it: the only copy of the new tokens never lives in one node's
        /// memory alone.
        Renewed {
            tokens: crate::value_object::RenewedTokens,
            renewed_by: String,
        },
    }
}

/// The notice, to a company's owners, that AliExpress takes its account's
/// tokens no more and the account has to be connected again (#789), or,
/// told ahead, that it soon will not renew them: one stream per lapse and
/// telling, with the deterministic id
/// [`lapse_notice_id`](crate::lapse_notice_id), so the owners are told once
/// of each, in the platform's own streams, next to the company. It is
/// mailed by a subscription on every node of the work group: the node that
/// writes the claim first is the one that mails, then records how it went
/// ([`timada_core::Sending`]).
pub mod notice {
    #[evento::aggregate(name = "timada-aliexpress/LapseNotice")]
    pub enum LapseNotice {
        /// What the stream is about, written with the first claim: the
        /// notice that the company's access lapsed at `lapsed_at` (unix
        /// seconds), worth sending until `expires_at`. Told `ahead`, it is
        /// written on its own before any claim, and `lapsed_at` is when
        /// AliExpress stops renewing the access.
        Owed {
            company_id: String,
            lapsed_at: u64,
            expires_at: u64,
            ahead: bool,
        },
        /// Node `by` took the sending, until `until` should it never say
        /// how it went.
        MailClaimed { by: String, until: u64 },
        /// The notice was handed to the mail server, to every owner.
        MailSent,
        /// The mail server refused every owner's address for good.
        MailUndeliverable { reason: String },
        /// A send failed for a reason worth a retry, after `attempts` tries
        /// in all; the next may be made at `retry_at` (unix seconds).
        MailDeferred {
            retry_at: u64,
            attempts: u32,
            reason: String,
        },
        /// Given up on after `attempts` tries.
        MailFailed { reason: String, attempts: u32 },
    }
}

/// A shop's paid order placed on AliExpress: one stream per order, with the
/// deterministic id [`forward_id`](crate::forward_id), so an order is placed
/// there once. It lives under the tenant, next to the order. What a shopper
/// takes later in place of goods AliExpress closed its order for is bought by
/// a forward of its own
/// ([`replacement_forward_id`](crate::replacement_forward_id)), one per
/// answer, so that only those goods are bought again.
pub mod forward {
    /// One combination an order bought on AliExpress.
    #[derive(
        Debug,
        Clone,
        PartialEq,
        Eq,
        Hash,
        bitcode::Encode,
        bitcode::Decode,
        serde::Serialize,
        serde::Deserialize,
    )]
    pub struct ForwardItem {
        pub ae_product_id: String,
        pub sku_id: String,
        pub quantity: u32,
        /// The delivery service asked for (`CAINIAO_STANDARD`).
        pub service_name: String,
    }

    impl ForwardItem {
        /// Whether both are the same combination of the same item.
        pub fn is(&self, other: &Self) -> bool {
            self.ae_product_id == other.ae_product_id && self.sku_id == other.sku_id
        }
    }

    #[evento::aggregate(name = "timada-aliexpress/Forward")]
    pub enum Forward {
        /// The order is to be placed on AliExpress (the shop places its
        /// orders as they come, or the merchant asked).
        Requested {
            order_id: String,
            requested_by: String,
        },
        /// One node took it on, so no other places it a second time.
        Started { started_by: String },
        /// AliExpress is about to be asked for it, written at the version
        /// the attempt took it on at: an attempt overtaken in between (asked
        /// for again, given up as stalled) asks nothing. `company_id` is the
        /// company whose AliExpress account it is placed on, which paces its
        /// orders (the dashboard's `[aliexpress] orders_per_hour`).
        Asking {
            asked_by: String,
            company_id: String,
        },
        /// AliExpress took it: its order numbers (one per seller), what was
        /// bought, whether it was asked to charge the account, and whether
        /// every line of the shop's order was bought there.
        Placed {
            ae_order_ids: Vec<String>,
            items: Vec<ForwardItem>,
            pay_requested: bool,
            complete: bool,
            placed_by: String,
        },
        /// AliExpress took it a second time, as these orders, from an attempt
        /// that overlapped the one recorded: the merchant cancels them there.
        AlsoPlaced {
            ae_order_ids: Vec<String>,
            placed_by: String,
        },
        /// Nothing was placed; `reason` says why, for the merchant. `retry`:
        /// nothing could have been bought yet (AliExpress or the payment
        /// provider did not answer before AliExpress was asked to place it,
        /// or the store failed), so it is placed again on its own, a few
        /// times over a day ([`FORWARD_RETRY_DELAYS_SECS`](crate::FORWARD_RETRY_DELAYS_SECS));
        /// otherwise the merchant decides.
        Failed {
            reason: String,
            failed_by: String,
            retry: bool,
        },
        /// One AliExpress order as read again, when that changed. `closed`:
        /// AliExpress closed it without shipping it (its push said so, or it
        /// finished with no parcel ever known).
        Checked {
            ae_order_id: String,
            status: String,
            logistics_status: String,
            tracking: Vec<String>,
            closed: bool,
        },
        /// No longer read again: `fulfilled` when the shop's order was
        /// fulfilled with AliExpress's `tracking`, else the order was settled
        /// otherwise (fulfilled by hand, cancelled, or too old).
        Done {
            tracking: Option<String>,
            fulfilled: bool,
        },
        /// AliExpress closed one of its orders without shipping it, and
        /// these are the items of the forward it held: they are no longer
        /// to come. Written with the `Checked` that says it closed, when
        /// what it held is known (AliExpress listed it, or it was the
        /// forward's only order, or the last one open); without it, what
        /// the closed order held is for the merchant to tell.
        Dropped {
            ae_order_id: String,
            items: Vec<ForwardItem>,
        },
        /// What AliExpress asks for one of its orders, as a read found it,
        /// when that changed: all of it in `currency`, and what of that is
        /// delivery and what is tax and duty, where AliExpress says. Kept so
        /// a cost the shop counted wrong is seen on the order (#868).
        Billed {
            ae_order_id: String,
            currency: String,
            total_cents: u64,
            shipping_cents: Option<u64>,
            tax_cents: Option<u64>,
        },
    }
}

/// One order AliExpress holds for a company's account, by its AliExpress
/// number: which shop's forward placed it, and what AliExpress pushed of it.
/// A push names the order and nothing else, so these streams are the
/// platform's own (no tenant), one per AliExpress order, with the
/// deterministic id [`ae_order_index_id`](crate::ae_order_index_id). Both
/// sides write to the one stream, so a push that comes before the forward
/// recorded its orders is found by that record, and the other way round.
pub mod ae_order {
    #[evento::aggregate(name = "timada-aliexpress/AeOrder")]
    pub enum AeOrder {
        /// The forward `forward_id` of the shop `tenant_id` placed it.
        Claimed {
            ae_order_id: String,
            tenant_id: String,
            forward_id: String,
        },
        /// AliExpress pushed its new status (`OrderShipped`, `OrderClosed`…),
        /// recorded before the push is answered.
        Pushed { ae_order_id: String, status: String },
    }
}

/// Which AliExpress item filled a catalog product: one stream per product,
/// with the deterministic id [`product_link_id`](crate::product_link_id),
/// written as the import records its draft. What an order's lines are bought
/// as, and whether the shopper's money waits for that purchase, is decided
/// from these streams and the item's own: the `aliexpress_products` read
/// model shows the same link, a moment later, for the pages alone.
pub mod product_link {
    #[evento::aggregate(name = "timada-aliexpress/ProductLink")]
    pub enum ProductLink {
        /// The item `link_id` filled the product; the latest stands.
        Linked {
            product_id: String,
            link_id: String,
            linked_by: String,
        },
    }
}

/// The category an item's import is to be filed in: one stream per item,
/// with the deterministic id [`import_filing_id`](crate::import_filing_id).
/// An import asked for with a category says so here first; the node that
/// imports the item files the draft there, then says it did. A category
/// wanted for an import that failed stands for the next import of the item.
pub mod filing {
    #[evento::aggregate(name = "timada-aliexpress/ImportFiling")]
    pub enum ImportFiling {
        /// The draft the item's import makes goes in `category_id`.
        Wanted {
            category_id: String,
            wanted_by: String,
        },
        /// The draft `product_id` was filed there.
        Filed {
            product_id: String,
            filed_by: String,
        },
    }
}
