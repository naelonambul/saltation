use chrono::{DateTime, FixedOffset};

use crate::shared::db::{Db, DbError, SqlStmt};
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;

const SELECT_USER: SqlStmt = sql_stmt!("accounts.select_user", "sql/select_user.sql");
const SELECT_ACCOUNTS: SqlStmt = sql_stmt!("accounts.select_accounts", "sql/select_accounts.sql");
const SELECT_BALANCE: SqlStmt = sql_stmt!("accounts.select_balance", "sql/select_balance.sql");

const SELECT_HISTORY_ACCOUNT: SqlStmt = sql_stmt!(
    "accounts.select_history_account",
    "sql/select_history_account.sql"
);
const SELECT_DESC: SqlStmt = sql_stmt!(
    "accounts.select_transactions_desc",
    "sql/select_transactions_desc.sql"
);
const SELECT_ASC: SqlStmt = sql_stmt!(
    "accounts.select_transactions_asc",
    "sql/select_transactions_asc.sql"
);

const PAGE_SIZE: i64 = 25;

type AccountRow = (String, String, String, String, String, i64);

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct AccountSummary {
    pub(crate) fintech_use_num: String,
    pub(crate) account_no: String,
    pub(crate) subtype: String,
    pub(crate) status: String,
    pub(crate) product_name: String,
    pub(crate) id: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct CustomerAccounts {
    pub(crate) user_name: String,
    pub(crate) accounts: Vec<AccountSummary>,
}

pub(crate) async fn read_customer_accounts(
    db: &Db,
    stats: &RequestStats,
    customer_id: i64,
) -> Result<CustomerAccounts, DbError> {
    db.run_in(stats, move |s| {
        let user_name = s.query_row(&SELECT_USER, &[&customer_id])?;
        let rows: Vec<AccountRow> = s.query_all(&SELECT_ACCOUNTS, &[&customer_id])?;
        let accounts = rows
            .into_iter()
            .map(
                |(fintech_use_num, account_no, subtype, status, product_name, id)| AccountSummary {
                    fintech_use_num,
                    account_no,
                    subtype,
                    status,
                    product_name,
                    id,
                },
            )
            .collect();
        Ok(CustomerAccounts {
            user_name,
            accounts,
        })
    })
    .await
}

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

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct AccountBalance {
    pub(crate) account_no: String,
    pub(crate) amount: i64,
    pub(crate) available_amount: i64,
    pub(crate) subtype: String,
    pub(crate) product_name: String,
    pub(crate) opened_at: DateTime<FixedOffset>,
    pub(crate) last_transaction_date: Option<String>,
    pub(crate) maturity_date: Option<String>,
}

pub(crate) async fn read_balance(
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

type HistoryAccountRow = (i64, String, i64, Option<i64>, Option<i64>);

type HistoryRow = (
    i64,
    DateTime<FixedOffset>,
    i64,
    i64,
    String,
    String,
    Option<String>,
);

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum HistoryDirection {
    All,
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum HistoryOrder {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct HistoryRead {
    pub(crate) customer_id: i64,
    pub(crate) fintech_use_num: String,
    pub(crate) from: DateTime<FixedOffset>,
    pub(crate) to: DateTime<FixedOffset>,
    pub(crate) direction: HistoryDirection,
    pub(crate) order: HistoryOrder,
    pub(crate) cursor: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct HistoryPage {
    pub(crate) account_no: String,
    pub(crate) balance: i64,
    pub(crate) transactions: Vec<HistoryTransaction>,
    pub(crate) next_cursor: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct HistoryTransaction {
    pub(crate) occurred_at: DateTime<FixedOffset>,
    pub(crate) amount: i64,
    pub(crate) balance_after: i64,
    pub(crate) inout_type: String,
    pub(crate) tran_type: String,
    pub(crate) print_content: Option<String>,
}

pub(crate) async fn read_history(
    db: &Db,
    stats: &RequestStats,
    read: HistoryRead,
) -> Result<Option<HistoryPage>, DbError> {
    let HistoryRead {
        customer_id,
        fintech_use_num: fin,
        from,
        to,
        direction,
        order,
        cursor,
    } = read;
    let itype = match direction {
        HistoryDirection::All => "A",
        HistoryDirection::Incoming => "I",
        HistoryDirection::Outgoing => "O",
    }
    .to_owned();

    let result: Option<(String, i64, Vec<HistoryRow>)> = db
        .run_in(stats, move |s| {
            let Some(row): Option<HistoryAccountRow> =
                s.query_opt(&SELECT_HISTORY_ACCOUNT, &[&from, &to, &fin, &customer_id])?
            else {
                return Ok(None);
            };
            let (account_id, account_no, balance, first, last) = row;
            let Some((first, last)) = first.zip(last) else {
                return Ok(Some((account_no, balance, Vec::new())));
            };
            let fetch = PAGE_SIZE + 1;
            let (statement, cursor_bound, window_bound) = match order {
                HistoryOrder::Descending => (
                    &SELECT_DESC,
                    cursor.unwrap_or(i64::MAX).min(last.saturating_add(1)),
                    first,
                ),
                HistoryOrder::Ascending => (
                    &SELECT_ASC,
                    cursor.unwrap_or(0).max(first.saturating_sub(1)),
                    last,
                ),
            };
            let rows = s.query_all_prefetched(
                statement,
                &[
                    &account_id,
                    &from,
                    &to,
                    &itype,
                    &itype,
                    &itype,
                    &cursor_bound,
                    &window_bound,
                    &fetch,
                ],
                (fetch + 1) as u32,
            )?;
            Ok(Some((account_no, balance, rows)))
        })
        .await?;
    Ok(result.map(|(account_no, balance, mut rows)| {
        let next_cursor = if rows.len() > PAGE_SIZE as usize {
            rows.truncate(PAGE_SIZE as usize);
            rows.last().map(|row| row.0)
        } else {
            None
        };
        let transactions = rows
            .into_iter()
            .map(
                |(_, occurred_at, amount, balance_after, inout_type, tran_type, print_content)| {
                    HistoryTransaction {
                        occurred_at,
                        amount,
                        balance_after,
                        inout_type,
                        tran_type,
                        print_content,
                    }
                },
            )
            .collect();
        HistoryPage {
            account_no,
            balance,
            transactions,
            next_cursor,
        }
    }))
}
