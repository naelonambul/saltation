use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use mongodb::bson::{self, Document};
use serde::Serialize;
use serde_json::{Value, json};
use ulid::Ulid;

use super::{CustomerSeed, make_terminals};
use crate::shared::bank::BankClient;

pub(crate) fn wire_rows<T: Serialize>(rows: &[T]) -> Result<Vec<Value>> {
    rows.iter()
        .map(|row| serde_json::to_value(row).map_err(Into::into))
        .collect()
}

pub(crate) async fn seed_customer_accounts(
    bank: &BankClient,
    batch: &[CustomerSeed],
) -> Result<Vec<Value>> {
    let customers: Vec<_> = batch
        .iter()
        .map(|row| {
            json!({
                "customer_no": row.customer_no,
                "name": row.name,
                "phone": row.phone,
                "address": row.address,
                "customer_type": row.customer_type,
                "password": row.password,
            })
        })
        .collect();
    bank.seed_customers(&customers).await?;
    let accounts: Vec<_> = batch
        .iter()
        .map(|row| {
            json!({
                "customer_no": row.customer_no,
                "account_no": row.account_no,
                "atm_pin": row.atm_pin,
                "opening_balance": row.opening_balance,
            })
        })
        .collect();
    Ok(bank.seed_accounts(&accounts).await?)
}

pub(crate) fn roster_entry(customer: &CustomerSeed, fintech: &str) -> Result<Document> {
    let mut row = bson::to_document(customer)?;
    row.insert("fintech_use_num", fintech);
    Ok(row)
}

pub async fn seed_terminals(bank: &BankClient) -> Result<usize> {
    Ok(bank
        .seed_atm_terminals(&wire_rows(&make_terminals())?)
        .await?)
}

pub fn fixture_mapping<'a>(
    rows: &'a [Value],
    expected: &HashSet<&str>,
    field: &str,
    valid: impl Fn(&str) -> bool,
) -> Result<HashMap<&'a str, &'a str>> {
    let mut mapping = HashMap::with_capacity(rows.len());
    let mut unique_values = HashSet::with_capacity(rows.len());
    for row in rows {
        ensure!(row.is_object(), "invalid fixture mapping for {field}");
        let account = row["account_no"]
            .as_str()
            .filter(|account| expected.contains(account) && !mapping.contains_key(account))
            .with_context(|| {
                format!("unknown, malformed or duplicate fixture account for {field}")
            })?;
        let value = row[field]
            .as_str()
            .filter(|value| valid(value))
            .with_context(|| format!("invalid fixture {field}"))?;
        mapping.insert(account, value);
        unique_values.insert(value);
    }
    ensure!(
        mapping.len() == expected.len() && unique_values.len() == expected.len(),
        "incomplete or duplicate fixture mapping for {field}"
    );
    Ok(mapping)
}

pub fn valid_synthetic_card(card_no: &str) -> bool {
    if card_no.len() != 16
        || !card_no.starts_with("0000")
        || !card_no.bytes().all(|byte| byte.is_ascii_digit())
    {
        return false;
    }
    let total: u16 = card_no
        .bytes()
        .enumerate()
        .map(|(index, byte)| {
            let digit = u16::from(byte - b'0');
            if index % 2 == 0 {
                let doubled = digit * 2;
                doubled / 10 + doubled % 10
            } else {
                digit
            }
        })
        .sum();
    total.is_multiple_of(10)
}

pub(crate) async fn seed_card_rows(
    bank: &BankClient,
    batch: &[CustomerSeed],
    inactive_error: &str,
) -> Result<Vec<Document>> {
    let expected = batch.iter().map(|row| row.account_no.as_str()).collect();
    let accounts = seed_customer_accounts(bank, batch).await?;
    let fintech = fixture_mapping(&accounts, &expected, "fintech_use_num", |value| {
        value.chars().count() == 24
    })?;
    let requests: Vec<_> = batch
        .iter()
        .map(|row| json!({"account_no": row.account_no, "status": "ACTIVE"}))
        .collect();
    let cards = bank.seed_cards(&requests).await?;
    let numbers = fixture_mapping(&cards, &expected, "card_no", valid_synthetic_card)?;
    ensure!(
        cards.iter().all(|card| card["status"] == "ACTIVE"),
        "{inactive_error}"
    );

    batch
        .iter()
        .map(|customer| {
            let account = customer.account_no.as_str();
            let mut roster = roster_entry(customer, fintech[account])?;
            roster.insert("card_no", numbers[account]);
            Ok(roster)
        })
        .collect()
}

pub(crate) fn client_secret() -> String {
    (0..4)
        .map(|_| format!("{:016x}", Ulid::new().random() as u64))
        .collect()
}
