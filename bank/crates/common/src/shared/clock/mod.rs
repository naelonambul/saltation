//! Persisted business time and the bank-wide operation barrier.

use std::sync::Arc;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

use crate::shared::db::{Db, DbError, SqlStmt};

use crate::sql_stmt;

const SELECT_CLOCK: SqlStmt = sql_stmt!("clock.select", "sql/select_clock.sql");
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

pub trait LiveCatchUp: Send + Sync {
    fn catch_up(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), DbError>> + Send + '_>>;
}

#[derive(Clone)]
pub struct ReadClock {
    inner: Arc<ClockInner>,
    catch_up: Option<Arc<dyn LiveCatchUp>>,
}
struct ClockInner {
    db: Db,
    cached: bool,
    barrier: Arc<RwLock<()>>,
    cache: std::sync::RwLock<ClockCache>,
}
impl ReadClock {
    pub fn with_barrier(db: Db, barrier: Arc<RwLock<()>>) -> Self {
        Self {
            inner: Arc::new(ClockInner {
                db,
                cached: true,
                barrier,
                cache: Default::default(),
            }),
            catch_up: None,
        }
    }
    pub fn with_catch_up(mut self, hook: Arc<dyn LiveCatchUp>) -> Self {
        self.catch_up = Some(hook);
        self
    }
    pub async fn init_readonly(db: impl Into<Db>) -> Result<Self, ClockError> {
        let clock = Self {
            inner: Arc::new(ClockInner {
                db: db.into(),
                cached: false,
                barrier: Default::default(),
                cache: Default::default(),
            }),
            catch_up: None,
        };
        clock.state().await?;
        Ok(clock)
    }
    /// Clears the in-memory `sim_clock` cache and advances its generation so
    /// in-flight reads cannot write stale rows back.
    pub fn invalidate_cache(&self) {
        self.inner
            .cache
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
        let (mode, stored, rolled, pending, last_advanced): ClockRow = self
            .inner
            .db
            .run(|s| s.query_row(&SELECT_CLOCK, &[]))
            .await?;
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
            .inner
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .generation;
        let cached = self.fetch_row().await?;
        // Never publish while a writer holds the exclusive barrier or after a
        // concurrent invalidation bumped the generation.
        if self.inner.barrier.try_read().is_ok() {
            self.inner
                .cache
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .publish(observed_gen, cached);
        }
        Ok(cached.to_state())
    }

    pub async fn fresh_state(&self) -> Result<ClockState, DbError> {
        Ok(self.fetch_row().await?.to_state())
    }

    pub async fn now(&self) -> Result<DateTime<FixedOffset>, DbError> {
        Ok(self.state().await?.business_time)
    }

    pub async fn mode(&self) -> Result<ClockMode, DbError> {
        Ok(self.state().await?.mode)
    }

    pub async fn current_business_date(&self) -> Result<NaiveDate, DbError> {
        Ok(business_date(self.now().await?))
    }

    pub async fn refresh_under_writer(&self) -> Result<ClockState, DbError> {
        let observed_gen = self
            .inner
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .generation;
        let cached = self.fetch_row().await?;
        self.inner
            .cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .publish(observed_gen, cached);
        Ok(cached.to_state())
    }

    pub async fn state(&self) -> Result<ClockState, DbError> {
        if !self.inner.cached {
            return Ok(self.fetch_row().await?.to_state());
        }
        if let Some(cached) = self
            .inner
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .entry
        {
            return Ok(cached.to_state());
        }
        self.state_uncached().await
    }

    async fn try_enter(&self) -> Result<Ticket, DbError> {
        let guard = self.inner.barrier.clone().read_owned().await;
        let state = self.state().await?;
        let overdue =
            business_date(state.business_time) > state.rolled_through.succ_opt().expect("date");
        if state.pending_rollover
            || (state.mode == ClockMode::Backfill
                && business_date(state.business_time) <= state.rolled_through)
            || (state.mode == ClockMode::Live && overdue)
        {
            drop(guard);
            return Err(DbError::Busy);
        }
        Ok(Ticket {
            rolled_through: state.rolled_through,
            now: state.business_time,
            _guard: guard,
        })
    }

    pub async fn enter(&self) -> Result<Ticket, DbError> {
        match self.try_enter().await {
            Err(DbError::Busy) => {
                if let Some(hook) = &self.catch_up {
                    if let Err(error) = hook.catch_up().await {
                        if self.state().await?.pending_rollover {
                            return Err(DbError::Busy);
                        }
                        return Err(error);
                    }
                    return self.try_enter().await;
                }
                Err(DbError::Busy)
            }
            result => result,
        }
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
