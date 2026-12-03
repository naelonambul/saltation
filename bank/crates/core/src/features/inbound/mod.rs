pub mod core;
use crate::shared::{api::fields, auth};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[derive(Clone, Deserialize, Serialize)]
pub struct DepositItem {
    tran_no: String,
    bank_tran_id: String,
    fintech_use_num: String,
    print_content: String,
    tran_amt: String,
    req_client_name: String,
    transfer_purpose: String,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct DepositRequest {
    cntr_account_type: String,
    cntr_account_num: String,
    wd_print_content: String,
    name_check_option: String,
    tran_dtime: String,
    req_cnt: String,
    req_list: Vec<DepositItem>,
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
