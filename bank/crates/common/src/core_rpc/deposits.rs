use crate::shared::api::codes;
use crate::shared::context::RequestContext;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
pub const ENDPOINT: &str = "/v2.0/ext/deposits";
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
    Close {
        id: i64,
    },
}

impl Plan {
    pub fn request_type(&self) -> &'static str {
        match self.operation {
            Operation::Open { .. } => "TERM_OPEN",
            Operation::Close { .. } => "TERM_CLOSE",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepositDetail {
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
    pub close_type: Option<String>,
    pub closed_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DepositRejectionReason {
    OpeningTargetMissing,
    DepositMissing,
    IneligibleFundingAccount,
    OpeningAmountOutOfRange,
    InsufficientFunds,
    DepositClosed,
    EarlyCloseUnavailable,
    LinkedAccountClosed,
}

impl DepositRejectionReason {
    pub fn rsp_code(&self) -> &'static str {
        match self {
            Self::OpeningTargetMissing | Self::DepositMissing => codes::NOT_FOUND,
            _ => codes::BANK_REJECTED,
        }
    }

    pub fn bank_code(&self) -> &'static str {
        match self {
            Self::OpeningTargetMissing | Self::DepositMissing => "404",
            Self::InsufficientFunds => "405",
            Self::IneligibleFundingAccount | Self::DepositClosed | Self::LinkedAccountClosed => {
                "403"
            }
            Self::OpeningAmountOutOfRange | Self::EarlyCloseUnavailable => "407",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DepositStoredOutcome {
    Completed {
        detail: Box<DepositDetail>,
        occurred_at: DateTime<FixedOffset>,
    },
    Rejected {
        account_no: Option<String>,
        reason: DepositRejectionReason,
        occurred_at: DateTime<FixedOffset>,
    },
}

#[derive(Serialize, Deserialize)]
pub enum Attempt {
    Done(DepositStoredOutcome),
    Replayed(DepositStoredOutcome),
    Conflict,
}

#[derive(Serialize, Deserialize)]
pub struct Identity {
    pub term_account_no: String,
    pub linked_account_no: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductCatalogItem {
    pub product_id: i64,
    pub product_type: String,
    pub product_name: String,
    pub terms_id: i64,
    pub term_months: Option<i64>,
    pub min_amount: i64,
    pub max_amount: i64,
    pub early_close: String,
}
