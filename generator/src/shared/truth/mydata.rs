use anyhow::{Result, ensure};
use mongodb::{
    Collection,
    bson::{Document, doc},
};

use super::{Label, TruthStore, store::durable_collection};

pub struct MyDataJournal {
    runs: Collection<Document>,
    labels: Collection<Document>,
    run_id: String,
}

impl MyDataJournal {
    pub async fn start(truth: &TruthStore, run_id: &str) -> Result<Self> {
        let runs = durable_collection(&truth.database, "runs");
        runs.insert_one(doc! {"_id":run_id,"kind":"generator-mydata","completed":false})
            .await?;
        Ok(Self {
            runs,
            labels: truth.labels.clone(),
            run_id: run_id.into(),
        })
    }

    pub(crate) async fn record_label(
        &self,
        actor: i64,
        sequence: u64,
        method: &str,
        label: &Label,
    ) -> Result<()> {
        let mut record = label.to_document()?;
        record.insert("_id", doc! {"run_id": &self.run_id, "actor": actor, "sequence": i64::try_from(sequence)?, "method": method});
        self.labels.insert_one(record).await?;
        Ok(())
    }

    pub async fn finish(&self, summary: Document) -> Result<()> {
        let result = self
            .runs
            .update_one(
                doc! {"_id":&self.run_id,"completed":false},
                doc! {"$set":{"completed":true,"summary":summary}},
            )
            .await?;
        ensure!(result.matched_count == 1, "missing incomplete MyData run");
        Ok(())
    }
}
