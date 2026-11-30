mod delivery;
mod stage6;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::random::PythonRandom;

pub(crate) use delivery::{
    client_secret, roster_entry, seed_card_rows, seed_customer_accounts, wire_rows,
};
pub use delivery::{fixture_mapping, seed_terminals, valid_synthetic_card};
pub use stage6::{
    AnalystSeed, CARD_CLIENT_ID, OOB_CLIENT_ID, SENDER_ACCOUNTS, STAGE6_OPENING_BALANCE,
    WorldSeedOptions, WorldSeedPlan, plan_world, seed_world, validate_world_identity,
    world_customer_numbers,
};

pub const BATCH: usize = 200;
pub const BANK_CODE: &str = "998";
pub const CARD_FIXTURE_START: i64 = 97_100_000;
pub const CARD_NETWORK_ID: &str = "card-network";

const FAMILY: [&str; 10] = ["김", "이", "박", "최", "정", "강", "조", "윤", "장", "임"];
const GIVEN: [&str; 10] = [
    "민준", "서연", "도윤", "하은", "지호", "수아", "예준", "지우", "현우", "서윤",
];
const BALANCES: [i64; 4] = [300_000, 1_000_000, 3_000_000, 10_000_000];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CustomerSeed {
    pub customer_no: String,
    pub name: String,
    pub phone: String,
    pub address: String,
    pub customer_type: String,
    pub password: String,
    pub atm_pin: String,
    pub account_no: String,
    pub opening_balance: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CounterpartySeed {
    pub counterparty_type: &'static str,
    pub institution_code: String,
    pub account_no: String,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ClientSeed {
    pub client_id: String,
    pub client_secret: String,
    pub institution_code: String,
    pub scope: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TerminalSeed {
    pub terminal_id: String,
    pub region: String,
    pub location: &'static str,
    pub latitude: &'static str,
    pub longitude: &'static str,
}

fn name(rng: &mut PythonRandom) -> String {
    let family = FAMILY[rng.randbelow(FAMILY.len())];
    let given = GIVEN[rng.randbelow(GIVEN.len())];
    format!("{family}{given}")
}

pub fn make_customers(seed: i64, count: usize, start: i64) -> Vec<CustomerSeed> {
    make_customers_wide(i128::from(seed), count, i128::from(start))
}

fn make_customers_wide(seed: i128, count: usize, start: i128) -> Vec<CustomerSeed> {
    let mut rng = PythonRandom::seeded_int(seed);
    let mut pin_rng = PythonRandom::seeded_str(&format!("{seed}:atm_pin"));
    (0..count)
        .map(|offset| {
            let number = format!("{:08}", start + offset as i128);
            CustomerSeed {
                customer_no: format!("C{number}"),
                name: name(&mut rng),
                phone: format!("010{number}"),
                address: "서울".to_owned(),
                customer_type: "INDIVIDUAL".to_owned(),
                password: format!("pw-{:012x}", rng.getrandbits(48)),
                atm_pin: format!("{:04}", pin_rng.randbelow(10_000)),
                account_no: format!("{BANK_CODE}{number}"),
                opening_balance: BALANCES[rng.randbelow(BALANCES.len())],
            }
        })
        .collect()
}

pub fn make_counterparties(seed: i64, count: usize) -> Vec<CounterpartySeed> {
    let mut rng = PythonRandom::seeded_int(i128::from(seed));
    let kinds = ["EMPLOYER", "MERCHANT", "INDIVIDUAL"];
    (0..count)
        .map(|index| {
            let kind = index % kinds.len();
            let code = 901 + kind;
            CounterpartySeed {
                counterparty_type: kinds[kind],
                institution_code: code.to_string(),
                account_no: format!("{code}{index:013}"),
                name: name(&mut rng),
            }
        })
        .collect()
}

pub fn make_clients(seed: i64) -> Vec<ClientSeed> {
    (901..=903)
        .map(|code| {
            let client_id = format!("cp-{code}");
            ClientSeed {
                client_secret: format!("{:x}", Sha256::digest(format!("{seed}:{client_id}"))),
                client_id,
                institution_code: code.to_string(),
                scope: "oob",
            }
        })
        .collect()
}

pub fn make_terminals() -> Vec<TerminalSeed> {
    [
        ("11", "서울", "37.566500", "126.978000"),
        ("26", "부산", "35.179800", "129.075000"),
        ("27", "대구", "35.871400", "128.601400"),
        ("28", "인천", "37.456300", "126.705200"),
        ("29", "광주", "35.160100", "126.851400"),
        ("30", "대전", "36.350400", "127.384500"),
        ("31", "울산", "35.538400", "129.311400"),
        ("41", "수원", "37.263600", "127.028600"),
        ("42", "춘천", "37.881300", "127.729800"),
        ("43", "청주", "36.642400", "127.489000"),
        ("44", "홍성", "36.601400", "126.660800"),
        ("45", "전주", "35.824200", "127.148000"),
        ("46", "무안", "34.990500", "126.481700"),
        ("47", "안동", "36.568400", "128.729400"),
        ("48", "창원", "35.228000", "128.681100"),
        ("49", "제주", "33.499600", "126.531200"),
        ("50", "세종", "36.480000", "127.289000"),
    ]
    .into_iter()
    .map(|(code, location, latitude, longitude)| TerminalSeed {
        terminal_id: format!("ATM-{code}-001"),
        region: format!("KR-{code}"),
        location,
        latitude,
        longitude,
    })
    .collect()
}

pub fn make_card_fixture(seed: i64) -> Vec<CustomerSeed> {
    let balances = [100_000, 1_000_000, 1_000_000, 1_000_000];
    let mut customers = make_customers(seed, balances.len(), CARD_FIXTURE_START);
    for (customer, balance) in customers.iter_mut().zip(balances) {
        customer.opening_balance = balance;
    }
    customers
}
