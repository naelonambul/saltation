use crate::{
    app::AppState,
    shared::{
        api::{self, ApiError, Query, codes},
        auth::AuthCustomer,
        context::RequestContext,
        db::DbError,
        telemetry::RequestStats,
    },
};
use axum::{
    Extension, Router,
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    routing::get,
};
use chrono::NaiveDate;
use serde::Deserialize;
mod read_model;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/mydata/v1/institutions", get(institutions))
        .route("/mydata/v1/accounts", get(accounts))
        .route(
            "/mydata/v1/accounts/{account_no}/transactions",
            get(transactions),
        )
}

fn authorize(ctx: &RequestContext, who: &AuthCustomer) -> Result<(), ApiError> {
    if who.has_scope("inquiry") {
        Ok(())
    } else {
        Err(ApiError::new(
            ctx,
            StatusCode::FORBIDDEN,
            codes::UNAUTHORIZED,
            "권한이 없습니다",
        ))
    }
}

fn db_error(ctx: &RequestContext, error: DbError) -> ApiError {
    tracing::error!(request_id=%ctx.request_id,%error,"mydata database error");
    if matches!(error, DbError::Busy) {
        ApiError::busy(ctx)
    } else {
        ApiError::internal(ctx)
    }
}

pub(crate) fn withdrawable_amount(subtype: &str, status: &str, balance: i64) -> i64 {
    if subtype == "DEMAND" && status != "CLOSED" {
        balance
    } else {
        0
    }
}

fn clamp_limit(limit: Option<i64>) -> Option<i64> {
    Some(limit.unwrap_or(50)).filter(|n| (1..=100).contains(n))
}

#[derive(Deserialize)]
struct Filters {
    from_date: Option<String>,
    to_date: Option<String>,
    before_seq: Option<i64>,
    limit: Option<i64>,
}

fn date(value: Option<&str>) -> Result<Option<NaiveDate>, ()> {
    value
        .map(|s| {
            NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .ok()
                .filter(|d| d.format("%Y-%m-%d").to_string() == s && s.len() == 10)
                .ok_or(())
        })
        .transpose()
}
async fn institutions(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Result<Response, ApiError> {
    authorize(&ctx, &who)?;
    let body = state
        .db
        .run_in(&stats, read_model::load_institutions)
        .await
        .map_err(|e| db_error(&ctx, e))?;
    Ok(api::ok(&ctx, body))
}
async fn accounts(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Result<Response, ApiError> {
    authorize(&ctx, &who)?;
    let mut attempts = 0u8;
    let body = loop {
        match state
            .db
            .run_in(&stats, move |s| {
                read_model::load_accounts(s, who.customer_id)
            })
            .await
        {
            Ok(projection) => break projection,
            Err(err) if err.ora_code() == Some(1466) && attempts < 6 => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            Err(err) => return Err(db_error(&ctx, err)),
        }
    };
    Ok(api::ok(&ctx, body))
}
async fn transactions(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Path(account_no): Path<String>,
    Query(q): Query<Filters>,
) -> Result<Response, ApiError> {
    authorize(&ctx, &who)?;
    let invalid = || {
        ApiError::new(
            &ctx,
            StatusCode::BAD_REQUEST,
            codes::INVALID_PARAMETER,
            "조회 조건이 올바르지 않습니다",
        )
    };
    let limit = clamp_limit(q.limit).ok_or_else(invalid)?;
    let from = date(q.from_date.as_deref()).map_err(|_| invalid())?;
    let to = date(q.to_date.as_deref()).map_err(|_| invalid())?;
    if matches!((from,to),(Some(a),Some(b)) if a>b) {
        return Err(invalid());
    }
    let body = state
        .db
        .run_in(&stats, move |s| {
            read_model::load_transactions(s, who.customer_id, account_no, q, limit)
        })
        .await
        .map_err(|e| db_error(&ctx, e))?
        .ok_or_else(|| ApiError::new(&ctx, StatusCode::NOT_FOUND, codes::NOT_FOUND, "대상 없음"))?;
    Ok(api::ok(&ctx, body))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn withdrawal_rules() {
        for (subtype, status, amount) in [
            ("DEMAND", "ACTIVE", 9),
            ("DEMAND", "DORMANT", 9),
            ("DEMAND", "CLOSED", 0),
            ("TERM", "ACTIVE", 0),
            ("LOAN", "ACTIVE", 0),
        ] {
            assert_eq!(withdrawable_amount(subtype, status, 9), amount)
        }
    }
    #[test]
    fn limit_rules() {
        for (input, expected) in [
            (None, Some(50)),
            (Some(0), None),
            (Some(1), Some(1)),
            (Some(100), Some(100)),
            (Some(101), None),
        ] {
            assert_eq!(clamp_limit(input), expected)
        }
    }
}
