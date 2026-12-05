use anyhow::{Context as _, Result, ensure};
use mongodb::{
    Collection, Database,
    bson::{Document, doc},
    options::ReturnDocument,
};

use super::check_safe;
use super::recovery::insert_if_absent;
use super::store::durable_collection;
use super::{RecoveryJournal, TruthStore};
use futures_util::TryStreamExt;

const COLLECTIONS: [&str; 3] = ["mydata_actors", "mydata_operations", "mydata_attempts"];

pub struct MyDataJournal {
    write_failed: tokio::sync::Mutex<bool>,
    database: Database,
    runs: Collection<Document>,
    pub run_id: String,
    owner: String,
    generation: i64,
    labels: RecoveryJournal,
}

impl MyDataJournal {
    pub async fn claim(
        truth: &TruthStore,
        run_id: &str,
        owner: String,
        identity: Document,
        exited_owner: Option<&str>,
    ) -> Result<(Self, Document)> {
        check_safe(&identity)?;
        for collection in COLLECTIONS {
            durable_collection(&truth.database, collection)
                .create_index(
                    mongodb::IndexModel::builder()
                        .keys(doc! {"run_id":1,"generation":1,"key":1,"sequence":-1})
                        .build(),
                )
                .await?;
        }
        let runs = durable_collection(&truth.database, "runs");
        if runs.find_one(doc! {"_id":run_id}).await?.is_none() && exited_owner.is_none() {
            insert_if_absent(&runs, doc! {"_id":run_id,"kind":"generator-mydata","schema_version":1,"identity":&identity,"generation":0_i64,"published":0_i64}).await?;
        }
        let existing = runs
            .find_one(doc! {"_id":run_id})
            .await?
            .context("missing MyData run")?;
        validate_identity(&existing, &identity)?;
        let (source_generation, source_sequence) = copy_source(&existing)?;
        let run = runs.find_one_and_update(doc! {"_id":run_id,"generation":existing.get_i64("generation")?,"owner":exited_owner,"identity": &identity,"published":existing.get_i64("published")?}, doc! {"$set":{"owner":&owner,"published":0_i64,"snapshot_generation":source_generation,"snapshot_sequence":source_sequence},"$inc":{"generation":1_i64}}).return_document(ReturnDocument::After).await?.context("MyData run is owned or claim is stale")?;
        let journal = Self {
            write_failed: tokio::sync::Mutex::new(false),
            database: truth.database.clone(),
            runs,
            run_id: run_id.into(),
            owner: owner.clone(),
            generation: run.get_i64("generation")?,
            labels: RecoveryJournal::with_kind(truth, run_id, owner, "generator-mydata"),
        };
        journal.initialize_generation(&existing).await?;
        Ok((journal, run))
    }

    fn fence(&self) -> Document {
        doc! {"_id":&self.run_id,"owner":&self.owner,"generation":self.generation}
    }

    pub async fn manifest(&self, fields: Document) -> Result<()> {
        check_safe(&fields)?;
        ensure!(
            self.runs
                .update_one(self.fence(), doc! {"$set":fields})
                .await?
                .matched_count
                == 1,
            "stale MyData writer"
        );
        Ok(())
    }

    pub async fn release(&self) -> Result<()> {
        ensure!(
            self.runs
                .update_one(self.fence(), doc! {"$unset":{"owner":""}})
                .await?
                .matched_count
                == 1,
            "stale MyData writer"
        );
        Ok(())
    }

    async fn snapshot(&self) -> Result<Document> {
        self.runs
            .find_one(self.fence())
            .await?
            .context("stale MyData writer")
    }

    async fn initialize_generation(&self, previous: &Document) -> Result<()> {
        let (source_generation, source_sequence) = copy_source(previous)?;
        self.manifest(doc! {"snapshot_generation":source_generation,"snapshot_sequence":source_sequence,"published":0_i64}).await?;
        let mut sequence = 0_i64;
        for collection in COLLECTIONS {
            let mut rows = self
                .records(source_generation, source_sequence, collection)
                .await?;
            while let Some(record) = rows.try_next().await? {
                sequence = sequence
                    .checked_add(1)
                    .context("MyData sequence exhausted")?;
                self.insert_batch(sequence, vec![record]).await?;
            }
        }
        ensure!(self.runs.update_one(self.fence(),doc! {"$set":{"published":sequence},"$unset":{"snapshot_generation":"","snapshot_sequence":""}}).await?.matched_count == 1,"stale MyData writer");
        Ok(())
    }

    async fn records(
        &self,
        generation: i64,
        sequence: i64,
        collection: &str,
    ) -> Result<mongodb::Cursor<Document>> {
        ensure!(
            COLLECTIONS.contains(&collection),
            "invalid MyData collection"
        );
        let pipeline = vec![
            doc! {"$match":{"run_id":&self.run_id,"generation":generation,"sequence":{"$lte":sequence}}},
            doc! {"$sort":{"sequence":1}},
            doc! {"$group":{"_id":{"collection":"$collection","key":"$key"},"record":{"$last":"$$ROOT"}}},
            doc! {"$replaceRoot":{"newRoot":"$record"}},
            doc! {"$sort":{"row.ordinal":1,"key":1}},
            doc! {"$project":{"_id":0,"collection":1,"key":1,"row":1}},
        ];
        Ok(durable_collection(&self.database, collection)
            .aggregate(pipeline)
            .allow_disk_use(true)
            .await?)
    }

    pub async fn rows(&self, collection: &str) -> Result<mongodb::Cursor<Document>> {
        let snapshot = self.snapshot().await?;
        ensure!(
            !snapshot.contains_key("snapshot_generation"),
            "MyData snapshot initialization incomplete"
        );
        self.records(self.generation, snapshot.get_i64("published")?, collection)
            .await
    }

    pub async fn get(&self, collection: &str, key: &str) -> Result<Option<Document>> {
        let snapshot = self.snapshot().await?;
        ensure!(
            !snapshot.contains_key("snapshot_generation"),
            "MyData snapshot initialization incomplete"
        );
        ensure!(
            COLLECTIONS.contains(&collection),
            "invalid MyData collection"
        );
        let pipeline = vec![
            doc! {"$match":{"run_id":&self.run_id,"generation":self.generation,"sequence":{"$lte":snapshot.get_i64("published")?},"key":key}},
            doc! {"$sort":{"sequence":-1}},
            doc! {"$limit":1},
            doc! {"$replaceRoot":{"newRoot":"$row"}},
        ];
        Ok(durable_collection(&self.database, collection)
            .aggregate(pipeline)
            .await?
            .try_next()
            .await?)
    }

    async fn insert_batch(&self, sequence: i64, records: Vec<Document>) -> Result<()> {
        for mut record in records {
            let collection = record.get_str("collection")?.to_owned();
            ensure!(
                COLLECTIONS.contains(&collection.as_str()),
                "invalid MyData collection"
            );
            let key = record.get_str("key")?.to_owned();
            record.insert("_id", doc! {"run_id":&self.run_id,"generation":self.generation,"sequence":sequence,"key":key});
            record.insert("run_id", &self.run_id);
            record.insert("generation", self.generation);
            record.insert("sequence", sequence);
            check_safe(&record)?;
            ensure!(
                mongodb::bson::to_vec(&record)?.len() < 16 * 1024 * 1024,
                "MyData record exceeds BSON limit"
            );
            durable_collection(&self.database, &collection)
                .insert_one(record)
                .await?;
        }
        Ok(())
    }

    pub async fn put(&self, collection: &str, key: &str, row: Document) -> Result<()> {
        self.put_batch(vec![doc! {"collection":collection,"key":key,"row":row}])
            .await
    }

    pub async fn complete(
        &self,
        key: &str,
        operation: Document,
        attempt: &str,
        confirmation: Document,
    ) -> Result<()> {
        self.put_batch(vec![
            doc! {"collection":"mydata_operations","key":key,"row":operation},
            doc! {"collection":"mydata_attempts","key":attempt,"row":confirmation},
        ])
        .await
    }

    async fn put_batch(&self, records: Vec<Document>) -> Result<()> {
        let mut failed = self.write_failed.lock().await;
        ensure!(
            !*failed,
            "MyData write interrupted; reclaim the run before further writes"
        );
        *failed = true;
        let snapshot = self.snapshot().await?;
        ensure!(
            !snapshot.contains_key("snapshot_generation"),
            "MyData snapshot initialization incomplete"
        );
        let prior = snapshot.get_i64("published")?;
        let next = prior.checked_add(1).context("MyData sequence exhausted")?;
        self.insert_batch(next, records).await?;
        let mut fence = self.fence();
        fence.insert("published", prior);
        ensure!(
            self.runs
                .update_one(fence, doc! {"$set":{"published":next}})
                .await?
                .matched_count
                == 1,
            "stale MyData writer"
        );
        *failed = false;
        Ok(())
    }

    pub async fn ensure_labels(&self, request_id: &str, labels: &[Document]) -> Result<()> {
        self.manifest(doc! {}).await?;
        self.labels.ensure_labels(request_id, labels).await?;
        self.manifest(doc! {}).await
    }

    pub async fn count(&self, collection: &str, filter: Document) -> Result<u64> {
        let mut rows = self.rows(collection).await?;
        let mut count = 0;
        while let Some(record) = rows.try_next().await? {
            let row = record.get_document("row")?;
            if filter
                .iter()
                .all(|(key, value)| row.get(key) == Some(value))
            {
                count += 1;
            }
        }
        Ok(count)
    }
}

fn copy_source(run: &Document) -> Result<(i64, i64)> {
    let generation = run.get_i64("generation")?;
    let published = run.get_i64("published")?;
    ensure!(
        generation >= 0 && published >= 0,
        "invalid MyData generation or publication sequence"
    );
    if run.contains_key("snapshot_generation") || run.contains_key("snapshot_sequence") {
        let source_generation = run.get_i64("snapshot_generation")?;
        let source_sequence = run.get_i64("snapshot_sequence")?;
        ensure!(
            source_generation >= 0
                && source_generation < generation
                && source_sequence >= 0
                && published == 0,
            "invalid interrupted MyData snapshot"
        );
        Ok((source_generation, source_sequence))
    } else {
        Ok((generation, published))
    }
}

fn validate_identity(run: &Document, identity: &Document) -> Result<()> {
    ensure!(
        run.get_i32("schema_version") == Ok(1),
        "legacy or incompatible MyData journal: use a new run ID; automatic migration is unsupported"
    );
    ensure!(
        run.get_str("kind") == Ok("generator-mydata")
            && run.get_document("identity") == Ok(identity),
        "MyData resume compatibility mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_copy_keeps_original_published_snapshot() {
        assert_eq!(
            copy_source(&doc! {"generation":4_i64,"published":80_i64}).unwrap(),
            (4, 80)
        );
        assert_eq!(copy_source(&doc! {"generation":6_i64,"published":0_i64,"snapshot_generation":4_i64,"snapshot_sequence":80_i64}).unwrap(), (4, 80));
        assert!(
            copy_source(&doc! {"generation":6_i64,"published":0_i64,"snapshot_generation":4_i64})
                .is_err()
        );
        assert!(copy_source(&doc! {"generation":6_i64,"published":0_i64,"snapshot_generation":6_i64,"snapshot_sequence":80_i64}).is_err());
    }

    #[test]
    fn legacy_and_identity_mismatches_fail_closed() {
        let identity = doc! {"build":"a","inputs":{"normal_count":20_000},"actor_plan_digest":"b","operation_plan_digest":"c"};
        assert!(validate_identity(&doc! {"operations":{}}, &identity).is_err());
        let mut run = doc! {"kind":"generator-mydata","schema_version":1,"identity":&identity};
        assert!(validate_identity(&run, &identity).is_ok());
        for key in [
            "build",
            "inputs",
            "actor_plan_digest",
            "operation_plan_digest",
        ] {
            let mut changed = identity.clone();
            changed.insert(key, "changed");
            run.insert("identity", changed);
            assert!(validate_identity(&run, &identity).is_err());
        }
    }

    #[test]
    fn twenty_thousand_actors_have_bounded_individual_documents() {
        let manifest = doc! {"_id":"run","schema_version":1,"identity":{"actor_plan_digest":"a".repeat(64)},"generation":1_i64};
        assert!(mongodb::bson::to_vec(&manifest).unwrap().len() < 1024);
        for index in 0..20_000 {
            let actor = doc! {"_id":{"run_id":"run","key":index.to_string()},"actor":{"customer_no":format!("C{index}"),"account_no":format!("A{index}"),"label":"normal","cycle":index}};
            check_safe(&actor).unwrap();
            assert!(mongodb::bson::to_vec(&actor).unwrap().len() < 1024);
        }
    }

    #[test]
    fn nested_credentials_are_rejected() {
        for key in ["password", "phone", "access_token"] {
            assert!(check_safe(&doc! {"nested":[doc! {key:"credential-sentinel"}]}).is_err());
        }
    }
}
