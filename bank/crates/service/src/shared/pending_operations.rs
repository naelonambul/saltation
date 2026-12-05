use crate::{
    app::AppState,
    shared::{
        api::ApiError,
        context::RequestContext,
        db::{DbError, SqlStmt},
        telemetry::RequestStats,
    },
};
use axum::{http::StatusCode, response::Response};
use chrono::{DateTime, FixedOffset, Utc};
use serde::Serialize;
use std::{future::Future, pin::Pin, sync::Arc};

pub type Recovery = Pin<Box<dyn Future<Output = Result<Response, ApiError>> + Send>>;
pub type Reconcile = fn(AppState, RequestContext, RequestStats, String) -> Recovery;
#[derive(Clone)]
pub struct Domain {
    pub name: &'static str,
    pub pending: SqlStmt,
    pub reconcile: Reconcile,
}
pub type Registry = Arc<Vec<Domain>>;
#[derive(Serialize)]
pub struct Pending {
    pub domain: &'static str,
    pub reference: String,
    pub age_seconds: i64,
    pub decided_at: DateTime<FixedOffset>,
}
pub fn reference(domain: &str, key: &str) -> String {
    use sha2::{Digest, Sha256};
    crate::shared::auth::hex(&Sha256::digest(format!("pending:{domain}:{key}")))
}
pub async fn inspect(state: &AppState, registry: &Registry) -> Result<Vec<Pending>, DbError> {
    let mut result = Vec::new();
    for domain in registry.iter() {
        let query = domain.pending;
        let rows = state
            .db
            .run(move |s| s.query_all::<(String, DateTime<FixedOffset>)>(&query, &[]))
            .await?;
        let mut oldest = 0;
        let count = rows.len();
        for (key, decided_at) in rows {
            let age_seconds = Utc::now()
                .signed_duration_since(decided_at)
                .num_seconds()
                .max(0);
            oldest = oldest.max(age_seconds);
            result.push(Pending {
                domain: domain.name,
                reference: reference(domain.name, &key),
                age_seconds,
                decided_at,
            });
        }
        metrics::gauge!("bank_product_operations_pending_count", "domain" => domain.name)
            .set(count as f64);
        metrics::gauge!("bank_product_operations_pending_max_age_seconds", "domain" => domain.name)
            .set(oldest as f64);
    }
    Ok(result)
}
pub fn conflict(ctx: &RequestContext) -> ApiError {
    ApiError::new(
        ctx,
        StatusCode::CONFLICT,
        "A0002",
        "Operation cannot yet be reconciled",
    )
}
pub fn operator(customer_id: i64) -> crate::shared::auth::AuthCustomer {
    crate::shared::auth::AuthCustomer {
        customer_id,
        customer_no: String::new(),
        device_id: None,
        scope: "transfer".into(),
        session_id: String::new(),
        token_hash: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn references_are_opaque_and_domain_separated() {
        let key = "customer-123-secret-key";
        let value = reference("pension", key);
        assert_eq!(value.len(), 64);
        assert!(!value.contains(key));
        assert_eq!(value, reference("pension", key));
        assert_ne!(value, reference("savings", key));
        assert_ne!(value, reference("pension", "another-key"));
    }
}
