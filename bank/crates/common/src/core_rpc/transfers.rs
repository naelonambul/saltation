use crate::shared::context::RequestContext;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
pub const MAX_AMOUNT: i64 = 999_999_999_999;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TransferRejectionReason {
    SenderNotFound,
    ReceiverNotFound,
    SameAccount,
    AccountNotEligible,
    DailyLimitExceeded,
    InsufficientBalance,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferCompleted {
    pub bank_tran_id: String,
    pub occurred_at: DateTime<FixedOffset>,
    pub fintech_use_num: String,
    pub tran_amt: i64,
    pub tran_amt_width: usize,
    pub sender_account_no: String,
    pub wd_print_content: String,
    pub wd_limit_remain_amt: i64,
    pub recv_bank_code: String,
    pub recv_bank_name: String,
    pub recv_account_num: String,
    pub dps_print_content: String,
    pub recv_holder_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferRejected {
    pub bank_tran_id: String,
    pub occurred_at: DateTime<FixedOffset>,
    pub fintech_use_num: String,
    pub tran_amt: i64,
    pub tran_amt_width: usize,
    pub account_no: Option<String>,
    pub reason: TransferRejectionReason,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TransferStoredOutcome {
    Completed(TransferCompleted),
    Rejected(TransferRejected),
}

#[derive(Serialize, Deserialize)]
pub struct TransferResultRecord {
    pub org_bank_tran_id: String,
    pub outcome: Option<TransferStoredOutcome>,
}

#[derive(Serialize, Deserialize)]
pub struct TransferCommand {
    pub bank_tran_id: String,
    pub fintech_use_num: String,
    pub tran_amt_width: usize,
    pub wd_print_content: String,
    pub dps_print_content: String,
    pub recv_client_bank_code: String,
    pub recv_client_account_num: String,
    pub amount: i64,
    pub daily_limit: i64,
    pub hash: String,
    pub customer_id: i64,
    pub customer_no: String,
    pub session_id: String,
    pub ctx: RequestContext,
    pub now: DateTime<FixedOffset>,
}

#[derive(Serialize, Deserialize)]
pub enum TransferAttempt {
    Done(TransferStoredOutcome),
    Replayed(TransferStoredOutcome),
    Conflict,
}
