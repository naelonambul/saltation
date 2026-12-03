use crate::{
    app::AppState,
    shared::{
        api::{
            self, ApiError, Query, codes,
            fields::{BANK_CODE, BANK_NAME},
        },
        auth::AuthCustomer,
        context::RequestContext,
        db::{DbError, SqlStmt},
        telemetry::RequestStats,
    },
    sql_stmt,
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
use serde_json::{Value, json};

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
type ProductRow = (i64, String, String, i64, i64, Option<i64>, i64, i64, String);

type AccountRow = (String, String, String, String, i64);

type InstallmentRow = (String, String, String, i64, i64, i64, String);

type InsuranceRow = (String, String, String, String, i64, i64, i64, String);

type SavingsRow = (String, String, String, i64, i64, i64, String);

type InvestmentRow = (String, String, String, i64, i64, String);

type PensionRow = (String, String, String, String, i64, i64, i64, i64, String);

type TransactionRow = (
    i64,
    i64,
    String,
    String,
    String,
    String,
    i64,
    i64,
    Option<String>,
    String,
);

const PRODUCTS: SqlStmt = sql_stmt!("mydata.select_products", "sql/select_products.sql");
const ACCOUNTS: SqlStmt = sql_stmt!("mydata.select_accounts", "sql/select_accounts.sql");
const INSTALLMENTS: SqlStmt =
    sql_stmt!("mydata.select_installments", "sql/select_installments.sql");
const INSURANCES: SqlStmt = sql_stmt!("mydata.select_insurances", "sql/select_insurances.sql");
const SAVINGS: SqlStmt = sql_stmt!("mydata.select_savings", "sql/select_savings.sql");
const INVESTMENTS: SqlStmt = sql_stmt!("mydata.select_investments", "sql/select_investments.sql");
const PENSIONS: SqlStmt = sql_stmt!("mydata.select_pensions", "sql/select_pensions.sql");
const TRANSACTIONS: SqlStmt =
    sql_stmt!("mydata.select_transactions", "sql/select_transactions.sql");
const ACCOUNT_OWNER: SqlStmt = sql_stmt!(
    "mydata.select_account_owner",
    "sql/select_account_owner.sql"
);
async fn institutions(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Result<Response, ApiError> {
    authorize(&ctx, &who)?;
    let body = state
        .db
        .run_in(&stats, move |s| {
            let rows: Vec<ProductRow> = s.query_all(&PRODUCTS, &[])?;
            let products: Vec<Value> = rows
                .into_iter()
                .map(
                    |(
                        product_id,
                        product_type,
                        name,
                        terms_id,
                        version,
                        term_months,
                        min_amount,
                        max_amount,
                        early_close_ok,
                    )| {
                        json!({
                        "product_id": product_id,
                        "product_type": product_type,
                        "name": name,
                        "terms_id": terms_id,
                        "version": version,
                        "term_months": term_months,
                        "min_amount": min_amount,
                        "max_amount": max_amount,
                        "early_close_ok": early_close_ok=="Y"
                        })
                    },
                )
                .collect();
            Ok(json!({
            "institution_code": BANK_CODE,
            "institution_name": BANK_NAME,
            "products": products,
            "institution_type": "SALTATION",
            "services": ["DEMAND","TERM","LOAN","INSTALLMENT","INSURANCE","SAVINGS","INVESTMENT","PENSION"]
            }))
        })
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
    let body = state
        .db
        .run_in(&stats, move |s| {
            let rows: Vec<AccountRow> = s.query_all(&ACCOUNTS, &[&who.customer_id])?;
            let accounts: Vec<Value> = rows
                .into_iter()
                .map(|(account_no, subtype, status, product_name, balance_amt)| {
                    json!({
                    "account_no": account_no,
                    "subtype": subtype,
                    "status": status,
                    "product_name": product_name,
                    "balance_amt": balance_amt ,
                    "withdrawable_amt": withdrawable_amount(&subtype,&status,balance_amt)
                    })
                })
                .collect();
            let rows: Vec<InstallmentRow> = s.query_all(&INSTALLMENTS, &[&who.customer_id])?;
            let installments: Vec<Value> = rows
                .into_iter()
                .map(
                    |(
                        contract_no,
                        linked_account_no,
                        status,
                        principal,
                        remaining_principal,
                        installment_count,
                        opened_at,
                    )| {
                        json!({
                        "contract_no": contract_no,
                        "linked_account_no": linked_account_no,
                        "status": status,
                        "principal": principal,
                        "remaining_principal": remaining_principal,
                        "installment_count": installment_count,
                        "opened_at": opened_at ,
                        "balance_amt": remaining_principal,
                        "withdrawable_amt": 0i64
                        })
                    },
                )
                .collect();
            let rows: Vec<InsuranceRow> = s.query_all(&INSURANCES, &[&who.customer_id])?;
            let insurances: Vec<Value> = rows
                .into_iter()
                .map(
                    |(
                        policy_no,
                        linked_account_no,
                        product_code,
                        status,
                        monthly_premium,
                        coverage_limit,
                        total_paid_claims,
                        opened_at,
                    )| {
                        json!({
                        "policy_no": policy_no,
                        "linked_account_no": linked_account_no,
                        "product_code": product_code,
                        "status": status,
                        "monthly_premium": monthly_premium,
                        "coverage_limit": coverage_limit,
                        "total_paid_claims": total_paid_claims,
                        "opened_at": opened_at ,
                        "balance_amt": (coverage_limit-total_paid_claims).max(0),
                        "withdrawable_amt": 0i64
                        })
                    },
                )
                .collect();
            let rows: Vec<SavingsRow> = s.query_all(&SAVINGS, &[&who.customer_id])?;
            let savings: Vec<Value> = rows
                .into_iter()
                .map(
                    |(
                        plan_no,
                        linked_account_no,
                        status,
                        monthly_amount,
                        term_months,
                        total_paid_amount,
                        opened_at,
                    )| {
                        json!({
                        "plan_no": plan_no,
                        "linked_account_no": linked_account_no,
                        "status": status,
                        "monthly_amount": monthly_amount,
                        "term_months": term_months,
                        "total_paid_amount": total_paid_amount,
                        "opened_at": opened_at,
                        "balance_amt": if status == "CLOSED" { 0i64 } else { total_paid_amount },
                        "withdrawable_amt": 0i64
                        })
                    },
                )
                .collect();
            let rows: Vec<InvestmentRow> = s.query_all(&INVESTMENTS, &[&who.customer_id])?;
            let investments: Vec<Value> = rows
                .into_iter()
                .map(
                    |(
                        inv_account_no,
                        linked_account_no,
                        status,
                        cash_balance,
                        holdings_value,
                        opened_at,
                    )| {
                        json!({
                        "inv_account_no": inv_account_no,
                        "linked_account_no": linked_account_no,
                        "status": status,
                        "cash_balance": cash_balance,
                        "holdings_value": holdings_value,
                        "opened_at": opened_at,
                        "balance_amt": cash_balance.saturating_add(holdings_value),
                        "withdrawable_amt": 0i64
                        })
                    },
                )
                .collect();
            let rows: Vec<PensionRow> = s.query_all(&PENSIONS, &[&who.customer_id])?;
            let pensions: Vec<Value> = rows
                .into_iter()
                .map(
                    |(
                        pension_no,
                        linked_account_no,
                        pension_type,
                        status,
                        total_contributed,
                        total_withdrawn,
                        total_received,
                        balance,
                        opened_at,
                    )| {
                        json!({
                        "pension_no": pension_no,
                        "linked_account_no": linked_account_no,
                        "pension_type": pension_type,
                        "status": status,
                        "total_contributed": total_contributed,
                        "total_withdrawn": total_withdrawn,
                        "total_received": total_received,
                        "opened_at": opened_at,
                        "balance_amt": balance,
                        "withdrawable_amt": 0i64
                        })
                    },
                )
                .collect();
            Ok(json!({
            "institution_code": BANK_CODE,
            "institution_name": BANK_NAME,
            "accounts": accounts,
            "installments": installments,
            "insurances": insurances,
            "savings": savings,
            "investments": investments,
            "pensions": pensions
            }))
        })
        .await
        .map_err(|e| db_error(&ctx, e))?;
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
            let Some(id): Option<i64> =
                s.query_opt(&ACCOUNT_OWNER, &[&account_no, &who.customer_id])?
            else {
                return Ok(None);
            };
            let rows: Vec<TransactionRow> = s.query_all(
                &TRANSACTIONS,
                &[&id, &q.before_seq, &q.from_date, &q.to_date, &(limit + 1)],
            )?;
            let mut transactions: Vec<Value> = rows
                .into_iter()
                .map(
                    |(
                        seq,
                        transfer_id,
                        transfer_kind,
                        channel,
                        inout_type,
                        tran_type,
                        tran_amt,
                        balance_after_amt,
                        print_content,
                        occurred_at,
                    )| {
                        json!({
                        "seq": seq,
                        "transfer_id": transfer_id,
                        "transfer_kind": transfer_kind,
                        "channel": channel,
                        "inout_type": inout_type,
                        "tran_type": tran_type,
                        "tran_amt": tran_amt,
                        "balance_after_amt": balance_after_amt,
                        "print_content": print_content,
                        "occurred_at": occurred_at
                        })
                    },
                )
                .collect();

            let next_before_seq = if transactions.len() > limit as usize {
                transactions.pop();
                transactions.last().and_then(|v| v["seq"].as_i64())
            } else {
                None
            };
            Ok(Some(json!({
            "institution_code": BANK_CODE,
            "account_no": account_no,
            "transactions": transactions,
            "next_before_seq": next_before_seq
            })))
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
