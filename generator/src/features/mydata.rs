use crate::shared::{
    bank::{BankClient, new_ulid},
    persona::home_context,
    truth::{Label, RecoveryJournal, TruthStore},
};
use anyhow::{Context as _, Result, ensure};
use mongodb::bson::{Document, doc, to_document};
use serde_json::{Value, json};

struct Actor<'a> {
    journal: &'a RecoveryJournal,
    operations: Document,
    progress: Document,
    run_id: &'a str,
    label: &'a str,
    instance: Option<String>,
    actor: usize,
    sequence: usize,
}

impl Actor<'_> {
    async fn begin(
        &mut self,
        name: &str,
        subject_type: &str,
        subject_id: &str,
    ) -> Result<Document> {
        let op = if let Ok(op) = self.operations.get_document(name) {
            op.clone()
        } else {
            let op = doc! {"state":"planned","request_id":new_ulid(),"idempotency_key":new_ulid(),"subject_type":subject_type,"subject_id":subject_id,"label":self.label,"instance":self.instance.clone()};
            self.journal.prepare(name, op.clone()).await?;
            self.operations.insert(name, op.clone());
            op
        };
        let id = op.get_str("request_id")?;
        let label = Label::new(
            id,
            subject_type,
            subject_id,
            self.label,
            self.run_id,
            self.instance.as_ref().map(|_| self.label),
            self.instance.as_deref(),
        )?
        .to_document()?;
        self.journal.ensure_labels(id, &[label]).await?;
        if op.get_str("state")? == "planned" {
            self.journal.transition(name, "planned", "sent").await?;
        }
        Ok(op)
    }

    async fn save_handles(&mut self, name: &str, method: &str, response: &Value) -> Result<()> {
        let mut handles = Document::new();
        let required: &[&str] = match method {
            "installment_open" => &["contract_no"],
            "insurance_enroll" => &["policy_no", "opened_at"],
            "savings_open" => &["plan_no"],
            "investment_open" => &["inv_account_no"],
            "pension_open" => &["pension_no"],
            _ => &[],
        };
        for &key in required {
            let value = field(response, key)?;
            ensure!(!value.is_empty(), "empty {key}");
            if key == "opened_at" {
                ensure!(value.get(..10).is_some(), "invalid policy opening date");
            }
            handles.insert(key, value);
        }
        self.progress.insert(name, handles);
        self.journal.save_progress(self.progress.clone()).await?;
        self.journal.transition(name, "sent", "done").await?;
        Ok(())
    }

    async fn drive(&mut self, bank: &BankClient, row: &Document, index: u32) -> Result<()> {
        let customer = row.get_str("customer_no")?;
        let account = row.get_str("account_no")?;
        let phone = row.get_str("phone")?;
        let password = row.get_str("password")?;
        let ctx = home_context(customer);
        let mut token = None;
        macro_rules! execute {
            ($subject:expr, $id:expr, $method:ident $( [$key:ident] )? $(,$arg:expr)*) => {{
                self.sequence += 1;
                let name = format!("a{}_{}_{}", self.actor, self.sequence, stringify!($method));
                if self.operations.get_document(&name).is_ok_and(|op| op.get_str("state") == Ok("done")) {
                    serde_json::to_value(self.progress.get_document(&name)?)?
                } else {
                    if token.is_none() {
                        let login = format!("a{}_login", self.actor);
                        let op = self.begin(&login, "customer", customer).await?;
                        token = Some(bank.login(op.get_str("request_id")?, phone, password, &ctx).await?);
                        if op.get_str("state")? != "done" {
                            self.journal.transition(&login, "sent", "done").await?;
                        }
                    }
                    let op = self.begin(&name, $subject, $id).await?;
                    $(let $key = op.get_str("idempotency_key")?;)?
                    let result = bank.$method(op.get_str("request_id")?, token.as_deref().context("missing login")?, $($arg,)* &ctx).await?.1;
                    self.save_handles(&name, stringify!($method), &result).await?;
                    result
                }
            }};
        }
        macro_rules! call {
            ($method:ident $( [$key:ident] )? $(,$arg:expr)*) => {
                execute!("account", account, $method $( [$key] )? $(,$arg)*)
            };
        }
        macro_rules! customer_call {
            ($method:ident) => {
                execute!("customer", customer, $method)
            };
        }
        let normal = self.label == "normal";
        if normal || self.label == "M3" {
            let (principal, count) = if normal {
                (300_000, 3)
            } else {
                (5_000_000, 12)
            };
            let opened = call!(
                installment_open[semantic_key],
                semantic_key,
                account,
                principal,
                count
            );
            if normal {
                call!(
                    installment_repay[semantic_key],
                    field(&opened, "contract_no")?,
                    semantic_key,
                    100_000
                );
            } else {
                customer_call!(mydata_accounts);
            }
        }
        if normal || matches!(self.label, "M1" | "M2") {
            let health = self.label == "M1";
            let mut party = json!({"insured_name":customer,"relation_code":"SELF"});
            if !health {
                party["vehicle_no"] = json!(if normal {
                    format!("11가{:04}", 1000 + u64::from(index))
                } else {
                    format!("99허{:04}", 9000 + u64::from(index))
                });
            }
            let body = |semantic_key: &str| {
                json!({
                    "idempotency_key": semantic_key,
                    "linked_account_no": account,
                    "product_code": if health { "HEALTH" } else { "AUTO" },
                    "monthly_premium": if health { 50_000_i64 } else { 30_000 },
                    "coverage_limit": if health { 10_000_000_i64 } else { 5_000_000 },
                    "term_months": 12,
                    "insured_parties": [party]
                })
            };
            let opened = call!(insurance_enroll[semantic_key], &body(semantic_key));
            let policy = field(&opened, "policy_no")?;
            if normal {
                call!(insurance_pay_premium[semantic_key], policy, semantic_key);
            }
            let date = field(&opened, "opened_at")?
                .get(..10)
                .context("invalid policy opening date")?;
            for _ in 0..if health { 2 } else { 1 } {
                let claim = |semantic_key: &str| {
                    json!({
                        "idempotency_key": semantic_key,
                        "claim_type": if health { "ILLNESS" } else { "ACCIDENT" },
                        "incident_date": date,
                        "claim_amount": if health { 2_000_000_i64 } else if normal { 50_000 } else { 1_500_000 }
                    })
                };
                call!(insurance_claim[semantic_key], policy, &claim(semantic_key));
            }
        }
        if normal {
            let opened = call!(savings_open[semantic_key], semantic_key, account, 50_000, 3);
            let plan = field(&opened, "plan_no")?;
            call!(savings_contribute[semantic_key], plan, semantic_key);
            call!(savings_close[semantic_key], plan, semantic_key);
        }
        if normal || self.label == "M4" {
            let opened = call!(
                investment_open[semantic_key],
                semantic_key,
                account,
                if normal { 100_000 } else { 200_000 }
            );
            let investment = field(&opened, "inv_account_no")?;
            if normal {
                call!(
                    investment_deposit[semantic_key],
                    investment,
                    semantic_key,
                    50_000
                );
            }
            let trades: [(&str, i64, i64); 2] = if normal {
                [("BUY", 5, 20_000), ("SELL", 2, 22_000)]
            } else {
                [("BUY", 10, 15_000), ("SELL", 10, 15_000)]
            };
            for (side, quantity, unit_price) in trades {
                call!(
                    investment_trade[semantic_key],
                    investment,
                    &json!({"idempotency_key":semantic_key,"side":side,"symbol_code":"KR001","symbol_name":"KR001","quantity":quantity,"unit_price":unit_price})
                );
            }
            call!(
                investment_withdraw[semantic_key],
                investment,
                semantic_key,
                if normal { 50_000 } else { 200_000 }
            );
            let opened = call!(
                pension_open[semantic_key],
                semantic_key,
                account,
                if normal { "IRP" } else { "PERSONAL" },
                if normal { 50_000 } else { 100_000 }
            );
            let pension = field(&opened, "pension_no")?;
            if normal {
                call!(
                    pension_contribute[semantic_key],
                    pension,
                    semantic_key,
                    30_000
                );
            }
            call!(
                pension_withdraw[semantic_key],
                pension,
                semantic_key,
                if normal { "PAYOUT" } else { "WITHDRAWAL" },
                if normal { 20_000 } else { 100_000 }
            );
        }
        if normal {
            customer_call!(mydata_institutions);
            customer_call!(mydata_accounts);
            call!(mydata_transactions, account);
        }
        Ok(())
    }
}

fn field<'a>(body: &'a Value, key: &str) -> Result<&'a str> {
    body[key].as_str().with_context(|| format!("missing {key}"))
}

pub async fn run(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    normal_count: u32,
    fraud_cycles: u32,
) -> Result<Value> {
    run_with_recovery(bank, truth, run_id, normal_count, fraud_cycles, None, None).await
}

pub async fn run_with_recovery(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    normal_count: u32,
    fraud_cycles: u32,
    owner: Option<&str>,
    exited_owner: Option<&str>,
) -> Result<Value> {
    let journal = RecoveryJournal::with_kind(
        truth,
        run_id,
        owner.map(str::to_owned).unwrap_or_else(new_ulid),
        "generator-mydata",
    );
    let run = journal.claim(doc!{"command":"generator-mydata","normal_count":i64::from(normal_count),"fraud_cycles":i64::from(fraud_cycles)},exited_owner).await?;
    let result = drive_run(
        bank,
        truth,
        run_id,
        normal_count,
        fraud_cycles,
        &journal,
        run,
    )
    .await;
    match (result, journal.release().await) {
        (Err(err), Err(rel_err)) => Err(anyhow::anyhow!(
            "{err:#}; journal release failed: {rel_err}"
        )),
        (result, Ok(())) => result,
        (Ok(_), Err(err)) => Err(err.into()),
    }
}

async fn drive_run(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    normal_count: u32,
    fraud_cycles: u32,
    journal: &RecoveryJournal,
    run: Document,
) -> Result<Value> {
    if run.get_bool("completed").unwrap_or(false) {
        return Ok(serde_json::to_value(run.get_document("summary")?)?);
    }
    let progress = if run.contains_key("progress") {
        run.get_document("progress")?.clone()
    } else {
        let plan = roster(truth, run_id, normal_count, fraud_cycles).await?;
        let progress = doc! {"actors":plan};
        journal.save_progress(progress.clone()).await?;
        progress
    };
    let plan = progress.get_array("actors")?.clone();
    let mut actor = Actor {
        journal,
        run_id,
        label: "normal",
        instance: None,
        operations: run.get_document("operations")?.clone(),
        progress,
        actor: 0,
        sequence: 0,
    };
    let bank = bank.for_labeled_requests();
    for (idx, row) in plan.iter().enumerate() {
        let row = row.as_document().context("invalid actor")?;
        actor.actor = idx;
        actor.sequence = 0;
        actor.label = row.get_str("label")?;
        actor.instance = row.get_str("instance").ok().map(str::to_owned);
        actor
            .drive(&bank, row, row.get_i64("cycle")?.try_into()?)
            .await?;
    }
    let requests = actor.operations.len();
    let summary = json!({"run_id":run_id,"normal_customers":normal_count,"fraud_instances":{"M1":fraud_cycles,"M2":fraud_cycles,"M3":fraud_cycles,"M4":fraud_cycles},"requests_sent":requests,"labels_written":requests});
    journal.finish(Some(to_document(&summary)?)).await?;
    Ok(summary)
}

async fn roster(
    truth: &TruthStore,
    run_id: &str,
    normal_count: u32,
    fraud_cycles: u32,
) -> Result<Vec<Document>> {
    let mut rows = truth.load_roster().await?;
    rows.retain(|r| r.get_str("account_type").unwrap_or("DEMAND") == "DEMAND");
    rows.sort_by_key(|r| r.get_str("customer_no").unwrap_or_default().to_owned());
    rows.dedup_by(|a, b| a.get_str("customer_no").ok() == b.get_str("customer_no").ok());
    ensure!(
        rows.len() >= normal_count as usize && (fraud_cycles == 0 || rows.len() >= 2),
        "insufficient distinct demand customers"
    );
    let mut plan = Vec::new();
    let mut add = |label: &str, cycle: u32| -> Result<()> {
        let row = &rows[plan.len() % rows.len()];
        let mut actor = doc! {"cycle":i64::from(cycle),"label":label,"instance":(label!="normal").then(||format!("{run_id}:{label}:{cycle}"))};
        for key in ["customer_no", "account_no", "phone", "password"] {
            actor.insert(key, row.get_str(key)?);
        }
        plan.push(actor);
        Ok(())
    };
    for i in 0..normal_count {
        add("normal", i)?;
    }
    for cycle in 0..fraud_cycles {
        for label in ["M1", "M2", "M2", "M3", "M4"] {
            add(label, cycle)?;
        }
    }
    Ok(plan)
}
