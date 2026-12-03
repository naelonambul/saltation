use chrono::{DateTime, FixedOffset};
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AccountSummary {
    pub fintech_use_num: String,
    pub account_no: String,
    pub subtype: String,
    pub status: String,
    pub product_name: String,
    pub id: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CustomerAccounts {
    pub user_name: String,
    pub accounts: Vec<AccountSummary>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AccountBalance {
    pub account_no: String,
    pub amount: i64,
    pub available_amount: i64,
    pub subtype: String,
    pub product_name: String,
    pub opened_at: DateTime<FixedOffset>,
    pub last_transaction_date: Option<String>,
    pub maturity_date: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum HistoryDirection {
    All,
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum HistoryOrder {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HistoryRead {
    pub customer_id: i64,
    pub fintech_use_num: String,
    pub from: DateTime<FixedOffset>,
    pub to: DateTime<FixedOffset>,
    pub direction: HistoryDirection,
    pub order: HistoryOrder,
    pub cursor: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HistoryPage {
    pub account_no: String,
    pub balance: i64,
    pub transactions: Vec<HistoryTransaction>,
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HistoryTransaction {
    pub occurred_at: DateTime<FixedOffset>,
    pub amount: i64,
    pub balance_after: i64,
    pub inout_type: String,
    pub tran_type: String,
    pub print_content: Option<String>,
}
