use evento::{Evento, Turso};
use timada_core::Sending;
use timada_tenancy::{AuthorizeAliexpress, CompanyState, LegalIdentity};
use topcoat::mail::{Mailbox, MemoryTransport};

use super::*;
use crate::mailroom::tests::{BASE_URL, room, rows, store};

/// A company whose owner has an address, its AliExpress account connected.
async fn company(store: &Turso) -> CompanyState {
    let evento = Evento::new(store.clone());
    evento::append("user-alice")
        .original_version(0)
        .event(&timada_identity::aggregator::EmailRegistered {
            email: "alice@example.org".to_owned(),
            label: "Alice".to_owned(),
            password_hash: String::new(),
        })
        .commit(&evento)
        .await
        .unwrap();
    timada_identity::read_model_subscription::<Turso>(crate::db::Db::from(store.clone()))
        .ephemeral()
        .run_once(store)
        .await
        .unwrap();
    let tenancy = timada_tenancy::Command(evento);
    let company = tenancy
        .create_company(
            "user-alice",
            LegalIdentity {
                legal_name: "Acme SAS".into(),
                legal_form: "SAS".into(),
                siret: "12002701600092".into(),
                line1: "1 rue de la Paix".into(),
                postal_code: "75002".into(),
                city: "Paris".into(),
                country: "FR".into(),
                contact_email: "shop@example.org".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    connect(store, &company.id, b"access").await;
    company
}

async fn connect(store: &Turso, company_id: &str, access_token_sealed: &[u8]) {
    connect_until(store, company_id, access_token_sealed, 0).await;
}

/// Connected with an access AliExpress renews until `refresh_expires_at`
/// (0 for ever).
async fn connect_until(
    store: &Turso,
    company_id: &str,
    access_token_sealed: &[u8],
    refresh_expires_at: u64,
) {
    timada_tenancy::Command(Evento::new(store.clone()))
        .authorize_aliexpress(
            "user-alice",
            company_id,
            AuthorizeAliexpress {
                access_token_sealed: access_token_sealed.to_vec(),
                refresh_token_sealed: b"refresh".to_vec(),
                expires_at: crate::auth::now() + 30 * 86_400,
                refresh_expires_at,
                account: "shop@example.org".into(),
            },
        )
        .await
        .unwrap();
}

/// AliExpress takes the company's tokens no more; when it was noticed.
async fn lapse(store: &Turso, company_id: &str, access_token_sealed: &[u8]) -> u64 {
    let tenancy = timada_tenancy::Command(Evento::new(store.clone()));
    assert!(
        tenancy
            .note_aliexpress_lapsed("timada-aliexpress", company_id, access_token_sealed)
            .await
            .unwrap()
    );
    let company = tenancy.load_company(company_id).await.unwrap().unwrap();
    company.aliexpress.unwrap().lapsed_at.unwrap()
}

async fn pass(store: &Turso, room: &Arc<Mailroom>) {
    subscription::<Turso>(room.clone())
        .ephemeral()
        .no_retry()
        .run_once(store)
        .await
        .expect("a pass never fails for a mail");
}

async fn run(store: &Turso, room: &Arc<Mailroom>) -> usize {
    pass(store, room).await;
    room.sweep(crate::auth::now()).await.unwrap()
}

/// Two nodes see a company's access lapse; one tells the owner, once, with
/// where to connect the account again.
#[tokio::test]
async fn the_owners_are_told_once_that_the_access_lapsed() {
    let store = store().await;
    let transport = MemoryTransport::new();
    let node_a = room(&store, transport.clone(), "node-a");
    let node_b = room(&store, transport.clone(), "node-b");
    let company = company(&store).await;

    // Connected: nothing to tell.
    assert_eq!(run(&store, &node_a).await, 0);
    assert!(rows(&store).await.is_empty());

    let lapsed_at = lapse(&store, &company.id, b"access").await;
    assert_eq!(run(&store, &node_a).await, 1);
    assert_eq!(run(&store, &node_b).await, 0);
    let mails = transport.sent();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to(), [Mailbox::new("alice@example.org").unwrap()]);
    assert_eq!(
        mails[0].subject(),
        "Connect the AliExpress account of Acme SAS again"
    );
    let wire = String::from_utf8(mails[0].formatted())
        .unwrap()
        .replace("=\r\n", "");
    assert!(
        wire.contains(&company_link(BASE_URL, &company.id)),
        "{wire}"
    );
    let lapse = Lapse {
        company_id: &company.id,
        at: lapsed_at,
        ahead: false,
    };
    let notice = load_lapse_notice(&Evento::new(store.clone()), lapse)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.sending, Sending::Sent);
    pass(&store, &node_a).await;
    pass(&store, &node_b).await;
    assert!(rows(&store).await.is_empty());
    assert_eq!(run(&store, &node_b).await, 0);
    assert_eq!(transport.sent().len(), 1);
}

/// An owner who connected the account again before the mail left is not
/// told of a lapse that is over.
#[tokio::test]
async fn a_notice_is_dropped_once_the_account_is_connected_again() {
    let store = store().await;
    let transport = MemoryTransport::new();
    let node = room(&store, transport.clone(), "node-a");
    let company = company(&store).await;
    lapse(&store, &company.id, b"access").await;
    connect(&store, &company.id, b"access-2").await;
    assert_eq!(run(&store, &node).await, 0);
    assert!(transport.sent().is_empty());
    assert!(rows(&store).await.is_empty());
}

/// AliExpress stops renewing a company's access within a day: the owner is
/// told ahead, once for that date, by one of two nodes.
#[tokio::test]
async fn the_owners_are_told_ahead_once_that_the_access_ends() {
    let store = store().await;
    let transport = MemoryTransport::new();
    let node_a = room(&store, transport.clone(), "node-a");
    let node_b = room(&store, transport.clone(), "node-b");
    let company = company(&store).await;
    let ends_at = crate::auth::now() + 3_600;
    connect_until(&store, &company.id, b"access-2", ends_at).await;
    let evento = Evento::new(store.clone());

    assert!(
        timada_aliexpress::owe_lapse_ahead(&evento, &company.id, ends_at)
            .await
            .unwrap()
    );
    // The next sweep, or another node's, owes nothing more.
    assert!(
        !timada_aliexpress::owe_lapse_ahead(&evento, &company.id, ends_at)
            .await
            .unwrap()
    );
    assert_eq!(run(&store, &node_a).await, 1);
    assert_eq!(run(&store, &node_b).await, 0);
    let mails = transport.sent();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to(), [Mailbox::new("alice@example.org").unwrap()]);
    assert_eq!(
        mails[0].subject(),
        "The AliExpress connection of Acme SAS ends soon"
    );
    let wire = String::from_utf8(mails[0].formatted())
        .unwrap()
        .replace("=\r\n", "");
    assert!(
        wire.contains(&company_link(BASE_URL, &company.id)),
        "{wire}"
    );
    assert!(
        wire.contains(&timada_core::civil::format_time(ends_at)),
        "{wire}"
    );
    let lapse = Lapse {
        company_id: &company.id,
        at: ends_at,
        ahead: true,
    };
    let notice = load_lapse_notice(&evento, lapse).await.unwrap().unwrap();
    assert_eq!(notice.sending, Sending::Sent);
    pass(&store, &node_a).await;
    pass(&store, &node_b).await;
    assert!(rows(&store).await.is_empty());
    assert!(
        !timada_aliexpress::owe_lapse_ahead(&evento, &company.id, ends_at)
            .await
            .unwrap()
    );
    assert_eq!(run(&store, &node_b).await, 0);
    assert_eq!(transport.sent().len(), 1);
}

/// An owner who connected the account again before the mail left is not
/// told of an end that is no longer the access's.
#[tokio::test]
async fn a_notice_ahead_is_dropped_once_the_account_is_connected_again() {
    let store = store().await;
    let transport = MemoryTransport::new();
    let node = room(&store, transport.clone(), "node-a");
    let company = company(&store).await;
    let ends_at = crate::auth::now() + 3_600;
    connect_until(&store, &company.id, b"access-2", ends_at).await;
    assert!(
        timada_aliexpress::owe_lapse_ahead(&Evento::new(store.clone()), &company.id, ends_at)
            .await
            .unwrap()
    );
    connect_until(&store, &company.id, b"access-3", ends_at + 2 * 86_400).await;
    assert_eq!(run(&store, &node).await, 0);
    assert!(transport.sent().is_empty());
    assert!(rows(&store).await.is_empty());
}
