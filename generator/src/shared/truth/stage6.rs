use super::check_safe;
use std::collections::{BTreeMap, BTreeSet};

use futures_util::TryStreamExt;
use mongodb::bson::{Bson, Document, doc};
use mongodb::options::ReturnDocument;
use mongodb::{Collection, Database};

use super::format::{rust_inputs, rust_provenance};
use super::recovery::{RecoveryError, is_duplicate, matched};
use super::store::{TruthStore, create_index, durable_collection};

#[path = "stage6_reports.rs"]
mod reports;

pub type OperationKey = (String, String);
pub type PreparedOperations = BTreeMap<OperationKey, Document>;
pub type ScenarioStates = BTreeMap<(String, Option<String>), BTreeSet<String>>;
pub type ScenarioCredits = BTreeSet<(String, String, String)>;

const TERMINAL: [&str; 2] = ["succeeded", "declined"];
const RUN_KIND: &str = "generator-stage6";
const ROW_FIELDS: [&str; 7] = [
    "_id",
    "run_id",
    "episode_id",
    "name",
    "owner",
    "state",
    "result",
];
const ROW_CHANGED: &str = "stage 6 operation state changed";

pub struct Stage6Journal {
    database: Database,
    runs: Collection<Document>,
    operations: Collection<Document>,
    credit: Collection<Document>,
    pub run_id: String,
    pub owner: String,
}

impl Stage6Journal {
    pub async fn start(
        truth: &TruthStore,
        run_id: &str,
        owner: String,
        inputs: Document,
        provenance: Document,
        live: bool,
    ) -> Result<(Self, Document), RecoveryError> {
        check_safe(&inputs)?;
        check_safe(&provenance)?;
        let database = truth.database.clone();
        let journal = Self {
            runs: durable_collection(&database, "runs"),
            operations: durable_collection(&database, "stage6_operations"),
            credit: durable_collection(&database, "stage6_credit"),
            database,
            run_id: run_id.to_owned(),
            owner,
        };
        let inputs = rust_inputs(inputs);
        let progress = if live {
            let mut key = journal.run_key();
            key.insert(
                "provenance.journal_format",
                super::format::RUST_JOURNAL_FORMAT,
            );
            key.extend(doc! {
                "inputs": {"$eq": inputs}, "completed": false, "progress.backfill_finished": true,
                "progress.status": "backfill_ready", "progress.live_started": Bson::Null,
            });
            let row = journal
                .runs
                .find_one_and_update(
                    key,
                    doc! { "$set": { "progress.status": "running", "owner": &journal.owner } },
                )
                .return_document(ReturnDocument::After)
                .await?
                .ok_or_else(|| {
                    RecoveryError::conflict("live requires a matching finished backfill")
                })?;
            row.get_document("progress")?.clone()
        } else {
            let mut row = journal.run_key();
            row.extend(doc! {"inputs": inputs, "provenance": rust_provenance(provenance), "completed": false, "owner": &journal.owner});
            journal.runs.insert_one(row).await?;
            doc! {}
        };
        create_index(
            &journal.operations,
            doc! { "run_id": 1, "state": 1, "episode_id": 1, "name": 1 },
            Some("stage6_run_state_episode"),
            false,
        )
        .await?;
        create_index(
            &journal.credit,
            doc! { "run_id": 1, "window": 1, "kind": 1 },
            None,
            false,
        )
        .await?;
        Ok((journal, progress))
    }

    fn run_key(&self) -> Document {
        doc! { "_id": &self.run_id, "kind": RUN_KIND }
    }

    fn operation_key(&self, episode_id: &str, name: &str) -> Document {
        doc! {
            "_id": { "run_id": &self.run_id, "episode_id": episode_id, "name": name },
            "run_id": &self.run_id,
        }
    }

    async fn update_run(&self, update: Document) -> Result<(), RecoveryError> {
        let mut key = self.run_key();
        key.extend(doc! {"owner": &self.owner, "completed": false});
        matched(
            self.runs.update_one(key, update).await?.matched_count,
            1,
            "run is no longer active",
        )
    }

    pub async fn save_progress(&self, progress: Document) -> Result<(), RecoveryError> {
        check_safe(&progress)?;
        self.update_run(doc! { "$set": { "progress": progress } })
            .await
    }

    pub async fn get_operation(
        &self,
        episode_id: &str,
        name: &str,
    ) -> Result<Option<Document>, RecoveryError> {
        Ok(self
            .operations
            .find_one(self.operation_key(episode_id, name))
            .await?)
    }

    fn prepared_row(
        &self,
        episode_id: &str,
        name: &str,
        record: &Document,
    ) -> Result<Document, RecoveryError> {
        if record
            .keys()
            .any(|key| key != "state" && ROW_FIELDS.contains(&key.as_str()))
            || record
                .get("state")
                .is_some_and(|state| state.as_str() != Some("prepared"))
        {
            return Err(RecoveryError::conflict(
                "invalid stage 6 prepared operation",
            ));
        }
        check_safe(record)?;
        let mut row = record.clone();
        row.extend(self.operation_key(episode_id, name));
        row.extend(doc! { "episode_id": episode_id, "name": name, "owner": &self.owner, "state": "prepared" });
        Ok(row)
    }

    pub async fn prepare(
        &self,
        episode_id: &str,
        name: &str,
        record: Document,
    ) -> Result<Document, RecoveryError> {
        let prepared = self.prepared_row(episode_id, name, &record)?;
        self.operations.insert_one(&prepared).await?;
        Ok(prepared)
    }

    pub async fn prepare_batch(
        &self,
        items: &[(String, String, Document)],
    ) -> Result<PreparedOperations, RecoveryError> {
        if items.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut rows = Vec::with_capacity(items.len());
        for (episode_id, name, record) in items {
            rows.push(self.prepared_row(episode_id, name, record)?);
        }

        self.operations.insert_many(&rows).await?;
        Ok(items
            .iter()
            .zip(rows)
            .map(|((episode, name, _), row)| ((episode.clone(), name.clone()), row))
            .collect())
    }

    pub async fn complete_wave(
        &self,
        outcomes: &[(String, String, String, Document)],
    ) -> Result<(), RecoveryError> {
        if outcomes.is_empty() {
            return Ok(());
        }
        let mut operations = Vec::with_capacity(outcomes.len());
        for (episode, name, terminal, result) in outcomes {
            if !TERMINAL.contains(&terminal.as_str()) {
                return Err(RecoveryError::conflict("invalid stage 6 state transition"));
            }
            check_safe(result)?;
            let mut key = self.operation_key(episode, name);
            key.extend(doc! { "owner": &self.owner, "state": "prepared" });
            operations.push(doc! {
                "q": key, "u": { "$set": { "owner": &self.owner, "state": terminal, "result": result } },
            });
        }
        self.update_wave(operations).await
    }

    async fn update_wave(&self, updates: Vec<Document>) -> Result<(), RecoveryError> {
        let expected = updates.len();
        let reply = self
            .database
            .run_command(doc! {
                "update": self.operations.name(), "updates": updates, "ordered": false,
                "writeConcern": { "w": 1, "j": true },
            })
            .await?;
        if reply.contains_key("writeConcernError") || reply.contains_key("writeErrors") {
            return Err(RecoveryError::conflict(
                "stage 6 wave writes were not acknowledged",
            ));
        }
        let count = reports::count(&reply, "n")?;
        matched(count as u64, expected, ROW_CHANGED)
    }

    pub async fn unresolved(&self) -> Result<bool, RecoveryError> {
        Ok(self
            .operations
            .find_one(doc! {
                "run_id": &self.run_id, "state": { "$nin": ["succeeded", "declined"] },
            })
            .projection(doc! { "_id": 1 })
            .await?
            .is_some())
    }

    pub async fn require_success(
        &self,
        episode_id: &str,
        names: &[String],
        expected_declined: &[String],
    ) -> Result<(), RecoveryError> {
        let declined_expected: BTreeSet<_> = expected_declined.iter().cloned().collect();
        let succeeded_expected: BTreeSet<_> = names
            .iter()
            .filter(|name| !declined_expected.contains(*name))
            .cloned()
            .collect();
        let mut rows = self
            .operations
            .find(doc! {
                "run_id": &self.run_id, "episode_id": episode_id,
                "state": { "$in": TERMINAL.as_slice() }, "name": { "$in": names },
            })
            .projection(doc! { "name": 1, "state": 1 })
            .await?;
        let mut declined = BTreeSet::new();
        let mut succeeded = BTreeSet::new();
        while let Some(row) = rows.try_next().await? {
            let names = if row.get_str("state")? == "declined" {
                &mut declined
            } else {
                &mut succeeded
            };
            names.insert(row.get_str("name")?.to_owned());
        }
        if succeeded != succeeded_expected || declined != declined_expected {
            return Err(RecoveryError::conflict(
                "scenario credit requires every scheduled operation to succeed",
            ));
        }
        Ok(())
    }

    pub async fn credit(
        &self,
        window: &str,
        kind: &str,
        identity: &str,
        episode_id: &str,
    ) -> Result<(), RecoveryError> {
        let terminal = self
            .operations
            .find_one(doc! {
                "run_id": &self.run_id, "state": "succeeded", "episode_id": episode_id,
            })
            .projection(doc! { "_id": 1 })
            .await?;
        if terminal.is_none() {
            return Err(RecoveryError::conflict(
                "stage 6 quota credit requires a terminal operation",
            ));
        }
        let mut key =
            doc! { "run_id": &self.run_id, "window": window, "kind": kind, "identity": identity };
        let filter = doc! { "_id": &key, "run_id": &self.run_id };
        key.insert("episode_id", episode_id);
        if let Err(error) = self
            .credit
            .update_one(filter, doc! { "$setOnInsert": key })
            .upsert(true)
            .await
            && !is_duplicate(&error)
        {
            return Err(error.into());
        }
        Ok(())
    }

    pub async fn finish(&self, summary: Document) -> Result<(), RecoveryError> {
        check_safe(&summary)?;
        if self.unresolved().await? {
            return Err(RecoveryError::conflict(
                "stage 6 run has unresolved operations",
            ));
        }
        self.update_run(
            doc! { "$set": { "completed": true, "progress.status": "completed", "summary": summary } },
        )
        .await
    }
}

fn truthy(value: Option<&Bson>) -> bool {
    match value {
        None | Some(Bson::Null) => false,
        Some(Bson::Boolean(value)) => *value,
        Some(Bson::String(value)) => !value.is_empty(),
        Some(Bson::Document(value)) => !value.is_empty(),
        Some(Bson::Array(value)) => !value.is_empty(),
        Some(Bson::Int32(value)) => *value != 0,
        Some(Bson::Int64(value)) => *value != 0,
        Some(Bson::Double(value)) => *value != 0.0,
        _ => true,
    }
}
