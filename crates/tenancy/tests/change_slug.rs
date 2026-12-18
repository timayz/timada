mod common;

use common::*;
use evento::{AggregateEvent, Executor};
use timada_tenancy::aggregator::{Claimed, Created, SlugChanged};
use timada_tenancy::{
    Command, FORMER_SLUG_KEEP_SECS, MAX_FORMER_SLUGS, TenancyError, tenant_slug_id,
};

/// Writes one event as it would stand `age_secs` after it was committed.
async fn aged<D: AggregateEvent + bitcode::Encode>(
    cmd: &Command<evento::Turso>,
    aggregate_id: &str,
    version: u16,
    data: &D,
    age_secs: u64,
) {
    cmd.0
        .replicate(vec![evento::Event {
            id: ulid::Ulid::generate(),
            aggregate_id: aggregate_id.to_owned(),
            aggregate_type: D::aggregate_type().to_owned(),
            version,
            name: D::event_name().to_owned(),
            data: bitcode::encode(data),
            timestamp: timada_core::unix_now() - age_secs,
            ..Default::default()
        }])
        .await
        .unwrap();
}

/// A tenant created at `acme` long ago that moved to `globex` `left_ago`
/// seconds ago. Gives its id.
async fn moved_long_ago(cmd: &Command<evento::Turso>, left_ago: u64) -> String {
    let id = new_id();
    let long_ago = left_ago + 3600;
    let claim = Claimed {
        tenant_id: id.clone(),
    };
    aged(cmd, &tenant_slug_id("acme"), 1, &claim, long_ago).await;
    aged(
        cmd,
        &id,
        1,
        &Created {
            slug: "acme".to_owned(),
            name: "Acme".to_owned(),
            created_by: new_id(),
        },
        long_ago,
    )
    .await;
    aged(cmd, &tenant_slug_id("globex"), 1, &claim, left_ago).await;
    aged(
        cmd,
        &id,
        2,
        &SlugChanged {
            slug: "globex".to_owned(),
            changed_by: new_id(),
        },
        left_ago,
    )
    .await;
    id
}

#[tokio::test]
async fn a_tenant_moves_to_another_address_and_the_one_it_left_leads_to_it() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    assert_eq!(tenant.slug, "acme");

    let slug = cmd
        .change_tenant_slug(&alice, &tenant.id, " Globex ")
        .await
        .unwrap();
    assert_eq!(slug, "globex", "the address comes back normalized");
    let moved = cmd.load_tenant(&tenant.id).await.unwrap().unwrap();
    assert_eq!(moved.slug, "globex");
    assert_eq!(moved.name, "Acme", "the name is not the address");

    let at_new = cmd.load_tenant_by_slug("globex").await.unwrap().unwrap();
    assert_eq!(at_new.id, tenant.id);
    let at_old = cmd.load_tenant_by_slug("acme").await.unwrap().unwrap();
    assert_eq!(at_old.id, tenant.id);
    assert_eq!(at_old.slug, "globex", "the caller sees where it moved to");

    // The same address is a no-op (no new event, same version).
    cmd.change_tenant_slug(&alice, &tenant.id, "globex")
        .await
        .unwrap();
    assert_eq!(cmd.load_tenant(&tenant.id).await.unwrap().unwrap(), moved);
}

#[tokio::test]
async fn a_rename_leaves_the_address_alone() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    cmd.rename_tenant(&alice, &tenant.id, "Globex")
        .await
        .unwrap();
    let renamed = cmd.load_tenant(&tenant.id).await.unwrap().unwrap();
    assert_eq!(renamed.name, "Globex");
    assert_eq!(renamed.slug, "acme");
    assert!(cmd.load_slug_index("globex").await.unwrap().is_none());
}

#[tokio::test]
async fn an_address_change_follows_the_rules_of_a_slug() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    let other = create_tenant(&cmd, "Globex", &new_id()).await;

    for bad in ["", "a", "-acme", "ac me", "épicerie", &"a".repeat(33)] {
        let err = cmd
            .change_tenant_slug(&alice, &tenant.id, bad)
            .await
            .unwrap_err();
        assert!(matches!(err, TenancyError::InvalidSlug), "{bad:?}: {err}");
    }
    let err = cmd
        .change_tenant_slug(&alice, &tenant.id, "globex")
        .await
        .unwrap_err();
    assert!(matches!(err, TenancyError::SlugTaken), "{err}");
    let err = cmd
        .change_tenant_slug(&new_id(), &tenant.id, "initech")
        .await
        .unwrap_err();
    assert!(matches!(err, TenancyError::Forbidden), "{err}");
    let err = cmd
        .change_tenant_slug(&alice, &new_id(), "initech")
        .await
        .unwrap_err();
    assert!(matches!(err, TenancyError::NotFound), "{err}");
    cmd.suspend_tenant(&tenant.id, "unpaid").await.unwrap();
    let err = cmd
        .change_tenant_slug(&alice, &tenant.id, "initech")
        .await
        .unwrap_err();
    assert!(matches!(err, TenancyError::Suspended), "{err}");

    assert!(
        cmd.load_slug_index("initech").await.unwrap().is_none(),
        "no address was claimed by the refused changes"
    );
    assert_eq!(
        cmd.load_tenant_by_slug("globex").await.unwrap().unwrap().id,
        other.id
    );
}

#[tokio::test]
async fn the_address_a_tenant_left_is_held_for_it_and_it_may_move_back() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    cmd.change_tenant_slug(&alice, &tenant.id, "globex")
        .await
        .unwrap();

    // Nobody else gets the address it left: not a new tenant, not a move.
    let newcomer = create_tenant(&cmd, "Acme", &new_id()).await;
    assert_ne!(newcomer.slug, "acme");
    let bob = new_id();
    let other = create_tenant(&cmd, "Initech", &bob).await;
    let err = cmd
        .change_tenant_slug(&bob, &other.id, "acme")
        .await
        .unwrap_err();
    assert!(matches!(err, TenancyError::SlugTaken), "{err}");

    cmd.change_tenant_slug(&alice, &tenant.id, "acme")
        .await
        .unwrap();
    let back = cmd.load_tenant(&tenant.id).await.unwrap().unwrap();
    assert_eq!(back.slug, "acme");
    assert!(back.answers_at("globex", timada_core::unix_now()));
    assert!(
        !back.former_slugs.contains_key("acme"),
        "its address is not one it left"
    );
}

#[tokio::test]
async fn an_address_left_long_ago_leads_nowhere_and_is_anyones_to_take() {
    let cmd = command().await;
    // Still within the time it is kept.
    let recent = moved_long_ago(&cmd, FORMER_SLUG_KEEP_SECS - 60).await;
    assert_eq!(
        cmd.load_tenant_by_slug("acme").await.unwrap().unwrap().id,
        recent
    );
    let bob = new_id();
    let other = create_tenant(&cmd, "Initech", &bob).await;
    let err = cmd
        .change_tenant_slug(&bob, &other.id, "acme")
        .await
        .unwrap_err();
    assert!(matches!(err, TenancyError::SlugTaken), "{err}");

    // Past it.
    let cmd = command().await;
    let old = moved_long_ago(&cmd, FORMER_SLUG_KEEP_SECS + 60).await;
    assert_eq!(cmd.load_tenant_by_slug("acme").await.unwrap(), None);
    assert_eq!(
        cmd.load_tenant_by_slug("globex").await.unwrap().unwrap().id,
        old
    );
    let bob = new_id();
    let other = create_tenant(&cmd, "Initech", &bob).await;
    cmd.change_tenant_slug(&bob, &other.id, "acme")
        .await
        .unwrap();
    assert_eq!(
        cmd.load_tenant_by_slug("acme").await.unwrap().unwrap().id,
        other.id
    );
    // The tenant that left it does not get it back.
    let err = cmd
        .change_tenant_slug(timada_core::ROOT_USER_ID, &old, "acme")
        .await
        .unwrap_err();
    assert!(matches!(err, TenancyError::SlugTaken), "{err}");
}

#[tokio::test]
async fn a_claim_the_tenant_never_moved_to_is_taken_over_once_stale() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    let claim = Claimed {
        tenant_id: tenant.id.clone(),
    };
    // The move's write failed after its claim: fresh, the claim holds.
    aged(&cmd, &tenant_slug_id("globex"), 1, &claim, 1).await;
    assert_eq!(
        cmd.load_tenant_by_slug("globex").await.unwrap(),
        None,
        "the tenant never moved there"
    );
    let bob = new_id();
    let other = create_tenant(&cmd, "Initech", &bob).await;
    let err = cmd
        .change_tenant_slug(&bob, &other.id, "globex")
        .await
        .unwrap_err();
    assert!(matches!(err, TenancyError::SlugTaken), "{err}");

    aged(
        &cmd,
        &tenant_slug_id("umbrella"),
        1,
        &claim,
        timada_core::claim::CLAIM_GRACE_SECS + 1,
    )
    .await;
    cmd.change_tenant_slug(&bob, &other.id, "umbrella")
        .await
        .unwrap();
    assert_eq!(
        cmd.load_tenant_by_slug("umbrella")
            .await
            .unwrap()
            .unwrap()
            .id,
        other.id
    );
}

#[tokio::test]
async fn a_tenant_that_keeps_moving_holds_only_its_last_addresses() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    for n in 0..=MAX_FORMER_SLUGS {
        cmd.change_tenant_slug(&alice, &tenant.id, &format!("acme-{n}"))
            .await
            .unwrap();
    }
    let moved = cmd.load_tenant(&tenant.id).await.unwrap().unwrap();
    assert_eq!(moved.former_slugs.len(), MAX_FORMER_SLUGS);
    assert!(
        !moved.former_slugs.contains_key("acme"),
        "the oldest was let go"
    );
    assert_eq!(cmd.load_tenant_by_slug("acme").await.unwrap(), None);
    assert_eq!(
        cmd.load_tenant_by_slug("acme-0").await.unwrap().unwrap().id,
        tenant.id
    );
}
