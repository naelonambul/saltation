use super::{BankClient, BankError, BankResponse, Context, Operation};
use reqwest::Method;
use serde_json::{Value, json};
impl BankClient {
    pub(crate) fn for_labeled_requests(&self) -> Self {
        let mut client = self.clone();
        client.retry_503 = 0;
        client
    }

    pub async fn mydata_institutions(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::GET,
            path: "/mydata/v1/institutions",
            statuses: &[200],
        };
        let request = self.request(&op, None, Some(request_id), Some(token), Some(ctx));
        self.send(op, request).await
    }
    pub async fn mydata_accounts(
        &self,
        request_id: &str,
        token: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::GET,
            path: "/mydata/v1/accounts",
            statuses: &[200],
        };
        let request = self.request(&op, None, Some(request_id), Some(token), Some(ctx));
        self.send(op, request).await
    }
    pub async fn mydata_transactions(
        &self,
        request_id: &str,
        token: &str,
        account_no: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::GET,
            path: "/mydata/v1/accounts/{account_no}/transactions",
            statuses: &[200],
        };
        let request = self.request(
            &op,
            Some(&op.resolve("{account_no}", account_no)),
            Some(request_id),
            Some(token),
            Some(ctx),
        );
        self.send(op, request).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn installment_open(
        &self,
        request_id: &str,
        token: &str,
        idempotency_key: &str,
        linked_account_no: &str,
        principal: i64,
        installment_count: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/installment/v1/contracts",
            statuses: &[200],
        };
        let request = self
            .request(&op, None, Some(request_id), Some(token), Some(ctx))
            .json(&json!({
            "idempotency_key": idempotency_key,
            "linked_account_no": linked_account_no,
            "principal": principal,
            "installment_count": installment_count
            }));
        self.send(op, request).await
    }
    pub async fn installment_repay(
        &self,
        request_id: &str,
        token: &str,
        contract_no: &str,
        idempotency_key: &str,
        amount: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/installment/v1/contracts/{contract_no}/repay",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{contract_no}", contract_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
            "idempotency_key": idempotency_key,
            "amount": amount
            }));
        self.send(op, request).await
    }
    pub async fn insurance_enroll(
        &self,
        request_id: &str,
        token: &str,
        body: &Value,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/insurance/v1/policies",
            statuses: &[200],
        };
        let request = self
            .request(&op, None, Some(request_id), Some(token), Some(ctx))
            .json(body);
        self.send(op, request).await
    }
    pub async fn insurance_pay_premium(
        &self,
        request_id: &str,
        token: &str,
        policy_no: &str,
        idempotency_key: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/insurance/v1/policies/{policy_no}/premiums/pay",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{policy_no}", policy_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({"idempotency_key":idempotency_key}));
        self.send(op, request).await
    }
    pub async fn insurance_claim(
        &self,
        request_id: &str,
        token: &str,
        policy_no: &str,
        body: &Value,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/insurance/v1/policies/{policy_no}/claims",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{policy_no}", policy_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(body);
        self.send(op, request).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn savings_open(
        &self,
        request_id: &str,
        token: &str,
        idempotency_key: &str,
        linked_account_no: &str,
        monthly_amount: i64,
        term_months: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/savings/v1/plans",
            statuses: &[200],
        };
        let request = self
            .request(&op, None, Some(request_id), Some(token), Some(ctx))
            .json(&json!({
            "idempotency_key": idempotency_key,
            "linked_account_no": linked_account_no,
            "monthly_amount": monthly_amount,
            "term_months": term_months
            }));
        self.send(op, request).await
    }
    pub async fn savings_contribute(
        &self,
        request_id: &str,
        token: &str,
        plan_no: &str,
        idempotency_key: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/savings/v1/plans/{plan_no}/contribute",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{plan_no}", plan_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({"idempotency_key":idempotency_key}));
        self.send(op, request).await
    }
    pub async fn savings_close(
        &self,
        request_id: &str,
        token: &str,
        plan_no: &str,
        idempotency_key: &str,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/savings/v1/plans/{plan_no}/close",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{plan_no}", plan_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({"idempotency_key":idempotency_key}));
        self.send(op, request).await
    }
    pub async fn investment_open(
        &self,
        request_id: &str,
        token: &str,
        idempotency_key: &str,
        linked_account_no: &str,
        initial_deposit: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/investment/v1/accounts",
            statuses: &[200],
        };
        let request = self
            .request(&op, None, Some(request_id), Some(token), Some(ctx))
            .json(&json!({
            "idempotency_key": idempotency_key,
            "linked_account_no": linked_account_no,
            "initial_deposit": initial_deposit
            }));
        self.send(op, request).await
    }
    pub async fn investment_deposit(
        &self,
        request_id: &str,
        token: &str,
        inv_account_no: &str,
        idempotency_key: &str,
        amount: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/investment/v1/accounts/{inv_account_no}/deposit",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{inv_account_no}", inv_account_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
            "idempotency_key": idempotency_key,
            "amount": amount
            }));
        self.send(op, request).await
    }
    pub async fn investment_trade(
        &self,
        request_id: &str,
        token: &str,
        inv_account_no: &str,
        body: &Value,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/investment/v1/accounts/{inv_account_no}/trades",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{inv_account_no}", inv_account_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(body);
        self.send(op, request).await
    }
    pub async fn investment_withdraw(
        &self,
        request_id: &str,
        token: &str,
        inv_account_no: &str,
        idempotency_key: &str,
        amount: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/investment/v1/accounts/{inv_account_no}/withdraw",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&format!(
                    "/investment/v1/accounts/{inv_account_no}/withdraw"
                )),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
            "idempotency_key": idempotency_key,
            "amount": amount
            }));
        self.send(op, request).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn pension_open(
        &self,
        request_id: &str,
        token: &str,
        idempotency_key: &str,
        linked_account_no: &str,
        pension_type: &str,
        initial_contribution: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/pension/v1/accounts",
            statuses: &[200],
        };
        let request = self
            .request(&op, None, Some(request_id), Some(token), Some(ctx))
            .json(&json!({
            "idempotency_key": idempotency_key,
            "linked_account_no": linked_account_no,
            "pension_type": pension_type,
            "initial_contribution": initial_contribution
            }));
        self.send(op, request).await
    }
    pub async fn pension_contribute(
        &self,
        request_id: &str,
        token: &str,
        pension_no: &str,
        idempotency_key: &str,
        amount: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/pension/v1/accounts/{pension_no}/contribute",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{pension_no}", pension_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
            "idempotency_key": idempotency_key,
            "amount": amount
            }));
        self.send(op, request).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn pension_withdraw(
        &self,
        request_id: &str,
        token: &str,
        pension_no: &str,
        idempotency_key: &str,
        tx_type: &str,
        amount: i64,
        ctx: &Context,
    ) -> Result<BankResponse, BankError> {
        let op = Operation {
            method: Method::POST,
            path: "/pension/v1/accounts/{pension_no}/withdraw",
            statuses: &[200],
        };
        let request = self
            .request(
                &op,
                Some(&op.resolve("{pension_no}", pension_no)),
                Some(request_id),
                Some(token),
                Some(ctx),
            )
            .json(&json!({
            "idempotency_key": idempotency_key,
            "tx_type": tx_type,
            "amount": amount
            }));
        self.send(op, request).await
    }
}
