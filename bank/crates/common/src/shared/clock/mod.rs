//! Persisted business time and the bank-wide operation barrier.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

use crate::shared::db::{Db, DbError, SqlStmt};
use crate::shared::rollover::Registry;
use crate::sql_stmt;

const SELECT_CLOCK: SqlStmt = sql_stmt!("clock.select", "sql/select_clock.sql");
const INIT_CLOCK: SqlStmt = sql_stmt!("clock.init", "sql/init_clock.sql");
const INIT_ROLLED: SqlStmt = sql_stmt!("clock.init_rolled", "sql/init_rolled.sql");
const SET_TIME: SqlStmt = sql_stmt!("clock.set_time", "sql/set_time.sql");
const SET_BACK: SqlStmt = sql_stmt!("clock.set_back", "sql/set_back.sql");
const SET_LIVE: SqlStmt = sql_stmt!("clock.set_live", "sql/set_live.sql");
const FORGET_ROLLOVER: SqlStmt = sql_stmt!("clock.forget_rollover", "sql/forget_rollover.sql");
const HAS_CUSTOMER: SqlStmt = sql_stmt!("clock.has_customer", "sql/has_customer.sql");

pub fn kst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("valid offset")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ClockMode {
    Backfill,
    Live,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClockState {
    pub mode: ClockMode,
    pub business_time: DateTime<FixedOffset>,
    pub live_started_at: Option<DateTime<FixedOffset>>,
    pub rolled_through: NaiveDate,
    #[serde(skip)]
    pub pending_rollover: bool,
}

pub fn business_date(t: DateTime<FixedOffset>) -> NaiveDate {
    t.with_timezone(&kst()).date_naive()
}

#[derive(Debug, thiserror::Error)]
pub enum ClockError {
    #[error("clock is not in backfill mode")]
    NotBackfill,
    #[error("cannot move backward with customers")]
    Backward,
    #[error("wall time is behind business time")]
    WallBehind,
    #[error("operations did not finish in time")]
    Busy,
    #[error(transparent)]
    Db(#[from] DbError),
}

pub struct Ticket {
    pub rolled_through: NaiveDate,
    pub now: DateTime<FixedOffset>,
    _guard: OwnedRwLockReadGuard<()>,
}

#[derive(Clone, Copy)]
struct CachedClock {
    mode: ClockMode,
    stored: DateTime<FixedOffset>,
    last_advanced: DateTime<FixedOffset>,
    rolled_through: NaiveDate,
    pending_rollover: bool,
}

impl CachedClock {
    fn to_state(self) -> ClockState {
        let business_time = match self.mode {
            ClockMode::Live => Utc::now().with_timezone(&kst()),
            ClockMode::Backfill => self.stored.with_timezone(&kst()),
        };
        ClockState {
            mode: self.mode,
            business_time,
            // Once LIVE, the last advance is the committed switch, not wall time.
            live_started_at: (self.mode == ClockMode::Live)
                .then(|| self.last_advanced.with_timezone(&kst())),
            rolled_through: self.rolled_through,
            pending_rollover: self.pending_rollover,
        }
    }
}

#[derive(Default)]
struct ClockCache {
    generation: u64,
    entry: Option<CachedClock>,
}

impl ClockCache {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entry = None;
    }

    fn publish(&mut self, observed_gen: u64, cached: CachedClock) -> bool {
        if self.generation == observed_gen {
            self.entry = Some(cached);
            true
        } else {
            false
        }
    }
}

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
    registry: Option<Registry>,
    barrier: Arc<RwLock<()>>,
    barrier_wait: Duration,
    cache: Arc<std::sync::RwLock<ClockCache>>,
}

impl Clock {
    pub async fn init(db: impl Into<Db>, registry: impl Into<Registry>) -> Result<Self, DbError> {
        let db = db.into();
        db.run(|s| {
            s.execute(&INIT_CLOCK, &[])?;
            s.execute(&INIT_ROLLED, &[])?;
            s.commit()
        })
        .await?;
        Ok(Self::new(db, Some(registry.into())))
    }

    pub async fn init_readonly(db: impl Into<Db>) -> Result<Self, ClockError> {
        let clock = Self::new(db.into(), None);
        clock.state().await?;
        Ok(clock)
    }

    fn new(db: Db, registry: Option<Registry>) -> Self {
        Self {
            db,
            registry,
            barrier: Arc::new(RwLock::new(())),
            barrier_wait: Duration::from_secs(10),
            cache: Arc::new(std::sync::RwLock::new(ClockCache::default())),
        }
    }

    fn require_writer(&self) -> Result<(), DbError> {
        if self.registry.is_none() {
            return Err(DbError::Config("clock is read-only".into()));
        }
        Ok(())
    }

    pub fn with_barrier_wait(mut self, d: Duration) -> Self {
        self.barrier_wait = d;
        self
    }

    /// Clears the in-memory `sim_clock` cache and advances its generation so
    /// in-flight reads cannot write stale rows back.
    pub fn invalidate_cache(&self) {
        self.cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .invalidate();
    }

    async fn fetch_row(&self) -> Result<CachedClock, DbError> {
        type ClockRow = (
            String,
            DateTime<FixedOffset>,
            String,
            i64,
            DateTime<FixedOffset>,
        );
        let (mode, stored, rolled, pending, last_advanced): ClockRow =
            self.db.run(|s| s.query_row(&SELECT_CLOCK, &[])).await?;
        let mode = if mode == "BACKFILL" {
            ClockMode::Backfill
        } else {
            ClockMode::Live
        };
        let rolled_through = NaiveDate::parse_from_str(&rolled, "%Y-%m-%d")
            .map_err(|e| DbError::Config(format!("rolled_through: {e}")))?;
        Ok(CachedClock {
            mode,
            stored,
            last_advanced,
            rolled_through,
            pending_rollover: pending > 0,
        })
    }

    async fn state_uncached(&self) -> Result<ClockState, DbError> {
        let observed_gen = self
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .generation;
        let cached = self.fetch_row().await?;
        // Never publish while a writer holds the exclusive barrier or after a
        // concurrent invalidation bumped the generation.
        if self.barrier.try_read().is_ok() {
            self.cache
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .publish(observed_gen, cached);
        }
        Ok(cached.to_state())
    }

    /// Reads Oracle while the caller already holds `self.barrier.write()` and
    /// publishes the fresh row under the current generation.
    async fn refresh_under_writer(&self) -> Result<ClockState, DbError> {
        let observed_gen = self
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .generation;
        let cached = self.fetch_row().await?;
        self.cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .publish(observed_gen, cached);
        Ok(cached.to_state())
    }

    pub async fn state(&self) -> Result<ClockState, DbError> {
        if self.registry.is_none() {
            return Ok(self.fetch_row().await?.to_state());
        }
        if let Some(cached) = self.cache.read().unwrap_or_else(|e| e.into_inner()).entry {
            return Ok(cached.to_state());
        }
        self.state_uncached().await
    }

    pub async fn enter(&self) -> Result<Ticket, DbError> {
        let mut caught_up = false;
        loop {
            let guard = self.barrier.clone().read_owned().await;
            let state = self.state().await?;
            let overdue =
                business_date(state.business_time) > state.rolled_through.succ_opt().expect("date");
            if self.registry.is_some()
                && state.mode == ClockMode::Live
                && (state.pending_rollover || overdue)
                && !caught_up
            {
                drop(guard);
                if let Err(error) = self.catch_up().await {
                    if self.state().await?.pending_rollover {
                        return Err(DbError::Busy);
                    }
                    return Err(error);
                }
                caught_up = true;
                continue;
            }
            if state.pending_rollover
                || (state.mode == ClockMode::Backfill
                    && business_date(state.business_time) <= state.rolled_through)
                || (state.mode == ClockMode::Live && overdue)
            {
                drop(guard);
                return Err(DbError::Busy);
            }
            return Ok(Ticket {
                rolled_through: state.rolled_through,
                now: state.business_time,
                _guard: guard,
            });
        }
    }

    async fn roll_to(
        &self,
        rolled: NaiveDate,
        target: DateTime<FixedOffset>,
    ) -> Result<(), DbError> {
        let mut date = rolled.succ_opt().expect("date");
        while date < business_date(target) {
            self.registry
                .as_ref()
                .ok_or_else(|| DbError::Config("clock is read-only".into()))?
                .roll_date(&self.db, date)
                .await?;
            date = date.succ_opt().expect("date");
        }
        Ok(())
    }

    pub async fn advance(&self, seconds: i64) -> Result<ClockState, ClockError> {
        self.require_writer()?;
        let clock = self.clone();
        tokio::spawn(async move {
            let _guard = tokio::time::timeout(clock.barrier_wait, clock.barrier.write())
                .await
                .map_err(|_| ClockError::Busy)?;
            let state = clock.fetch_row().await?.to_state();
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
        self.require_writer()?;
        let clock = self.clone();
        tokio::spawn(async move {
            let _guard = tokio::time::timeout(clock.barrier_wait, clock.barrier.write())
                .await
                .map_err(|_| ClockError::Busy)?;
            let state = clock.fetch_row().await?.to_state();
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
        self.require_writer()?;
        let clock = self.clone();
        tokio::spawn(async move {
            let _guard = clock.barrier.write().await;
            let state = clock.fetch_row().await?.to_state();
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

    /// Rolls the dates the wall clock has left (live mode). Takes the
    /// exclusive barrier only when a date is due, so an idle check never
    /// stalls requests.
    pub async fn catch_up(&self) -> Result<(), DbError> {
        self.require_writer()?;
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
            let state = clock.fetch_row().await?.to_state();
            let overdue =
                business_date(state.business_time) > state.rolled_through.succ_opt().expect("date");
            if clock.registry.is_some()
                && state.mode == ClockMode::Live
                && (state.pending_rollover || overdue)
            {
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

pub fn live_switch_allowed(
    business_time: DateTime<FixedOffset>,
    wall: DateTime<FixedOffset>,
) -> bool {
    wall >= business_time
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn business_date_uses_kst() {
        let t = DateTime::parse_from_rfc3339("2026-03-01T16:30:00Z").expect("time");
        assert_eq!(
            business_date(t),
            NaiveDate::from_ymd_opt(2026, 3, 2).expect("date")
        );
    }

    #[test]
    fn live_switch_checks_wall_time() {
        let t = DateTime::parse_from_rfc3339("2026-03-01T12:00:00+09:00").expect("time");
        assert!(!live_switch_allowed(t, t - chrono::Duration::seconds(1)));
        assert!(live_switch_allowed(t, t));
        assert!(live_switch_allowed(t, t + chrono::Duration::seconds(1)));
    }

    #[test]
    fn last_instant_is_microsecond_before_kst_midnight() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 1).expect("date");
        assert_eq!(
            crate::shared::rollover::last_instant(date).to_rfc3339(),
            "2026-03-01T23:59:59.999999+09:00"
        );
    }

    #[test]
    fn clock_cache_rejects_stale_generation_publish() {
        let t = DateTime::parse_from_rfc3339("2026-03-01T12:00:00+09:00").expect("time");
        let row = CachedClock {
            mode: ClockMode::Backfill,
            stored: t,
            last_advanced: t,
            rolled_through: NaiveDate::from_ymd_opt(2026, 2, 28).expect("date"),
            pending_rollover: false,
        };
        let mut cache = ClockCache::default();
        let gen0 = cache.generation;
        cache.invalidate();
        assert!(
            !cache.publish(gen0, row),
            "stale read from before invalidation must not overwrite cache"
        );
        assert!(cache.entry.is_none());

        let gen1 = cache.generation;
        assert!(cache.publish(gen1, row));
        assert!(cache.entry.is_some());
        cache.invalidate();
        assert!(cache.entry.is_none());
    }
}
