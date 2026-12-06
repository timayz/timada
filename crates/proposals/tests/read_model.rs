mod common;

use common::*;
use timada_core::db::Db;
use timada_core::page::PageFrom;
use timada_proposals::aggregator::Fact;
use timada_proposals::{
    Command, ProposalError, ProposalStatus, answered_proposals, count_waiting, new_batch_id,
    read_model_subscription, waiting_batches, waiting_in_batch, waiting_proposals, waiting_sources,
};

async fn catch_up(executor: &evento::Turso, pool: &Db) {
    read_model_subscription::<evento::Turso>(pool.clone())
        .run_once(executor)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_lists_follow_the_proposals() {
    let (executor, pool) = executor_with_pool().await;
    let proposals = Command::new(executor.clone(), TENANT);
    let one = prepared(&proposals).await;
    let two = prepared(&proposals).await;
    let mut by_hand = texts();
    by_hand.source = "person".to_owned();
    let three = proposals.prepare(ALICE, by_hand, NOW).await.unwrap();
    // Another shop's are its own.
    prepared(&Command::new(executor.clone(), "other")).await;

    catch_up(&executor, &pool).await;
    assert_eq!(count_waiting(&pool, TENANT).await.unwrap(), 3);
    assert_eq!(count_waiting(&pool, "other").await.unwrap(), 1);
    assert_eq!(
        waiting_sources(&pool, TENANT).await.unwrap(),
        [("person".to_owned(), 1), ("writer".to_owned(), 2)]
    );
    let waiting = waiting_proposals(&pool, TENANT, PageFrom::First, 10)
        .await
        .unwrap();
    assert_eq!(waiting.rows.len(), 3);
    let row = waiting.rows.iter().find(|row| row.id == one).unwrap();
    assert_eq!(row.status(), ProposalStatus::Waiting);
    assert_eq!(row.subject_name, "Gants");
    assert_eq!(row.prepared_by, BOB);
    assert_eq!(row.changes.0, texts().changes);
    assert!(!row.is_expired(NOW));
    assert!(row.is_expired(row.valid_until as u64 + 1));
    assert!(
        answered_proposals(&pool, TENANT, PageFrom::First, 10)
            .await
            .unwrap()
            .rows
            .is_empty()
    );

    proposals
        .approve(
            ALICE,
            &one,
            vec![("name".into(), "Gants d'été".into())],
            NOW,
        )
        .await
        .unwrap();
    proposals.refuse(ALICE, &two, "Not now.").await.unwrap();
    catch_up(&executor, &pool).await;
    // Delivery may repeat: the rows do not drift.
    catch_up(&executor, &pool).await;

    assert_eq!(count_waiting(&pool, TENANT).await.unwrap(), 1);
    let waiting = waiting_proposals(&pool, TENANT, PageFrom::First, 10)
        .await
        .unwrap();
    assert_eq!(
        waiting.rows.iter().map(|row| &row.id).collect::<Vec<_>>(),
        [&three]
    );
    let answered = answered_proposals(&pool, TENANT, PageFrom::First, 10)
        .await
        .unwrap();
    assert_eq!(answered.rows.len(), 2);
    let approved = answered.rows.iter().find(|row| row.id == one).unwrap();
    assert_eq!(approved.status(), ProposalStatus::Approved);
    assert_eq!(approved.answered_by, ALICE);
    assert!(approved.edited);
    assert_eq!(approved.changes.0[0].after, "Gants d'été");
    let refused = answered.rows.iter().find(|row| row.id == two).unwrap();
    assert_eq!(refused.status(), ProposalStatus::Refused);
    assert_eq!(refused.note, "Not now.");

    proposals.record_applied("saga", &one).await.unwrap();
    catch_up(&executor, &pool).await;
    let answered = answered_proposals(&pool, TENANT, PageFrom::First, 10)
        .await
        .unwrap();
    let applied = answered.rows.iter().find(|row| row.id == one).unwrap();
    assert_eq!(applied.status(), ProposalStatus::Applied);
    assert_eq!(applied.answered_by, ALICE);
}

#[tokio::test]
async fn a_list_is_read_a_page_at_a_time() {
    let (executor, pool) = executor_with_pool().await;
    let proposals = Command::new(executor.clone(), TENANT);
    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(prepared(&proposals).await);
    }
    catch_up(&executor, &pool).await;
    let first = waiting_proposals(&pool, TENANT, PageFrom::First, 2)
        .await
        .unwrap();
    assert_eq!(first.rows.len(), 2);
    assert_eq!(first.newer, None);
    let second = waiting_proposals(
        &pool,
        TENANT,
        PageFrom::Older(first.older.as_ref().unwrap()),
        2,
    )
    .await
    .unwrap();
    let third = waiting_proposals(
        &pool,
        TENANT,
        PageFrom::Older(second.older.as_ref().unwrap()),
        2,
    )
    .await
    .unwrap();
    assert_eq!(third.rows.len(), 1);
    assert_eq!(third.older, None);
    let mut seen: Vec<String> = [&first, &second, &third]
        .iter()
        .flat_map(|page| page.rows.iter().map(|row| row.id.clone()))
        .collect();
    seen.sort();
    ids.sort();
    assert_eq!(seen, ids);
    let back = waiting_proposals(
        &pool,
        TENANT,
        PageFrom::Newer(third.newer.as_ref().unwrap()),
        2,
    )
    .await
    .unwrap();
    assert_eq!(back.rows, second.rows);
}

#[tokio::test]
async fn the_proposals_of_a_batch_are_listed_together_while_they_wait() {
    let (executor, pool) = executor_with_pool().await;
    let proposals = Command::new(executor.clone(), TENANT);
    let batch = new_batch_id();
    let in_batch = |subject: &str, warnings: &[&str]| {
        let mut prepare = texts();
        prepare.subject_id = subject.to_owned();
        prepare.source = "agent Claude".to_owned();
        prepare.batch_id = Some(batch.clone());
        prepare.warnings = warnings
            .iter()
            .map(|warning| (*warning).to_owned())
            .collect();
        prepare.facts = vec![
            Fact {
                label: " What a sale leaves ".to_owned(),
                value: "3.20 EUR".to_owned(),
            },
            // A fact that says nothing is not kept.
            Fact {
                label: "Empty".to_owned(),
                value: " ".to_owned(),
            },
        ];
        prepare
    };
    let one = proposals
        .prepare(BOB, in_batch("p1", &[]), NOW)
        .await
        .unwrap();
    let two = proposals
        .prepare(BOB, in_batch("p2", &[" Below break-even. ", ""]), NOW)
        .await
        .unwrap();
    // One prepared alone is in no batch, and a batch is no free text.
    let alone = prepared(&proposals).await;
    let mut named = texts();
    named.batch_id = Some("the lot".to_owned());
    assert!(matches!(
        proposals.prepare(BOB, named, NOW).await,
        Err(ProposalError::InvalidBatch)
    ));
    let marked = proposals.load_proposal(&two).await.unwrap().unwrap();
    assert_eq!(marked.batch_id, batch);
    assert_eq!(marked.warnings, ["Below break-even."]);

    catch_up(&executor, &pool).await;
    let batches = waiting_batches(&pool, TENANT, 10).await.unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(
        (batches[0].batch_id.as_str(), batches[0].waiting),
        (batch.as_str(), 2)
    );
    assert_eq!(batches[0].source, "agent Claude");
    assert_eq!(batches[0].reason, texts().reason);
    let rows = waiting_in_batch(&pool, TENANT, &batch).await.unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        [one.as_str(), two.as_str()]
    );
    assert_eq!(rows[1].warnings.0, ["Below break-even."]);
    assert_eq!(
        rows[1].facts.0,
        [Fact {
            label: "What a sale leaves".to_owned(),
            value: "3.20 EUR".to_owned(),
        }]
    );
    assert!(
        waiting_in_batch(&pool, TENANT, "")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        waiting_in_batch(&pool, "other", &batch)
            .await
            .unwrap()
            .is_empty()
    );
    let waiting = waiting_proposals(&pool, TENANT, PageFrom::First, 10)
        .await
        .unwrap();
    let row = waiting.rows.iter().find(|row| row.id == alone).unwrap();
    assert!(row.batch_id.is_empty() && row.warnings.0.is_empty());

    // Each is answered alone: the batch holds what still waits.
    proposals
        .refuse(ALICE, &one, "Not this one.")
        .await
        .unwrap();
    catch_up(&executor, &pool).await;
    assert_eq!(
        waiting_batches(&pool, TENANT, 10).await.unwrap()[0].waiting,
        1
    );
    proposals.refuse(ALICE, &two, "").await.unwrap();
    catch_up(&executor, &pool).await;
    assert!(waiting_batches(&pool, TENANT, 10).await.unwrap().is_empty());
}
