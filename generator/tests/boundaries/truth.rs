use futures_util::TryStreamExt;
use mongodb::bson::{Bson, Document, doc};
use saltation_gen::shared::truth::{Label, RUST_JOURNAL_FORMAT, run_journal_format};

#[test]
fn label_documents_keep_subject_scope_and_nullable_scenario_fields() {
    let normal = Label {
        request_id: "request".into(),
        subject_type: "customer".into(),
        subject_id: "customer-1".into(),
        label: "normal".into(),
        run_id: "run".into(),
        scenario: None,
        scenario_instance_id: None,
    };
    assert_eq!(
        normal.to_document().unwrap(),
        doc! {
            "request_id": "request", "subject_type": "customer", "subject_id": "customer-1",
            "label": "normal", "run_id": "run", "scenario": Bson::Null,
            "scenario_instance_id": Bson::Null,
        }
    );

    for (id, role) in [("payer", "B"), ("receiver", "C")] {
        let label = Label {
            subject_type: "account".into(),
            subject_id: id.into(),
            label: role.into(),
            scenario: Some("bc".into()),
            scenario_instance_id: Some("episode".into()),
            ..normal.clone()
        };
        let doc = label.to_document().unwrap();
        let stored =
            Document::from_reader(&mut mongodb::bson::to_vec(&doc).unwrap().as_slice()).unwrap();
        assert_eq!(stored.get_str("request_id").unwrap(), "request");
        assert_eq!(stored.get_str("subject_type").unwrap(), "account");
        assert_eq!(stored.get_str("subject_id").unwrap(), id);
        assert_eq!(stored.get_str("label").unwrap(), role);
        assert_eq!(stored.get_str("scenario_instance_id").unwrap(), "episode");
    }

    assert!(
        Label {
            subject_type: "card".into(),
            ..normal.clone()
        }
        .to_document()
        .is_err()
    );
    assert!(
        Label {
            label: "unknown".into(),
            ..normal
        }
        .to_document()
        .is_err()
    );
}

#[test]
fn journal_implementation_identity_comes_from_format_provenance() {
    assert_eq!(
        run_journal_format(&doc! {
            "inputs": { "journal_format": RUST_JOURNAL_FORMAT },
            "provenance": { "code_revision": "aabbcc" },
        }),
        None
    );
    assert_eq!(
        run_journal_format(&doc! {
            "provenance": { "journal_format": RUST_JOURNAL_FORMAT, "code_revision": "ddeeff" },
        }),
        Some(RUST_JOURNAL_FORMAT)
    );
    assert_eq!(
        run_journal_format(&doc! {
            "provenance": { "journal_format": 1 },
        }),
        None
    );
}

#[tokio::test]
#[ignore = "requires an isolated real MongoDB supplied via SALTATION_TEST_MONGO_URI"]
async fn real_mongo_journals_preserve_fences_and_persisted_shapes() -> anyhow::Result<()> {
    let uri = std::env::var("SALTATION_TEST_MONGO_URI")?;
    let client = mongodb::Client::with_uri_str(uri).await?;
    let database = client.database(&format!("truth_wire_{}", ulid::Ulid::new()));
    let result = exercise_mongo(database.clone()).await;
    let cleanup = database.drop().await;
    result?;
    cleanup?;
    Ok(())
}

async fn exercise_mongo(database: mongodb::Database) -> anyhow::Result<()> {
    use std::collections::BTreeMap;

    use saltation_gen::shared::truth::{RecoveryJournal, Stage6Journal, TruthStore};

    let truth = TruthStore::from_database(database.clone());
    truth.setup().await?;
    let indexes: Vec<_> = truth.labels.list_indexes().await?.try_collect().await?;
    let index = indexes
        .iter()
        .find(|index| {
            index
                .options
                .as_ref()
                .and_then(|options| options.name.as_deref())
                == Some("label_key")
        })
        .unwrap();
    assert_eq!(
        index.keys,
        doc! { "request_id": 1, "subject_type": 1, "subject_id": 1 }
    );
    assert_eq!(index.options.as_ref().unwrap().unique, Some(true));
    let labels = ["B", "C"].map(|role| Label {
        request_id: "two-subject".into(),
        subject_type: "account".into(),
        subject_id: format!("account-{role}"),
        label: role.into(),
        run_id: "small".into(),
        scenario: Some("bc".into()),
        scenario_instance_id: Some("episode".into()),
    });
    let labels = labels
        .iter()
        .map(Label::to_document)
        .collect::<Result<Vec<_>, _>>()?;
    let small = RecoveryJournal::new(&truth, "small", "owner");
    let resumed_small = RecoveryJournal::new(&truth, "small", "resumed");
    let inputs = doc! { "seed": 1, "fixture": { "sender": "a", "receiver": "b" } };
    let run = small.claim(inputs.clone(), None).await?;
    assert_eq!(run_journal_format(&run), Some(RUST_JOURNAL_FORMAT));
    assert_eq!(run.get_document("operations")?, &doc! {});
    small
        .prepare("transfer", doc! { "state": "prepared", "labels": &labels })
        .await?;
    small.ensure_labels("two-subject", &labels).await?;
    let by_id = BTreeMap::from([("two-subject".to_owned(), labels)]);
    small.ensure_labels_batch(&by_id).await?;
    let mut conflict = by_id.clone();
    conflict.get_mut("two-subject").unwrap()[0].insert("label", "A");
    assert!(small.ensure_labels_batch(&conflict).await.is_err());
    assert!(
        resumed_small
            .claim(inputs.clone(), Some("wrong"))
            .await
            .is_err()
    );
    let run = resumed_small.claim(inputs, Some("owner")).await?;
    assert_eq!(run.get_str("owner")?, "resumed");
    assert!(
        small
            .transition("transfer", "prepared", "unconfirmed")
            .await
            .is_err()
    );
    resumed_small
        .transition("transfer", "prepared", "unconfirmed")
        .await?;
    resumed_small
        .transition("transfer", "unconfirmed", "succeeded")
        .await?;
    resumed_small.finish(None).await?;
    resumed_small.release().await?;

    truth.runs.insert_many([
        doc! { "_id": "python-small", "kind": "generator-bc", "inputs": {}, "operations": {} },
        doc! { "_id": "python-stage6", "kind": "generator-stage6", "inputs": {}, "provenance": { "code_revision": "abc" } },
    ]).await?;
    assert!(
        RecoveryJournal::new(&truth, "python-small", "new")
            .claim(doc! {}, None)
            .await
            .is_err()
    );
    assert!(
        Stage6Journal::new(&truth, "python-stage6", "new")?
            .claim(doc! {}, None, None)
            .await
            .is_err()
    );
    let leases = database.collection::<Document>("stage6_leases");
    assert_eq!(leases.count_documents(doc! {}).await?, 0);
    let python_small = truth
        .runs
        .find_one(doc! { "_id": "python-small" })
        .await?
        .unwrap();
    assert!(!python_small.contains_key("owner"));

    let inputs = doc! {
        "version": 2, "workload_version": 2, "run": { "days": 1, "live_at": Bson::Null },
        "backfill_end": "2026-01-02T00:00:00+09:00",
        "schedule_digest": "backfill", "backfill_schedule_digest": "backfill",
        "planned_counts": { "backfill": { "operations": 2 }, "live": { "operations": 0 } },
    };
    let first = Stage6Journal::new(&truth, "stage6", "first")?;
    let successor = Stage6Journal::new(&truth, "stage6", "successor")?;
    assert!(
        first
            .claim(
                doc! {},
                None,
                Some(doc! { "nested": [{ "Access-Token": "x" }] })
            )
            .await
            .is_err()
    );
    assert_eq!(leases.count_documents(doc! {}).await?, 0);
    let run = first
        .claim(inputs.clone(), None, Some(doc! { "code_revision": "r1" }))
        .await?;
    assert_eq!(run_journal_format(&run), Some(RUST_JOURNAL_FORMAT));
    let acquired = leases.find_one(doc! { "_id": "bank" }).await?.unwrap();
    assert_eq!(
        acquired.get_str("claim_id")?,
        run.get_str("stage6_claim_id")?
    );
    assert_eq!(acquired.get("prior_owner"), Some(&Bson::Null));
    let other = Stage6Journal::new(&truth, "other", "outsider")?;
    assert!(other.claim(doc! {}, Some("first"), None).await.is_err());

    let day = "2026-01-01";
    let normal = format!("normal_card:{day}:customer");
    let items = [
        (
            normal.clone(),
            "card".into(),
            doc! {
                "episode_kind": "normal_card", "scenario_class": "normal", "persona": "student",
                "request_id": "normal-request", "prior_to_live": true,
            },
        ),
        (
            "scenario".into(),
            "send".into(),
            doc! {
                "episode_kind": "B", "scenario_class": "B", "persona": "student", "actor": "sender",
                "request_id": "scenario-request",
            },
        ),
    ];
    let batch = first.prepare_batch(&items).await?;
    let normal_key = (normal.clone(), "card".to_owned());
    let scenario_key = ("scenario".to_owned(), "send".to_owned());
    let normal_row = batch[&normal_key].clone();
    let operation_id = normal_row.get_document("_id")?;
    assert_eq!(
        operation_id.keys().map(String::as_str).collect::<Vec<_>>(),
        ["run_id", "episode_id", "name"]
    );
    first.mark_unconfirmed_wave(&[normal_row]).await?;
    assert!(first.unresolved().await?);
    assert!(first.finish(doc! {}).await.is_err());
    first
        .complete_wave(&[(
            normal.clone(),
            "card".into(),
            "declined".into(),
            doc! { "status": 200 },
        )])
        .await?;
    let totals = first.totals().await?;
    let breakdown = first.operation_breakdown().await?;
    assert_eq!(first.prune_completed_normal_day(day).await?, 1);
    assert_eq!(first.prune_completed_normal_day(day).await?, 0);
    assert_eq!(first.totals().await?, totals);
    assert_eq!(first.operation_breakdown().await?, breakdown);

    leases
        .update_one(
            doc! { "_id": "bank", "owner": "first" },
            doc! { "$set": {
                "owner": "interrupted", "claim_id": "lost-claim", "prior_owner": Bson::Null,
                "predecessor_owners": ["first"]
            } },
        )
        .await?;
    assert!(
        successor
            .claim(inputs.clone(), Some("first"), None)
            .await
            .is_err()
    );
    let mut wrong_inputs = inputs.clone();
    wrong_inputs.insert("backfill_schedule_digest", "changed");
    assert!(
        successor
            .claim(wrong_inputs, Some("interrupted"), None)
            .await
            .is_err()
    );
    assert_eq!(
        leases
            .find_one(doc! { "_id": "bank" })
            .await?
            .unwrap()
            .get_str("owner")?,
        "interrupted",
    );
    let run = successor
        .claim(inputs.clone(), Some("interrupted"), None)
        .await?;
    assert_eq!(run.get_str("owner")?, "successor");
    assert_eq!(
        run.get_document("provenance")?.get_str("code_revision")?,
        "r1"
    );
    assert!(first.save_progress(doc! {}).await.is_err());

    let (episode, name, mut record) = items[1].clone();
    record.insert("request_id", "unused-replacement");
    let loaded = successor
        .prepare_batch(&[(episode.clone(), name.clone(), record)])
        .await?;
    assert_eq!(
        loaded[&scenario_key].get_str("request_id")?,
        "scenario-request"
    );
    assert_eq!(loaded[&scenario_key].get_str("owner")?, "first");
    successor
        .mark_unconfirmed_wave(&[loaded[&scenario_key].clone()])
        .await?;
    assert!(
        first
            .mark_unconfirmed_wave(&[batch[&scenario_key].clone()])
            .await
            .is_err()
    );
    successor.retry_after_maintenance(&episode, &name).await?;
    let prepared_again = successor.get_operation(&episode, &name).await?.unwrap();
    assert_eq!(prepared_again.get_str("state")?, "prepared");
    assert_eq!(prepared_again.get_str("request_id")?, "scenario-request");
    assert!(!successor.unresolved().await?);
    successor.mark_unconfirmed_wave(&[prepared_again]).await?;
    successor
        .complete_wave(&[(episode.clone(), name.clone(), "succeeded".into(), doc! {})])
        .await?;
    successor.require_success(&episode, &[name], &[]).await?;
    successor.credit("jan", "B", "sender", &episode).await?;
    successor.credit("jan", "B", "sender", &episode).await?;
    assert_eq!(
        successor.totals().await?,
        doc! {
            "states": { "declined": 1, "succeeded": 1 }, "credit": { "jan": { "B": 1 } },
        }
    );
    let (states, credits) = successor.scenario_outcomes().await?;
    assert!(states[&(episode, Some("sender".to_owned()))].contains("succeeded"));
    assert!(credits.contains(&("jan".into(), "B".into(), "sender".into())));

    successor
        .save_progress(doc! { "backfill_finished": true })
        .await?;
    successor.finish(doc! { "backfill": "done" }).await?;
    truth
        .runs
        .update_one(
            doc! { "_id": "stage6", "owner": "successor" },
            doc! { "$unset": { "owner": "" } },
        )
        .await?;
    assert!(other.claim(doc! {}, None, None).await.is_err());
    let mut live = inputs;
    live.get_document_mut("run")?
        .insert("live_at", "2026-01-02T00:00:00+09:00");
    live.get_document_mut("planned_counts")?
        .insert("live", doc! { "operations": 5 });
    live.insert("schedule_digest", "with-live");
    let live_owner = Stage6Journal::new(&truth, "stage6", "live")?;
    let run = live_owner.claim(live, Some("successor"), None).await?;
    assert!(!run.contains_key("completed"));
    assert!(!run.contains_key("summary"));
    live_owner.release().await?;
    assert_eq!(leases.count_documents(doc! {}).await?, 0);
    other.claim(doc! {}, None, None).await?;
    other.release().await?;
    Ok(())
}
