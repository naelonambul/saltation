use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value, json};

use crate::shared::{
    bank::{BankClient, BankError, BankResponse, atm_idempotency_key, new_ulid},
    persona::home_context,
    seed::make_terminals,
    truth::TruthStore,
};

fn checked(response: Result<BankResponse, BankError>, expected: u16) -> Result<Value> {
    let (status, body) = match response {
        Ok(pair) => pair,
        Err(error) => {
            if let (Some(status), Some(body)) = (error.status(), error.body()) {
                bail!("{status} {}", body["rsp_code"].as_str().unwrap_or("None"));
            }
            return Err(error.into());
        }
    };
    if status != expected {
        bail!("{status} {}", body["rsp_code"].as_str().unwrap_or("None"));
    }
    Ok(body)
}

pub async fn smoke(bank: &BankClient, truth: &TruthStore) -> Result<Value> {
    let mut roster = truth.load_roster().await?;
    roster.sort_by(|left, right| {
        left.get_str("customer_no")
            .ok()
            .cmp(&right.get_str("customer_no").ok())
    });
    let customer = roster
        .iter()
        .find(|row| {
            row.get_str("atm_pin").is_ok_and(|pin| !pin.is_empty())
                && row.get_str("account_type").unwrap_or("DEMAND") == "DEMAND"
        })
        .context("seed a demand account with an ATM PIN first")?;
    let terminal = make_terminals().remove(0);
    let mut context = home_context(customer.get_str("customer_no")?);
    context.region = terminal.region.clone();
    let terminal_id = terminal.terminal_id;
    let account_no = customer.get_str("account_no")?;
    let pin = customer.get_str("atm_pin")?;
    let wrong = format!("{:04}", (pin.parse::<u32>()? + 1) % 10_000);
    let mut requests = Map::new();
    let mut request = |name: &str| {
        let id = new_ulid();
        requests.insert(name.to_owned(), json!(id));
        id
    };

    checked(
        bank.atm_start_session(
            &request("wrong_pin"),
            &terminal_id,
            account_no,
            &wrong,
            &context,
        )
        .await,
        422,
    )?;
    let session = checked(
        bank.atm_start_session(&request("start"), &terminal_id, account_no, pin, &context)
            .await,
        200,
    )?;
    let token = session["atm_session_token"]
        .as_str()
        .context("missing ATM session token")?;
    checked(
        bank.atm_withdraw(
            &request("withdraw"),
            token,
            &atm_idempotency_key(),
            10_000,
            &context,
        )
        .await,
        200,
    )?;
    checked(
        bank.atm_deposit(
            &request("deposit"),
            token,
            &atm_idempotency_key(),
            20_000,
            &context,
        )
        .await,
        200,
    )?;
    checked(
        bank.atm_balance(&request("balance"), token, &context).await,
        200,
    )?;
    checked(
        bank.atm_start_session(&request("restart"), &terminal_id, account_no, pin, &context)
            .await,
        200,
    )?;

    Ok(json!({
        "terminal_id": terminal_id, "region": terminal.region,
        "latitude": terminal.latitude, "longitude": terminal.longitude,
        "account_no": account_no, "requests": requests,
    }))
}
