//! The mails a shop sends its shoppers, as the merchant words them.
//!
//! A template is a subject and a whole HTML document in a small, sandboxed
//! template language (`{{ order.reference }}`, `{% for line in order.lines
//! %}`). Each mail has its documented set of variables; a template naming any
//! other is refused when saved. Variables are HTML-escaped, so what a shopper
//! typed (a note, an address) can never add markup, and the template itself
//! may not carry scripts, frames, forms or event handlers. That last check
//! runs on the template as written and again on every mail it renders: the
//! template language can spell a tag out of pieces (`<{% if true
//! %}script{% endif %}>`), and only the output shows what a mail client
//! will read.
//!
//! The merchant may also write the mail's plain-text part, a template over
//! the same variables printed as they are. Without it, the text is derived
//! from the HTML.
//!
//! A shop without its own template sends the built-in one, which words the
//! mails as they always were.

use std::cell::RefCell;
use std::collections::HashSet;

use lol_html::{RewriteStrSettings, element, rewrite_str};
use minijinja::value::Serde;
use minijinja::{AutoEscape, Environment, UndefinedBehavior, Value};
use serde::Serialize;

/// The longest subject a template may have, in characters.
pub const MAX_MAIL_SUBJECT_LEN: usize = 200;
/// The largest HTML a template may have, in bytes.
pub const MAX_MAIL_HTML_LEN: usize = 100 * 1024;
/// The largest plain-text part a template may have, in bytes.
pub const MAX_MAIL_TEXT_LEN: usize = 100 * 1024;
/// How much work one render may do before it is stopped, so a runaway
/// `{% for %}` can't hold a mail up.
const RENDER_FUEL: u64 = 200_000;
/// Functions the template language provides, which the variable check
/// must not mistake for unknown variables.
const GLOBALS: [&str; 4] = ["range", "dict", "namespace", "loop"];

/// One of the mails a shop sends its shoppers. Stored by [`key`](Self::key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShopMailKind {
    ShopperCode,
    OrderConfirmation,
    /// The money of an order was taken: its invoice is there to read.
    OrderPaid,
    /// An order was cancelled, by anyone: the shopper is told whether
    /// money goes back or nothing was charged.
    OrderCancelled,
    /// The supplier no longer has goods of an order: the shopper is
    /// offered other products of the shop in their place, or their money
    /// back for them.
    OrderReplacement,
    /// Goods the supplier will not send left an order that goes on without
    /// them, and the shopper did not say so themselves on the shop: a
    /// member took them out, or nobody offered or answered anything in
    /// time. Which goods, and what goes back to the shopper for them.
    OrderGoodsRemoved,
    /// Goods of an order already invoiced were replaced by others: the
    /// credit note that takes back what did not go and the invoice of what
    /// was sent in its place were issued, and wait on the order's page.
    OrderDocuments,
    /// An order left: its parcel number and where to follow it.
    OrderShipped,
    /// A parcel is with the courier who brings it to the door. Like the
    /// four after it, one of [`PARCEL_MAILS`](Self::PARCEL_MAILS): sent
    /// unless the shop turned it off, once per parcel (but for the last).
    ParcelOutForDelivery,
    /// A parcel waits for the shopper at a pick-up point.
    ParcelToCollect,
    /// A parcel was delivered.
    ParcelDelivered,
    /// A parcel could not be handed over, is going back, or is held or
    /// lost.
    ParcelProblem,
    /// A parcel on its way has news: its latest steps, at most once a day.
    ParcelUpdate,
    ReviewRequest,
    NewsletterConfirmation,
    /// A campaign of the shop's newsletter. Not one of [`ALL`](Self::ALL):
    /// the merchant writes each campaign, there is no shop-wide template to
    /// edit; its default is what a new campaign starts from.
    Newsletter,
    /// A mail an automation scenario sends about an order (or a review of
    /// one). Not one of [`ALL`](Self::ALL), like [`Newsletter`](Self::Newsletter):
    /// each step's copy is the merchant's.
    AutomationOrder,
    /// A mail an automation scenario sends a customer, a subscriber or a
    /// visitor who wrote, with nothing of an order. Not one of
    /// [`ALL`](Self::ALL).
    AutomationCustomer,
}

/// A variable a template may use, as the editor lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailVariable {
    pub name: &'static str,
    pub description: &'static str,
}

const SHOP_VARIABLES: [MailVariable; 4] = [
    MailVariable {
        name: "shop.name",
        description: "The shop's name.",
    },
    MailVariable {
        name: "shop.logo_url",
        description: "The address of the shop's logo, when it has one: \
                      <img src=\"{{ shop.logo_url }}\">. Check it with {% if shop.logo_url %}.",
    },
    MailVariable {
        name: "shop.accent",
        description: "The shop's accent colour (#rrggbb), when it has one.",
    },
    MailVariable {
        name: "shop.footer",
        description: "The footer text all the shop's mails share, when it has one.",
    },
];

const SHOPPER_CODE_VARIABLES: [MailVariable; 2] = [
    MailVariable {
        name: "code",
        description: "The sign-in code.",
    },
    MailVariable {
        name: "valid_minutes",
        description: "How many minutes the code works for.",
    },
];

const ADDRESS_FIELDS: [&str; 6] = ["name", "line1", "line2", "postal_code", "city", "country"];

const ORDER_VARIABLES: [MailVariable; 12] = [
    MailVariable {
        name: "order.reference",
        description: "The order's reference.",
    },
    MailVariable {
        name: "order.lines",
        description: "The lines, a list: {% for line in order.lines %} … {% endfor %}, \
                      each with line.name, line.variant (may be empty), line.quantity \
                      and line.amount.",
    },
    MailVariable {
        name: "order.subtotal",
        description: "The lines' total, before discount and shipping.",
    },
    MailVariable {
        name: "order.discount",
        description: "The discount, when a code was used: order.discount.code and \
                      order.discount.amount. Check it with {% if order.discount %}.",
    },
    MailVariable {
        name: "order.shipping_method",
        description: "The shipping method, when there is one: order.shipping_method.name, \
                      order.shipping_method.amount and order.shipping_method.free.",
    },
    MailVariable {
        name: "order.total",
        description: "The order's total, what the shopper pays.",
    },
    MailVariable {
        name: "order.delivery",
        description: "How many days delivery takes, when the shop says: \
                      order.delivery.min_days and order.delivery.max_days (the same \
                      number when the shop gives one). Check it with {% if order.delivery %}.",
    },
    MailVariable {
        name: "order.shipping_address",
        description: "Where the order goes: .name, .line1, .line2 (may be empty), \
                      .postal_code, .city and .country.",
    },
    MailVariable {
        name: "order.billing_address",
        description: "The billing address when it differs, with the same fields. \
                      Check it with {% if order.billing_address %}.",
    },
    MailVariable {
        name: "order.note",
        description: "The shopper's note, may be empty.",
    },
    MailVariable {
        name: "order.email",
        description: "The shopper's e-mail address.",
    },
    MailVariable {
        name: "link",
        description: "The order's page on the shop, when the shop has an address.",
    },
];

const PAYMENT_HELD: MailVariable = MailVariable {
    name: "payment_held",
    description: "Whether the shopper's money is only held for now: it is taken once the \
                  shop confirms the order. False when it was taken at checkout (a payment method \
                  that cannot hold money). Check it with {% if payment_held %}.",
};

const TAXES_AT_DELIVERY: MailVariable = MailVariable {
    name: "taxes_at_delivery",
    description: "Whether VAT and customs duty are asked of the shopper when the parcel is \
                  delivered, on goods the total paid holds no VAT for: a parcel taxed when it \
                  is imported. Check it with {% if taxes_at_delivery %}.",
};

const REFUNDED: MailVariable = MailVariable {
    name: "refunded",
    description: "Whether money goes back to the shopper (it was taken); otherwise nothing was \
                  charged. Check it with {% if refunded %}.",
};

const REPLACEMENT_VARIABLES: [MailVariable; 3] = [
    MailVariable {
        name: "replacements",
        description: "The goods the supplier no longer has, a list: \
                      {% for item in replacements %} … {% endfor %}, each with item.name, \
                      item.variant (may be empty), item.quantity and item.choices, the \
                      products offered in its place: {% for choice in item.choices %} \
                      {{ choice.name }} {{ choice.variant }} {{ choice.price }} {% endfor %}; \
                      choice.back is what the order is worth less with it, when it is cheaper.",
    },
    MailVariable {
        name: "answer_before",
        description: "The day the shopper chooses before, written out: past it, the order is \
                      cancelled and nothing charged, or, once its money was taken, the goods \
                      are refunded and the rest of the order goes on.",
    },
    MailVariable {
        name: "paid",
        description: "Whether the order's money was taken already: what the shopper is owed \
                      back is then refunded. Check it with {% if paid %}.",
    },
];

const GOODS_REMOVED_VARIABLES: [MailVariable; 5] = [
    MailVariable {
        name: "goods.name",
        description: "The product that left the order, as it was sold.",
    },
    MailVariable {
        name: "goods.variant",
        description: "Its variant, when it has one. Check it with {% if goods.variant %}.",
    },
    MailVariable {
        name: "goods.quantity",
        description: "How many of it left the order.",
    },
    MailVariable {
        name: "back",
        description: "What the order is worth less without them, worded with its currency, \
                      when it is worth less. Check it with {% if back %}.",
    },
    MailVariable {
        name: "paid",
        description: "Whether the order's money was taken already: `back` is then refunded; \
                      otherwise it is never charged. Check it with {% if paid %}.",
    },
];

const DOCUMENTS_VARIABLES: [MailVariable; 6] = [
    MailVariable {
        name: "credit_note",
        description: "The number of the credit note that takes back the goods that were not sent.",
    },
    MailVariable {
        name: "invoice",
        description: "The number of the invoice of the goods sent in their place.",
    },
    MailVariable {
        name: "goods.name",
        description: "The product that was not sent, as it was sold.",
    },
    MailVariable {
        name: "goods.variant",
        description: "Its variant, when it has one. Check it with {% if goods.variant %}.",
    },
    MailVariable {
        name: "goods.quantity",
        description: "How many of it were replaced.",
    },
    MailVariable {
        name: "sent",
        description: "The product sent in its place, with its variant when it has one.",
    },
];

const TRACKING_VARIABLES: [MailVariable; 2] = [
    MailVariable {
        name: "tracking",
        description: "The parcel number, when the shop gave one. Check it with {% if tracking %}.",
    },
    MailVariable {
        name: "tracking_url",
        description: "The carrier's page for the parcel, when the shop gave one at fulfilment: \
                      <a href=\"{{ tracking_url }}\">. The order's page shows the parcel's \
                      steps either way.",
    },
];

const PARCEL_VARIABLES: [MailVariable; 3] = [
    MailVariable {
        name: "parcel.number",
        description: "The parcel's number.",
    },
    MailVariable {
        name: "parcel.news",
        description: "What the carrier last said of the parcel, when it said it in the mail's \
                      language. Check it with {% if parcel.news %}.",
    },
    MailVariable {
        name: "parcel.steps",
        description: "The parcel's latest steps that its carrier worded in the mail's language,                       the newest first, five at most, a list that may be empty:                       {% for step in parcel.steps %} {{ step.date }} {{ step.text }} {% endfor %}.                       A step's date may be missing.",
    },
];

const REVIEW_REQUEST_VARIABLES: [MailVariable; 4] = [
    MailVariable {
        name: "order.reference",
        description: "The order's reference.",
    },
    MailVariable {
        name: "products",
        description: "The names of the products not reviewed yet, a list: \
                      {% for product in products %} … {% endfor %}.",
    },
    MailVariable {
        name: "link",
        description: "The page where the shopper reviews the order.",
    },
    MailVariable {
        name: "valid_days",
        description: "How many days the link works for.",
    },
];

const NEWSLETTER_CONFIRMATION_VARIABLES: [MailVariable; 2] = [
    MailVariable {
        name: "link",
        description: "The page where the shopper confirms they want the shop's news.",
    },
    MailVariable {
        name: "valid_days",
        description: "How many days the link works for.",
    },
];

const NEWSLETTER_VARIABLES: [MailVariable; 2] = [
    MailVariable {
        name: "unsubscribe_url",
        description: "The page where the subscriber leaves the list. Every campaign links to it.",
    },
    MailVariable {
        name: "new_products",
        description: "The products put on sale since the last edition (the last 30 days for \
                      a campaign sent at once), newest first, at most 12, a list: \
                      {% for product in new_products %} <a href=\"{{ product.url }}\">\
                      {{ product.name }}</a> {{ product.price }} {% endfor %}; \
                      {{ product.image_url }} is its first picture, when it has one.",
    },
];

const AUTOMATION_UNSUBSCRIBE: MailVariable = MailVariable {
    name: "unsubscribe_url",
    description: "The page where the customer stops the shop's automated mails. Every \
                  automated mail links to it.",
};

const AUTOMATION_DISCOUNT: MailVariable = MailVariable {
    name: "discount",
    description: "The code a \"Create a discount code\" step made earlier in the run, when \
                  one did: {% if discount %} … {{ discount.code }}, {{ discount.value }} off \
                  until {{ discount.ends }} … {% endif %}.",
};

const AUTOMATION_CUSTOMER_VARIABLES: [MailVariable; 2] =
    [AUTOMATION_UNSUBSCRIBE, AUTOMATION_DISCOUNT];

impl ShopMailKind {
    pub const ALL: [Self; 15] = [
        Self::ShopperCode,
        Self::OrderConfirmation,
        Self::OrderPaid,
        Self::OrderCancelled,
        Self::OrderReplacement,
        Self::OrderGoodsRemoved,
        Self::OrderDocuments,
        Self::OrderShipped,
        Self::ParcelOutForDelivery,
        Self::ParcelToCollect,
        Self::ParcelDelivered,
        Self::ParcelProblem,
        Self::ParcelUpdate,
        Self::ReviewRequest,
        Self::NewsletterConfirmation,
    ];

    /// The mails about a parcel's journey: each goes out unless the shop
    /// turns it off ([`TenantState::sends_parcel_mail`](crate::TenantState::sends_parcel_mail)).
    pub const PARCEL_MAILS: [Self; 5] = [
        Self::ParcelOutForDelivery,
        Self::ParcelToCollect,
        Self::ParcelDelivered,
        Self::ParcelProblem,
        Self::ParcelUpdate,
    ];

    /// Whether it is one of [`PARCEL_MAILS`](Self::PARCEL_MAILS).
    pub fn is_parcel_mail(self) -> bool {
        Self::PARCEL_MAILS.contains(&self)
    }

    /// The stored name, frozen once shipped.
    pub fn key(self) -> &'static str {
        match self {
            Self::ShopperCode => "shopper_code",
            Self::OrderConfirmation => "order_confirmation",
            Self::OrderPaid => "order_paid",
            Self::OrderCancelled => "order_cancelled",
            Self::OrderReplacement => "order_replacement",
            Self::OrderGoodsRemoved => "order_goods_removed",
            Self::OrderDocuments => "order_documents",
            Self::OrderShipped => "order_shipped",
            Self::ParcelOutForDelivery => "parcel_out_for_delivery",
            Self::ParcelToCollect => "parcel_to_collect",
            Self::ParcelDelivered => "parcel_delivered",
            Self::ParcelProblem => "parcel_problem",
            Self::ParcelUpdate => "parcel_update",
            Self::ReviewRequest => "review_request",
            Self::NewsletterConfirmation => "newsletter_confirmation",
            Self::Newsletter => "newsletter",
            Self::AutomationOrder => "automation_order",
            Self::AutomationCustomer => "automation_customer",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ShopperCode => "Sign-in code",
            Self::OrderConfirmation => "Order confirmation",
            Self::OrderPaid => "Payment taken",
            Self::OrderCancelled => "Order cancelled",
            Self::OrderReplacement => "Replacement offered",
            Self::OrderGoodsRemoved => "Goods taken out",
            Self::OrderDocuments => "New documents",
            Self::OrderShipped => "Order shipped",
            Self::ParcelOutForDelivery => "Parcel out for delivery",
            Self::ParcelToCollect => "Parcel ready to collect",
            Self::ParcelDelivered => "Parcel delivered",
            Self::ParcelProblem => "Parcel in trouble",
            Self::ParcelUpdate => "Parcel on its way: daily news",
            Self::ReviewRequest => "Review request",
            Self::NewsletterConfirmation => "Newsletter confirmation",
            Self::Newsletter => "Newsletter",
            Self::AutomationOrder => "Automated mail about an order",
            Self::AutomationCustomer => "Automated mail to a customer",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ShopperCode => "Sent when a shopper signs in to their account.",
            Self::OrderConfirmation => "Sent once an order is placed.",
            Self::OrderPaid => "Sent once an order's payment is taken, with its invoice.",
            Self::OrderCancelled => {
                "Sent when an order is cancelled, saying whether money goes back."
            }
            Self::OrderReplacement => {
                "Sent when the supplier no longer has goods of an order: the products offered in their place, or the money back, and until when to choose."
            }
            Self::OrderGoodsRemoved => {
                "Sent when goods the supplier will not send leave an order that goes on without them, unless the shopper took them out themselves: which goods, and what goes back for them."
            }
            Self::OrderDocuments => {
                "Sent when goods of an order already invoiced are replaced by others: the credit note and the invoice issued for the exchange, and where to find them."
            }
            Self::OrderShipped => {
                "Sent once an order leaves, with its parcel number and where to follow it."
            }
            Self::ParcelOutForDelivery => {
                "Sent when a parcel is with the courier who brings it to the door."
            }
            Self::ParcelToCollect => "Sent when a parcel waits at a pick-up point.",
            Self::ParcelDelivered => "Sent when a parcel is delivered.",
            Self::ParcelProblem => {
                "Sent when a parcel could not be handed over, is going back, or is held or lost."
            }
            Self::ParcelUpdate => {
                "Sent while a parcel is on its way, when its carrier has news: at most once a day per parcel."
            }
            Self::ReviewRequest => "Sent after an order is fulfilled, asking for a review.",
            Self::NewsletterConfirmation => {
                "Sent when a shopper asks for the shop's news, to confirm their address."
            }
            Self::Newsletter => "A campaign, sent to the confirmed subscribers.",
            Self::AutomationOrder => "Sent by an automation scenario, about an order.",
            Self::AutomationCustomer => "Sent by an automation scenario to a customer.",
        }
    }

    /// What the template may use: the shop's variables, then the mail's own.
    pub fn variables(self) -> Vec<MailVariable> {
        let order_and = |extra: &[MailVariable]| -> Vec<MailVariable> {
            SHOP_VARIABLES
                .iter()
                .chain(&ORDER_VARIABLES)
                .chain(extra)
                .copied()
                .collect()
        };
        let own: &[MailVariable] = match self {
            Self::ShopperCode => &SHOPPER_CODE_VARIABLES,
            Self::OrderConfirmation => return order_and(&[PAYMENT_HELD, TAXES_AT_DELIVERY]),
            Self::OrderPaid => return order_and(&[]),
            Self::OrderCancelled => return order_and(&[REFUNDED]),
            Self::OrderReplacement => return order_and(&REPLACEMENT_VARIABLES),
            Self::OrderGoodsRemoved => return order_and(&GOODS_REMOVED_VARIABLES),
            Self::OrderDocuments => return order_and(&DOCUMENTS_VARIABLES),
            Self::OrderShipped => return order_and(&TRACKING_VARIABLES),
            Self::ParcelOutForDelivery
            | Self::ParcelToCollect
            | Self::ParcelDelivered
            | Self::ParcelProblem
            | Self::ParcelUpdate => return order_and(&PARCEL_VARIABLES),
            Self::ReviewRequest => &REVIEW_REQUEST_VARIABLES,
            Self::NewsletterConfirmation => &NEWSLETTER_CONFIRMATION_VARIABLES,
            Self::Newsletter => &NEWSLETTER_VARIABLES,
            Self::AutomationOrder => {
                return SHOP_VARIABLES
                    .iter()
                    .chain(&ORDER_VARIABLES)
                    .chain([&AUTOMATION_UNSUBSCRIBE, &AUTOMATION_DISCOUNT])
                    .copied()
                    .collect();
            }
            Self::AutomationCustomer => &AUTOMATION_CUSTOMER_VARIABLES,
        };
        SHOP_VARIABLES.iter().chain(own).copied().collect()
    }

    /// The variables a link may point at whole (`href="{{ link }}"`).
    fn url_variables(self) -> &'static [&'static str] {
        match self {
            Self::ShopperCode => &["shop.logo_url"],
            Self::OrderConfirmation
            | Self::OrderPaid
            | Self::OrderCancelled
            | Self::OrderReplacement
            | Self::OrderGoodsRemoved
            | Self::OrderDocuments
            | Self::ParcelOutForDelivery
            | Self::ParcelToCollect
            | Self::ParcelDelivered
            | Self::ParcelProblem
            | Self::ParcelUpdate
            | Self::ReviewRequest
            | Self::NewsletterConfirmation => &["link", "shop.logo_url"],
            Self::OrderShipped => &["link", "tracking_url", "shop.logo_url"],
            Self::Newsletter => &[
                "unsubscribe_url",
                "shop.logo_url",
                "product.url",
                "product.image_url",
            ],
            Self::AutomationCustomer => &["unsubscribe_url", "shop.logo_url"],
            Self::AutomationOrder => &["unsubscribe_url", "link", "shop.logo_url"],
        }
    }

    /// Every path a template may look up, the nested fields included.
    fn allowed_paths(self) -> HashSet<String> {
        let mut paths: HashSet<String> = self
            .variables()
            .iter()
            .map(|variable| variable.name.to_owned())
            .collect();
        if matches!(self, Self::AutomationOrder | Self::AutomationCustomer) {
            for field in ["code", "value", "ends"] {
                paths.insert(format!("discount.{field}"));
            }
        }
        if matches!(
            self,
            Self::OrderConfirmation
                | Self::OrderPaid
                | Self::OrderCancelled
                | Self::OrderReplacement
                | Self::OrderGoodsRemoved
                | Self::OrderDocuments
                | Self::OrderShipped
                | Self::ParcelOutForDelivery
                | Self::ParcelToCollect
                | Self::ParcelDelivered
                | Self::ParcelProblem
                | Self::ParcelUpdate
                | Self::AutomationOrder
        ) {
            for field in ["code", "amount"] {
                paths.insert(format!("order.discount.{field}"));
            }
            for field in ["name", "amount", "free"] {
                paths.insert(format!("order.shipping_method.{field}"));
            }
            for field in ["min_days", "max_days"] {
                paths.insert(format!("order.delivery.{field}"));
            }
            for address in ["shipping_address", "billing_address"] {
                for field in ADDRESS_FIELDS {
                    paths.insert(format!("order.{address}.{field}"));
                }
            }
        }
        paths
    }

    pub fn default_subject(self) -> &'static str {
        match self {
            Self::ShopperCode => "Your sign-in code for {{ shop.name }}",
            Self::OrderConfirmation => "Your {{ shop.name }} order {{ order.reference }}",
            Self::OrderPaid => {
                "Payment received for your {{ shop.name }} order {{ order.reference }}"
            }
            Self::OrderCancelled => "Cancelled: your {{ shop.name }} order {{ order.reference }}",
            Self::OrderReplacement => {
                "Your choice is needed: your {{ shop.name }} order {{ order.reference }}"
            }
            Self::OrderGoodsRemoved => {
                "Part of your {{ shop.name }} order {{ order.reference }} cannot be sent"
            }
            Self::OrderDocuments => {
                "New documents for your {{ shop.name }} order {{ order.reference }}"
            }
            Self::OrderShipped => "Shipped: your {{ shop.name }} order {{ order.reference }}",
            Self::ParcelOutForDelivery => {
                "Out for delivery: your {{ shop.name }} order {{ order.reference }}"
            }
            Self::ParcelToCollect => {
                "Ready to collect: your {{ shop.name }} order {{ order.reference }}"
            }
            Self::ParcelDelivered => "Delivered: your {{ shop.name }} order {{ order.reference }}",
            Self::ParcelProblem => {
                "A problem with the delivery of your {{ shop.name }} order {{ order.reference }}"
            }
            Self::ParcelUpdate => "On its way: your {{ shop.name }} order {{ order.reference }}",
            Self::ReviewRequest => "How was your {{ shop.name }} order {{ order.reference }}?",
            Self::NewsletterConfirmation => "Confirm your subscription to {{ shop.name }}'s news",
            Self::Newsletter => "News from {{ shop.name }}",
            Self::AutomationOrder => "About your {{ shop.name }} order {{ order.reference }}",
            Self::AutomationCustomer => "A word from {{ shop.name }}",
        }
    }

    /// The languages this build words the shoppers' mails in
    /// ([`ALL`](Self::ALL)); a mail in any other language goes out in
    /// English unless the merchant worded it.
    pub const WORDED_IN: [&'static str; 6] = ["en", "fr", "de", "nl", "it", "es"];

    /// The built-in subject of a mail that goes out in `language`: in it
    /// when this build words the mail in it ([`WORDED_IN`](Self::WORDED_IN)),
    /// in English otherwise. A campaign starts from that wording too
    /// (#1119); an automation's mail starts from English in any language:
    /// the merchant writes it.
    pub fn default_subject_in(self, language: &str) -> &'static str {
        match (self, language) {
            (Self::Newsletter, "fr") => "Des nouvelles de {{ shop.name }}",
            (Self::ShopperCode, "fr") => "Votre code de connexion à {{ shop.name }}",
            (Self::OrderConfirmation, "fr") => {
                "Votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::OrderPaid, "fr") => {
                "Paiement reçu pour votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::OrderCancelled, "fr") => {
                "Annulée : votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::OrderReplacement, "fr") => {
                "Votre choix est attendu : votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::OrderGoodsRemoved, "fr") => {
                "Une partie de votre commande {{ order.reference }} chez {{ shop.name }} ne peut pas être envoyée"
            }
            (Self::OrderDocuments, "fr") => {
                "Nouveaux documents pour votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::OrderShipped, "fr") => {
                "Expédiée : votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::ParcelOutForDelivery, "fr") => {
                "En cours de livraison : votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::ParcelToCollect, "fr") => {
                "À retirer : votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::ParcelDelivered, "fr") => {
                "Livrée : votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::ParcelProblem, "fr") => {
                "Un problème de livraison pour votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::ParcelUpdate, "fr") => {
                "En route : votre commande {{ order.reference }} chez {{ shop.name }}"
            }
            (Self::ReviewRequest, "fr") => {
                "Que pensez-vous de votre commande {{ order.reference }} chez {{ shop.name }} ?"
            }
            (Self::NewsletterConfirmation, "fr") => {
                "Confirmez votre inscription à la newsletter de {{ shop.name }}"
            }
            (Self::Newsletter, "de") => "Neuigkeiten von {{ shop.name }}",
            (Self::ShopperCode, "de") => "Ihr Anmeldecode für {{ shop.name }}",
            (Self::OrderConfirmation, "de") => {
                "Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::OrderPaid, "de") => {
                "Zahlung eingegangen: Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::OrderCancelled, "de") => {
                "Storniert: Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::OrderReplacement, "de") => {
                "Ihre Wahl ist gefragt: Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::OrderGoodsRemoved, "de") => {
                "Ein Teil Ihrer Bestellung {{ order.reference }} bei {{ shop.name }} kann nicht geliefert werden"
            }
            (Self::OrderDocuments, "de") => {
                "Neue Belege zu Ihrer Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::OrderShipped, "de") => {
                "Versendet: Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::ParcelOutForDelivery, "de") => {
                "In Zustellung: Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::ParcelToCollect, "de") => {
                "Abholbereit: Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::ParcelDelivered, "de") => {
                "Zugestellt: Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::ParcelProblem, "de") => {
                "Problem bei der Lieferung Ihrer Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::ParcelUpdate, "de") => {
                "Unterwegs: Ihre Bestellung {{ order.reference }} bei {{ shop.name }}"
            }
            (Self::ReviewRequest, "de") => {
                "Wie gefällt Ihnen Ihre Bestellung {{ order.reference }} bei {{ shop.name }}?"
            }
            (Self::NewsletterConfirmation, "de") => {
                "Bestätigen Sie Ihre Anmeldung zum Newsletter von {{ shop.name }}"
            }
            (Self::Newsletter, "nl") => "Nieuws van {{ shop.name }}",
            (Self::ShopperCode, "nl") => "Je inlogcode voor {{ shop.name }}",
            (Self::OrderConfirmation, "nl") => {
                "Je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::OrderPaid, "nl") => {
                "Betaling ontvangen voor je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::OrderCancelled, "nl") => {
                "Geannuleerd: je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::OrderReplacement, "nl") => {
                "Je keuze is nodig: je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::OrderGoodsRemoved, "nl") => {
                "Een deel van je bestelling {{ order.reference }} bij {{ shop.name }} kan niet worden verzonden"
            }
            (Self::OrderDocuments, "nl") => {
                "Nieuwe documenten voor je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::OrderShipped, "nl") => {
                "Verzonden: je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::ParcelOutForDelivery, "nl") => {
                "Bezorger onderweg: je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::ParcelToCollect, "nl") => {
                "Klaar om af te halen: je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::ParcelDelivered, "nl") => {
                "Bezorgd: je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::ParcelProblem, "nl") => {
                "Een probleem met de bezorging van je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::ParcelUpdate, "nl") => {
                "Onderweg: je bestelling {{ order.reference }} bij {{ shop.name }}"
            }
            (Self::ReviewRequest, "nl") => {
                "Wat vind je van je bestelling {{ order.reference }} bij {{ shop.name }}?"
            }
            (Self::NewsletterConfirmation, "nl") => {
                "Bevestig je inschrijving voor het nieuws van {{ shop.name }}"
            }
            (Self::Newsletter, "it") => "Novità da {{ shop.name }}",
            (Self::ShopperCode, "it") => "Il tuo codice di accesso per {{ shop.name }}",
            (Self::OrderConfirmation, "it") => {
                "Il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::OrderPaid, "it") => {
                "Pagamento ricevuto per il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::OrderCancelled, "it") => {
                "Annullato: il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::OrderReplacement, "it") => {
                "Serve la tua scelta: il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::OrderGoodsRemoved, "it") => {
                "Una parte del tuo ordine {{ order.reference }} su {{ shop.name }} non può essere inviata"
            }
            (Self::OrderDocuments, "it") => {
                "Nuovi documenti per il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::OrderShipped, "it") => {
                "Spedito: il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::ParcelOutForDelivery, "it") => {
                "In consegna: il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::ParcelToCollect, "it") => {
                "Da ritirare: il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::ParcelDelivered, "it") => {
                "Consegnato: il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::ParcelProblem, "it") => {
                "Un problema con la consegna del tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::ParcelUpdate, "it") => {
                "In viaggio: il tuo ordine {{ order.reference }} su {{ shop.name }}"
            }
            (Self::ReviewRequest, "it") => {
                "Com'è andato il tuo ordine {{ order.reference }} su {{ shop.name }}?"
            }
            (Self::NewsletterConfirmation, "it") => {
                "Conferma la tua iscrizione alle novità di {{ shop.name }}"
            }
            (Self::Newsletter, "es") => "Noticias de {{ shop.name }}",
            (Self::ShopperCode, "es") => "Tu código para iniciar sesión en {{ shop.name }}",
            (Self::OrderConfirmation, "es") => "Tu pedido {{ order.reference }} en {{ shop.name }}",
            (Self::OrderPaid, "es") => {
                "Pago recibido: tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::OrderCancelled, "es") => {
                "Cancelado: tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::OrderReplacement, "es") => {
                "Necesitamos tu elección: tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::OrderGoodsRemoved, "es") => {
                "Una parte de tu pedido {{ order.reference }} en {{ shop.name }} no se puede enviar"
            }
            (Self::OrderDocuments, "es") => {
                "Nuevos documentos de tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::OrderShipped, "es") => {
                "Enviado: tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::ParcelOutForDelivery, "es") => {
                "En reparto: tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::ParcelToCollect, "es") => {
                "Listo para recoger: tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::ParcelDelivered, "es") => {
                "Entregado: tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::ParcelProblem, "es") => {
                "Un problema con la entrega de tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::ParcelUpdate, "es") => {
                "En camino: tu pedido {{ order.reference }} en {{ shop.name }}"
            }
            (Self::ReviewRequest, "es") => {
                "¿Qué te ha parecido tu pedido {{ order.reference }} en {{ shop.name }}?"
            }
            (Self::NewsletterConfirmation, "es") => {
                "Confirma tu suscripción a las novedades de {{ shop.name }}"
            }
            _ => self.default_subject(),
        }
    }

    /// The built-in body of a mail that goes out in `language` (see
    /// [`default_subject_in`](Self::default_subject_in)).
    pub fn default_html_in(self, language: &str) -> &'static str {
        match (self, language) {
            (Self::Newsletter, "fr") => include_str!("mail_templates/newsletter.fr.html"),
            (Self::ShopperCode, "fr") => {
                include_str!("mail_templates/shopper_code.fr.html")
            }
            (Self::OrderConfirmation, "fr") => {
                include_str!("mail_templates/order_confirmation.fr.html")
            }
            (Self::OrderPaid, "fr") => {
                include_str!("mail_templates/order_paid.fr.html")
            }
            (Self::OrderCancelled, "fr") => {
                include_str!("mail_templates/order_cancelled.fr.html")
            }
            (Self::OrderReplacement, "fr") => {
                include_str!("mail_templates/order_replacement.fr.html")
            }
            (Self::OrderGoodsRemoved, "fr") => {
                include_str!("mail_templates/order_goods_removed.fr.html")
            }
            (Self::OrderDocuments, "fr") => {
                include_str!("mail_templates/order_documents.fr.html")
            }
            (Self::OrderShipped, "fr") => {
                include_str!("mail_templates/order_shipped.fr.html")
            }
            (Self::ParcelOutForDelivery, "fr") => {
                include_str!("mail_templates/parcel_out_for_delivery.fr.html")
            }
            (Self::ParcelToCollect, "fr") => {
                include_str!("mail_templates/parcel_to_collect.fr.html")
            }
            (Self::ParcelDelivered, "fr") => {
                include_str!("mail_templates/parcel_delivered.fr.html")
            }
            (Self::ParcelProblem, "fr") => {
                include_str!("mail_templates/parcel_problem.fr.html")
            }
            (Self::ParcelUpdate, "fr") => {
                include_str!("mail_templates/parcel_update.fr.html")
            }
            (Self::ReviewRequest, "fr") => {
                include_str!("mail_templates/review_request.fr.html")
            }
            (Self::NewsletterConfirmation, "fr") => {
                include_str!("mail_templates/newsletter_confirmation.fr.html")
            }
            (Self::Newsletter, "de") => include_str!("mail_templates/newsletter.de.html"),
            (Self::ShopperCode, "de") => {
                include_str!("mail_templates/shopper_code.de.html")
            }
            (Self::OrderConfirmation, "de") => {
                include_str!("mail_templates/order_confirmation.de.html")
            }
            (Self::OrderPaid, "de") => {
                include_str!("mail_templates/order_paid.de.html")
            }
            (Self::OrderCancelled, "de") => {
                include_str!("mail_templates/order_cancelled.de.html")
            }
            (Self::OrderReplacement, "de") => {
                include_str!("mail_templates/order_replacement.de.html")
            }
            (Self::OrderGoodsRemoved, "de") => {
                include_str!("mail_templates/order_goods_removed.de.html")
            }
            (Self::OrderDocuments, "de") => {
                include_str!("mail_templates/order_documents.de.html")
            }
            (Self::OrderShipped, "de") => {
                include_str!("mail_templates/order_shipped.de.html")
            }
            (Self::ParcelOutForDelivery, "de") => {
                include_str!("mail_templates/parcel_out_for_delivery.de.html")
            }
            (Self::ParcelToCollect, "de") => {
                include_str!("mail_templates/parcel_to_collect.de.html")
            }
            (Self::ParcelDelivered, "de") => {
                include_str!("mail_templates/parcel_delivered.de.html")
            }
            (Self::ParcelProblem, "de") => {
                include_str!("mail_templates/parcel_problem.de.html")
            }
            (Self::ParcelUpdate, "de") => {
                include_str!("mail_templates/parcel_update.de.html")
            }
            (Self::ReviewRequest, "de") => {
                include_str!("mail_templates/review_request.de.html")
            }
            (Self::NewsletterConfirmation, "de") => {
                include_str!("mail_templates/newsletter_confirmation.de.html")
            }
            (Self::Newsletter, "nl") => include_str!("mail_templates/newsletter.nl.html"),
            (Self::ShopperCode, "nl") => {
                include_str!("mail_templates/shopper_code.nl.html")
            }
            (Self::OrderConfirmation, "nl") => {
                include_str!("mail_templates/order_confirmation.nl.html")
            }
            (Self::OrderPaid, "nl") => {
                include_str!("mail_templates/order_paid.nl.html")
            }
            (Self::OrderCancelled, "nl") => {
                include_str!("mail_templates/order_cancelled.nl.html")
            }
            (Self::OrderReplacement, "nl") => {
                include_str!("mail_templates/order_replacement.nl.html")
            }
            (Self::OrderGoodsRemoved, "nl") => {
                include_str!("mail_templates/order_goods_removed.nl.html")
            }
            (Self::OrderDocuments, "nl") => {
                include_str!("mail_templates/order_documents.nl.html")
            }
            (Self::OrderShipped, "nl") => {
                include_str!("mail_templates/order_shipped.nl.html")
            }
            (Self::ParcelOutForDelivery, "nl") => {
                include_str!("mail_templates/parcel_out_for_delivery.nl.html")
            }
            (Self::ParcelToCollect, "nl") => {
                include_str!("mail_templates/parcel_to_collect.nl.html")
            }
            (Self::ParcelDelivered, "nl") => {
                include_str!("mail_templates/parcel_delivered.nl.html")
            }
            (Self::ParcelProblem, "nl") => {
                include_str!("mail_templates/parcel_problem.nl.html")
            }
            (Self::ParcelUpdate, "nl") => {
                include_str!("mail_templates/parcel_update.nl.html")
            }
            (Self::ReviewRequest, "nl") => {
                include_str!("mail_templates/review_request.nl.html")
            }
            (Self::NewsletterConfirmation, "nl") => {
                include_str!("mail_templates/newsletter_confirmation.nl.html")
            }
            (Self::Newsletter, "it") => include_str!("mail_templates/newsletter.it.html"),
            (Self::ShopperCode, "it") => {
                include_str!("mail_templates/shopper_code.it.html")
            }
            (Self::OrderConfirmation, "it") => {
                include_str!("mail_templates/order_confirmation.it.html")
            }
            (Self::OrderPaid, "it") => {
                include_str!("mail_templates/order_paid.it.html")
            }
            (Self::OrderCancelled, "it") => {
                include_str!("mail_templates/order_cancelled.it.html")
            }
            (Self::OrderReplacement, "it") => {
                include_str!("mail_templates/order_replacement.it.html")
            }
            (Self::OrderGoodsRemoved, "it") => {
                include_str!("mail_templates/order_goods_removed.it.html")
            }
            (Self::OrderDocuments, "it") => {
                include_str!("mail_templates/order_documents.it.html")
            }
            (Self::OrderShipped, "it") => {
                include_str!("mail_templates/order_shipped.it.html")
            }
            (Self::ParcelOutForDelivery, "it") => {
                include_str!("mail_templates/parcel_out_for_delivery.it.html")
            }
            (Self::ParcelToCollect, "it") => {
                include_str!("mail_templates/parcel_to_collect.it.html")
            }
            (Self::ParcelDelivered, "it") => {
                include_str!("mail_templates/parcel_delivered.it.html")
            }
            (Self::ParcelProblem, "it") => {
                include_str!("mail_templates/parcel_problem.it.html")
            }
            (Self::ParcelUpdate, "it") => {
                include_str!("mail_templates/parcel_update.it.html")
            }
            (Self::ReviewRequest, "it") => {
                include_str!("mail_templates/review_request.it.html")
            }
            (Self::NewsletterConfirmation, "it") => {
                include_str!("mail_templates/newsletter_confirmation.it.html")
            }
            (Self::Newsletter, "es") => include_str!("mail_templates/newsletter.es.html"),
            (Self::ShopperCode, "es") => {
                include_str!("mail_templates/shopper_code.es.html")
            }
            (Self::OrderConfirmation, "es") => {
                include_str!("mail_templates/order_confirmation.es.html")
            }
            (Self::OrderPaid, "es") => {
                include_str!("mail_templates/order_paid.es.html")
            }
            (Self::OrderCancelled, "es") => {
                include_str!("mail_templates/order_cancelled.es.html")
            }
            (Self::OrderReplacement, "es") => {
                include_str!("mail_templates/order_replacement.es.html")
            }
            (Self::OrderGoodsRemoved, "es") => {
                include_str!("mail_templates/order_goods_removed.es.html")
            }
            (Self::OrderDocuments, "es") => {
                include_str!("mail_templates/order_documents.es.html")
            }
            (Self::OrderShipped, "es") => {
                include_str!("mail_templates/order_shipped.es.html")
            }
            (Self::ParcelOutForDelivery, "es") => {
                include_str!("mail_templates/parcel_out_for_delivery.es.html")
            }
            (Self::ParcelToCollect, "es") => {
                include_str!("mail_templates/parcel_to_collect.es.html")
            }
            (Self::ParcelDelivered, "es") => {
                include_str!("mail_templates/parcel_delivered.es.html")
            }
            (Self::ParcelProblem, "es") => {
                include_str!("mail_templates/parcel_problem.es.html")
            }
            (Self::ParcelUpdate, "es") => {
                include_str!("mail_templates/parcel_update.es.html")
            }
            (Self::ReviewRequest, "es") => {
                include_str!("mail_templates/review_request.es.html")
            }
            (Self::NewsletterConfirmation, "es") => {
                include_str!("mail_templates/newsletter_confirmation.es.html")
            }
            _ => self.default_html(),
        }
    }

    pub fn default_html(self) -> &'static str {
        match self {
            Self::ShopperCode => include_str!("mail_templates/shopper_code.html"),
            Self::OrderConfirmation => include_str!("mail_templates/order_confirmation.html"),
            Self::OrderPaid => include_str!("mail_templates/order_paid.html"),
            Self::OrderCancelled => include_str!("mail_templates/order_cancelled.html"),
            Self::OrderReplacement => include_str!("mail_templates/order_replacement.html"),
            Self::OrderGoodsRemoved => include_str!("mail_templates/order_goods_removed.html"),
            Self::OrderDocuments => include_str!("mail_templates/order_documents.html"),
            Self::OrderShipped => include_str!("mail_templates/order_shipped.html"),
            Self::ParcelOutForDelivery => {
                include_str!("mail_templates/parcel_out_for_delivery.html")
            }
            Self::ParcelToCollect => include_str!("mail_templates/parcel_to_collect.html"),
            Self::ParcelDelivered => include_str!("mail_templates/parcel_delivered.html"),
            Self::ParcelProblem => include_str!("mail_templates/parcel_problem.html"),
            Self::ParcelUpdate => include_str!("mail_templates/parcel_update.html"),
            Self::ReviewRequest => include_str!("mail_templates/review_request.html"),
            Self::NewsletterConfirmation => {
                include_str!("mail_templates/newsletter_confirmation.html")
            }
            Self::Newsletter => include_str!("mail_templates/newsletter.html"),
            Self::AutomationOrder => include_str!("mail_templates/automation_order.html"),
            Self::AutomationCustomer => include_str!("mail_templates/automation_customer.html"),
        }
    }

    /// Made-up variables for `shop`'s preview and test mail, every optional
    /// part of the order filled in, the amounts written as `language`
    /// writes them: as a mail in that language carries them.
    pub fn sample(self, shop: ShopVars, language: &str) -> MailVars {
        self.sample_with(shop, true, language)
    }

    /// Made-up variables for checking a template: with every optional part
    /// filled in (`full`), or with none.
    fn check_sample(self, full: bool) -> MailVars {
        let shop = ShopVars {
            name: "Sample shop".to_owned(),
            logo_url: full.then(|| "https://shop.example.com/logo.png".to_owned()),
            accent: full.then(|| "#1a73e8".to_owned()),
            footer: full.then(|| "Sample shop · 12 rue des Lilas, Paris".to_owned()),
        };
        self.sample_with(shop, full, crate::DEFAULT_LANGUAGE)
    }

    fn sample_with(self, shop: ShopVars, full: bool, language: &str) -> MailVars {
        let euros = |cents: u64| timada_core::write_money(language, cents, "EUR");
        match self {
            Self::ShopperCode => MailVars::ShopperCode(ShopperCodeVars {
                shop,
                code: "428913".to_owned(),
                valid_minutes: 10,
            }),
            Self::OrderConfirmation => {
                MailVars::OrderConfirmation(Box::new(OrderConfirmationVars {
                    shop,
                    order: sample_order(full, language),
                    link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
                    payment_held: full,
                    taxes_at_delivery: full,
                }))
            }
            Self::OrderPaid => MailVars::OrderPaid(Box::new(OrderPaidVars {
                shop,
                order: sample_order(full, language),
                link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
            })),
            Self::OrderCancelled => MailVars::OrderCancelled(Box::new(OrderCancelledVars {
                shop,
                order: sample_order(full, language),
                link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
                refunded: full,
            })),
            Self::OrderReplacement => MailVars::OrderReplacement(Box::new(OrderReplacementVars {
                shop,
                order: sample_order(full, language),
                link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
                replacements: vec![ReplacementVars {
                    name: "Linen cushion".to_owned(),
                    variant: full.then(|| "Sand".to_owned()),
                    quantity: 2,
                    choices: vec![
                        ReplacementChoiceVars {
                            name: "Cotton cushion".to_owned(),
                            variant: full.then(|| "Sand".to_owned()),
                            price: euros(1900),
                            back: full.then(|| euros(500)),
                        },
                        ReplacementChoiceVars {
                            name: "Velvet cushion".to_owned(),
                            variant: None,
                            price: euros(2150),
                            back: None,
                        },
                    ],
                }],
                answer_before: "12 November 2026".to_owned(),
                paid: false,
            })),
            Self::OrderGoodsRemoved => {
                MailVars::OrderGoodsRemoved(Box::new(OrderGoodsRemovedVars {
                    shop,
                    order: sample_order(full, language),
                    link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
                    goods: RemovedGoodsVars {
                        name: "Linen cushion".to_owned(),
                        variant: full.then(|| "Sand".to_owned()),
                        quantity: 2,
                    },
                    back: full.then(|| euros(4800)),
                    paid: full,
                }))
            }
            Self::OrderDocuments => MailVars::OrderDocuments(Box::new(OrderDocumentsVars {
                shop,
                order: sample_order(full, language),
                link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
                credit_note: "A2026-000007".to_owned(),
                invoice: "F2026-000043".to_owned(),
                goods: RemovedGoodsVars {
                    name: "Linen cushion".to_owned(),
                    variant: full.then(|| "Sand".to_owned()),
                    quantity: 2,
                },
                sent: if full {
                    "Linen cushion · Clay".to_owned()
                } else {
                    "Wool cushion".to_owned()
                },
            })),
            Self::OrderShipped => MailVars::OrderShipped(Box::new(OrderShippedVars {
                shop,
                order: sample_order(full, language),
                link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
                tracking: full.then(|| "LP00123456FR".to_owned()),
                tracking_url: full.then(|| {
                    "https://www.laposte.fr/outils/suivre-vos-envois?code=LP00123456FR".to_owned()
                }),
            })),
            Self::ParcelOutForDelivery
            | Self::ParcelToCollect
            | Self::ParcelDelivered
            | Self::ParcelProblem
            | Self::ParcelUpdate => MailVars::ParcelNews(Box::new(ParcelNewsVars {
                kind: self,
                shop,
                order: sample_order(full, language),
                link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
                parcel: ParcelVars {
                    number: "LP00123456FR".to_owned(),
                    news: full.then(|| {
                        match self {
                            Self::ParcelOutForDelivery => "Out for delivery",
                            Self::ParcelToCollect => "Ready for pickup",
                            Self::ParcelDelivered => "Package delivered",
                            Self::ParcelUpdate => "Arrived at the sorting centre",
                            _ => "Delivery attempted: nobody was home",
                        }
                        .to_owned()
                    }),
                    steps: if full {
                        vec![
                            ParcelStepVars {
                                date: Some("12 November 2026".to_owned()),
                                text: "Arrived at the sorting centre".to_owned(),
                            },
                            ParcelStepVars {
                                date: None,
                                text: "Departed from origin country".to_owned(),
                            },
                        ]
                    } else {
                        Vec::new()
                    },
                },
            })),
            Self::ReviewRequest => MailVars::ReviewRequest(ReviewRequestVars {
                shop,
                order: ReviewOrderVars {
                    reference: "A1B2C3".to_owned(),
                },
                products: vec!["Linen shirt".to_owned(), "Canvas tote".to_owned()],
                link: "https://shop.example.com/reviews/sample".to_owned(),
                valid_days: 60,
            }),
            Self::NewsletterConfirmation => {
                MailVars::NewsletterConfirmation(NewsletterConfirmationVars {
                    shop,
                    link: "https://shop.example.com/newsletter/confirm/sample".to_owned(),
                    valid_days: 7,
                })
            }
            Self::Newsletter => MailVars::Newsletter(NewsletterVars {
                shop,
                unsubscribe_url: "https://shop.example.com/newsletter/unsubscribe/sample"
                    .to_owned(),
                new_products: if full {
                    vec![
                        NewProductVars {
                            name: "Linen shirt".to_owned(),
                            url: "https://shop.example.com/p/linen-shirt".to_owned(),
                            price: Some(euros(4900)),
                            image_url: Some(
                                "https://shop.example.com/media/linen-shirt.jpg".to_owned(),
                            ),
                        },
                        NewProductVars {
                            name: "Canvas tote".to_owned(),
                            url: "https://shop.example.com/p/canvas-tote".to_owned(),
                            price: None,
                            image_url: None,
                        },
                    ]
                } else {
                    Vec::new()
                },
            }),
            Self::AutomationOrder => MailVars::AutomationOrder(Box::new(AutomationOrderVars {
                shop,
                order: sample_order(full, language),
                link: full.then(|| "https://shop.example.com/orders/A1B2C3".to_owned()),
                unsubscribe_url: "https://shop.example.com/emails/opt-out/sample".to_owned(),
                discount: full.then(sample_code),
            })),
            Self::AutomationCustomer => MailVars::AutomationCustomer(AutomationCustomerVars {
                shop,
                unsubscribe_url: "https://shop.example.com/emails/opt-out/sample".to_owned(),
                discount: full.then(sample_code),
            }),
        }
    }
}

/// A made-up code a scenario made.
fn sample_code() -> AutomationDiscountVars {
    AutomationDiscountVars {
        code: "THANKS-7KQ2M9PX".to_owned(),
        value: "10 %".to_owned(),
        ends: "2026-12-31".to_owned(),
    }
}

/// A made-up order: with every optional part filled in (`full`), or with
/// none; its amounts as `language` writes them.
fn sample_order(full: bool, language: &str) -> OrderVars {
    let euros = |cents: u64| timada_core::write_money(language, cents, "EUR");
    let address = |name: &str| AddressVars {
        name: name.to_owned(),
        line1: "12 rue des Lilas".to_owned(),
        line2: full.then(|| "Bâtiment B".to_owned()),
        postal_code: "75011".to_owned(),
        city: "Paris".to_owned(),
        country: "FR".to_owned(),
    };
    OrderVars {
        reference: "A1B2C3".to_owned(),
        email: "camille@example.com".to_owned(),
        lines: vec![
            LineVars {
                name: "Linen shirt".to_owned(),
                variant: full.then(|| "Blue, M".to_owned()),
                quantity: 2,
                amount: euros(9000),
            },
            LineVars {
                name: "Canvas tote".to_owned(),
                variant: None,
                quantity: 1,
                amount: euros(2500),
            },
        ],
        subtotal: euros(11_500),
        discount: full.then(|| DiscountVars {
            code: "WELCOME10".to_owned(),
            amount: euros(1150),
        }),
        shipping_method: full.then(|| ShippingMethodVars {
            name: "Colissimo".to_owned(),
            amount: euros(490),
            free: false,
        }),
        total: euros(if full { 10_840 } else { 11_500 }),
        delivery: full.then_some(DeliveryVars {
            min_days: 8,
            max_days: 15,
        }),
        shipping_address: address("Camille Martin"),
        billing_address: full.then(|| address("Martin & Fils SARL")),
        note: full.then(|| "Please leave it with the concierge.".to_owned()),
    }
}

// =============================================================================
// Variables
// =============================================================================

/// The variables of one mail, as its template sees them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MailVars {
    ShopperCode(ShopperCodeVars),
    OrderConfirmation(Box<OrderConfirmationVars>),
    OrderPaid(Box<OrderPaidVars>),
    OrderCancelled(Box<OrderCancelledVars>),
    OrderReplacement(Box<OrderReplacementVars>),
    OrderGoodsRemoved(Box<OrderGoodsRemovedVars>),
    OrderDocuments(Box<OrderDocumentsVars>),
    OrderShipped(Box<OrderShippedVars>),
    ParcelNews(Box<ParcelNewsVars>),
    ReviewRequest(ReviewRequestVars),
    NewsletterConfirmation(NewsletterConfirmationVars),
    Newsletter(NewsletterVars),
    AutomationOrder(Box<AutomationOrderVars>),
    AutomationCustomer(AutomationCustomerVars),
}

impl MailVars {
    /// The mail these are the variables of.
    pub fn kind(&self) -> ShopMailKind {
        match self {
            Self::ShopperCode(_) => ShopMailKind::ShopperCode,
            Self::OrderConfirmation(_) => ShopMailKind::OrderConfirmation,
            Self::OrderPaid(_) => ShopMailKind::OrderPaid,
            Self::OrderCancelled(_) => ShopMailKind::OrderCancelled,
            Self::OrderReplacement(_) => ShopMailKind::OrderReplacement,
            Self::OrderGoodsRemoved(_) => ShopMailKind::OrderGoodsRemoved,
            Self::OrderDocuments(_) => ShopMailKind::OrderDocuments,
            Self::OrderShipped(_) => ShopMailKind::OrderShipped,
            Self::ParcelNews(vars) => vars.kind,
            Self::ReviewRequest(_) => ShopMailKind::ReviewRequest,
            Self::NewsletterConfirmation(_) => ShopMailKind::NewsletterConfirmation,
            Self::Newsletter(_) => ShopMailKind::Newsletter,
            Self::AutomationOrder(_) => ShopMailKind::AutomationOrder,
            Self::AutomationCustomer(_) => ShopMailKind::AutomationCustomer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShopVars {
    pub name: String,
    pub logo_url: Option<String>,
    /// `#rrggbb`.
    pub accent: Option<String>,
    pub footer: Option<String>,
}

impl ShopVars {
    /// A shop with no branding.
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            logo_url: None,
            accent: None,
            footer: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShopperCodeVars {
    pub shop: ShopVars,
    pub code: String,
    pub valid_minutes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderConfirmationVars {
    pub shop: ShopVars,
    pub order: OrderVars,
    pub link: Option<String>,
    /// The shopper's card only holds the money for now.
    pub payment_held: bool,
    /// VAT and customs duty are asked for when the parcel is delivered:
    /// the total holds none for goods taxed when they are imported
    /// (#1094).
    pub taxes_at_delivery: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderPaidVars {
    pub shop: ShopVars,
    pub order: OrderVars,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderCancelledVars {
    pub shop: ShopVars,
    pub order: OrderVars,
    pub link: Option<String>,
    /// Money goes back to the shopper; otherwise nothing was charged.
    pub refunded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderReplacementVars {
    pub shop: ShopVars,
    pub order: OrderVars,
    pub link: Option<String>,
    /// Each of the goods the supplier no longer has, with what is offered
    /// in its place.
    pub replacements: Vec<ReplacementVars>,
    /// The day the shopper answers before, written out in the mail's
    /// language.
    pub answer_before: String,
    /// The order's money was taken already.
    pub paid: bool,
}

/// Goods the supplier no longer has, as the mail's template sees them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplacementVars {
    pub name: String,
    pub variant: Option<String>,
    pub quantity: u32,
    pub choices: Vec<ReplacementChoiceVars>,
}

/// One product offered in place of others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplacementChoiceVars {
    pub name: String,
    pub variant: Option<String>,
    /// What one costs the shopper, worded with its currency.
    pub price: String,
    /// What the order is worth less with it, all of them together, when it
    /// is cheaper than what it replaces.
    pub back: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderGoodsRemovedVars {
    pub shop: ShopVars,
    /// The order as it goes on, without the goods.
    pub order: OrderVars,
    pub link: Option<String>,
    pub goods: RemovedGoodsVars,
    /// What the order is worth less without them, worded with its
    /// currency; `None` when it is worth as much.
    pub back: Option<String>,
    /// The order's money was taken already: `back` is refunded.
    pub paid: bool,
}

/// Goods that left an order, as the mail's template sees them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemovedGoodsVars {
    pub name: String,
    pub variant: Option<String>,
    pub quantity: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderDocumentsVars {
    pub shop: ShopVars,
    /// The order as it stands, the goods sent in place of others in it.
    pub order: OrderVars,
    pub link: Option<String>,
    /// The number of the credit note that takes back what did not go.
    pub credit_note: String,
    /// The number of the invoice of what was sent in its place.
    pub invoice: String,
    /// What did not go.
    pub goods: RemovedGoodsVars,
    /// What was sent in its place, with its variant.
    pub sent: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderShippedVars {
    pub shop: ShopVars,
    pub order: OrderVars,
    pub link: Option<String>,
    /// The parcel number(s), when the fulfilment gave one.
    pub tracking: Option<String>,
    /// The carrier's page for the parcel, when the merchant gave one.
    pub tracking_url: Option<String>,
}

/// The variables of the mails about a parcel's journey
/// ([`ShopMailKind::PARCEL_MAILS`]), which share them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParcelNewsVars {
    /// Which of the parcel's mails: no variable of the template.
    #[serde(skip)]
    pub kind: ShopMailKind,
    pub shop: ShopVars,
    pub order: OrderVars,
    pub link: Option<String>,
    pub parcel: ParcelVars,
}

/// A parcel, as its mails' templates see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParcelVars {
    pub number: String,
    /// What the carrier last said, when it said it in the mail's language.
    pub news: Option<String>,
    /// Its latest steps worded in the mail's language, the newest first.
    pub steps: Vec<ParcelStepVars>,
}

/// One step of a parcel's journey, as a template sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParcelStepVars {
    /// Its day, written out in the mail's language, when the carrier gave
    /// one.
    pub date: Option<String>,
    pub text: String,
}

/// An order, its amounts already worded with their currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderVars {
    pub reference: String,
    pub email: String,
    pub lines: Vec<LineVars>,
    pub subtotal: String,
    pub discount: Option<DiscountVars>,
    pub shipping_method: Option<ShippingMethodVars>,
    pub total: String,
    pub delivery: Option<DeliveryVars>,
    pub shipping_address: AddressVars,
    pub billing_address: Option<AddressVars>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LineVars {
    pub name: String,
    pub variant: Option<String>,
    pub quantity: u32,
    pub amount: String,
}

/// How many days delivery takes, counted from the order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliveryVars {
    pub min_days: u16,
    pub max_days: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiscountVars {
    pub code: String,
    /// What it took off, without a sign.
    pub amount: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShippingMethodVars {
    pub name: String,
    pub amount: String,
    pub free: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddressVars {
    pub name: String,
    pub line1: String,
    pub line2: Option<String>,
    pub postal_code: String,
    pub city: String,
    pub country: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewRequestVars {
    pub shop: ShopVars,
    pub order: ReviewOrderVars,
    pub products: Vec<String>,
    pub link: String,
    pub valid_days: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewsletterConfirmationVars {
    pub shop: ShopVars,
    pub link: String,
    pub valid_days: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewsletterVars {
    pub shop: ShopVars,
    pub unsubscribe_url: String,
    /// The products put on sale lately, newest first.
    pub new_products: Vec<NewProductVars>,
}

/// A product a campaign shows, linked to its page on the storefront.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewProductVars {
    pub name: String,
    /// Its page on the storefront.
    pub url: String,
    /// What it sells for (`€49.00`, or a range), as the mail's language
    /// writes it; none when it has no price.
    pub price: Option<String>,
    /// Its first picture, when it has one.
    pub image_url: Option<String>,
}

/// An automated mail about an order: the order, its page on the shop when
/// the shop has an address, and the page that stops the shop's automated
/// mails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AutomationOrderVars {
    pub shop: ShopVars,
    pub order: OrderVars,
    pub link: Option<String>,
    pub unsubscribe_url: String,
    pub discount: Option<AutomationDiscountVars>,
}

/// An automated mail to a customer, with nothing of an order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AutomationCustomerVars {
    pub shop: ShopVars,
    pub unsubscribe_url: String,
    pub discount: Option<AutomationDiscountVars>,
}

/// A code a scenario made earlier in the run, worded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AutomationDiscountVars {
    pub code: String,
    /// What it takes off (`10 %`, `€5.00`).
    pub value: String,
    /// The last day it is valid.
    pub ends: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewOrderVars {
    pub reference: String,
}

// =============================================================================
// Checking and rendering
// =============================================================================

/// Why a template was refused or could not be rendered, worded for the
/// merchant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MailTemplateError(pub String);

/// A mail ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedMail {
    pub subject: String,
    pub html: String,
    /// The plain-text part; `None` derives it from the HTML.
    pub text: Option<String>,
}

/// The sandbox templates render in: no other templates to include, no
/// `safe` filter to turn escaping off, `none` printed as nothing, and a
/// bounded amount of work.
fn environment() -> Environment<'static> {
    let mut env = Environment::new();
    env.remove_filter("safe");
    env.remove_global("debug");
    env.set_undefined_behavior(UndefinedBehavior::SemiStrict);
    env.set_fuel(Some(RENDER_FUEL));
    env.set_auto_escape_callback(|name| match name {
        "body.html" => AutoEscape::Html,
        _ => AutoEscape::None,
    });
    env.set_formatter(|out, state, value| {
        if value.is_none() {
            return Ok(());
        }
        minijinja::escape_formatter(out, state, value)
    });
    env
}

/// What the merchant reads for a template error: the part, the line and
/// what went wrong.
fn describe(part: &str, err: &minijinja::Error) -> MailTemplateError {
    let what = err
        .detail()
        .map_or_else(|| err.kind().to_string(), str::to_owned);
    MailTemplateError(match err.line() {
        Some(line) => format!("{part}, line {line}: {what}"),
        None => format!("{part}: {what}"),
    })
}

/// Renders `subject`, `html` and, when given, the plain `text` with
/// `vars`. The subject is plain text on one line; the HTML has every
/// variable escaped; the text prints them as they are.
pub fn render(
    subject: &str,
    html: &str,
    text: Option<&str>,
    vars: &MailVars,
) -> Result<RenderedMail, MailTemplateError> {
    let env = environment();
    let ctx = Value::from(Serde(vars));
    let subject = env
        .template_from_named_str("subject.txt", subject)
        .and_then(|template| template.render(&ctx))
        .map_err(|err| describe("Subject", &err))?;
    let html = env
        .template_from_named_str("body.html", html)
        .and_then(|template| template.render(&ctx))
        .map_err(|err| describe("Body", &err))?;
    // What the mail client will read, not what the merchant wrote.
    check_markup(vars.kind(), &html, Markup::Rendered)?;
    let text = text.map(|text| render_text(text, vars)).transpose()?;
    Ok(RenderedMail {
        subject: subject.split_whitespace().collect::<Vec<_>>().join(" "),
        html,
        text,
    })
}

/// Renders a plain-text part with `vars`, its variables unescaped: a mail
/// client shows it as text, never as markup.
pub fn render_text(text: &str, vars: &MailVars) -> Result<String, MailTemplateError> {
    environment()
        .template_from_named_str("body.txt", text)
        .and_then(|template| template.render(Value::from(Serde(vars))))
        .map_err(|err| describe("Plain text", &err))
}

/// Renders a short text that is no mail (a message to a chat) with `vars`,
/// in the same sandbox, its variables printed as they are.
pub fn render_message(text: &str, vars: &impl Serialize) -> Result<String, MailTemplateError> {
    environment()
        .template_from_named_str("message.txt", text)
        .and_then(|template| template.render(Value::from(Serde(vars))))
        .map_err(|err| describe("Message", &err))
}

/// What a markup check looks at: the template as the merchant wrote it, or
/// a mail rendered from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Markup {
    /// Variables are still `{{ name }}`; a URL variable counts as a safe
    /// address.
    Source,
    /// Variables are printed; an address left empty (an optional URL
    /// variable with nothing in it) is nothing to follow.
    Rendered,
}

/// Decodes the character references HTML allows in an attribute (`&#x2f;`,
/// `&#47;`, `&amp;`, ...): a mail client reads `javascript&#58;` as
/// `javascript:`, so the check must too. Minijinja's escaping writes `/` as
/// `&#x2f;`, so a rendered address needs it to read as one.
fn decode_entities(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';').filter(|end| *end <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix('#')
                .and_then(|number| match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => number.parse().ok(),
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(character) => {
                out.push(character);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether a link or picture address is one a mail may carry: a web or
/// mail address written out, an anchor, a picture's bytes, or (in the
/// source) a whole URL variable of the mail. Entities are decoded first.
fn safe_url(kind: ShopMailKind, attribute: &str, value: &str, markup: Markup) -> bool {
    let value = decode_entities(value);
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    if ["https://", "http://", "mailto:", "tel:", "#"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return true;
    }
    if attribute == "src"
        && lower.starts_with("data:image/")
        && !lower.starts_with("data:image/svg")
    {
        return true;
    }
    match markup {
        Markup::Source => value
            .strip_prefix("{{")
            .and_then(|rest| rest.strip_suffix("}}"))
            .is_some_and(|name| kind.url_variables().contains(&name.trim())),
        Markup::Rendered => value.is_empty(),
    }
}

/// Whether `html` carries a link (`<a href>`) to `url`, entities decoded.
pub fn links_to(html: &str, url: &str) -> bool {
    let found = RefCell::new(false);
    let settings =
        RewriteStrSettings::new().append_element_content_handler(element!("a[href]", |el| {
            if let Some(href) = el.get_attribute("href")
                && decode_entities(&href).trim() == url
            {
                *found.borrow_mut() = true;
            }
            Ok(())
        }));
    rewrite_str(html, settings).is_ok() && found.into_inner()
}

/// Refuses markup a mail must not carry: scripts, frames, plug-ins, forms,
/// event handlers and links that run code.
fn check_markup(kind: ShopMailKind, html: &str, markup: Markup) -> Result<(), MailTemplateError> {
    const FORBIDDEN: [&str; 10] = [
        "script", "iframe", "frame", "frameset", "object", "embed", "applet", "form", "base",
        "link",
    ];
    let problem: RefCell<Option<String>> = RefCell::new(None);
    let settings = RewriteStrSettings::new().append_element_content_handler(element!("*", |el| {
        if problem.borrow().is_some() {
            return Ok(());
        }
        let tag = el.tag_name().to_ascii_lowercase();
        let found = if FORBIDDEN.contains(&tag.as_str()) {
            Some(format!("a mail may not contain <{tag}>"))
        } else if tag == "meta" && el.has_attribute("http-equiv") {
            Some("a mail may not contain <meta http-equiv>".to_owned())
        } else {
            el.attributes().iter().find_map(|attribute| {
                let name = attribute.name().to_ascii_lowercase();
                if name.starts_with("on") {
                    Some(format!("<{tag}> may not have an {name} attribute"))
                } else if matches!(
                    name.as_str(),
                    "href" | "src" | "action" | "formaction" | "background" | "poster"
                ) && !safe_url(kind, &name, &attribute.value(), markup)
                {
                    Some(format!(
                        "<{tag} {name}=\"…\"> must start with https:// (or http://, mailto:, \
                         tel:, #){}",
                        match kind.url_variables() {
                            [] => String::new(),
                            names => format!(" or be {{{{ {} }}}}", names.join(" }} or {{ ")),
                        }
                    ))
                } else {
                    None
                }
            })
        };
        *problem.borrow_mut() = found;
        Ok(())
    }));
    rewrite_str(html, settings)
        .map_err(|err| MailTemplateError(format!("Body: the HTML could not be read: {err}")))?;
    match problem.into_inner() {
        Some(problem) => Err(MailTemplateError(format!("Body: {problem}."))),
        None => Ok(()),
    }
}

/// Refuses variables the mail does not have.
fn check_variables(
    kind: ShopMailKind,
    env: &Environment<'_>,
    part: &str,
    name: &'static str,
    source: &str,
) -> Result<(), MailTemplateError> {
    let template = env
        .template_from_named_str(name, source)
        .map_err(|err| describe(part, &err))?;
    let allowed = kind.allowed_paths();
    let mut unknown: Vec<String> = template
        .undeclared_variables(true)
        .into_iter()
        .filter(|path| {
            let root = path.split('.').next().unwrap_or_default();
            !GLOBALS.contains(&root)
                && !allowed.contains(path)
                && !allowed.iter().any(|known| {
                    known.starts_with(path.as_str()) && known[path.len()..].starts_with('.')
                })
        })
        .collect();
    unknown.sort();
    match unknown.as_slice() {
        [] => Ok(()),
        [one] => Err(MailTemplateError(format!(
            "{part}: this mail has no variable {{{{ {one} }}}}."
        ))),
        many => Err(MailTemplateError(format!(
            "{part}: this mail has no variables {}.",
            many.iter()
                .map(|path| format!("{{{{ {path} }}}}"))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Checks a template before it is saved: it is within size, it reads, it
/// uses only the mail's variables, its markup is safe, and it renders both
/// with every optional part present and with none of them.
pub fn validate(kind: ShopMailKind, subject: &str, html: &str) -> Result<(), MailTemplateError> {
    if subject.trim().is_empty() {
        return Err(MailTemplateError(
            "Subject: a mail needs a subject.".to_owned(),
        ));
    }
    if subject.chars().count() > MAX_MAIL_SUBJECT_LEN {
        return Err(MailTemplateError(format!(
            "Subject: at most {MAX_MAIL_SUBJECT_LEN} characters."
        )));
    }
    if html.trim().is_empty() {
        return Err(MailTemplateError("Body: a mail needs a body.".to_owned()));
    }
    if html.len() > MAX_MAIL_HTML_LEN {
        return Err(MailTemplateError(format!(
            "Body: at most {} KB.",
            MAX_MAIL_HTML_LEN / 1024
        )));
    }
    let env = environment();
    check_variables(kind, &env, "Subject", "subject.txt", subject)?;
    check_variables(kind, &env, "Body", "body.html", html)?;
    check_markup(kind, html, Markup::Source)?;
    // The renders below check the output's markup too.
    render(subject, html, None, &kind.check_sample(true))?;
    render(subject, html, None, &kind.check_sample(false)).map_err(optional_parts)?;
    Ok(())
}

/// A render that failed on the sample with every optional part empty.
fn optional_parts(err: MailTemplateError) -> MailTemplateError {
    MailTemplateError(format!(
        "{err} (with the optional parts empty: check them with {{% if … %}})"
    ))
}

/// Checks a plain-text part before it is saved, as [`validate`] checks the
/// HTML: it is within size, it reads, it uses only the mail's variables,
/// and it renders with every optional part present and with none. Being
/// text, it has no markup to check. A blank one is no plain text at all
/// (the text is derived from the HTML), so it is not passed here.
pub fn validate_text(kind: ShopMailKind, text: &str) -> Result<(), MailTemplateError> {
    if text.trim().is_empty() {
        return Err(MailTemplateError(
            "Plain text: leave it empty to derive it from the HTML.".to_owned(),
        ));
    }
    if text.len() > MAX_MAIL_TEXT_LEN {
        return Err(MailTemplateError(format!(
            "Plain text: at most {} KB.",
            MAX_MAIL_TEXT_LEN / 1024
        )));
    }
    check_variables(kind, &environment(), "Plain text", "body.txt", text)?;
    render_text(text, &kind.check_sample(true))?;
    render_text(text, &kind.check_sample(false)).map_err(optional_parts)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_validates_and_renders() {
        // The newsletter's default is no template of the shop's, but what a
        // new campaign starts from: it must check out too.
        let newsletter = ShopMailKind::Newsletter;
        validate(
            newsletter,
            newsletter.default_subject(),
            newsletter.default_html(),
        )
        .unwrap();
        assert_eq!(ShopMailKind::from_key(newsletter.key()), None);
        for kind in ShopMailKind::ALL {
            validate(kind, kind.default_subject(), kind.default_html())
                .unwrap_or_else(|err| panic!("{kind:?}: {err}"));
            assert_eq!(ShopMailKind::from_key(kind.key()), Some(kind));
        }
    }

    /// Every mail to a shopper is worded in each language this build
    /// speaks, and that wording passes what a merchant's would; any other
    /// language falls back to English, as do the mails a merchant writes.
    #[test]
    fn the_shopper_mails_are_worded_in_each_language_and_validate() {
        for language in ShopMailKind::WORDED_IN {
            let mut subjects = std::collections::HashSet::new();
            for kind in ShopMailKind::ALL {
                let (subject, html) = (
                    kind.default_subject_in(language),
                    kind.default_html_in(language),
                );
                if language != "en" {
                    assert_ne!(subject, kind.default_subject(), "{language} {kind:?}");
                    assert_ne!(html, kind.default_html(), "{language} {kind:?}");
                }
                assert!(subjects.insert(subject), "{language} {kind:?}: {subject}");
                validate(kind, subject, html)
                    .unwrap_or_else(|err| panic!("{language} {kind:?}: {err}"));
                // With every optional part and with none.
                for full in [true, false] {
                    let rendered = render(subject, html, None, &kind.check_sample(full))
                        .unwrap_or_else(|err| panic!("{language} {kind:?}: {err}"));
                    assert!(!rendered.subject.contains("{{"), "{language} {kind:?}");
                }
                // The same blocks, variables and markup as the English
                // one: only the words differ.
                assert_eq!(
                    skeleton(html),
                    skeleton(kind.default_html()),
                    "{language} {kind:?}"
                );
            }
        }
        for kind in ShopMailKind::PARCEL_MAILS {
            let html = kind.default_html_in("fr");
            let rendered = render(
                kind.default_subject_in("fr"),
                html,
                None,
                &kind.check_sample(true),
            )
            .unwrap();
            let says = match kind {
                ShopMailKind::ParcelUpdate => "son transporteur donne des nouvelles",
                _ => "Le transporteur indique",
            };
            for text in [says, "Voir où se trouve votre colis"] {
                assert!(rendered.html.contains(text), "{kind:?}: no {text:?}");
            }
            assert_eq!(kind.default_subject_in("pt"), kind.default_subject());
            assert_eq!(kind.default_html_in("pt"), kind.default_html());
        }
        // An automation's mail is the merchant's to write: it starts from
        // English in every language. A campaign starts worded (below).
        for kind in [
            ShopMailKind::AutomationOrder,
            ShopMailKind::AutomationCustomer,
        ] {
            assert_eq!(kind.default_subject_in("de"), kind.default_subject());
            assert_eq!(kind.default_html_in("de"), kind.default_html());
        }
    }

    /// A template without its words: the tags and the template's blocks
    /// and variables, in the order of each kind.
    fn skeleton(html: &str) -> Vec<String> {
        let mut parts = Vec::new();
        let mut rest = html;
        while let Some(start) = rest.find(['<', '{']) {
            rest = &rest[start..];
            let close = match rest.as_bytes() {
                [b'{', b'%', ..] => "%}",
                [b'{', b'{', ..] => "}}",
                [b'<', ..] => ">",
                _ => {
                    rest = &rest[1..];
                    continue;
                }
            };
            let end = rest.find(close).map_or(rest.len(), |end| end + close.len());
            parts.push(rest[..end].to_owned());
            rest = &rest[end..];
        }
        // A sentence may set its blocks in another order than English.
        parts.sort();
        parts
    }

    #[test]
    fn the_automation_defaults_validate_and_link_to_the_opt_out() {
        for kind in [
            ShopMailKind::AutomationOrder,
            ShopMailKind::AutomationCustomer,
        ] {
            validate(kind, kind.default_subject(), kind.default_html()).unwrap();
            let rendered = render(
                kind.default_subject(),
                kind.default_html(),
                None,
                &kind.sample(ShopVars::named("Acme"), "en"),
            )
            .unwrap();
            // Slashes come out escaped (`&#x2f;`).
            assert!(rendered.html.contains("opt-out"), "{kind:?}");
        }
        // An order mail lists the order; a customer mail has none to use.
        let order = ShopMailKind::AutomationOrder;
        validate(order, "{{ order.reference }}", "<p>{{ order.total }}</p>").unwrap();
        let customer = ShopMailKind::AutomationCustomer;
        assert!(validate(customer, "Hi", "<p>{{ order.total }}</p>").is_err());
    }

    #[test]
    fn the_default_order_confirmation_reads_as_before() {
        let kind = ShopMailKind::OrderConfirmation;
        let mail = render(
            kind.default_subject(),
            kind.default_html(),
            None,
            &kind.sample(ShopVars::named("Chez Léa"), "en"),
        )
        .unwrap();
        assert_eq!(mail.subject, "Your Chez Léa order A1B2C3");
        for text in [
            "Thank you for your order at <strong>Chez Léa</strong>.",
            "Linen shirt · Blue, M",
            "× 2",
            "Discount WELCOME10",
            "-€11.50",
            "Shipping: Colissimo",
            "€108.40",
            "Bâtiment B",
            "Martin &amp; Fils SARL",
            "Your note: Please leave it with the concierge.",
            "href=\"https:&#x2f;&#x2f;shop.example.com&#x2f;orders&#x2f;A1B2C3\"",
        ] {
            assert!(
                mail.html.contains(text),
                "missing {text:?} in {}",
                mail.html
            );
        }
        assert!(!mail.html.contains("none"));
    }

    /// A language's preview carries the amounts as a mail in it does.
    #[test]
    fn a_sample_writes_its_amounts_as_the_language_does() {
        let kind = ShopMailKind::OrderReplacement;
        for (language, total, price, back) in [
            ("en", "€108.40", "€19.00", "€5.00"),
            ("fr", "108,40€", "19,00€", "5,00€"),
            ("de", "108,40\u{a0}€", "19,00\u{a0}€", "5,00\u{a0}€"),
            ("nl", "€\u{a0}108,40", "€\u{a0}19,00", "€\u{a0}5,00"),
        ] {
            let MailVars::OrderReplacement(vars) = kind.sample(ShopVars::named("Acme"), language)
            else {
                unreachable!()
            };
            assert_eq!(vars.order.total, total, "{language}");
            let choice = &vars.replacements[0].choices[0];
            assert_eq!(choice.price, price, "{language}");
            assert_eq!(choice.back.as_deref(), Some(back), "{language}");
        }
        // A template is checked against the amounts of the default language.
        let MailVars::OrderPaid(vars) = ShopMailKind::OrderPaid.check_sample(true) else {
            unreachable!()
        };
        assert_eq!(vars.order.total, "€108.40");
    }

    /// One day is « 1 day », in each language: several days, a span that
    /// ends at several, keep the plural.
    #[test]
    fn the_order_mails_say_one_day_in_the_singular() {
        let said = |kind: ShopMailKind, language: &str, min_days: u16, max_days: u16| {
            let mut vars = kind.sample(ShopVars::named("Chez Léa"), "en");
            let order = match &mut vars {
                MailVars::OrderConfirmation(vars) => &mut vars.order,
                MailVars::OrderPaid(vars) => &mut vars.order,
                _ => unreachable!("{kind:?} says no delivery time"),
            };
            order.delivery = Some(DeliveryVars { min_days, max_days });
            render(
                kind.default_subject_in(language),
                kind.default_html_in(language),
                None,
                &vars,
            )
            .unwrap()
            .html
        };
        for kind in [ShopMailKind::OrderConfirmation, ShopMailKind::OrderPaid] {
            for (language, one, three, span) in [
                (
                    "en",
                    ": 1 day after",
                    ": 3 days after",
                    ": 1 to 3 days after",
                ),
                (
                    "fr",
                    ": 1 jour après",
                    ": 3 jours après",
                    ": 1 à 3 jours après",
                ),
                ("de", ": 1 Tag nach", ": 3 Tage nach", ": 1 bis 3 Tage nach"),
                ("nl", ": 1 dag na", ": 3 dagen na", ": 1 tot 3 dagen na"),
                (
                    "it",
                    ": 1 giorno dall",
                    ": 3 giorni dall",
                    ": 1-3 giorni dall",
                ),
                (
                    "es",
                    ": 1 día después",
                    ": 3 días después",
                    ": 1 a 3 días después",
                ),
            ] {
                for ((min_days, max_days), text) in [((1, 1), one), ((3, 3), three), ((1, 3), span)]
                {
                    let html = said(kind, language, min_days, max_days);
                    assert!(
                        html.contains(text),
                        "{language} {kind:?} {min_days}-{max_days}: no {text:?} in {html}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_order_mails_say_where_the_money_stands() {
        let shop = || ShopVars::named("Chez Léa");
        let render_sample = |kind: ShopMailKind, full: bool| {
            render(
                kind.default_subject(),
                kind.default_html(),
                None,
                &kind.sample_with(shop(), full, "en"),
            )
            .unwrap()
        };
        let held = render_sample(ShopMailKind::OrderConfirmation, true);
        assert!(
            held.html.contains("Nothing is charged yet"),
            "{}",
            held.html
        );
        assert!(
            held.html
                .contains("Expected delivery: 8 to 15 days after your order."),
            "{}",
            held.html
        );
        let taken = render_sample(ShopMailKind::OrderConfirmation, false);
        assert!(!taken.html.contains("Nothing is charged yet"));

        let paid = render_sample(ShopMailKind::OrderPaid, true);
        assert_eq!(
            paid.subject,
            "Payment received for your Chez Léa order A1B2C3"
        );
        assert!(paid.html.contains("View your order and its invoice"));

        let refunded = render_sample(ShopMailKind::OrderCancelled, true);
        assert_eq!(refunded.subject, "Cancelled: your Chez Léa order A1B2C3");
        assert!(
            refunded
                .html
                .contains("The money you paid is on its way back, to the payment method you used."),
            "{}",
            refunded.html
        );
        let released = render_sample(ShopMailKind::OrderCancelled, false);
        assert!(released.html.contains("Nothing was charged"));
        assert!(!released.html.contains("on its way back"));

        let removed = render_sample(ShopMailKind::OrderGoodsRemoved, true);
        assert_eq!(
            removed.subject,
            "Part of your Chez Léa order A1B2C3 cannot be sent"
        );
        for text in [
            "<strong>Linen cushion · Sand</strong> × 2 is taken out of your order.",
            "<strong>€48.00</strong> is on its way back to you",
            "The rest of your order goes on its way.",
        ] {
            assert!(removed.html.contains(text), "{text}: {}", removed.html);
        }
        // Money only held: nothing is charged for them.
        let mut held = ShopMailKind::OrderGoodsRemoved.sample_with(shop(), true, "en");
        if let MailVars::OrderGoodsRemoved(vars) = &mut held {
            vars.paid = false;
        }
        let kind = ShopMailKind::OrderGoodsRemoved;
        let held = render(kind.default_subject(), kind.default_html(), None, &held).unwrap();
        assert!(
            held.html.contains(
                "You are not charged for it: your order is worth <strong>€48.00</strong> less."
            ),
            "{}",
            held.html
        );
        assert!(!held.html.contains("on its way back"));
        // Goods that cost nothing: no word of money.
        let free = render_sample(ShopMailKind::OrderGoodsRemoved, false);
        assert!(free.html.contains("<strong>Linen cushion</strong> × 2"));
        assert!(!free.html.contains("charged"), "{}", free.html);

        let documents = render_sample(ShopMailKind::OrderDocuments, true);
        assert_eq!(
            documents.subject,
            "New documents for your Chez Léa order A1B2C3"
        );
        for text in [
            "<strong>Linen cushion · Sand</strong> × 2",
            "<strong>Linen cushion · Clay</strong>",
            "credit note <strong>A2026-000007</strong>",
            "invoice <strong>F2026-000043</strong>",
            "Find them on your order",
        ] {
            assert!(documents.html.contains(text), "{text}: {}", documents.html);
        }
        // No address for the shop: the documents are said without a link.
        let bare = render_sample(ShopMailKind::OrderDocuments, false);
        assert!(bare.html.contains("<strong>Wool cushion</strong>"));
        assert!(!bare.html.contains("Find them"), "{}", bare.html);

        let shipped = render_sample(ShopMailKind::OrderShipped, true);
        assert_eq!(shipped.subject, "Shipped: your Chez Léa order A1B2C3");
        assert!(shipped.html.contains("LP00123456FR"), "{}", shipped.html);
        assert!(
            shipped
                .html
                .contains("href=\"https:&#x2f;&#x2f;www.laposte.fr&#x2f;outils&#x2f;suivre-vos-envois?code=LP00123456FR\""),
            "{}",
            shipped.html
        );
        assert!(shipped.html.contains("Follow your parcel"));
        let no_number = render_sample(ShopMailKind::OrderShipped, false);
        assert!(no_number.html.contains("is on its way"));
        assert!(!no_number.html.contains("Parcel number"));
        assert!(!no_number.html.contains("Follow your parcel"));
    }

    #[test]
    fn a_parcel_mail_says_which_parcel_and_what_its_carrier_said() {
        let render_sample = |kind: ShopMailKind, full: bool| {
            render(
                kind.default_subject(),
                kind.default_html(),
                None,
                &kind.sample_with(ShopVars::named("Chez Léa"), full, "en"),
            )
            .unwrap()
        };
        for (kind, subject, says, news) in [
            (
                ShopMailKind::ParcelOutForDelivery,
                "Out for delivery: your Chez Léa order A1B2C3",
                "is out for delivery",
                "Out for delivery",
            ),
            (
                ShopMailKind::ParcelToCollect,
                "Ready to collect: your Chez Léa order A1B2C3",
                "is waiting for you at a pick-up point",
                "Ready for pickup",
            ),
            (
                ShopMailKind::ParcelDelivered,
                "Delivered: your Chez Léa order A1B2C3",
                "was delivered",
                "Package delivered",
            ),
            (
                ShopMailKind::ParcelProblem,
                "A problem with the delivery of your Chez Léa order A1B2C3",
                "has run into a problem",
                "Delivery attempted: nobody was home",
            ),
        ] {
            assert!(kind.is_parcel_mail());
            let full = render_sample(kind, true);
            assert_eq!(full.subject, subject);
            for text in ["LP00123456FR", says, news, "See where your parcel is"] {
                assert!(
                    full.html.contains(text),
                    "{kind:?}: no {text:?} in {}",
                    full.html
                );
            }
            // Without the carrier's words in the mail's language, nor an
            // address for the shop.
            let bare = render_sample(kind, false);
            assert!(bare.html.contains(says), "{kind:?}");
            assert!(!bare.html.contains(news), "{kind:?}");
            assert!(!bare.html.contains("View your order"), "{kind:?}");
        }
        assert!(!ShopMailKind::OrderShipped.is_parcel_mail());

        // The update lists the latest steps, each with its day when it has one.
        let kind = ShopMailKind::ParcelUpdate;
        for language in ShopMailKind::WORDED_IN {
            let (subject, html) = (
                kind.default_subject_in(language),
                kind.default_html_in(language),
            );
            let full = render(subject, html, None, &kind.check_sample(true)).unwrap();
            for text in [
                "LP00123456FR",
                "12 November 2026",
                "Arrived at the sorting centre",
                "Departed from origin country",
            ] {
                assert!(full.html.contains(text), "{language}: no {text:?}");
            }
            let bare = render(subject, html, None, &kind.check_sample(false)).unwrap();
            assert!(bare.html.contains("LP00123456FR"), "{language}");
            assert!(!bare.html.contains("<li>"), "{language}: {}", bare.html);
        }
    }

    #[test]
    fn optional_parts_left_out_print_nothing() {
        let kind = ShopMailKind::OrderConfirmation;
        let mail = render(
            kind.default_subject(),
            kind.default_html(),
            None,
            &kind.sample_with(ShopVars::named("Shop"), false, "en"),
        )
        .unwrap();
        for text in [
            "Discount",
            "Billing to",
            "Your note",
            "View your order",
            "Expected delivery",
            "none",
        ] {
            assert!(!mail.html.contains(text), "unexpected {text:?}");
        }
    }

    #[test]
    fn the_defaults_carry_the_shop_branding() {
        let shop = ShopVars {
            name: "Chez Léa".to_owned(),
            logo_url: Some("https://media.example.com/t1/LOGO.png".to_owned()),
            accent: Some("#c0ffee".to_owned()),
            footer: Some("Chez Léa <SARL>\n12 rue des Lilas".to_owned()),
        };
        for kind in ShopMailKind::ALL {
            let mail = render(
                kind.default_subject(),
                kind.default_html(),
                None,
                &kind.sample(shop.clone(), "en"),
            )
            .unwrap();
            for text in [
                "<img src=\"https:&#x2f;&#x2f;media.example.com&#x2f;t1&#x2f;LOGO.png\" alt=\"Chez Léa\"",
                "color: #c0ffee;",
                "Chez Léa &lt;SARL&gt;\n12 rue des Lilas",
            ] {
                assert!(
                    mail.html.contains(text),
                    "{kind:?}: missing {text:?} in {}",
                    mail.html
                );
            }
        }
        let plain = ShopMailKind::ReviewRequest;
        let mail = render(
            plain.default_subject(),
            plain.default_html(),
            None,
            &plain.sample(ShopVars::named("Shop"), "en"),
        )
        .unwrap();
        for text in ["<img", "color:", "<hr"] {
            assert!(!mail.html.contains(text), "unexpected {text:?}");
        }
    }

    #[test]
    fn variables_are_escaped() {
        let kind = ShopMailKind::ShopperCode;
        let mail = render(
            "Code for {{ shop.name }}",
            "<p>{{ shop.name }}</p>",
            None,
            &kind.sample(ShopVars::named("<b>Bold</b> & co"), "en"),
        )
        .unwrap();
        assert_eq!(mail.html, "<p>&lt;b&gt;Bold&lt;&#x2f;b&gt; &amp; co</p>");
        assert_eq!(mail.subject, "Code for <b>Bold</b> & co");
    }

    #[test]
    fn escaping_cannot_be_turned_off() {
        let err = validate(
            ShopMailKind::ShopperCode,
            "Code",
            "<p>{{ shop.name | safe }}</p>",
        )
        .unwrap_err();
        assert!(err.0.contains("safe"), "{err}");
    }

    #[test]
    fn unknown_variables_are_refused() {
        let err = validate(
            ShopMailKind::ShopperCode,
            "Code",
            "<p>{{ order.reference }}</p>",
        )
        .unwrap_err();
        assert_eq!(
            err.0,
            "Body: this mail has no variable {{ order.reference }}."
        );
        let err =
            validate(ShopMailKind::ShopperCode, "{{ nope }}", "<p>{{ code }}</p>").unwrap_err();
        assert_eq!(err.0, "Subject: this mail has no variable {{ nope }}.");
    }

    #[test]
    fn nested_and_loop_variables_are_known() {
        validate(
            ShopMailKind::OrderConfirmation,
            "Order {{ order.reference }}",
            "{% for line in order.lines %}{{ loop.index }}. {{ line.name }}{% endfor %}\
             {% if order.billing_address %}{{ order.billing_address.city }}{% endif %}",
        )
        .unwrap();
    }

    #[test]
    fn a_campaign_starts_worded_in_each_language() {
        let kind = ShopMailKind::Newsletter;
        let mut subjects = std::collections::HashSet::new();
        for language in ShopMailKind::WORDED_IN {
            let (subject, html) = (
                kind.default_subject_in(language),
                kind.default_html_in(language),
            );
            if language != "en" {
                assert_ne!(html, kind.default_html(), "{language}");
            }
            assert!(subjects.insert(subject), "{language}: {subject}");
            validate(kind, subject, html).unwrap_or_else(|err| panic!("{language}: {err}"));
            for full in [true, false] {
                render(subject, html, None, &kind.check_sample(full))
                    .unwrap_or_else(|err| panic!("{language}: {err}"));
            }
            // Only the words differ from the English start.
            assert_eq!(skeleton(html), skeleton(kind.default_html()), "{language}");
        }
        // A language this build has no wording for starts from English.
        assert_eq!(kind.default_html_in("pt"), kind.default_html());
    }

    #[test]
    fn a_campaign_lists_the_new_products_with_their_links() {
        let html = r#"{% for product in new_products %}<a href="{{ product.url }}"><img src="{{ product.image_url }}" alt="">{{ product.name }}</a> {{ product.price }}{% endfor %}<a href="{{ unsubscribe_url }}">Leave</a>"#;
        validate(ShopMailKind::Newsletter, "News", html).unwrap();
        let rendered = render(
            "News",
            html,
            None,
            &ShopMailKind::Newsletter.sample(ShopVars::named("Acme"), "en"),
        )
        .unwrap();
        assert!(rendered.html.contains("Linen shirt"));
        assert!(rendered.html.contains("€49.00"));
        assert!(rendered.html.contains("linen-shirt"));
        // Any other link must still start with https://.
        let err = validate(
            ShopMailKind::Newsletter,
            "News",
            r#"{% for product in new_products %}<a href="{{ product.name }}">x</a>{% endfor %}"#,
        )
        .unwrap_err();
        assert!(err.0.contains("must start with https://"), "{}", err.0);
    }

    #[test]
    fn a_broken_block_is_refused_with_its_line() {
        let err = validate(
            ShopMailKind::ReviewRequest,
            "Review",
            "<ul>\n{% for product in products %}\n<li>{{ product }}</li>\n</ul>",
        )
        .unwrap_err();
        assert!(err.0.starts_with("Body, line"), "{err}");
    }

    #[test]
    fn a_missing_optional_check_is_refused() {
        let err = validate(
            ShopMailKind::OrderConfirmation,
            "Order",
            "<p>{{ order.discount.code }}</p>",
        )
        .unwrap_err();
        assert!(err.0.contains("optional parts empty"), "{err}");
    }

    #[test]
    fn unsafe_markup_is_refused() {
        for (html, expected) in [
            ("<script>alert(1)</script>", "<script>"),
            ("<p onclick=\"x()\">hi</p>", "onclick"),
            ("<a href=\"javascript:alert(1)\">x</a>", "href"),
            ("<img src=\"data:image/svg+xml,…\">", "src"),
            ("<a href=\"{{ shop.name }}\">x</a>", "href"),
            ("<iframe src=\"https://example.com\"></iframe>", "<iframe>"),
            ("<form><input></form>", "<form>"),
            ("<meta http-equiv=\"refresh\" content=\"0\">", "http-equiv"),
            // Spelt with entities: a mail client decodes them, so does the check.
            ("<a href=\"javascript&#58;alert(1)\">x</a>", "href"),
            ("<a href=\"&#x6a;avascript:alert(1)\">x</a>", "href"),
            // Spelt by the template language: only the rendered mail shows it.
            (
                "<{% if true %}script{% endif %}>alert(1)</script>",
                "<script>",
            ),
            ("<p {{ 'onclick' }}=\"x()\">hi</p>", "onclick"),
            ("<a href=\"{{ 'java' ~ 'script:x' }}\">x</a>", "href"),
            (
                "{% set tag = 'iframe' %}<{{ tag }} src=\"https://x\"></{{ tag }}>",
                "<iframe>",
            ),
        ] {
            let err = validate(ShopMailKind::ReviewRequest, "Review", html).unwrap_err();
            assert!(err.0.contains(expected), "{html}: {err}");
        }
        validate(
            ShopMailKind::ReviewRequest,
            "Review",
            "<a href=\"{{ link }}\">Review</a> <a href=\"https://shop.example.com\">Shop</a>\
             <img src=\"https://shop.example.com/logo.png\" alt=\"\">",
        )
        .unwrap();
        // An optional address left empty renders nothing to follow.
        validate(
            ShopMailKind::ReviewRequest,
            "Review",
            "<img src=\"{{ shop.logo_url }}\" alt=\"\"><a href=\"{{ link }}\">Review</a>",
        )
        .unwrap();
    }

    #[test]
    fn a_rendered_mail_is_checked_as_the_client_reads_it() {
        let kind = ShopMailKind::ShopperCode;
        // A variable cannot add markup (escaped), but the template can spell
        // some: refused at render, whatever the source check said.
        let err = render(
            "Code",
            "<{% if shop.name %}script{% endif %}>alert(1)</script>",
            None,
            &kind.sample(ShopVars::named("Acme"), "en"),
        )
        .unwrap_err();
        assert!(err.0.contains("<script>"), "{err}");
        // Rendered addresses come out with `/` escaped and still read as
        // addresses.
        let mail = render(
            "Code",
            "<img src=\"{{ shop.logo_url }}\" alt=\"\">",
            None,
            &kind.sample(
                ShopVars {
                    logo_url: Some("https://media.example.com/t1/LOGO.png".to_owned()),
                    ..ShopVars::named("Acme")
                },
                "en",
            ),
        )
        .unwrap();
        assert!(mail.html.contains("&#x2f;"), "{}", mail.html);
    }

    #[test]
    fn a_link_is_found_once_entities_are_decoded() {
        let url = "https://shop.example.com/u?t=1&b=2";
        assert!(links_to(
            "<p><a href=\"https:&#x2f;&#x2f;shop.example.com&#x2f;u?t=1&amp;b=2\">leave</a></p>",
            url
        ));
        assert!(links_to(
            "<a href='https://shop.example.com/u?t=1&b=2'>x</a>",
            url
        ));
        assert!(!links_to(
            "<p>https://shop.example.com/u?t=1&amp;b=2</p>",
            url
        ));
        assert!(!links_to(
            "<a href=\"https://shop.example.com/\">x</a>",
            url
        ));
        assert!(!links_to("<!-- unsubscribe_url -->", url));
        assert_eq!(
            decode_entities("a&#x2f;b&amp;c&#58;d&unknown;e&"),
            "a/b&c:d&unknown;e&"
        );
    }

    #[test]
    fn subject_and_size_limits() {
        let kind = ShopMailKind::ShopperCode;
        assert!(validate(kind, " ", "<p>x</p>").is_err());
        assert!(validate(kind, &"x".repeat(MAX_MAIL_SUBJECT_LEN + 1), "<p>x</p>").is_err());
        assert!(validate(kind, "x", &"x".repeat(MAX_MAIL_HTML_LEN + 1)).is_err());
    }

    #[test]
    fn a_runaway_loop_is_stopped() {
        let err = render(
            "x",
            "{% for i in range(100000) %}{% for j in range(100000) %}.{% endfor %}{% endfor %}",
            None,
            &ShopMailKind::ShopperCode.sample(ShopVars::named("Shop"), "en"),
        )
        .unwrap_err();
        assert!(err.0.starts_with("Body"), "{err}");
    }

    #[test]
    fn the_plain_text_prints_variables_as_they_are() {
        let kind = ShopMailKind::ShopperCode;
        let mail = render(
            "Code",
            "<p>{{ code }}</p>",
            Some("Hello from {{ shop.name }}: {{ code }}"),
            &kind.sample(ShopVars::named("Martin & <Fils>"), "en"),
        )
        .unwrap();
        assert_eq!(
            mail.text.as_deref(),
            Some("Hello from Martin & <Fils>: 428913")
        );
        let derived = render(
            "Code",
            "<p>{{ code }}</p>",
            None,
            &kind.sample(ShopVars::named("Shop"), "en"),
        )
        .unwrap();
        assert_eq!(derived.text, None);
    }

    #[test]
    fn a_plain_text_part_is_checked_like_the_html() {
        let kind = ShopMailKind::OrderConfirmation;
        validate_text(
            kind,
            "Order {{ order.reference }}\n{% for line in order.lines %}- {{ line.name }}\n{% endfor %}\
             {% if order.discount %}{{ order.discount.code }}{% endif %}\n<not markup>",
        )
        .unwrap();
        let err = validate_text(kind, "{{ code }}").unwrap_err();
        assert_eq!(err.0, "Plain text: this mail has no variable {{ code }}.");
        let err = validate_text(kind, "{% for line in order.lines %}").unwrap_err();
        assert!(err.0.starts_with("Plain text"), "{err}");
        let err = validate_text(kind, "{{ order.discount.code }}").unwrap_err();
        assert!(err.0.contains("optional parts empty"), "{err}");
        assert!(validate_text(kind, " \n ").is_err());
        assert!(validate_text(kind, &"x".repeat(MAX_MAIL_TEXT_LEN + 1)).is_err());
    }
}
