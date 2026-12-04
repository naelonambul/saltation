use crate::shared::api::codes;
use crate::shared::db::{Db, DbError, Session, SqlStmt};
use crate::shared::ledger::{self, Kind, Leg, Movement};
use crate::shared::outbox::{self, Event};
use crate::shared::outcome;
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;
pub use bank_common::core_rpc::movements::*;
use serde_json::json;

const CLAIM: SqlStmt = sql_stmt!("movements.claim", "sql/claim_movement.sql");
const STORED: SqlStmt = sql_stmt!("movements.stored", "sql/stored_movement.sql");
const ACCOUNT: SqlStmt = sql_stmt!("movements.account", "sql/movement_account.sql");
const FINISH: SqlStmt = sql_stmt!("movements.finish", "sql/finish_movement.sql");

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

fn preferred_rejection(
    left: Option<RejectionReason>,
    right: Option<RejectionReason>,
) -> Option<RejectionReason> {
    [left, right]
        .into_iter()
        .flatten()
        .min_by_key(|reason| match reason {
            RejectionReason::AccountNotFound => 0,
            RejectionReason::AccountSubtypeNotAllowed => 1,
            RejectionReason::AccountNotActive => 2,
            RejectionReason::InsufficientBalance => 3,
        })
}

fn account_rejection(
    subtype: &str,
    status: &str,
    balance: i64,
    amount: i64,
) -> Option<RejectionReason> {
    if subtype != "DEMAND" {
        Some(RejectionReason::AccountSubtypeNotAllowed)
    } else if status != "ACTIVE" {
        Some(RejectionReason::AccountNotActive)
    } else if balance < -amount {
        Some(RejectionReason::InsufficientBalance)
    } else {
        None
    }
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
        record.rejection_reason = preferred_rejection(
            record.rejection_reason,
            account_rejection(
                &account.subtype,
                &account.status,
                account.balance,
                leg.amount,
            ),
        );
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

    #[test]
    fn rejection_precedence_is_independent_of_leg_order() {
        use RejectionReason::*;
        let reasons = [
            AccountNotFound,
            AccountSubtypeNotAllowed,
            AccountNotActive,
            InsufficientBalance,
        ];
        for (i, left) in reasons.iter().enumerate() {
            assert_eq!(preferred_rejection(Some(*left), None), Some(*left));
            for (j, right) in reasons.iter().enumerate() {
                assert_eq!(
                    preferred_rejection(Some(*left), Some(*right)),
                    Some(reasons[i.min(j)])
                );
            }
        }
        assert_eq!(preferred_rejection(None, None), None);
    }

    #[test]
    fn only_active_demand_legs_are_eligible() {
        use RejectionReason::*;
        for amount in [-10, 10] {
            for subtype in ["TERM", "LOAN", "", "demand"] {
                for status in ["ACTIVE", "INACTIVE"] {
                    assert_eq!(
                        account_rejection(subtype, status, 0, amount),
                        Some(AccountSubtypeNotAllowed)
                    );
                }
            }
            assert_eq!(
                account_rejection("DEMAND", "INACTIVE", 0, amount),
                Some(AccountNotActive)
            );
            assert_eq!(account_rejection("DEMAND", "ACTIVE", 10, amount), None);
        }
        assert_eq!(
            account_rejection("DEMAND", "ACTIVE", 0, -10),
            Some(InsufficientBalance)
        );
        assert_eq!(account_rejection("DEMAND", "ACTIVE", 0, 10), None);
    }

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
