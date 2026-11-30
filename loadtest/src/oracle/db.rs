use std::collections::BTreeSet;
use std::time::Duration;

use chrono::{Datelike, NaiveDate, NaiveDateTime};
use oracledb::{Connection, OracleTimestamp, Row, ToDbValue};

use super::ledger::{Account, Close, Leg, Movement, Movements, Posting, Request, UnlinkedPosting};
use super::{Incomplete, Proof, oracle_schema, read_failed, sql};

type DriverResult<T> = Result<T, oracledb::Error>;

const ENV: [&str; 3] = [
    "SALTATION_DB_USER",
    "SALTATION_DB_PASSWORD",
    "SALTATION_DB_CONNECT",
];

pub(super) struct Settings {
    user: String,
    password: String,
    dsn: String,
    schema: String,
}

impl Settings {
    pub fn from_env() -> Proof<Self> {
        let [user, password, dsn] = ENV.map(|name| std::env::var(name).unwrap_or_default());
        Self::new(user, password, dsn, oracle_schema)
    }

    pub(super) fn new(
        user: String,
        password: String,
        dsn: String,
        schema: impl FnOnce() -> Proof<String>,
    ) -> Proof<Self> {
        if user.is_empty() || password.is_empty() || dsn.is_empty() {
            return Err(Incomplete::new(
                "Oracle N-5 requires SALTATION_DB_USER, SALTATION_DB_PASSWORD and SALTATION_DB_CONNECT",
            ));
        }
        if user.eq_ignore_ascii_case("SYS") {
            return Err(Incomplete::new(
                "Oracle N-5 requires a non-SYS database user",
            ));
        }
        Ok(Self {
            user,
            password,
            dsn,
            schema: schema()?,
        })
    }

    pub fn snapshot<T>(
        &self,
        phase: &'static str,
        read: impl FnOnce(&OracleSnapshot) -> Proof<T>,
    ) -> Proof<T> {
        let snapshot = self.open_snapshot(phase).map_err(|_| read_failed(phase))?;
        read(&snapshot)
    }

    fn open_snapshot(&self, phase: &'static str) -> DriverResult<OracleSnapshot> {
        let config = oracledb::Config::default()
            .set_credentials(&self.user, &self.password)
            .set_transport_connect_timeout(Some(Duration::from_secs(60)))
            .set_connect_string(&self.dsn)?;
        let connection = oracledb::connect(config)?;
        connection.set_call_timeout(Some(Duration::from_secs(60)))?;
        for command in self.snapshot_commands() {
            connection.execute(&command, &[])?;
        }
        Ok(OracleSnapshot { connection, phase })
    }

    pub(super) fn snapshot_commands(&self) -> Vec<String> {
        let mut commands = Vec::new();
        if self.user.to_uppercase() != self.schema {
            commands.push(format!(
                "ALTER SESSION SET CURRENT_SCHEMA = {}",
                self.schema
            ));
        }
        commands.push("SET TRANSACTION READ ONLY".into());
        commands
    }
}

pub(super) type AccountIds = BTreeSet<i64>;
pub(super) type RequestIds<'a> = BTreeSet<&'a str>;
pub(super) type AttemptKeys<'a> = BTreeSet<(&'a str, &'a str, &'a str)>;

#[derive(Clone)]
pub(super) struct Clock {
    pub day: Option<NaiveDate>,
    pub rolled: Option<NaiveDate>,
    pub pending: i64,
    pub timestamp: String,
}

pub(super) trait Snapshot {
    fn clock(&self) -> Proof<Vec<Clock>>;
    fn accounts(&self, names: &BTreeSet<String>, first: NaiveDate) -> Proof<Vec<Account>>;
    fn postings(&self, ids: &AccountIds, first: NaiveDate, last: NaiveDate) -> Proof<Vec<Posting>>;
    fn finished(&self, first: NaiveDate, until: NaiveDate) -> Proof<Vec<NaiveDate>>;
    fn closes(&self, ids: &AccountIds, first: NaiveDate, until: NaiveDate) -> Proof<Vec<Close>>;
    fn requests(&self, keys: &AttemptKeys<'_>, started_at: &str) -> Proof<Vec<Request>>;
    fn movements(&self, requests: &RequestIds<'_>, transfers: &BTreeSet<i64>) -> Proof<Movements>;
    fn unlinked(
        &self,
        requests: &RequestIds<'_>,
        first: NaiveDate,
        until: NaiveDate,
    ) -> Proof<Vec<UnlinkedPosting>>;
}

pub(super) struct OracleSnapshot {
    connection: Connection,
    phase: &'static str,
}

impl OracleSnapshot {
    pub(super) fn rows<T>(
        &self,
        query: &str,
        binds: Vec<(&str, &dyn ToDbValue)>,
        documents: &[(&str, String)],
        decode: impl Fn(&Row) -> DriverResult<T>,
    ) -> Proof<Vec<T>> {
        let (query, document_binds) = bind_documents(query, documents);
        let binds: Vec<_> = binds
            .into_iter()
            .chain(
                document_binds
                    .iter()
                    .map(|(name, value)| (name.as_str(), value as &dyn ToDbValue)),
            )
            .collect();
        let rows = || -> DriverResult<Vec<T>> {
            self.connection
                .statement(&query)?
                .fetch_array_size(2_000)
                .build()?
                .query_named(&binds)?
                .map(|row| decode(&row?))
                .collect()
        };
        rows().map_err(|_| read_failed(self.phase))
    }

    fn document(&self, value: &impl serde::Serialize) -> Proof<String> {
        serde_json::to_string(value).map_err(|_| read_failed(self.phase))
    }
}

pub(super) fn bind_documents<'a>(
    query: &str,
    documents: &'a [(&str, String)],
) -> (String, Vec<(String, &'a str)>) {
    let mut query = query.to_owned();
    let mut binds = Vec::new();
    for (document, (name, payload)) in documents.iter().enumerate() {
        let first = binds.len();
        let mut remaining = payload.as_str();
        while !remaining.is_empty() {
            let end = remaining.floor_char_boundary(remaining.len().min(4_000));
            let (chunk, rest) = remaining.split_at(end);
            let index = binds.len() - first;
            binds.push((format!("proof_doc_{document}_{index}"), chunk));
            remaining = rest;
        }
        let expression = clob_expression(&binds[first..]);
        query = query.replace(&format!("{{{name}}}"), &expression);
    }
    (query, binds)
}

fn clob_expression(binds: &[(String, &str)]) -> String {
    match binds {
        [] => "TO_CLOB(NULL)".into(),
        [(name, _)] => format!("TO_CLOB(:{name})"),
        chunks => {
            let (left, right) = chunks.split_at(chunks.len() / 2);
            format!("({} || {})", clob_expression(left), clob_expression(right))
        }
    }
}

fn bind_date(day: NaiveDate) -> OracleTimestamp {
    OracleTimestamp::new_date(day.year() as i16, day.month() as u8, day.day() as u8)
}

fn get_date(row: &Row, index: usize) -> DriverResult<NaiveDate> {
    Ok(NaiveDateTime::try_from(row.get::<OracleTimestamp>(index)?)?.date())
}

fn get_optional_date(row: &Row, index: usize) -> DriverResult<Option<NaiveDate>> {
    row.get::<Option<OracleTimestamp>>(index)?
        .map(|timestamp| Ok(NaiveDateTime::try_from(timestamp)?.date()))
        .transpose()
}

impl Snapshot for OracleSnapshot {
    fn clock(&self) -> Proof<Vec<Clock>> {
        self.rows(sql::CLOCK, vec![], &[], |row| {
            Ok(Clock {
                day: get_optional_date(row, 0)?,
                rolled: get_optional_date(row, 1)?,
                pending: row.get(2)?,
                timestamp: row.get(3)?,
            })
        })
    }

    fn accounts(&self, names: &BTreeSet<String>, first: NaiveDate) -> Proof<Vec<Account>> {
        self.rows(
            sql::SCOPE,
            vec![("first_day", &bind_date(first))],
            &[("accounts", self.document(names)?)],
            |row| {
                Ok(Account {
                    id: row.get(0)?,
                    number: row.get(1)?,
                    customer: row.get(2)?,
                    balance: row.get(3)?,
                    next_sequence: row.get(4)?,
                    status: row.get(5)?,
                    opened: get_date(row, 6)?,
                    prior_sequence: row.get(7)?,
                    prior_balance: row.get(8)?,
                    prior_close: row.get(9)?,
                    prior_verified: row.get(10)?,
                    has_close_history: row.get::<i64>(11)? != 0,
                })
            },
        )
    }

    fn postings(&self, ids: &AccountIds, first: NaiveDate, last: NaiveDate) -> Proof<Vec<Posting>> {
        self.rows(
            sql::LEDGER,
            vec![
                ("first_day", &bind_date(first)),
                ("last_day", &bind_date(last)),
            ],
            &[("accounts", self.document(ids)?)],
            |row| {
                Ok(Posting {
                    account: row.get(0)?,
                    day: get_date(row, 1)?,
                    sequence: row.get(2)?,
                    amount: row.get(3)?,
                    balance: row.get(4)?,
                    request: row.get(5)?,
                    transfer: row.get(6)?,
                    channel: row.get(7)?,
                })
            },
        )
    }

    fn finished(&self, first: NaiveDate, until: NaiveDate) -> Proof<Vec<NaiveDate>> {
        self.rows(
            sql::FINISHED,
            vec![
                ("first_day", &bind_date(first)),
                ("last_day", &bind_date(until)),
            ],
            &[],
            |row| get_date(row, 0),
        )
    }

    fn closes(&self, ids: &AccountIds, first: NaiveDate, until: NaiveDate) -> Proof<Vec<Close>> {
        self.rows(
            sql::CLOSES,
            vec![
                ("first_day", &bind_date(first)),
                ("last_day", &bind_date(until)),
            ],
            &[("accounts", self.document(ids)?)],
            |row| {
                Ok(Close {
                    account: row.get(0)?,
                    day: get_date(row, 1)?,
                    opening: row.get(2)?,
                    closing: row.get(3)?,
                    verified: row.get(4)?,
                })
            },
        )
    }

    fn requests(&self, keys: &AttemptKeys<'_>, started_at: &str) -> Proof<Vec<Request>> {
        self.rows(
            sql::REQUESTS,
            vec![("started_at", &started_at)],
            &[("attempts", self.document(keys)?)],
            |row| {
                Ok(Request {
                    id: row.get(0)?,
                    bank_id: row.get(1)?,
                    scope: row.get(2)?,
                    key: row.get(3)?,
                    kind: row.get(4)?,
                    status: row.get(5)?,
                    day: get_date(row, 6)?,
                    fresh: row.get::<i64>(7)? != 0,
                })
            },
        )
    }

    fn movements(&self, requests: &RequestIds<'_>, transfers: &BTreeSet<i64>) -> Proof<Movements> {
        let rows = self.rows(
            sql::MOVEMENTS,
            vec![],
            &[
                ("requests", self.document(requests)?),
                ("transfers", self.document(transfers)?),
            ],
            |row| {
                let movement = Movement {
                    id: row.get(0)?,
                    request: row.get(1)?,
                    bank_id: row.get(2)?,
                    kind: row.get(3)?,
                    amount: row.get(4)?,
                };
                let leg = if let Some(account) = row.get::<Option<i64>>(5)? {
                    Some(Leg {
                        account,
                        sequence: row.get(6)?,
                        amount: row.get(7)?,
                        request: row.get(8)?,
                        day: get_date(row, 9)?,
                    })
                } else {
                    None
                };
                Ok((movement, leg))
            },
        )?;
        let mut movements = Movements::new();
        for (movement, leg) in rows {
            movements.entry(movement).or_default().extend(leg);
        }
        Ok(movements)
    }

    fn unlinked(
        &self,
        requests: &RequestIds<'_>,
        first: NaiveDate,
        until: NaiveDate,
    ) -> Proof<Vec<UnlinkedPosting>> {
        self.rows(
            sql::UNLINKED,
            vec![
                ("first_day", &bind_date(first)),
                ("until_day", &bind_date(until)),
            ],
            &[("requests", self.document(requests)?)],
            |row| {
                Ok(UnlinkedPosting {
                    account: row.get(0)?,
                    sequence: row.get(1)?,
                    amount: row.get(2)?,
                    request: row.get(3)?,
                })
            },
        )
    }
}
