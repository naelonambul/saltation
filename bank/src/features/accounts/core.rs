use chrono::{DateTime, FixedOffset};

use crate::shared::db::{Db, DbError, SqlStmt};
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;

const SELECT_BALANCE: SqlStmt = sql_stmt!("accounts.select_balance", "sql/select_balance.sql");

type BalanceRow = (
    i64,
    String,
    i64,
    String,
    String,
    DateTime<FixedOffset>,
    Option<String>,
    Option<String>,
);

pub(super) struct AccountBalance {
    pub(super) account_no: String,
    pub(super) amount: i64,
    pub(super) available_amount: i64,
    pub(super) subtype: String,
    pub(super) product_name: String,
    pub(super) opened_at: DateTime<FixedOffset>,
    pub(super) last_transaction_date: Option<String>,
    pub(super) maturity_date: Option<String>,
}

pub(super) async fn read_balance(
    db: &Db,
    stats: &RequestStats,
    customer_id: i64,
    fintech_use_num: &str,
) -> Result<Option<AccountBalance>, DbError> {
    let fintech_use_num = fintech_use_num.to_owned();
    let row: Option<BalanceRow> = db
        .run_in(stats, move |s| {
            s.query_opt(&SELECT_BALANCE, &[&fintech_use_num, &customer_id])
        })
        .await?;

    let Some((_, account_no, amount, subtype, product_name, opened_at, last, maturity)) = row
    else {
        return Ok(None);
    };
    Ok(Some(AccountBalance {
        account_no,
        amount,
        available_amount: if subtype == "DEMAND" { amount } else { 0 },
        subtype,
        product_name,
        opened_at,
        last_transaction_date: last,
        maturity_date: maturity,
    }))
}
