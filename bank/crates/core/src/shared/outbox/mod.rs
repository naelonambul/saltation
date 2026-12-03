use crate::{
    shared::db::{Db, DbError, SqlStmt},
    sql_stmt,
};
pub use bank_common::shared::outbox::*;
const SELECT_BACKLOG: SqlStmt = sql_stmt!("outbox.select_backlog", "sql/select_backlog.sql");
/// Undelivered event count and the oldest event's age in seconds (spec F-36a).
pub async fn backlog(db: &Db) -> Result<(i64, f64), DbError> {
    db.run(|s| s.query_row(&SELECT_BACKLOG, &[])).await
}
