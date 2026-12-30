mod common;

use common::*;
use timada_core::{Claimant, LEASE_SECS};

fn at(node: &str, now: u64) -> Claimant<'_> {
    Claimant { node, now }
}

/// One node takes the changes of a proposal; the others leave them to it
/// while its claim holds, and take them once it lapsed.
#[tokio::test]
async fn the_changes_of_a_proposal_are_one_nodes_until_its_claim_lapses() {
    let proposals = command().await;
    let id = prepared(&proposals).await;
    assert_eq!(proposals.load_applying(&id).await.unwrap(), None);

    assert!(proposals.claim_apply(&id, at("node-a", NOW)).await.unwrap());
    assert!(!proposals.claim_apply(&id, at("node-b", NOW)).await.unwrap());
    // The node that holds them goes on, a pass it retries.
    assert!(
        proposals
            .claim_apply(&id, at("node-a", NOW + 10))
            .await
            .unwrap()
    );
    let claim = proposals.load_applying(&id).await.unwrap().unwrap();
    assert_eq!(
        (claim.by.as_str(), claim.until),
        ("node-a", NOW + LEASE_SECS)
    );
    assert!(
        !proposals
            .claim_apply(&id, at("node-b", NOW + LEASE_SECS - 1))
            .await
            .unwrap()
    );

    // The node died: the next that looks takes them, and the first no
    // longer holds them.
    assert!(
        proposals
            .claim_apply(&id, at("node-b", NOW + LEASE_SECS))
            .await
            .unwrap()
    );
    assert!(
        !proposals
            .claim_apply(&id, at("node-a", NOW + LEASE_SECS + 1))
            .await
            .unwrap()
    );
}

/// Three nodes that ask at once: one takes them.
#[tokio::test]
async fn nodes_that_claim_at_once_leave_one_holder() {
    let proposals = command().await;
    let id = prepared(&proposals).await;
    let (a, b, c) = tokio::join!(
        proposals.claim_apply(&id, at("node-a", NOW)),
        proposals.claim_apply(&id, at("node-b", NOW)),
        proposals.claim_apply(&id, at("node-c", NOW)),
    );
    let took = [a.unwrap(), b.unwrap(), c.unwrap()];
    assert_eq!(took.iter().filter(|took| **took).count(), 1, "{took:?}");
}
