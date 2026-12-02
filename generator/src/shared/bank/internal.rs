use serde_json::{Value, json};

use super::{BankClient, BankError, BankResponse, Context, Operation, operations::*};

impl BankClient {
    pub async fn seed_customers(&self, customers: &[Value]) -> Result<(), BankError> {
        self.seed(SEED_CUSTOMERS, "customers", customers).await?;
        Ok(())
    }

    pub async fn seed_accounts(&self, accounts: &[Value]) -> Result<Vec<Value>, BankError> {
        list(
            self.seed(SEED_ACCOUNTS, "accounts", accounts).await?,
            "accounts",
        )
    }

    pub async fn seed_cards(&self, items: &[Value]) -> Result<Vec<Value>, BankError> {
        list(self.seed(SEED_CARDS, "cards", items).await?, "cards")
    }

    pub async fn seed_analysts(&self, items: &[Value]) -> Result<i64, BankError> {
        integer(
            &self.seed(SEED_ANALYSTS, "analysts", items).await?,
            "created",
        )
    }

    pub async fn seed_counterparties(&self, items: &[Value]) -> Result<i64, BankError> {
        integer(
            &self
                .seed(SEED_COUNTERPARTIES, "counterparties", items)
                .await?,
            "created",
        )
    }

    pub async fn seed_counterparty_clients(&self, items: &[Value]) -> Result<i64, BankError> {
        integer(
            &self
                .seed(SEED_COUNTERPARTY_CLIENTS, "counterparty_clients", items)
                .await?,
            "created",
        )
    }

    pub async fn seed_atm_terminals(&self, items: &[Value]) -> Result<usize, BankError> {
        let body = self
            .seed(SEED_ATM_TERMINALS, "atm_terminals", items)
            .await?;
        let credentials: std::collections::HashMap<String, String> =
            serde_json::from_value(body["credentials"].clone())
                .map_err(|_| BankError::Field("credentials"))?;
        if !items.iter().all(|item| {
            item["terminal_id"]
                .as_str()
                .and_then(|id| credentials.get(id))
                .is_some_and(|s| !s.is_empty())
        }) {
            return Err(BankError::Field("credentials"));
        }
        let count = credentials.len();
        self.terminals.lock().unwrap().extend(credentials);
        Ok(count)
    }

    pub async fn preflight(&self) -> anyhow::Result<()> {
        let operation = Operation {
            method: reqwest::Method::GET,
            path: "/internal/v1/sim/preflight",
            statuses: &[200],
        };
        let response = self
            .request(&operation, None, None, None, None)
            .send()
            .await?;
        anyhow::ensure!(
            response.status() == 200,
            "generator preflight returned HTTP {}",
            response.status()
        );
        let body: Value = response.json().await?;
        anyhow::ensure!(
            body["listener"] == "generator" && body["human"] == false,
            "generator preflight requires listener=generator and human=false"
        );
        Ok(())
    }

    async fn seed(
        &self,
        operation: Operation,
        field: &str,
        items: &[Value],
    ) -> Result<Value, BankError> {
        let request = self
            .request(&operation, None, None, None, None)
            .json(&json!({field: items}));
        Ok(self.send(operation, request).await?.1)
    }

    pub async fn outbox_backlog(&self) -> Result<i64, BankError> {
        let request = self.request(&OUTBOX_BACKLOG, None, None, None, None);
        let (_, body) = self.send(OUTBOX_BACKLOG, request).await?;
        integer(&body, "undelivered")
    }

    pub async fn clock(&self) -> Result<Value, BankError> {
        let request = self.request(&CLOCK, None, None, None, None);
        Ok(self.send(CLOCK, request).await?.1)
    }

    pub async fn clock_set(&self, business_time: &str) -> Result<Value, BankError> {
        let request = self
            .request(&CLOCK_SET, None, None, None, None)
            .timeout(self.clock_timeout)
            .json(&json!({"business_time": business_time}));
        Ok(self.send(CLOCK_SET, request).await?.1)
    }

    pub async fn clock_advance(&self, seconds: i64) -> Result<Value, BankError> {
        let request = self
            .request(&CLOCK_ADVANCE, None, None, None, None)
            .timeout(self.clock_timeout)
            .json(&json!({"seconds": seconds}));
        Ok(self.send(CLOCK_ADVANCE, request).await?.1)
    }

    pub async fn go_live(&self) -> Result<Value, BankError> {
        let request = self
            .request(&GO_LIVE, None, None, None, None)
            .timeout(self.clock_timeout);
        Ok(self.send(GO_LIVE, request).await?.1)
    }

    pub async fn sms(
        &self,
        phone: &str,
        request_id: Option<&str>,
        ctx: Option<&Context>,
    ) -> Result<Option<Value>, BankError> {
        let path = SMS.resolve("{phone}", phone);
        let request = self.request(&SMS, Some(&path), request_id, None, ctx);
        let (status, body) = self.send(SMS, request).await?;
        Ok((status != 404).then_some(body))
    }

    pub async fn deposit_identity(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        deposit_id: &str,
    ) -> Result<BankResponse, BankError> {
        let path = DEPOSIT_IDENTITY.resolve("{deposit_id}", deposit_id);
        let request = self.request(
            &DEPOSIT_IDENTITY,
            Some(&path),
            Some(request_id),
            Some(token),
            Some(ctx),
        );
        self.send(DEPOSIT_IDENTITY, request).await
    }
}

pub(super) fn list(mut body: Value, field: &'static str) -> Result<Vec<Value>, BankError> {
    match body[field].take() {
        Value::Array(items) => Ok(items),
        _ => Err(BankError::Field(field)),
    }
}

fn integer(body: &Value, field: &'static str) -> Result<i64, BankError> {
    let value = &body[field];
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        .or_else(|| {
            value
                .as_f64()
                .and_then(|value| value.trunc().to_string().parse().ok())
        })
        .or_else(|| value.as_bool().map(i64::from))
        .ok_or(BankError::Field(field))
}
