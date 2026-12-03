use crate::shared::context::RequestContext;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Operation {
    Withdraw,
    Deposit,
    Balance,
}

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Withdraw => "withdraw",
            Self::Deposit => "deposit",
            Self::Balance => "balance",
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            Self::Withdraw => "ATM_WITHDRAW",
            Self::Deposit => "ATM_DEPOSIT",
            Self::Balance => "ATM_BALANCE",
        }
    }
    pub fn cash(self) -> bool {
        !matches!(self, Self::Balance)
    }
    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Withdraw => "/atm/v1/cash/withdraw",
            Self::Deposit => "/atm/v1/cash/deposit",
            Self::Balance => "/atm/v1/balance",
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct Cash {
    pub idempotency_key: String,
    pub amount: String,
}

#[derive(Serialize, Deserialize)]
pub struct Plan {
    pub ctx: RequestContext,
    pub now: DateTime<FixedOffset>,
    pub terminal_digest: String,
    pub hash: Option<String>,
    pub op: Operation,
    pub cash: Option<Cash>,
    pub atm_withdraw: i64,
    pub atm_withdraw_daily: i64,
}

impl Plan {
    pub fn is_cash(&self) -> bool {
        self.op.cash()
    }
}

#[derive(Serialize, Deserialize)]
pub struct Attempt {
    pub status: u16,
    pub code: String,
    pub body: Value,
    pub replayed: bool,
    pub identity: Option<(String, String, String)>,
}
