use saltation_gen::shared::bank::{BankClient, Context};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};

const TOKEN: &str = "synthetic-token";
const PASSWORD_SENTINEL: &str = "journal-password-sentinel-73f9";
const PHONE_SENTINEL: &str = "journal-phone-sentinel-73f9";
const REQUEST_ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
#[derive(Debug, PartialEq, Eq)]
struct Captured {
    target: String,
    method: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Captured {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn assert_context(&self, request_id: &str) {
        assert_eq!(&self.headers["x-request-id"], request_id);
        assert_eq!(&self.headers["x-sim-ip"], "192.0.2.1");
        assert_eq!(&self.headers["x-sim-region"], "KR-11");
        assert_eq!(&self.headers["x-sim-device"], "synthetic-device");
    }

    fn assert_bearer(&self) {
        assert_eq!(self.headers["authorization"], format!("Bearer {TOKEN}"));
    }
}
async fn fake(
    request_count: usize,
    respond: impl Fn(&Captured) -> Value + Send + 'static,
) -> (BankClient, JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = BankClient::with_options(
        &format!("http://{}", listener.local_addr().unwrap()),
        Duration::from_secs(2),
        Duration::from_secs(3),
        1,
        Duration::ZERO,
    )
    .unwrap();
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..request_count {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap().to_owned();
            let target = parts.next().unwrap().to_owned();
            let mut headers = BTreeMap::new();
            loop {
                line.clear();
                assert!(stream.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let (key, value) = line.split_once(':').unwrap();
                headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
            }
            let length = headers
                .get("content-length")
                .map_or(0, |value| value.parse().unwrap());
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await.unwrap();
            requests.push(Captured {
                target,
                method,
                headers,
                body,
            });
            let body = respond(requests.last().unwrap()).to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
        }
        requests
    });
    (client, task)
}

fn context() -> Context {
    Context::new("192.0.2.1", "KR-11", "synthetic-device")
}

#[tokio::test]
async fn mydata_wire_contracts() {
    let ctx = context();
    let enroll = json!({
        "idempotency_key":"enroll","linked_account_no":"123","product_code":"AUTO",
        "monthly_premium":30_000,"coverage_limit":5_000_000,"term_months":12,
        "insured_parties":[{"insured_name":"Kim","relation_code":"SELF","vehicle_no":"11가1000"}]
    });
    let claim = json!({"idempotency_key":"claim","claim_type":"ACCIDENT","incident_date":"2026-01-01","claim_amount":50_000});
    let trade = json!({"idempotency_key":"trade","side":"BUY","symbol_code":"KR001","symbol_name":"KR001","quantity":5,"unit_price":20_000});
    let (bank, task) = fake(18, |_| json!({})).await;
    bank.mydata_institutions(REQUEST_ID, TOKEN, &ctx)
        .await
        .unwrap();
    bank.mydata_accounts(REQUEST_ID, TOKEN, &ctx).await.unwrap();
    bank.mydata_transactions(REQUEST_ID, TOKEN, "account_no", &ctx)
        .await
        .unwrap();
    bank.installment_open(REQUEST_ID, TOKEN, "idempotency_key", "123", 50_000, 3, &ctx)
        .await
        .unwrap();
    bank.installment_repay(
        REQUEST_ID,
        TOKEN,
        "contract_no",
        "idempotency_key",
        123,
        &ctx,
    )
    .await
    .unwrap();
    bank.insurance_enroll(REQUEST_ID, TOKEN, &enroll, &ctx)
        .await
        .unwrap();
    bank.insurance_pay_premium(REQUEST_ID, TOKEN, "policy_no", "idempotency_key", &ctx)
        .await
        .unwrap();
    bank.insurance_claim(REQUEST_ID, TOKEN, "policy_no", &claim, &ctx)
        .await
        .unwrap();
    bank.savings_open(REQUEST_ID, TOKEN, "idempotency_key", "123", 50_000, 3, &ctx)
        .await
        .unwrap();
    bank.savings_contribute(REQUEST_ID, TOKEN, "plan_no", "idempotency_key", &ctx)
        .await
        .unwrap();
    bank.savings_close(REQUEST_ID, TOKEN, "plan_no", "idempotency_key", &ctx)
        .await
        .unwrap();
    bank.investment_open(REQUEST_ID, TOKEN, "idempotency_key", "123", 123, &ctx)
        .await
        .unwrap();
    bank.investment_deposit(
        REQUEST_ID,
        TOKEN,
        "inv_account_no",
        "idempotency_key",
        123,
        &ctx,
    )
    .await
    .unwrap();
    bank.investment_trade(REQUEST_ID, TOKEN, "inv_account_no", &trade, &ctx)
        .await
        .unwrap();
    bank.investment_withdraw(
        REQUEST_ID,
        TOKEN,
        "inv_account_no",
        "idempotency_key",
        123,
        &ctx,
    )
    .await
    .unwrap();
    bank.pension_open(
        REQUEST_ID,
        TOKEN,
        "idempotency_key",
        "123",
        "IRP",
        123,
        &ctx,
    )
    .await
    .unwrap();
    bank.pension_contribute(
        REQUEST_ID,
        TOKEN,
        "pension_no",
        "idempotency_key",
        123,
        &ctx,
    )
    .await
    .unwrap();
    bank.pension_withdraw(
        REQUEST_ID,
        TOKEN,
        "pension_no",
        "idempotency_key",
        "PAYOUT",
        123,
        &ctx,
    )
    .await
    .unwrap();
    let expected = [
        ("/mydata/v1/institutions", None),
        ("/mydata/v1/accounts", None),
        ("/mydata/v1/accounts/account_no/transactions", None),
        (
            "/installment/v1/contracts",
            Some(
                json!({"idempotency_key":"idempotency_key","linked_account_no":"123","principal":50_000,"installment_count":3}),
            ),
        ),
        (
            "/installment/v1/contracts/contract_no/repay",
            Some(json!({"idempotency_key":"idempotency_key","amount":123})),
        ),
        ("/insurance/v1/policies", Some(enroll)),
        (
            "/insurance/v1/policies/policy_no/premiums/pay",
            Some(json!({"idempotency_key":"idempotency_key"})),
        ),
        ("/insurance/v1/policies/policy_no/claims", Some(claim)),
        (
            "/savings/v1/plans",
            Some(
                json!({"idempotency_key":"idempotency_key","linked_account_no":"123","monthly_amount":50_000,"term_months":3}),
            ),
        ),
        (
            "/savings/v1/plans/plan_no/contribute",
            Some(json!({"idempotency_key":"idempotency_key"})),
        ),
        (
            "/savings/v1/plans/plan_no/close",
            Some(json!({"idempotency_key":"idempotency_key"})),
        ),
        (
            "/investment/v1/accounts",
            Some(
                json!({"idempotency_key":"idempotency_key","linked_account_no":"123","initial_deposit":123}),
            ),
        ),
        (
            "/investment/v1/accounts/inv_account_no/deposit",
            Some(json!({"idempotency_key":"idempotency_key","amount":123})),
        ),
        ("/investment/v1/accounts/inv_account_no/trades", Some(trade)),
        (
            "/investment/v1/accounts/inv_account_no/withdraw",
            Some(json!({"idempotency_key":"idempotency_key","amount":123})),
        ),
        (
            "/pension/v1/accounts",
            Some(
                json!({"idempotency_key":"idempotency_key","linked_account_no":"123","pension_type":"IRP","initial_contribution":123}),
            ),
        ),
        (
            "/pension/v1/accounts/pension_no/contribute",
            Some(json!({"idempotency_key":"idempotency_key","amount":123})),
        ),
        (
            "/pension/v1/accounts/pension_no/withdraw",
            Some(json!({"idempotency_key":"idempotency_key","tx_type":"PAYOUT","amount":123})),
        ),
    ];
    for (r, (path, body)) in task.await.unwrap().iter().zip(expected) {
        r.assert_context(REQUEST_ID);
        r.assert_bearer();
        assert_eq!(r.target, path);
        if let Some(body) = body {
            assert_eq!(r.method, "POST");
            assert_eq!(r.json(), body);
        } else {
            assert_eq!(r.method, "GET");
            assert!(r.body.is_empty());
        }
    }
}
#[test]
fn fraud_labels() {
    use saltation_gen::shared::truth::Label;
    for label in ["M1", "M2", "M3", "M4", "unknown"] {
        assert_eq!(
            Label::new(
                "req",
                "account",
                "account",
                label,
                "run",
                Some(label),
                Some("instance")
            )
            .is_ok(),
            label != "unknown"
        );
    }
}
#[test]
fn command_options() {
    use saltation_gen::app::cli::{Command, parse_from};
    for (extra, n, f) in [
        (vec![], 2, 1),
        (vec!["--normal-count", "3", "--fraud-cycles", "2"], 3, 2),
    ] {
        let command = parse_from(
            ["saltation-gen", "generator-mydata", "--run-id", "r1"]
                .into_iter()
                .chain(extra)
                .map(str::to_owned),
        )
        .unwrap();
        assert!(command.needs_truth());
        assert!(
            matches!(command,Command::GeneratorMydata{run_id,normal_count,fraud_cycles,..} if run_id=="r1" && normal_count==n && fraud_cycles==f)
        );
    }
    let command = parse_from(
        [
            "saltation-gen",
            "generator-mydata",
            "--run-id",
            "r1",
            "--recover-exited-owner",
            "old-owner",
        ]
        .into_iter()
        .map(str::to_owned),
    )
    .unwrap();
    assert!(
        matches!(command,Command::GeneratorMydata{recover_exited_owner:Some(owner),..} if owner=="old-owner")
    );
}

use mongodb::bson::{Document, doc};
use std::{
    io::Cursor,
    sync::{Arc, Mutex},
};
use tokio::net::TcpStream;
type Database = Arc<Mutex<BTreeMap<String, Vec<Document>>>>;

fn matches_filter(row: &Document, filter: &Document) -> bool {
    filter.iter().all(|(path, expected)| {
        let mut parts = path.split('.');
        let mut value = row.get(parts.next().unwrap());
        for key in parts {
            value = value.and_then(|v| v.as_document()?.get(key));
        }
        if let Some(op) = expected.as_document() {
            if let Ok(exists) = op.get_bool("$exists") {
                return value.is_some() == exists;
            }
            if let Ok(filter) = op.get_document("$elemMatch") {
                return value
                    .and_then(|value| value.as_array())
                    .is_some_and(|values| {
                        values.iter().any(|value| {
                            value
                                .as_document()
                                .is_some_and(|row| matches_filter(row, filter))
                        })
                    });
            }
            if let Some(bound) = op.get("$lte") {
                return value
                    .and_then(|v| v.as_i64())
                    .is_some_and(|v| v <= bound.as_i64().unwrap());
            }
            if let Some(eq) = op.get("$eq") {
                return value == Some(eq);
            }
        }
        value == Some(expected) || (value.is_none() && expected == &mongodb::bson::Bson::Null)
    })
}

fn apply_update(row: &mut Document, update: &Document) {
    if !update.keys().any(|key| key.starts_with('$')) {
        *row = update.clone();
        return;
    }
    if let Ok(fields) = update.get_document("$inc") {
        for (key, value) in fields {
            let amount = value
                .as_i64()
                .or_else(|| value.as_i32().map(i64::from))
                .unwrap();
            let previous = row.get_i64(key).unwrap_or(0);
            row.insert(key, previous + amount);
        }
    }
    if let Ok(fields) = update.get_document("$set") {
        for (path, value) in fields {
            let mut parent = &mut *row;
            let mut parts = path.split('.').peekable();
            while let Some(key) = parts.next() {
                if parts.peek().is_none() {
                    parent.insert(key, value.clone());
                    break;
                }
                parent = parent.get_document_mut(key).unwrap();
            }
        }
    }
    if let Ok(fields) = update.get_document("$unset") {
        for key in fields.keys() {
            row.remove(key);
        }
    }
}

fn mongo_reply(database: &Database, request: &Document) -> Document {
    let command = request.keys().next().unwrap().as_str();
    if matches!(command, "hello" | "isMaster" | "ismaster") {
        return doc! { "ok": 1.0, "isWritablePrimary": true, "ismaster": true,
        "maxWireVersion": 25, "minWireVersion": 0,
            "maxBsonObjectSize": 16_777_216_i64, "maxMessageSizeBytes": 48_000_000 };
    }
    if matches!(command, "createIndexes" | "endSessions") {
        return doc! {"ok":1};
    }
    let collection = request.get_str(command).unwrap();
    let mut database = database.lock().unwrap();
    let rows = database.entry(collection.into()).or_default();
    match command {
        "aggregate" => {
            let pipeline = request.get_array("pipeline").unwrap();
            let filter = pipeline[0]
                .as_document()
                .unwrap()
                .get_document("$match")
                .unwrap();
            let mut batch = rows
                .iter()
                .filter(|row| matches_filter(row, filter))
                .cloned()
                .collect::<Vec<_>>();
            if collection.starts_with("mydata_") {
                batch.sort_by_key(|row| row.get_i64("sequence").unwrap());
                let mut latest = BTreeMap::new();
                for record in batch {
                    latest.insert(record.get_str("key").unwrap().to_owned(), record);
                }
                batch = latest.into_values().collect();
                if filter.contains_key("key") {
                    batch = batch
                        .into_iter()
                        .map(|record| record.get_document("row").unwrap().clone())
                        .collect();
                } else {
                    batch.sort_by_key(|record| {
                        (
                            record
                                .get_document("row")
                                .unwrap()
                                .get_i64("ordinal")
                                .unwrap_or(0),
                            record.get_str("key").unwrap().to_owned(),
                        )
                    });
                    batch = batch.into_iter().map(|record| doc! {"collection":record.get_str("collection").unwrap(),"key":record.get_str("key").unwrap(),"row":record.get_document("row").unwrap()}).collect();
                }
            } else {
                batch = vec![doc! {"n":batch.len() as i64}];
            }
            doc! {"ok":1,"cursor":{"id":0_i64,"ns":format!("fixture.{collection}"),"firstBatch":batch}}
        }
        "find" => {
            let batch = rows
                .iter()
                .filter(|r| matches_filter(r, request.get_document("filter").unwrap()))
                .cloned()
                .collect::<Vec<_>>();
            doc! {"ok":1,"cursor":{"id":0_i64,"ns":format!("fixture.{collection}"),"firstBatch":batch}}
        }
        "insert" => {
            let documents = request.get_array("documents").unwrap();
            rows.extend(documents.iter().map(|d| d.as_document().unwrap().clone()));
            doc! {"ok":1,"n":documents.len() as i32}
        }
        "update" => {
            let update = request.get_array("updates").unwrap()[0]
                .as_document()
                .unwrap();
            let filter = update.get_document("q").unwrap();
            let change = update.get_document("u").unwrap();
            if let Some(row) = rows.iter_mut().find(|r| matches_filter(r, filter)) {
                apply_update(row, change);
            } else if update.get_bool("upsert") == Ok(true) {
                let mut row = change
                    .get_document("$setOnInsert")
                    .cloned()
                    .unwrap_or_else(|_| filter.clone());
                apply_update(&mut row, change);
                rows.push(row);
            } else {
                return doc! {"ok":1,"n":0,"nModified":0};
            }
            doc! {"ok":1,"n":1,"nModified":1}
        }
        "findAndModify" => {
            let value = rows
                .iter_mut()
                .find(|r| matches_filter(r, request.get_document("query").unwrap()))
                .map(|r| {
                    apply_update(r, request.get_document("update").unwrap());
                    r.clone()
                });
            doc! {"ok":1,"value":value}
        }
        _ => panic!("unexpected MongoDB command {command}"),
    }
}
const STEP: &str = "a2_1_insurance_enroll";
type Gate = Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>;

async fn mongo_connection(
    mut stream: TcpStream,
    database: Database,
    mode: Option<&str>,
    gate: Gate,
) -> anyhow::Result<()> {
    loop {
        let mut header = [0; 16];
        stream.read_exact(&mut header).await?;
        let length = i32::from_le_bytes(header[..4].try_into()?);
        let opcode = i32::from_le_bytes(header[12..].try_into()?);
        let mut body = vec![0; (length - 16) as usize];
        stream.read_exact(&mut body).await?;
        let start = if opcode == 2013 {
            assert_eq!(body[4], 0);
            5
        } else {
            assert_eq!(opcode, 2004);
            4 + body[4..].iter().position(|&byte| byte == 0).unwrap() + 1 + 8
        };
        let mut reader = Cursor::new(&body[start..]);
        let mut request = Document::from_reader(&mut reader)?;
        while (reader.position() as usize) < body.len() - start {
            let offset = reader.position() as usize + start;
            assert_eq!(body[offset], 1);
            let size = i32::from_le_bytes(body[offset + 1..offset + 5].try_into()?) as usize;
            let end = offset + 1 + size;
            let tail = &body[offset + 5..end];
            let nul = tail.iter().position(|&byte| byte == 0).unwrap();
            let key = std::str::from_utf8(&tail[..nul])?;
            let mut docs = Cursor::new(&tail[nul + 1..]);
            let mut values = Vec::new();
            while (docs.position() as usize) < docs.get_ref().len() {
                values.push(Document::from_reader(&mut docs)?);
            }
            request.insert(key, values);
            reader.set_position((end - start) as u64);
        }
        let records = request.get_array("documents").ok();
        let interrupt = records.is_some_and(|records| {
            records.iter().any(|record| {
                let record = record.as_document().unwrap();
                let Ok(collection) = record.get_str("collection") else {
                    return false;
                };
                let key = record.get_str("key").unwrap();
                let row = record.get_document("row").unwrap();
                match mode {
                    Some("planned") => {
                        collection == "mydata_operations"
                            && key == STEP
                            && row.get_str("state") == Ok("sent")
                    }
                    Some("sent") => {
                        collection == "mydata_operations"
                            && key == STEP
                            && row.get_str("state") == Ok("done")
                    }
                    Some("login") => {
                        collection == "mydata_attempts"
                            && row
                                .get_str("operation")
                                .is_ok_and(|name| name.starts_with("a0_login_"))
                            && row.get_str("state") == Ok("confirmed")
                    }
                    Some("initialization") => collection == "mydata_actors" && key == "1",
                    _ => false,
                }
            })
        });
        if interrupt {
            let sender = gate.lock().unwrap().take();
            if let Some(sender) = sender {
                sender.send(()).unwrap();
                let mut byte = [0];
                stream.read_exact(&mut byte).await?;
                return Ok(());
            }
        }
        let reply = mongodb::bson::to_vec(&mongo_reply(&database, &request))?;
        let mut wire = Vec::new();
        let prefix: &[u8] = if opcode == 2013 {
            &[0; 5]
        } else {
            &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]
        };
        wire.extend(((16 + prefix.len() + reply.len()) as i32).to_le_bytes());
        wire.extend(1_i32.to_le_bytes());
        wire.extend(&header[4..8]);
        wire.extend(if opcode == 2013 { 2013_i32 } else { 1_i32 }.to_le_bytes());
        wire.extend(prefix);
        wire.extend(reply);
        stream.write_all(&wire).await?;
    }
}

#[tokio::test]
async fn full_run_labels_each_request_before_dispatch() {
    exercise_run(None).await;
}

#[tokio::test]
async fn resume_at_label_before_send() {
    exercise_run(Some("planned")).await;
}

#[tokio::test]
async fn resume_at_response_before_progress() {
    exercise_run(Some("sent")).await;
}

#[tokio::test]
async fn resume_after_missing_opened_at() {
    exercise_run(Some("malformed")).await;
}

#[tokio::test]
async fn ambiguous_login_retains_uncertainty_and_uses_fresh_id() {
    exercise_run(Some("login")).await;
}

async fn exercise_run(crash_state: Option<&'static str>) {
    use saltation_gen::{features::mydata, shared::truth::TruthStore};
    let db = Database::default();
    db.lock().unwrap().insert("roster".into(), ["2","1"].map(|id|doc!{"customer_no":format!("C{id}"),"account_no":id,"phone":format!("{PHONE_SENTINEL}-{id}"),"password":PASSWORD_SENTINEL}).to_vec());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!(
        "mongodb://{}/fixture?directConnection=true&serverSelectionTimeoutMS=2000",
        listener.local_addr().unwrap()
    );
    let mongo = db.clone();
    let (signal, interrupted) = tokio::sync::oneshot::channel();
    let gate = Arc::new(Mutex::new(Some(signal)));
    let server = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(mongo_connection(
                socket,
                mongo.clone(),
                crash_state,
                gate.clone(),
            ));
        }
    });
    let truth = TruthStore::new(&uri).await.unwrap();
    let policies = Arc::new(Mutex::new(BTreeMap::new()));
    let committed = policies.clone();
    let dispatches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed_dispatches = dispatches.clone();
    let observed = db.clone();
    let login_ids = Arc::new(Mutex::new(BTreeSet::new()));
    let wire_login_ids = login_ids.clone();
    let active_tokens = Arc::new(Mutex::new(BTreeMap::new()));
    let logical_labels = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let wire_logical_labels = logical_labels.clone();
    let extra = match crash_state {
        None => 0,
        Some("planned" | "login") => 1,
        _ => 2,
    };
    let (bank,traffic)=fake(40 + extra,move |req|{
        observed_dispatches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mongo=observed.lock().unwrap();
        let labels=&mongo["labels"];
        let matching = labels.iter().filter(|label| label.get_str("request_id")==Ok(&req.headers["x-request-id"])).collect::<Vec<_>>();
        assert_eq!(matching.len(), 1, "every dispatch must have exactly one preexisting label");
        let label = matching[0];
        let login = req.target == "/v2.0/ext/auth/login";
        let identity = if login {
            format!("{}:{}:{}", label.get_str("label").unwrap(), label.get_str("subject_id").unwrap(), label.get_str("scenario_instance_id").unwrap_or(""))
        } else {
            req.headers["x-request-id"].clone()
        };
        let mut logical = wire_logical_labels.lock().unwrap();
        let index = logical.iter().position(|(key, _)| key == &identity).unwrap_or_else(|| {
            let index = logical.len();
            logical.push((identity, req.headers["x-request-id"].clone()));
            index
        });
        let (scenario,account)=match index {
            0..20=>("normal","1"),20..24=>("M1","2"),24..27=>("M2","1"),27..30=>("M2","2"),30..33=>("M3","1"),33..40=>("M4","2"),_=>unreachable!()
        };
        assert_eq!(label.get_str("label"),Ok(scenario));
        if scenario!="normal" {
            assert_eq!(label.get_str("scenario"),Ok(scenario));
            assert_eq!(label.get_str("scenario_instance_id").unwrap(),format!("r1:{scenario}:0"));
        }
        if matches!(
            req.target.as_str(),
            "/v2.0/ext/auth/login" | "/mydata/v1/institutions" | "/mydata/v1/accounts"
        ) {
            assert_eq!(label.get_str("subject_type"), Ok("customer"));
            assert_eq!(label.get_str("subject_id").unwrap(), format!("C{account}"));
            if req.target == "/v2.0/ext/auth/login" {
                assert_eq!(req.json()["phone"], format!("{PHONE_SENTINEL}-{account}"));
                assert_eq!(req.json()["password"], PASSWORD_SENTINEL);
            }
        } else {
            assert_eq!(label.get_str("subject_type"), Ok("account"));
            assert_eq!(label.get_str("subject_id"), Ok(account));
        }
        let mut tokens = active_tokens.lock().unwrap();
        let token = if login {
            assert!(wire_login_ids.lock().unwrap().insert(req.headers["x-request-id"].clone()), "fresh login reused a request ID");
            let token = format!("token-sentinel-{}", req.headers["x-request-id"]);
            tokens.insert(account.to_owned(), token.clone());
            token
        } else {
            let token = tokens.get(account).expect("product request needs a fresh login");
            assert_eq!(req.headers["authorization"], format!("Bearer {token}"));
            token.clone()
        };
        let mut response=json!({"access_token":token,"institution_code":"998","contract_no":"contract","policy_no":"policy","opened_at":"2026-01-01T12:00:00+09:00","plan_no":"plan","inv_account_no":"investment","pension_no":"pension"});
        if req.target == "/insurance/v1/policies" {
            let mut policies = committed.lock().unwrap();
            let key = req.json()["idempotency_key"].as_str().unwrap().to_owned();
            let first = !policies.contains_key(&key);
            let policy = policies.entry(key).or_insert_with(|| format!("policy-{index}"));
            response["policy_no"] = json!(policy);
            if crash_state == Some("malformed") && index == 3 && first {
                response.as_object_mut().unwrap().remove("opened_at");
            }
        }
        response
    }).await;
    let first_bank = bank.clone();
    let first_truth = truth.clone();
    let mut driver = tokio::spawn(async move {
        mydata::run_with_recovery(
            &first_bank,
            &first_truth,
            "r1",
            1,
            1,
            Some("old-owner"),
            None,
        )
        .await
    });
    let mut original = None;
    let summary = if let Some(mode) = crash_state {
        let malformed = mode == "malformed";
        if malformed {
            assert!(
                driver
                    .await
                    .unwrap()
                    .unwrap_err()
                    .to_string()
                    .contains("opened_at")
            );
        } else {
            tokio::select! {
                result = &mut driver => panic!("driver exited before interruption: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(10), interrupted) => result.unwrap().unwrap(),
            }
            driver.abort();
            assert!(driver.await.unwrap_err().is_cancelled());
        }
        {
            let expected_dispatches = match mode {
                "login" => 1,
                "planned" => 25,
                "sent" => 26,
                _ => 4,
            };
            assert_eq!(
                dispatches.load(std::sync::atomic::Ordering::SeqCst),
                expected_dispatches
            );
            let db = db.lock().unwrap();
            let manifest = &db["runs"][0];
            if malformed {
                assert!(!manifest.contains_key("owner"));
            } else {
                assert_eq!(manifest.get_str("owner"), Ok("old-owner"));
            }
            if mode == "login" {
                assert_eq!(published_rows(&db, "r1", "mydata_attempts").len(), 1);
                assert_eq!(
                    published_rows(&db, "r1", "mydata_attempts")[0].get_str("state"),
                    Ok("uncertain")
                );
            } else {
                let step = if malformed {
                    "a0_3_insurance_enroll"
                } else {
                    STEP
                };
                let operations = published_rows(&db, "r1", "mydata_operations");
                let op = operations
                    .iter()
                    .find(|op| op.get_str("fixture_key") == Ok(step))
                    .unwrap();
                let id = op.get_str("request_id").unwrap();
                let key = op.get_str("idempotency_key").unwrap();
                assert_eq!(
                    op.get_str("state"),
                    Ok(if mode == "planned" { "planned" } else { "sent" })
                );
                assert!(!op.contains_key("handles"));
                assert_eq!(db["labels"].last().unwrap().get_str("request_id"), Ok(id));
                assert_eq!(
                    policies.lock().unwrap().contains_key(key),
                    mode != "planned"
                );
                original = Some((id.to_owned(), key.to_owned()));
            }
        }
        if !malformed {
            assert!(mydata::run(&bank, &truth, "r1", 1, 1).await.is_err());
            for (normal, cycles) in [(2, 1), (1, 2)] {
                assert!(
                    mydata::run_with_recovery(
                        &bank,
                        &truth,
                        "r1",
                        normal,
                        cycles,
                        None,
                        Some("old-owner")
                    )
                    .await
                    .is_err()
                );
            }
        }
        mydata::run_with_recovery(
            &bank,
            &truth,
            "r1",
            1,
            1,
            None,
            (!malformed).then_some("old-owner"),
        )
        .await
        .unwrap()
    } else {
        driver.await.unwrap().unwrap()
    };
    assert_eq!(
        summary,
        json!({"run_id":"r1","normal_customers":1,"fraud_instances":{"M1":1,"M2":1,"M3":1,"M4":1},"operations_completed":34,"attempts_confirmed":40 + usize::from(crash_state.is_some() && crash_state != Some("login")),"attempts_uncertain":usize::from(matches!(crash_state, Some("sent" | "malformed" | "login"))),"labels_written":40 + usize::from(crash_state.is_some())})
    );
    let requests = traffic.await.unwrap();
    assert_eq!(requests.len(), 40 + extra);
    if let Some((id, key)) = original {
        let index = if crash_state == Some("malformed") {
            3
        } else {
            25
        };
        let replay = index + extra;
        assert_eq!(requests[replay].headers["x-request-id"], id);
        assert_eq!(requests[replay].json()["idempotency_key"], key);
        assert_eq!(
            requests[replay - 1].json()["phone"],
            format!("{PHONE_SENTINEL}-1")
        );
        if extra == 2 {
            assert_eq!(requests[index].method, requests[replay].method);
            assert_eq!(requests[index].target, requests[replay].target);
            assert_eq!(requests[index].body, requests[replay].body);
            for header in ["x-request-id", "x-sim-ip", "x-sim-region", "x-sim-device"] {
                assert_eq!(
                    requests[index].headers[header],
                    requests[replay].headers[header]
                );
            }
            assert_ne!(
                requests[index].headers["authorization"],
                requests[replay].headers["authorization"]
            );
        }
    }
    let mut seen = BTreeMap::<&str, &Captured>::new();
    for request in &requests {
        let id = request.headers["x-request-id"].as_str();
        if let Some(prior) = seen.insert(id, request) {
            assert_ne!(request.target, "/v2.0/ext/auth/login");
            assert_eq!(request.method, prior.method);
            assert_eq!(request.target, prior.target);
            assert_eq!(request.body, prior.body);
        }
    }
    let logical = logical_labels.lock().unwrap().clone();
    assert_eq!(logical.len(), 40);
    let requests = logical
        .iter()
        .map(|(_, id)| seen[id.as_str()])
        .collect::<Vec<_>>();
    assert_eq!(
        requests[26].target,
        "/insurance/v1/policies/policy-25/claims"
    );
    assert_eq!(
        requests[29].target,
        "/insurance/v1/policies/policy-28/claims"
    );
    assert_eq!(
        requests[0..40]
            .iter()
            .map(|req| &req.headers["x-request-id"])
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        40
    );
    assert_eq!(requests[8].target, "/savings/v1/plans/plan/close");
    assert_eq!(requests[19].target, "/mydata/v1/accounts/1/transactions");
    for i in [22, 23] {
        assert_eq!(requests[i].json()["claim_amount"], 2_000_000);
    }
    for i in [25, 28] {
        assert_eq!(
            requests[i].json()["insured_parties"][0]["vehicle_no"],
            "99허9000"
        );
        assert_eq!(requests[i + 1].json()["claim_amount"], 1_500_000);
    }
    assert_eq!(requests[31].json()["principal"], 5_000_000);
    assert_eq!(requests[32].target, "/mydata/v1/accounts");
    assert_eq!(requests[35].json()["side"], "BUY");
    assert_eq!(requests[36].json()["side"], "SELL");
    assert_eq!(requests[37].json()["amount"], 200_000);
    assert_eq!(requests[39].json()["tx_type"], "WITHDRAWAL");
    assert_eq!(
        mydata::run(&bank, &truth, "r1", 1, 1).await.unwrap(),
        summary
    );
    let database = db.lock().unwrap();
    assert_eq!(
        database["labels"].len(),
        40 + usize::from(crash_state.is_some())
    );
    for (collection, documents) in database
        .iter()
        .filter(|(name, _)| name.as_str() != "roster")
    {
        for document in documents {
            let encoded = serde_json::to_string(document).unwrap();
            for sentinel in [PASSWORD_SENTINEL, PHONE_SENTINEL, "token-sentinel-"] {
                assert!(
                    !encoded.contains(sentinel),
                    "credential leaked into {collection}: {sentinel}"
                );
            }
        }
    }
    server.abort();
}

async fn journal_fixture() -> (
    Database,
    saltation_gen::shared::truth::TruthStore,
    JoinHandle<()>,
) {
    let database = Database::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!(
        "mongodb://{}/fixture?directConnection=true&serverSelectionTimeoutMS=2000",
        listener.local_addr().unwrap()
    );
    let observed = database.clone();
    let server = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(mongo_connection(
                socket,
                observed.clone(),
                None,
                Arc::new(Mutex::new(None)),
            ));
        }
    });
    let truth = saltation_gen::shared::truth::TruthStore::new(&uri)
        .await
        .unwrap();
    (database, truth, server)
}

#[tokio::test]
async fn normalized_journal_rejects_legacy_identity_mismatch_and_stale_writers() {
    use saltation_gen::shared::truth::MyDataJournal;
    let (database, truth, server) = journal_fixture().await;
    let identity = doc! {"build":"build-a", "workload":"mydata-v1", "inputs":{"normal_count":20_000_i64,"fraud_cycles":1_i64}, "actor_plan_digest":"ordered-actors-a", "operation_plan_digest":"operations-a"};
    let (old, _) = MyDataJournal::claim(&truth, "fenced", "old".into(), identity.clone(), None)
        .await
        .unwrap();
    old.put(
        "mydata_actors",
        "0",
        doc! {"customer_no":"C1", "account_no":"1"},
    )
    .await
    .unwrap();
    let (current, _) = MyDataJournal::claim(
        &truth,
        "fenced",
        "new".into(),
        identity.clone(),
        Some("old"),
    )
    .await
    .unwrap();
    let before = database.lock().unwrap().clone();
    assert!(
        old.put("mydata_actors", "0", doc! {"customer_no":"stale"})
            .await
            .unwrap_err()
            .to_string()
            .contains("stale")
    );
    assert!(old.manifest(doc! {"completed":true}).await.is_err());
    assert!(old.release().await.is_err());
    assert_eq!(*database.lock().unwrap(), before);
    current
        .manifest(doc! {"completed":true,"summary":{"operations_completed":0}})
        .await
        .unwrap();
    current.release().await.unwrap();
    for key in [
        "build",
        "workload",
        "inputs",
        "actor_plan_digest",
        "operation_plan_digest",
    ] {
        let mut incompatible = identity.clone();
        incompatible.insert(key, "changed");
        let result = MyDataJournal::claim(&truth, "fenced", "bad".into(), incompatible, None).await;
        assert!(result.is_err(), "accepted changed {key} on completed run");
    }
    database.lock().unwrap().get_mut("runs").unwrap().push(
        doc! {"_id":"legacy", "kind":"generator-mydata", "operations":{},"progress":{"actors":[]}},
    );
    let error = MyDataJournal::claim(&truth, "legacy", "owner".into(), identity, None)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("legacy"));
    server.abort();
}

#[tokio::test]
async fn normalized_journal_rejects_nested_secret_fields() {
    use saltation_gen::shared::truth::MyDataJournal;
    let (database, truth, server) = journal_fixture().await;
    let (journal, _) = MyDataJournal::claim(
        &truth,
        "secret-free",
        "owner".into(),
        doc! {"build":"test"},
        None,
    )
    .await
    .unwrap();
    for key in ["password", "phone", "access_token"] {
        let mut secret = Document::new();
        secret.insert(key, PASSWORD_SENTINEL);
        let row = doc! {"nested":[{"deeper":secret}]};
        assert!(
            journal
                .put("mydata_actors", "secret", row.clone())
                .await
                .is_err(),
            "accepted {key}"
        );
        assert!(
            journal.manifest(row).await.is_err(),
            "accepted manifest {key}"
        );
    }
    assert!(
        !serde_json::to_string(&*database.lock().unwrap())
            .unwrap()
            .contains(PASSWORD_SENTINEL)
    );
    server.abort();
}

#[tokio::test]
async fn interrupted_actor_initialization_rejects_changed_plan_before_http() {
    use saltation_gen::{features::mydata, shared::truth::TruthStore};
    let database = Database::default();
    database.lock().unwrap().insert("roster".into(), ["1", "2"].map(|id| doc! {"customer_no":format!("C{id}"),"account_no":id,"phone":format!("{PHONE_SENTINEL}-{id}"),"password":PASSWORD_SENTINEL}).to_vec());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!(
        "mongodb://{}/fixture?directConnection=true&serverSelectionTimeoutMS=2000",
        listener.local_addr().unwrap()
    );
    let observed = database.clone();
    let (signal, interrupted) = tokio::sync::oneshot::channel();
    let gate = Arc::new(Mutex::new(Some(signal)));
    let server = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(mongo_connection(
                socket,
                observed.clone(),
                Some("initialization"),
                gate.clone(),
            ));
        }
    });
    let truth = TruthStore::new(&uri).await.unwrap();
    let dispatches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = dispatches.clone();
    let (bank, traffic) = fake(40, move |_| {
        observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        json!({"access_token":TOKEN,"institution_code":"998","contract_no":"contract","policy_no":"policy","opened_at":"2026-01-01T12:00:00+09:00","plan_no":"plan","inv_account_no":"investment","pension_no":"pension"})
    }).await;
    let first_bank = bank.clone();
    let first_truth = truth.clone();
    let mut driver = tokio::spawn(async move {
        mydata::run_with_recovery(
            &first_bank,
            &first_truth,
            "initializing",
            1,
            1,
            Some("old"),
            None,
        )
        .await
    });
    tokio::select! {
        result = &mut driver => panic!("driver exited before initialization interruption: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(10), interrupted) => result.unwrap().unwrap(),
    }
    driver.abort();
    assert!(driver.await.unwrap_err().is_cancelled());
    assert_eq!(dispatches.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(
        published_rows(&database.lock().unwrap(), "initializing", "mydata_actors").len(),
        1
    );
    database.lock().unwrap().get_mut("roster").unwrap()[0].insert("account_no", "changed");
    let error = mydata::run_with_recovery(&bank, &truth, "initializing", 1, 1, None, Some("old"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("compatibility"));
    assert_eq!(dispatches.load(std::sync::atomic::Ordering::SeqCst), 0);
    database.lock().unwrap().get_mut("roster").unwrap()[0].insert("account_no", "1");
    let summary = mydata::run_with_recovery(&bank, &truth, "initializing", 1, 1, None, Some("old"))
        .await
        .unwrap();
    assert_eq!(summary["operations_completed"], 34);
    assert_eq!(traffic.await.unwrap().len(), 40);
    assert_eq!(
        published_rows(&database.lock().unwrap(), "initializing", "mydata_actors").len(),
        6
    );
    database.lock().unwrap().get_mut("roster").unwrap()[0].insert("account_no", "changed-again");
    assert!(
        mydata::run(&bank, &truth, "initializing", 1, 1)
            .await
            .unwrap_err()
            .to_string()
            .contains("compatibility")
    );
    assert_eq!(dispatches.load(std::sync::atomic::Ordering::SeqCst), 40);
    server.abort();
}

fn published_rows(
    database: &BTreeMap<String, Vec<Document>>,
    run_id: &str,
    collection: &str,
) -> Vec<Document> {
    let manifest = database["runs"]
        .iter()
        .find(|row| row.get_str("_id") == Ok(run_id))
        .unwrap();
    let generation = manifest.get_i64("generation").unwrap();
    let published = manifest.get_i64("published").unwrap();
    let mut latest = BTreeMap::new();
    for record in database.get(collection).into_iter().flatten() {
        if record.get_str("run_id") != Ok(run_id)
            || record.get_i64("generation") != Ok(generation)
            || record.get_i64("sequence").unwrap() > published
        {
            continue;
        }
        let key = record.get_str("key").unwrap();
        let mut row = record.get_document("row").unwrap().clone();
        row.insert("fixture_key", key);
        latest.insert(key.to_owned(), row);
    }
    latest.into_values().collect()
}
