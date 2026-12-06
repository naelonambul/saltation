use chrono::{SecondsFormat, Timelike, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::{Bson, Document, doc};
use mongodb::options::{Acknowledgment, CollectionOptions, IndexOptions, WriteConcern};
use mongodb::{Client, Collection, Database, IndexModel};
use serde::{Deserialize, Serialize};

use super::recovery::RecoveryError;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Label {
    pub request_id: String,
    pub subject_type: String,
    pub subject_id: String,
    pub label: String,
    pub run_id: String,
    pub scenario: Option<String>,
    pub scenario_instance_id: Option<String>,
}

impl Label {
    pub fn new(
        request_id: &str,
        subject_type: &str,
        subject_id: &str,
        label: &str,
        run_id: &str,
        scenario: Option<&str>,
        scenario_instance_id: Option<&str>,
    ) -> Result<Self, RecoveryError> {
        let value = Self {
            request_id: request_id.into(),
            subject_type: subject_type.into(),
            subject_id: subject_id.into(),
            label: label.into(),
            run_id: run_id.into(),
            scenario: scenario.map(str::to_owned),
            scenario_instance_id: scenario_instance_id.map(str::to_owned),
        };
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> Result<(), RecoveryError> {
        if !matches!(self.subject_type.as_str(), "account" | "customer") {
            return Err(RecoveryError::conflict(format!(
                "subject_type must be account or customer, not {}",
                self.subject_type
            )));
        }
        if !matches!(
            self.label.as_str(),
            "normal"
                | "lookalike"
                | "A"
                | "B"
                | "C"
                | "D"
                | "E"
                | "F"
                | "G"
                | "M1"
                | "M2"
                | "M3"
                | "M4"
        ) {
            return Err(RecoveryError::conflict(format!(
                "unknown label {}",
                self.label
            )));
        }
        Ok(())
    }
    pub fn to_document(&self) -> Result<Document, RecoveryError> {
        self.validate()?;
        Ok(doc! {
            "request_id": &self.request_id,
            "subject_type": &self.subject_type,
            "subject_id": &self.subject_id,
            "label": &self.label,
            "run_id": &self.run_id,
            "scenario": self.scenario.as_deref().map_or(Bson::Null, Bson::from),
            "scenario_instance_id": self.scenario_instance_id.as_deref().map_or(Bson::Null, Bson::from),
        })
    }
}

#[derive(Clone)]
pub struct TruthStore {
    pub labels: Collection<Document>,
    pub runs: Collection<Document>,
    pub roster: Collection<Document>,
    pub card_networks: Collection<Document>,
    pub(super) database: Database,
}

impl TruthStore {
    pub async fn new(uri: &str) -> Result<Self, RecoveryError> {
        let client = Client::with_uri_str(uri).await?;
        let database = client
            .default_database()
            .unwrap_or_else(|| client.database("truth"));
        Ok(Self::from_database(database))
    }

    pub fn from_database(database: Database) -> Self {
        Self {
            labels: durable_collection(&database, "labels"),
            runs: durable_collection(&database, "runs"),
            roster: database.collection("roster"),
            card_networks: database.collection("card_networks"),
            database,
        }
    }

    pub async fn setup(&self) -> Result<(), RecoveryError> {
        create_index(
            &self.labels,
            doc! { "request_id": 1, "subject_type": 1, "subject_id": 1 },
            Some("label_key"),
            true,
        )
        .await?;
        create_index(&self.roster, doc! { "customer_no": 1 }, None, true).await
    }

    pub async fn close(self) {
        let client = self.database.client().clone();
        drop(self);
        client.shutdown().immediate(true).await;
    }

    pub async fn label(&self, labels: &[Label]) -> Result<(), RecoveryError> {
        if !labels.is_empty() {
            let documents = labels
                .iter()
                .map(Label::to_document)
                .collect::<Result<Vec<_>, _>>()?;
            self.labels.insert_many(documents).ordered(false).await?;
        }
        Ok(())
    }

    pub async fn start_run(&self, run_id: &str, manifest: Document) -> Result<(), RecoveryError> {
        let mut run = doc! { "_id": run_id, "started_at": timestamp(), "completed": false };
        run.extend(manifest);
        self.runs.insert_one(run).await?;
        Ok(())
    }

    pub async fn finish_run(&self, run_id: &str, summary: Document) -> Result<(), RecoveryError> {
        let mut fields = doc! { "finished_at": timestamp(), "completed": true };
        fields.extend(summary);
        let result = self
            .runs
            .update_one(
                doc! { "_id": run_id, "completed": false },
                doc! { "$set": fields },
            )
            .await?;
        super::recovery::matched(result.matched_count, 1, "missing incomplete run")
    }

    pub async fn add_roster(&self, entries: &[Document]) -> Result<(), RecoveryError> {
        if !entries.is_empty() {
            self.roster.insert_many(entries).ordered(false).await?;
        }
        Ok(())
    }

    pub async fn load_roster(&self) -> Result<Vec<Document>, RecoveryError> {
        Ok(self
            .roster
            .find(doc! {})
            .projection(doc! { "_id": 0 })
            .await?
            .try_collect()
            .await?)
    }
}

fn timestamp() -> String {
    let now = Utc::now();
    let precision = if now.nanosecond() / 1000 == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    now.to_rfc3339_opts(precision, false)
}

pub(super) fn durable_collection(database: &Database, name: &str) -> Collection<Document> {
    let write_concern = WriteConcern::builder()
        .w(Acknowledgment::Nodes(1))
        .journal(true)
        .build();
    database.collection_with_options(
        name,
        CollectionOptions::builder()
            .write_concern(write_concern)
            .build(),
    )
}

pub(super) async fn create_index(
    collection: &Collection<Document>,
    keys: Document,
    name: Option<&str>,
    unique: bool,
) -> Result<(), RecoveryError> {
    let mut options = IndexOptions::default();
    options.name = name.map(str::to_owned);
    options.unique = unique.then_some(true);
    collection
        .create_index(IndexModel::builder().keys(keys).options(options).build())
        .await?;
    Ok(())
}
