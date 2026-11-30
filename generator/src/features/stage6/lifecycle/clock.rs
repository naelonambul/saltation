use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use mongodb::bson::to_document;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::{Instant as Monotonic, sleep};

use crate::shared::bank::BankClient;
use crate::shared::planning::{Instant, KST};
use crate::shared::truth::Stage6Journal;

use super::timing::{
    CutoverAction, checked_live_time, checkpoint_time, conflict, cutover_action, enabled, iso,
    live_anchor, pause_for_backlog, timestamp, validate_backfill_observation,
    validate_clock_target,
};

pub(super) struct Stop(pub watch::Receiver<bool>);

impl Stop {
    pub fn requested(&self) -> bool {
        *self.0.borrow()
    }

    async fn cancelled(&mut self) {
        if self.0.wait_for(|stop| *stop).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    pub async fn wait(&mut self, duration: Duration) -> bool {
        tokio::select! {
            biased;
            _ = self.cancelled() => false,
            _ = sleep(duration) => true,
        }
    }

    pub async fn wait_until(&mut self, at: Instant, now: Instant) -> bool {
        if at <= now {
            return !self.requested();
        }
        let delay = (at - now).to_std().expect("positive wait duration");
        self.wait(delay.min(Duration::from_secs(2))).await
    }
}

pub(super) struct BackfillClock<'a> {
    pub bank: &'a BankClient,
    journal: &'a Stage6Journal,
    pub progress: Value,
    confirmed: Option<Instant>,
}

impl<'a> BackfillClock<'a> {
    pub fn new(bank: &'a BankClient, journal: &'a Stage6Journal, progress: Value) -> Self {
        Self {
            bank,
            journal,
            progress,
            confirmed: None,
        }
    }

    pub async fn save(&mut self, fields: Value) -> Result<()> {
        let mut progress = self.progress.clone();
        progress
            .as_object_mut()
            .expect("progress is an object")
            .extend(
                fields
                    .as_object()
                    .expect("progress fields are an object")
                    .clone(),
            );
        self.journal.save_progress(to_document(&progress)?).await?;
        self.progress = progress;
        Ok(())
    }

    pub async fn gate(&mut self, stop: &mut Stop) -> Result<bool> {
        if stop.requested() {
            return Ok(false);
        }
        if enabled(&self.progress, "observing_backlog") {
            self.save(json!({"paused": true, "observing_backlog": false}))
                .await?;
        }
        loop {
            let paused = self.progress["paused"]
                .as_bool()
                .ok_or_else(|| conflict("recorded backlog pause is malformed"))?;
            if !paused {
                self.save(json!({"observing_backlog": true})).await?;
            }
            let backlog = tokio::select! {
                biased;
                _ = stop.cancelled() => return Ok(false),
                result = self.bank.outbox_backlog() => result?,
            };
            let pause = pause_for_backlog(paused, backlog);
            if paused && !pause {
                self.save(json!({"paused": false})).await?;
                return Ok(!stop.requested());
            }
            if !paused {
                self.save(json!({"paused": pause, "observing_backlog": false}))
                    .await?;
                if !pause {
                    return Ok(!stop.requested());
                }
            }
            if !stop.wait(Duration::from_secs(1)).await {
                return Ok(false);
            }
        }
    }

    pub async fn backfill_time(&self) -> Result<Instant> {
        let observed = self.bank.clock().await?;
        if observed["mode"] != "BACKFILL" {
            return Err(conflict("fixture requires a bank in BACKFILL").into());
        }
        timestamp(&observed["business_time"])
            .ok_or_else(|| conflict("bank did not report a valid BACKFILL time").into())
    }

    pub async fn move_clock(&mut self, target: Instant) -> Result<()> {
        self.advance(target, false).await
    }

    pub async fn advance_backfill(&mut self, target: Instant) -> Result<()> {
        self.advance(target, true).await
    }

    async fn advance(&mut self, target: Instant, fast: bool) -> Result<()> {
        let current = checkpoint_time(&self.progress, "current")?;
        let intended = (!self.progress["intended"].is_null())
            .then(|| checkpoint_time(&self.progress, "intended"))
            .transpose()?;
        validate_clock_target(current, intended, target)?;
        let observed = if fast && intended.is_none() && self.confirmed == Some(current) {
            current
        } else {
            self.backfill_time().await?
        };
        validate_backfill_observation(current, intended, target, observed)?;
        if target != current {
            let time = iso(target);
            if intended.is_none() {
                self.save(json!({"intended": time})).await?;
            }
            if observed != target {
                let state = self.bank.clock_set(&time).await?;
                let confirmed = state["mode"] == "BACKFILL"
                    && timestamp(&state["business_time"]) == Some(target);
                if !confirmed && self.backfill_time().await? != target {
                    return Err(
                        conflict("bank clock advance does not match the intended instant").into(),
                    );
                }
            }
            self.save(json!({"current": time, "intended": null}))
                .await?;
        }
        self.confirmed = Some(target);
        Ok(())
    }

    pub async fn begin_live(&mut self, planned: Instant, stop: &mut Stop) -> Result<bool> {
        let mut observed = self.bank.clock().await?;
        let mut action = cutover_action(&observed, &self.progress)?;
        if action == CutoverAction::VerifyCheckpoint {
            checked_live_time(&observed, checkpoint_time(&self.progress, "live_started")?)?;
            return Ok(true);
        }
        if action == CutoverAction::AwaitOriginal {
            let deadline = Monotonic::now() + Duration::from_secs(30);
            while action == CutoverAction::AwaitOriginal {
                let remaining = deadline.saturating_duration_since(Monotonic::now());
                if remaining.is_zero() {
                    return Err(conflict(
                        "original mode switch remains unconfirmed; no new switch was sent",
                    )
                    .into());
                }
                if !stop.wait(remaining.min(Duration::from_secs(1))).await {
                    return Ok(false);
                }
                observed = self.bank.clock().await?;
                action = cutover_action(&observed, &self.progress)?;
            }
        }
        if action == CutoverAction::SendSwitch {
            loop {
                let now = Utc::now().with_timezone(&KST);
                if now >= planned {
                    if now.date_naive() != planned.date_naive() {
                        return Err(
                            conflict("live cutover missed its planned KST business date").into(),
                        );
                    }
                    break;
                }
                if !stop.wait_until(planned, now).await {
                    return Ok(false);
                }
            }
            if !self.gate(stop).await? {
                return Ok(false);
            }
            self.save(json!({"live_intended": true})).await?;
            observed = self.bank.go_live().await?;
        }
        let started = live_anchor(&observed, planned)?;
        self.save(json!({
            "live_started": iso(started),
            "live_observed_at": iso(Utc::now().fixed_offset()),
        }))
        .await?;
        Ok(true)
    }

    pub async fn drain(&self, stop: &mut Stop) -> Result<bool> {
        let started = Monotonic::now();
        while !stop.requested() {
            if self.bank.outbox_backlog().await? == 0 {
                return Ok(true);
            }
            if started.elapsed() >= Duration::from_secs(90) {
                return Err(conflict("outbox did not drain within 90 seconds").into());
            }
            if !stop.wait(Duration::from_secs(1)).await {
                return Ok(false);
            }
        }
        Ok(false)
    }
}
