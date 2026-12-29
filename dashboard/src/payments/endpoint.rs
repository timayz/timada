//! Whether the merchant's endpoint at Stripe sends what the webhook waits
//! for.
//!
//! The merchant adds the endpoint by hand in Stripe's dashboard, ticking the
//! events one by one, and nothing fails when one is left out: Stripe simply
//! never says it. A shop connected when cards alone were taken had no use
//! for `payment_intent.succeeded`; one whose shoppers pay with iDEAL waits
//! on it for every order, and one connected before refunds were followed to
//! their end (#1086) never hears that one failed. So the payments page
//! reads the account's endpoints and says what the one at the shop's
//! address lacks.

use super::WebhookEndpoint;

/// The events the webhook acts on, as Stripe names them: what the
/// merchant's endpoint has to send.
pub const WEBHOOK_EVENTS: [&str; 6] = [
    "payment_intent.amount_capturable_updated",
    "payment_intent.succeeded",
    "payment_intent.canceled",
    "charge.refunded",
    "refund.updated",
    "refund.failed",
];

/// What the account's endpoints say about the shop's address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointCheck {
    /// An endpoint at the address sends every event.
    Complete,
    /// The endpoint at the address does not send these.
    Lacks(Vec<&'static str>),
    /// The endpoint at the address is switched off: Stripe sends nothing.
    Disabled,
    /// No endpoint of the account is at the address.
    NotFound,
}

/// Reads `endpoints` for the one at `tenant_id`'s address. The address is
/// told by its path, which names the tenant: the host before it is the
/// merchant's to write as the dashboard is reached from Stripe.
pub fn check_endpoint(endpoints: &[WebhookEndpoint], tenant_id: &str) -> EndpointCheck {
    let path = format!("/stripe/webhooks/{tenant_id}");
    let at_address = |endpoint: &&WebhookEndpoint| {
        let url = endpoint.url.split(['?', '#']).next().unwrap_or_default();
        url.trim_end_matches('/').ends_with(&path)
    };
    let ours: Vec<_> = endpoints.iter().filter(at_address).collect();
    if ours.is_empty() {
        return EndpointCheck::NotFound;
    }
    let sending: Vec<_> = ours.iter().filter(|endpoint| endpoint.enabled).collect();
    if sending.is_empty() {
        return EndpointCheck::Disabled;
    }
    let sent = |event: &str| {
        sending.iter().any(|endpoint| {
            endpoint
                .events
                .iter()
                .any(|sent| sent == "*" || sent == event)
        })
    };
    let lacking: Vec<_> = WEBHOOK_EVENTS
        .into_iter()
        .filter(|event| !sent(event))
        .collect();
    if lacking.is_empty() {
        EndpointCheck::Complete
    } else {
        EndpointCheck::Lacks(lacking)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(url: &str, events: &[&str]) -> WebhookEndpoint {
        WebhookEndpoint {
            url: url.to_owned(),
            enabled: true,
            events: events.iter().map(|event| (*event).to_owned()).collect(),
        }
    }

    #[test]
    fn an_endpoint_that_sends_everything_is_complete() {
        let all = endpoint("https://timada.example/stripe/webhooks/t1", &WEBHOOK_EVENTS);
        assert_eq!(check_endpoint(&[all], "t1"), EndpointCheck::Complete);
        // Every event of the account, ticked as one.
        let star = endpoint("https://timada.example/stripe/webhooks/t1/", &["*"]);
        assert_eq!(check_endpoint(&[star], "t1"), EndpointCheck::Complete);
    }

    #[test]
    fn the_events_an_endpoint_does_not_send_are_named() {
        // A shop connected when cards alone were taken.
        let cards = endpoint(
            "https://timada.example/stripe/webhooks/t1",
            &[
                "payment_intent.amount_capturable_updated",
                "payment_intent.canceled",
                "charge.succeeded",
            ],
        );
        assert_eq!(
            check_endpoint(&[cards], "t1"),
            EndpointCheck::Lacks(vec![
                "payment_intent.succeeded",
                "charge.refunded",
                "refund.updated",
                "refund.failed",
            ])
        );
    }

    #[test]
    fn another_shop_s_endpoint_is_not_this_one_s() {
        let other = endpoint("https://timada.example/stripe/webhooks/t10", &["*"]);
        let elsewhere = endpoint("https://example.com/hooks", &["*"]);
        assert_eq!(
            check_endpoint(&[other.clone(), elsewhere], "t1"),
            EndpointCheck::NotFound
        );
        assert_eq!(check_endpoint(&[], "t1"), EndpointCheck::NotFound);
        assert_eq!(check_endpoint(&[other], "t10"), EndpointCheck::Complete);
    }

    #[test]
    fn an_endpoint_switched_off_sends_nothing() {
        let mut off = endpoint("https://timada.example/stripe/webhooks/t1", &["*"]);
        off.enabled = false;
        assert_eq!(
            check_endpoint(&[off.clone()], "t1"),
            EndpointCheck::Disabled
        );
        // A second one at the address, on, is the one that counts.
        let on = endpoint(
            "https://timada.example/stripe/webhooks/t1",
            &["charge.refunded"],
        );
        assert_eq!(
            check_endpoint(&[off, on], "t1"),
            EndpointCheck::Lacks(vec![
                "payment_intent.amount_capturable_updated",
                "payment_intent.succeeded",
                "payment_intent.canceled",
                "refund.updated",
                "refund.failed",
            ])
        );
    }
}
