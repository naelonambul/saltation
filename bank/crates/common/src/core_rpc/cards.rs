use crate::shared::context::RequestContext;
use crate::shared::{api::codes, auth};
use axum::http::StatusCode;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
pub const REQUEST_TYPE: &str = "CARD_PAYMENT";
#[derive(Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct CardFields {
    pub idempotency_key: String,
    pub card_no: String,
    pub amount: String,
    pub currency: String,
    pub merchant_name: String,
    pub mcc: String,
    pub country: String,
    pub entry_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<String>,
}

#[derive(Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Validated {
    pub message: CardFields,
    pub amount: u64,
    pub krw_amount: u64,
    /// Millionths of a degree, preserving exact decimal precision.
    pub latitude: Option<i64>,
    pub longitude: Option<i64>,
}

#[derive(Deserialize, Serialize)]
pub struct Plan {
    pub ctx: RequestContext,
    pub now: DateTime<FixedOffset>,
    pub client_id: String,
    pub scope: String,
    pub validated: Validated,
}

impl Plan {
    pub fn hash(&self) -> String {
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
pub enum Decline {
    UnknownCard,
    BlockedCard,
    ClosedAccount,
    InsufficientBalance,
}

impl Decline {
    pub fn bank_result(self) -> (&'static str, &'static str) {
        match self {
            Self::UnknownCard => ("404", "카드를 찾을 수 없습니다"),
            Self::BlockedCard => ("403", "사용 정지된 카드입니다"),
            Self::ClosedAccount => ("403", "계좌 상태 오류"),
            Self::InsufficientBalance => ("405", "잔액 부족"),
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct Decision {
    pub krw_amount: u64,
    pub decline: Option<Decline>,
    pub account_no: Option<String>,
}

impl Decision {
    pub fn status(&self) -> StatusCode {
        if self.decline.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        }
    }

    pub fn code(&self) -> &'static str {
        if self.decline.is_some() {
            codes::BANK_REJECTED
        } else {
            codes::SUCCESS
        }
    }

    pub fn bank_result(&self) -> (&'static str, &'static str) {
        self.decline.map_or(("000", ""), Decline::bank_result)
    }
}

#[derive(Deserialize, Serialize)]
pub enum Attempt {
    Executed(Decision),
    Replay(Decision),
    Conflict,
}
