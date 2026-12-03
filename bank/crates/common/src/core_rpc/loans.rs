use crate::shared::api::codes;
use crate::shared::context::RequestContext;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
pub const ENDPOINT: &str = "/v2.0/ext/loans";
#[derive(Serialize, Deserialize)]
pub struct Plan {
    pub ctx: RequestContext,
    pub now: DateTime<FixedOffset>,
    pub customer: i64,
    pub customer_no: String,
    pub session: String,
    pub key: String,
    pub hash: String,
    pub operation: Operation,
}

#[derive(Serialize, Deserialize)]
pub enum Operation {
    Open {
        fin: String,
        terms: i64,
        amount: i64,
    },
    Repay {
        id: i64,
        amount: i64,
    },
}

impl Plan {
    pub fn request_type(&self) -> &'static str {
        match self.operation {
            Operation::Open { .. } => "LOAN_TAKE",
            Operation::Repay { .. } => "LOAN_REPAY",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoanDetail {
    pub id: i64,
    pub fintech_use_num: String,
    pub account_no: String,
    pub product_name: String,
    pub principal: i64,
    pub balance: i64,
    pub opened_date: String,
    pub maturity_date: String,
    pub status: String,
    pub linked_fintech_use_num: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum LoanRejectionReason {
    OpeningTargetMissing,
    LoanMissing,
    IneligibleFundingAccount,
    OpeningAmountOutOfRange,
    InsufficientFunds,
    RepaymentAccountClosed,
    RepaymentExceedsBalance,
}

impl LoanRejectionReason {
    pub fn rsp_code(&self) -> &'static str {
        match self {
            Self::OpeningTargetMissing | Self::LoanMissing => codes::NOT_FOUND,
            _ => codes::BANK_REJECTED,
        }
    }

    pub fn bank_code(&self) -> &'static str {
        match self {
            Self::OpeningTargetMissing | Self::LoanMissing => "404",
            Self::InsufficientFunds => "405",
            Self::IneligibleFundingAccount | Self::RepaymentAccountClosed => "403",
            Self::OpeningAmountOutOfRange => "407",
            Self::RepaymentExceedsBalance => "408",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum LoanStoredOutcome {
    Completed {
        detail: LoanDetail,
        occurred_at: DateTime<FixedOffset>,
    },
    Rejected {
        account_no: Option<String>,
        reason: LoanRejectionReason,
        occurred_at: DateTime<FixedOffset>,
    },
}

#[derive(Serialize, Deserialize)]
pub enum Attempt {
    Done(LoanStoredOutcome),
    Replayed(LoanStoredOutcome),
    Conflict,
}
