use crate::{
    shared::{
        api::fields::BANK_CODE,
        auth,
        db::{Db, DbError, SqlStmt},
        ledger::{self, Kind, LedgerError, Leg, Movement},
        telemetry::RequestStats,
    },
    sql_stmt,
};
pub use bank_common::core_rpc::internal::*;
const SELECT_CUSTOMER_ID: SqlStmt =
    sql_stmt!("internal.select_customer_id", "sql/select_customer_id.sql");
const INSERT_ACCOUNT: SqlStmt = sql_stmt!("internal.insert_account", "sql/insert_account.sql");
const INSERT_STATUS: SqlStmt = sql_stmt!(
    "internal.insert_status_history",
    "sql/insert_status_history.sql"
);
const INSERT_FINTECH: SqlStmt = sql_stmt!("internal.insert_fintech", "sql/insert_fintech.sql");
const INSERT_ATM_CREDENTIAL: SqlStmt = sql_stmt!(
    "internal.insert_atm_credential",
    "sql/insert_atm_credential.sql"
);
/// Open Banking fintech_use_num, AN(24): bank code plus the zero-padded account ID.
fn fintech_use_num(account_id: i64) -> String {
    format!("{BANK_CODE}{account_id:021}")
}
pub async fn seed_accounts(
    db: &Db,
    stats: &RequestStats,
    command: SeedAccounts,
) -> Result<Vec<SeededAccount>, DbError> {
    let SeedAccounts { now, accounts, .. } = command;
    db.run_in(stats, move |s| {
        let mut out = Vec::with_capacity(accounts.len());
        for a in &accounts {
            let customer_id: i64 = s.query_row(&SELECT_CUSTOMER_ID, &[&a.customer_no])?;
            let account_id =
                s.insert_returning_id(&INSERT_ACCOUNT, &[&a.account_no, &customer_id, &now])?;
            s.execute(&INSERT_ATM_CREDENTIAL, &[&a.account_no, &a.pin_hash])?;
            let fin = fintech_use_num(account_id);
            s.execute(
                &INSERT_FINTECH,
                &[&fin, &account_id, &auth::user_seq_no(customer_id)],
            )?;
            s.execute(&INSERT_STATUS, &[&account_id, &now])?;
            if a.opening_balance > 0 {
                let mut locks = ledger::lock_accounts(s, &[account_id])?;
                let movement = Movement {
                    terminal_id: None,
                    kind: Kind::Inbound,
                    payee_registered: None,
                    request_id: None,
                    ctx: None,
                    bank_tran_id: None,
                    amount: a.opening_balance,
                    channel: "SYSTEM",
                    occurred_at: now,
                    legs: vec![Leg {
                        account_id,
                        customer_initiated: false,
                        amount: a.opening_balance,
                        inout_type: "입금",
                        tran_type: "대체",
                        print_content: Some("개설입금".into()),
                        counterparty_bank_code: None,
                        counterparty_account_no: None,
                        counterparty_name: Some("살테이션 초기화".into()),
                        transfer_out: 0,
                    }],
                };
                ledger::post(s, &mut locks, &movement).map_err(|e| match e {
                    LedgerError::Db(e) => e,
                    other => DbError::Config(other.to_string()),
                })?;
            }
            out.push(SeededAccount {
                account_no: a.account_no.clone(),
                fintech_use_num: fin,
            });
        }
        s.commit()?;
        Ok(out)
    })
    .await
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fintech_use_num_is_24_characters() {
        assert_eq!(fintech_use_num(7), "998000000000000000000007");
        assert_eq!(fintech_use_num(7).len(), 24);
    }
}
