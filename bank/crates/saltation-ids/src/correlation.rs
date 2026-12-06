//! In-memory advisory policy for one completed IDS minute. Times are Unix milliseconds.
use std::collections::BTreeMap;

const MINUTE: i64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window<'a> {
    pub start_ms: i64,
    pub sensor: &'a str,
    pub source_host: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoredWindow<'a> {
    pub window: Window<'a>,
    pub available_ms: i64,
    pub attack_probability: f32,
    pub label: i64,
    pub alert_count: u64,
    pub bundle_version: &'a str,
    pub model_sha256: &'a str,
}

/// A caller-attested attribution, effective for this request at its event time.
#[derive(Debug, Clone, Copy)]
pub struct TrustedMapping<'a> {
    pub request_id: &'a str,
    pub subject: &'a str,
    pub sensor: &'a str,
    pub source_host: &'a str,
    pub available_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Direction {
    Higher,
    Lower,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransactionScore {
    pub value: f64,
    pub minimum: f64,
    pub maximum: f64,
    pub threshold: f64,
    pub direction: Direction,
}

impl TransactionScore {
    fn flags(self) -> Result<bool, Error> {
        let scale = self.minimum..=self.maximum;
        if !self.minimum.is_finite()
            || !self.maximum.is_finite()
            || self.minimum >= self.maximum
            || !scale.contains(&self.value)
            || !scale.contains(&self.threshold)
        {
            return Err(Error::InvalidTransactionScore);
        }
        Ok(match self.direction {
            Direction::Higher => self.value >= self.threshold,
            Direction::Lower => self.value <= self.threshold,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Signal {
    PendingLogin,
    SuccessfulLogin,
    FailedLogin,
    Transaction(TransactionScore),
}

#[derive(Debug, Clone, Copy)]
pub struct BankEvent<'a> {
    pub request_id: &'a str,
    pub event_ms: i64,
    pub available_ms: i64,
    pub signal: Signal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    StepUp,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    IdsAnomaly,
    SnortAlert,
    FailedLoginRatio,
    TransactionScore,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidBundleIdentity,
    InvalidWindow,
    WindowUnavailable,
    InvalidIdsScore,
    AmbiguousIdentity,
    ConflictingEvidence,
    InvalidTransactionScore,
}

#[derive(Debug, PartialEq)]
pub struct Advisory<'a> {
    pub policy_version: u32,
    pub decision_ms: i64,
    pub ids: ScoredWindow<'a>,
    pub successful_logins: usize,
    pub failed_logins: usize,
    pub failed_login_ratio: Option<f64>,
    pub transaction_score: Option<TransactionScore>,
    pub reasons: Vec<Reason>,
    pub verdict: Verdict,
}

pub fn correlate<'a>(
    ids: ScoredWindow<'a>,
    decision_ms: i64,
    mappings: &[TrustedMapping<'_>],
    events: &[BankEvent<'_>],
) -> Result<Advisory<'a>, Error> {
    if ids.bundle_version.trim().is_empty()
        || ids.model_sha256.len() != 64
        || !ids
            .model_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(Error::InvalidBundleIdentity);
    }
    let key = ids.window;
    let end = key
        .start_ms
        .checked_add(MINUTE)
        .ok_or(Error::InvalidWindow)?;
    if key.start_ms % MINUTE != 0 || key.sensor.is_empty() || key.source_host.is_empty() {
        return Err(Error::InvalidWindow);
    }
    if end > decision_ms || ids.available_ms > decision_ms || ids.available_ms < end {
        return Err(Error::WindowUnavailable);
    }
    if !(0.0..=1.0).contains(&ids.attack_probability) || !matches!(ids.label, 0 | 1) {
        return Err(Error::InvalidIdsScore);
    }

    let mut by_request = BTreeMap::new();
    for m in mappings.iter().filter(|m| m.available_ms <= decision_ms) {
        by_request
            .entry(m.request_id)
            .or_insert_with(Vec::new)
            .push(m);
    }
    let mut subject = None;
    let mut finalized = BTreeMap::new();
    let mut transaction = None;
    for event in events.iter().filter(|e| {
        (key.start_ms..end).contains(&e.event_ms)
            && e.available_ms <= decision_ms
            && e.signal != Signal::PendingLogin
    }) {
        let Some(matches) = by_request.get(event.request_id) else {
            continue;
        };
        let Some(mapping) = matches
            .iter()
            .find(|m| m.sensor == key.sensor && m.source_host == key.source_host)
        else {
            continue;
        };
        if mapping.subject.is_empty()
            || event.request_id.is_empty()
            || matches.iter().any(|m| {
                m.subject != mapping.subject
                    || m.sensor != key.sensor
                    || m.source_host != key.source_host
            })
            || subject
                .replace(mapping.subject)
                .is_some_and(|s| s != mapping.subject)
        {
            return Err(Error::AmbiguousIdentity);
        }
        let record = (event.event_ms, event.signal);
        if let Some(previous) = finalized.insert(event.request_id, record) {
            if previous != record {
                return Err(Error::ConflictingEvidence);
            }
            continue;
        }
        if let Signal::Transaction(score) = event.signal {
            score.flags()?;
            if transaction.replace(score).is_some() {
                return Err(Error::ConflictingEvidence);
            }
        }
    }

    let count = |signal| finalized.values().filter(|(_, s)| *s == signal).count();
    let successful_logins = count(Signal::SuccessfulLogin);
    let failed_logins = count(Signal::FailedLogin);
    let attempts = successful_logins + failed_logins;
    let failed_login_ratio = (attempts > 0).then(|| failed_logins as f64 / attempts as f64);
    let mut reasons = Vec::new();
    if ids.label == 1 {
        reasons.push(Reason::IdsAnomaly);
    }
    if ids.alert_count > 0 {
        reasons.push(Reason::SnortAlert);
    }
    let network = !reasons.is_empty();
    let network_reasons = reasons.len();
    if attempts >= 5 && failed_login_ratio >= Some(0.5) {
        reasons.push(Reason::FailedLoginRatio);
    }
    if transaction
        .map(TransactionScore::flags)
        .transpose()?
        .unwrap_or(false)
    {
        reasons.push(Reason::TransactionScore);
    }
    let verdict = match (network, reasons.len() > network_reasons) {
        (true, true) => Verdict::Block,
        (false, false) => Verdict::Allow,
        _ => Verdict::StepUp,
    };
    Ok(Advisory {
        policy_version: 1,
        decision_ms,
        ids,
        successful_logins,
        failed_logins,
        failed_login_ratio,
        transaction_score: transaction,
        reasons,
        verdict,
    })
}
