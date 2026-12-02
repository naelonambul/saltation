use serde_json::{Value, json};

use super::{
    BankClient, BankError, BankResponse, Context, operations::*, transaction_id, truncate,
};

impl BankClient {
    pub async fn client_token(
        &self,
        client_id: &str,
        client_secret: &str,
        scope: Option<&str>,
        request_id: Option<&str>,
        ctx: Option<&Context>,
    ) -> Result<String, BankError> {
        let request = self
            .request(&CLIENT_TOKEN, None, request_id, None, ctx)
            .form(&[
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("scope", scope.unwrap_or("oob")),
                ("grant_type", "client_credentials"),
            ]);
        let (_, body) = self.send(CLIENT_TOKEN, request).await?;
        super::access_token(&body)
    }

    pub async fn card_authorize(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        payload: &Value,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(
                &CARD_AUTHORIZE,
                None,
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(payload);
        self.send(CARD_AUTHORIZE, request).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn inbound_deposit(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        cntr_account_num: &str,
        fintech_use_num: &str,
        amount: i64,
        sender_name: &str,
        tran_dtime: &str,
        memo: Option<&str>,
        transaction_key: Option<&str>,
    ) -> Result<BankResponse, BankError> {
        let memo = truncate(memo.unwrap_or_default(), 20);
        let request = self
            .request(
                &INBOUND_DEPOSIT,
                None,
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
                "cntr_account_type": "N",
                "cntr_account_num": cntr_account_num,
                "wd_print_content": memo,
                "name_check_option": "off",
                "tran_dtime": tran_dtime,
                "req_cnt": "1",
                "req_list": [{
                    "tran_no": "1",
                    "bank_tran_id": transaction_id(transaction_key),
                    "fintech_use_num": fintech_use_num,
                    "print_content": memo,
                    "tran_amt": amount.to_string(),
                    "req_client_name": truncate(sender_name, 20),
                    "transfer_purpose": "TR",
                }],
            }));
        self.send(INBOUND_DEPOSIT, request).await
    }

    pub async fn atm_start_session(
        &self,
        request_id: &str,
        terminal_id: &str,
        account_no: &str,
        pin: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(&ATM_START_SESSION, None, Some(request_id), None, Some(ctx))
            .json(&json!({"terminal_id": terminal_id, "account_no": account_no, "pin": pin}));
        let secret = self.terminal_credential(terminal_id).await?;
        let response = self
            .send(
                ATM_START_SESSION,
                request.header("X-Atm-Terminal-Token", &secret),
            )
            .await?;
        if response.0 == 200 {
            let session = response.1["atm_session_token"]
                .as_str()
                .ok_or(BankError::Field("atm_session_token"))?;
            self.sessions
                .lock()
                .unwrap()
                .insert(session.to_owned(), secret);
        }
        Ok(response)
    }

    async fn terminal_credential(&self, terminal_id: &str) -> Result<String, BankError> {
        let _guard = self.provision.lock().await;
        if let Some(secret) = self.terminals.lock().unwrap().get(terminal_id).cloned() {
            return Ok(secret);
        }
        let terminal = crate::shared::seed::make_terminals()
            .into_iter()
            .find(|row| row.terminal_id == terminal_id)
            .ok_or(BankError::Field("terminal_id"))?;
        self.seed_atm_terminals(&[json!(terminal)]).await?;
        self.terminals
            .lock()
            .unwrap()
            .get(terminal_id)
            .cloned()
            .ok_or(BankError::Field("terminal credential"))
    }

    fn session_credential(&self, token: &str) -> Result<String, BankError> {
        self.sessions
            .lock()
            .unwrap()
            .get(token)
            .cloned()
            .ok_or(BankError::Field("ATM session terminal credential"))
    }

    pub async fn atm_end_session(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let request = self.request(
            &ATM_END_SESSION,
            None,
            Some(request_id),
            Some(token),
            Some(ctx),
        );
        self.send(
            ATM_END_SESSION,
            request.header("X-Atm-Terminal-Token", self.session_credential(token)?),
        )
        .await
    }

    pub async fn atm_withdraw(
        &self,
        request_id: &str,
        token: &str,
        idempotency_key: &str,
        amount: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(
                &ATM_WITHDRAW,
                None,
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({"idempotency_key": idempotency_key, "amount": amount.to_string()}));
        self.send(
            ATM_WITHDRAW,
            request.header("X-Atm-Terminal-Token", self.session_credential(token)?),
        )
        .await
    }

    pub async fn atm_deposit(
        &self,
        request_id: &str,
        token: &str,
        idempotency_key: &str,
        amount: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(&ATM_DEPOSIT, None, Some(request_id), Some(token), Some(ctx))
            .json(&json!({"idempotency_key": idempotency_key, "amount": amount.to_string()}));
        self.send(
            ATM_DEPOSIT,
            request.header("X-Atm-Terminal-Token", self.session_credential(token)?),
        )
        .await
    }

    pub async fn atm_balance(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let request = self.request(&ATM_BALANCE, None, Some(request_id), Some(token), Some(ctx));
        self.send(
            ATM_BALANCE,
            request.header("X-Atm-Terminal-Token", self.session_credential(token)?),
        )
        .await
    }
}
