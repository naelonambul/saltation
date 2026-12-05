use crate::shared::{
    bank::{BankClient, new_ulid},
    persona::home_context,
    truth::{Label, MyDataJournal, TruthStore},
};
use anyhow::{Context as _, Result, ensure};
use futures_util::TryStreamExt;
use mongodb::bson::{Document, doc, to_document};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

struct Actor<'a> {
    journal: &'a MyDataJournal,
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
            self.journal
                .put("mydata_operations", name, op.clone())
                .await?;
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
            let mut sent = op.clone();
            sent.insert("state", "sent");
            self.journal.put("mydata_operations", name, sent).await?;
        }
        let attempt_id = new_ulid();
        self.journal
            .put(
                "mydata_attempts",
                &attempt_id,
                doc! {"operation":name,"request_id":id,"state":"uncertain"},
            )
            .await?;
        let mut op = op;
        op.insert("attempt_id", attempt_id);
        Ok(op)
    }

    async fn save_handles(
        &mut self,
        name: &str,
        method: &str,
        response: &Value,
        op: &Document,
    ) -> Result<()> {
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
        self.progress.insert(name, handles.clone());
        let mut done = op.clone();
        done.insert("state", "done");
        done.insert("handles", handles);
        self.journal
            .complete(
                name,
                done,
                op.get_str("attempt_id")?,
                doc! {"operation":name,"request_id":op.get_str("request_id")?,"state":"confirmed"},
            )
            .await?;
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
                if let Some(stored) = self.journal.get("mydata_operations", &name).await? {
                    if let Ok(handles) = stored.get_document("handles") {
                        self.progress.insert(&name, handles.clone());
                    }
                    self.operations.insert(&name, stored);
                }
                if self.operations.get_document(&name).is_ok_and(|op| op.get_str("state") == Ok("done")) {
                    serde_json::to_value(self.progress.get_document(&name)?)?
                } else {
                    if token.is_none() {
                        let login = format!("a{}_login_{}", self.actor, new_ulid());
                        let op = self.begin(&login, "customer", customer).await?;
                        token = Some(bank.login(op.get_str("request_id")?, phone, password, &ctx).await?);
                        self.journal.put("mydata_attempts", op.get_str("attempt_id")?, doc! {"operation":&login,"request_id":op.get_str("request_id")?,"state":"confirmed","login":true}).await?;
                    }
                    let op = self.begin(&name, $subject, $id).await?;
                    $(let $key = op.get_str("idempotency_key")?;)?
                    let result = bank.$method(op.get_str("request_id")?, token.as_deref().context("missing login")?, $($arg,)* &ctx).await?.1;
                    self.save_handles(&name, stringify!($method), &result, &op).await?;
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
    let plan = roster(truth, run_id, normal_count, fraud_cycles).await?;
    let mut actor_hash = Sha256::new();
    for row in &plan {
        let encoded = mongodb::bson::to_vec(row)?;
        actor_hash.update((encoded.len() as u64).to_le_bytes());
        actor_hash.update(encoded);
    }
    let actor_digest = format!("{:x}", actor_hash.finalize());
    let workload_digest = format!("{:x}", Sha256::digest(include_bytes!("mydata.rs")));
    let build_digest = format!(
        "{:x}",
        Sha256::digest(
            [
                include_bytes!("../shared/bank/mydata.rs").as_slice(),
                include_bytes!("../shared/bank.rs").as_slice(),
                include_bytes!("../shared/persona.rs").as_slice(),
                include_bytes!("../shared/random.rs").as_slice(),
                include_bytes!("../shared/truth/safety.rs").as_slice(),
                include_bytes!("../shared/truth/mydata.rs").as_slice(),
                include_bytes!("../../Cargo.lock").as_slice()
            ]
            .concat()
        )
    );
    let identity = doc! {"schema_version":1,"build":build_digest,"workload":"mydata/1","inputs":{"normal_count":i64::from(normal_count),"fraud_cycles":i64::from(fraud_cycles)},"actor_plan_digest":actor_digest,"operation_plan_digest":workload_digest};
    let (journal, run) = MyDataJournal::claim(
        truth,
        run_id,
        owner.map(str::to_owned).unwrap_or_else(new_ulid),
        identity,
        exited_owner,
    )
    .await?;
    let result = drive_run(
        bank,
        truth,
        run_id,
        (normal_count, fraud_cycles),
        &journal,
        run,
        plan,
    )
    .await;
    match (result, journal.release().await) {
        (Err(err), Err(rel_err)) => Err(anyhow::anyhow!(
            "{err:#}; journal release failed: {rel_err}"
        )),
        (result, Ok(())) => result,
        (Ok(_), Err(err)) => Err(err),
    }
}

async fn drive_run(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    counts: (u32, u32),
    journal: &MyDataJournal,
    run: Document,
    plan: Vec<Document>,
) -> Result<Value> {
    let (normal_count, fraud_cycles) = counts;
    let completed = run.get_bool("completed").unwrap_or(false);
    for (idx, row) in plan.iter().enumerate() {
        let key = idx.to_string();
        if let Some(stored) = journal.get("mydata_actors", &key).await? {
            ensure!(
                stored.get_document("actor")? == row
                    && stored.get_i64("ordinal")? == i64::try_from(idx)?,
                "actor initialization mismatch"
            );
        } else {
            ensure!(
                !completed && !run.get_bool("plan_initialized").unwrap_or(false),
                "persisted actor missing"
            );
            journal
                .put(
                    "mydata_actors",
                    &key,
                    doc! {"actor":row,"ordinal":i64::try_from(idx)?},
                )
                .await?;
        }
    }
    ensure!(
        journal.count("mydata_actors", doc! {}).await? == plan.len() as u64,
        "actor plan row count mismatch"
    );
    drop(plan);
    if completed {
        return Ok(serde_json::to_value(run.get_document("summary")?)?);
    }
    journal.manifest(doc! {"plan_initialized":true}).await?;
    let bank = bank.for_labeled_requests();
    let mut actors = journal.rows("mydata_actors").await?;
    while let Some(record) = actors.try_next().await? {
        let stored = record.get_document("row")?;
        let row = stored.get_document("actor")?;
        let idx: usize = stored.get_i64("ordinal")?.try_into()?;
        let mut actor = Actor {
            journal,
            run_id,
            label: "normal",
            instance: None,
            operations: Document::new(),
            progress: Document::new(),
            actor: 0,
            sequence: 0,
        };
        let mut credentials = truth.roster.find_one(doc! {"customer_no":row.get_str("customer_no")?,"account_no":row.get_str("account_no")?}).await?.context("actor credentials missing from truth.roster")?;
        credentials.extend(row.clone());
        actor.operations.clear();
        actor.progress.clear();
        actor.actor = idx;
        actor.sequence = 0;
        actor.label = row.get_str("label")?;
        actor.instance = row.get_str("instance").ok().map(str::to_owned);
        actor
            .drive(&bank, &credentials, row.get_i64("cycle")?.try_into()?)
            .await?;
    }
    let operations = journal
        .count("mydata_operations", doc! {"state":"done"})
        .await?;
    let confirmed = journal
        .count("mydata_attempts", doc! {"state":"confirmed"})
        .await?;
    let uncertain = journal
        .count("mydata_attempts", doc! {"state":"uncertain"})
        .await?;
    let labels = truth.labels.count_documents(doc! {"run_id":run_id}).await?;
    let summary = json!({"run_id":run_id,"normal_customers":normal_count,"fraud_instances":{"M1":fraud_cycles,"M2":fraud_cycles,"M3":fraud_cycles,"M4":fraud_cycles},"operations_completed":operations,"attempts_confirmed":confirmed,"attempts_uncertain":uncertain,"labels_written":labels});
    journal
        .manifest(doc! {"completed":true,"summary":to_document(&summary)?})
        .await?;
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
