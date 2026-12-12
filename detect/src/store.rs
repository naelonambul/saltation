use crate::decisions::{DecisionScoreBundle, DecisionScorer, Policy};
use crate::evidence::EvidenceBundle;
use crate::surfaces::Surface;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock as SyncLock},
};
use tokio::sync::{Mutex, OnceCell, RwLock};

#[derive(Serialize)]
pub struct Alert {
    pub alert_id: String,
    pub evidence_id: String,
    pub enrichment: SyncLock<Option<String>>,
    #[serde(skip)]
    pub evidence: EvidenceBundle,
    #[serde(skip)]
    pub(crate) generation: Mutex<()>,
    #[serde(skip)]
    pub(crate) surface: RwLock<Option<Surface>>,
    #[serde(skip)]
    decision: OnceCell<DecisionScoreBundle>,
}

impl Alert {
    pub fn new(evidence: EvidenceBundle) -> Self {
        Alert {
            alert_id: evidence.alert_id.clone(),
            evidence_id: evidence.evidence_id.clone(),
            enrichment: SyncLock::default(),
            decision: OnceCell::new(),
            generation: Mutex::default(),
            surface: RwLock::default(),
            evidence,
        }
    }

    pub fn decision(&self) -> Option<&DecisionScoreBundle> {
        self.decision.get()
    }

    pub async fn score(&self, scorer: &DecisionScorer, policy: &Policy) -> &DecisionScoreBundle {
        self.decision
            .get_or_init(|| scorer.score(&self.evidence, policy))
            .await
    }
}

pub trait AlertStore {
    fn upsert(&self, evidence: EvidenceBundle) -> Arc<Alert>;
    fn get(&self, id: &str) -> Option<Arc<Alert>>;
    fn alerts(&self, limit: usize) -> Vec<Arc<Alert>>;
}

#[derive(Default)]
pub struct InMemoryAlertStore(SyncLock<BTreeMap<String, Arc<Alert>>>);

impl InMemoryAlertStore {
    pub fn enrich(&self, id: &str, enrichment: String) -> Option<()> {
        *self.get(id)?.enrichment.write().unwrap() = Some(enrichment);
        Some(())
    }
}

impl AlertStore for InMemoryAlertStore {
    fn upsert(&self, evidence: EvidenceBundle) -> Arc<Alert> {
        self.0
            .write()
            .unwrap()
            .entry(evidence.alert_id.clone())
            .or_insert_with(|| Arc::new(Alert::new(evidence)))
            .clone()
    }
    fn get(&self, id: &str) -> Option<Arc<Alert>> {
        self.0.read().unwrap().get(id).cloned()
    }
    fn alerts(&self, limit: usize) -> Vec<Arc<Alert>> {
        self.0
            .read()
            .unwrap()
            .values()
            .take(limit)
            .cloned()
            .collect()
    }
}
