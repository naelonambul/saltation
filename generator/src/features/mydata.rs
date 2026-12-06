use crate::shared::{
    bank::{BankClient, new_ulid},
    persona::home_context,
    truth::{Label, MyDataJournal, TruthStore},
};
use anyhow::{Context as _, Result, ensure};
use mongodb::bson::{Document, doc, to_document};
use serde_json::{Value, json};

struct Actor<'a> {
    journal: &'a MyDataJournal,
    ordinal: i64,
    run_id: &'a str,
    label: &'a str,
    instance: Option<&'a str>,
    operations: u64,
}

impl Actor<'_> {
    async fn request_id(
        &self,
        method: &str,
        sequence: u64,
        subject_type: &str,
        subject_id: &str,
    ) -> Result<String> {
        let id = new_ulid();
        let label = Label::new(
            &id,
            subject_type,
            subject_id,
            self.label,
            self.run_id,
            self.instance.map(|_| self.label),
            self.instance,
        )?;
        self.journal
            .record_label(self.ordinal, sequence, method, &label)
            .await?;
        Ok(id)
    }

    async fn drive(&mut self, bank: &BankClient, row: &Document, index: u32) -> Result<()> {
        let customer = row.get_str("customer_no")?;
        let account = row.get_str("account_no")?;
        let phone = row.get_str("phone")?;
        let password = row.get_str("password")?;
        let ctx = home_context(customer);
        let login = self.request_id("login", 0, "customer", customer).await?;
        let token = bank.login(&login, phone, password, &ctx).await?;
        macro_rules! execute {
            ($subject:expr, $id:expr, $method:ident $( [$key:ident] )? $(,$arg:expr)*) => {{
                let request_id = self.request_id(stringify!($method), self.operations + 1, $subject, $id).await?;
                $(let $key = &new_ulid();)?
                let response = bank.$method(&request_id, &token, $($arg,)* &ctx).await?.1;
                self.operations += 1;
                response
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
            let contract = field(&opened, "contract_no")?;
            if normal {
                call!(
                    installment_repay[semantic_key],
                    contract,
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
    body[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .with_context(|| format!("missing {key}"))
}

pub async fn run(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    normal_count: u32,
    fraud_cycles: u32,
) -> Result<Value> {
    let journal = MyDataJournal::start(truth, run_id).await?;
    let plan = roster(truth, run_id, normal_count, fraud_cycles).await?;
    let bank = bank.for_labeled_requests();
    let mut operations = 0;
    let mut confirmed = 0;
    for (ordinal, row) in plan.into_iter().enumerate() {
        let credentials = truth.roster.find_one(doc! {"customer_no":row.get_str("customer_no")?,"account_no":row.get_str("account_no")?}).await?.context("actor credentials missing from truth.roster")?;
        let mut actor = Actor {
            journal: &journal,
            ordinal: ordinal.try_into()?,
            run_id,
            label: row.get_str("label")?,
            instance: row.get_str("instance").ok(),
            operations: 0,
        };
        actor
            .drive(&bank, &credentials, row.get_i64("cycle")?.try_into()?)
            .await?;
        operations += actor.operations;
        confirmed += actor.operations + 1;
    }
    let labels = truth.labels.count_documents(doc! {"run_id":run_id}).await?;
    ensure!(labels == confirmed, "MyData label count mismatch");
    let summary = json!({"run_id":run_id,"normal_customers":normal_count,"fraud_instances":{"M1":fraud_cycles,"M2":fraud_cycles,"M3":fraud_cycles,"M4":fraud_cycles},"operations_completed":operations,"attempts_confirmed":confirmed,"attempts_uncertain":0,"labels_written":labels});
    journal.finish(to_document(&summary)?).await?;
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
        for key in ["customer_no", "account_no"] {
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
