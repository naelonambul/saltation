use saltation_gen::shared::bank::{BankClient, Context};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};

const TOKEN: &str = "synthetic-token";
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
            if let Some(eq) = op.get("$eq") {
                return value == Some(eq);
            }
        }
        value == Some(expected) || (value.is_none() && expected == &mongodb::bson::Bson::Null)
    })
}

fn apply_update(row: &mut Document, update: &Document) {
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
    let collection = request.get_str(command).unwrap();
    let mut database = database.lock().unwrap();
    let rows = database.entry(collection.into()).or_default();
    match command {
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
                rows.push(change.get_document("$setOnInsert").unwrap().clone());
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
async fn mongo_connection(mut stream: TcpStream, database: Database) -> anyhow::Result<()> {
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

async fn exercise_run(crash_state: Option<&str>) {
    use saltation_gen::{features::mydata, shared::truth::TruthStore};
    let db = Database::default();
    db.lock().unwrap().insert("roster".into(), ["2","1"].map(|id|doc!{"customer_no":format!("C{id}"),"account_no":id,"phone":id,"password":"synthetic"}).to_vec());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!(
        "mongodb://{}/fixture?directConnection=true&serverSelectionTimeoutMS=2000",
        listener.local_addr().unwrap()
    );
    let mongo = db.clone();
    let server = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(mongo_connection(socket, mongo.clone()));
        }
    });
    let truth = TruthStore::new(&uri).await.unwrap();
    let snapshot = Arc::new(Mutex::new(None));
    let capture = snapshot.clone();
    let observed = db.clone();
    let (bank,traffic)=fake(40,move |req|{
        let mongo=observed.lock().unwrap();
        let labels=&mongo["labels"];
        let label=labels.last().unwrap();
        assert_eq!(label.get_str("request_id").unwrap(), req.headers["x-request-id"]);
        let index=labels.len()-1;
        if index==25 {*capture.lock().unwrap()=Some(mongo.clone());}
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
                assert_eq!(req.json()["phone"], account);
            }
        } else {
            assert_eq!(label.get_str("subject_type"), Ok("account"));
            assert_eq!(label.get_str("subject_id"), Ok(account));
        }
        json!({"access_token":TOKEN,"institution_code":"998","contract_no":"contract","policy_no":"policy","opened_at":"2026-01-01T12:00:00+09:00","plan_no":"plan","inv_account_no":"investment","pension_no":"pension"})
    }).await;
    let summary = mydata::run(&bank, &truth, "r1", 1, 1).await.unwrap();
    assert_eq!(
        summary,
        json!({"run_id":"r1","normal_customers":1,"fraud_instances":{"M1":1,"M2":1,"M3":1,"M4":1},"requests_sent":40,"labels_written":40})
    );
    let requests = traffic.await.unwrap();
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
    assert_eq!(db.lock().unwrap()["labels"].len(), 40);
    if let Some(state) = crash_state {
        let mut saved = snapshot.lock().unwrap().clone().unwrap();
        let manifest = &mut saved.get_mut("runs").unwrap()[0];
        manifest.insert("owner", "old-owner");
        let step = "a2_1_insurance_enroll";
        manifest
            .get_document_mut("operations")
            .unwrap()
            .get_document_mut(step)
            .unwrap()
            .insert("state", state);
        saved
            .get_mut("roster")
            .unwrap()
            .push(doc! {"customer_no":"C0","account_no":"0","phone":"0","password":"synthetic"});
        *db.lock().unwrap() = saved;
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
        let original_id = requests[25].headers["x-request-id"].clone();
        let original_body = requests[25].json();
        let replay_db = db.clone();
        let policies = Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
        let committed = policies.clone();
        let key = original_body["idempotency_key"]
            .as_str()
            .unwrap()
            .to_owned();
        if state == "sent" {
            committed
                .lock()
                .unwrap()
                .insert(key.clone(), "committed-policy".into());
        }
        let (resumed, traffic) = fake(16, move |req| {
            let db = replay_db.lock().unwrap();
            assert!(db["labels"].iter().any(|label| label.get_str("request_id")==Ok(&req.headers["x-request-id"])));
            let mut reply=json!({"access_token":TOKEN,"institution_code":"998","contract_no":"contract","policy_no":"policy","opened_at":"2026-01-01T12:00:00+09:00","inv_account_no":"investment","pension_no":"pension"});
            if req.target=="/insurance/v1/policies" {
                let body=req.json();
                let mut policies=policies.lock().unwrap();
                if req.headers["x-request-id"]==original_id {
                    assert_eq!(body,original_body);
                }
                let policy=policies.entry(body["idempotency_key"].as_str().unwrap().to_owned()).or_insert_with(||"fresh-policy".into());
                reply["policy_no"]=json!(policy);
            }
            reply
        }).await;
        assert_eq!(
            mydata::run_with_recovery(&resumed, &truth, "r1", 1, 1, None, Some("old-owner"))
                .await
                .unwrap(),
            summary
        );
        let replay = traffic.await.unwrap();
        assert_eq!(
            replay[1].headers["x-request-id"],
            requests[25].headers["x-request-id"]
        );
        assert_eq!(replay[1].json(), requests[25].json());
        assert_eq!(committed.lock().unwrap().len(), 2);
        let first_policy = if state == "sent" {
            "committed-policy"
        } else {
            "fresh-policy"
        };
        assert_eq!(
            replay[2].target,
            format!("/insurance/v1/policies/{first_policy}/claims")
        );
        for (i, (actual, expected)) in replay.iter().zip(&requests[24..]).enumerate() {
            if ![2, 5].contains(&i) {
                assert_eq!(actual.target, expected.target);
            }
        }
        assert_eq!(replay[0].json()["phone"], "1");
        assert_eq!(replay[3].json()["phone"], "2");
        let db = db.lock().unwrap();
        let ids = db["labels"]
            .iter()
            .map(|r| r.get_str("request_id").unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(db["labels"].len(), 40);
        assert_eq!(ids.len(), 40);
        assert!(
            requests[..25]
                .iter()
                .chain(&replay)
                .all(|r| ids.contains(r.headers["x-request-id"].as_str()))
        );
    }
    server.abort();
}
