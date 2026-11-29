use std::cell::RefCell;

use super::db::{AccountIds, AttemptKeys, Clock, RequestIds, bind_documents};
use super::ledger::{Close, Leg, Movement, Movements, Request, UnlinkedPosting};
use super::*;

const STAMP: &str = "2026-11-20 00:00:00.000000";

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 20).unwrap()
}

fn next() -> NaiveDate {
    day().succ_opt().unwrap()
}

fn names() -> BTreeSet<String> {
    ["sender".into(), "receiver".into()].into()
}

fn accounts() -> Vec<Account> {
    [(1, "sender", 101, 1000), (2, "receiver", 102, 200)]
        .into_iter()
        .map(|(id, number, customer, balance)| Account {
            id,
            number: number.into(),
            customer,
            balance,
            next_sequence: 2,
            status: "ACTIVE".into(),
            opened: day(),
            prior_sequence: 0,
            prior_balance: 0,
            prior_close: None,
            prior_verified: None,
            has_close_history: false,
        })
        .collect()
}

fn seed() -> Vec<Posting> {
    accounts()
        .into_iter()
        .map(|a| Posting {
            account: a.id,
            day: day(),
            sequence: 1,
            amount: a.balance,
            balance: a.balance,
            request: None,
            transfer: Some(a.id + 9),
            channel: "SYSTEM".into(),
        })
        .collect()
}

fn attempt() -> Attempt {
    Attempt {
        request_id: "request1".into(),
        bank_tran_id: "bank1".into(),
        sender: "sender".into(),
        receiver: "receiver".into(),
        amount: 100,
        status: 200,
        succeeded: true,
        business_rejection: None,
        elapsed_ms: 0.0,
    }
}

fn rejection() -> Attempt {
    Attempt {
        status: 422,
        succeeded: false,
        business_rejection: Some("405".into()),
        ..attempt()
    }
}

fn lost() -> Attempt {
    Attempt {
        status: 0,
        succeeded: false,
        ..attempt()
    }
}

fn clock(active: NaiveDate) -> Vec<Clock> {
    vec![Clock {
        day: Some(active),
        rolled: active.pred_opt(),
        pending: 0,
        timestamp: STAMP.into(),
    }]
}

fn request(at: NaiveDate) -> Request {
    Request {
        id: "request1".into(),
        bank_id: Some("bank1".into()),
        scope: Some("C:101".into()),
        key: Some("bank1".into()),
        kind: "TRANSFER".into(),
        status: "DONE".into(),
        day: at,
        fresh: true,
    }
}

fn postings(
    at: NaiveDate,
    sequence: i64,
    transfer: i64,
    amount: i64,
    request: &str,
) -> [Posting; 2] {
    let already_moved = 100 * (sequence - 2);
    [
        (1, -amount, 1000 - already_moved - amount),
        (2, amount, 200 + already_moved + amount),
    ]
    .map(|(account, amount, balance)| Posting {
        account,
        day: at,
        sequence,
        amount,
        balance,
        request: Some(request.into()),
        transfer: Some(transfer),
        channel: "MOBILE".into(),
    })
}

fn movement(rows: &[Posting; 2]) -> (Movement, Vec<Leg>) {
    let first = &rows[0];
    let transfer = Movement {
        id: first.transfer.unwrap(),
        request: first.request.clone(),
        bank_id: Some("bank1".into()),
        kind: "transfer".into(),
        amount: first.amount.abs(),
    };
    let legs = rows
        .iter()
        .map(|row| Leg {
            account: row.account,
            sequence: row.sequence,
            amount: row.amount,
            request: row.request.clone(),
            day: row.day,
        })
        .collect();
    (transfer, legs)
}

fn closes(balances: [i64; 2]) -> Vec<Close> {
    balances
        .into_iter()
        .enumerate()
        .map(|(index, closing)| Close {
            account: (index + 1) as i64,
            day: day(),
            opening: 0,
            closing,
            verified: "Y".into(),
        })
        .collect()
}

struct Fixture {
    clock: Vec<Clock>,
    accounts: Vec<Account>,
    postings: Vec<Posting>,
    requests: Vec<Request>,
    movements: Movements,
    unlinked: Vec<UnlinkedPosting>,
    finished: Vec<NaiveDate>,
    closes: Vec<Close>,
    calls: RefCell<Vec<&'static str>>,
}

impl Fixture {
    fn baseline() -> Self {
        Self {
            clock: clock(day()),
            accounts: accounts(),
            postings: seed(),
            requests: vec![],
            movements: HashMap::new(),
            unlinked: vec![],
            finished: vec![],
            closes: vec![],
            calls: RefCell::new(vec![]),
        }
    }

    fn after(at: NaiveDate) -> Self {
        let mut fixture = Self::baseline();
        let rows = postings(at, 2, 20, 100, "request1");
        fixture.clock = clock(at);
        fixture.add_postings(&rows);
        fixture.requests = vec![request(at)];
        fixture.movements = HashMap::from([movement(&rows)]);
        fixture.finished = vec![day()];
        fixture.closes = closes([1000, 200]);
        fixture
    }

    fn add_postings(&mut self, rows: &[Posting; 2]) {
        for (account, row) in self.accounts.iter_mut().zip(rows) {
            account.balance = row.balance;
            account.next_sequence = row.sequence + 1;
        }
        self.postings.extend_from_slice(rows);
        self.postings
            .sort_by_key(|p| (p.account, p.day, p.sequence));
    }

    fn close(&mut self, balances: [i64; 2]) {
        self.clock = clock(next());
        self.closes = closes(balances);
    }

    fn without_movement(&mut self) {
        self.accounts = accounts();
        self.postings = seed();
        self.movements.clear();
    }

    fn read(&self, baseline: &Baseline, attempts: &[Attempt]) -> Proof<Scenario> {
        baseline.read_scenario(self, validate_attempts(attempts, &baseline.accounts)?)
    }
}

impl Snapshot for Fixture {
    fn clock(&self) -> Proof<Vec<Clock>> {
        self.calls.borrow_mut().push("clock");
        Ok(self.clock.clone())
    }

    fn accounts(&self, requested: &BTreeSet<String>, first: NaiveDate) -> Proof<Vec<Account>> {
        self.calls.borrow_mut().push("accounts");
        assert_eq!(*requested, names());
        assert_eq!(first, day());
        Ok(self.accounts.clone())
    }

    fn postings(&self, ids: &AccountIds, first: NaiveDate, last: NaiveDate) -> Proof<Vec<Posting>> {
        self.calls.borrow_mut().push("postings");
        assert_eq!(*ids, BTreeSet::from([1, 2]));
        assert_eq!(first, day());
        Ok(self
            .postings
            .iter()
            .filter(|p| (first..=last).contains(&p.day))
            .cloned()
            .collect())
    }

    fn finished(&self, first: NaiveDate, until: NaiveDate) -> Proof<Vec<NaiveDate>> {
        self.calls.borrow_mut().push("finished");
        Ok(self
            .finished
            .iter()
            .copied()
            .filter(|day| (first..until).contains(day))
            .collect())
    }

    fn closes(&self, ids: &AccountIds, first: NaiveDate, until: NaiveDate) -> Proof<Vec<Close>> {
        self.calls.borrow_mut().push("closes");
        assert_eq!(*ids, BTreeSet::from([1, 2]));
        Ok(self
            .closes
            .iter()
            .filter(|c| (first..until).contains(&c.day))
            .cloned()
            .collect())
    }

    fn requests(&self, keys: &AttemptKeys<'_>, started_at: &str) -> Proof<Vec<Request>> {
        self.calls.borrow_mut().push("requests");
        assert!(keys.contains(&("request1", "bank1", "C:101")));
        assert_eq!(started_at, STAMP);
        Ok(self.requests.clone())
    }

    fn movements(&self, requests: &RequestIds<'_>, transfers: &BTreeSet<i64>) -> Proof<Movements> {
        self.calls.borrow_mut().push("movements");
        assert!(requests.contains("request1"));
        let expected: BTreeSet<_> = self
            .postings
            .iter()
            .filter(|p| p.sequence >= 2)
            .filter_map(|p| p.transfer)
            .collect();
        assert_eq!(*transfers, expected);
        Ok(self.movements.clone())
    }

    fn unlinked(
        &self,
        requests: &RequestIds<'_>,
        first: NaiveDate,
        until: NaiveDate,
    ) -> Proof<Vec<UnlinkedPosting>> {
        self.calls.borrow_mut().push("unlinked");
        assert!(requests.contains("request1"));
        assert_eq!(first, day());
        assert_eq!(
            until,
            self.requests
                .iter()
                .map(|r| r.day)
                .max()
                .unwrap()
                .succ_opt()
                .unwrap()
        );
        Ok(self.unlinked.clone())
    }
}

fn start() -> Baseline {
    let fixture = Fixture::baseline();
    let baseline = Baseline::read(&fixture, &names()).unwrap();
    assert_eq!(
        fixture.calls.into_inner(),
        ["clock", "accounts", "postings"]
    );
    baseline
}

fn pending(baseline: &Baseline, after: &Fixture, attempts: &[Attempt]) -> (Scenario, Value) {
    let scenario = after.read(baseline, attempts).unwrap();
    assert_eq!(scenario.open_day, Some(scenario.last));
    let incomplete = baseline.pending_close(&scenario);
    assert!(
        incomplete
            .message
            .contains("requires the final scenario daily close")
    );
    (scenario, incomplete.diagnostics)
}

fn assert_counters(value: &Value, daily: Option<usize>, duplicates: usize, f21: usize) {
    if let Some(daily) = daily {
        assert_eq!(value["daily_close_mismatches"], daily);
    } else {
        assert!(value.get("daily_close_mismatches").is_none());
    }
    assert_eq!(value["duplicate_movements"], duplicates);
    assert_eq!(value["f21_violations"], f21);
}

fn assert_incomplete<T>(result: Proof<T>, message: &str) -> Incomplete {
    let Err(error) = result else {
        panic!("expected incomplete proof containing {message}");
    };
    assert!(error.message.contains(message), "{}", error.message);
    error
}

#[test]
fn open_day_is_not_a_completed_daily_close() {
    let baseline = start();
    for today in [day(), next()] {
        let after = Fixture::after(today);
        let (_, diagnostics) = pending(&baseline, &after, &[attempt()]);
        let (dates, closed) = if today == day() {
            (json!([day().to_string()]), json!([]))
        } else {
            (
                json!([day().to_string(), today.to_string()]),
                json!([day().to_string()]),
            )
        };
        assert_eq!(diagnostics["scenario_business_dates"], dates);
        assert_eq!(diagnostics["completed_daily_close_dates"], closed);
        assert_eq!(diagnostics["verified_daily_close_dates"], closed);
        assert_eq!(
            diagnostics["pending_daily_close"],
            json!([today.to_string()])
        );
        assert_eq!(
            diagnostics["open_ledger_coverage"],
            json!([
                {"phase": "baseline", "business_date": day().to_string(), "accounts_checked": 2, "mismatches": 0},
                {"phase": "post_scenario", "business_date": today.to_string(), "accounts_checked": 2, "mismatches": 0},
            ])
        );
        assert_counters(
            &diagnostics["observed_counters"],
            (today == next()).then_some(0),
            0,
            0,
        );
    }
}

#[test]
fn immediate_proof_can_complete_when_last_attempt_date_is_already_closed() {
    let baseline = start();
    let mut after = Fixture::after(day());
    after.close([900, 300]);
    let scenario = after.read(&baseline, &[attempt()]).unwrap();
    assert_eq!(scenario.open_day, None);
    let proof = baseline
        .complete(
            &scenario,
            &scenario.mismatches,
            scenario.duplicates,
            scenario.f21,
        )
        .unwrap();
    assert_counters(&proof, Some(0), 0, 0);
    assert_eq!(proof["pending_daily_close"], json!([]));
    assert_eq!(
        proof["verified_daily_close_dates"],
        json!([day().to_string()])
    );
    assert_eq!(proof["open_ledger_coverage"].as_array().unwrap().len(), 1);
}

#[test]
fn eventual_proof_waits_for_natural_close_and_keeps_cutoff() {
    let baseline = start();
    let mut after = Fixture::after(day());
    let (scenario, initial) = pending(&baseline, &after, &[attempt()]);
    let pending = assert_incomplete(
        baseline.read_daily_close(&after, &scenario),
        "requires the final scenario daily close",
    );
    assert_eq!(pending.diagnostics, initial);

    after.add_postings(&postings(day(), 3, 23, 100, "later"));
    after.close([800, 400]);
    after.clock = clock(next().succ_opt().unwrap());
    after.calls.borrow_mut().clear();
    let proof = baseline.read_daily_close(&after, &scenario).unwrap();
    assert_counters(&proof, Some(0), 0, 0);
    assert_eq!(proof["scenario_business_dates"], json!([day().to_string()]));
    assert_eq!(
        proof["verified_daily_close_dates"],
        json!([day().to_string()])
    );
    assert_eq!(proof["pending_daily_close"], json!([]));
    assert_eq!(
        proof["open_ledger_coverage"],
        initial["open_ledger_coverage"]
    );
    assert_eq!(
        after.calls.into_inner(),
        [
            "clock",
            "accounts",
            "postings",
            "finished",
            "closes",
            "requests",
            "movements",
            "unlinked"
        ]
    );
}

#[test]
fn daily_close_detects_duplicate_added_after_the_open_snapshot() {
    let baseline = start();
    let mut after = Fixture::after(day());
    let (scenario, diagnostics) = pending(&baseline, &after, &[attempt()]);
    assert_counters(&diagnostics["observed_counters"], None, 0, 0);

    let duplicate = postings(day(), 3, 21, 80, "request1");
    after.add_postings(&duplicate);
    let (transfer, legs) = movement(&duplicate);
    after.movements.insert(transfer, legs);
    after.close([820, 380]);
    let proof = baseline.read_daily_close(&after, &scenario).unwrap();
    assert_counters(&proof, Some(0), 1, 1);
}

#[test]
fn eventual_proof_requires_a_finished_close_job() {
    let baseline = start();
    let mut after = Fixture::after(day());
    let (scenario, _) = pending(&baseline, &after, &[attempt()]);
    after.close([900, 300]);
    after.finished.clear();
    assert_incomplete(
        baseline.read_daily_close(&after, &scenario),
        "daily close job evidence is missing",
    );
}

#[test]
fn rejected_attempt_needs_no_movement() {
    let mut after = Fixture::after(day());
    after.without_movement();
    after.requests[0].status = "REJECTED".into();
    let (_, diagnostics) = pending(&start(), &after, &[rejection()]);
    assert_counters(&diagnostics["observed_counters"], None, 0, 0);
}

#[test]
fn transport_loss_resolves_by_committed_outcome() {
    let (_, diagnostics) = pending(&start(), &Fixture::after(day()), &[lost()]);
    assert_counters(&diagnostics["observed_counters"], None, 0, 0);
}

#[test]
fn replay_uses_the_same_committed_movement() {
    let replay = Attempt {
        request_id: "replay".into(),
        ..attempt()
    };
    let (_, diagnostics) = pending(&start(), &Fixture::after(day()), &[attempt(), replay]);
    assert_counters(&diagnostics["observed_counters"], None, 0, 0);
}

#[test]
fn missing_request_is_incomplete_with_or_without_transport_loss() {
    let baseline = start();
    let mut after = Fixture::after(day());
    after.requests.clear();
    for sent in [attempt(), lost()] {
        assert_incomplete(after.read(&baseline, &[sent]), "outcome is missing");
    }
}

#[test]
fn missing_database_evidence_is_incomplete() {
    let baseline = start();
    type EvidenceCase = (fn(&mut Fixture), &'static str);
    let cases: [EvidenceCase; 5] = [
        (|f| f.clock[0].pending = 1, "rollover is incomplete"),
        (
            |f| {
                f.accounts.pop();
            },
            "account evidence is missing",
        ),
        (
            |f| f.finished.clear(),
            "daily close job evidence is missing",
        ),
        (
            |f| {
                f.closes.pop();
            },
            "daily close account evidence is missing",
        ),
        (|f| f.requests[0].fresh = false, "request evidence predates"),
    ];
    for (alter, message) in cases {
        let mut after = Fixture::after(next());
        alter(&mut after);
        assert_incomplete(after.read(&baseline, &[attempt()]), message);
    }
}

#[test]
fn nonzero_baseline_mismatch_duplicate_and_bad_shape() {
    let mut initial = Fixture::baseline();
    initial.accounts[0].balance = 1001;
    let baseline = Baseline::read(&initial, &names()).unwrap();
    let mut after = Fixture::after(day());
    let duplicate = postings(day(), 3, 21, 80, "request1");
    after.add_postings(&duplicate);
    let (transfer, legs) = movement(&duplicate);
    after.movements.insert(transfer, legs);

    let (scenario, diagnostics) = pending(&baseline, &after, &[attempt()]);
    assert_eq!(diagnostics["open_ledger_coverage"][0]["mismatches"], 1);
    assert_eq!(diagnostics["open_ledger_coverage"][1]["mismatches"], 0);
    assert_counters(&diagnostics["observed_counters"], None, 1, 1);

    after.close([820, 380]);
    after.closes[0].verified = "N".into();
    let proof = baseline.read_daily_close(&after, &scenario).unwrap();
    assert_counters(&proof, Some(1), 1, 1);
}

#[test]
fn rejected_request_with_money_is_a_shape_violation() {
    let mut after = Fixture::after(day());
    after.requests[0].status = "REJECTED".into();
    let (_, diagnostics) = pending(&start(), &after, &[rejection()]);
    assert_counters(&diagnostics["observed_counters"], None, 0, 1);
}

#[test]
fn successful_request_without_movement_is_a_shape_violation() {
    let mut after = Fixture::after(day());
    after.without_movement();
    let (_, diagnostics) = pending(&start(), &after, &[attempt()]);
    assert_counters(&diagnostics["observed_counters"], None, 0, 1);
}

#[test]
fn crossed_close_is_independently_reconciled_even_when_marked_verified() {
    let mut after = Fixture::after(next());
    after.closes[0].closing = 999;
    let (_, diagnostics) = pending(&start(), &after, &[attempt()]);
    assert_counters(&diagnostics["observed_counters"], Some(1), 0, 0);
    assert_eq!(
        diagnostics["completed_daily_close_dates"],
        json!([day().to_string()])
    );
    assert_eq!(diagnostics["verified_daily_close_dates"], json!([]));
}

#[test]
fn driver_error_does_not_disclose_connection_details() {
    let settings = Settings::new(
        "user-secret".into(),
        "password-secret".into(),
        "credential-secret:invalid/DSN".into(),
        || Ok("SALTATION".into()),
    )
    .unwrap();
    let error = assert_incomplete(
        settings.snapshot("baseline", |_| Ok(())),
        "Oracle N-5 baseline read failed",
    );
    assert_eq!(error.message, "Oracle N-5 baseline read failed");
    assert_eq!(error.diagnostics, json!({}));
    assert!(!format!("{error:?}").contains("secret"));
    assert!(std::error::Error::source(&error).is_none());
}

#[test]
fn snapshot_starts_read_only_after_setting_schema() {
    for (user, expected) in [
        (
            "reader",
            vec![
                "ALTER SESSION SET CURRENT_SCHEMA = SALTATION",
                "SET TRANSACTION READ ONLY",
            ],
        ),
        ("saltation", vec!["SET TRANSACTION READ ONLY"]),
    ] {
        let settings = Settings::new(user.into(), "password".into(), "dsn".into(), || {
            Ok("SALTATION".into())
        })
        .unwrap();
        assert_eq!(settings.snapshot_commands(), expected);
    }
    assert_incomplete(
        Settings::new(
            "sYs".into(),
            "password".into(),
            "dsn".into(),
            || unreachable!(),
        ),
        "non-SYS",
    );
    assert_incomplete(
        validate_schema("X;ALTER DATABASE"),
        "invalid Oracle proof schema",
    );
    assert_eq!(validate_schema("SALTATION_2").unwrap(), "SALTATION_2");
}

#[test]
fn repeated_postings_under_one_transfer_count_as_duplicate_movements() {
    let mut after = Fixture::after(day());
    let rows = postings(day(), 3, 20, 100, "request1");
    after.add_postings(&rows);
    let (transfer, legs) = movement(&rows);
    after.movements.get_mut(&transfer).unwrap().extend(legs);
    let (_, diagnostics) = pending(&start(), &after, &[attempt()]);
    assert_counters(&diagnostics["observed_counters"], None, 1, 1);
}

#[test]
fn unlinked_posting_on_out_of_scope_account_violates_shape() {
    let mut after = Fixture::after(day());
    after.unlinked.push(UnlinkedPosting {
        account: 999,
        sequence: 1,
        amount: 100,
        request: "request1".into(),
    });
    let (_, diagnostics) = pending(&start(), &after, &[attempt()]);
    assert_counters(&diagnostics["observed_counters"], None, 0, 1);
}

#[test]
fn verified_close_does_not_erase_open_ledger_mismatch() {
    let mut initial = Fixture::baseline();
    initial.accounts[0].balance = 1001;
    let baseline = Baseline::read(&initial, &names()).unwrap();
    let mut after = Fixture::after(day());
    let (scenario, _) = pending(&baseline, &after, &[attempt()]);
    after.close([900, 300]);
    let error = assert_incomplete(
        baseline.read_daily_close(&after, &scenario),
        "open ledger reconciliation found",
    );
    assert_eq!(
        error.diagnostics["verified_daily_close_dates"],
        json!([day().to_string()])
    );
    assert_eq!(error.diagnostics["pending_daily_close"], json!([]));
    assert_eq!(
        error.diagnostics["open_ledger_coverage"][0]["mismatches"],
        1
    );
    assert_counters(&error.diagnostics["observed_counters"], Some(0), 0, 0);
}

#[test]
fn changed_retained_postings_are_incomplete_at_each_cutoff() {
    let baseline = start();
    let mut after = Fixture::after(day());
    after.postings[0].channel = "MOBILE".into();
    assert_incomplete(
        after.read(&baseline, &[attempt()]),
        "baseline ledger evidence changed",
    );
    after.postings[0].channel = "SYSTEM".into();

    let (scenario, _) = pending(&baseline, &after, &[attempt()]);
    after.close([900, 300]);
    after.postings[1].request = Some("changed".into());
    assert_incomplete(
        baseline.read_daily_close(&after, &scenario),
        "post-scenario ledger evidence changed",
    );
}

#[test]
fn invalid_or_conflicting_attempts_are_incomplete() {
    let baseline = start();
    let after = Fixture::after(day());
    assert_incomplete(after.read(&baseline, &[]), "attempt evidence is empty");
    let wrong_scope = Attempt {
        sender: "outside".into(),
        ..attempt()
    };
    assert_incomplete(
        after.read(&baseline, &[wrong_scope]),
        "account scope are incomplete",
    );
    let invalid = Attempt {
        status: 422,
        ..attempt()
    };
    assert_incomplete(
        after.read(&baseline, &[invalid]),
        "attempt fields are invalid",
    );
    let wrong_amount = Attempt {
        request_id: "replay".into(),
        amount: 99,
        ..attempt()
    };
    assert_incomplete(
        after.read(&baseline, &[attempt(), wrong_amount]),
        "identities conflict",
    );
}

fn bulk_attempts() -> Vec<(String, String, String)> {
    (1..=36_000)
        .map(|i| {
            (
                format!("{i:026}"),
                format!("B{i:019}"),
                format!("C:{i:012}"),
            )
        })
        .collect()
}

#[test]
fn documents_use_typed_clob_expressions_and_sized_bind_chunks() {
    let bulk = serde_json::to_string(&bulk_attempts()).unwrap();
    let unicode = serde_json::to_string(&["a".repeat(3997) + "한글"]).unwrap();
    let documents = [("attempts", bulk), ("requests", unicode)];
    let (sql, binds) = bind_documents("select {attempts}, {requests} from dual", &documents);
    assert!(sql.starts_with("select ("));
    assert!(!sql.contains('{'));
    assert!(!sql.contains("한글"));
    assert!(binds.len() > 500);
    for (document, (_, payload)) in documents.iter().enumerate() {
        let reconstructed: String = binds
            .iter()
            .filter_map(|(name, value)| {
                name.starts_with(&format!("proof_doc_{document}_"))
                    .then_some(*value)
            })
            .collect();
        assert_eq!(&reconstructed, payload);
    }
    for (name, value) in binds {
        assert!(value.len() <= 4000);
        assert!(sql.contains(&format!("TO_CLOB(:{name})")));
    }
}

#[test]
#[ignore = "requires an isolated Oracle 19c fixture and credential environment"]
fn live_oracle_reads_all_36000_attempts_in_a_read_only_snapshot() {
    let attempts = bulk_attempts();
    let bulk = serde_json::to_string(&attempts).unwrap();
    let keys = attempts
        .iter()
        .map(|(request, bank, scope)| (request.as_str(), bank.as_str(), scope.as_str()))
        .collect();
    let request_ids = attempts
        .iter()
        .map(|(request, _, _)| request.as_str())
        .collect();
    let transfers = (1..=36_000).map(|id| 999_999_999_999_999 - id).collect();
    let settings = Settings::from_env().unwrap();
    let rows = settings
        .snapshot("bulk-bind fixture", |snapshot| {
            let (active, started_at) = read_clock(snapshot)?;
            let requests = snapshot.requests(&keys, &started_at)?;
            let movements = snapshot.movements(&request_ids, &transfers)?;
            let unlinked = snapshot.unlinked(&request_ids, active, next_day(active)?)?;
            assert!(requests.is_empty());
            assert!(movements.is_empty());
            assert!(unlinked.is_empty());
            snapshot.rows(
                r#"SELECT COUNT(*), MIN(j.request_id), MAX(j.request_id),
                      MIN(j.bank_tran_id), MAX(j.bank_tran_id),
                      MIN(j.idem_scope), MAX(j.idem_scope)
               FROM JSON_TABLE({attempts}, '$[*]' ERROR ON ERROR COLUMNS (
                   request_id VARCHAR2(26) PATH '$[0]',
                   bank_tran_id VARCHAR2(20) PATH '$[1]',
                   idem_scope VARCHAR2(40) PATH '$[2]'
               )) j"#,
                vec![],
                &[("attempts", bulk)],
                |row| {
                    let count: i64 = row.get(0)?;
                    let columns: [String; 6] = [
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ];
                    Ok((count, columns))
                },
            )
        })
        .unwrap();
    assert_eq!(
        rows,
        vec![(
            36_000,
            [
                format!("{:026}", 1),
                format!("{:026}", 36_000),
                format!("B{:019}", 1),
                format!("B{:019}", 36_000),
                format!("C:{:012}", 1),
                format!("C:{:012}", 36_000),
            ]
        )]
    );
}
