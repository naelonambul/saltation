use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, FixedOffset};
use mongodb::bson::{Document, doc};
use mongodb::error::ErrorKind;
use serde::Serialize;
use serde_json::json;

use super::delivery::{client_secret, seed_card_rows, wire_rows};
use super::{
    BANK_CODE, BATCH, ClientSeed, CounterpartySeed, CustomerSeed, make_customers_wide,
    seed_terminals,
};
use crate::shared::{bank::BankClient, planning, truth::TruthStore};

pub const CARD_CLIENT_ID: &str = "stage6-card";
pub const OOB_CLIENT_ID: &str = "stage6-oob";
pub const SENDER_ACCOUNTS: [(&str, &str); 3] = [
    ("salary", "9016000000000001"),
    ("settlement", "9016000000000002"),
    ("unrelated", "9016000000000003"),
];
pub const STAGE6_OPENING_BALANCE: i64 = 20_000_000;
const ANALYST_BATCH: usize = 100;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AnalystSeed {
    pub analyst_no: String,
    pub name: String,
    pub password: String,
}

pub struct WorldSeedOptions<'a> {
    pub seed: i64,
    pub population: usize,
    pub start: i64,
    pub dormant: &'a BTreeSet<String>,
    pub preparation_at: DateTime<FixedOffset>,
    pub first_at: DateTime<FixedOffset>,
    pub analysts: &'a [AnalystSeed],
    pub run_id: Option<&'a str>,
}

pub struct WorldSeedPlan<'a> {
    pub numbers: Vec<String>,
    seed: i64,
    start: i64,
    dormant: &'a BTreeSet<String>,
}

impl WorldSeedPlan<'_> {
    pub fn customer_batches(
        &self,
        preparing: bool,
    ) -> impl Iterator<Item = Vec<CustomerSeed>> + '_ {
        self.numbers
            .chunks(BATCH)
            .enumerate()
            .filter_map(move |(index, slots)| {
                let belongs = |number: &str| self.dormant.contains(number) == preparing;
                if !slots.iter().any(|number| belongs(number)) {
                    return None;
                }
                let start = i128::from(self.start) + (index * BATCH) as i128;
                let customers =
                    make_customers_wide(i128::from(self.seed) + start, slots.len(), start)
                        .into_iter()
                        .filter(|row| belongs(&row.customer_no))
                        .map(|mut row| {
                            row.opening_balance =
                                if preparing { 0 } else { STAGE6_OPENING_BALANCE };
                            row
                        })
                        .collect();
                Some(customers)
            })
    }
}

pub fn world_customer_numbers(population: usize, start: i64) -> Result<Vec<String>> {
    let start =
        usize::try_from(start).context("Stage 6 customer slots must fit in eight digits")?;
    planning::world_customer_numbers(population, start)
}

pub fn plan_world<'a>(options: &WorldSeedOptions<'a>) -> Result<WorldSeedPlan<'a>> {
    ensure!(
        options.first_at >= options.preparation_at,
        "Stage 6 preparation and first workload times must be ordered and timezone-aware"
    );
    let numbers = world_customer_numbers(options.population, options.start)?;
    ensure!(
        options
            .dormant
            .iter()
            .all(|number| numbers.binary_search(number).is_ok()),
        "Stage 6 dormant cohort contains a customer outside the world"
    );
    let mut analysts = HashSet::new();
    ensure!(
        options
            .analysts
            .iter()
            .all(|row| analysts.insert(&row.analyst_no)),
        "Stage 6 analyst numbers must be unique"
    );
    Ok(WorldSeedPlan {
        numbers,
        seed: options.seed,
        start: options.start,
        dormant: options.dormant,
    })
}

pub fn validate_world_identity(
    numbers: &[String],
    roster: &[Document],
    expected_digest: Option<&str>,
) -> Result<String> {
    let mut people: HashMap<_, _> = roster
        .iter()
        .map(|row| Ok((row.get_str("customer_no")?, row)))
        .collect::<Result<_>>()?;
    ensure!(
        people.len() == numbers.len() && roster.len() == numbers.len(),
        "protected roster does not match planned customer slots"
    );
    let mut identity = Vec::with_capacity(numbers.len());
    for number in numbers {
        let row = people
            .remove(number.as_str())
            .context("protected roster does not match planned customer slots")?;
        identity.push([
            number.as_str(),
            row.get_str("account_no")
                .context("invalid protected roster account_no")?,
            row.get_str("phone")
                .context("invalid protected roster phone")?,
            row.get_str("fintech_use_num")
                .context("invalid protected roster fintech_use_num")?,
            row.get_str("card_no")
                .context("invalid protected roster card_no")?,
        ]);
    }
    let digest = planning::raw_digest(&json!(identity));
    ensure!(
        expected_digest.is_none_or(|expected| expected == digest),
        "protected roster identities changed since provisioning"
    );
    Ok(digest)
}

async fn ensure_slots_available(truth: &TruthStore, numbers: &[String]) -> Result<()> {
    for slots in numbers.chunks(BATCH) {
        let accounts: Vec<_> = slots
            .iter()
            .map(|number| format!("{BANK_CODE}{}", &number[1..]))
            .collect();
        let phones: Vec<_> = slots
            .iter()
            .map(|number| format!("010{}", &number[1..]))
            .collect();
        let reserved = truth
            .roster
            .find_one(doc! {
                "$or": [
                    { "customer_no": { "$in": slots.to_vec() } },
                    { "account_no": { "$in": accounts } },
                    { "phone": { "$in": phones } },
                ],
            })
            .projection(doc! { "_id": 1 })
            .await?;
        ensure!(reserved.is_none(), "Stage 6 roster slots already reserved");
    }
    Ok(())
}

async fn reserve_credentials(truth: &TruthStore, run_id: Option<&str>) -> Result<[ClientSeed; 2]> {
    let clients =
        [(CARD_CLIENT_ID, "card"), (OOB_CLIENT_ID, "oob")].map(|(id, scope)| ClientSeed {
            client_id: id.to_owned(),
            client_secret: client_secret(),
            institution_code: "901".to_owned(),
            scope,
        });
    let reserved = truth
        .card_networks
        .find_one(doc! { "_id": { "$in": [CARD_CLIENT_ID, OOB_CLIENT_ID] } })
        .projection(doc! { "_id": 1 })
        .await?;
    ensure!(
        reserved.is_none(),
        "Stage 6 world credentials already reserved"
    );

    let senders: Document = SENDER_ACCOUNTS
        .into_iter()
        .map(|(role, account)| (role.to_owned(), account.into()))
        .collect();
    let mut documents = clients.each_ref().map(|client| {
        doc! { "_id": &client.client_id, "client_secret": &client.client_secret }
    });
    documents[1].insert("sender_accounts", senders);
    if let Some(run_id) = run_id {
        for document in &mut documents {
            document.insert("world_run_id", run_id);
        }
    }
    if let Err(error) = truth
        .card_networks
        .insert_many(documents)
        .ordered(true)
        .await
    {
        if matches!(
            error.kind.as_ref(),
            ErrorKind::InsertMany(_) | ErrorKind::BulkWrite(_)
        ) {
            bail!("Stage 6 world credential reservation failed");
        }
        return Err(error.into());
    }
    Ok(clients)
}

async fn seed_cohort(
    bank: &BankClient,
    truth: &TruthStore,
    plan: &WorldSeedPlan<'_>,
    preparing: bool,
    run_id: Option<&str>,
) -> Result<()> {
    for batch in plan.customer_batches(preparing) {
        let mut roster = seed_card_rows(bank, &batch, "Stage 6 card is not ACTIVE").await?;
        for row in &mut roster {
            row.insert("protected", true);
            if let Some(run_id) = run_id {
                row.insert("world_run_id", run_id);
            }
        }
        truth
            .add_roster(&roster)
            .await
            .context("Stage 6 protected roster insert failed")?;
    }
    Ok(())
}

pub async fn seed_world(
    bank: &BankClient,
    truth: &TruthStore,
    options: &WorldSeedOptions<'_>,
) -> Result<()> {
    let plan = plan_world(options)?;
    ensure_slots_available(truth, &plan.numbers).await?;
    let clients = reserve_credentials(truth, options.run_id).await?;

    bank.clock_set(&planning::isoformat(&options.preparation_at))
        .await?;
    seed_cohort(bank, truth, &plan, true, options.run_id).await?;
    if options.first_at > options.preparation_at {
        bank.clock_set(&planning::isoformat(&options.first_at))
            .await?;
    }
    seed_cohort(bank, truth, &plan, false, options.run_id).await?;

    seed_terminals(bank).await?;
    let counterparties = [
        ("EMPLOYER", "가람 서비스"),
        ("MERCHANT", "누리 상점"),
        ("INDIVIDUAL", "한결"),
    ]
    .into_iter()
    .zip(SENDER_ACCOUNTS)
    .map(|((kind, name), (_, account))| CounterpartySeed {
        institution_code: "901".to_owned(),
        account_no: account.to_owned(),
        counterparty_type: kind,
        name: name.to_owned(),
    })
    .collect::<Vec<_>>();
    let created = bank
        .seed_counterparties(&wire_rows(&counterparties)?)
        .await?;
    ensure!(
        created == counterparties.len() as i64,
        "Stage 6 counterparty seed conflicted with existing accounts"
    );
    let created = bank
        .seed_counterparty_clients(&wire_rows(&clients)?)
        .await?;
    ensure!(
        created == clients.len() as i64,
        "Stage 6 counterparty client seed conflicted with existing clients"
    );
    for batch in options.analysts.chunks(ANALYST_BATCH) {
        let created = bank.seed_analysts(&wire_rows(batch)?).await?;
        ensure!(
            created == batch.len() as i64,
            "Stage 6 analyst seed count did not match the requested batch"
        );
    }
    Ok(())
}
