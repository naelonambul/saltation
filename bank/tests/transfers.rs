//! Step 7 proof: in-bank transfers, rejections, the daily limit, idempotency
//! (replay, conflicting payload, 200 concurrent duplicates) and concurrency
//! (1,000 random two-way transfers on 32 tasks: no deadlock errors, total
//! balance unchanged, every transfer offsets, every balance equals its rows).

mod common;

#[path = "transfers_tuning/mod.rs"]
mod tuning;

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};

use bank::core_rpc::{self, CoreClient};
use bank::shared::db::SqlStmt;
use bank::sql_stmt;
use common::{Api, api, assert_contract, bank_tran_id, call, new_id, unique_digits};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const SUM_BALANCES: SqlStmt = sql_stmt!("test.sum_balances", "sql/sum_balances.sql");
const BAD_TRANSFERS: SqlStmt = sql_stmt!("test.bad_transfers", "sql/bad_transfers.sql");
const BAD_BALANCES: SqlStmt = sql_stmt!("test.bad_balances", "sql/bad_balances.sql");
const BAD_RUNNING: SqlStmt = sql_stmt!("test.bad_running_balances", "sql/bad_running_balances.sql");
const COUNT_BTID: SqlStmt = sql_stmt!("test.count_transfers_btid", "sql/count_transfers_btid.sql");
const REQUEST_EVENTS: SqlStmt = sql_stmt!(
    "test.count_events_for_request",
    "sql/count_events_for_request.sql"
);
const REQUEST_STATUS: SqlStmt = sql_stmt!("test.request_status", "sql/request_status.sql");

struct Customer {
    token: String,
    accounts: Vec<(String, String)>, // (account_no, fintech_use_num)
    prefix: String,
}

async fn customer(api: &Api, accounts: usize, opening: i64) -> Customer {
    let n = unique_digits(8);
    let phone = format!("010{n}");
    let customer_no = format!("C{n}");
    let (status, body) = call(&api.generator, "POST", "/internal/v1/seed/customers", &new_id(), None, Some(json!({
        "customers": [{ "customer_no": customer_no, "name": "박송금", "phone": phone, "address": "대구",
                        "customer_type": "INDIVIDUAL", "password": "pw-transfer" }]
    })))
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let prefix = format!("97{n}");
    let list: Vec<Value> = (0..accounts)
        .map(|i| json!({ "customer_no": customer_no, "atm_pin": common::TEST_ATM_PIN, "account_no": format!("{prefix}{i:02}"), "opening_balance": opening }))
        .collect();
    let (status, body) = call(
        &api.generator,
        "POST",
        "/internal/v1/seed/accounts",
        &new_id(),
        None,
        Some(json!({ "accounts": list })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let accounts = body["accounts"]
        .as_array()
        .expect("accounts")
        .iter()
        .map(|a| {
            (
                a["account_no"].as_str().expect("no").to_owned(),
                a["fintech_use_num"].as_str().expect("fin").to_owned(),
            )
        })
        .collect();
    let (status, body) = call(
        &api.generator,
        "POST",
        "/v2.0/ext/auth/login",
        &new_id(),
        None,
        Some(json!({ "phone": phone, "password": "pw-transfer", "device_id": "dev-t" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    Customer {
        token: body["access_token"].as_str().expect("token").to_owned(),
        accounts,
        prefix,
    }
}

fn transfer_body(btid: &str, from_fin: &str, to_account: &str, amount: i64) -> Value {
    json!({
        "bank_tran_id": btid, "fintech_use_num": from_fin, "tran_amt": amount.to_string(),
        "transfer_purpose": "TR",
        "recv_client_name": "수취인", "recv_client_bank_code": "998", "recv_client_account_num": to_account,
    })
}

async fn transfer(api: &Api, token: &str, mut body: Value) -> (StatusCode, Value, String) {
    body["tran_dtime"] = json!(
        api.state
            .clock
            .state()
            .await
            .expect("clock")
            .business_time
            .format("%Y%m%d%H%M%S")
            .to_string()
    );
    let r = new_id();
    let (status, json) = call(
        &api.generator,
        "POST",
        "/v2.0/transfer/withdraw/fin_num",
        &r,
        Some(token),
        Some(body),
    )
    .await;
    (status, json, r)
}

#[tokio::test]
async fn customer_mutations_work_over_core_rpc() {
    let api = api().await;
    let sender = common::customer(&api, 2_000_000).await;
    let recipient = common::customer(&api, 0).await;
    let now = api.state.clock.state().await.unwrap().business_time;
    let tran_dtime = now.format("%Y%m%d%H%M%S").to_string();

    let mut core_state = api.state.clone();
    core_state.core_rpc_token = Some("test-core-secret".into());
    let (rpc_paths, mut received_paths) = tokio::sync::mpsc::unbounded_channel();
    let core = core_rpc::router()
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let rpc_paths = rpc_paths.clone();
                async move {
                    assert_eq!(request.method(), Method::POST);
                    assert_eq!(request.headers()["x-core-token"], "test-core-secret");
                    assert!(
                        ulid::Ulid::from_string(
                            request.headers()["x-request-id"].to_str().unwrap()
                        )
                        .is_ok()
                    );
                    rpc_paths.send(request.uri().path().to_owned()).unwrap();
                    next.run(request).await
                }
            },
        ))
        .with_state(core_state);
    let core_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_listener.local_addr().unwrap();
    let core_server = tokio::spawn(async move { axum::serve(core_listener, core).await.unwrap() });

    let mut service_state = api.state.clone();
    service_state.core_target = bank::app::CoreTarget::Remote(
        CoreClient::new(format!("http://{core_addr}"), "test-core-secret").unwrap(),
    );
    let service = common::generator_router(service_state);
    let service_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service_addr = service_listener.local_addr().unwrap();
    let service_server =
        tokio::spawn(async move { axum::serve(service_listener, service).await.unwrap() });

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let request = |method,
                   path: &str,
                   token: &str,
                   body: Option<Value>,
                   status,
                   schema: Option<&'static str>| {
        let mut request = http
            .request(method, format!("http://{service_addr}{path}"))
            .bearer_auth(token)
            .header("x-request-id", new_id());
        if let Some(body) = body {
            request = request.json(&body);
        }
        async move {
            let response = request.send().await.unwrap();
            let actual = response.status();
            let body: Value = response.json().await.unwrap();
            assert_eq!(actual, status, "{body}");
            if let Some(schema) = schema {
                assert_contract(schema, &body);
            }
            body
        }
    };
    let ok = StatusCode::OK;
    let conflict = StatusCode::CONFLICT;
    let token = sender.token.as_str();

    let inquiry = request(
        Method::POST,
        "/v2.0/inquiry/receive",
        token,
        Some(json!({
            "bank_tran_id": bank_tran_id(), "bank_code_std": "998",
            "account_num": recipient.account, "tran_amt": "1000", "tran_dtime": tran_dtime
        })),
        ok,
        Some("InquiryReceiveResponse"),
    )
    .await;
    assert_eq!(inquiry["bank_rsp_code"], "000");
    assert_eq!(inquiry["account_holder_name"], "김수취");

    let missing = request(
        Method::POST,
        "/v2.0/inquiry/receive",
        token,
        Some(json!({
            "bank_tran_id": bank_tran_id(), "bank_code_std": "998",
            "account_num": "1", "tran_amt": "1000", "tran_dtime": tran_dtime,
        })),
        StatusCode::UNPROCESSABLE_ENTITY,
        Some("BankRejected"),
    )
    .await;
    assert_eq!(missing["bank_rsp_code"], "404");

    let payees = "/v2.0/ext/payees";
    let payee_body = json!({"bank_code_std": "998", "account_num": recipient.account});
    let payee = request(
        Method::POST,
        payees,
        token,
        Some(payee_body.clone()),
        ok,
        Some("PayeeResponse"),
    )
    .await;
    let duplicate = request(
        Method::POST,
        payees,
        token,
        Some(payee_body),
        conflict,
        Some("Error"),
    )
    .await;
    assert_eq!(duplicate["rsp_code"], "A0007");
    let listed = request(
        Method::GET,
        payees,
        token,
        None,
        ok,
        Some("PayeeListResponse"),
    )
    .await;
    assert_eq!(listed["res_cnt"], "1");
    assert_eq!(listed["res_list"][0]["payee_id"], payee["payee_id"]);
    let payee_path = format!("{payees}?payee_id={}", payee["payee_id"].as_str().unwrap());
    request(
        Method::DELETE,
        &payee_path,
        token,
        None,
        ok,
        Some("Envelope"),
    )
    .await;
    let listed = request(
        Method::GET,
        payees,
        token,
        None,
        ok,
        Some("PayeeListResponse"),
    )
    .await;
    assert_eq!(listed["res_cnt"], "0");

    let btid = bank_tran_id();
    let mut payload = transfer_body(&btid, &sender.fin, &recipient.account, 1000);
    payload["tran_dtime"] = json!(tran_dtime);
    let withdraw = "/v2.0/transfer/withdraw/fin_num";
    let sent = request(
        Method::POST,
        withdraw,
        token,
        Some(payload.clone()),
        ok,
        Some("TransferResponse"),
    )
    .await;
    let replay = request(
        Method::POST,
        withdraw,
        token,
        Some(payload.clone()),
        ok,
        Some("TransferResponse"),
    )
    .await;
    for response in [&sent, &replay] {
        let request_id = response["request_id"].as_str().unwrap().to_owned();
        let events = text(&api, &REQUEST_EVENTS, request_id).await;
        assert_eq!(
            events
                .split(',')
                .filter(|event| *event == "request.completed")
                .count(),
            1
        );
    }
    assert_eq!(
        common::deposits::core(replay),
        common::deposits::core(sent.clone())
    );
    payload["tran_amt"] = json!("1001");
    let rejected = request(
        Method::POST,
        withdraw,
        token,
        Some(payload),
        conflict,
        Some("Error"),
    )
    .await;
    assert_eq!(rejected["rsp_code"], "A0007");
    assert_eq!(scalar(&api, &COUNT_BTID, Some(btid.clone())).await, 1);

    for (token, code) in [(token, "000"), (recipient.token.as_str(), "404")] {
        let result = request(
            Method::POST,
            "/v2.0/transfer/result",
            token,
            Some(json!({"req_list": [{"tran_no": "1", "org_bank_tran_id": btid}]})),
            ok,
            Some("TransferResultResponse"),
        )
        .await;
        assert_eq!(result["res_list"][0]["bank_rsp_code"], code);
    }

    let products = request(
        Method::GET,
        "/v2.0/ext/products",
        token,
        None,
        ok,
        Some("ProductListResponse"),
    )
    .await;
    assert!(
        products["res_list"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["product_type"] == "TERM")
    );
    let deposits = "/v2.0/ext/deposits";
    let deposit = request(
        Method::POST,
        deposits,
        token,
        Some(common::deposits::open_payload(&api, &sender.fin, 100_000).await),
        ok,
        Some("DepositTranResponse"),
    )
    .await;
    let deposit_id = deposit["deposit_id"].as_str().unwrap();
    let deposit_path = format!("{deposits}/{deposit_id}");
    let detail = request(
        Method::GET,
        &deposit_path,
        token,
        None,
        ok,
        Some("DepositResponse"),
    )
    .await;
    assert_eq!(detail["deposit_id"], deposit_id);
    assert_eq!(detail["balance_amt"], "100000");
    let identity = request(
        Method::GET,
        &format!("/internal/v1/deposits/{deposit_id}/identity"),
        token,
        None,
        ok,
        None,
    )
    .await;
    assert_eq!(identity["deposit_id"], deposit_id);
    assert_eq!(identity["linked_account_no"], sender.account);
    let invalid_payee = request(
        Method::POST,
        payees,
        token,
        Some(json!({"bank_code_std": "998", "account_num": identity["term_account_no"]})),
        StatusCode::UNPROCESSABLE_ENTITY,
        Some("PayeeRejected"),
    )
    .await;
    assert_eq!(invalid_payee["bank_rsp_code"], "403");
    let closed = request(
        Method::POST,
        &format!("{deposit_path}/close"),
        token,
        Some(common::deposits::close_payload(&api).await),
        ok,
        Some("DepositTranResponse"),
    )
    .await;
    assert_eq!(closed["close_type"], "EARLY");
    assert_eq!(closed["balance_amt"], "0");

    let loans = "/v2.0/ext/loans";
    let loan = request(
        Method::POST,
        loans,
        token,
        Some(json!({
            "bank_tran_id": bank_tran_id(), "fintech_use_num": sender.fin,
            "terms_id": "5", "tran_amt": "1000000", "tran_dtime": tran_dtime
        })),
        ok,
        Some("LoanTranResponse"),
    )
    .await;
    let loan_id = loan["loan_id"].as_str().unwrap();
    let loan_path = format!("{loans}/{loan_id}");
    let detail = request(
        Method::GET,
        &loan_path,
        token,
        None,
        ok,
        Some("LoanResponse"),
    )
    .await;
    assert_eq!(detail["loan_id"], loan_id);
    assert_eq!(detail["balance_amt"], "1000000");
    let repaid = request(
        Method::POST,
        &format!("{loan_path}/repay"),
        token,
        Some(json!({
            "bank_tran_id": bank_tran_id(), "tran_amt": "1000000", "tran_dtime": tran_dtime
        })),
        ok,
        Some("LoanTranResponse"),
    )
    .await;
    assert_eq!(repaid["account_state"], "09");
    assert_eq!(repaid["balance_amt"], "0");

    for path in [
        "payees/inquire",
        "payees/inquire",
        "payees/register",
        "payees/register",
        "payees/list",
        "payees/delete",
        "payees/list",
        "transfers/execute",
        "transfers/execute",
        "transfers/execute",
        "transfers/results",
        "transfers/results",
        "deposits/products",
        "deposits/execute",
        "deposits/detail",
        "deposits/identity",
        "payees/register",
        "deposits/execute",
        "loans/execute",
        "loans/detail",
        "loans/execute",
    ] {
        assert_eq!(
            received_paths.try_recv().unwrap(),
            format!("/core/v1/{path}")
        );
    }
    assert!(received_paths.try_recv().is_err());

    for (request_id, expected) in [
        (sent["request_id"].as_str().unwrap().to_owned(), true),
        (new_id(), false),
    ] {
        let response: Value = http
            .post(format!("http://{core_addr}/core/v1/requests/completed"))
            .header("x-core-token", "test-core-secret")
            .header("x-request-id", new_id())
            .json(&json!({ "request_id": request_id }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(response["committed"], expected);
    }

    service_server.abort();
    core_server.abort();
    assert!(service_server.await.unwrap_err().is_cancelled());
    assert!(core_server.await.unwrap_err().is_cancelled());
}

async fn scalar(api: &Api, stmt: &'static SqlStmt, param: Option<String>) -> i64 {
    api.state
        .db
        .run(move |s| match &param {
            Some(p) => s.query_row(stmt, &[p]),
            None => s.query_row(stmt, &[]),
        })
        .await
        .expect("scalar")
}

async fn text(api: &Api, stmt: &'static SqlStmt, param: String) -> String {
    api.state
        .db
        .run(move |s| s.query_row(stmt, &[&param]))
        .await
        .expect("text")
}

async fn assert_consistent(api: &Api) {
    assert_eq!(
        scalar(api, &BAD_TRANSFERS, None).await,
        0,
        "every transfer's two rows offset"
    );
    assert_eq!(
        scalar(api, &BAD_BALANCES, None).await,
        0,
        "every balance equals the sum of its rows"
    );
    assert_eq!(
        scalar(api, &BAD_RUNNING, None).await,
        0,
        "every balance_after is the running sum"
    );
}

#[tokio::test]
async fn transfers_rejections_limit_and_idempotency() {
    let api = api().await;
    let a = customer(&api, 2, 60_000_000).await;
    let b = customer(&api, 1, 0).await;
    let (a1, a1_fin) = a.accounts[0].clone();
    let (b1, b1_fin) = b.accounts[0].clone();

    // Success, with the contract shape and both rows.
    let btid = bank_tran_id();
    let (status, body, _) =
        transfer(&api, &a.token, transfer_body(&btid, &a1_fin, &b1, 10_000)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_contract("TransferResponse", &body);
    assert_eq!(
        scalar(&api, &SUM_BALANCES, Some(format!("{}%", b.prefix))).await,
        10_000
    );

    let time = api.state.clock.state().await.expect("clock").business_time;
    let path = format!(
        "/v2.0/account/balance/fin_num?bank_tran_id={}&fintech_use_num={b1_fin}&tran_dtime={}",
        bank_tran_id(),
        time.format("%Y%m%d%H%M%S")
    );
    let (status, balance) = call(
        &api.generator,
        "GET",
        &path,
        &new_id(),
        Some(&b.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{balance}");
    assert_eq!(balance["last_tran_date"], time.format("%Y%m%d").to_string());

    // Replay: same key and payload returns the stored result; no second movement.
    let (status, replay, _) =
        transfer(&api, &a.token, transfer_body(&btid, &a1_fin, &b1, 10_000)).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["bank_tran_id"], body["bank_tran_id"]);
    assert_eq!(replay["wd_limit_remain_amt"], body["wd_limit_remain_amt"]);
    // Same key, different payload: conflict.
    let (status, conflict, _) =
        transfer(&api, &a.token, transfer_body(&btid, &a1_fin, &b1, 20_000)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["rsp_code"], "A0007");
    assert_eq!(scalar(&api, &COUNT_BTID, Some(btid.clone())).await, 1);

    // Insufficient balance (B has 10,000): rejected and recorded, no movement.
    let (status, body, r) = transfer(
        &api,
        &b.token,
        transfer_body(&bank_tran_id(), &b1_fin, &a1, 1_000_000),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_contract("TransferRejected", &body);
    assert_eq!(body["bank_rsp_code"], "405");
    assert_eq!(text(&api, &REQUEST_STATUS, r).await, "REJECTED/405");

    // Same account.
    let (status, body, _) = transfer(
        &api,
        &a.token,
        transfer_body(&bank_tran_id(), &a1_fin, &a1, 1),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["bank_rsp_code"], "403");

    // Unknown receiver.
    let (status, body, _) = transfer(
        &api,
        &a.token,
        transfer_body(&bank_tran_id(), &a1_fin, "1", 1),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["bank_rsp_code"], "404");

    // Someone else's account as the source.
    let (status, _, _) = transfer(
        &api,
        &b.token,
        transfer_body(&bank_tran_id(), &a1_fin, &b1, 1),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Daily limit 50,000,000: 10,000 already sent; 49,990,000 passes, 1 more fails.
    let (status, body, _) = transfer(
        &api,
        &a.token,
        transfer_body(&bank_tran_id(), &a1_fin, &b1, 49_990_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["wd_limit_remain_amt"], "0");
    let (status, body, _) = transfer(
        &api,
        &a.token,
        transfer_body(&bank_tran_id(), &a1_fin, &b1, 1),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["bank_rsp_code"], "406");

    let business_time = api.state.clock.state().await.expect("clock").business_time;
    // Transfer result by bank_tran_id.
    let unknown_btid = bank_tran_id();
    for (token, org_bank_tran_id, expected_code) in [
        (&a.token, &btid, "000"),
        (&a.token, &unknown_btid, "404"),
        (&b.token, &btid, "404"),
    ] {
        let (status, body) = call(
            &api.generator,
            "POST",
            "/v2.0/transfer/result",
            &new_id(),
            Some(token),
            Some(json!({
                "check_type": "1",
                "tran_dtime": business_time.format("%Y%m%d%H%M%S").to_string(),
                "req_cnt": "1",
                "req_list": [{
                    "tran_no": "1",
                    "org_bank_tran_id": org_bank_tran_id,
                    "org_bank_tran_date": business_time.format("%Y%m%d").to_string(),
                    "org_tran_amt": "10000",
                }],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_contract("TransferResultResponse", &body);
        assert_eq!(
            body["res_list"][0]["bank_rsp_code"], expected_code,
            "{body}"
        );
    }

    assert_consistent(&api).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_duplicates_move_money_once() {
    let api = Arc::new(api().await);
    let a = customer(&api, 1, 1_000_000).await;
    let b = customer(&api, 1, 0).await;
    let btid = bank_tran_id();
    let body = transfer_body(&btid, &a.accounts[0].1, &b.accounts[0].0, 1_234);
    let mut tasks = Vec::new();
    for _ in 0..200 {
        let api = api.clone();
        let token = a.token.clone();
        let body = body.clone();
        tasks.push(tokio::spawn(
            async move { transfer(&api, &token, body).await.0 },
        ));
    }
    let mut ok = 0;
    for t in tasks {
        let status = t.await.expect("task");
        assert!(status == StatusCode::OK, "duplicate returned {status}");
        ok += 1;
    }
    assert_eq!(ok, 200);
    assert_eq!(
        scalar(&api, &COUNT_BTID, Some(btid)).await,
        1,
        "200 duplicates move money once"
    );
    assert_eq!(
        scalar(&api, &SUM_BALANCES, Some(format!("{}%", b.prefix))).await,
        1_234
    );
    assert_consistent(&api).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn random_two_way_transfers_keep_the_books_consistent() {
    let api = Arc::new(api().await);
    let c = Arc::new(customer(&api, 20, 1_000_000).await);
    let before = scalar(&api, &SUM_BALANCES, Some(format!("{}%", c.prefix))).await;
    assert_eq!(before, 20_000_000);

    let mut tasks = Vec::new();
    for worker in 0..32u64 {
        let api = api.clone();
        let c = c.clone();
        tasks.push(tokio::spawn(async move {
            let mut seed = worker
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let mut next = move || {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (seed >> 33) as usize
            };
            let mut statuses = Vec::new();
            for _ in 0..(1000 / 32 + 1) {
                let from = next() % 20;
                let mut to = next() % 20;
                if to == from {
                    to = (to + 1) % 20;
                }
                let amount = (next() % 5_000 + 1) as i64;
                let body = transfer_body(
                    &bank_tran_id(),
                    &c.accounts[from].1,
                    &c.accounts[to].0,
                    amount,
                );
                statuses.push(transfer(&api, &c.token, body).await.0);
            }
            statuses
        }));
    }
    let mut ok = 0;
    for t in tasks {
        for status in t.await.expect("task") {
            assert!(
                status == StatusCode::OK || status == StatusCode::UNPROCESSABLE_ENTITY,
                "unexpected status {status} (deadlock, timeout or server error)"
            );
            if status == StatusCode::OK {
                ok += 1;
            }
        }
    }
    assert!(ok >= 1000, "at least 1,000 transfers succeeded, got {ok}");
    let after = scalar(&api, &SUM_BALANCES, Some(format!("{}%", c.prefix))).await;
    assert_eq!(after, before, "money is neither created nor destroyed");
    assert_consistent(&api).await;
}

const TRANSFER_FLAG: SqlStmt = sql_stmt!("test.transfer_flag", "sql/transfer_flag.sql");
const EXTERNAL_ROWS: SqlStmt = sql_stmt!("test.external_rows", "sql/external_rows.sql");

#[tokio::test]
async fn external_transfers_payee_flags_and_configured_limit() {
    let mut state = common::state().await;
    state.limits.transfer_daily = 100;
    let api = Api {
        public: bank::app::service_router(state.clone()),
        generator: common::generator_router(state.clone()),
        state,
    };
    let sender = common::customer(&api, 1000).await;
    let recipient = common::customer(&api, 0).await;
    let external = format!("94{}", unique_digits(10));
    common::seed_counterparty(&api, &external).await;

    // Over the configured limit is rejected before any ledger write.
    let mut over = transfer_body(&bank_tran_id(), &sender.fin, &external, 101);
    over["recv_client_bank_code"] = json!("901");
    let (status, body, _) = transfer(&api, &sender.token, over).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_contract("TransferRejected", &body);
    assert_eq!(body["bank_rsp_code"], "406");

    let unknown_id = bank_tran_id();
    let mut unknown = transfer_body(&unknown_id, &sender.fin, "1", 1);
    unknown["recv_client_bank_code"] = json!("901");
    let (status, body, _) = transfer(&api, &sender.token, unknown).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_contract("TransferRejected", &body);
    assert_eq!(body["bank_rsp_code"], "404");
    assert_eq!(scalar(&api, &COUNT_BTID, Some(unknown_id)).await, 0);
    assert_eq!(
        scalar(&api, &SUM_BALANCES, Some(sender.account.clone())).await,
        1000
    );

    for (bank, account) in [
        ("998", recipient.account.as_str()),
        ("901", external.as_str()),
    ] {
        for (registered, flag) in [(false, "N"), (true, "Y")] {
            if registered {
                common::register_payee(&api, &sender.token, bank, account).await;
            }
            let btid = bank_tran_id();
            let mut request = transfer_body(&btid, &sender.fin, account, 10);
            request["recv_client_bank_code"] = json!(bank);
            let (status, body, _) = transfer(&api, &sender.token, request).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_contract("TransferResponse", &body);
            assert_eq!(body["dps_bank_code_std"], bank);
            assert_eq!(
                body["dps_bank_name"],
                if bank == "901" {
                    "가람은행"
                } else {
                    "살테이션은행"
                }
            );
            assert_eq!(text(&api, &TRANSFER_FLAG, btid.clone()).await, flag);
            if bank == "901" {
                let rows: Vec<(String, i64, String, String, String, String)> = api
                    .state
                    .db
                    .run(move |s| s.query_all(&EXTERNAL_ROWS, &[&btid]))
                    .await
                    .expect("external rows");
                assert_eq!(
                    rows,
                    vec![(
                        sender.account.clone(),
                        -10,
                        "901".to_owned(),
                        external.clone(),
                        "외부수취인".to_owned(),
                        "transfer".to_owned()
                    )]
                );
            }
        }
    }
    assert_eq!(
        scalar(&api, &SUM_BALANCES, Some(sender.account.clone())).await,
        960
    );
    assert_consistent(&api).await;
}

#[tokio::test]
async fn large_configured_limit_keeps_response_contract_valid() {
    let mut state = common::state().await;
    state.limits.transfer_daily = i64::MAX;
    let api = Api {
        public: bank::app::service_router(state.clone()),
        generator: common::generator_router(state.clone()),
        state,
    };
    let sender = common::customer(&api, 100).await;
    let recipient = common::customer(&api, 0).await;
    let (status, body, _) = transfer(
        &api,
        &sender.token,
        transfer_body(&bank_tran_id(), &sender.fin, &recipient.account, 1),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_contract("TransferResponse", &body);
    assert_eq!(body["wd_limit_remain_amt"], "999999999999");
}
