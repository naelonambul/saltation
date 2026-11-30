use std::collections::HashMap;

use anyhow::{Context, Result};
use mongodb::bson::doc;
use serde::Serialize;

use crate::shared::{
    bank::BankClient,
    seed::{
        BATCH, CARD_NETWORK_ID, ClientSeed, client_secret, make_card_fixture, make_clients,
        make_counterparties, make_customers, roster_entry, seed_card_rows, seed_customer_accounts,
        wire_rows,
    },
    truth::TruthStore,
};

pub(crate) use crate::shared::seed::seed_terminals;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct PartySeedCounts {
    pub counterparties: i64,
    pub counterparty_clients: i64,
}

pub async fn seed(
    bank: &BankClient,
    truth: &TruthStore,
    seed: i64,
    count: i64,
    start: i64,
) -> Result<usize> {
    let customers = make_customers(seed, usize::try_from(count.max(0))?, start);
    for batch in customers.chunks(BATCH) {
        let accounts = seed_customer_accounts(bank, batch).await?;
        let mut fintech = HashMap::with_capacity(accounts.len());
        for row in &accounts {
            let account = row["account_no"]
                .as_str()
                .context("invalid seed account_no")?;
            let value = row["fintech_use_num"]
                .as_str()
                .context("invalid seed fintech_use_num")?;
            fintech.insert(account, value);
        }
        let entries = batch
            .iter()
            .map(|customer| {
                let value = fintech
                    .get(customer.account_no.as_str())
                    .context("missing seeded account")?;
                roster_entry(customer, value)
            })
            .collect::<Result<Vec<_>>>()?;
        truth.add_roster(&entries).await?;
    }
    Ok(customers.len())
}

pub async fn seed_parties(bank: &BankClient, seed: i64, count: i64) -> Result<PartySeedCounts> {
    let mut counts = PartySeedCounts::default();
    for batch in make_counterparties(seed, usize::try_from(count.max(0))?).chunks(BATCH) {
        counts.counterparties += bank.seed_counterparties(&wire_rows(batch)?).await?;
    }
    for batch in make_clients(seed).chunks(BATCH) {
        counts.counterparty_clients += bank.seed_counterparty_clients(&wire_rows(batch)?).await?;
    }
    Ok(counts)
}

pub async fn seed_card_fixture(bank: &BankClient, truth: &TruthStore, seed: i64) -> Result<()> {
    let customers = make_card_fixture(seed);
    let roster = seed_card_rows(bank, &customers, "fixture card is not ACTIVE").await?;
    seed_terminals(bank).await?;
    let client = ClientSeed {
        client_id: CARD_NETWORK_ID.to_owned(),
        client_secret: client_secret(),
        institution_code: "901".to_owned(),
        scope: "card",
    };
    bank.seed_counterparty_clients(&wire_rows(std::slice::from_ref(&client))?)
        .await?;
    let id = doc! { "_id": CARD_NETWORK_ID };
    truth
        .card_networks
        .replace_one(
            id,
            doc! { "_id": CARD_NETWORK_ID, "client_secret": client.client_secret },
        )
        .upsert(true)
        .await?;
    let customer_numbers: Vec<_> = customers
        .iter()
        .map(|row| row.customer_no.as_str())
        .collect();
    truth
        .roster
        .delete_many(doc! { "customer_no": { "$in": customer_numbers } })
        .await?;
    truth.add_roster(&roster).await?;
    Ok(())
}
