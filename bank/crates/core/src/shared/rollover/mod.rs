//! Ordered, restartable daily jobs, run under the clock's exclusive barrier.

use std::sync::Arc;

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde_json::json;

use crate::shared::db::{Db, DbError, Session, SqlStmt};
use crate::shared::outbox::{self, Event};
use crate::sql_stmt;

const FINISH: SqlStmt = sql_stmt!("rollover.finish", "sql/finish.sql");
pub use bank_common::shared::rollover::{JobFuture, last_instant};
pub trait RolloverJob: Send + Sync {
    fn name(&self) -> &'static str;
    fn run<'a>(&'a self, db: &'a Db, date: NaiveDate, at: DateTime<FixedOffset>) -> JobFuture<'a>;
}

use bank_common::shared::{db::Db as CommonDb, rollover as common};
#[derive(Clone)]
pub struct Registry(common::Registry);
impl Default for Registry {
    fn default() -> Self {
        Self(common::Registry::new(mark_finished))
    }
}
struct Job(Arc<dyn RolloverJob>);
impl common::RolloverJob for Job {
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn run<'a>(
        &'a self,
        db: &'a CommonDb,
        date: NaiveDate,
        at: DateTime<FixedOffset>,
    ) -> JobFuture<'a> {
        Box::pin(async move { self.0.run(&Db::from(db.clone()), date, at).await })
    }
}
impl Registry {
    pub fn register(&mut self, job: Arc<dyn RolloverJob>) {
        self.0.register(Arc::new(Job(job)));
    }
    pub async fn roll_date(&self, db: &Db, date: NaiveDate) -> Result<(), DbError> {
        self.0.roll_date(db, date).await
    }
}
impl From<Registry> for common::Registry {
    fn from(registry: Registry) -> Self {
        registry.0
    }
}
/// Finish and emit exactly once, in the caller's transaction. Never commits.
pub fn mark_finished(
    s: &mut Session,
    date: NaiveDate,
    job: &str,
    at: DateTime<FixedOffset>,
) -> Result<(), DbError> {
    let date = date.to_string();
    if s.execute(&FINISH, &[&date, &job])? > 0 {
        outbox::record(
            s,
            &Event::system("rollover.job_completed", at, "completed")
                .payload(json!({"business_date": date, "job": job})),
        )?;
    }
    Ok(())
}
