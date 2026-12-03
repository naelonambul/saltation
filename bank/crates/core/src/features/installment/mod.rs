use crate::shared::{
    db::{Db, SqlStmt},
    rollover::{JobFuture, RolloverJob},
};
use chrono::{DateTime, FixedOffset, NaiveDate};
const OVERDUE: SqlStmt = crate::sql_stmt!("installment.overdue", "sql/overdue.sql");
pub struct InstallmentOverdueJob;
impl RolloverJob for InstallmentOverdueJob {
    fn name(&self) -> &'static str {
        "installment_overdue"
    }
    fn run<'a>(&'a self, db: &'a Db, date: NaiveDate, _at: DateTime<FixedOffset>) -> JobFuture<'a> {
        Box::pin(async move {
            db.run(move |s| {
                s.execute(&OVERDUE, &[&date])?;
                s.commit()
            })
            .await
        })
    }
}
