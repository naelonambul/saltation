use anyhow::{Context as _, Result, ensure};
use mongodb::bson::{Document, doc};

use crate::shared::{
    bank::{BankClient, Context, atm_idempotency_key, bank_tran_id, new_ulid},
    fixture_clock::{Operations, backfill_time, context_document, iso, label, number},
    persona::home_context,
    seed::{BANK_CODE, make_terminals},
    truth::{RecoveryJournal, TruthStore},
};

#[allow(clippy::too_many_arguments)]
pub async fn run(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    sender_account: &str,
    receiver_account: &str,
    transfer_amount: i64,
    withdraw_amount: i64,
    owner: Option<&str>,
    exited_owner: Option<&str>,
) -> Result<Document> {
    ensure!(
        sender_account != receiver_account && transfer_amount > 0 && withdraw_amount > 0,
        "the proof requires distinct accounts and positive amounts"
    );
    let journal = RecoveryJournal::new(
        truth,
        run_id,
        owner
            .filter(|owner| !owner.is_empty())
            .map_or_else(new_ulid, str::to_owned),
    );
    let manifest = journal
        .claim(
            doc! {
                "sender_account": sender_account, "receiver_account": receiver_account,
                "transfer_amount": transfer_amount, "withdraw_amount": withdraw_amount,
            },
            exited_owner,
        )
        .await?;
    let result = async {
        let mut proof = Proof {
            bank,
            ops: Operations {
                journal: &journal,
                records: manifest.get_document("operations")?.clone(),
            },
        };
        if !manifest.get_bool("completed").unwrap_or(false) {
            if proof.ops.state("withdraw") != Some("succeeded") {
                let roster = truth.load_roster().await?;
                let account = |number| {
                    roster
                        .iter()
                        .rev()
                        .find(|row| row.get_str("account_no").ok() == Some(number))
                        .context("both accounts must be present in the synthetic roster")
                };
                let (sender, receiver) = (account(sender_account)?, account(receiver_account)?);
                ensure!(
                    sender.get_str("customer_no")? != receiver.get_str("customer_no")?,
                    "the proof requires distinct customers"
                );
                proof
                    .execute(sender, receiver, transfer_amount, withdraw_amount)
                    .await?;
            }
            journal.finish(None).await?;
        }
        Ok(doc! { "run_id": run_id, "requests": proof.ops.requests()? })
    }
    .await;
    journal.release().await?;
    result
}

struct Proof<'a> {
    bank: &'a BankClient,
    ops: Operations<'a>,
}

impl Proof<'_> {
    async fn prepare(
        &mut self,
        name: &str,
        context: &Context,
        payload: Document,
        subjects: &[(&str, &str, &str)],
    ) -> Result<()> {
        if self.ops.records.contains_key(name) {
            return Ok(());
        }
        let rid = new_ulid();
        let run = &self.ops.journal.run_id;
        let labels = subjects
            .iter()
            .map(|&(kind, subject, role)| label(&rid, kind, subject, role, run, role, role))
            .collect::<Result<Vec<_>>>()?;
        self.ops
            .prepare(
                name,
                doc! {
                    "request_id": rid, "context": context_document(context), "payload": payload,
                    "labels": labels, "state": "prepared",
                },
            )
            .await
    }

    async fn execute(
        &mut self,
        sender: &Document,
        receiver: &Document,
        transfer: i64,
        withdraw: i64,
    ) -> Result<()> {
        ensure!(
            !matches!(
                self.ops.state("atm_start"),
                Some("unconfirmed" | "succeeded")
            ) && self.ops.state("withdraw") != Some("unconfirmed"),
            "ATM state requires diagnosis before this run can continue"
        );
        if self.ops.state("transfer") != Some("succeeded") {
            self.transfer(sender, receiver, transfer).await?;
        }

        self.require_transfer_time("bank business time changed before ATM dispatch")
            .await?;
        let terminal = make_terminals().remove(0);
        let mut context = home_context(receiver.get_str("customer_no")?);
        context.region = terminal.region;
        let account = receiver.get_str("account_no")?;
        let subject = [("account", account, "C")];
        self.prepare(
            "atm_start",
            &context,
            doc! { "terminal_id": terminal.terminal_id, "account_no": account },
            &subject,
        )
        .await?;
        self.prepare(
            "withdraw",
            &context,
            doc! { "idempotency_key": atm_idempotency_key(), "amount": withdraw },
            &subject,
        )
        .await?;

        let op = self.ops.dispatch("atm_start", "prepared").await?;
        let (status, body) = self
            .bank
            .atm_start_session(
                &op.request_id,
                op.payload.get_str("terminal_id")?,
                op.payload.get_str("account_no")?,
                receiver.get_str("atm_pin")?,
                &op.context,
            )
            .await
            .ok()
            .context("ATM session outcome is unresolved")?;
        let token = body["atm_session_token"]
            .as_str()
            .filter(|token| !token.is_empty());
        ensure!(
            status == 200 && body["rsp_code"] == "A0000" && token.is_some(),
            "ATM session outcome is unresolved"
        );
        self.ops
            .transition("atm_start", "unconfirmed", "succeeded")
            .await?;

        self.require_transfer_time("bank business time changed before withdrawal dispatch")
            .await?;
        let op = self.ops.dispatch("withdraw", "prepared").await?;
        let (status, body) = self
            .bank
            .atm_withdraw(
                &op.request_id,
                token.context("ATM session outcome is unresolved")?,
                op.payload.get_str("idempotency_key")?,
                number(&op.payload, "amount")?,
                &op.context,
            )
            .await
            .ok()
            .context("ATM withdrawal outcome is unresolved")?;
        ensure!(
            status == 200 && body["rsp_code"] == "A0000",
            "ATM withdrawal outcome is unresolved"
        );
        self.ops
            .transition("withdraw", "unconfirmed", "succeeded")
            .await
    }

    async fn transfer(
        &mut self,
        sender: &Document,
        receiver: &Document,
        amount: i64,
    ) -> Result<()> {
        let clock =
            backfill_time(self.bank, "the proof requires the bank clock in BACKFILL").await?;
        let customer = sender.get_str("customer_no")?;
        if self.ops.state("transfer").is_none() {
            self.prepare("transfer", &home_context(customer), doc! {
                "business_time": iso(clock), "sender_customer": customer,
                "transaction_key": bank_tran_id(), "fintech_use_num": sender.get_str("fintech_use_num")?,
                "to_account": receiver.get_str("account_no")?, "to_name": receiver.get_str("name")?,
                "amount": amount, "tran_dtime": clock.format("%Y%m%d%H%M%S").to_string(),
                "memo": "", "bank_code": BANK_CODE,
            }, &[("account", sender.get_str("account_no")?, "B"), ("account", receiver.get_str("account_no")?, "C")]).await?;
        }
        let payload = self.ops.record("transfer")?.get_document("payload")?;
        ensure!(
            payload.get_str("sender_customer")? == customer,
            "the roster no longer identifies the prepared sender"
        );
        ensure!(
            payload.get_str("business_time")? == iso(clock),
            "bank business time differs from the prepared transfer"
        );
        let token = self.login(sender).await?;
        self.require_transfer_time("bank business time changed before transfer dispatch")
            .await?;
        let state = match self.ops.state("transfer") {
            Some("unconfirmed") => "unconfirmed",
            _ => "prepared",
        };
        let op = self.ops.dispatch("transfer", state).await?;
        ensure!(
            op.transfer(self.bank, &token).await.unwrap_or(false),
            "transfer outcome is unresolved"
        );
        self.ops
            .transition("transfer", "unconfirmed", "succeeded")
            .await
    }

    async fn login(&mut self, sender: &Document) -> Result<String> {
        let name = (1..)
            .map(|attempt| format!("login_{attempt}"))
            .find(|name| self.ops.state(name) != Some("succeeded"))
            .unwrap();
        let customer = sender.get_str("customer_no")?;
        self.prepare(
            &name,
            &home_context(customer),
            doc! { "phone": sender.get_str("phone")? },
            &[("customer", customer, "B")],
        )
        .await?;
        ensure!(
            self.ops.state(&name) == Some("prepared"),
            "{name} outcome is unresolved"
        );
        let op = self.ops.dispatch(&name, "prepared").await?;
        let token = self
            .bank
            .login(
                &op.request_id,
                op.payload.get_str("phone")?,
                sender.get_str("password")?,
                &op.context,
            )
            .await
            .ok()
            .filter(|token| !token.is_empty())
            .context("sender login outcome is unresolved")?;
        self.ops
            .transition(&name, "unconfirmed", "succeeded")
            .await?;
        Ok(token)
    }

    async fn require_transfer_time(&self, message: &str) -> Result<()> {
        let recorded = self
            .ops
            .record("transfer")?
            .get_document("payload")?
            .get_str("business_time")?;
        let observed =
            backfill_time(self.bank, "the proof requires the bank clock in BACKFILL").await?;
        ensure!(recorded == iso(observed), "{message}");
        Ok(())
    }
}
