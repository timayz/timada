mod common;

use common::*;
use timada_core::db::Db;
use timada_tenancy::{
    Command, DELETED_SLUG_KEEP_SECS, DELETION_DELAY_SECS, DeletionOutcome, InviteMember,
    TenancyError, active_tenant_ids, count_tenants, list_tenants, open_invitations_of_tenant,
    read_model_subscription, tenants_due_for_deletion, tenants_of_user,
};

const JOB: &str = "test/due-deletions";

fn now() -> u64 {
    timada_core::unix_now()
}

async fn catch_up(executor: &evento::Turso, pool: &Db) {
    read_model_subscription::<evento::Turso>(pool.clone())
        .run_once(executor)
        .await
        .unwrap();
}

/// Asks for the deletion as its owner would, the delay kept.
async fn ask(cmd: &Command<evento::Turso>, owner: &str, tenant_id: &str, name: &str) -> u64 {
    match cmd
        .request_tenant_deletion(owner, tenant_id, name, false, now())
        .await
        .unwrap()
    {
        DeletionOutcome::Asked { delete_at } => delete_at,
        DeletionOutcome::Deleted => panic!("deleted at once"),
    }
}

#[tokio::test]
async fn an_owner_asks_and_the_shop_is_offline_until_it_is_deleted() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    let asked_at = now();

    let delete_at = ask(&cmd, &alice, &tenant.id, " Acme ").await;
    assert!(delete_at >= asked_at + DELETION_DELAY_SECS);

    let closing = cmd.load_tenant(&tenant.id).await.unwrap().unwrap();
    assert!(closing.is_closing() && closing.is_offline() && !closing.is_deleted());
    assert!(!closing.is_suspended(), "offline, not suspended");
    assert_eq!(closing.closing().unwrap().requested_by, alice);
    assert!(matches!(
        cmd.rename_tenant(&alice, &tenant.id, "Other").await,
        Err(TenancyError::Closing)
    ));

    // Asked again, the first request stands.
    assert_eq!(ask(&cmd, &alice, &tenant.id, "Acme").await, delete_at);
    let again = cmd.load_tenant(&tenant.id).await.unwrap().unwrap();
    assert_eq!(again.aggregate_version, closing.aggregate_version);

    // Not due: the job leaves it.
    assert!(
        !cmd.delete_tenant_when_due(&tenant.id, JOB, delete_at - 1)
            .await
            .unwrap()
    );
    assert!(
        cmd.delete_tenant_when_due(&tenant.id, JOB, delete_at)
            .await
            .unwrap()
    );
    assert!(cmd.load_tenant(&tenant.id).await.unwrap().is_none());
    assert!(cmd.load_tenant_by_slug("acme").await.unwrap().is_none());
    let gone = cmd.load_tenant_any(&tenant.id).await.unwrap().unwrap();
    assert!(gone.is_deleted());
    assert_eq!(gone.name, "Acme");
    // A second look, on another node, finds nothing to do.
    assert!(
        !cmd.delete_tenant_when_due(&tenant.id, JOB, delete_at)
            .await
            .unwrap()
    );
    assert!(matches!(
        cmd.rename_tenant(&alice, &tenant.id, "Other").await,
        Err(TenancyError::NotFound)
    ));
}

#[tokio::test]
async fn only_an_owner_asks_and_the_name_must_be_typed() {
    let cmd = command().await;
    let alice = new_id();
    let mallory = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;

    assert!(matches!(
        cmd.request_tenant_deletion(&mallory, &tenant.id, "Acme", false, now())
            .await,
        Err(TenancyError::Forbidden)
    ));
    for wrong in ["", "acme", "Acme Ltd"] {
        assert!(matches!(
            cmd.request_tenant_deletion(&alice, &tenant.id, wrong, false, now())
                .await,
            Err(TenancyError::NameNotConfirmed)
        ));
    }
    assert!(
        !cmd.load_tenant(&tenant.id)
            .await
            .unwrap()
            .unwrap()
            .is_offline()
    );

    // A suspended shop is not its owner's to erase; the platform may.
    cmd.suspend_tenant(&tenant.id, "under review")
        .await
        .unwrap();
    assert!(matches!(
        cmd.request_tenant_deletion(&alice, &tenant.id, "Acme", true, now())
            .await,
        Err(TenancyError::Suspended)
    ));
    let admin = new_id();
    assert!(matches!(
        cmd.request_tenant_deletion_by_platform(&admin, &tenant.id, "Acme", false, now())
            .await
            .unwrap(),
        DeletionOutcome::Asked { .. }
    ));
}

#[tokio::test]
async fn a_request_is_taken_back_by_who_may() {
    let cmd = command().await;
    let alice = new_id();
    let mallory = new_id();
    let admin = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;

    assert!(matches!(
        cmd.cancel_tenant_deletion(&alice, &tenant.id).await,
        Err(TenancyError::NotClosing)
    ));
    ask(&cmd, &alice, &tenant.id, "Acme").await;
    assert!(matches!(
        cmd.cancel_tenant_deletion(&mallory, &tenant.id).await,
        Err(TenancyError::Forbidden)
    ));
    cmd.cancel_tenant_deletion(&alice, &tenant.id)
        .await
        .unwrap();
    let back = cmd.load_tenant(&tenant.id).await.unwrap().unwrap();
    assert!(!back.is_offline());
    cmd.rename_tenant(&alice, &tenant.id, "Acme Ltd")
        .await
        .unwrap();
    // Taken back, the request is due no more.
    assert!(
        !cmd.delete_tenant_when_due(&tenant.id, JOB, u64::MAX)
            .await
            .unwrap()
    );

    // What an administrator asked, only an administrator takes back.
    cmd.request_tenant_deletion_by_platform(&admin, &tenant.id, "Acme Ltd", false, now())
        .await
        .unwrap();
    assert!(matches!(
        cmd.cancel_tenant_deletion(&alice, &tenant.id).await,
        Err(TenancyError::DeletionByPlatform)
    ));
    cmd.cancel_tenant_deletion_by_platform(&admin, &tenant.id)
        .await
        .unwrap();
    assert!(
        !cmd.load_tenant(&tenant.id)
            .await
            .unwrap()
            .unwrap()
            .is_offline()
    );
}

#[tokio::test]
async fn an_empty_shop_goes_at_once_and_its_address_is_its_owners_first() {
    let cmd = command().await;
    let alice = new_id();
    let bob = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;

    assert_eq!(
        cmd.request_tenant_deletion(&alice, &tenant.id, "Acme", true, now())
            .await
            .unwrap(),
        DeletionOutcome::Deleted
    );
    assert!(cmd.load_tenant(&tenant.id).await.unwrap().is_none());

    // Someone else gets another address; the owner gets the one it had, at
    // once, though the claim on it is minutes old.
    let bobs = create_tenant(&cmd, "Acme", &bob).await;
    assert_ne!(bobs.slug, "acme");
    let again = create_tenant(&cmd, "Acme", &alice).await;
    assert_eq!(again.slug, "acme");
    assert_ne!(again.id, tenant.id);
    assert_eq!(
        cmd.load_tenant_by_slug("acme").await.unwrap().unwrap().id,
        again.id
    );
}

#[tokio::test]
async fn a_deleted_shops_address_is_anyones_after_a_while() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    cmd.request_tenant_deletion(&alice, &tenant.id, "Acme", true, now())
        .await
        .unwrap();
    let gone = cmd.load_tenant_any(&tenant.id).await.unwrap().unwrap();
    let deleted_at = gone.deleted_at.unwrap();
    let bob = new_id();
    assert!(gone.leaves_slug_to(&alice, deleted_at));
    assert!(!gone.leaves_slug_to(&bob, deleted_at + DELETED_SLUG_KEEP_SECS - 1));
    assert!(gone.leaves_slug_to(&bob, deleted_at + DELETED_SLUG_KEEP_SECS));
}

#[tokio::test]
async fn a_shop_asked_while_closing_and_found_empty_goes_at_once() {
    let cmd = command().await;
    let alice = new_id();
    let tenant = create_tenant(&cmd, "Acme", &alice).await;
    ask(&cmd, &alice, &tenant.id, "Acme").await;
    assert_eq!(
        cmd.request_tenant_deletion(&alice, &tenant.id, "Acme", true, now())
            .await
            .unwrap(),
        DeletionOutcome::Deleted
    );
    assert!(cmd.load_tenant(&tenant.id).await.unwrap().is_none());
}

#[tokio::test]
async fn the_lists_show_a_closing_shop_and_forget_a_deleted_one() {
    let (executor, pool) = executor_with_pool().await;
    let cmd = Command(executor.clone());
    let alice = new_id();
    let acme = create_tenant(&cmd, "Acme", &alice).await;
    let zeta = create_tenant(&cmd, "Zeta", &alice).await;
    let sent = cmd
        .invite_member(
            &tokens(),
            &alice,
            InviteMember {
                tenant_id: acme.id.clone(),
                email: "bob@example.com".to_owned(),
                role: "owner".to_owned(),
            },
            now(),
        )
        .await
        .unwrap();
    let delete_at = ask(&cmd, &alice, &acme.id, "Acme").await;
    catch_up(&executor, &pool).await;

    let mine = tenants_of_user(&pool, &alice).await.unwrap();
    assert_eq!(mine.len(), 2);
    assert_eq!(mine[0].delete_at, Some(delete_at as i64));
    assert!(mine[0].is_offline() && !mine[1].is_offline());
    assert_eq!(
        active_tenant_ids(&pool).await.unwrap(),
        vec![zeta.id.clone()]
    );
    assert!(
        tenants_due_for_deletion(&pool, delete_at - 1, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        tenants_due_for_deletion(&pool, delete_at, 10)
            .await
            .unwrap(),
        vec![acme.id.clone()]
    );

    assert!(
        cmd.delete_tenant_when_due(&acme.id, JOB, delete_at)
            .await
            .unwrap()
    );
    // What is heard of the shop after it went writes nothing back.
    let _ = cmd
        .revoke_invitation(&alice, &sent.invitation.id, now())
        .await;
    catch_up(&executor, &pool).await;
    catch_up(&executor, &pool).await;

    assert_eq!(count_tenants(&pool, None).await.unwrap(), 1);
    let rows = list_tenants(&pool, None, 0, 50).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, zeta.id);
    assert_eq!(tenants_of_user(&pool, &alice).await.unwrap().len(), 1);
    assert!(
        open_invitations_of_tenant(&pool, &acme.id, now())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tenants_due_for_deletion(&pool, u64::MAX / 2, 10)
            .await
            .unwrap()
            .is_empty()
    );
}
