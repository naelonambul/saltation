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
    let small = RecoveryJournal::new(&truth, "small");
    small.start(doc! {"seed": 1}).await?;
    assert!(small.start(doc! {"seed": 1}).await.is_err());
    small
        .prepare("transfer", doc! { "state": "prepared", "labels": &labels })
        .await?;
    small.ensure_labels("two-subject", &labels).await?;
    let by_id = BTreeMap::from([("two-subject".to_owned(), labels)]);
    small.ensure_labels_batch(&by_id).await?;
    let mut conflict = by_id.clone();
    conflict.get_mut("two-subject").unwrap()[0].insert("label", "A");
    assert!(small.ensure_labels_batch(&conflict).await.is_err());
    small.finish(None).await?;
    assert!(
        truth
            .runs
            .find_one(doc! {"_id":"small"})
            .await?
            .unwrap()
            .get_bool("completed")?
    );

    truth.runs.insert_many([
        doc! { "_id": "python-small", "kind": "generator-bc", "inputs": {}, "operations": {} },
        doc! { "_id": "python-stage6", "kind": "generator-stage6", "inputs": {}, "provenance": { "code_revision": "abc" } },
    ]).await?;
    assert!(
        RecoveryJournal::new(&truth, "python-small")
            .start(doc! {})
            .await
            .is_err()
    );
    let python_small = truth
        .runs
        .find_one(doc! { "_id": "python-small" })
        .await?
        .unwrap();
    assert!(!python_small.contains_key("owner"));

    let inputs = doc! {
        "version": 2, "workload_version": 2, "run": { "days": 1, "live_at": "2026-01-02T00:00:00+09:00" },
        "backfill_end": "2026-01-02T00:00:00+09:00",
        "schedule_digest": "backfill", "backfill_schedule_digest": "backfill",
        "planned_counts": { "backfill": { "operations": 2 }, "live": { "operations": 0 } },
    };
    let start = |owner: &str, live| {
        Stage6Journal::start(
            &truth,
            "stage6",
            owner.to_owned(),
            inputs.clone(),
            doc! {},
            live,
        )
    };
    let (first, _) = start("first", false).await?;
    let incomplete = truth.runs.find_one(doc! {"_id":"stage6"}).await?.unwrap();
    assert!(!incomplete.get_bool("completed")?);
    assert!(start("other", false).await.is_err());
    assert!(start("live", true).await.is_err());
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

    assert_eq!(
        batch[&scenario_key].get_str("request_id")?,
        "scenario-request"
    );
    let (episode, name, _) = items[1].clone();
    first
        .complete_wave(&[(episode.clone(), name.clone(), "succeeded".into(), doc! {})])
        .await?;
    first.require_success(&episode, &[name], &[]).await?;
    first.credit("jan", "B", "sender", &episode).await?;
    let (states, credits) = first.scenario_outcomes().await?;
    assert!(states[&(episode, Some("sender".to_owned()))].contains("succeeded"));
    assert!(credits.contains(&("jan".into(), "B".into(), "sender".into())));
    first
        .save_progress(doc! {"status":"backfill_ready", "backfill_finished":true})
        .await?;
    let (live, _) = start("live", true).await?;
    assert!(start("second-live", true).await.is_err());
    assert!(first.finish(doc! {}).await.is_err());
    live.finish(doc! {}).await?;
    let run = truth.runs.find_one(doc! {"_id":"stage6"}).await?.unwrap();
    assert!(run.get_bool("completed")?);
    assert!(start("other", false).await.is_err());
    let mut backfill = inputs.clone();
    backfill
        .get_document_mut("run")?
        .insert("live_at", Bson::Null);
    let (finished, _) =
        Stage6Journal::start(&truth, "backfill", "first".into(), backfill, doc! {}, false).await?;
    finished
        .save_progress(doc! {"backfill_finished": true})
        .await?;
    finished.finish(doc! {}).await?;
    assert!(
        Stage6Journal::start(&truth, "backfill", "live".into(), inputs, doc! {}, true)
            .await
            .is_err()
    );
    assert!(
        truth
            .runs
            .find_one(doc! {"_id": "backfill"})
            .await?
            .unwrap()
            .get_bool("completed")?
    );
    Ok(())
}
