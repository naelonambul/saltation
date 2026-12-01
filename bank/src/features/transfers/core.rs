use crate::shared::db::{Db, DbError, SqlStmt};
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;

const SELECT_RESULT: SqlStmt = sql_stmt!("transfers.select_result", "sql/select_result.sql");

pub(super) struct StoredTransferResult {
    pub(super) response_json: Option<String>,
}

pub(super) struct TransferResultLookup {
    pub(super) org_bank_tran_id: String,
    pub(super) stored: Option<StoredTransferResult>,
}

pub(super) async fn read_results(
    db: &Db,
    stats: &RequestStats,
    customer_id: i64,
    org_bank_tran_ids: Vec<String>,
) -> Result<Vec<TransferResultLookup>, DbError> {
    let scope = format!("C:{customer_id}");
    db.run_in(stats, move |s| {
        let mut lookups = Vec::with_capacity(org_bank_tran_ids.len());
        for org_bank_tran_id in org_bank_tran_ids {
            let row: Option<(String, String, Option<String>)> =
                s.query_opt(&SELECT_RESULT, &[&scope, &org_bank_tran_id])?;
            lookups.push(TransferResultLookup {
                org_bank_tran_id,
                stored: row.map(|(_, _, response_json)| StoredTransferResult { response_json }),
            });
        }
        Ok(lookups)
    })
    .await
}
