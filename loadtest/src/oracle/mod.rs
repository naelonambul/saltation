mod db;
mod ledger;
mod sql;

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use chrono::{Days, NaiveDate};
use serde_json::{Value, json};

use crate::workload::Attempt;

use db::{Settings, Snapshot};
use ledger::{
    Account, Accounts, Ledger, Mismatches, Posting, Request, SentAttempt, check_movements,
    reconcile, validate_attempts,
};

#[derive(Debug)]
pub struct Incomplete {
    pub message: String,
    pub diagnostics: Value,
}

impl Incomplete {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            diagnostics: json!({}),
        }
    }
}

impl fmt::Display for Incomplete {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Incomplete {}

type Proof<T> = Result<T, Incomplete>;

pub fn oracle_schema() -> Result<String, Incomplete> {
    let schema =
        std::env::var_os("SALTATION_VERIFY_ORACLE_SCHEMA").unwrap_or_else(|| "saltation".into());
    validate_schema(&schema.to_str().unwrap_or_default().to_uppercase())
}

fn validate_schema(schema: &str) -> Proof<String> {
    let mut bytes = schema.bytes();
    if schema.len() <= 30
        && bytes.next().is_some_and(|b| b.is_ascii_uppercase())
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        Ok(schema.to_owned())
    } else {
        Err(Incomplete::new("invalid Oracle proof schema"))
    }
}

struct Baseline {
    first: NaiveDate,
    started_at: String,
    accounts: Accounts,
    postings: Vec<Posting>,
    mismatches: Mismatches,
}

struct Scenario {
    sent: Vec<SentAttempt>,
    last: NaiveDate,
    open_day: Option<NaiveDate>,
    postings: Vec<Posting>,
    next_sequences: HashMap<i64, i64>,
    mismatches: Mismatches,
    duplicates: usize,
    f21: usize,
}

pub struct OracleVerifier {
    settings: Arc<Settings>,
    baseline: Arc<Baseline>,
    scenario: Option<Arc<Scenario>>,
}

impl OracleVerifier {
    pub async fn start(accounts: &[String]) -> Result<Self, Incomplete> {
        if accounts.is_empty() || accounts.iter().any(|name| !valid_length(name, 16)) {
            return Err(Incomplete::new("Oracle N-5 requires valid account numbers"));
        }
        let settings = Settings::from_env()?;
        let names: BTreeSet<_> = accounts.iter().cloned().collect();
        blocking("baseline", move || {
            let baseline =
                settings.snapshot("baseline", |snapshot| Baseline::read(snapshot, &names))?;
            Ok(Self {
                settings: Arc::new(settings),
                baseline: Arc::new(baseline),
                scenario: None,
            })
        })
        .await
    }

    pub async fn verify(&mut self, attempts: &[Attempt]) -> Result<Value, Incomplete> {
        if let Some(scenario) = &self.scenario {
            return Err(self.baseline.pending_close(scenario));
        }
        let sent = validate_attempts(attempts, &self.baseline.accounts)?;
        let baseline = Arc::clone(&self.baseline);
        let settings = Arc::clone(&self.settings);
        let scenario = blocking("post-scenario", move || {
            settings.snapshot("post-scenario", |snapshot| {
                baseline.read_scenario(snapshot, sent)
            })
        })
        .await?;
        if scenario.open_day.is_none() {
            return self.baseline.complete(
                &scenario,
                &scenario.mismatches,
                scenario.duplicates,
                scenario.f21,
            );
        }
        let incomplete = self.baseline.pending_close(&scenario);
        self.scenario = Some(Arc::new(scenario));
        Err(incomplete)
    }

    pub async fn verify_daily_close(&mut self) -> Result<Value, Incomplete> {
        let scenario = self.scenario.clone().ok_or_else(|| {
            Incomplete::new("Oracle N-5 requires post-scenario evidence before daily close")
        })?;
        let baseline = Arc::clone(&self.baseline);
        let settings = Arc::clone(&self.settings);
        blocking("daily-close", move || {
            settings.snapshot("daily-close", |snapshot| {
                baseline.read_daily_close(snapshot, &scenario)
            })
        })
        .await
    }
}

async fn blocking<T: Send + 'static>(
    phase: &'static str,
    operation: impl FnOnce() -> Proof<T> + Send + 'static,
) -> Proof<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| read_failed(phase))?
}

fn read_failed(phase: &str) -> Incomplete {
    Incomplete::new(format!("Oracle N-5 {phase} read failed"))
}

fn valid_length(value: &str, max: usize) -> bool {
    !value.is_empty() && value.chars().count() <= max
}

fn read_clock(snapshot: &impl Snapshot) -> Proof<(NaiveDate, String)> {
    let mut clocks = snapshot.clock()?;
    if clocks.len() != 1 {
        return Err(Incomplete::new(
            "Oracle N-5 business clock evidence is missing",
        ));
    }
    let clock = clocks.pop().expect("one clock");
    if let Some(day) = clock.day
        && clock.rolled.is_some()
        && clock.rolled == day.pred_opt()
        && clock.pending == 0
    {
        return Ok((day, clock.timestamp));
    }
    Err(Incomplete::new(
        "Oracle N-5 business clock rollover is incomplete",
    ))
}

fn read_accounts(
    snapshot: &impl Snapshot,
    names: &BTreeSet<String>,
    first: NaiveDate,
    require_open: bool,
) -> Proof<Accounts> {
    let accounts: Accounts = snapshot
        .accounts(names, first)?
        .into_iter()
        .map(|a| (a.number.clone(), a))
        .collect();
    if accounts.keys().ne(names) {
        return Err(Incomplete::new("Oracle N-5 account evidence is missing"));
    }
    if accounts
        .values()
        .any(|a| a.opened > first || (require_open && a.status == "CLOSED"))
    {
        return Err(Incomplete::new(
            "Oracle N-5 accounts must be open throughout the scenario",
        ));
    }
    Ok(accounts)
}

fn next_day(day: NaiveDate) -> Proof<NaiveDate> {
    day.checked_add_days(Days::new(1))
        .filter(|next| next <= &NaiveDate::from_ymd_opt(9999, 12, 31).expect("valid date"))
        .ok_or_else(|| Incomplete::new("Oracle N-5 business date is outside the supported range"))
}

impl Baseline {
    fn read(snapshot: &impl Snapshot, names: &BTreeSet<String>) -> Proof<Self> {
        let (first, started_at) = read_clock(snapshot)?;
        let accounts = read_accounts(snapshot, names, first, true)?;
        let ids = accounts.values().map(|a| a.id).collect();
        let postings = snapshot.postings(&ids, first, first)?;
        let mismatches = reconcile(&accounts, &postings, first, first, &[], Some(first))?;
        Ok(Self {
            first,
            started_at,
            accounts,
            postings,
            mismatches,
        })
    }

    fn read_ledger(
        &self,
        snapshot: &impl Snapshot,
        last: NaiveDate,
        open_day: Option<NaiveDate>,
    ) -> Proof<Ledger> {
        let first = self.first;
        let names = self.accounts.keys().cloned().collect();
        let accounts = read_accounts(snapshot, &names, first, open_day.is_some())?;
        if accounts.iter().any(|(name, a)| {
            let original = &self.accounts[name];
            (a.id, a.customer) != (original.id, original.customer)
                || a.next_sequence < original.next_sequence
        }) {
            return Err(Incomplete::new(
                "Oracle N-5 account identity or ledger sequence changed unexpectedly",
            ));
        }

        let sequences: HashMap<_, _> = self.accounts.values().map(Account::next_sequence).collect();
        let ids = sequences.keys().copied().collect();
        let postings = snapshot.postings(&ids, first, last)?;
        if !postings
            .iter()
            .filter(|p| p.sequence < sequences[&p.account])
            .eq(&self.postings)
        {
            return Err(Incomplete::new(
                "Oracle N-5 baseline ledger evidence changed",
            ));
        }

        let closed_before = if open_day.is_some() {
            last
        } else {
            next_day(last)?
        };
        let mut closes = Vec::new();
        if closed_before > first {
            let finished: HashSet<_> = snapshot
                .finished(first, closed_before)?
                .into_iter()
                .collect();
            if finished.len() as i64 != (closed_before - first).num_days() {
                return Err(Incomplete::new(
                    "Oracle N-5 daily close job evidence is missing",
                ));
            }
            closes = snapshot.closes(&ids, first, closed_before)?;
        }
        let mismatches = reconcile(&accounts, &postings, first, last, &closes, open_day)?;
        let next_sequences = accounts.values().map(Account::next_sequence).collect();
        Ok(Ledger {
            postings,
            mismatches,
            next_sequences,
        })
    }

    fn read_requests(
        &self,
        snapshot: &impl Snapshot,
        sent: &[SentAttempt],
    ) -> Proof<HashMap<String, Request>> {
        let keys: BTreeSet<_> = sent
            .iter()
            .map(|a| {
                (
                    a.request.as_str(),
                    a.key.bank_id.as_str(),
                    a.key.scope.as_str(),
                )
            })
            .collect();
        let requests: HashMap<_, _> = snapshot
            .requests(&keys, &self.started_at)?
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        if requests.values().any(|r| !r.fresh || r.day < self.first) {
            return Err(Incomplete::new(
                "Oracle N-5 request evidence predates the scenario",
            ));
        }
        Ok(requests)
    }

    fn movement_counters(
        &self,
        snapshot: &impl Snapshot,
        sent: &[SentAttempt],
        requests: &HashMap<String, Request>,
        ledger: &Ledger,
        last: NaiveDate,
        previous: Option<&Scenario>,
    ) -> Proof<(usize, usize)> {
        let first = self.first;
        let sequences: HashMap<_, _> = self.accounts.values().map(Account::next_sequence).collect();
        let request_ids = requests
            .keys()
            .map(String::as_str)
            .chain(sent.iter().map(|a| a.request.as_str()))
            .collect();
        let transfers = ledger
            .postings
            .iter()
            .filter(|p| p.sequence >= sequences[&p.account])
            .filter_map(|p| p.transfer)
            .collect();
        let mut movements = snapshot.movements(&request_ids, &transfers)?;
        if let Some(previous) = previous {
            let known_transfers: HashSet<_> = previous
                .postings
                .iter()
                .filter(|p| p.sequence >= sequences[&p.account])
                .filter_map(|p| p.transfer)
                .collect();
            let banks: HashSet<_> = sent.iter().map(|a| a.key.bank_id.as_str()).collect();
            movements.retain(|movement, _| {
                known_transfers.contains(&movement.id)
                    || movement
                        .request
                        .as_deref()
                        .is_some_and(|id| request_ids.contains(id))
                    || movement
                        .bank_id
                        .as_deref()
                        .is_some_and(|id| banks.contains(id))
            });
        }
        let unlinked = snapshot.unlinked(&request_ids, first, next_day(last)?)?;
        check_movements(
            sent,
            requests,
            &movements,
            &unlinked,
            &sequences,
            first..=last,
        )
    }

    fn read_scenario(&self, snapshot: &impl Snapshot, sent: Vec<SentAttempt>) -> Proof<Scenario> {
        let first = self.first;
        let (active, _) = read_clock(snapshot)?;
        if active < first {
            return Err(Incomplete::new("Oracle N-5 business date moved backwards"));
        }
        let requests = self.read_requests(snapshot, &sent)?;
        let last = requests.values().map(|r| r.day).max().ok_or_else(|| {
            Incomplete::new("Oracle N-5 attempt outcome is missing or unresolved")
        })?;
        if last > active {
            return Err(Incomplete::new(
                "Oracle N-5 request is outside the observed business dates",
            ));
        }
        let open_day = (last == active).then_some(last);
        let ledger = self.read_ledger(snapshot, last, open_day)?;
        let (duplicates, f21) =
            self.movement_counters(snapshot, &sent, &requests, &ledger, last, None)?;
        Ok(Scenario {
            sent,
            last,
            open_day,
            postings: ledger.postings,
            next_sequences: ledger.next_sequences,
            mismatches: ledger.mismatches,
            duplicates,
            f21,
        })
    }

    fn read_daily_close(&self, snapshot: &impl Snapshot, scenario: &Scenario) -> Proof<Value> {
        let (active, _) = read_clock(snapshot)?;
        if active < scenario.last {
            return Err(Incomplete::new("Oracle N-5 business date moved backwards"));
        }
        if active == scenario.last {
            return Err(self.pending_close(scenario));
        }
        let ledger = self.read_ledger(snapshot, scenario.last, None)?;
        if !ledger
            .postings
            .iter()
            .filter(|p| p.sequence < scenario.next_sequences[&p.account])
            .eq(&scenario.postings)
        {
            return Err(Incomplete::new(
                "Oracle N-5 post-scenario ledger evidence changed before daily close",
            ));
        }
        let requests = self.read_requests(snapshot, &scenario.sent)?;
        if requests.values().any(|request| request.day > scenario.last) {
            return Err(Incomplete::new(
                "Oracle N-5 request changed outside the scenario date range",
            ));
        }
        let (duplicates, f21) = self.movement_counters(
            snapshot,
            &scenario.sent,
            &requests,
            &ledger,
            scenario.last,
            Some(scenario),
        )?;
        self.complete(
            scenario,
            &ledger.mismatches,
            duplicates.max(scenario.duplicates),
            f21.max(scenario.f21),
        )
    }

    fn coverage(
        &self,
        scenario: &Scenario,
        closed_mismatches: &Mismatches,
        complete: bool,
    ) -> Value {
        let dates: Vec<_> = self
            .first
            .iter_days()
            .take_while(|day| *day <= scenario.last)
            .collect();
        let completed = if complete {
            &dates[..]
        } else {
            &dates[..dates.len() - 1]
        };
        let bad_dates: HashSet<_> = closed_mismatches.iter().map(|(_, day)| *day).collect();
        let verified: Vec<_> = completed
            .iter()
            .filter(|day| !bad_dates.contains(day))
            .collect();
        let mut open_ledgers = vec![json!({
            "phase": "baseline",
            "business_date": self.first.to_string(),
            "accounts_checked": self.accounts.len(),
            "mismatches": self.mismatches.len(),
        })];
        if let Some(day) = scenario.open_day {
            open_ledgers.push(json!({
                "phase": "post_scenario",
                "business_date": day.to_string(),
                "accounts_checked": self.accounts.len(),
                "mismatches": scenario.mismatches.iter().filter(|(_, mismatch)| *mismatch == day).count(),
            }));
        }
        json!({
            "scenario_business_dates": dates.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "open_ledger_coverage": open_ledgers,
            "completed_daily_close_dates": completed.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "verified_daily_close_dates": verified.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "pending_daily_close": if complete { vec![] } else { vec![scenario.last.to_string()] },
        })
    }

    fn pending_close(&self, scenario: &Scenario) -> Incomplete {
        let closed: Mismatches = scenario
            .mismatches
            .iter()
            .copied()
            .filter(|(_, day)| *day < scenario.last)
            .collect();
        let mut diagnostics = self.coverage(scenario, &closed, false);
        let mut counters = json!({
            "duplicate_movements": scenario.duplicates,
            "f21_violations": scenario.f21,
        });
        if scenario.last > self.first {
            counters["daily_close_mismatches"] = json!(closed.len());
        }
        diagnostics["observed_counters"] = counters;
        Incomplete {
            message: "Oracle N-5 requires the final scenario daily close".into(),
            diagnostics,
        }
    }

    fn complete(
        &self,
        scenario: &Scenario,
        closed: &Mismatches,
        duplicates: usize,
        f21: usize,
    ) -> Proof<Value> {
        let mut coverage = self.coverage(scenario, closed, true);
        let counters = json!({
            "daily_close_mismatches": closed.len(),
            "duplicate_movements": duplicates,
            "f21_violations": f21,
        });
        let open_mismatches = self.mismatches.iter().chain(
            scenario
                .mismatches
                .iter()
                .filter(|(_, day)| Some(*day) == scenario.open_day),
        );
        if open_mismatches.into_iter().any(|key| !closed.contains(key)) {
            coverage["observed_counters"] = counters;
            return Err(Incomplete {
                message: "Oracle N-5 open ledger reconciliation found mismatches".into(),
                diagnostics: coverage,
            });
        }
        coverage["daily_close_mismatches"] = counters["daily_close_mismatches"].clone();
        coverage["duplicate_movements"] = counters["duplicate_movements"].clone();
        coverage["f21_violations"] = counters["f21_violations"].clone();
        Ok(coverage)
    }
}
