use crate::shared::{
    bank::{BankClient, new_ulid},
    persona::home_context,
    truth::{Label, TruthStore},
};
use anyhow::{Context as _, Result, ensure};
use mongodb::bson::{Document, doc, to_document};
use serde_json::{Value, json};

struct Actor<'a> {
    truth: &'a TruthStore,
    run_id: &'a str,
    label: &'a str,
    instance: Option<String>,
    requests: i64,
}

impl Actor<'_> {
    async fn request(&mut self, subject_type: &str, subject_id: &str) -> Result<String> {
        let request_id = new_ulid();
        self.truth
            .label(&[Label::new(
                &request_id,
                subject_type,
                subject_id,
                self.label,
                self.run_id,
                self.instance.as_ref().map(|_| self.label),
                self.instance.as_deref(),
            )?])
            .await?;
        self.requests += 1;
        Ok(request_id)
    }

    async fn drive(&mut self, bank: &BankClient, row: &Document, index: u32) -> Result<()> {
        let customer = row.get_str("customer_no")?;
        let account = row.get_str("account_no")?;
        let phone = row.get_str("phone")?;
        let password = row.get_str("password")?;
        let ctx = home_context(customer);
        let token = bank
            .login(
                &self.request("customer", customer).await?,
                phone,
                password,
                &ctx,
            )
            .await?;
        macro_rules! call {
            ($method:ident $(,$arg:expr)*) => {{
                let id = self.request("account", account).await?;
                bank.$method(&id, &token, $($arg,)* &ctx).await?.1
            }};
        }
        macro_rules! customer_call {
            ($method:ident $(,$arg:expr)*) => {{
                let id = self.request("customer", customer).await?;
                bank.$method(&id, &token, $($arg,)* &ctx).await?.1
            }};
        }
        let normal = self.label == "normal";
        if normal || self.label == "M3" {
            let (principal, count) = if normal {
                (300_000, 3)
            } else {
                (5_000_000, 12)
            };
            let opened = call!(installment_open, &new_ulid(), account, principal, count);
            if normal {
                call!(
                    installment_repay,
                    field(&opened, "contract_no")?,
                    &new_ulid(),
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
            let body = json!({
                "idempotency_key": new_ulid(),
                "linked_account_no": account,
                "product_code": if health { "HEALTH" } else { "AUTO" },
                "monthly_premium": if health { 50_000_i64 } else { 30_000 },
                "coverage_limit": if health { 10_000_000_i64 } else { 5_000_000 },
                "term_months": 12,
                "insured_parties": [party]
            });
            let opened = call!(insurance_enroll, &body);
            let policy = field(&opened, "policy_no")?;
            if normal {
                call!(insurance_pay_premium, policy, &new_ulid());
            }
            let date = field(&opened, "opened_at")?
                .get(..10)
                .context("invalid policy opening date")?;
            for _ in 0..if health { 2 } else { 1 } {
                let claim = json!({
                    "idempotency_key": new_ulid(),
                    "claim_type": if health { "ILLNESS" } else { "ACCIDENT" },
                    "incident_date": date,
                    "claim_amount": if health { 2_000_000_i64 } else if normal { 50_000 } else { 1_500_000 }
                });
                call!(insurance_claim, policy, &claim);
            }
        }
        if normal {
            let opened = call!(savings_open, &new_ulid(), account, 50_000, 3);
            let plan = field(&opened, "plan_no")?;
            call!(savings_contribute, plan, &new_ulid());
            call!(savings_close, plan, &new_ulid());
        }
        if normal || self.label == "M4" {
            let opened = call!(
                investment_open,
                &new_ulid(),
                account,
                if normal { 100_000 } else { 200_000 }
            );
            let investment = field(&opened, "inv_account_no")?;
            if normal {
                call!(investment_deposit, investment, &new_ulid(), 50_000);
            }
            let trades: [(&str, i64, i64); 2] = if normal {
                [("BUY", 5, 20_000), ("SELL", 2, 22_000)]
            } else {
                [("BUY", 10, 15_000), ("SELL", 10, 15_000)]
            };
            for (side, quantity, unit_price) in trades {
                call!(
                    investment_trade,
                    investment,
                    &json!({"idempotency_key":new_ulid(),"side":side,"symbol_code":"KR001","symbol_name":"KR001","quantity":quantity,"unit_price":unit_price})
                );
            }
            call!(
                investment_withdraw,
                investment,
                &new_ulid(),
                if normal { 50_000 } else { 200_000 }
            );
            let opened = call!(
                pension_open,
                &new_ulid(),
                account,
                if normal { "IRP" } else { "PERSONAL" },
                if normal { 50_000 } else { 100_000 }
            );
            let pension = field(&opened, "pension_no")?;
            if normal {
                call!(pension_contribute, pension, &new_ulid(), 30_000);
            }
            call!(
                pension_withdraw,
                pension,
                &new_ulid(),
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
    let bank = bank.for_labeled_requests();
    let mut rows = truth.load_roster().await?;
    rows.retain(|r| r.get_str("account_type").unwrap_or("DEMAND") == "DEMAND");
    rows.sort_by_key(|r| r.get_str("customer_no").unwrap_or_default().to_owned());
    rows.dedup_by(|a, b| a.get_str("customer_no").ok() == b.get_str("customer_no").ok());
    ensure!(
        rows.len() >= normal_count as usize && (fraud_cycles == 0 || rows.len() >= 2),
        "insufficient distinct demand customers"
    );
    truth.start_run(run_id,doc!{"command":"generator-mydata","normal_count":i64::from(normal_count),"fraud_cycles":i64::from(fraud_cycles)}).await?;
    let mut actor = Actor {
        truth,
        run_id,
        label: "normal",
        instance: None,
        requests: 0,
    };
    for i in 0..normal_count {
        actor.drive(&bank, &rows[i as usize], i).await?;
    }
    let mut cursor = normal_count as usize;
    for cycle in 0..fraud_cycles {
        for label in ["M1", "M2", "M2", "M3", "M4"] {
            actor.label = label;
            actor.instance = Some(format!("{run_id}:{label}:{cycle}"));
            actor
                .drive(&bank, &rows[cursor % rows.len()], cycle)
                .await?;
            cursor = (cursor + 1) % rows.len();
        }
    }
    let summary = json!({"run_id":run_id,"normal_customers":normal_count,"fraud_instances":{"M1":fraud_cycles,"M2":fraud_cycles,"M3":fraud_cycles,"M4":fraud_cycles},"requests_sent":actor.requests,"labels_written":actor.requests});
    truth.finish_run(run_id, to_document(&summary)?).await?;
    Ok(summary)
}
