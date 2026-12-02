use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::fx::Validated;
use crate::shared::api::codes;
use crate::shared::auth;
use crate::shared::context::RequestContext;
use crate::shared::db::{Db, DbError, Session, SqlStmt};
use crate::shared::ledger::{self, Kind, LedgerError, Leg, Movement};
use crate::shared::outbox::{self, Event};
use crate::shared::outcome;
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;

const CHANNEL: &str = "CARD";
pub(super) const REQUEST_TYPE: &str = "CARD_PAYMENT";
const CLAIM: SqlStmt = sql_stmt!("cards.claim_payment", "sql/claim_payment.sql");
const STORED: SqlStmt = sql_stmt!("cards.stored_payment", "sql/stored_payment.sql");
const LOCK_CARD: SqlStmt = sql_stmt!("cards.lock_card", "sql/lock_card.sql");
const INSERT: SqlStmt = sql_stmt!("cards.insert_authorization", "sql/insert_authorization.sql");
const FINISH: SqlStmt = sql_stmt!("cards.finish_payment", "sql/finish_payment.sql");

#[derive(Deserialize, Serialize)]
pub(crate) struct Plan {
    pub(super) ctx: RequestContext,
    pub(crate) now: DateTime<FixedOffset>,
    pub(super) client_id: String,
    pub(super) scope: String,
    pub(super) validated: Validated,
}

impl Plan {
    fn hash(&self) -> String {
        let canonical = json!([
            REQUEST_TYPE,
            self.validated.message.card_no.as_str(),
            self.validated.amount,
            self.validated.message.currency.as_str(),
            self.validated.message.merchant_name.as_str(),
            self.validated.message.mcc.as_str(),
            self.validated.message.country.as_str(),
            self.validated.message.entry_mode.as_str(),
            self.validated.latitude,
            self.validated.longitude,
        ]);
        auth::hex(&Sha256::digest(canonical.to_string()))
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Decline {
    UnknownCard,
    BlockedCard,
    ClosedAccount,
    InsufficientBalance,
}

impl Decline {
    fn bank_result(self) -> (&'static str, &'static str) {
        match self {
            Self::UnknownCard => ("404", "카드를 찾을 수 없습니다"),
            Self::BlockedCard => ("403", "사용 정지된 카드입니다"),
            Self::ClosedAccount => ("403", "계좌 상태 오류"),
            Self::InsufficientBalance => ("405", "잔액 부족"),
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Decision {
    pub(super) krw_amount: u64,
    pub(super) decline: Option<Decline>,
    pub(super) account_no: Option<String>,
}

impl Decision {
    pub(super) fn status(&self) -> StatusCode {
        if self.decline.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        }
    }

    pub(super) fn code(&self) -> &'static str {
        if self.decline.is_some() {
            codes::BANK_REJECTED
        } else {
            codes::SUCCESS
        }
    }

    pub(super) fn bank_result(&self) -> (&'static str, &'static str) {
        self.decline.map_or(("000", ""), Decline::bank_result)
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) enum Attempt {
    Executed(Decision),
    Replay(Decision),
    Conflict,
}

fn previous(s: &mut Session, p: &Plan, key: &str, hash: &str) -> Result<Attempt, DbError> {
    s.rollback()?;
    let saved: Option<(String, String)> = s.query_opt(&STORED, &[&p.scope, &key])?;
    let claimed = outcome::claimed_elsewhere(s, &p.ctx.request_id, &p.scope, key)?;
    match outcome::resolve_stored(claimed, saved, hash) {
        outcome::StoredResolution::Replay(decision) => {
            let decision = serde_json::from_str(&decision)
                .map_err(|e| DbError::Config(format!("stored card decision: {e}")))?;
            Ok(Attempt::Replay(decision))
        }
        outcome::StoredResolution::Conflict => {
            outcome::conflict(
                s,
                &p.ctx,
                p.now,
                REQUEST_TYPE,
                CHANNEL,
                key,
                (None, None),
                None,
            )?;
            Ok(Attempt::Conflict)
        }
    }
}

fn attempt(s: &mut Session, p: &Plan) -> Result<Attempt, DbError> {
    let key = p.validated.message.idempotency_key.as_str();
    let hash = p.hash();
    if let Err(error) = s.execute(
        &CLAIM,
        &[
            &p.ctx.request_id,
            &p.ctx.listener.as_str(),
            &p.scope,
            &key,
            &hash,
            &p.ctx.device_id,
            &p.ctx.ip,
            &p.ctx.region,
            &p.now,
        ],
    ) {
        return if error.ora_code() == Some(1) {
            previous(s, p, key, &hash)
        } else {
            Err(error)
        };
    }

    let krw = p.validated.krw_amount;
    let card: Option<(i64, i64, String)> =
        s.query_opt(&LOCK_CARD, &[&p.validated.message.card_no.as_str()])?;
    let card_id = card.as_ref().map(|card| card.0);
    let mut decision = Decision {
        krw_amount: krw,
        decline: Some(Decline::UnknownCard),
        account_no: None,
    };
    if let Some((_, account_id, card_status)) = card {
        let mut locks = ledger::lock_accounts(s, &[account_id])?;
        let account = locks.get(account_id).expect("card account was locked");
        decision.account_no = Some(account.account_no.clone());
        let amount = krw as i64;
        decision.decline = if card_status != "ACTIVE" {
            Some(Decline::BlockedCard)
        } else if !matches!(account.status.as_str(), "ACTIVE" | "DORMANT") {
            Some(Decline::ClosedAccount)
        } else if account.balance < amount {
            Some(Decline::InsufficientBalance)
        } else {
            ledger::post(
                s,
                &mut locks,
                &Movement {
                    kind: Kind::CardPayment,
                    terminal_id: None,
                    payee_registered: None,
                    request_id: Some(&p.ctx.request_id),
                    ctx: Some(&p.ctx),
                    bank_tran_id: None,
                    amount,
                    channel: CHANNEL,
                    occurred_at: p.now,
                    legs: vec![Leg {
                        customer_initiated: true,
                        account_id,
                        amount: -amount,
                        inout_type: "출금",
                        tran_type: "대체",
                        print_content: Some("카드 결제".into()),
                        counterparty_bank_code: None,
                        counterparty_account_no: None,
                        counterparty_name: Some(
                            p.validated.message.merchant_name.as_str().to_owned(),
                        ),
                        transfer_out: 0,
                    }],
                },
            )
            .map_err(|error| match error {
                LedgerError::Db(db) => db,
                other => DbError::Config(other.to_string()),
            })?;
            None
        };
    }
    finish(s, p, card_id, &decision)?;
    Ok(Attempt::Executed(decision))
}

fn finish(
    s: &mut Session,
    p: &Plan,
    card_id: Option<i64>,
    decision: &Decision,
) -> Result<(), DbError> {
    s.execute(
        &INSERT,
        &[
            &p.ctx.request_id,
            &card_id,
            &p.validated.message.card_no.as_str(),
            &decision.krw_amount,
            &p.validated.message.currency.as_str(),
            &p.validated.amount,
            &p.validated.message.merchant_name.as_str(),
            &p.validated.message.mcc.as_str(),
            &p.validated.message.country.as_str(),
            &p.validated.message.entry_mode.as_str(),
            &p.validated.latitude,
            &p.validated.longitude,
        ],
    )?;
    let approved = decision.decline.is_none();
    let status = if approved { "DONE" } else { "REJECTED" };
    let (bank_code, _) = decision.bank_result();
    let saved = serde_json::to_string(decision)
        .map_err(|e| DbError::Config(format!("card decision: {e}")))?;
    s.execute(
        &FINISH,
        &[
            &status,
            &decision.code(),
            &bank_code,
            &saved,
            &p.ctx.request_id,
        ],
    )?;

    let mut event = Event::for_request(
        &p.ctx,
        if approved {
            "card.authorized"
        } else {
            "card.declined"
        },
        p.now,
        CHANNEL,
        if approved { "approved" } else { "rejected" },
    )
    .codes(decision.code(), Some(bank_code))
    .payload(json!({
        "client_id": p.client_id,
        "idempotency_key": p.validated.message.idempotency_key.as_str(),
        "card_no": p.validated.message.card_no.as_str(),
        "krw_amount": decision.krw_amount,
        "amount": p.validated.message.amount.as_str(),
        "currency": p.validated.message.currency.as_str(),
        "merchant_name": p.validated.message.merchant_name.as_str(),
        "mcc": p.validated.message.mcc.as_str(),
        "country": p.validated.message.country.as_str(),
        "entry_mode": p.validated.message.entry_mode.as_str(),
        "latitude": p.validated.message.latitude,
        "longitude": p.validated.message.longitude,
        "decline_reason": decision.decline,
    }));
    event.account_no.clone_from(&decision.account_no);
    outbox::record(s, &event)?;

    let mut completion = Event::for_request(
        &p.ctx,
        "request.completed",
        p.now,
        CHANNEL,
        if approved { "completed" } else { "rejected" },
    )
    .codes(decision.code(), Some(bank_code))
    .payload(json!({"http_status": decision.status().as_u16(), "request_type": REQUEST_TYPE}));
    completion.account_no.clone_from(&decision.account_no);
    outbox::record(s, &completion)?;
    s.commit()
}

pub(crate) async fn execute(db: &Db, stats: &RequestStats, plan: Plan) -> Result<Attempt, DbError> {
    let plan = Arc::new(plan);
    outcome::run_with_deadlock_retry(db, stats, move |s| attempt(s, &plan)).await
}
