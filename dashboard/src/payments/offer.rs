//! What a country's shoppers expect to pay with, set against what the
//! shop's Stripe account has turned on (#1113).
//!
//! The path for opening a country asked a member to say that shoppers
//! there are offered what they expect, from a fixed list and nothing read:
//! nothing could tell that iDEAL is not turned on, which is the case that
//! matters, as the Netherlands are not worth advertising in without it.
//! The account's methods are read from Stripe (its default payment method
//! configuration, [`PaymentGateway::payment_methods`](super::PaymentGateway::payment_methods))
//! when a member connects the account or asks for it on the payments
//! page, and kept on the shop's own stream
//! (`timada-orders/PaymentOffer`): the path and the page then read what
//! was found, and when, without asking Stripe again.
//!
//! What Stripe says is the account's, not a checkout's: a method turned
//! on is still offered only where its country, its currency and its
//! amount fit (TWINT in Swiss francs, Swish in kronor). The path says so
//! where it matters.

use timada_orders::PaymentOfferState;

/// How long a reading of the account stands for what it offers: past it
/// the path no longer takes the reading's word, and asks for another.
pub const OFFER_STANDS_SECS: u64 = 30 * 24 * 60 * 60;

/// What every country is taken to expect before anything else: a card.
pub const CARDS: &str = "cards";

/// What shoppers of `country` expect to pay with, beside a card: what a
/// shop is told when it opens there. Empty for a country nothing is known
/// of.
pub fn expected_payments(country: &str) -> &'static [&'static str] {
    match country {
        "NL" => &["iDEAL"],
        "BE" => &["Bancontact"],
        "CH" => &["TWINT"],
        "DE" | "AT" => &["Klarna", "PayPal"],
        "IT" => &["PayPal", "Scalapay", "cash on delivery"],
        "ES" => &["Bizum", "PayPal"],
        "SE" => &["Klarna", "Swish"],
        "DK" | "FI" => &["Klarna", "MobilePay"],
        "NO" => &["Klarna", "Vipps"],
        "GB" | "IE" => &["Apple Pay", "Klarna"],
        _ => &[],
    }
}

/// What Stripe calls `method`, a name [`expected_payments`] gives, among
/// the methods the checkout can offer; `None` for one it cannot, whatever
/// the account has turned on (cash on delivery, Vipps).
pub fn stripe_name(method: &str) -> Option<&'static str> {
    Some(match method {
        CARDS => "card",
        "Apple Pay" => "apple_pay",
        "Google Pay" => "google_pay",
        "Link" => "link",
        "PayPal" => "paypal",
        "Klarna" => "klarna",
        "Scalapay" => "scalapay",
        "MobilePay" => "mobilepay",
        "iDEAL" => "ideal",
        "Bancontact" => "bancontact",
        "TWINT" => "twint",
        "Bizum" => "bizum",
        "Swish" => "swish",
        _ => return None,
    })
}

/// Where one expected method stands in the shop's account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Turned on in the account.
    On,
    /// The checkout can offer it, and the account has it turned off.
    Off,
    /// The checkout cannot offer it at all.
    NotOffered,
}

/// What `country` expects, a card first, each with where it stands in
/// the account as `offer` read it.
pub fn expected_in(country: &str, offer: &PaymentOfferState) -> Vec<(&'static str, Standing)> {
    std::iter::once(CARDS)
        .chain(expected_payments(country).iter().copied())
        .map(|method| {
            let standing = match stripe_name(method) {
                Some(name) if offer.offers(name) => Standing::On,
                Some(_) => Standing::Off,
                None => Standing::NotOffered,
            };
            (method, standing)
        })
        .collect()
}

/// The methods of `expected` that stand as `standing`, by name.
pub fn standing_as(expected: &[(&'static str, Standing)], standing: Standing) -> Vec<&'static str> {
    expected
        .iter()
        .filter(|(_, stands)| *stands == standing)
        .map(|(method, _)| *method)
        .collect()
}

/// Whether `offer`, read at its `read_at`, still stands at `now` (unix
/// seconds) for what the account offers.
pub fn stands(offer: &PaymentOfferState, now: u64) -> bool {
    now.saturating_sub(offer.read_at) <= OFFER_STANDS_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(methods: &[&str]) -> PaymentOfferState {
        PaymentOfferState {
            methods: methods.iter().map(|method| (*method).to_owned()).collect(),
            read_at: 1_000,
            ..Default::default()
        }
    }

    #[test]
    fn each_expected_method_stands_as_the_account_has_it() {
        // The Netherlands expect iDEAL beside a card.
        let without = expected_in("NL", &offer(&["card", "klarna"]));
        assert_eq!(without, [(CARDS, Standing::On), ("iDEAL", Standing::Off)]);
        assert_eq!(standing_as(&without, Standing::Off), ["iDEAL"]);
        let with = expected_in("NL", &offer(&["card", "ideal"]));
        assert!(standing_as(&with, Standing::Off).is_empty());
        // Italy pays on delivery too, which no account turns on.
        let italy = expected_in("IT", &offer(&["card", "paypal"]));
        assert_eq!(
            italy,
            [
                (CARDS, Standing::On),
                ("PayPal", Standing::On),
                ("Scalapay", Standing::Off),
                ("cash on delivery", Standing::NotOffered),
            ]
        );
        // A country nothing is known of expects a card.
        assert_eq!(
            expected_in("FR", &offer(&["ideal"])),
            [(CARDS, Standing::Off)]
        );
    }

    #[test]
    fn every_method_a_country_expects_is_one_the_checkout_offers_or_is_known_not_to() {
        for country in [
            "NL", "BE", "CH", "DE", "AT", "IT", "ES", "SE", "DK", "FI", "NO", "GB", "IE",
        ] {
            for method in expected_payments(country) {
                let known =
                    stripe_name(method).is_some() || ["cash on delivery", "Vipps"].contains(method);
                assert!(known, "{country}: {method}");
            }
        }
    }

    #[test]
    fn a_reading_stands_for_a_month() {
        let read = offer(&["card"]);
        assert!(stands(&read, 1_000 + OFFER_STANDS_SECS));
        assert!(!stands(&read, 1_001 + OFFER_STANDS_SECS));
    }
}
