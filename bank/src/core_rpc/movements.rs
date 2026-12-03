use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::shared::api::codes;
use crate::shared::auth;
use crate::shared::context::RequestContext;
use crate::shared::db::{Db, DbError, Session, SqlStmt};
use crate::shared::ledger::{self, Kind, Leg, Movement};
use crate::shared::outbox::{self, Event};
use crate::shared::outcome;
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;

const CLAIM: SqlStmt = sql_stmt!("movements.claim", "sql/claim_movement.sql");
const STORED: SqlStmt = sql_stmt!("movements.stored", "sql/stored_movement.sql");
const ACCOUNT: SqlStmt = sql_stmt!("movements.account", "sql/movement_account.sql");
const FINISH: SqlStmt = sql_stmt!("movements.finish", "sql/finish_movement.sql");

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
    fn valid_payload(&self) -> bool {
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

    fn hash(&self) -> String {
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
pub enum MovementError {
    Invalid,
    Conflict,
    Db(DbError),
}

fn parse(saved: &str) -> Result<MovementRecord, DbError> {
    serde_json::from_str(saved).map_err(|e| DbError::Config(format!("stored movement: {e}")))
}

pub async fn lookup(
    db: &Db,
    stats: &RequestStats,
    scope: String,
    key: String,
) -> Result<Option<MovementRecord>, DbError> {
    db.run_in(stats, move |s| {
        let row: Option<(String, String)> = s.query_opt(&STORED, &[&scope, &key])?;
        row.map(|(_, saved)| parse(&saved)).transpose()
    })
    .await
}

pub async fn execute(
    db: &Db,
    stats: &RequestStats,
    command: MovementCommand,
) -> Result<MovementResponse, MovementError> {
    let scope = validated_scope(
        &command.product_domain,
        &command.caller_id,
        &command.idempotency_key,
    )
    .filter(|_| command.valid_payload())
    .ok_or(MovementError::Invalid)?;
    outcome::run_with_deadlock_retry(db, stats, move |s| attempt(s, &command, &scope))
        .await
        .map_err(MovementError::Db)?
        .ok_or(MovementError::Conflict)
}

fn attempt(
    s: &mut Session,
    c: &MovementCommand,
    scope: &str,
) -> Result<Option<MovementResponse>, DbError> {
    let hash = c.hash();
    if let Err(error) = s.execute(
        &CLAIM,
        &[
            &c.ctx.request_id,
            &c.ctx.listener.as_str(),
            &scope,
            &c.idempotency_key,
            &hash,
            &c.ctx.device_id,
            &c.ctx.ip,
            &c.ctx.region,
            &c.now,
        ],
    ) {
        if error.ora_code() != Some(1) {
            return Err(error);
        }
        s.rollback()?;
        let claimed = outcome::claimed_elsewhere(s, &c.ctx.request_id, scope, &c.idempotency_key)?;
        let row: Option<(String, String)> = s.query_opt(&STORED, &[&scope, &c.idempotency_key])?;
        return match outcome::resolve_stored(claimed, row, &hash) {
            outcome::StoredResolution::Replay(saved) => Ok(Some(MovementResponse {
                record: parse(&saved)?,
                replayed: true,
            })),
            outcome::StoredResolution::Conflict => Ok(None),
        };
    }
    let mut record = MovementRecord {
        version: 1,
        status: MovementStatus::Done,
        rejection_reason: None,
        transfer_id: None,
        kind: c.kind,
        reason: c.reason,
        amount: c.amount,
        source_account_no: c.source_account_no.clone(),
        target_account_no: c.target_account_no.clone(),
        balances_after: Default::default(),
        product_domain: c.product_domain.clone(),
        product_ref: c.product_ref.clone(),
        idempotency_key: c.idempotency_key.clone(),
        occurred_at: c.now,
    };
    let mut legs = Vec::new();
    for (account, amount) in [
        (&c.source_account_no, -c.amount),
        (&c.target_account_no, c.amount),
    ] {
        let Some(number) = account else { continue };
        let Some(id) = s.query_opt::<i64>(&ACCOUNT, &[number])? else {
            record.rejection_reason = Some(RejectionReason::AccountNotFound);
            continue;
        };
        legs.push(Leg {
            account_id: id,
            amount,
            customer_initiated: false,
            inout_type: if amount < 0 { "출금" } else { "입금" },
            tran_type: "대체",
            print_content: c.print_content.clone(),
            counterparty_bank_code: None,
            counterparty_account_no: None,
            counterparty_name: None,
            transfer_out: 0,
        });
    }
    let ids: Vec<_> = legs.iter().map(|leg| leg.account_id).collect();
    let mut locks = ledger::lock_accounts(s, &ids)?;
    for leg in &legs {
        let account = locks.get(leg.account_id).expect("locked account");
        record
            .balances_after
            .insert(account.account_no.clone(), account.balance);
        if account.status != "ACTIVE"
            && record.rejection_reason != Some(RejectionReason::AccountNotFound)
        {
            record.rejection_reason = Some(RejectionReason::AccountNotActive);
        }
        if account.balance < -leg.amount {
            record
                .rejection_reason
                .get_or_insert(RejectionReason::InsufficientBalance);
        }
    }
    if record.rejection_reason.is_none() {
        let posted = ledger::post(
            s,
            &mut locks,
            &Movement {
                kind: match c.kind {
                    MovementKind::Debit => Kind::ProductDebit,
                    MovementKind::Credit => Kind::ProductCredit,
                    MovementKind::Transfer => Kind::ProductTransfer,
                },
                terminal_id: None,
                payee_registered: None,
                request_id: Some(&c.ctx.request_id),
                ctx: Some(&c.ctx),
                bank_tran_id: None,
                amount: c.amount,
                channel: "PRODUCT",
                occurred_at: c.now,
                legs,
            },
        )
        .map_err(|e| match e {
            ledger::LedgerError::Db(db) => db,
            other => DbError::Config(other.to_string()),
        })?;
        record.transfer_id = Some(posted.transfer_id);
        for (id, balance) in posted.balances_after {
            record.balances_after.insert(
                locks.get(id).expect("posted account").account_no.clone(),
                balance,
            );
        }
    } else {
        record.status = MovementStatus::Rejected;
    }
    let (status, code, bank_code, result) = match record.status {
        MovementStatus::Done => ("DONE", codes::SUCCESS, "000", "completed"),
        MovementStatus::Rejected => ("REJECTED", codes::BANK_REJECTED, "400", "rejected"),
    };
    let payload = json!(record);
    s.execute(
        &FINISH,
        &[
            &status,
            &code,
            &bank_code,
            &payload.to_string(),
            &c.ctx.request_id,
        ],
    )?;
    outbox::record(
        s,
        &Event::for_request(&c.ctx, "product.movement", c.now, "PRODUCT", result)
            .codes(code, Some(bank_code))
            .payload(payload),
    )?;
    outbox::record(
        s,
        &Event::for_request(&c.ctx, "request.completed", c.now, "PRODUCT", result)
            .codes(code, Some(bank_code))
            .payload(json!({"request_type":"PRODUCT_MOVEMENT","http_status":200})),
    )?;
    s.commit()?;
    Ok(Some(MovementResponse {
        record,
        replayed: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command() -> MovementCommand {
        serde_json::from_value(json!({
            "ctx":{"request_id":"sample","listener":"PUBLIC","human":false},
            "now":"2026-01-01T00:00:00+09:00","kind":"credit","amount":10,
            "target_account_no":"123","reason":"LOAN_DISBURSEMENT","product_domain":"loans",
            "product_ref":"contract","idempotency_key":"key","caller_kind":"PRODUCT_SERVICE",
            "caller_id":"Loans-1"
        }))
        .unwrap()
    }

    #[test]
    fn rejects_non_digit_account_number() {
        let mut c = command();
        c.target_account_no = Some("ACCT1234".into());
        assert!(!c.valid_payload());
    }

    #[test]
    fn reason_matrix() {
        use MovementKind::*;
        use MovementReason::*;
        for (reason, single) in [
            (LoanRepayment, Debit),
            (InsurancePremium, Debit),
            (SavingsContribution, Debit),
            (InvestmentDeposit, Debit),
            (PensionContribution, Debit),
            (ProductFee, Debit),
            (LoanDisbursement, Credit),
            (InsuranceClaimPayout, Credit),
            (SavingsPayout, Credit),
            (InvestmentWithdrawal, Credit),
            (PensionPayout, Credit),
            (ProductRefund, Credit),
        ] {
            for kind in [Debit, Credit, Transfer] {
                let mut c = command();
                c.kind = kind;
                c.reason = reason;
                c.source_account_no = (kind != Credit).then(|| "111".into());
                c.target_account_no = (kind != Debit).then(|| "222".into());
                assert_eq!(
                    c.valid_payload(),
                    kind == Transfer || kind == single,
                    "{kind:?} {reason:?}"
                );
            }
        }
    }

    #[test]
    fn validates_pairing_and_authorization() {
        let mut c = command();
        assert!(c.valid_payload());
        c.reason = MovementReason::InsurancePremium;
        assert!(!c.valid_payload());
        c.kind = MovementKind::Debit;
        assert!(!c.valid_payload());
        c.source_account_no = c.target_account_no.take();
        assert!(c.valid_payload());
        c.kind = MovementKind::Transfer;
        c.target_account_no = c.source_account_no.clone();
        assert!(!c.valid_payload());
        c.target_account_no = Some("456".into());
        assert!(c.valid_payload());
        for amount in [0, -1, 1_000_000_000_000] {
            c.amount = amount;
            assert!(!c.valid_payload());
        }
        assert!(serde_json::from_value::<CallerKind>(json!("CUSTOMER")).is_err());
    }

    #[test]
    fn derives_scope_from_validated_identity() {
        assert_eq!(
            validated_scope("loans", "Loans-1", "!").as_deref(),
            Some("P:loans:Loans-1")
        );
        for (domain, caller, key) in [
            ("Loans", "id", "key"),
            ("x", "a:b", "key"),
            ("x", "id", "\n"),
        ] {
            assert!(validated_scope(domain, caller, key).is_none());
        }
    }

    #[test]
    fn hashes_only_semantic_fields() {
        let mut c = command();
        let hash = c.hash();
        c.ctx.request_id = "retry".into();
        c.now += chrono::Duration::seconds(1);
        assert_eq!(hash, c.hash());
        c.print_content = Some("memo".into());
        assert_ne!(hash, c.hash());
    }
}
