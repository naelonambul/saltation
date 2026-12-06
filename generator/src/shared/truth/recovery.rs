use std::collections::BTreeMap;

use futures_util::TryStreamExt;
use mongodb::Collection;
use mongodb::bson::{Document, doc};
use mongodb::error::{Error as MongoError, ErrorKind, WriteFailure};

use super::format::{rust_inputs, rust_provenance};
use super::store::{TruthStore, durable_collection};

#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Mongo(#[from] MongoError),
    #[error(transparent)]
    Bson(#[from] mongodb::bson::document::ValueAccessError),
}

impl RecoveryError {
    pub(super) fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }
}

#[derive(Clone)]
pub struct RecoveryJournal {
    runs: Collection<Document>,
    labels: Collection<Document>,
    pub run_id: String,
    pub kind: String,
}

impl RecoveryJournal {
    pub fn new(truth: &TruthStore, run_id: impl Into<String>) -> Self {
        Self::with_kind(truth, run_id, "generator-bc")
    }

    pub fn with_kind(
        truth: &TruthStore,
        run_id: impl Into<String>,
        kind: impl Into<String>,
    ) -> Self {
        Self {
            runs: durable_collection(&truth.database, "runs"),
            labels: truth.labels.clone(),
            run_id: run_id.into(),
            kind: kind.into(),
        }
    }

    pub async fn start(&self, inputs: Document) -> Result<(), RecoveryError> {
        self.runs
            .insert_one(doc! {
                "_id": &self.run_id, "kind": &self.kind, "inputs": rust_inputs(inputs),
                "operations": {}, "completed": false, "provenance": rust_provenance(doc! {}),
            })
            .await?;
        Ok(())
    }

    pub async fn prepare(&self, name: &str, operation: Document) -> Result<(), RecoveryError> {
        let path = format!("operations.{name}");
        self.update(
            doc! { "$set": { &path: operation } },
            doc! { &path: { "$exists": false } },
        )
        .await
    }

    pub async fn transition(&self, name: &str, old: &str, new: &str) -> Result<(), RecoveryError> {
        let path = format!("operations.{name}.state");
        self.update(doc! { "$set": { &path: new } }, doc! { &path: old })
            .await
    }

    pub async fn save_progress(&self, progress: Document) -> Result<(), RecoveryError> {
        self.update(doc! { "$set": { "progress": progress } }, doc! {})
            .await
    }

    pub async fn finish(&self, summary: Option<Document>) -> Result<(), RecoveryError> {
        let mut fields = doc! { "completed": true };
        if let Some(summary) = summary {
            fields.insert("summary", summary);
        }
        self.update(doc! { "$set": fields }, doc! {}).await
    }

    async fn update(&self, update: Document, conditions: Document) -> Result<(), RecoveryError> {
        let mut filter = doc! { "_id": &self.run_id, "completed": false, "kind": &self.kind };
        filter.extend(conditions);
        matched(
            self.runs.update_one(filter, update).await?.matched_count,
            1,
            "the run or operation state changed",
        )
    }

    pub async fn ensure_labels(
        &self,
        request_id: &str,
        expected: &[Document],
    ) -> Result<(), RecoveryError> {
        let keys = expected
            .iter()
            .map(|label| label_key(request_id, label))
            .collect::<Result<Vec<_>, _>>()?;
        for (label, key) in expected.iter().zip(keys) {
            if let Err(error) = self
                .labels
                .update_one(key, doc! { "$setOnInsert": label })
                .upsert(true)
                .await
                && !is_duplicate(&error)
            {
                return Err(error.into());
            }
        }
        let actual: Vec<Document> = self
            .labels
            .find(doc! { "request_id": request_id })
            .projection(doc! { "_id": 0 })
            .await?
            .try_collect()
            .await?;
        compare_labels(request_id, &actual, expected)
    }

    pub async fn ensure_labels_batch(
        &self,
        expected: &BTreeMap<String, Vec<Document>>,
    ) -> Result<(), RecoveryError> {
        let mut documents = Vec::new();
        for (request_id, labels) in expected {
            for label in labels {
                label_key(request_id, label)?;
                documents.push(label);
            }
        }
        if documents.is_empty() {
            return Ok(());
        }
        match self.labels.insert_many(documents).ordered(false).await {
            Ok(_) => return Ok(()),
            Err(error) if only_duplicate_inserts(&error) => {}
            Err(error) => return Err(error.into()),
        }
        let mut actual = BTreeMap::<String, Vec<Document>>::new();
        let ids: Vec<_> = expected.keys().collect();
        let mut rows = self
            .labels
            .find(doc! { "request_id": { "$in": ids } })
            .projection(doc! { "_id": 0 })
            .await?;
        while let Some(label) = rows.try_next().await? {
            actual
                .entry(label.get_str("request_id")?.to_owned())
                .or_default()
                .push(label);
        }
        for (request_id, expected) in expected {
            let found = actual.get(request_id).map_or(&[][..], Vec::as_slice);
            compare_labels(request_id, found, expected)?;
        }
        Ok(())
    }
}

fn label_key(request_id: &str, label: &Document) -> Result<Document, RecoveryError> {
    if label.get_str("request_id")? != request_id {
        return Err(RecoveryError::conflict(
            "label request ID differs from the journal request ID",
        ));
    }
    Ok(doc! {
        "request_id": request_id,
        "subject_type": label.get_str("subject_type")?,
        "subject_id": label.get_str("subject_id")?,
    })
}

fn compare_labels(
    request_id: &str,
    actual: &[Document],
    expected: &[Document],
) -> Result<(), RecoveryError> {
    fn subject(label: &Document) -> (&str, &str) {
        (
            label.get_str("subject_type").unwrap_or_default(),
            label.get_str("subject_id").unwrap_or_default(),
        )
    }
    let mut actual: Vec<_> = actual.iter().collect();
    let mut expected: Vec<_> = expected.iter().collect();
    actual.sort_by(|a, b| subject(a).cmp(&subject(b)));
    expected.sort_by(|a, b| subject(a).cmp(&subject(b)));
    if actual != expected {
        return Err(RecoveryError::conflict(format!(
            "conflicting or incomplete labels for {request_id}"
        )));
    }
    Ok(())
}

pub(super) fn is_duplicate(error: &MongoError) -> bool {
    matches!(error.kind.as_ref(), ErrorKind::Write(WriteFailure::WriteError(error)) if error.code == 11000)
}

pub(super) fn only_duplicate_inserts(error: &MongoError) -> bool {
    matches!(error.kind.as_ref(), ErrorKind::InsertMany(error)
    if error.write_concern_error.is_none()
        && error.write_errors.as_ref().is_some_and(|errors| {
            !errors.is_empty() && errors.iter().all(|error| error.code == 11000)
        }))
}

pub(super) fn matched(actual: u64, expected: usize, message: &str) -> Result<(), RecoveryError> {
    if actual != expected as u64 {
        return Err(RecoveryError::conflict(message));
    }
    Ok(())
}
