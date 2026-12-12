//! Open Banking inquiries (spec: Public interface): user info, account list,
//! balance and transaction history. Numbers are JSON strings, as in KFTC v3.3.6.

pub(crate) mod core;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime, TimeZone};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::shared::api::fields::{self, BANK_CODE, BANK_NAME};
use crate::shared::api::{self, ApiError, codes};
use crate::shared::auth::{self, AuthCustomer};
use crate::shared::clock::kst;
use crate::shared::context::{BusinessTime, RequestContext};
use crate::shared::db::DbError;
use crate::shared::telemetry::RequestStats;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v2.0/user/me", get(user_me))
        .route("/v2.0/account/list", get(account_list))
        .route("/v2.0/account/balance/fin_num", get(balance))
        .route(
            "/v2.0/account/transaction_list/fin_num",
            get(transaction_list),
        )
}

fn db_error(ctx: &RequestContext, e: &DbError) -> ApiError {
    tracing::error!(request_id = %ctx.request_id, error = %e, "accounts database error");
    if matches!(e, DbError::Busy) {
        ApiError::busy(ctx)
    } else {
        ApiError::internal(ctx)
    }
}

fn invalid(ctx: &RequestContext, message: &str) -> ApiError {
    ApiError::new(
        ctx,
        StatusCode::BAD_REQUEST,
        codes::INVALID_PARAMETER,
        message,
    )
}

fn require_scope(ctx: &RequestContext, who: &AuthCustomer, scope: &str) -> Result<(), ApiError> {
    if who.has_scope(scope) {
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

fn account_json(name: &str, account: &core::AccountSummary) -> Value {
    let mut body = json!({
        "fintech_use_num": account.fintech_use_num,
        "account_alias": account.product_name,
        "bank_code_std": BANK_CODE,
        "bank_name": BANK_NAME,
        "account_num_masked": fields::mask_account(&account.account_no),
        "account_holder_name": name,
        "account_type": fields::account_type(&account.subtype),
        "inquiry_agree_yn": "Y",
        "transfer_agree_yn": if account.subtype == "DEMAND" { "Y" } else { "N" },
        "account_state": if account.status == "CLOSED" { "09" } else { "01" },
    });
    if matches!(account.subtype.as_str(), "TERM" | "LOAN") {
        body["ext_account_id"] = json!(account.id.to_string());
    }
    body
}

async fn user_me(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "login")?;
    let core::CustomerAccounts {
        user_name,
        accounts,
    } = state
        .core
        .read_customer_accounts(&ctx.request_id, &stats, who.customer_id)
        .await
        .map_err(|e| db_error(&ctx, &e))?;
    let list: Vec<Value> = accounts
        .iter()
        .map(|account| account_json(&user_name, account))
        .collect();
    Ok(api::ok(
        &ctx,
        json!({
            "user_seq_no": auth::user_seq_no(who.customer_id),
            "user_name": user_name,
            "res_cnt": list.len().to_string(),
            "res_list": list,
        }),
    ))
}

async fn account_list(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "inquiry")?;
    let core::CustomerAccounts {
        user_name,
        accounts,
    } = state
        .core
        .read_customer_accounts(&ctx.request_id, &stats, who.customer_id)
        .await
        .map_err(|e| db_error(&ctx, &e))?;
    let list: Vec<Value> = accounts
        .iter()
        .map(|account| account_json(&user_name, account))
        .collect();
    Ok(api::ok(
        &ctx,
        json!({ "user_name": user_name, "res_cnt": list.len().to_string(), "res_list": list }),
    ))
}

#[derive(Debug, Deserialize)]
struct BalanceQuery {
    bank_tran_id: String,
    fintech_use_num: String,
    tran_dtime: String,
}

fn not_found(ctx: &RequestContext) -> ApiError {
    ApiError::new(
        ctx,
        StatusCode::NOT_FOUND,
        codes::NOT_FOUND,
        "계좌를 찾을 수 없습니다",
    )
}

fn bank_part(bank_tran_id: &str, now: DateTime<FixedOffset>) -> Value {
    json!({
        "bank_tran_id": bank_tran_id,
        "bank_tran_date": fields::date(now),
        "bank_code_tran": BANK_CODE,
        "bank_rsp_code": "000",
        "bank_rsp_message": "",
        "bank_name": BANK_NAME,
    })
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(a), Value::Object(b)) = (a.as_object_mut(), b) {
        a.extend(b);
    }
    a
}

async fn balance(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Query(q): crate::shared::api::Query<BalanceQuery>,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "inquiry")?;
    if !fields::valid_bank_tran_id(&q.bank_tran_id) || !fields::valid_tran_dtime(&q.tran_dtime) {
        return Err(invalid(
            &ctx,
            "bank_tran_id 또는 tran_dtime 형식이 올바르지 않습니다",
        ));
    }

    let balance = state
        .core
        .read_balance(&ctx.request_id, &stats, who.customer_id, &q.fintech_use_num)
        .await
        .map_err(|e| db_error(&ctx, &e))?
        .ok_or_else(|| not_found(&ctx))?;
    let mut response = api::ok(
        &ctx,
        merge(
            bank_part(&q.bank_tran_id, now),
            json!({
                "fintech_use_num": q.fintech_use_num,
                "balance_amt": balance.amount.to_string(),
                "available_amt": balance.available_amount.to_string(),
                "account_type": fields::account_type(&balance.subtype),
                "product_name": balance.product_name,
                "account_issue_date": fields::date(balance.opened_at),
                "maturity_date": balance.maturity_date.unwrap_or_default(),
                "last_tran_date": balance.last_transaction_date.unwrap_or_default(),
            }),
        ),
    );
    crate::shared::outcome::annotate(&mut response, Some(balance.account_no), None, None);
    Ok(response)
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    bank_tran_id: String,
    fintech_use_num: String,
    inquiry_type: String,
    inquiry_base: String,
    from_date: String,
    from_time: Option<String>,
    to_date: String,
    to_time: Option<String>,
    sort_order: String,
    tran_dtime: String,
    befor_inquiry_trace_info: Option<String>,
}

fn parse_bound(
    date: &str,
    time: Option<&str>,
    base: &str,
    end: bool,
) -> Option<DateTime<FixedOffset>> {
    if date.len() != 8 || !date.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let d = NaiveDate::parse_from_str(date, "%Y%m%d").ok()?;
    let supplied = match time {
        Some(t) if t.len() == 6 && t.bytes().all(|b| b.is_ascii_digit()) => {
            Some(NaiveTime::from_hms_opt(
                t[..2].parse().ok()?,
                t[2..4].parse().ok()?,
                t[4..].parse().ok()?,
            )?)
        }
        Some(_) => return None,
        None => None,
    };
    let t = match supplied {
        Some(t) if base == "T" => t,
        _ if end => NaiveTime::from_hms_opt(23, 59, 59)?,
        _ => NaiveTime::MIN,
    };
    let local = kst().from_local_datetime(&d.and_time(t)).single()?;
    // The upper bound is exclusive; include the whole final second.
    Some(if end {
        local + chrono::Duration::seconds(1)
    } else {
        local
    })
}

async fn transaction_list(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Query(q): crate::shared::api::Query<HistoryQuery>,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "inquiry")?;
    if !fields::valid_bank_tran_id(&q.bank_tran_id) || !fields::valid_tran_dtime(&q.tran_dtime) {
        return Err(invalid(
            &ctx,
            "bank_tran_id 또는 tran_dtime 형식이 올바르지 않습니다",
        ));
    }
    let direction = match q.inquiry_type.as_str() {
        "A" => Some(core::HistoryDirection::All),
        "I" => Some(core::HistoryDirection::Incoming),
        "O" => Some(core::HistoryDirection::Outgoing),
        _ => None,
    };
    let order = match q.sort_order.as_str() {
        "A" => Some(core::HistoryOrder::Ascending),
        "D" => Some(core::HistoryOrder::Descending),
        _ => None,
    };
    let (Some(direction), Some(order), true) = (
        direction,
        order,
        matches!(q.inquiry_base.as_str(), "D" | "T"),
    ) else {
        return Err(invalid(
            &ctx,
            "inquiry_type, inquiry_base 또는 sort_order 값이 올바르지 않습니다",
        ));
    };
    let from = parse_bound(&q.from_date, q.from_time.as_deref(), &q.inquiry_base, false);
    let to = parse_bound(&q.to_date, q.to_time.as_deref(), &q.inquiry_base, true);
    let (Some(from), Some(to)) = (from, to) else {
        return Err(invalid(&ctx, "조회 기간 형식이 올바르지 않습니다"));
    };
    if from >= to {
        return Err(invalid(&ctx, "조회 시작이 종료보다 늦습니다"));
    }
    let cursor = match q
        .befor_inquiry_trace_info
        .as_deref()
        .filter(|v| !v.is_empty())
    {
        Some(v) => Some(
            v.parse::<i64>()
                .map_err(|_| invalid(&ctx, "befor_inquiry_trace_info가 올바르지 않습니다"))?,
        ),
        None => None,
    };

    let read = core::HistoryRead {
        customer_id: who.customer_id,
        fintech_use_num: q.fintech_use_num.clone(),
        from,
        to,
        direction,
        order,
        cursor,
    };
    let page = state
        .core
        .read_history(&ctx.request_id, &stats, read)
        .await
        .map_err(|e| db_error(&ctx, &e))?
        .ok_or_else(|| not_found(&ctx))?;
    let list: Vec<Value> = page
        .transactions
        .into_iter()
        .map(|transaction| {
            json!({
                "tran_date": fields::date(transaction.occurred_at),
                "tran_time": fields::time(transaction.occurred_at),
                "inout_type": transaction.inout_type,
                "tran_type": transaction.tran_type,
                "print_content": transaction.print_content.unwrap_or_default(),
                "tran_amt": transaction.amount.abs().to_string(),
                "after_balance_amt": transaction.balance_after.to_string(),
                "branch_name": BANK_NAME,
            })
        })
        .collect();
    let mut response = api::ok(
        &ctx,
        merge(
            bank_part(&q.bank_tran_id, now),
            json!({
                "savings_bank_name": "",
                "fintech_use_num": q.fintech_use_num,
                "balance_amt": page.balance.to_string(),
                "page_record_cnt": list.len().to_string(),
                "next_page_yn": if page.next_cursor.is_some() { "Y" } else { "N" },
                "befor_inquiry_trace_info": page.next_cursor.map(|cursor| cursor.to_string()).unwrap_or_default(),
                "res_list": list,
            }),
        ),
    );
    crate::shared::outcome::annotate(&mut response, Some(page.account_no), None, None);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_bounds_require_fixed_width_digits() {
        for date in ["2026013", "2026 103", "20260229"] {
            assert!(parse_bound(date, None, "D", false).is_none());
        }
        for time in ["", "09124", "09 124", "240000", "125960"] {
            for base in ["D", "T"] {
                assert!(parse_bound("20260103", Some(time), base, true).is_none());
            }
        }
        let end = parse_bound("20240229", Some("235959"), "T", true).expect("leap day");
        assert_eq!(end.to_rfc3339(), "2024-03-01T00:00:00+09:00");
    }

    #[test]
    fn date_bounds_cover_whole_days_in_kst() {
        let from = parse_bound("20260103", None, "D", false).expect("from");
        let to = parse_bound("20260103", None, "D", true).expect("to");
        assert_eq!(
            parse_bound("20260103", Some("091244"), "D", false),
            Some(from)
        );
        assert_eq!(from.to_rfc3339(), "2026-01-03T00:00:00+09:00");
        assert_eq!(to.to_rfc3339(), "2026-01-04T00:00:00+09:00");
        let t = parse_bound("20260103", Some("091244"), "T", false).expect("time");
        assert_eq!(t.to_rfc3339(), "2026-01-03T09:12:44+09:00");
    }
}
