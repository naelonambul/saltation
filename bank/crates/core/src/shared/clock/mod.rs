pub use bank_common::shared::clock::*;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use tokio::sync::RwLock;

use crate::shared::db::{Db, DbError, SqlStmt};
use crate::shared::rollover::Registry;
use crate::sql_stmt;

const INIT_CLOCK: SqlStmt = sql_stmt!("clock.init", "sql/init_clock.sql");
const INIT_ROLLED: SqlStmt = sql_stmt!("clock.init_rolled", "sql/init_rolled.sql");
const SET_TIME: SqlStmt = sql_stmt!("clock.set_time", "sql/set_time.sql");
const SET_BACK: SqlStmt = sql_stmt!("clock.set_back", "sql/set_back.sql");
const SET_LIVE: SqlStmt = sql_stmt!("clock.set_live", "sql/set_live.sql");
const FORGET_ROLLOVER: SqlStmt = sql_stmt!("clock.forget_rollover", "sql/forget_rollover.sql");
const HAS_CUSTOMER: SqlStmt = sql_stmt!("clock.has_customer", "sql/has_customer.sql");

struct InvalidateOnDrop<'a> {
    clock: &'a Clock,
    armed: bool,
}

impl<'a> InvalidateOnDrop<'a> {
    fn new(clock: &'a Clock) -> Self {
        clock.invalidate_cache();
        Self { clock, armed: true }
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for InvalidateOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.clock.invalidate_cache();
        }
    }
}

#[derive(Clone)]
pub struct Clock {
    db: Db,
    registry: Registry,
    barrier: Arc<RwLock<()>>,
    barrier_wait: Duration,
    read: ReadClock,
}

impl Clock {
    pub async fn init(db: Db, registry: Registry) -> Result<Self, DbError> {
        db.run(|s| {
            s.execute(&INIT_CLOCK, &[])?;
            s.execute(&INIT_ROLLED, &[])?;
            s.commit()
        })
        .await?;
        let barrier = Arc::new(RwLock::new(()));
        let read = ReadClock::with_barrier(db.clone().into(), barrier.clone());
        Ok(Self {
            db,
            barrier,
            read,
            registry,
            barrier_wait: Duration::from_secs(10),
        })
    }

    pub fn read_clock(&self) -> ReadClock {
        self.read.clone()
    }
    pub fn with_barrier_wait(mut self, d: Duration) -> Self {
        self.barrier_wait = d;
        self
    }

    pub async fn enter(&self) -> Result<Ticket, DbError> {
        match self.read.enter().await {
            Err(DbError::Busy) => {
                if let Err(error) = self.catch_up().await {
                    if self.state().await?.pending_rollover {
                        return Err(DbError::Busy);
                    }
                    return Err(error);
                }
                self.read.enter().await
            }
            result => result,
        }
    }
    async fn roll_to(
        &self,
        rolled: NaiveDate,
        target: DateTime<FixedOffset>,
    ) -> Result<(), DbError> {
        let mut date = rolled.succ_opt().expect("date");
        while date < business_date(target) {
            self.registry.roll_date(&self.db, date).await?;
            date = date.succ_opt().expect("date");
        }
        Ok(())
    }

    pub async fn advance(&self, seconds: i64) -> Result<ClockState, ClockError> {
        let clock = self.clone();
        tokio::spawn(async move {
            let _guard = tokio::time::timeout(clock.barrier_wait, clock.barrier.write())
                .await
                .map_err(|_| ClockError::Busy)?;
            let state = clock.read.fresh_state().await?;
            if state.mode != ClockMode::Backfill {
                return Err(ClockError::NotBackfill);
            }
            if seconds < 1 {
                return Err(ClockError::Backward);
            }
            let delta = chrono::Duration::try_seconds(seconds).ok_or(ClockError::Backward)?;
            let target = state
                .business_time
                .checked_add_signed(delta)
                .ok_or(ClockError::Backward)?;
            clock.set_locked(state, target).await
        })
        .await
        .map_err(|_| ClockError::Db(DbError::Config("clock task failed".into())))?
    }

    pub async fn set(&self, to: DateTime<FixedOffset>) -> Result<ClockState, ClockError> {
        let clock = self.clone();
        tokio::spawn(async move {
            let _guard = tokio::time::timeout(clock.barrier_wait, clock.barrier.write())
                .await
                .map_err(|_| ClockError::Busy)?;
            let state = clock.read.fresh_state().await?;
            if state.mode != ClockMode::Backfill {
                return Err(ClockError::NotBackfill);
            }
            clock.set_locked(state, to.with_timezone(&kst())).await
        })
        .await
        .map_err(|_| ClockError::Db(DbError::Config("clock task failed".into())))?
    }

    async fn set_locked(
        &self,
        state: ClockState,
        to: DateTime<FixedOffset>,
    ) -> Result<ClockState, ClockError> {
        let inv = InvalidateOnDrop::new(self);
        if to < state.business_time {
            let customers: i64 = self.db.run(|s| s.query_row(&HAS_CUSTOMER, &[])).await?;
            if customers > 0 {
                return Err(ClockError::Backward);
            }
            let rolled = business_date(to).pred_opt().expect("date").to_string();
            self.db
                .run(move |s| {
                    s.execute(&SET_BACK, &[&to, &rolled])?;
                    s.execute(&FORGET_ROLLOVER, &[&rolled])?;
                    s.commit()
                })
                .await?;
        } else {
            self.roll_to(state.rolled_through, to).await?;
            self.db
                .run(move |s| {
                    s.execute(&SET_TIME, &[&to])?;
                    s.commit()
                })
                .await?;
        }
        self.invalidate_cache();
        let fresh = self.refresh_under_writer().await?;
        inv.disarm();
        Ok(fresh)
    }

    pub async fn go_live(&self) -> Result<ClockState, ClockError> {
        let clock = self.clone();
        tokio::spawn(async move {
            let _guard = clock.barrier.write().await;
            let state = clock.read.fresh_state().await?;
            if state.mode == ClockMode::Live {
                return Ok(state);
            }
            let wall = Utc::now().with_timezone(&kst());
            if !live_switch_allowed(state.business_time, wall) {
                return Err(ClockError::WallBehind);
            }
            let inv = InvalidateOnDrop::new(&clock);
            clock.roll_to(state.rolled_through, wall).await?;
            clock
                .db
                .run(|s| {
                    s.execute(&SET_LIVE, &[])?;
                    s.commit()
                })
                .await?;
            clock.invalidate_cache();
            let fresh = clock.refresh_under_writer().await?;
            inv.disarm();
            Ok(fresh)
        })
        .await
        .map_err(|_| ClockError::Db(DbError::Config("clock task failed".into())))?
    }

    pub async fn catch_up(&self) -> Result<(), DbError> {
        let clock = self.clone();
        tokio::spawn(async move {
            let state = clock.state().await?;
            if state.mode != ClockMode::Live
                || (!state.pending_rollover
                    && business_date(state.business_time)
                        <= state.rolled_through.succ_opt().expect("date"))
            {
                return Ok(());
            }
            let _guard = clock.barrier.write().await;
            let state = clock.read.fresh_state().await?;
            let overdue =
                business_date(state.business_time) > state.rolled_through.succ_opt().expect("date");
            if state.mode == ClockMode::Live && (state.pending_rollover || overdue) {
                let inv = InvalidateOnDrop::new(&clock);
                clock
                    .roll_to(state.rolled_through, Utc::now().with_timezone(&kst()))
                    .await?;
                clock.invalidate_cache();
                let _ = clock.refresh_under_writer().await?;
                inv.disarm();
            }
            Ok(())
        })
        .await
        .map_err(|_| DbError::Config("clock task failed".into()))?
    }

    pub fn spawn_live_scheduler(&self) {
        let clock = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            loop {
                interval.tick().await;
                if let Err(error) = clock.catch_up().await {
                    tracing::error!(%error, "live clock rollover failed");
                }
            }
        });
    }
}

impl std::ops::Deref for Clock {
    type Target = ReadClock;
    fn deref(&self) -> &ReadClock {
        &self.read
    }
}
