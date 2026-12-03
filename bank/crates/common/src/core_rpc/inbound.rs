use crate::shared::context::RequestContext;
use crate::shared::{api::fields, auth};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
#[derive(Clone, Deserialize, Serialize)]
pub struct DepositItem {
    pub tran_no: String,
    pub bank_tran_id: String,
    pub fintech_use_num: String,
    pub print_content: String,
    pub tran_amt: String,
    pub req_client_name: String,
    pub transfer_purpose: String,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct DepositRequest {
    pub cntr_account_type: String,
    pub cntr_account_num: String,
    pub wd_print_content: String,
    pub name_check_option: String,
    pub tran_dtime: String,
    pub req_cnt: String,
    pub req_list: Vec<DepositItem>,
}
impl DepositRequest {
    pub fn amount(&self) -> Option<i64> {
        let i = self.req_list.first()?;
        let digits = |s: &str, max: usize| {
            !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
        };
        if self.cntr_account_type != "N"
            || self.name_check_option != "off"
            || self.req_cnt != "1"
            || self.req_list.len() != 1
            || i.tran_no != "1"
            || i.transfer_purpose != "TR"
            || !digits(&self.cntr_account_num, 16)
            || self.wd_print_content.chars().count() > 20
            || self.tran_dtime.len() != 14
            || !digits(&self.tran_dtime, 14)
            || !fields::valid_bank_tran_id(&i.bank_tran_id)
            || i.fintech_use_num.chars().count() != 24
            || i.print_content.chars().count() > 20
            || i.req_client_name.chars().count() > 20
            || !digits(&i.tran_amt, 12)
        {
            return None;
        }
        i.tran_amt
            .parse::<i64>()
            .ok()
            .filter(|a| (1..=999_999_999_999).contains(a))
    }
    pub fn hash(&self) -> String {
        auth::hex(&Sha256::digest(
            serde_json::to_vec(self).expect("request serialization"),
        ))
    }
}
pub const ENDPOINT: &str = "/v2.0/transfer/deposit/fin_num";

#[derive(Serialize, Deserialize)]
pub struct Plan {
    pub req: DepositRequest,
    pub amount: i64,
    pub hash: String,
    pub scope: String,
    pub institution_code: String,
    pub ctx: RequestContext,
    pub now: chrono::DateTime<chrono::FixedOffset>,
}

#[derive(Serialize, Deserialize)]
pub enum Attempt {
    Done { success: bool, body: Value },
    Stored(String, String, Option<String>),
    Conflict,
    InvalidSender,
}
