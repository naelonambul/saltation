pub mod movements;
use crate::shared::auth::PendingTouch;
use crate::shared::db::StatementStats;
use crate::shared::telemetry::RequestStats;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[derive(Serialize, Deserialize)]
pub struct ListRequest {
    pub customer_id: i64,
}

#[derive(Serialize, Deserialize)]
pub struct BalanceRequest {
    pub customer_id: i64,
    pub fintech_use_num: String,
}

#[derive(Serialize, Deserialize)]
pub struct TransferResultsRequest {
    pub customer_id: i64,
    pub org_bank_tran_ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub struct RecipientRequest {
    pub bank_code: String,
    pub account_num: String,
}

#[derive(Serialize, Deserialize)]
pub struct ProductAccountRequest {
    pub id: i64,
    pub customer_id: i64,
}

#[derive(Serialize, Deserialize)]
pub struct MutationRequest<T> {
    pub command: T,
    pub touch: Option<SessionTouch>,
    pub endpoint: Option<String>,
    pub method: Option<String>,
    pub elapsed: Option<Duration>,
}

#[derive(Serialize, Deserialize)]
pub struct SessionTouch {
    pub token_hash: String,
    pub session_id: String,
    pub now: DateTime<FixedOffset>,
}

impl<T> MutationRequest<T> {
    pub fn new(command: T, stats: &RequestStats) -> Self {
        let stats = stats.lock().unwrap_or_else(|e| e.into_inner());
        Self {
            command,
            touch: stats.pending_touch.as_ref().map(|touch| SessionTouch {
                token_hash: touch.token_hash.clone(),
                session_id: touch.session_id.clone(),
                now: touch.now,
            }),
            endpoint: stats.outcome_endpoint.clone(),
            method: stats.outcome_method.clone(),
            elapsed: stats.outcome_arrival.map(|arrival| arrival.elapsed()),
        }
    }

    pub fn into_parts(self) -> (T, RequestStats) {
        let stats = StatementStats {
            pending_touch: self
                .touch
                .map(|touch| PendingTouch::detached(touch.token_hash, touch.session_id, touch.now)),
            outcome_endpoint: self.endpoint,
            outcome_method: self.method,
            outcome_arrival: self
                .elapsed
                .and_then(|elapsed| Instant::now().checked_sub(elapsed)),
            ..StatementStats::default()
        };
        (self.command, Arc::new(Mutex::new(stats)))
    }
}

#[derive(Serialize, Deserialize)]
pub struct RpcResponse<T> {
    pub outcome: T,
    pub statement_count: u32,
    pub slowest_statement: Option<String>,
    pub slowest_nanos: Option<u64>,
    pub completion_committed: bool,
}

impl<T> RpcResponse<T> {
    pub fn new(outcome: T, stats: &RequestStats) -> Self {
        let stats = stats.lock().unwrap_or_else(|e| e.into_inner());
        Self {
            outcome,
            statement_count: stats.count,
            slowest_statement: stats.slowest.as_ref().map(|(name, _)| name.to_string()),
            slowest_nanos: stats
                .slowest
                .as_ref()
                .map(|(_, d)| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
            completion_committed: stats.completion_committed,
        }
    }

    pub fn into_outcome(self, stats: &RequestStats) -> T {
        stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merge(&StatementStats {
                count: self.statement_count,
                slowest: self
                    .slowest_statement
                    .zip(self.slowest_nanos)
                    .map(|(name, nanos)| {
                        (std::borrow::Cow::Owned(name), Duration::from_nanos(nanos))
                    }),
                completion_committed: self.completion_committed,
                ..StatementStats::default()
            });
        self.outcome
    }
}

#[derive(Serialize, Deserialize)]
pub struct CompletedRequest {
    pub request_id: String,
}

#[derive(Serialize, Deserialize)]
pub struct CompletedResponse {
    #[serde(default)]
    pub terminal_known: bool,
    #[serde(default)]
    pub in_flight: bool,
    pub committed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementQuery {
    pub dot_key: Option<String>,
    pub product_domain: String,
    pub caller_id: String,
}
pub mod accounts;
pub mod atm;
pub mod cards;
pub mod deposits;
pub mod inbound;
pub mod internal;
pub mod loans;
mod ops;
pub mod payees;
pub mod transfers;
pub use ops::{CoreFuture, CoreHealth, CoreOps};
pub fn product_token(signing_key: &str, product_domain: &str, caller_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut key = [0u8; 64];
    let secret = signing_key.as_bytes();
    if secret.len() > key.len() {
        key[..32].copy_from_slice(&Sha256::digest(secret));
    } else {
        key[..secret.len()].copy_from_slice(secret);
    }
    let inner = Sha256::new()
        .chain_update(key.map(|b| b ^ 0x36))
        .chain_update((product_domain.len() as u64).to_be_bytes())
        .chain_update(product_domain)
        .chain_update(caller_id)
        .finalize();
    format!(
        "{:x}",
        Sha256::new()
            .chain_update(key.map(|b| b ^ 0x5c))
            .chain_update(inner)
            .finalize()
    )
}

#[derive(Debug)]
pub enum CoreMovementRpcError {
    Invalid,
    Conflict,
    ClosedBusinessDay,
    Busy,
    Unauthorized,
    Config(String),
    Transport(String),
}
mod failure;
pub mod routes;
pub use failure::RpcFailure;

#[cfg(test)]
mod completion_tests {
    use super::CompletedResponse;

    #[test]
    fn legacy_negative_completion_is_not_proven_terminal() {
        let response: CompletedResponse =
            serde_json::from_str(r#"{"committed":false,"in_flight":false}"#).unwrap();
        assert!(!response.terminal_known);
    }
}

#[derive(Serialize, Deserialize)]
pub struct ReadinessChallenge {
    pub nonce: String,
    pub proof: String,
}

pub fn readiness_proof(key: &str, nonce: &str, response: bool) -> String {
    product_token(
        key,
        if response {
            "readiness-response-v1"
        } else {
            "readiness-request-v1"
        },
        nonce,
    )
}

pub fn verify_readiness(key: Option<&str>, nonce: &str, proof: &str, response: bool) -> bool {
    let Some(key) = key.filter(|key| !key.trim().is_empty()) else {
        return false;
    };
    if nonce.len() != 64 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let expected = readiness_proof(key, nonce, response);
    proof.len() == expected.len()
        && proof
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    #[test]
    fn proof_binds_key_nonce_and_direction() {
        let nonce = "a".repeat(64);
        let proof = readiness_proof("key", &nonce, false);
        assert!(verify_readiness(Some("key"), &nonce, &proof, false));
        for key in [None, Some(""), Some(" "), Some("other")] {
            assert!(!verify_readiness(key, &nonce, &proof, false));
        }
        assert!(!verify_readiness(
            Some("key"),
            &"b".repeat(64),
            &proof,
            false
        ));
        assert!(!verify_readiness(Some("key"), &nonce, &proof, true));
        assert!(!verify_readiness(Some("key"), "bad", &proof, false));
    }
}
