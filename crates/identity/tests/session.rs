mod common;

use common::*;
use timada_identity::aggregator::Started;
use timada_identity::{Command, IdentityError, RootAccount, hash_password, session_id};

const NOW: u64 = 1_700_000_000;

#[tokio::test]
async fn start_resolve_end() {
    let cmd = command().await;
    let user_id = register_via_oauth2(&cmd, "google", "1").await;
    let hash = [1u8; 32];

    assert!(
        cmd.resolve_session(&hash, NOW, &root_seal())
            .await
            .unwrap()
            .is_none()
    );

    cmd.start_session(&hash, &user_id, NOW + 60, context(), &root_seal())
        .await
        .unwrap();
    let resolved = cmd
        .resolve_session(&hash, NOW, &root_seal())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.user.id, user_id);
    assert_eq!(resolved.session.expires_at, NOW + 60);
    assert_eq!(resolved.session.user_agent.as_deref(), Some("tests"));
    assert!(
        cmd.resolve_session(&hash, NOW + 60, &root_seal())
            .await
            .unwrap()
            .is_none(),
        "expired"
    );
    assert!(
        cmd.resolve_session(&[2u8; 32], NOW, &root_seal())
            .await
            .unwrap()
            .is_none(),
        "unknown"
    );

    assert_eq!(cmd.end_session(&hash).await.unwrap(), Some(user_id.clone()));
    assert!(
        cmd.resolve_session(&hash, NOW, &root_seal())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(cmd.end_session(&hash).await.unwrap(), None, "already ended");
    assert_eq!(cmd.end_session(&[9u8; 32]).await.unwrap(), None, "unknown");
}

#[tokio::test]
async fn a_token_hash_cannot_be_reused_or_point_at_a_ghost() {
    let cmd = command().await;
    let user_id = register_via_oauth2(&cmd, "google", "1").await;
    let hash = [1u8; 32];
    cmd.start_session(&hash, &user_id, NOW + 60, context(), &root_seal())
        .await
        .unwrap();
    let err = cmd
        .start_session(&hash, &user_id, NOW + 60, context(), &root_seal())
        .await
        .unwrap_err();
    assert!(matches!(err, IdentityError::InvalidState), "{err}");

    let err = cmd
        .start_session(&[3u8; 32], "nobody", NOW + 60, context(), &root_seal())
        .await
        .unwrap_err();
    assert!(matches!(err, IdentityError::UserNotFound), "{err}");
}

#[tokio::test]
async fn refresh_extends_a_live_session_only() {
    let cmd = command().await;
    let user_id = register_via_oauth2(&cmd, "google", "1").await;
    let hash = [1u8; 32];
    cmd.start_session(&hash, &user_id, NOW + 60, context(), &root_seal())
        .await
        .unwrap();

    assert!(cmd.refresh_session(&hash, NOW + 600).await.unwrap());
    let resolved = cmd
        .resolve_session(&hash, NOW + 120, &root_seal())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.session.expires_at, NOW + 600);
    assert!(resolved.session.refreshed_at.is_some());

    cmd.end_session(&hash).await.unwrap();
    assert!(
        !cmd.refresh_session(&hash, NOW + 900).await.unwrap(),
        "ended"
    );
    assert!(
        !cmd.refresh_session(&[2u8; 32], NOW + 900).await.unwrap(),
        "unknown"
    );
}

#[tokio::test]
async fn revoking_sessions_spares_the_asking_browser_and_later_sign_ins() {
    let cmd = command().await;
    let user_id = register_via_oauth2(&cmd, "google", "1").await;
    let laptop = [1u8; 32];
    let phone = [2u8; 32];
    cmd.start_session(&laptop, &user_id, NOW + 600, context(), &root_seal())
        .await
        .unwrap();
    cmd.start_session(&phone, &user_id, NOW + 600, context(), &root_seal())
        .await
        .unwrap();

    // The millisecond cutoff must be strictly after both starts.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    cmd.revoke_sessions(&user_id, &user_id, Some(&laptop))
        .await
        .unwrap();
    assert!(
        cmd.resolve_session(&laptop, NOW, &root_seal())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        cmd.resolve_session(&phone, NOW, &root_seal())
            .await
            .unwrap()
            .is_none()
    );

    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let tablet = [3u8; 32];
    cmd.start_session(&tablet, &user_id, NOW + 600, context(), &root_seal())
        .await
        .unwrap();
    assert!(
        cmd.resolve_session(&tablet, NOW, &root_seal())
            .await
            .unwrap()
            .is_some(),
        "started after the revocation"
    );

    // Everything, this browser included.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    cmd.revoke_sessions(&user_id, &user_id, None).await.unwrap();
    assert!(
        cmd.resolve_session(&laptop, NOW, &root_seal())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        cmd.resolve_session(&tablet, NOW, &root_seal())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn only_the_user_or_an_admin_revokes_sessions() {
    let cmd = command().await;
    let admin = sign_in_root(&cmd).await;
    let alice = register_via_oauth2(&cmd, "google", "alice").await;
    let bob = register_via_oauth2(&cmd, "google", "bob").await;
    let hash = [1u8; 32];
    cmd.start_session(&hash, &alice, NOW + 600, context(), &root_seal())
        .await
        .unwrap();

    let err = cmd.revoke_sessions(&bob, &alice, None).await.unwrap_err();
    assert!(matches!(err, IdentityError::Forbidden), "{err}");
    let err = cmd
        .revoke_sessions("nobody", &alice, None)
        .await
        .unwrap_err();
    assert!(matches!(err, IdentityError::Forbidden), "{err}");
    assert!(
        cmd.resolve_session(&hash, NOW, &root_seal())
            .await
            .unwrap()
            .is_some()
    );

    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    cmd.revoke_sessions(&admin, &alice, None).await.unwrap();
    assert!(
        cmd.resolve_session(&hash, NOW, &root_seal())
            .await
            .unwrap()
            .is_none()
    );

    let err = cmd
        .revoke_sessions(&admin, "ghost", None)
        .await
        .unwrap_err();
    assert!(matches!(err, IdentityError::UserNotFound), "{err}");

    // An administrator signs members out, never root; root signs itself out.
    cmd.set_admin(&admin, &bob, true).await.unwrap();
    cmd.revoke_sessions(&bob, &alice, None).await.unwrap();
    let err = cmd.revoke_sessions(&bob, &admin, None).await.unwrap_err();
    assert!(matches!(err, IdentityError::Forbidden), "{err}");
    cmd.revoke_sessions(&admin, &admin, None).await.unwrap();
}

const SECRET: &str = "a secret every node of the tests shares";

#[tokio::test]
async fn a_session_of_root_ends_when_the_configured_address_or_password_changes() {
    let cmd = command().await;
    let root = sign_in_root(&cmd).await;
    let alice = register_via_oauth2(&cmd, "google", "alice").await;
    let configured = root_account();
    let seal = configured.seal(SECRET);
    assert_eq!(seal, root_seal());
    let (roots, alices) = ([1u8; 32], [2u8; 32]);
    cmd.start_session(&roots, &root, NOW + 600, context(), &seal)
        .await
        .unwrap();
    cmd.start_session(&alices, &alice, NOW + 600, context(), &seal)
        .await
        .unwrap();
    let resolved = cmd
        .resolve_session(&roots, NOW, &seal)
        .await
        .unwrap()
        .unwrap();
    assert!(resolved.user.is_root());
    assert!(resolved.session.opened_under(&seal));

    let hash = hash_password(ROOT_PASSWORD).await.unwrap();
    let changes = [
        (
            "another password",
            RootAccount::new(
                ROOT_EMAIL,
                &hash_password("another password").await.unwrap(),
            )
            .unwrap()
            .seal(SECRET),
        ),
        (
            "the same password hashed again",
            RootAccount::new(ROOT_EMAIL, &hash).unwrap().seal(SECRET),
        ),
        (
            "another address",
            RootAccount::new("owner@example.com", &hash)
                .unwrap()
                .seal(SECRET),
        ),
        ("another secret", configured.seal("another secret")),
    ];
    for (what, changed) in &changes {
        assert!(
            cmd.resolve_session(&roots, NOW, changed)
                .await
                .unwrap()
                .is_none(),
            "{what}: root is signed out"
        );
        assert!(
            cmd.resolve_session(&alices, NOW, changed)
                .await
                .unwrap()
                .is_some(),
            "{what}: nobody else is"
        );
    }
    assert!(
        cmd.resolve_session(&roots, NOW, &seal)
            .await
            .unwrap()
            .is_some(),
        "nothing was written: a node still on the first values goes by them"
    );

    // Root signs in again under the new values: that session holds, the one
    // opened before stays over.
    let (_, changed) = &changes[0];
    let again = [3u8; 32];
    cmd.start_session(&again, &root, NOW + 600, context(), changed)
        .await
        .unwrap();
    assert!(
        cmd.resolve_session(&again, NOW, changed)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        cmd.resolve_session(&roots, NOW, changed)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_session_of_root_started_before_sessions_kept_the_seal_is_over() {
    let executor = executor().await;
    let cmd = Command::new(executor.clone(), codes());
    let root = sign_in_root(&cmd).await;
    let hash = [1u8; 32];
    evento::append(session_id(&hash))
        .original_version(0)
        .event(&Started {
            user_id: root,
            expires_at: NOW + 600,
            user_agent: None,
            ip: None,
        })
        .commit(&executor)
        .await
        .unwrap();
    assert!(
        cmd.resolve_session(&hash, NOW, &root_seal())
            .await
            .unwrap()
            .is_none()
    );
}
