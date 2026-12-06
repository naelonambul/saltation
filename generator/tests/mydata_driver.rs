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
}

use mongodb::bson::{Document, doc};
use std::{
    io::Cursor,
    sync::{Arc, Mutex},
};
use tokio::net::TcpStream;
type Database = Arc<Mutex<BTreeMap<String, Vec<Document>>>>;

fn matches_filter(row: &Document, filter: &Document) -> bool {
    filter
        .iter()
        .all(|(key, value)| row.get(key) == Some(value))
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
            let count = rows
                .iter()
                .filter(|row| matches_filter(row, filter))
                .count();
            doc! {"ok":1,"cursor":{"id":0_i64,"ns":format!("fixture.{collection}"),"firstBatch":[{"n":count as i64}]}}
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
            if collection == "runs"
                && documents.iter().any(|doc| {
                    rows.iter()
                        .any(|row| row.get("_id") == doc.as_document().unwrap().get("_id"))
                })
            {
                return doc! {"ok":1,"n":0,"writeErrors":[{"index":0,"code":11000,"errmsg":"duplicate run id"}]};
            }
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
                row.extend(change.get_document("$set").unwrap().clone());
            } else {
                return doc! {"ok":1,"n":0,"nModified":0};
            }
            doc! {"ok":1,"n":1,"nModified":1}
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
    use saltation_gen::{features::mydata, shared::truth::TruthStore};
    let db = Database::default();
    db.lock().unwrap().insert("roster".into(), ["2","1"].map(|id|doc!{"customer_no":format!("C{id}"),"account_no":id,"phone":format!("{PHONE_SENTINEL}-{id}"),"password":PASSWORD_SENTINEL}).to_vec());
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
    let policies = Arc::new(Mutex::new(BTreeMap::new()));
    let committed = policies.clone();
    let observed = db.clone();
    let login_ids = Arc::new(Mutex::new(BTreeSet::new()));
    let wire_login_ids = login_ids.clone();
    let active_tokens = Arc::new(Mutex::new(BTreeMap::new()));
    let (bank,traffic)=fake(40,move |req|{
        let mongo=observed.lock().unwrap();
        let labels=&mongo["labels"];
        let index = labels.len() - 1;
        assert_eq!(mongo["runs"][0].get_bool("completed"), Ok(false));
        let matching = labels.iter().filter(|label| label.get_str("request_id")==Ok(&req.headers["x-request-id"])).collect::<Vec<_>>();
        assert_eq!(matching.len(), 1, "every dispatch must have exactly one preexisting label");
        let label = matching[0];
        let login = req.target == "/v2.0/ext/auth/login";
        let starts = [0, 20, 24, 27, 30, 33];
        let actor = starts.partition_point(|&start| start <= index) - 1;
        let key = label.get_document("_id").unwrap();
        assert_eq!(key.get_str("run_id"), Ok("r1"));
        assert_eq!(key.get_i64("actor"), Ok(actor as i64));
        assert_eq!(key.get_i64("sequence"), Ok((index - starts[actor]) as i64));
        let method = key.get_str("method").unwrap();
        assert_eq!(method == "login", login);
        if matches!(index, 22 | 23 | 26 | 29) {
            assert_eq!(method, "insurance_claim");
        }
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
            let policy = policies.entry(key).or_insert_with(|| format!("policy-{index}"));
            response["policy_no"] = json!(policy);
        }
        response
    }).await;
    let summary = mydata::run(&bank, &truth, "r1", 1, 1).await.unwrap();
    assert_eq!(
        summary,
        json!({"run_id":"r1","normal_customers":1,"fraud_instances":{"M1":1,"M2":1,"M3":1,"M4":1},"operations_completed":34,"attempts_confirmed":40,"attempts_uncertain":0,"labels_written":40})
    );
    let requests = traffic.await.unwrap();
    assert_eq!(requests.len(), 40);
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
    assert!(mydata::run(&bank, &truth, "r1", 1, 1).await.is_err());
    assert!(
        mydata::run(&bank, &truth, "short-roster", 3, 0)
            .await
            .is_err()
    );
    let database = db.lock().unwrap();
    assert_eq!(database["runs"][1].get_bool("completed"), Ok(false));
    assert_eq!(database["labels"].len(), 40);
    assert_eq!(database["runs"][0].get_bool("completed"), Ok(true));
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
