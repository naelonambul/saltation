use crate::shared::{
    db::{Db, SqlStmt},
    rollover::{JobFuture, RolloverJob},
};
use chrono::{DateTime, FixedOffset, NaiveDate};
const MISSED: SqlStmt = crate::sql_stmt!("savings.missed", "sql/missed.sql");
pub struct SavingsMissedJob;
impl RolloverJob for SavingsMissedJob {
    fn name(&self) -> &'static str {
        "savings_missed"
    }
    fn run<'a>(&'a self, db: &'a Db, date: NaiveDate, _at: DateTime<FixedOffset>) -> JobFuture<'a> {
        Box::pin(async move {
            db.run(move |s| {
                s.execute(&MISSED, &[&date])?;
                s.commit()
            })
            .await
        })
    }
}
