use crate::decisions::{DecisionScoreBundle, DecisionScorer, Policy};
use crate::evidence::EvidenceBundle;
use crate::surfaces::Surface;
use serde::Serialize;
use std::collections::HashMap;
use tokio::sync::{Mutex, OnceCell, RwLock};

#[derive(Serialize)]
pub struct Alert {
    pub alert_id: String,
    pub evidence_id: String,
    pub enrichment: Option<String>,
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
            enrichment: None,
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
    fn upsert(&mut self, evidence: EvidenceBundle) -> &Alert;
    fn get(&self, id: &str) -> Option<&Alert>;
}

#[derive(Default)]
pub struct InMemoryAlertStore(HashMap<String, Alert>);

impl InMemoryAlertStore {
    pub fn enrich(&mut self, id: &str, enrichment: String) -> Option<()> {
        self.0.get_mut(id)?.enrichment = Some(enrichment);
        Some(())
    }

    pub fn alerts(&self) -> impl Iterator<Item = &Alert> {
        self.0.values()
    }
}

impl AlertStore for InMemoryAlertStore {
    fn upsert(&mut self, evidence: EvidenceBundle) -> &Alert {
        self.0
            .entry(evidence.alert_id.clone())
            .or_insert_with(|| Alert::new(evidence))
    }
    fn get(&self, id: &str) -> Option<&Alert> {
        self.0.get(id)
    }
}
