use serde_json::{Value, json};

use super::{
    BankClient, BankError, BankResponse, Context, access_token, bank_tran_id, internal::list,
    operations::*, transaction_id, truncate,
};

impl BankClient {
    pub async fn login(
        &self,
        request_id: &str,
        phone: &str,
        password: &str,
        ctx: &Context,
    ) -> Result<String, BankError> {
        let request = self
            .request(&LOGIN, None, Some(request_id), None, Some(ctx))
            .json(&json!({"phone": phone, "password": password, "device_id": ctx.device}));
        let (_, body) = self.send(LOGIN, request).await?;
        access_token(&body)
    }

    pub async fn balance(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        fintech_use_num: &str,
        tran_dtime: &str,
        transaction_key: Option<&str>,
    ) -> Result<BankResponse, BankError> {
        let transaction_id = transaction_id(transaction_key);
        let request = self
            .request(&BALANCE, None, Some(request_id), Some(token), Some(ctx))
            .query(&[
                ("bank_tran_id", transaction_id.as_ref()),
                ("fintech_use_num", fintech_use_num),
                ("tran_dtime", tran_dtime),
            ]);
        self.send(BALANCE, request).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn transfer(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        fintech_use_num: &str,
        to_account: &str,
        to_name: &str,
        amount: i64,
        memo: Option<&str>,
        tran_dtime: Option<&str>,
        bank_code: Option<&str>,
        transaction_key: Option<&str>,
    ) -> Result<BankResponse, BankError> {
        let local_time;
        let tran_dtime = match tran_dtime.filter(|time| !time.is_empty()) {
            Some(time) => time,
            None => {
                local_time = chrono::Local::now().format("%Y%m%d%H%M%S").to_string();
                &local_time
            }
        };
        let request = self
            .request(&TRANSFER, None, Some(request_id), Some(token), Some(ctx))
            .json(&json!({
                "bank_tran_id": transaction_id(transaction_key),
                "fintech_use_num": fintech_use_num,
                "tran_amt": amount.to_string(),
                "tran_dtime": tran_dtime,
                "transfer_purpose": "TR",
                "wd_print_content": truncate(memo.unwrap_or_default(), 14),
                "recv_client_name": to_name,
                "recv_client_bank_code": bank_code.unwrap_or("998"),
                "recv_client_account_num": to_account,
            }));
        self.send(TRANSFER, request).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn inquiry_receive(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        bank_code: &str,
        account_num: &str,
        amount: i64,
        tran_dtime: &str,
        memo: Option<&str>,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(
                &INQUIRY_RECEIVE,
                None,
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
                "bank_tran_id": bank_tran_id(),
                "bank_code_std": bank_code,
                "account_num": account_num,
                "tran_amt": amount.to_string(),
                "tran_dtime": tran_dtime,
                "print_content": truncate(memo.unwrap_or_default(), 20),
            }));
        self.send(INQUIRY_RECEIVE, request).await
    }

    pub async fn register_payee(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        bank_code: &str,
        account_num: &str,
        alias: Option<&str>,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(
                &REGISTER_PAYEE,
                None,
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
                "bank_code_std": bank_code,
                "account_num": account_num,
                "alias": truncate(alias.unwrap_or_default(), 40),
            }));
        self.send(REGISTER_PAYEE, request).await
    }

    pub async fn delete_payee(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        payee_id: &str,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(
                &DELETE_PAYEE,
                None,
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .query(&[("payee_id", payee_id)]);
        self.send(DELETE_PAYEE, request).await
    }

    pub async fn password_reset_request(
        &self,
        request_id: &str,
        phone: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(
                &PASSWORD_RESET_REQUEST,
                None,
                Some(request_id),
                None,
                Some(ctx),
            )
            .json(&json!({"phone": phone}));
        self.send(PASSWORD_RESET_REQUEST, request).await
    }

    pub async fn password_reset_confirm(
        &self,
        request_id: &str,
        phone: &str,
        code: &str,
        new_password: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(
                &PASSWORD_RESET_CONFIRM,
                None,
                Some(request_id),
                None,
                Some(ctx),
            )
            .json(&json!({"phone": phone, "code": code, "new_password": new_password}));
        self.send(PASSWORD_RESET_CONFIRM, request).await
    }

    pub async fn payees(&self, token: &str) -> Result<Vec<Value>, BankError> {
        let request = self.request(&PAYEES, None, None, Some(token), None);
        list(self.send(PAYEES, request).await?.1, "res_list")
    }

    pub async fn products(&self, token: &str) -> Result<Vec<Value>, BankError> {
        let request = self.request(&PRODUCTS, None, None, Some(token), None);
        list(self.send(PRODUCTS, request).await?.1, "res_list")
    }

    pub async fn deposit(&self, token: &str, deposit_id: &str) -> Result<Value, BankError> {
        let path = DEPOSIT.resolve("{id}", deposit_id);
        let request = self.request(&DEPOSIT, Some(&path), None, Some(token), None);
        Ok(self.send(DEPOSIT, request).await?.1)
    }

    pub async fn loan(&self, token: &str, loan_id: &str) -> Result<Value, BankError> {
        let path = LOAN.resolve("{id}", loan_id);
        let request = self.request(&LOAN, Some(&path), None, Some(token), None);
        Ok(self.send(LOAN, request).await?.1)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn open_deposit(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        fintech_use_num: &str,
        terms_id: &str,
        amount: i64,
        tran_dtime: &str,
        transaction_key: Option<&str>,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(
                &OPEN_DEPOSIT,
                None,
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
                "bank_tran_id": transaction_id(transaction_key),
                "tran_dtime": tran_dtime,
                "fintech_use_num": fintech_use_num,
                "terms_id": terms_id,
                "tran_amt": amount.to_string(),
            }));
        self.send(OPEN_DEPOSIT, request).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn take_loan(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        fintech_use_num: &str,
        terms_id: &str,
        amount: i64,
        tran_dtime: &str,
    ) -> Result<BankResponse, BankError> {
        let request = self
            .request(&TAKE_LOAN, None, Some(request_id), Some(token), Some(ctx))
            .json(&json!({
                "bank_tran_id": bank_tran_id(),
                "tran_dtime": tran_dtime,
                "fintech_use_num": fintech_use_num,
                "terms_id": terms_id,
                "tran_amt": amount.to_string(),
            }));
        self.send(TAKE_LOAN, request).await
    }

    pub async fn close_deposit(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        deposit_id: &str,
        tran_dtime: &str,
        transaction_key: Option<&str>,
    ) -> Result<BankResponse, BankError> {
        let path = CLOSE_DEPOSIT.resolve("{id}", deposit_id);
        let request = self
            .request(
                &CLOSE_DEPOSIT,
                Some(&path),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
                "bank_tran_id": transaction_id(transaction_key),
                "tran_dtime": tran_dtime,
            }));
        self.send(CLOSE_DEPOSIT, request).await
    }

    pub async fn repay_loan(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
        loan_id: &str,
        amount: i64,
        tran_dtime: &str,
    ) -> Result<BankResponse, BankError> {
        let path = REPAY_LOAN.resolve("{id}", loan_id);
        let request = self
            .request(
                &REPAY_LOAN,
                Some(&path),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
                "bank_tran_id": bank_tran_id(),
                "tran_dtime": tran_dtime,
                "tran_amt": amount.to_string(),
            }));
        self.send(REPAY_LOAN, request).await
    }
}
