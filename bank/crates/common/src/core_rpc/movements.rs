use crate::shared::auth;
use crate::shared::context::RequestContext;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementKind {
    Debit,
    Credit,
    Transfer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MovementReason {
    LoanDisbursement,
    LoanRepayment,
    InsurancePremium,
    InsuranceClaimPayout,
    SavingsContribution,
    SavingsPayout,
    InvestmentDeposit,
    InvestmentWithdrawal,
    PensionContribution,
    PensionPayout,
    ProductFee,
    ProductRefund,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CallerKind {
    ProductService,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementCommand {
    pub ctx: RequestContext,
    pub now: DateTime<FixedOffset>,
    pub kind: MovementKind,
    pub amount: i64,
    pub source_account_no: Option<String>,
    pub target_account_no: Option<String>,
    pub reason: MovementReason,
    pub product_domain: String,
    pub product_ref: String,
    pub idempotency_key: String,
    pub caller_kind: CallerKind,
    pub caller_id: String,
    pub print_content: Option<String>,
}

fn valid_key(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| (32..=126).contains(&b))
}

pub fn validated_scope(domain: &str, caller: &str, key: &str) -> Option<String> {
    let identifier = |s: &str| {
        (1..=32).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    (valid_key(key)
        && identifier(domain)
        && !domain.bytes().any(|b| b.is_ascii_uppercase())
        && identifier(caller))
    .then(|| format!("P:{domain}:{caller}"))
}

impl MovementCommand {
    pub fn valid_payload(&self) -> bool {
        use MovementReason::*;
        let pairing = match self.kind {
            MovementKind::Debit => {
                self.source_account_no.is_some()
                    && self.target_account_no.is_none()
                    && matches!(
                        self.reason,
                        LoanRepayment
                            | InsurancePremium
                            | SavingsContribution
                            | InvestmentDeposit
                            | PensionContribution
                            | ProductFee
                    )
            }
            MovementKind::Credit => {
                self.source_account_no.is_none()
                    && self.target_account_no.is_some()
                    && matches!(
                        self.reason,
                        LoanDisbursement
                            | InsuranceClaimPayout
                            | SavingsPayout
                            | InvestmentWithdrawal
                            | PensionPayout
                            | ProductRefund
                    )
            }
            MovementKind::Transfer => {
                self.source_account_no.is_some()
                    && self.target_account_no.is_some()
                    && matches!(
                        self.reason,
                        LoanRepayment
                            | InsurancePremium
                            | SavingsContribution
                            | InvestmentDeposit
                            | PensionContribution
                            | ProductFee
                            | LoanDisbursement
                            | InsuranceClaimPayout
                            | SavingsPayout
                            | InvestmentWithdrawal
                            | PensionPayout
                            | ProductRefund
                    )
                    && self.source_account_no != self.target_account_no
            }
        };
        pairing
            && (1..=999_999_999_999).contains(&self.amount)
            && valid_key(&self.product_ref)
            && [&self.source_account_no, &self.target_account_no]
                .into_iter()
                .flatten()
                .all(|s| (1..=16).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
            && self
                .print_content
                .as_ref()
                .is_none_or(|s| s.chars().count() <= 20)
    }

    pub fn hash(&self) -> String {
        auth::hex(&Sha256::digest(
            json!([
                self.kind,
                self.amount,
                self.source_account_no,
                self.target_account_no,
                self.reason,
                self.product_domain,
                self.product_ref,
                self.print_content
            ])
            .to_string(),
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MovementStatus {
    Done,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RejectionReason {
    AccountNotFound,
    AccountSubtypeNotAllowed,
    AccountNotActive,
    InsufficientBalance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementRecord {
    pub version: u8,
    pub status: MovementStatus,
    pub rejection_reason: Option<RejectionReason>,
    pub transfer_id: Option<i64>,
    pub kind: MovementKind,
    pub reason: MovementReason,
    pub amount: i64,
    pub source_account_no: Option<String>,
    pub target_account_no: Option<String>,
    pub balances_after: std::collections::BTreeMap<String, i64>,
    pub product_domain: String,
    pub product_ref: String,
    pub idempotency_key: String,
    pub occurred_at: DateTime<FixedOffset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovementResponse {
    pub record: MovementRecord,
    pub replayed: bool,
}

#[derive(Debug)]
pub enum MovementError {
    Invalid,
    Conflict,
    Db(crate::shared::db::DbError),
}
