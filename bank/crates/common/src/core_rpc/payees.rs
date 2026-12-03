use crate::shared::context::RequestContext;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
type PayeeRow = (i64, String, String, String, String, Option<String>, String);
#[derive(Serialize, Deserialize)]
pub struct PayeeRecord {
    pub id: i64,
    pub bank_code: String,
    pub bank_name: String,
    pub account_num: String,
    pub holder_name: String,
    pub alias: Option<String>,
    pub registered_dtime: String,
}

impl PayeeRecord {
    pub fn from_row(row: PayeeRow) -> Self {
        let (id, bank_code, bank_name, account_num, holder_name, alias, registered_dtime) = row;
        Self {
            id,
            bank_code,
            bank_name,
            account_num,
            holder_name,
            alias,
            registered_dtime,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct RegisterPayeeCommand {
    pub customer_id: i64,
    pub customer_no: String,
    pub session_id: String,
    pub bank_code: String,
    pub account_num: String,
    pub alias: Option<String>,
    pub ctx: RequestContext,
    pub now: DateTime<FixedOffset>,
}

#[derive(Serialize, Deserialize)]
pub struct DeletePayeeCommand {
    pub customer_id: i64,
    pub customer_no: String,
    pub session_id: String,
    pub payee_id: i64,
    pub ctx: RequestContext,
    pub now: DateTime<FixedOffset>,
}

#[derive(Serialize, Deserialize)]
pub enum RecipientRejection {
    InvalidState,
    NotFound,
}

#[derive(Serialize, Deserialize)]
pub enum RegisterPayeeOutcome {
    Registered(PayeeRecord),
    Rejected(RecipientRejection),
    Duplicate,
}
