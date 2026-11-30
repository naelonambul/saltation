use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::RangeInclusive;

use chrono::NaiveDate;

use crate::workload::Attempt;

use super::{Incomplete, Proof, valid_length};

#[derive(Clone)]
pub(super) struct Account {
    pub id: i64,
    pub number: String,
    pub customer: i64,
    pub balance: i64,
    pub next_sequence: i64,
    pub status: String,
    pub opened: NaiveDate,
    pub prior_sequence: i64,
    pub prior_balance: i64,
    pub prior_close: Option<i64>,
    pub prior_verified: Option<String>,
    pub has_close_history: bool,
}

impl Account {
    pub fn next_sequence(&self) -> (i64, i64) {
        (self.id, self.next_sequence)
    }
}

pub(super) type Accounts = BTreeMap<String, Account>;
pub(super) type Mismatches = HashSet<(i64, NaiveDate)>;

pub(super) struct Ledger {
    pub postings: Vec<Posting>,
    pub mismatches: Mismatches,
    pub next_sequences: HashMap<i64, i64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Posting {
    pub account: i64,
    pub day: NaiveDate,
    pub sequence: i64,
    pub amount: i64,
    pub balance: i64,
    pub request: Option<String>,
    pub transfer: Option<i64>,
    pub channel: String,
}

#[derive(Clone)]
pub(super) struct Close {
    pub account: i64,
    pub day: NaiveDate,
    pub opening: i64,
    pub closing: i64,
    pub verified: String,
}

#[derive(Clone)]
pub(super) struct Request {
    pub id: String,
    pub bank_id: Option<String>,
    pub scope: Option<String>,
    pub key: Option<String>,
    pub kind: String,
    pub status: String,
    pub day: NaiveDate,
    pub fresh: bool,
}

impl Request {
    fn identity(&self) -> Option<(&str, &str)> {
        Some((self.scope.as_deref()?, self.key.as_deref()?))
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct Movement {
    pub id: i64,
    pub request: Option<String>,
    pub bank_id: Option<String>,
    pub kind: String,
    pub amount: i64,
}

#[derive(Clone)]
pub(super) struct Leg {
    pub account: i64,
    pub sequence: i64,
    pub amount: i64,
    pub request: Option<String>,
    pub day: NaiveDate,
}

pub(super) type Movements = HashMap<Movement, Vec<Leg>>;

#[derive(Clone)]
pub(super) struct UnlinkedPosting {
    pub account: i64,
    pub sequence: i64,
    pub amount: i64,
    pub request: String,
}

#[derive(Eq, Hash, PartialEq)]
pub(super) struct AttemptKey {
    pub scope: String,
    pub bank_id: String,
}

impl AttemptKey {
    fn identity(&self) -> (&str, &str) {
        (&self.scope, &self.bank_id)
    }
}

pub(super) struct SentAttempt {
    pub request: String,
    pub key: AttemptKey,
    sender: i64,
    receiver: i64,
    amount: i64,
    succeeded: bool,
    business_rejection: bool,
}

pub(super) fn reconcile(
    accounts: &Accounts,
    postings: &[Posting],
    first: NaiveDate,
    last: NaiveDate,
    closes: &[Close],
    open_day: Option<NaiveDate>,
) -> Proof<Mismatches> {
    let stored: HashMap<_, _> = closes.iter().map(|c| ((c.account, c.day), c)).collect();
    let mut mismatches: Mismatches = stored
        .iter()
        .filter_map(|(key, close)| (close.verified != "Y").then_some(*key))
        .collect();
    let mut by_day = HashMap::<_, Vec<_>>::new();
    for posting in postings {
        by_day
            .entry((posting.account, posting.day))
            .or_default()
            .push(posting);
    }
    for account in accounts.values() {
        let mut balance = i128::from(account.prior_balance);
        let mut sequence = i128::from(account.prior_sequence) + 1;
        if let Some(prior_close) = account.prior_close {
            if prior_close != account.prior_balance
                || account.prior_verified.as_deref() != Some("Y")
            {
                mismatches.insert((account.id, first));
            }
        } else if account.has_close_history && account.opened < first {
            return Err(Incomplete::new(
                "Oracle N-5 previous daily close evidence is missing",
            ));
        }

        for day in first.iter_days().take_while(|day| *day <= last) {
            let key = (account.id, day);
            let opening = balance;
            for posting in by_day.get(&key).into_iter().flatten() {
                balance += i128::from(posting.amount);
                if i128::from(posting.balance) != balance
                    || i128::from(posting.sequence) != sequence
                    || posting.transfer.is_none()
                    || (posting.request.is_none() && posting.channel != "SYSTEM")
                {
                    mismatches.insert(key);
                }
                sequence += 1;
            }
            if Some(day) == open_day {
                if (balance, sequence)
                    != (
                        i128::from(account.balance),
                        i128::from(account.next_sequence),
                    )
                {
                    mismatches.insert(key);
                }
            } else {
                let close = stored.get(&key).ok_or_else(|| {
                    Incomplete::new("Oracle N-5 daily close account evidence is missing")
                })?;
                if (i128::from(close.opening), i128::from(close.closing)) != (opening, balance) {
                    mismatches.insert(key);
                }
            }
        }
    }
    Ok(mismatches)
}

pub(super) fn validate_attempts(
    records: &[Attempt],
    accounts: &Accounts,
) -> Proof<Vec<SentAttempt>> {
    if records.is_empty() {
        return Err(Incomplete::new("Oracle N-5 attempt evidence is empty"));
    }
    let mut sent = Vec::with_capacity(records.len());
    let mut by_request = HashMap::new();
    let mut by_key = HashMap::new();
    for record in records {
        let (Some(sender), Some(receiver)) =
            (accounts.get(&record.sender), accounts.get(&record.receiver))
        else {
            return Err(Incomplete::new(
                "Oracle N-5 attempt fields or account scope are incomplete",
            ));
        };
        let attempt = validate_attempt(record, sender, receiver)?;
        let key = (sender.customer, record.bank_tran_id.as_str());
        let shape = (attempt.sender, attempt.receiver, attempt.amount);
        if *by_request.entry(record.request_id.as_str()).or_insert(key) != key
            || *by_key.entry(key).or_insert(shape) != shape
        {
            return Err(Incomplete::new("Oracle N-5 attempt identities conflict"));
        }
        sent.push(attempt);
    }
    Ok(sent)
}

fn validate_attempt(record: &Attempt, sender: &Account, receiver: &Account) -> Proof<SentAttempt> {
    let rejected = record
        .business_rejection
        .as_ref()
        .is_some_and(|reason| !reason.is_empty());
    if !valid_length(&record.request_id, 26)
        || !valid_length(&record.bank_tran_id, 20)
        || !(1..=999_999_999_999).contains(&record.amount)
        || (record.status != 0 && !(100..=599).contains(&record.status))
        || (record.succeeded && (record.status != 200 || rejected))
        || (rejected && record.status != 422)
        || record.sender == record.receiver
    {
        return Err(Incomplete::new("Oracle N-5 attempt fields are invalid"));
    }
    Ok(SentAttempt {
        request: record.request_id.clone(),
        key: AttemptKey {
            scope: format!("C:{}", sender.customer),
            bank_id: record.bank_tran_id.clone(),
        },
        sender: sender.id,
        receiver: receiver.id,
        amount: record.amount,
        succeeded: record.succeeded,
        business_rejection: rejected,
    })
}

pub(super) fn check_movements(
    attempts: &[SentAttempt],
    requests: &HashMap<String, Request>,
    movements: &Movements,
    unlinked: &[UnlinkedPosting],
    baseline_sequences: &HashMap<i64, i64>,
    days: RangeInclusive<NaiveDate>,
) -> Proof<(usize, usize)> {
    let by_key: HashMap<_, _> = attempts.iter().map(|a| (a.key.identity(), a)).collect();
    let mut request_keys: HashMap<_, _> = attempts
        .iter()
        .map(|a| (a.request.as_str(), a.key.identity()))
        .collect();
    let mut canonical = HashMap::new();
    for request in requests.values() {
        if let Some(key) = request.identity()
            && by_key.contains_key(&key)
        {
            canonical.insert(key, request);
            request_keys.entry(&request.id).or_insert(key);
        }
    }
    let mut bank_keys = HashMap::<_, Vec<_>>::new();
    for &key in by_key.keys() {
        bank_keys.entry(key.1).or_default().push(key);
    }
    let mut transfer_counts = HashMap::<_, usize>::new();
    let mut posting_roles = HashMap::<_, usize>::new();
    let mut violations = HashSet::new();
    let mut violations_by_attempt = HashSet::new();
    let mut counted_legs = HashSet::new();
    for (movement, legs) in movements {
        let request_id = movement.request.as_deref();
        let key = if let Some(&key) = request_id.and_then(|id| request_keys.get(id)) {
            key
        } else {
            match movement
                .bank_id
                .as_deref()
                .and_then(|id| bank_keys.get(id))
                .map(Vec::as_slice)
            {
                Some(&[key]) => key,
                None if movement.kind != "transfer" => continue,
                _ => {
                    return Err(Incomplete::new(
                        "Oracle N-5 could not attribute a scoped transfer",
                    ));
                }
            }
        };
        let expected = by_key[&key];
        *transfer_counts.entry(key).or_default() += 1;
        for leg in legs {
            counted_legs.insert((key, leg.account, leg.sequence));
            *posting_roles
                .entry((key, leg.account, leg.amount > 0))
                .or_default() += usize::from(leg.amount != 0);
            if baseline_sequences
                .get(&leg.account)
                .is_some_and(|start| leg.sequence < *start)
            {
                return Err(Incomplete::new(
                    "Oracle N-5 posting evidence predates the scenario",
                ));
            }
        }
        let request_valid = request_id.and_then(|id| requests.get(id)).is_some_and(|r| {
            r.status == "DONE"
                && r.kind == "TRANSFER"
                && r.bank_id.as_deref() == Some(expected.key.bank_id.as_str())
                && r.identity() == Some(key)
        });
        let expected_legs = [
            (expected.sender, -expected.amount),
            (expected.receiver, expected.amount),
        ];
        let legs_valid = match legs.as_slice() {
            [first, second] => {
                let actual = [
                    (first.account, first.amount),
                    (second.account, second.amount),
                ];
                actual == expected_legs || actual == [expected_legs[1], expected_legs[0]]
            }
            _ => false,
        };
        if !request_valid
            || movement.kind != "transfer"
            || movement.amount != expected.amount
            || movement.bank_id.as_deref() != Some(expected.key.bank_id.as_str())
            || !legs_valid
            || legs
                .iter()
                .any(|leg| leg.request != movement.request || !days.contains(&leg.day))
        {
            violations.insert(movement.id);
        }
    }

    let movement_requests: HashSet<_> = movements
        .keys()
        .filter_map(|m| m.request.as_deref())
        .collect();
    for posting in unlinked {
        let key = *request_keys
            .get(posting.request.as_str())
            .ok_or_else(|| Incomplete::new("Oracle N-5 could not attribute a scoped posting"))?;
        if !counted_legs.contains(&(key, posting.account, posting.sequence)) {
            *posting_roles
                .entry((key, posting.account, posting.amount > 0))
                .or_default() += usize::from(posting.amount != 0);
        }
        violations_by_attempt.insert(key);
    }

    for attempt in attempts {
        let key = attempt.key.identity();
        let request = requests
            .get(&attempt.request)
            .or_else(|| canonical.get(&key).copied())
            .ok_or_else(|| {
                Incomplete::new("Oracle N-5 attempt outcome is missing or unresolved")
            })?;
        if request.kind != "TRANSFER"
            || request.bank_id.as_deref() != Some(attempt.key.bank_id.as_str())
            || !matches!(request.status.as_str(), "DONE" | "REJECTED")
            || (request.scope.is_some() && request.identity() != Some(key))
            || (attempt.succeeded && request.status != "DONE")
            || (attempt.business_rejection && request.status != "REJECTED")
            || (request.status == "DONE" && !movement_requests.contains(request.id.as_str()))
        {
            violations_by_attempt.insert(key);
        }
    }
    let duplicates: HashSet<_> = transfer_counts
        .into_iter()
        .chain(
            posting_roles
                .into_iter()
                .map(|((key, _, _), count)| (key, count)),
        )
        .filter_map(|(key, count)| (count > 1).then_some(key))
        .collect();
    Ok((
        duplicates.len(),
        violations.len() + violations_by_attempt.len(),
    ))
}
