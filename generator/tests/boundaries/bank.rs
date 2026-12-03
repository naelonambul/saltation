use std::{collections::BTreeMap, time::Duration};

use saltation_gen::shared::bank::{
    BankClient, BankError, Context, atm_idempotency_key, bank_tran_id,
    bank_tran_id_with_client_code, new_ulid,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};

#[path = "../../src/shared/bank/operations.rs"]
mod operations;

const TOKEN: &str = "synthetic-token";
const REQUEST_ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const TRAN_TIME: &str = "20261130084500";
const BANK_TRAN_ID: &str = "M2026SALTGU000000001";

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

    fn assert_defaults(&self) {
        assert_ulid(&self.headers["x-request-id"]);
        assert!(!self.headers.contains_key("authorization"));
        assert!(
            self.headers
                .keys()
                .all(|header| header == "x-sim-token" || !header.starts_with("x-sim-"))
        );
    }
}

struct Reply {
    status: u16,
    body: Option<Value>,
    retry_after: Option<&'static str>,
}

fn reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        body: Some(body),
        retry_after: None,
    }
}

async fn fake(replies: Vec<Reply>) -> (BankClient, JoinHandle<Vec<Captured>>) {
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
        for reply in replies {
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
            let content = reply
                .body
                .map_or_else(Vec::new, |json| serde_json::to_vec(&json).unwrap());
            let mut response = format!(
                "HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                reply.status,
                content.len()
            );
            if let Some(retry_after) = reply.retry_after {
                response.push_str(&format!("Retry-After: {retry_after}\r\n"));
            }
            response.push_str("\r\n");
            stream
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
            stream.get_mut().write_all(&content).await.unwrap();
        }
        requests
    });
    (client, task)
}

fn context() -> Context {
    Context::new("192.0.2.1", "KR-11", "synthetic-device")
}

fn assert_ulid(id: &str) {
    assert_eq!(id.len(), 26);
    assert!(
        id.bytes()
            .all(|byte| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&byte))
    );
    assert!(id.as_bytes()[0] <= b'7');
}

fn assert_http_error(error: BankError, status: u16, body: Value) {
    assert_eq!(error.status(), Some(status));
    assert_eq!(error.body(), Some(&body));
    assert!(matches!(error, BankError::Http { .. }));
}

#[test]
fn identifiers_follow_python_formats() {
    let first = new_ulid();
    let second = new_ulid();
    assert_ulid(&first);
    assert_ulid(&second);
    assert!(first < second);
    assert_eq!(atm_idempotency_key().len(), 20);
    let id = bank_tran_id();
    assert_eq!(&id[..11], "M2026SALTGU");
    assert_eq!(id.len(), 20);
    assert!(
        id[11..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase())
    );
    assert!(bank_tran_id_with_client_code("ABC").starts_with("ABC0000000U"));
    assert!(bank_tran_id_with_client_code("ABCDEFGHIJK").starts_with("ABCDEFGHIJU"));
}

#[test]
fn operation_methods_paths_and_accepted_statuses_match_openapi() {
    use operations::*;
    let documents = [
        (
            "public",
            include_str!("../../../contracts/openapi/public.yaml"),
        ),
        (
            "internal",
            include_str!("../../../contracts/openapi/internal.yaml"),
        ),
        (
            "inbound",
            include_str!("../../../contracts/openapi/inbound.yaml"),
        ),
        ("atm", include_str!("../../../contracts/openapi/atm.yaml")),
        ("card", include_str!("../../../contracts/openapi/card.yaml")),
    ]
    .map(|(spec, document)| {
        (
            spec,
            serde_yaml::from_str::<serde_yaml::Value>(document).unwrap(),
        )
    });
    let documents = BTreeMap::from(documents);
    let operations = [
        ("internal", SEED_CUSTOMERS),
        ("internal", SEED_ACCOUNTS),
        ("internal", SEED_CARDS),
        ("internal", SEED_ANALYSTS),
        ("internal", OUTBOX_BACKLOG),
        ("public", LOGIN),
        ("public", BALANCE),
        ("public", TRANSFER),
        ("internal", SEED_COUNTERPARTIES),
        ("internal", SEED_COUNTERPARTY_CLIENTS),
        ("internal", CLOCK),
        ("internal", CLOCK_SET),
        ("internal", CLOCK_ADVANCE),
        ("internal", GO_LIVE),
        ("internal", SMS),
        ("inbound", CLIENT_TOKEN),
        ("card", CARD_AUTHORIZE),
        ("inbound", INBOUND_DEPOSIT),
        ("public", INQUIRY_RECEIVE),
        ("public", REGISTER_PAYEE),
        ("public", DELETE_PAYEE),
        ("public", PASSWORD_RESET_REQUEST),
        ("public", PASSWORD_RESET_CONFIRM),
        ("public", PAYEES),
        ("public", PRODUCTS),
        ("public", DEPOSIT),
        ("internal", DEPOSIT_IDENTITY),
        ("public", LOAN),
        ("public", OPEN_DEPOSIT),
        ("public", TAKE_LOAN),
        ("public", CLOSE_DEPOSIT),
        ("public", REPAY_LOAN),
        ("internal", SEED_ATM_TERMINALS),
        ("atm", ATM_START_SESSION),
        ("atm", ATM_END_SESSION),
        ("atm", ATM_WITHDRAW),
        ("atm", ATM_DEPOSIT),
        ("atm", ATM_BALANCE),
    ];
    for (spec, operation) in operations {
        let method = operation.method.as_str().to_ascii_lowercase();
        let responses = &documents[spec]["paths"][operation.path][method.as_str()]["responses"];
        let responses = responses
            .as_mapping()
            .unwrap_or_else(|| panic!("{spec} lacks {method} {} responses", operation.path));
        for status in operation.statuses {
            assert!(
                responses.contains_key(status.to_string())
                    || responses.contains_key(serde_yaml::Value::from(i64::from(*status))),
                "{spec} lacks {method} {} status {status}",
                operation.path
            );
        }
    }
    assert_eq!(
        SMS.resolve("{phone}", "01012345678"),
        "/internal/v1/sms/01012345678"
    );
}

#[tokio::test]
async fn oauth_card_and_login_wire() {
    let card = json!({
        "idempotency_key": "synthetic-payment-1",
        "card_no": "0000000000000018",
        "amount": "1200",
        "currency": "KRW",
        "merchant_name": " 테스트 가게 ",
        "mcc": "0123",
        "country": "KR",
        "entry_mode": "in_person",
        "latitude": "37.1200",
        "longitude": "127.34"
    });
    let decline = json!({"rsp_code": "A0004", "request_id": REQUEST_ID});
    let conflict = json!({"rsp_code": "A0007"});
    let (bank, requests) = fake(vec![
        reply(200, json!({"access_token": TOKEN})),
        reply(200, json!({"access_token": TOKEN})),
        reply(422, decline.clone()),
        reply(409, conflict.clone()),
        reply(200, json!({"access_token": TOKEN})),
    ])
    .await;
    let ctx = context();
    assert_eq!(
        bank.client_token("cp-901", "secret+ &", None, None, None)
            .await
            .unwrap(),
        TOKEN
    );
    assert_eq!(
        bank.client_token(
            "network",
            "secret",
            Some("card"),
            Some(REQUEST_ID),
            Some(&ctx)
        )
        .await
        .unwrap(),
        TOKEN
    );
    assert_eq!(
        bank.card_authorize(REQUEST_ID, TOKEN, &ctx, &card)
            .await
            .unwrap(),
        (422, decline)
    );
    assert_http_error(
        bank.card_authorize(REQUEST_ID, TOKEN, &ctx, &card)
            .await
            .unwrap_err(),
        409,
        conflict,
    );
    assert_eq!(
        bank.login(REQUEST_ID, "01012345678", "test-password", &ctx)
            .await
            .unwrap(),
        TOKEN
    );

    let requests = requests.await.unwrap();
    let [default_token, card_token, authorization, failed, login] = requests.as_slice() else {
        panic!("expected five requests");
    };
    for token in [default_token, card_token] {
        assert_eq!(
            (token.method.as_str(), token.target.as_str()),
            ("POST", "/oauth/2.0/token")
        );
        assert_eq!(
            &token.headers["content-type"],
            "application/x-www-form-urlencoded"
        );
        assert!(!token.headers.contains_key("authorization"));
    }
    default_token.assert_defaults();
    assert_eq!(
        default_token.body,
        b"client_id=cp-901&client_secret=secret%2B+%26&scope=oob&grant_type=client_credentials"
    );
    card_token.assert_context(REQUEST_ID);
    assert_eq!(
        card_token.body,
        b"client_id=network&client_secret=secret&scope=card&grant_type=client_credentials"
    );
    assert_eq!(authorization, failed);
    authorization.assert_context(REQUEST_ID);
    authorization.assert_bearer();
    assert_eq!(
        (authorization.method.as_str(), authorization.target.as_str()),
        ("POST", "/card/v1/authorize")
    );
    assert_eq!(&authorization.headers["content-type"], "application/json");
    assert_eq!(authorization.json(), card);
    login.assert_context(REQUEST_ID);
    assert_eq!(
        (login.method.as_str(), login.target.as_str()),
        ("POST", "/v2.0/ext/auth/login")
    );
    assert!(!login.headers.contains_key("authorization"));
    assert_eq!(
        login.json(),
        json!({"phone": "01012345678", "password": "test-password", "device_id": "synthetic-device"})
    );
}

#[tokio::test]
async fn retries_keep_context_request_id_and_transaction_key() {
    let busy = json!({"rsp_code": "A0013"});
    let (bank, requests) = fake(vec![
        reply(503, busy.clone()),
        reply(503, busy.clone()),
        reply(200, json!({"rsp_code": "A0000"})),
        reply(503, busy),
        reply(404, json!({"rsp_code": "A0003"})),
        reply(200, json!({"undelivered": "30001"})),
        reply(200, json!({"undelivered": 5000})),
    ])
    .await;
    let ctx = context();
    let memo = "가나다라마바사아자차카타파하🙂extra";
    let transfer = || {
        bank.transfer(
            REQUEST_ID,
            TOKEN,
            &ctx,
            "000000000000000000000001",
            "9981234",
            "받는 분",
            1200,
            Some(memo),
            Some(TRAN_TIME),
            None,
            Some(BANK_TRAN_ID),
        )
    };
    assert_http_error(
        transfer().await.unwrap_err(),
        503,
        json!({"rsp_code": "A0013"}),
    );
    assert_eq!(transfer().await.unwrap().0, 200);

    let (status, _) = bank
        .balance("", TOKEN, &ctx, "fin +", TRAN_TIME, None)
        .await
        .unwrap();
    assert_eq!(status, 404);
    assert_eq!(bank.outbox_backlog().await.unwrap(), 30001);
    assert_eq!(bank.outbox_backlog().await.unwrap(), 5000);

    let requests = requests.await.unwrap();
    assert_eq!(requests[0], requests[1]);
    assert_eq!(requests[0], requests[2]);
    let transfer = &requests[0];
    transfer.assert_context(REQUEST_ID);
    transfer.assert_bearer();
    assert_eq!(
        (transfer.method.as_str(), transfer.target.as_str()),
        ("POST", "/v2.0/transfer/withdraw/fin_num")
    );
    assert_eq!(
        transfer.json(),
        json!({
            "bank_tran_id": BANK_TRAN_ID,
            "fintech_use_num": "000000000000000000000001",
            "tran_amt": "1200",
            "tran_dtime": TRAN_TIME,
            "transfer_purpose": "TR",
            "wd_print_content": "가나다라마바사아자차카타파하",
            "recv_client_name": "받는 분",
            "recv_client_bank_code": "998",
            "recv_client_account_num": "9981234",
        })
    );
    assert_eq!(requests[3], requests[4]);
    let balance = &requests[3];
    let generated_id = &balance.headers["x-request-id"];
    assert_ulid(generated_id);
    balance.assert_context(generated_id);
    balance.assert_bearer();
    assert_eq!(balance.method, "GET");
    let (path, query) = balance.target.split_once('?').unwrap();
    assert_eq!(path, "/v2.0/account/balance/fin_num");
    assert!(query.starts_with("bank_tran_id=M2026SALTGU"));
    assert!(query.ends_with("&fintech_use_num=fin+%2B&tran_dtime=20261130084500"));
    assert_eq!(&requests[5].target, "/internal/v1/outbox");
    assert_eq!(requests[5].method, "GET");
    requests[5].assert_defaults();
    requests[6].assert_defaults();
    assert_ne!(
        requests[5].headers["x-request-id"],
        requests[6].headers["x-request-id"]
    );
}

#[tokio::test]
async fn maintenance_atm_and_seed_503_are_returned_immediately() {
    let busy = json!({"rsp_code": "A0013", "rsp_message": "일일 정산 점검 중입니다"});
    let (bank, requests) = fake(vec![
        reply(
            200,
            json!({"credentials":{"atm":"terminal-secret"},"atm_terminals":1}),
        ),
        reply(200, json!({"atm_session_token":TOKEN})),
        Reply {
            status: 503,
            body: Some(busy.clone()),
            retry_after: Some("900"),
        },
        reply(503, busy.clone()),
        reply(503, busy.clone()),
        Reply {
            status: 404,
            body: None,
            retry_after: None,
        },
    ])
    .await;
    let ctx = context();
    bank.seed_atm_terminals(&[json!({"terminal_id":"atm"})])
        .await
        .unwrap();
    bank.atm_start_session(REQUEST_ID, "atm", "account", "pin", &ctx)
        .await
        .unwrap();
    let card = json!({"idempotency_key": "synthetic-payment-1"});
    assert_http_error(
        bank.card_authorize(REQUEST_ID, TOKEN, &ctx, &card)
            .await
            .unwrap_err(),
        503,
        busy.clone(),
    );
    assert_eq!(
        bank.atm_withdraw(REQUEST_ID, TOKEN, "atm-key", 2000, &ctx)
            .await
            .unwrap(),
        (503, busy.clone())
    );
    assert_http_error(
        bank.seed_cards(&[json!({"account_no": "9981234", "status": "ACTIVE"})])
            .await
            .unwrap_err(),
        503,
        busy,
    );
    assert_eq!(
        bank.sms("01012345678", Some(REQUEST_ID), Some(&ctx))
            .await
            .unwrap(),
        None
    );

    let requests = requests.await.unwrap();
    assert_eq!(
        requests[1].headers["x-atm-terminal-token"],
        "terminal-secret"
    );
    assert_eq!(
        requests[3].headers["x-atm-terminal-token"],
        "terminal-secret"
    );
    let requests = &requests[2..];
    assert_eq!(requests[0].target, "/card/v1/authorize");
    let atm = &requests[1];
    atm.assert_context(REQUEST_ID);
    atm.assert_bearer();
    assert_eq!(
        (atm.method.as_str(), atm.target.as_str()),
        ("POST", "/atm/v1/cash/withdraw")
    );
    assert_eq!(
        atm.json(),
        json!({"idempotency_key": "atm-key", "amount": "2000"})
    );
    let seed = &requests[2];
    seed.assert_defaults();
    assert_eq!(
        (seed.method.as_str(), seed.target.as_str()),
        ("POST", "/internal/v1/seed/cards")
    );
    assert_eq!(
        seed.json(),
        json!({"cards": [{"account_no": "9981234", "status": "ACTIVE"}]})
    );
    let sms = &requests[3];
    sms.assert_context(REQUEST_ID);
    assert_eq!(
        (sms.method.as_str(), sms.target.as_str()),
        ("GET", "/internal/v1/sms/01012345678")
    );
}

#[tokio::test]
async fn deposit_operations_keep_nested_payloads_and_path_ids() {
    let body = json!({"rsp_code": "A0004"});
    let identity =
        json!({"deposit_id": "0012", "term_account_no": "0013", "linked_account_no": "0014"});
    let (bank, requests) = fake(vec![
        reply(422, body.clone()),
        reply(200, json!({})),
        reply(200, identity.clone()),
        reply(404, body.clone()),
    ])
    .await;
    let ctx = context();
    let memo = "가나다라마바사아자차카타파하1234567";
    let transaction_key = Some(BANK_TRAN_ID);
    assert_eq!(
        bank.inbound_deposit(
            REQUEST_ID,
            TOKEN,
            &ctx,
            "0011",
            "fin",
            2000,
            memo,
            TRAN_TIME,
            Some(memo),
            transaction_key
        )
        .await
        .unwrap(),
        (422, body.clone())
    );
    assert_eq!(
        bank.open_deposit(
            REQUEST_ID,
            TOKEN,
            &ctx,
            "fin",
            "0001",
            2000,
            TRAN_TIME,
            transaction_key
        )
        .await
        .unwrap()
        .0,
        200
    );
    assert_eq!(
        bank.deposit_identity(REQUEST_ID, TOKEN, &ctx, "0012")
            .await
            .unwrap(),
        (200, identity)
    );
    assert_eq!(
        bank.close_deposit(REQUEST_ID, TOKEN, &ctx, "0012", TRAN_TIME, transaction_key)
            .await
            .unwrap(),
        (404, body)
    );

    let requests = requests.await.unwrap();
    for request in &requests {
        request.assert_context(REQUEST_ID);
        request.assert_bearer();
    }
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/v2.0/transfer/deposit/fin_num");
    assert_eq!(
        requests[0].json(),
        json!({
            "cntr_account_type": "N",
            "cntr_account_num": "0011",
            "wd_print_content": "가나다라마바사아자차카타파하123456",
            "name_check_option": "off",
            "tran_dtime": TRAN_TIME,
            "req_cnt": "1",
            "req_list": [{
                "tran_no": "1",
                "bank_tran_id": BANK_TRAN_ID,
                "fintech_use_num": "fin",
                "print_content": "가나다라마바사아자차카타파하123456",
                "tran_amt": "2000",
                "req_client_name": "가나다라마바사아자차카타파하123456",
                "transfer_purpose": "TR"
            }]
        })
    );
    assert_eq!(
        (requests[1].method.as_str(), requests[1].target.as_str()),
        ("POST", "/v2.0/ext/deposits")
    );
    assert_eq!(
        requests[1].json(),
        json!({
            "bank_tran_id": BANK_TRAN_ID, "tran_dtime": TRAN_TIME, "fintech_use_num": "fin",
            "terms_id": "0001", "tran_amt": "2000"
        })
    );
    assert_eq!(
        (requests[2].method.as_str(), requests[2].target.as_str()),
        ("GET", "/internal/v1/deposits/0012/identity")
    );
    assert!(requests[2].body.is_empty());
    assert_eq!(
        (requests[3].method.as_str(), requests[3].target.as_str()),
        ("POST", "/v2.0/ext/deposits/0012/close")
    );
    assert_eq!(
        requests[3].json(),
        json!({"bank_tran_id": BANK_TRAN_ID, "tran_dtime": TRAN_TIME})
    );
}

#[tokio::test]
async fn preflight_checks_status_and_classification() {
    for (status, listener, human, accepted) in [
        (200, "generator", false, true),
        (403, "generator", false, false),
        (200, "public", true, false),
        (503, "generator", false, false),
    ] {
        let (bank, requests) = fake(vec![reply(
            status,
            json!({"listener":listener,"human":human}),
        )])
        .await;
        assert_eq!(bank.preflight().await.is_ok(), accepted);
        assert_eq!(
            requests.await.unwrap()[0].target,
            "/internal/v1/sim/preflight"
        );
    }
}

#[test]
fn mydata_operations_match_openapi() {
    let documents = BTreeMap::from(
        [
            (
                "mydata",
                include_str!("../../../contracts/openapi/mydata.yaml"),
            ),
            (
                "installment",
                include_str!("../../../contracts/openapi/installment.yaml"),
            ),
            (
                "insurance",
                include_str!("../../../contracts/openapi/insurance.yaml"),
            ),
            (
                "savings",
                include_str!("../../../contracts/openapi/savings.yaml"),
            ),
            (
                "investment",
                include_str!("../../../contracts/openapi/investment.yaml"),
            ),
            (
                "pension",
                include_str!("../../../contracts/openapi/pension.yaml"),
            ),
        ]
        .map(|(name, yaml)| {
            (
                name,
                serde_yaml::from_str::<serde_yaml::Value>(yaml).unwrap(),
            )
        }),
    );
    let source = include_str!("../../src/shared/bank/mydata.rs");
    let mut methods: BTreeMap<_, _> = source
        .split("pub async fn ")
        .skip(1)
        .map(|method| (method.split_once('(').unwrap().0, method))
        .collect();
    for (name, method, path) in [
        ("mydata_institutions", "GET", "/mydata/v1/institutions"),
        ("mydata_accounts", "GET", "/mydata/v1/accounts"),
        (
            "mydata_transactions",
            "GET",
            "/mydata/v1/accounts/{account_no}/transactions",
        ),
        ("installment_open", "POST", "/installment/v1/contracts"),
        (
            "installment_repay",
            "POST",
            "/installment/v1/contracts/{contract_no}/repay",
        ),
        ("insurance_enroll", "POST", "/insurance/v1/policies"),
        (
            "insurance_pay_premium",
            "POST",
            "/insurance/v1/policies/{policy_no}/premiums/pay",
        ),
        (
            "insurance_claim",
            "POST",
            "/insurance/v1/policies/{policy_no}/claims",
        ),
        ("savings_open", "POST", "/savings/v1/plans"),
        (
            "savings_contribute",
            "POST",
            "/savings/v1/plans/{plan_no}/contribute",
        ),
        ("savings_close", "POST", "/savings/v1/plans/{plan_no}/close"),
        ("investment_open", "POST", "/investment/v1/accounts"),
        (
            "investment_deposit",
            "POST",
            "/investment/v1/accounts/{inv_account_no}/deposit",
        ),
        (
            "investment_trade",
            "POST",
            "/investment/v1/accounts/{inv_account_no}/trades",
        ),
        (
            "investment_withdraw",
            "POST",
            "/investment/v1/accounts/{inv_account_no}/withdraw",
        ),
        ("pension_open", "POST", "/pension/v1/accounts"),
        (
            "pension_contribute",
            "POST",
            "/pension/v1/accounts/{pension_no}/contribute",
        ),
        (
            "pension_withdraw",
            "POST",
            "/pension/v1/accounts/{pension_no}/withdraw",
        ),
    ] {
        let body = methods.remove(name).unwrap();
        let operation = body
            .split_once("let op = Operation {")
            .unwrap()
            .1
            .split_once("};")
            .unwrap()
            .0;
        let fields: Vec<_> = operation
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        assert!(
            fields.contains(&format!("method: Method::{method},").as_str()),
            "{name}"
        );
        assert!(
            fields.contains(&format!("path: \"{path}\",").as_str()),
            "{name}"
        );
        let spec = name.split_once('_').unwrap().0;
        let responses = documents[spec]["paths"][path][method.to_ascii_lowercase()]["responses"]
            .as_mapping()
            .unwrap_or_else(|| panic!("missing {method} {path}"));
        let mut successes = responses
            .keys()
            .map(|key| key.as_str().unwrap().parse::<u16>().unwrap())
            .filter(|code| (200..300).contains(code))
            .collect::<Vec<_>>();
        successes.sort_unstable();
        assert!(
            fields.contains(&format!("statuses: &{successes:?},").as_str()),
            "{name}"
        );
    }
    assert!(
        methods.is_empty(),
        "uncovered methods: {:?}",
        methods.keys()
    );
}
