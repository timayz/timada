//! The persisted shapes. Every variant is frozen once merged (`events.lock`):
//! a change of shape is a new variant, never a changed field. Each event
//! carries who did it; what a shopper does is done by
//! [`STOREFRONT_ACTOR`](crate::STOREFRONT_ACTOR), since a guest has no
//! account to name.

use crate::value_object::{
    Browser, Checkpoint, OrderCosts, OrderLine, OrderSource, ParcelStep, Payment,
    ReplacementChoice, ShippingAddress,
};

/// What a shopper means to buy. Its id is a ULID the storefront keeps (a
/// cookie, typically). A line is a product, or one variant of it, and a
/// quantity; prices are not kept on the lines, they are read when a payment
/// is asked for. Paying goes in turns: the shopper asks to pay
/// (`CheckoutRequested`), the dashboard prices the cart and opens a payment
/// with the provider (`PaymentRequested`) or says why it cannot
/// (`PaymentRefused`); the order exists once the provider holds the money on
/// the shopper's card, and the money is taken later. A cart nobody touches
/// for long is dropped (`Expired`).
#[evento::aggregate(name = "timada-orders/Cart")]
pub enum Cart {
    Created {
        created_by: String,
    },
    /// Adds `quantity` to the line of that product and variant, creating it.
    ItemAdded {
        product_id: String,
        variant_id: Option<String>,
        quantity: u32,
        added_by: String,
    },
    /// The line's new quantity, never zero (that is `ItemRemoved`).
    QuantitySet {
        product_id: String,
        variant_id: Option<String>,
        quantity: u32,
        set_by: String,
    },
    ItemRemoved {
        product_id: String,
        variant_id: Option<String>,
        removed_by: String,
    },
    /// Final: the cart became that order and takes no more changes.
    CheckedOut {
        order_id: String,
        checked_out_by: String,
    },
    /// The shopper asks to pay for the cart as it stands, shipping there.
    CheckoutRequested {
        /// Answered by the `PaymentRequested` or `PaymentRefused` carrying it.
        request_id: String,
        email: String,
        shipping: ShippingAddress,
        note: Option<String>,
        /// The total the shopper was shown; a cart priced otherwise is
        /// refused rather than charged unseen.
        expected_total_cents: Option<u64>,
        requested_by: String,
    },
    /// A payment is open with the provider for the cart priced as `lines`:
    /// what the order will hold once it is paid.
    PaymentRequested {
        request_id: String,
        /// `stripe`.
        provider: String,
        /// The provider's id of the payment (a PaymentIntent's `pi_…`).
        payment_id: String,
        /// What the shopper's browser confirms the payment with.
        client_secret: String,
        /// The merchant's public key the browser loads the card form with.
        publishable_key: String,
        lines: Vec<OrderLine>,
        currency: String,
        total_cents: u64,
        /// Who supplies some of the goods once the order is placed
        /// (`aliexpress`): the money is then taken once they are bought from
        /// it. `None` when the shop holds everything: taken at once.
        supplier: Option<String>,
        requested_by: String,
    },
    /// The shopper buys as a business with this VAT number (`DE123456789`),
    /// written with the `CheckoutRequested` of the same request. Whether it
    /// is valid is checked when the order is invoiced.
    BuyerIdentified {
        request_id: String,
        vat_number: String,
        identified_by: String,
    },
    /// A request to pay that cannot go ahead; `code` says why
    /// ([`OrderError::code`](crate::OrderError::code), or `payments_unavailable`).
    PaymentRefused {
        request_id: String,
        code: String,
        refused_by: String,
    },
    /// The payment of a request went back to the shopper, as its
    /// `PaymentReturnRequested` asked: the hold released, nothing taken, or
    /// the money refunded (`refund_id`) had it been taken meanwhile. No order
    /// was placed with it. `code` is the reason the return was asked with.
    /// Written by the dashboard, never a shopper.
    PaymentReturned {
        request_id: String,
        payment_id: String,
        code: String,
        /// The provider's id of the refund, when the money had been taken.
        refund_id: Option<String>,
        returned_by: String,
    },
    /// The shopper enters a discount code (normalized), replacing any other:
    /// a cart takes one. Whether it takes anything off is decided each time
    /// the cart is priced.
    DiscountApplied {
        code: String,
        applied_by: String,
    },
    DiscountRemoved {
        removed_by: String,
    },
    /// The discount the payment of a request is priced with, written with
    /// its `PaymentRequested`: the lines add up to `subtotal_cents`, the
    /// payment's total is that less `amount_cents`.
    DiscountGranted {
        request_id: String,
        discount_id: String,
        code: String,
        subtotal_cents: u64,
        amount_cents: u64,
        granted_by: String,
    },
    /// The shopper is billed at another address than the one the goods go
    /// to, written with the `CheckoutRequested` of the same request. No
    /// phone is kept: nobody rings a billing address.
    BillingAddressGiven {
        request_id: String,
        billing: ShippingAddress,
        given_by: String,
    },
    /// The shipping method the shopper picked, written with the
    /// `CheckoutRequested` of the same request. A shop without methods
    /// ships for free, and none is picked.
    ShippingMethodChosen {
        request_id: String,
        method_id: String,
        chosen_by: String,
    },
    /// The language the shopper browsed in, as its primary subtag (`fr`),
    /// written with the `CheckoutRequested` of the same request. Without
    /// it the shop mails the shopper in its default language.
    LanguageGiven {
        request_id: String,
        language: String,
        given_by: String,
    },
    /// The shopper ticked the box asking for the shop's news, written with
    /// the `CheckoutRequested` of the same request. Their address joins the
    /// list only once they confirm it, from the mail the order sends.
    NewsletterOptedIn {
        request_id: String,
        opted_in_by: String,
    },
    /// The IANA time zone the shopper's browser gave (`Europe/Paris`),
    /// written with the `CheckoutRequested` of the same request: the hours
    /// the shop's news keep for them, should they ask for it.
    TimeZoneGiven {
        request_id: String,
        time_zone: String,
        given_by: String,
    },
    /// What brought the shopper to the shop, written with the
    /// `CheckoutRequested` of the same request when the storefront kept it
    /// (the shopper allowed it).
    SourceGiven {
        request_id: String,
        source: OrderSource,
        given_by: String,
    },
    /// The shopper's browser, for the shop's advertising platforms, written
    /// with the `CheckoutRequested` of the same request when the storefront
    /// gave it (the shopper allowed advertising).
    BrowserGiven {
        request_id: String,
        browser: Browser,
        given_by: String,
    },
    /// What shipping the payment of a request is priced with, written with
    /// its `PaymentRequested`: the payment's total is the lines, less any
    /// discount, plus `amount_cents`.
    ShippingGranted {
        request_id: String,
        method_id: String,
        name: String,
        amount_cents: u64,
        granted_by: String,
    },
    /// What the sale a request pays for costs the shop, written with its
    /// `PaymentRequested` when the shop said what some of the goods cost
    /// it. Written by the dashboard, never a shopper, and told to no
    /// storefront.
    CostsReckoned {
        request_id: String,
        costs: OrderCosts,
        reckoned_by: String,
    },
    /// The checkout offer each line of a request's payment is priced by, in
    /// the lines' order (`None` for a line at the shop's price), written
    /// with its `PaymentRequested` when an offer prices one of them.
    OffersGranted {
        request_id: String,
        offers: Vec<Option<String>>,
        granted_by: String,
    },
    /// The payment of a request was cancelled with the provider before the
    /// shopper confirmed it: what the checkout held (the goods, the
    /// discount's use) had lapsed, so the card form it was opened for is
    /// closed rather than left to charge for goods it may not get. The
    /// shopper asks to pay again to go on. Written by the dashboard, never
    /// a shopper.
    PaymentCancelled {
        request_id: String,
        payment_id: String,
        cancelled_by: String,
    },
    /// The payment of a request is to go back to the shopper, before the
    /// provider is asked: it buys nothing. `code` says why: a second payment
    /// of a cart that is an order already (`duplicate_payment`), one that
    /// does not hold what the cart was priced at (`amount_mismatch`), or one
    /// authorized too late, what its checkout held (the goods, the discount's
    /// use) having lapsed and gone to someone else (`out_of_stock`,
    /// `discount_exhausted`, `discount_already_used`). Settled by the
    /// `PaymentReturned` that follows; meanwhile the payment makes no order,
    /// and whoever comes next (the provider telling again, its word that the
    /// hold went, the sweep) gives it back under this code. Written by the
    /// dashboard, never a shopper.
    PaymentReturnRequested {
        request_id: String,
        payment_id: String,
        code: String,
        requested_by: String,
    },
    /// The provider will not give the payment of a request back, for good
    /// (a disputed charge, say): `reason` is what it said. The return its
    /// `PaymentReturnRequested` asked for is settled, nothing more is tried,
    /// and the merchant settles it in the provider's own dashboard; the
    /// order of the cart, if it has one, shows it. Written by the dashboard,
    /// never a shopper.
    PaymentReturnRefused {
        request_id: String,
        payment_id: String,
        reason: String,
        refused_by: String,
    },
    /// The provider holds the refund a payment went back by
    /// (`PaymentReturned` with a `refund_id`) and has not made it yet: a
    /// bank transfer back that takes days. Ended by
    /// `PaymentReturnConfirmed` or `PaymentReturnFailed`; meanwhile the cart
    /// is not dropped for idleness. Written by the dashboard, never a
    /// shopper.
    PaymentReturnAwaited {
        request_id: String,
        payment_id: String,
        refund_id: String,
        awaited_by: String,
    },
    /// The provider made a refund the cart awaited (`PaymentReturnAwaited`).
    /// Written by the dashboard, never a shopper.
    PaymentReturnConfirmed {
        request_id: String,
        payment_id: String,
        refund_id: String,
        confirmed_by: String,
    },
    /// The provider could not make the refund a payment went back by: the
    /// money (`amount_cents` of `currency`) is back on the shop's balance
    /// with the provider and the shopper, who paid and has no order for it,
    /// has nothing, so the shop owes it to them another way. `reason` is the
    /// provider's word for why, when it gave one. It may come weeks after
    /// the return, so a cart dropped since (`Expired`) still takes it, and
    /// the telling that follows. Written by the dashboard, never a shopper.
    PaymentReturnFailed {
        request_id: String,
        payment_id: String,
        refund_id: String,
        amount_cents: u64,
        currency: String,
        reason: Option<String>,
        failed_by: String,
    },
    /// The shop's merchants are about to be mailed that a payment given
    /// back never arrived (`PaymentReturnFailed`). Written by the node that
    /// mails them, before the mail goes out, so the others following the
    /// tenant leave it be. Written by the dashboard, never a shopper.
    PaymentReturnFailureTold {
        request_id: String,
        payment_id: String,
        told_by: String,
    },
    /// A node took the request on: only `claimant` holds the goods and the
    /// code, opens the payment and answers, so the other nodes following the
    /// tenant leave it alone. Unanswered after
    /// [`CHECKOUT_CLAIM_SECS`](crate::CHECKOUT_CLAIM_SECS), the claim lapses
    /// and another node may take it on. Written by the dashboard, never a
    /// shopper.
    CheckoutClaimed {
        request_id: String,
        /// The node, as the dashboard names it (`node-2`): told the request
        /// again, after an error or a restart, it goes on under its claim.
        claimant: String,
        claimed_by: String,
    },
    /// Final: nobody touched the cart for as long as the dashboard keeps an
    /// idle one, and nothing about it could still move money (no payment
    /// open, none on its way back, no request to pay unanswered), so it is
    /// dropped. It takes no more changes but what becomes of a refund it
    /// gave a payment back by (`PaymentReturnFailed`), and to whoever still
    /// names it there is no such cart: a storefront starts another. Written by the
    /// dashboard, never a shopper.
    Expired {
        expired_by: String,
    },
}

/// An order. Its id derives from the cart it was placed from
/// ([`order_id`](crate::order_id)); it exists once the provider holds its
/// payment on the shopper's card, and the money is taken (`Paid`) at once,
/// or once a supplier has the goods. Anything irreversible done outside the
/// store (taking the money, giving it back, ordering from the supplier) is
/// first asked for here, at the version read, so two of them never cross.
#[evento::aggregate(name = "timada-orders/Order")]
pub enum Order {
    /// Everything about the sale, copied at the moment it was made.
    Placed {
        /// The short code a shopper and the merchant read (`K7Q4-MZP2`).
        reference: String,
        cart_id: String,
        email: String,
        shipping: ShippingAddress,
        /// What the shopper wrote for the merchant, if anything.
        note: Option<String>,
        lines: Vec<OrderLine>,
        /// The ISO-4217 code every line is priced in.
        currency: String,
        /// What the shopper owes, in minor units: the sum of the lines, less
        /// the discount of a `Discounted` written with it.
        total_cents: u64,
        /// The payment holding it on the shopper's card.
        payment: Payment,
        /// Who supplies some of its goods once placed (`aliexpress`): the
        /// money is taken once they are bought from it. `None`: taken at
        /// once.
        supplier: Option<String>,
        placed_by: String,
    },
    /// The provider is about to be asked to take the held payment. Settled
    /// by the `Paid` or `CaptureFailed` that follows; until then the order
    /// is not cancelled.
    CaptureRequested {
        payment_id: String,
        amount_cents: u64,
        requested_by: String,
    },
    /// The held payment was taken: the order is paid.
    Paid {
        payment_id: String,
        amount_cents: u64,
        paid_by: String,
    },
    /// The provider would not take the held payment; `reason` is what it
    /// said. It may be asked again.
    CaptureFailed {
        payment_id: String,
        reason: String,
        failed_by: String,
    },
    /// The order is to be cancelled. The money is settled first, the hold
    /// released or what was taken refunded, and only then is the order
    /// `Cancelled`; nothing else happens to it meanwhile.
    CancellationRequested {
        reason: String,
        requested_by: String,
    },
    /// The hold on the shopper's card went back, nothing taken. Written
    /// with the `Cancelled` it makes, unless the provider dropped it on its
    /// own while the supplier may have the order: the order then stays open
    /// for the merchant to settle.
    PaymentReleased {
        payment_id: String,
        released_by: String,
    },
    /// The goods are about to be ordered from `supplier` (`aliexpress`),
    /// written at the version read just before it is asked, on every try:
    /// a cancellation landing first refuses it, one landing after finds it.
    /// From then on the supplier may have the order, and the shopper no
    /// longer cancels it. Begun again while the one before never said how
    /// it went, that one may be there: the order counts it uncertain.
    SupplierOrderStarted {
        supplier: String,
        started_by: String,
    },
    /// The supplier surely refused the order (it did not take it):
    /// the shopper may cancel again, unless an earlier order to it may have
    /// gone through (`SupplierOrderUncertain`).
    SupplierOrderRefused {
        supplier: String,
        reason: String,
        refused_by: String,
    },
    /// The order to `supplier` begun last never said how it went (the
    /// supplier did not answer, or what asked it stopped or could not record
    /// the answer): the supplier may have it, whatever a later order to it is
    /// told, until the merchant rules it out.
    SupplierOrderUncertain {
        supplier: String,
        reason: String,
        marked_by: String,
    },
    /// The merchant looked at the supplier and found no order there: it
    /// surely has none, and the shopper may cancel again.
    SupplierOrderRuledOut {
        supplier: String,
        ruled_out_by: String,
    },
    /// A member bought the goods from `supplier` themselves, on its own
    /// site, and says so (#1249): nothing here asked it, and it has the
    /// order. From then on the order waits for nothing: it is neither told
    /// as one nobody sends, nor cancelled and refunded on its own, and the
    /// shopper no longer cancels it. `supplier_order_id` is the supplier's
    /// number for it, when the member gave one.
    SupplierOrderBoughtByHand {
        supplier: String,
        supplier_order_id: Option<String>,
        note: String,
        said_by: String,
    },
    /// The member who said the goods were bought by hand was mistaken: the
    /// supplier has no order for it after all, and the order stands as it
    /// did before they said so, its time counted again from now.
    SupplierOrderByHandTakenBack {
        supplier: String,
        taken_back_by: String,
    },
    /// The goods left; `tracking` is the parcel number (several, joined
    /// with `, `), if any, and `tracking_url` the carrier's page for it,
    /// only when the merchant gave one: the shop links to no other site.
    Fulfilled {
        tracking: Option<String>,
        tracking_url: Option<String>,
        fulfilled_by: String,
    },
    /// Final, once the money is settled: the hold released (written with
    /// `PaymentReleased`) or what was taken given back.
    Cancelled {
        reason: String,
        cancelled_by: String,
    },
    /// The order was paid with a discount code, written with `Placed`: its
    /// lines add up to `subtotal_cents`, `amount_cents` came off them.
    Discounted {
        discount_id: String,
        code: String,
        subtotal_cents: u64,
        amount_cents: u64,
        discounted_by: String,
    },
    /// The merchant asked for money to go back, before the provider is
    /// asked: the refund is made under `idempotency_key`, so asking the
    /// provider again (a retry after a failure, another node) gives the same
    /// refund. Settled by the `Refunded` that follows.
    RefundRequested {
        payment_id: String,
        amount_cents: u64,
        idempotency_key: String,
        requested_by: String,
    },
    /// The provider took a refund of the order's payment: the money is on
    /// its way back to the shopper, and the credit note is issued. A card's
    /// refund is made at once; a method that says days later whether it
    /// went through leaves it awaited (`RefundAwaited`), and any refund may
    /// still fail (`RefundFailed`).
    Refunded {
        payment_id: String,
        /// The provider's id of the refund.
        refund_id: String,
        amount_cents: u64,
        refunded_by: String,
    },
    /// The provider holds a refund the order recorded (`Refunded`) and has
    /// not made it yet: a bank transfer back that takes days. Written with
    /// the `Refunded` it speaks of, or after it. Ended by `RefundConfirmed`
    /// or `RefundFailed`. Written by the dashboard, never a shopper.
    RefundAwaited {
        refund_id: String,
        awaited_by: String,
    },
    /// The provider made a refund the order awaited (`RefundAwaited`).
    /// Written by the dashboard, never a shopper.
    RefundConfirmed {
        refund_id: String,
        confirmed_by: String,
    },
    /// The provider could not make a refund the order recorded (`Refunded`):
    /// the money is back on the shop's balance with the provider and the
    /// shopper has nothing, so the shop owes it to them another way. What
    /// was recorded stands, the credit note with it. `reason` is the
    /// provider's word for why, when it gave one. Written by the dashboard,
    /// never a shopper.
    RefundFailed {
        refund_id: String,
        amount_cents: u64,
        reason: Option<String>,
        failed_by: String,
    },
    /// The shop's merchants are about to be mailed that a refund failed
    /// (`RefundFailed`). Written by the node that mails them, before the
    /// mail goes out, so the others following the tenant leave it be.
    /// Written by the dashboard, never a shopper.
    RefundFailureTold { refund_id: String, told_by: String },
    /// A member says the money of a refund that failed (`RefundFailed`) was
    /// sent to the shopper another way, a bank transfer say, and how
    /// (`note`). No money moves through the provider and no document is
    /// issued: what the order recorded stands, the credit note with it.
    RefundPaidBack {
        refund_id: String,
        note: String,
        paid_back_by: String,
    },
    /// The provider holds a refund the order did not know (`by_refund_id`),
    /// of the money of one that failed (`refund_id`) and was not paid back
    /// yet: the merchant refunded the payment again at the provider. It is
    /// the failed refund made good, not a refund of its own: nothing more
    /// is counted as given back and no credit note follows. What it gives
    /// back beside is a `Refunded` of its own, in the same write; while the
    /// provider has not made it, a `RefundAwaited` of it says so. Were it to
    /// fail in turn, a `RefundFailed` of `refund_id` says so. Written by the
    /// dashboard, never a shopper.
    RefundMadeGood {
        refund_id: String,
        by_refund_id: String,
        made_good_by: String,
    },
    /// A member says the provider's refund `by_refund_id`, taken for a
    /// failed one made good (`RefundMadeGood`) because of its amount, was
    /// for something else. What it made good is owed again, and a `Refunded`
    /// of its own follows in the same write, with its credit note.
    RefundToldApart {
        by_refund_id: String,
        told_apart_by: String,
    },
    /// The order is billed at another address than its `shipping`, written
    /// with `Placed`; without it, the invoice goes to the shipping address.
    BillingAddressSet {
        billing: ShippingAddress,
        set_by: String,
    },
    /// What shipping the order was paid with, written with `Placed`: its
    /// total is the lines, less any discount, plus `amount_cents`.
    ShippingCharged {
        method_id: String,
        name: String,
        amount_cents: u64,
        charged_by: String,
    },
    /// The language the shopper checked out in, as its primary subtag
    /// (`fr`), written with `Placed`; the shop's mails about the order go
    /// out in it. Without it they go out in the shop's default language.
    LanguageSet { language: String, set_by: String },
    /// What the shopper paid with, as the provider names it (`card`,
    /// `ideal`, `paypal`), written with `Placed` when the provider said it:
    /// the order's invoice names it. Without it, the order only knows it
    /// was paid through the provider.
    PaidWith { method: String, told_by: String },
    /// The shopper asked for the shop's news at checkout, written with
    /// `Placed`: a confirmation link goes to the order's address.
    NewsletterOptInSet { set_by: String },
    /// The shopper's IANA time zone, written with `Placed` when their
    /// browser gave it.
    TimeZoneSet { time_zone: String, set_by: String },
    /// What brought the shopper to the shop, written with `Placed` when
    /// their checkout said it.
    SourceSet { source: OrderSource, set_by: String },
    /// The shopper's browser, written with `Placed` when their checkout
    /// gave it: the shopper allowed advertising, and the sale may be told
    /// to the shop's advertising platforms from the server.
    BrowserSet { browser: Browser, set_by: String },
    /// What the sale cost the shop, written with `Placed` when its payment
    /// was reckoned with costs: what the order left is told from it,
    /// whatever its products cost later.
    CostsKept { costs: OrderCosts, kept_by: String },
    /// The checkout offer each line was priced by, in the lines' order
    /// (`None` for a line at the shop's price), written with `Placed` when
    /// an offer priced one of them: how often an offer is taken is counted
    /// from it.
    OffersTaken {
        offers: Vec<Option<String>>,
        taken_by: String,
    },
    /// The merchant was told that the hold on the shopper's card
    /// (`payment_id`) lapses soon while the supplier may have the order.
    /// Written by the node that mails them, before the mail goes out and
    /// once per order, so the others following the tenant leave it be.
    /// Written by the dashboard, never a shopper.
    HoldLapseReminded {
        payment_id: String,
        reminded_by: String,
    },
    /// The merchants were told that the order, whose money was taken, waits
    /// with goods nobody will send: its supplier cannot fill some, with
    /// nothing offered in their place, or was never given the order. Written
    /// by the node that mails them, before the mail goes out, so the others
    /// following the tenant leave it be; once for each time it comes to
    /// that. Written by the dashboard, never a shopper.
    UnsentGoodsTold { told_by: String },
    /// The merchant collected the money outside timada (by bank transfer,
    /// say) for an order kept open once its hold lapsed while the supplier
    /// may have it: the order is paid, nothing taken through the provider,
    /// and its invoice is issued. `note` is what the merchant wrote of how.
    SettledOutside {
        note: Option<String>,
        settled_by: String,
    },
    /// The order's invoice, or the credit note of one of its refunds, could
    /// not be issued for a reason of the order's own (`reason`: what went
    /// wrong, in one line), and the dashboard gave up on it rather than hold
    /// every tenant's invoicing behind it. The merchant asks again
    /// (`InvoicingRequested`). Written by the dashboard, never a shopper.
    InvoicingFailed { reason: String, failed_by: String },
    /// The merchant asks for the order's documents to be issued again: the
    /// invoice if it has none, the credit note of every refund that has
    /// none. Clears `InvoicingFailed`.
    InvoicingRequested { requested_by: String },
    /// The supplier cannot fill the lines of this product and variant (it
    /// stopped selling it, ran out, or does not deliver it there); `reason`
    /// says which, for the merchant. Nothing was bought. Stands until the
    /// supplier is asked again, or the shopper answers an offer of
    /// replacements.
    LineUnfilled {
        product_id: String,
        variant_id: Option<String>,
        supplier: String,
        reason: String,
        found_by: String,
    },
    /// The shopper is offered `choices` in place of the lines of this
    /// product and variant, or their money back for them, and answers
    /// before `answer_before` (unix seconds): a member approved it, and the
    /// shopper is mailed. Offered again, the latest stands. The supplier is
    /// not asked for the order while an offer waits.
    ReplacementOffered {
        product_id: String,
        variant_id: Option<String>,
        choices: Vec<ReplacementChoice>,
        answer_before: u64,
        offered_by: String,
    },
    /// The offer is taken back before the shopper answered (the supplier has
    /// the goods again, or the merchant settles it otherwise).
    ReplacementWithdrawn {
        product_id: String,
        variant_id: Option<String>,
        withdrawn_by: String,
    },
    /// `choice` is sent in place of the lines of this product and variant:
    /// each becomes a line of it, as many, at its price and never more than
    /// the line cost. The order's discount keeps its share of the goods,
    /// and what the order is worth less is never taken from the card.
    ReplacementAccepted {
        product_id: String,
        variant_id: Option<String>,
        choice: ReplacementChoice,
        accepted_by: String,
    },
    /// The shopper chose their money back for the lines of this product and
    /// variant: they leave the order, which is worth that much less, its
    /// discount keeping its share of the goods left. An order they were all
    /// of keeps them and is cancelled whole (`CancellationRequested`,
    /// written with it).
    ReplacementDeclined {
        product_id: String,
        variant_id: Option<String>,
        declined_by: String,
    },
}

/// Where an order's parcels are, as their carrier last said: one stream per
/// order ([`shipment_id`](crate::shipment_id)), written by whoever follows the parcels (the
/// dashboard's AliExpress sweep, for the parcels AliExpress shipped). The
/// storefront shows it under the order. A read that finds the same steps
/// writes nothing, so a stream grows with the parcel's journey, not with the
/// reads.
#[evento::aggregate(name = "timada-orders/Shipment")]
pub enum Shipment {
    /// The journey as it was recorded before its steps had a time and a
    /// second wording: read as a [`ParcelFollowed`].
    #[evento(upcast_to = ParcelFollowed)]
    ParcelTracked {
        number: String,
        checkpoints: Vec<Checkpoint>,
        tracked_by: String,
    },
    /// The journey so far, whole, as last read, of the parcel `number` of
    /// the order `order_id` (the stream's id does not name it): its steps
    /// oldest first, in the carrier's English and, when `language` (`fr`)
    /// names one, in the language the order's page is read in. `carrier` is
    /// who carries it, when told; `expected_at` when it should arrive, in
    /// unix seconds, `0` when no one said.
    ParcelFollowed {
        order_id: String,
        number: String,
        carrier: String,
        expected_at: u64,
        language: String,
        steps: Vec<ParcelStep>,
        tracked_by: String,
    },
}

impl From<ParcelTracked> for ParcelFollowed {
    fn from(old: ParcelTracked) -> Self {
        // Recorded as the carrier listed them, the latest first on every
        // real parcel: turned over, as steps are kept since, so that the
        // last one says how far the parcel is. Steps of the same second
        // keep the order they happened in; one with no time stays in place.
        let mut steps: Vec<ParcelStep> = old.checkpoints.into_iter().map(Into::into).collect();
        let timed = |step: &&ParcelStep| step.at > 0;
        let first = steps.iter().find(timed).map(|step| step.at);
        let last = steps.iter().rev().find(timed).map(|step| step.at);
        if first > last {
            steps.reverse();
        }
        Self {
            // Not told then: nothing that needs the order follows these.
            order_id: String::new(),
            number: old.number,
            carrier: String::new(),
            expected_at: 0,
            language: String::new(),
            steps,
            tracked_by: old.tracked_by,
        }
    }
}

/// The index `reference → order`: one stream per reference, with the
/// deterministic id [`order_reference_id`](crate::order_reference_id).
#[evento::aggregate(name = "timada-orders/OrderReference")]
pub enum OrderReference {
    Claimed {
        order_id: String,
    },
    /// Given back: the order it was claimed for was placed at the same
    /// moment elsewhere, under another reference.
    Released {
        released_by: String,
    },
}

/// What the merchant's account at the provider offers a shopper, as last
/// read from it (#1113): the payment methods turned on there. One stream
/// per tenant store, with the id
/// [`payment_offer_id`](crate::payment_offer_id), written when a member
/// reads the account or connects it. Apart from
/// [`PaymentMethod`], which a shop's pages read: this is the dashboard's
/// to know, to say which method a country expects is missing.
#[evento::aggregate(name = "timada-orders/PaymentOffer")]
pub enum PaymentOffer {
    /// The methods the account has turned on, as the provider names them
    /// (`card`, `ideal`, `klarna`), sorted. Replaces what was read before.
    MethodsRead {
        methods: Vec<String>,
        read_by: String,
    },
}

/// How the tenant's shoppers pay, as their browsers need to know it before
/// any payment is open: the provider and the merchant's public key. One
/// stream per tenant store, with the id [`payment_method_id`](crate::payment_method_id).
/// The dashboard keeps it in step with the merchant's account; the secrets
/// never come here.
#[evento::aggregate(name = "timada-orders/PaymentMethod")]
pub enum PaymentMethod {
    /// Replaces what was there.
    PaymentsEnabled {
        /// `stripe`.
        provider: String,
        /// Public: what a shopper's browser loads the payment form with.
        publishable_key: String,
        enabled_by: String,
    },
    PaymentsDisabled {
        disabled_by: String,
    },
}

/// Whether the tenant sells to businesses: a shopper who gives an EU VAT
/// number is invoiced without VAT under reverse charge. One stream per
/// tenant store, with the id [`business_buyers_id`](crate::business_buyers_id);
/// no stream means the shop does not.
#[evento::aggregate(name = "timada-orders/BusinessBuyers")]
pub enum BusinessBuyers {
    BusinessBuyersAccepted { accepted_by: String },
    BusinessBuyersRefused { refused_by: String },
}

/// What the shop says of returns, as data search engines read beside its
/// offers: for how long a buyer may send goods back, and who pays for it.
/// One stream per tenant store, with the id
/// [`return_policy_id`](crate::return_policy_id); no stream means it states
/// none.
#[evento::aggregate(name = "timada-orders/ReturnPolicy")]
pub enum ReturnPolicy {
    ReturnPolicySet {
        /// Days from the delivery.
        days: u32,
        /// The shop pays for the way back.
        free: bool,
        set_by: String,
    },
    ReturnPolicyCleared {
        cleared_by: String,
    },
}

/// An export the shop sends out on its own: its orders, its customers or
/// its newsletter's subscribers, each day, week or month, for the days
/// since the one before. One stream per kind of export in a tenant store,
/// with the id [`export_schedule_id`](crate::export_schedule_id); no stream
/// means none was ever scheduled. Scheduled by an owner of the shop; the
/// runs are written by the dashboard.
#[evento::aggregate(name = "timada-orders/ExportSchedule")]
pub enum ExportSchedule {
    /// The schedule whole, as it stands from now on: what the one before
    /// sent, or was sending, is not this one's.
    ExportScheduled {
        /// `orders`, `customers` or `newsletter`.
        what: String,
        /// `daily`, `weekly` or `monthly`.
        every: String,
        /// The address a mail says the file is ready to, with a link to it;
        /// the file never travels by mail.
        mail: Option<String>,
        /// The address the file is posted to, sealed by the host (base64);
        /// it wins over `mail`.
        url_sealed: Option<String>,
        /// The first day the first export covers (`2026-11-16`).
        since_day: String,
        /// Unix seconds the first export may go out at.
        due_at: u64,
        scheduled_by: String,
    },
    ExportUnscheduled {
        unscheduled_by: String,
    },
    /// A node took the export of these days (both included) to send: the
    /// claim on it. `attempt` counts from 1; `started_at` is the clock of
    /// the node that took it, in unix seconds.
    ExportRunStarted {
        first_day: String,
        last_day: String,
        attempt: u32,
        started_at: u64,
        started_by: String,
    },
    /// The run was taken where it goes, at `delivered_at`. `due_at`: unix
    /// seconds the next export may go out at.
    ExportRunDelivered {
        delivered_at: u64,
        due_at: u64,
        delivered_by: String,
    },
    /// The run was not taken. Tried again at `retry_at` (unix seconds), or
    /// given up when `None`: the schedule then moves on, and `due_at` is
    /// when the next export may go out.
    ExportRunFailed {
        reason: String,
        failed_at: u64,
        retry_at: Option<u64>,
        due_at: u64,
        failed_by: String,
    },
}

/// Where the tenant's storefront lives, so the mails the dashboard sends a
/// shopper can link back to it. One stream per tenant store, with the id
/// [`storefront_id`](crate::storefront_id); no stream means no link.
#[evento::aggregate(name = "timada-orders/Storefront")]
pub enum Storefront {
    /// `url` is absolute, without a trailing `/` (`https://shop.example`).
    StorefrontAddressSet {
        url: String,
        set_by: String,
    },
    StorefrontAddressCleared {
        cleared_by: String,
    },
}

/// The mail `mail` about one order, owed to its shopper: its confirmation,
/// its payment taken, its shipment, its cancellation. One stream per order
/// and mail, with the id [`order_mail_id`](crate::order_mail_id). The order's
/// own events owe the mail; a subscription on every node sees them, and the
/// node that writes the claim first is the one that sends, then records how
/// it went ([`timada_core::Sending`]), so a shopper gets each mail once
/// however many nodes follow the tenant.
#[evento::aggregate(name = "timada-orders/OrderMail")]
pub enum OrderMail {
    /// What the stream is about, written with the first claim: the mail
    /// `mail` ([`ShopMailKind`](timada_tenancy::ShopMailKind) key) about
    /// `order_id`, worth sending until `expires_at` (unix seconds), after
    /// which no retry is made.
    Owed {
        order_id: String,
        mail: String,
        expires_at: u64,
    },
    /// Node `by` took the sending, until `until` should it never say how it
    /// went.
    MailClaimed { by: String, until: u64 },
    /// The mail was handed to the mail server.
    MailSent,
    /// The mail server refused the address for good; `reason` is what it
    /// said.
    MailUndeliverable { reason: String },
    /// The send failed for a reason worth a retry (`reason` says which),
    /// after `attempts` tries in all; the next may be made at `retry_at`
    /// (unix seconds).
    MailDeferred {
        retry_at: u64,
        attempts: u32,
        reason: String,
    },
    /// Given up on after `attempts` tries: the last failed with `reason` and
    /// no retry is left.
    MailFailed { reason: String, attempts: u32 },
}

/// What the shop's shipping methods are called in one more language of the
/// shop: one stream per language, with the id
/// [`shipping_names_id`](crate::shipping_names_id). A method's own stream
/// keeps its name in the main language, its price and its countries; a
/// method with no name here is read by that one.
#[evento::aggregate(name = "timada-orders/ShippingNames")]
pub enum ShippingNames {
    /// An empty `name` goes back to the main language's.
    MethodNamed {
        language: String,
        method_id: String,
        name: String,
        named_by: String,
    },
}

/// How the tenant ships: the methods a shopper picks one of at checkout.
/// One stream per tenant store, with the id
/// [`shipping_methods_id`](crate::shipping_methods_id), so a quote reads them
/// all in one load; no stream (or none left) means shipping is included.
/// `countries` empty means every country.
#[evento::aggregate(name = "timada-orders/ShippingMethods")]
pub enum ShippingMethods {
    MethodAdded {
        method_id: String,
        name: String,
        price_cents: u64,
        currency: String,
        countries: Vec<String>,
        /// Free once the goods, less any discount, reach this amount.
        free_above_cents: Option<u64>,
        added_by: String,
    },
    /// Replaces everything the method was.
    MethodChanged {
        method_id: String,
        name: String,
        price_cents: u64,
        currency: String,
        countries: Vec<String>,
        free_above_cents: Option<u64>,
        changed_by: String,
    },
    MethodRemoved {
        method_id: String,
        removed_by: String,
    },
}

/// The notice, to a shop's owners, that its sales into a state of the
/// United States near or passed the state's sales tax threshold (#869):
/// one stream per shop, year, state and mark, with the deterministic id
/// [`sales_tax_notice_id`](crate::sales_tax_notice_id), so the owners are
/// told once of each, in the platform's own streams. The sweep that sets
/// the sales against the thresholds owes it; it is mailed by a subscription
/// on every node of the work group: the node that writes the claim first is
/// the one that mails, then records how it went ([`timada_core::Sending`]).
pub mod sales_tax {
    #[evento::aggregate(name = "timada-orders/SalesTaxNotice")]
    pub enum SalesTaxNotice {
        /// What the stream is about: the sales of the shop delivered in
        /// `state` over `year` stand near the state's threshold, or
        /// `passed` it, at `amount_usd_cents` over `sales` sales when the
        /// sweep counted them; worth sending until `expires_at` (unix
        /// seconds).
        Owed {
            tenant_id: String,
            year: u16,
            state: String,
            passed: bool,
            amount_usd_cents: u64,
            sales: u64,
            expires_at: u64,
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
