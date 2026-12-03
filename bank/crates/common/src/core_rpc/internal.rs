use crate::shared::{
    api::{ApiError, codes},
    clock::ClockError,
    context::RequestContext,
    db::DbError,
};
use axum::http::StatusCode;
use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
pub fn db_error(ctx: &RequestContext, e: &DbError) -> ApiError {
    tracing::error!(request_id = %ctx.request_id, error = %e, "internal database error");
    match e.ora_code() {
        Some(1) => ApiError::new(
            ctx,
            StatusCode::CONFLICT,
            codes::DUPLICATE_REQUEST,
            "이미 존재합니다",
        ),
        _ if matches!(e, DbError::Busy) => ApiError::busy(ctx),
        _ => ApiError::internal(ctx),
    }
}

pub fn bad_request(ctx: &RequestContext, message: &str) -> ApiError {
    ApiError::new(
        ctx,
        StatusCode::BAD_REQUEST,
        codes::INVALID_PARAMETER,
        message,
    )
}

pub fn clock_error(ctx: &RequestContext, error: ClockError) -> ApiError {
    match error {
        ClockError::Busy => ApiError::busy(ctx),
        ClockError::Db(e) => db_error(ctx, &e),
        other => bad_request(ctx, &other.to_string()),
    }
}

#[derive(Deserialize, serde::Serialize)]
pub struct ClockSet {
    pub business_time: DateTime<FixedOffset>,
}

#[derive(Deserialize, serde::Serialize)]
pub struct ClockAdvance {
    pub seconds: i64,
}
#[derive(serde::Serialize, Deserialize)]
pub struct SeedAccount {
    pub customer_no: String,
    pub account_no: String,
    pub opening_balance: i64,
    pub pin_hash: String,
}
#[derive(serde::Serialize, Deserialize)]
pub struct SeedAccounts {
    pub ctx: RequestContext,
    pub now: DateTime<FixedOffset>,
    pub accounts: Vec<SeedAccount>,
}

#[derive(serde::Serialize, Deserialize)]
pub struct SeededAccount {
    pub account_no: String,
    pub fintech_use_num: String,
}
