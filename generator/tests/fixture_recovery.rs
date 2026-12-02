use std::{
    collections::BTreeMap,
    io::Cursor,
    sync::{Arc, Mutex},
    time::Duration,
};

use mongodb::bson::{Bson, Document, doc};
use saltation_gen::{
    features::{bc, behavior, cards},
    shared::{
        bank::BankClient,
        truth::{RecoveryJournal, TruthStore},
    },
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::Notify,
    task::JoinHandle,
};

const CLOCK: &str = "/internal/v1/clock";
const LOGIN: &str = "/v2.0/ext/auth/login";
const TRANSFER: &str = "/v2.0/transfer/withdraw/fin_num";
const START: &str = "/atm/v1/session";
const WITHDRAW: &str = "/atm/v1/cash/withdraw";
const CARD: &str = "/card/v1/authorize";

type Database = Arc<Mutex<BTreeMap<String, Vec<Document>>>>;

fn field<'a>(row: &'a Document, path: &str) -> Option<&'a Bson> {
    match path.split_once('.') {
        Some((key, tail)) => field(row.get_document(key).ok()?, tail),
        None => row.get(path),
    }
}

fn matches(row: &Document, filter: &Document) -> bool {
    filter.iter().all(|(key, value)| {
        let actual = field(row, key);
        if let Some(operator) = value.as_document() {
            if let Some(value) = operator.get("$eq") {
                return actual == Some(value);
            }
            if let Ok(exists) = operator.get_bool("$exists") {
                return exists == actual.is_some();
            }
        }
        actual.unwrap_or(&Bson::Null) == value
    })
}

fn set_field(row: &mut Document, path: &str, value: &Bson) {
    if let Some((key, tail)) = path.split_once('.') {
        set_field(row.get_document_mut(key).unwrap(), tail, value);
    } else {
        row.insert(path, value.clone());
    }
}

fn update(row: &mut Document, changes: &Document) {
    if let Ok(fields) = changes.get_document("$set") {
        for (key, value) in fields {
            set_field(row, key, value);
        }
    }
    if let Ok(fields) = changes.get_document("$unset") {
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
            let filter = request.get_document("filter").cloned().unwrap_or_default();
            let mut found: Vec<_> = rows
                .iter()
                .filter(|row| matches(row, &filter))
                .cloned()
                .collect();
            if request
                .get_document("projection")
                .is_ok_and(|projection| projection.get_i32("_id") == Ok(0))
            {
                for row in &mut found {
                    row.remove("_id");
                }
            }
            doc! { "ok": 1.0, "cursor": { "id": 0_i64, "ns": format!("fixture.{collection}"), "firstBatch": found } }
        }
        "insert" => {
            assert_eq!(
                request.get_document("writeConcern").unwrap().get_bool("j"),
                Ok(true)
            );
            let documents = request.get_array("documents").unwrap();
            rows.extend(
                documents
                    .iter()
                    .map(|row| row.as_document().unwrap().clone()),
            );
            doc! { "ok": 1.0, "n": documents.len() as i32 }
        }
        "findAndModify" => {
            let filter = request.get_document("query").unwrap();
            let value = rows.iter_mut().find(|row| matches(row, filter)).map(|row| {
                update(row, request.get_document("update").unwrap());
                row.clone()
            });
            let count = i32::from(value.is_some());
            doc! { "ok": 1.0, "value": value, "lastErrorObject": { "n": count } }
        }
        "update" => {
            assert_eq!(
                request.get_document("writeConcern").unwrap().get_bool("j"),
                Ok(true)
            );
            let mut count = 0;
            let mut upserted = Vec::new();
            for (index, entry) in request.get_array("updates").unwrap().iter().enumerate() {
                let entry = entry.as_document().unwrap();
                let filter = entry.get_document("q").unwrap();
                let fields = entry.get_document("u").unwrap();
                if let Some(row) = rows.iter_mut().find(|row| matches(row, filter)) {
                    update(row, fields);
                    count += 1;
                } else if entry.get_bool("upsert").unwrap_or(false) {
                    rows.push(fields.get_document("$setOnInsert").unwrap().clone());
                    upserted
                        .push(doc! { "index": index as i32, "_id": ulid::Ulid::new().to_string() });
                    count += 1;
                }
            }
            doc! { "ok": 1.0, "n": count, "nModified": count - upserted.len() as i32, "upserted": upserted }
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

#[derive(Debug, PartialEq, Eq)]
struct Request {
    path: String,
    id: String,
    context: [String; 3],
    body: Vec<u8>,
}

async fn request(stream: &mut TcpStream) -> anyhow::Result<(String, Request)> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap().to_owned();
    let path = parts.next().unwrap().to_owned();
    let mut headers = BTreeMap::new();
    loop {
        line.clear();
        assert_ne!(stream.read_line(&mut line).await?, 0);
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').unwrap();
        headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
    }
    let length = headers
        .get("content-length")
        .map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    Ok((
        method,
        Request {
            path,
            id: headers.remove("x-request-id").unwrap_or_default(),
            context: ["x-sim-ip", "x-sim-region", "x-sim-device"]
                .map(|key| headers.remove(key).unwrap_or_default()),
            body,
        },
    ))
}

fn assert_dispatch(database: &Database, request: &Request) {
    let database = database.lock().unwrap();
    let runs = &database["runs"];
    let op = runs
        .iter()
        .flat_map(|run| run.get_document("operations").unwrap().values())
        .filter_map(Bson::as_document)
        .find(|op| op.get_str("request_id").unwrap() == request.id)
        .unwrap();
    assert_eq!(op.get_str("state").unwrap(), "unconfirmed");
    let labels: Vec<_> = database["labels"]
        .iter()
        .filter(|row| row.get_str("request_id").unwrap() == request.id)
        .cloned()
        .map(Bson::Document)
        .collect();
    assert_eq!(op.get_array("labels").unwrap(), &labels);
    assert_eq!(labels.len(), if request.path == TRANSFER { 2 } else { 1 });
    let label = labels[0].as_document().unwrap();
    assert_eq!(
        label.get_str("subject_type").unwrap(),
        if request.path == LOGIN {
            "customer"
        } else {
            "account"
        }
    );
}

async fn bank(
    database: Database,
    start: &str,
    hold_first_transfer: bool,
    unresolved_path: Option<&'static str>,
) -> anyhow::Result<(
    BankClient,
    Arc<Mutex<Vec<Request>>>,
    Arc<Notify>,
    JoinHandle<()>,
)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let bank = BankClient::with_options(
        &format!("http://{}", listener.local_addr()?),
        Duration::from_secs(5),
        Duration::from_secs(5),
        0,
        Duration::ZERO,
    )?;
    let captured = Arc::new(Mutex::new(Vec::<Request>::new()));
    let notify = Arc::new(Notify::new());
    let (history, transfer_seen) = (captured.clone(), notify.clone());
    let mut clock = start.to_owned();
    let task = tokio::spawn(async move {
        let mut hold_transfer = hold_first_transfer;
        let mut held = None;
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (method, request) = self::request(&mut stream).await.unwrap();
            let (status, response) = match request.path.as_str() {
                CLOCK => (200, json!({"mode": "BACKFILL", "business_time": clock})),
                "/internal/v1/clock/set" => {
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    let target = body["business_time"].as_str().unwrap();
                    {
                        let rows = database.lock().unwrap();
                        let progress = rows["runs"][0].get_document("progress").unwrap();
                        assert_eq!(progress.get_str("intended").unwrap(), target);
                        assert_eq!(progress.get_str("current").unwrap(), clock);
                    }
                    clock = target.into();
                    (200, json!({"mode": "BACKFILL", "business_time": clock}))
                }
                "/internal/v1/seed/atm_terminals" => {
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    let terminal = body["atm_terminals"][0]["terminal_id"].as_str().unwrap();
                    (
                        200,
                        json!({"atm_terminals":1,"credentials":{(terminal):"fixture-terminal-token"}}),
                    )
                }
                "/internal/v1/outbox" => (200, json!({"undelivered": 0})),
                "/oauth/2.0/token" => (200, json!({"access_token": "fixture-token"})),
                path => {
                    assert_eq!(method, "POST");
                    assert_dispatch(&database, &request);
                    let (hold, unresolved) = (
                        path == TRANSFER && hold_transfer,
                        unresolved_path == Some(path),
                    );
                    let reply = if path == CARD {
                        let payload: Value = serde_json::from_slice(&request.body).unwrap();
                        let amount: i64 = payload["amount"].as_str().unwrap().parse().unwrap();
                        let decline = payload["merchant_name"] == "Union Food Hall";
                        let rate = if payload["currency"] == "USD" {
                            1_300
                        } else {
                            1
                        };
                        (
                            if decline { 422 } else { 200 },
                            json!({
                                "approved": !decline, "krw_amount": (amount * rate).to_string(),
                                "rsp_code": if decline { "A0004" } else { "A0000" },
                                "bank_rsp_code": if decline { "405" } else { "000" },
                                "decline_reason": decline.then_some("insufficient_balance"),
                            }),
                        )
                    } else {
                        assert!(matches!(path, LOGIN | TRANSFER | START | WITHDRAW));
                        (
                            200,
                            json!({
                                "rsp_code":"A0000", "bank_rsp_code":"000",
                                "access_token":"fixture-token", "atm_session_token":"atm-token",
                            }),
                        )
                    };
                    history.lock().unwrap().push(request);
                    if hold {
                        hold_transfer = false;
                        held = Some(stream);
                        transfer_seen.notify_one();
                        continue;
                    }
                    if unresolved {
                        continue;
                    }
                    reply
                }
            };
            let body = serde_json::to_vec(&response).unwrap();
            let headers = format!(
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(headers.as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
            if held.is_some() {
                drop(held.take());
            }
        }
    });
    Ok((bank, captured, notify, task))
}

async fn truth(start: u32, count: u32) -> anyhow::Result<(TruthStore, Database, JoinHandle<()>)> {
    let rows = (start..start + count).map(|number| doc! {
        "customer_no": format!("C{number:08}"), "account_no": format!("998{number:08}"),
        "phone": format!("010{number:08}"), "name": format!("김민준 {number}"), "password": "roster-password",
        "atm_pin": "1234", "fintech_use_num": number.to_string(), "card_no": format!("test-card-{number}"),
    }).collect();
    let collections = BTreeMap::from([
        ("roster".into(), rows),
        (
            "card_networks".into(),
            vec![doc! { "_id": "card-network", "client_secret": "network-secret" }],
        ),
    ]);
    let database = Arc::new(Mutex::new(collections));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let truth = TruthStore::new(&format!(
        "mongodb://{}/fixture?directConnection=true&serverSelectionTimeoutMS=2000",
        listener.local_addr()?
    ))
    .await?;
    let data = database.clone();
    let task = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(mongo_connection(stream, data.clone()));
        }
    });
    Ok((truth, database, task))
}

#[tokio::test]
async fn bc_requires_exact_exited_owner_and_replays_the_lost_transfer() -> anyhow::Result<()> {
    let (truth, database, mongo) = truth(1, 2).await?;
    let (bank, requests, transfer_seen, server) =
        bank(database.clone(), "2026-11-01T12:00:00+09:00", true, None).await?;
    let run = |amount, owner, exited| {
        bc::run(
            &bank,
            &truth,
            "bc",
            "99800000001",
            "99800000002",
            amount,
            10_000,
            owner,
            exited,
        )
    };
    let mut first = Box::pin(run(50_000, Some("exited"), None));
    tokio::select! {
        result = &mut first => panic!("first transfer unexpectedly returned: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), transfer_seen.notified()) => result?,
    }
    drop(first);
    for (amount, exited) in [
        (0, None),
        (50_001, Some("exited")),
        (50_000, None),
        (50_000, Some("wrong")),
    ] {
        assert!(run(amount, Some("replacement"), exited).await.is_err());
    }
    assert_eq!(requests.lock().unwrap().len(), 2);
    let result = run(50_000, Some("replacement"), Some("exited")).await?;
    assert_eq!(run(50_000, None, None).await?, result);
    let exited = RecoveryJournal::new(&truth, "bc", "exited");
    assert!(exited.release().await.is_err());
    let requests = requests.lock().unwrap();
    let paths: Vec<_> = requests
        .iter()
        .map(|request| request.path.as_str())
        .collect();
    assert_eq!(paths, [LOGIN, TRANSFER, LOGIN, TRANSFER, START, WITHDRAW]);
    assert_eq!(requests[1], requests[3]);
    assert_ne!(requests[0].id, requests[2].id);
    let runs = &database.lock().unwrap()["runs"];
    let saved = format!("{runs:?}");
    assert!(
        !saved.contains("roster-password")
            && !saved.contains("fixture-token")
            && !saved.contains("atm-token")
    );
    mongo.abort();
    server.abort();
    Ok(())
}

#[tokio::test]
async fn cards_preserves_expected_decline_and_completed_read() -> anyhow::Result<()> {
    let (truth, database, mongo) = truth(97_100_000, 4).await?;
    let (bank, requests, _, server) =
        bank(database, "2026-11-01T08:59:00+09:00", false, None).await?;
    let day = "2026-11-01".parse()?;
    let result = cards::run(&bank, &truth, "cards", 7, day, None).await?;
    assert_eq!(
        result.get_document("attempts")?,
        &doc! { "attempted": 10, "completed": 9, "declined": 1, "unresolved": 0 }
    );
    assert_eq!(
        result.get_document("instances")?,
        &doc! { "G": 1, "lookalike": 2, "normal": 1 }
    );
    assert_eq!(
        cards::run(&bank, &truth, "cards", 7, day, None).await?,
        result
    );
    assert_eq!(requests.lock().unwrap().len(), 10);
    mongo.abort();
    server.abort();
    Ok(())
}

#[tokio::test]
async fn behavior_leaves_lost_transfer_unconfirmed_and_stops_resume() -> anyhow::Result<()> {
    let (truth, database, mongo) = truth(97_200_000, 8).await?;
    let (bank, requests, _, server) = bank(
        database.clone(),
        "2026-11-01T09:58:00+09:00",
        false,
        Some(TRANSFER),
    )
    .await?;
    let day = "2026-11-01".parse()?;
    let run = || behavior::run(&bank, &truth, "behavior", 7, day, None);
    assert!(
        run()
            .await
            .unwrap_err()
            .to_string()
            .contains("outcome for e_baseline_transfer is unconfirmed")
    );
    assert!(
        run()
            .await
            .unwrap_err()
            .to_string()
            .contains("unconfirmed behavior operation requires diagnosis")
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
    let database = database.lock().unwrap();
    let progress = database["runs"][0].get_document("progress")?;
    let summary = progress.get_document("last_summary")?;
    assert_eq!(summary.get_i32("attempted")?, 2);
    assert_eq!(summary.get_i32("completed")?, 1);
    assert_eq!(summary.get_i32("unresolved")?, 1);
    assert_eq!(summary.get("finished_at"), Some(&Bson::Null));
    mongo.abort();
    server.abort();
    Ok(())
}

#[tokio::test]
async fn behavior_completes_all_motifs_and_reads_the_saved_summary() -> anyhow::Result<()> {
    let (truth, database, mongo) = truth(97_200_000, 8).await?;
    let (bank, requests, _, server) =
        bank(database, "2026-11-01T09:58:00+09:00", false, None).await?;
    let day = "2026-11-01".parse()?;
    let run = || behavior::run(&bank, &truth, "behavior", 7, day, None);
    let summary = run().await?;
    assert_eq!(run().await?, summary);
    assert_eq!(summary.get_i32("attempted")?, 18);
    assert_eq!(summary.get_i32("completed")?, 18);
    assert_eq!(summary.get_i32("recovery_logins")?, 0);
    assert_eq!(summary.get_i32("unresolved")?, 0);
    assert_eq!(
        summary.get_document("instances")?,
        &doc! { "E": 1, "F": 1, "lookalike": 4 }
    );
    assert_eq!(requests.lock().unwrap().len(), 18);
    mongo.abort();
    server.abort();
    Ok(())
}
