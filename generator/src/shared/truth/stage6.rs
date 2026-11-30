use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, NaiveDate, NaiveDateTime};
use futures_util::TryStreamExt;
use mongodb::bson::{Bson, Document, Uuid, doc};
use mongodb::options::ReturnDocument;
use mongodb::{Collection, Database};
use tokio::sync::Mutex;

use super::format::{provenance_filter, require_rust_format, rust_inputs, rust_provenance};
use super::recovery::{
    RecoveryError, insert_if_absent, is_duplicate, matched, only_duplicate_inserts,
};
use super::store::{TruthStore, create_index, durable_collection};

#[path = "stage6_reports.rs"]
mod reports;

pub type OperationKey = (String, String);
pub type PreparedOperations = BTreeMap<OperationKey, Document>;
pub type ScenarioStates = BTreeMap<(String, Option<String>), BTreeSet<String>>;
pub type ScenarioCredits = BTreeSet<(String, String, String)>;

const TERMINAL: [&str; 2] = ["succeeded", "declined"];
const RUN_KIND: &str = "generator-stage6";
const BANK_LEASE: &str = "bank";
const ROW_FIELDS: [&str; 7] = [
    "_id",
    "run_id",
    "episode_id",
    "name",
    "owner",
    "state",
    "result",
];
const GENERATED_FIELDS: [&str; 4] = [
    "request_id",
    "request_ids",
    "request_key",
    "idempotency_key",
];
const SECRET_FIELDS: [&str; 15] = [
    "access_token",
    "atm_pin",
    "atm_session_token",
    "auth",
    "authorization",
    "card_token",
    "code",
    "password",
    "pin",
    "refresh_token",
    "reset_code",
    "secret",
    "session_token",
    "sms_code",
    "token",
];

const ROW_CHANGED: &str = "stage 6 operation owner or state changed";
const SHAPE_CHANGED: &str = "stage 6 prepared operation differs from the journal";
const LEASE_LOST: &str = "stage 6 bank lease is no longer held";

pub struct Stage6Journal {
    database: Database,
    runs: Collection<Document>,
    operations: Collection<Document>,
    leases: Collection<Document>,
    credit: Collection<Document>,
    pub run_id: String,
    pub owner: String,
    claim_id: Mutex<Option<String>>,
}

impl Stage6Journal {
    pub fn new(
        truth: &TruthStore,
        run_id: impl Into<String>,
        owner: impl Into<String>,
    ) -> Result<Self, RecoveryError> {
        let owner = owner.into();
        if owner.is_empty() {
            return Err(RecoveryError::conflict(
                "stage 6 requires a nonempty owner token",
            ));
        }
        let database = truth.database.clone();
        Ok(Self {
            runs: durable_collection(&database, "runs"),
            operations: durable_collection(&database, "stage6_operations"),
            leases: durable_collection(&database, "stage6_leases"),
            credit: durable_collection(&database, "stage6_credit"),
            database,
            run_id: run_id.into(),
            owner,
            claim_id: Mutex::new(None),
        })
    }

    fn run_key(&self) -> Document {
        doc! { "_id": &self.run_id, "kind": RUN_KIND }
    }

    fn lease_key(&self, claim_id: &str) -> Document {
        doc! { "_id": BANK_LEASE, "run_id": &self.run_id, "owner": &self.owner, "claim_id": claim_id }
    }

    fn owned_run_key(&self, claim_id: &str) -> Document {
        let mut key = self.run_key();
        key.insert("owner", &self.owner);
        key.insert("stage6_claim_id", claim_id);
        key.extend(provenance_filter());
        key
    }

    fn operation_key(&self, episode_id: &str, name: &str) -> Document {
        doc! {
            "_id": { "run_id": &self.run_id, "episode_id": episode_id, "name": name },
            "run_id": &self.run_id,
        }
    }

    pub async fn claim(
        &self,
        inputs: Document,
        exited_owner: Option<&str>,
        provenance: Option<Document>,
    ) -> Result<Document, RecoveryError> {
        check_safe(&inputs)?;
        if let Some(provenance) = &provenance {
            check_safe(provenance)?;
        }
        let inputs = rust_inputs(inputs);
        let provenance = provenance.map(rust_provenance);
        let mut claim = self.claim_id.lock().await;
        if claim.is_some() || exited_owner == Some(self.owner.as_str()) {
            return Err(RecoveryError::conflict(
                "claim requires a fresh stage 6 owner token",
            ));
        }

        let lease = self.leases.find_one(doc! { "_id": BANK_LEASE }).await?;
        match (&lease, exited_owner) {
            (None, None) => {}
            (None, Some(_)) => {
                return Err(RecoveryError::conflict(
                    "stage 6 bank lease no longer matches the exited owner",
                ));
            }
            (Some(lease), Some(owner))
                if lease.get_str("owner")? == owner && lease.get_str("run_id")? == self.run_id => {}
            _ => {
                return Err(RecoveryError::conflict(
                    "stage 6 bank lease belongs to another owner or run",
                ));
            }
        }

        let id = doc! { "_id": &self.run_id };
        let mut run = self.runs.find_one(id.clone()).await?;
        if run.is_none() {
            let mut new = self.run_key();
            new.insert("inputs", &inputs);
            new.insert(
                "provenance",
                provenance
                    .clone()
                    .unwrap_or_else(|| rust_provenance(doc! {})),
            );
            insert_if_absent(&self.runs, new).await?;
            run = self.runs.find_one(id).await?;
        }
        let mismatch = || RecoveryError::conflict("stage 6 run kind or inputs differ");
        let run = run.ok_or_else(mismatch)?;
        if run.get_str("kind").ok() != Some(RUN_KIND) {
            return Err(mismatch());
        }
        require_rust_format(&run)?;
        let stored_inputs = run.get_document("inputs").map_err(|_| mismatch())?;
        let progress = run.get_document("progress").cloned().unwrap_or_default();
        let live_attached = stored_inputs != &inputs;
        if live_attached && !compatible_live_attach(stored_inputs, &inputs, &progress) {
            let details = [
                "version",
                "workload_version",
                "schedule_digest",
                "backfill_schedule_digest",
            ]
            .into_iter()
            .filter(|key| stored_inputs.get(key) != inputs.get(key))
            .map(|key| {
                format!(
                    "{key} (stored={:?}, computed={:?})",
                    stored_inputs.get(key),
                    inputs.get(key)
                )
            })
            .collect::<Vec<_>>();
            return Err(if details.is_empty() {
                mismatch()
            } else {
                RecoveryError::conflict(format!(
                    "stage 6 run kind or inputs differ: {}",
                    details.join(", ")
                ))
            });
        }

        let prior_owner = run.get("owner").unwrap_or(&Bson::Null);
        if !owns_predecessor(lease.as_ref(), prior_owner) {
            return Err(RecoveryError::conflict(
                "stage 6 run has an owner outside the bank lease",
            ));
        }

        let claim_id = Uuid::new().to_string().replace('-', "");
        if let Some(lease) = lease {
            let owner = lease.get_str("owner")?;
            let result = self.leases.update_one(
                doc! {
                    "_id": BANK_LEASE, "run_id": &self.run_id, "owner": owner,
                    "claim_id": lease.get_str("claim_id")?,
                },
                doc! {
                    "$set": { "owner": &self.owner, "claim_id": &claim_id, "prior_owner": prior_owner },
                    "$addToSet": { "predecessor_owners": { "$each": [Bson::from(owner), prior_owner.clone()] } },
                },
            ).await?;
            matched(
                result.matched_count,
                1,
                "stage 6 bank lease changed during takeover",
            )?;
        } else {
            let mut key = self.lease_key(&claim_id);
            key.insert("prior_owner", prior_owner);
            if !insert_if_absent(&self.leases, key).await? {
                return Err(RecoveryError::conflict(
                    "stage 6 bank lease was acquired by another owner",
                ));
            }
        }

        let claimed = self
            .complete_claim(run, &inputs, provenance.as_ref(), &claim_id)
            .await?;
        create_index(
            &self.operations,
            doc! { "run_id": 1, "state": 1, "episode_id": 1, "name": 1 },
            Some("stage6_run_state_episode"),
            false,
        )
        .await?;
        create_index(
            &self.credit,
            doc! { "run_id": 1, "window": 1, "kind": 1 },
            None,
            false,
        )
        .await?;
        *claim = Some(claim_id);
        Ok(claimed)
    }

    async fn complete_claim(
        &self,
        mut run: Document,
        inputs: &Document,
        provenance: Option<&Document>,
        claim_id: &str,
    ) -> Result<Document, RecoveryError> {
        let mismatch =
            || RecoveryError::conflict("stage 6 run kind or inputs changed during claim");
        loop {
            let lease = self
                .leases
                .find_one(self.lease_key(claim_id))
                .await?
                .ok_or_else(|| RecoveryError::conflict(LEASE_LOST))?;
            require_rust_format(&run)?;
            let prior_owner = run.get("owner").unwrap_or(&Bson::Null);
            if !owns_predecessor(Some(&lease), prior_owner) {
                return Err(RecoveryError::conflict(
                    "stage 6 run has an owner outside the bank lease",
                ));
            }
            let stored = run.get_document("inputs").map_err(|_| mismatch())?;
            let progress = run.get_document("progress").cloned().unwrap_or_default();
            let attach_live = stored != inputs;
            if attach_live && !compatible_live_attach(stored, inputs, &progress) {
                return Err(mismatch());
            }
            let mut fields = doc! { "owner": &self.owner, "stage6_claim_id": claim_id };
            if let Some(provenance) = provenance {
                fields.insert("provenance", provenance);
            }
            if attach_live {
                fields.insert("inputs", inputs);
            }
            let mut update = doc! { "$set": fields };
            if attach_live && truthy(run.get("completed")) && nullish(progress.get("live_started"))
            {
                update.insert("$unset", doc! { "completed": "", "summary": "" });
            }
            let mut filter = self.run_key();
            filter.extend(doc! {
                "inputs": { "$eq": stored }, "owner": prior_owner,
                "stage6_claim_id": run.get("stage6_claim_id").unwrap_or(&Bson::Null),
            });
            filter.extend(provenance_filter());
            if let Some(claimed) = self
                .runs
                .find_one_and_update(filter, update)
                .return_document(ReturnDocument::After)
                .await?
            {
                return Ok(claimed);
            }
            run = self
                .runs
                .find_one(self.run_key())
                .await?
                .ok_or_else(mismatch)?;
        }
    }

    async fn require_lease<'a>(
        &self,
        claim_id: &'a Option<String>,
    ) -> Result<&'a str, RecoveryError> {
        let claim_id = claim_id
            .as_deref()
            .ok_or_else(|| RecoveryError::conflict(LEASE_LOST))?;
        if self
            .leases
            .find_one(self.lease_key(claim_id))
            .projection(doc! { "_id": 1 })
            .await?
            .is_none()
        {
            return Err(RecoveryError::conflict(LEASE_LOST));
        }
        Ok(claim_id)
    }

    async fn require_owner<'a>(
        &self,
        claim_id: &'a Option<String>,
    ) -> Result<&'a str, RecoveryError> {
        let claim_id = self.require_lease(claim_id).await?;
        let run = self
            .runs
            .find_one(self.owned_run_key(claim_id))
            .projection(doc! { "completed": 1 })
            .await?;
        if run.is_none_or(|run| truthy(run.get("completed"))) {
            return Err(RecoveryError::conflict(
                "stage 6 run is complete or its owner changed",
            ));
        }
        Ok(claim_id)
    }

    async fn update_run(&self, claim_id: &str, update: Document) -> Result<(), RecoveryError> {
        matched(
            self.runs
                .update_one(self.owned_run_key(claim_id), update)
                .await?
                .matched_count,
            1,
            "stage 6 run owner changed",
        )
    }

    pub async fn release(&self) -> Result<(), RecoveryError> {
        let mut claim = self.claim_id.lock().await;
        let claim_id = self.require_lease(&claim).await?;
        let mut filter = self.owned_run_key(claim_id);
        filter.insert("owner", doc! { "$in": [&self.owner, Bson::Null] });
        let changed = self
            .runs
            .update_one(filter, doc! { "$unset": { "owner": "" } })
            .await?;
        matched(changed.matched_count, 1, "stage 6 run owner changed")?;
        let released = self.leases.delete_one(self.lease_key(claim_id)).await?;
        matched(
            released.deleted_count,
            1,
            "stage 6 bank lease changed during release",
        )?;
        *claim = None;
        Ok(())
    }

    pub async fn save_progress(&self, progress: Document) -> Result<(), RecoveryError> {
        check_safe(&progress)?;
        let claim = self.claim_id.lock().await;
        let claim_id = self.require_owner(&claim).await?;
        self.update_run(claim_id, doc! { "$set": { "progress": progress } })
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
        let claim = self.claim_id.lock().await;
        self.require_owner(&claim).await?;
        let mut existing = self.get_operation(episode_id, name).await?;
        if existing.is_none() {
            if insert_if_absent(&self.operations, prepared.clone()).await? {
                return Ok(prepared);
            }
            existing = self.get_operation(episode_id, name).await?;
        }
        existing
            .filter(|row| same_shape(row, &record))
            .ok_or_else(|| RecoveryError::conflict(SHAPE_CHANGED))
    }

    pub async fn retime(
        &self,
        episode_id: &str,
        name: &str,
        request_id: &str,
        business_time: &str,
    ) -> Result<(), RecoveryError> {
        let claim = self.claim_id.lock().await;
        self.require_owner(&claim).await?;
        let mut key = self.operation_key(episode_id, name);
        key.extend(doc! { "state": "prepared", "request_id": request_id });
        let changed = self
            .operations
            .update_one(key, doc! { "$set": { "business_time": business_time } })
            .await?;
        matched(
            changed.matched_count,
            1,
            "only previously unsent operations can be retimed",
        )
    }

    pub async fn transition(
        &self,
        episode_id: &str,
        name: &str,
        old: &str,
        new: &str,
        result: Option<Document>,
    ) -> Result<(), RecoveryError> {
        if old == new || TERMINAL.contains(&old) || new == "prepared" {
            return Err(RecoveryError::conflict("invalid stage 6 state transition"));
        }
        self.change_state(episode_id, name, old, new, result).await
    }

    pub async fn retry_after_maintenance(
        &self,
        episode_id: &str,
        name: &str,
    ) -> Result<(), RecoveryError> {
        self.change_state(episode_id, name, "unconfirmed", "prepared", None)
            .await
    }

    async fn change_state(
        &self,
        episode_id: &str,
        name: &str,
        old: &str,
        new: &str,
        result: Option<Document>,
    ) -> Result<(), RecoveryError> {
        let mut fields = doc! { "owner": &self.owner, "state": new };
        if let Some(result) = result {
            check_safe(&result)?;
            fields.insert("result", result);
        }
        let claim = self.claim_id.lock().await;
        self.require_owner(&claim).await?;
        let row = self
            .get_operation(episode_id, name)
            .await?
            .ok_or_else(|| RecoveryError::conflict("stage 6 operation is missing"))?;
        let mut key = self.operation_key(episode_id, name);
        key.extend(doc! { "owner": row.get_str("owner")?, "state": old });
        let changed = self
            .operations
            .update_one(key, doc! { "$set": fields })
            .await?;
        matched(changed.matched_count, 1, ROW_CHANGED)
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

        let claim = self.claim_id.lock().await;
        self.require_lease(&claim).await?;
        match self.operations.insert_many(&rows).ordered(false).await {
            Ok(_) => {
                return Ok(items
                    .iter()
                    .zip(rows)
                    .map(|((episode, name, _), row)| ((episode.clone(), name.clone()), row))
                    .collect());
            }
            Err(error) if only_duplicate_inserts(&error) => {}
            Err(error) => return Err(error.into()),
        }

        let ids = rows
            .iter()
            .map(|row| row.get_document("_id"))
            .collect::<Result<Vec<_>, _>>()?;
        let mut existing = self
            .operations
            .find(doc! { "_id": { "$in": ids }, "run_id": &self.run_id })
            .await?;
        let mut by_key = BTreeMap::new();
        while let Some(row) = existing.try_next().await? {
            by_key.insert(
                (
                    row.get_str("episode_id")?.to_owned(),
                    row.get_str("name")?.to_owned(),
                ),
                row,
            );
        }
        for (episode, name, record) in items {
            let row = by_key
                .get(&(episode.clone(), name.clone()))
                .ok_or_else(|| {
                    RecoveryError::conflict(format!(
                        "stage 6 prepared operation missing for {episode}/{name}"
                    ))
                })?;
            let state = row.get_str("state")?;
            if TERMINAL.contains(&state) {
                continue;
            }
            if state != "prepared" {
                return Err(RecoveryError::conflict(format!(
                    "unresolved stage 6 operation {episode}/{name}"
                )));
            }
            if !same_shape(row, record) {
                return Err(RecoveryError::conflict(SHAPE_CHANGED));
            }
        }
        Ok(by_key)
    }

    pub async fn mark_unconfirmed_wave(&self, rows: &[Document]) -> Result<(), RecoveryError> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut operations = Vec::with_capacity(rows.len());
        let fields = doc! { "$set": { "owner": &self.owner, "state": "unconfirmed" } };
        for row in rows {
            let mut key = self.operation_key(row.get_str("episode_id")?, row.get_str("name")?);
            key.extend(doc! { "owner": row.get_str("owner")?, "state": "prepared" });
            operations.push(doc! { "q": key, "u": &fields });
        }
        let claim = self.claim_id.lock().await;
        self.require_lease(&claim).await?;
        self.update_wave(operations).await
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
            key.extend(doc! { "owner": &self.owner, "state": "unconfirmed" });
            operations.push(doc! {
                "q": key, "u": { "$set": { "owner": &self.owner, "state": terminal, "result": result } },
            });
        }
        let claim = self.claim_id.lock().await;
        self.require_lease(&claim).await?;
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
                "run_id": &self.run_id, "state": { "$nin": ["prepared", "succeeded", "declined"] },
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
        let claim = self.claim_id.lock().await;
        self.require_owner(&claim).await?;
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
        let claim = self.claim_id.lock().await;
        let claim_id = self.require_owner(&claim).await?;
        if self.unresolved().await? {
            return Err(RecoveryError::conflict(
                "stage 6 run has unresolved operations",
            ));
        }
        self.update_run(
            claim_id,
            doc! { "$set": { "completed": true, "summary": summary } },
        )
        .await
    }
}

fn owns_predecessor(lease: Option<&Document>, owner: &Bson) -> bool {
    owner == &Bson::Null
        || lease.is_some_and(|lease| {
            [lease.get("owner"), lease.get("prior_owner")].contains(&Some(owner))
                || lease
                    .get_array("predecessor_owners")
                    .is_ok_and(|owners| owners.contains(owner))
        })
}

fn check_safe(document: &Document) -> Result<(), RecoveryError> {
    fn check_value(value: &Bson) -> Result<(), RecoveryError> {
        match value {
            Bson::Document(document) => check_safe(document),
            Bson::Array(items) => items.iter().try_for_each(check_value),
            _ => Ok(()),
        }
    }
    for (key, value) in document {
        if SECRET_FIELDS.contains(&key.to_lowercase().replace('-', "_").as_str()) {
            return Err(RecoveryError::conflict(
                "credential fields cannot be stored in the stage 6 journal",
            ));
        }
        check_value(value)?;
    }
    Ok(())
}

fn same_shape(row: &Document, record: &Document) -> bool {
    fn stable_value(value: &Bson) -> Bson {
        match value {
            Bson::Document(document) => Bson::Document(stable_document(document, &[])),
            Bson::Array(values) => Bson::Array(values.iter().map(stable_value).collect()),
            value => value.clone(),
        }
    }
    fn stable_document(document: &Document, excluded: &[&str]) -> Document {
        document
            .iter()
            .filter(|(key, _)| {
                !excluded.contains(&key.as_str()) && !GENERATED_FIELDS.contains(&key.as_str())
            })
            .map(|(key, value)| (key.clone(), stable_value(value)))
            .collect()
    }
    stable_document(row, &ROW_FIELDS) == stable_document(record, &["state"])
}

fn compatible_live_attach(existing: &Document, new: &Document, progress: &Document) -> bool {
    if !matches!(
        existing.get("version"),
        Some(Bson::Int32(2) | Bson::Int64(2))
    ) || !matches!(
        existing.get("workload_version"),
        Some(Bson::Int32(_) | Bson::Int64(_))
    ) || existing.get_str("backfill_schedule_digest").is_err()
        || !truthy(progress.get("backfill_finished"))
        || !nullish(progress.get("live_started"))
        || truthy(progress.get("live_intended"))
    {
        return false;
    }
    let (Ok(existing_run), Ok(new_run), Ok(existing_counts), Ok(new_counts)) = (
        existing.get_document("run"),
        new.get_document("run"),
        existing.get_document("planned_counts"),
        new.get_document("planned_counts"),
    ) else {
        return false;
    };
    let (Ok(new_live), Ok(end)) = (new_run.get_str("live_at"), existing.get_str("backfill_end"))
    else {
        return false;
    };
    if new_live.is_empty()
        || existing_run.get_str("live_at").ok() == Some(new_live)
        || new.get_str("backfill_end").ok() != Some(end)
        || !at_or_after(new_live, end)
        || existing_counts.get_document("backfill").is_err()
    {
        return false;
    }
    fn except(document: &Document, keys: &[&str]) -> Document {
        document
            .iter()
            .filter(|(key, _)| !keys.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }
    except(existing_counts, &["live"]) == except(new_counts, &["live"])
        && except(existing, &["run", "schedule_digest", "planned_counts"])
            == except(new, &["run", "schedule_digest", "planned_counts"])
        && except(existing_run, &["live_at"]) == except(new_run, &["live_at"])
}

fn at_or_after(live: &str, end: &str) -> bool {
    if let (Ok(live), Ok(end)) = (
        DateTime::parse_from_rfc3339(live),
        DateTime::parse_from_rfc3339(end),
    ) {
        return live >= end;
    }
    fn naive(value: &str) -> Option<NaiveDateTime> {
        value.parse().ok().or_else(|| {
            NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .ok()?
                .and_hms_opt(0, 0, 0)
        })
    }
    matches!((naive(live), naive(end)), (Some(live), Some(end)) if live >= end)
}

fn nullish(value: Option<&Bson>) -> bool {
    matches!(value, None | Some(Bson::Null))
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
