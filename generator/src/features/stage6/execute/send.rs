use anyhow::{Context as _, Result, bail, ensure};
use chrono::TimeDelta;
use mongodb::bson::{Document, doc};
use serde_json::Value;
use ulid::Ulid;

use crate::shared::{
    bank::{BankResponse, Context},
    planning::{Episode, Instant, Step},
    seed::{BANK_CODE, CARD_CLIENT_ID, OOB_CLIENT_ID},
};

use super::{
    NetworkCredential, Stage6Executor, argument, is_cash, network_context, parse_instant,
    value_str, within,
};

impl Stage6Executor<'_> {
    pub(super) async fn send(
        &self,
        episode: &Episode,
        step: &Step,
        now: Instant,
        context: &Context,
        record: &Document,
        product: Option<&Document>,
    ) -> Result<Document> {
        let row = self.person(&step.actor)?;
        let rid = record.get_str("request_id")?;
        let key = record.get_str("request_key")?;
        let stamp = parse_instant(record.get_str("business_time")?)?
            .format("%Y%m%d%H%M%S")
            .to_string();
        let op = step.op.as_str();
        match op {
            "login" => {
                let token = self
                    .bank
                    .login(
                        rid,
                        row.get_str("phone")?,
                        row.get_str("password")?,
                        context,
                    )
                    .await?;
                ensure!(!token.is_empty(), "empty login token");
                self.credentials()
                    .customer_tokens
                    .insert(step.actor.clone(), (token, now, context.clone()));
                return Ok(doc! { "decision": "approved" });
            }
            "bad_login" => {
                let password = format!("{}-wrong", row.get_str("password")?);
                match self
                    .bank
                    .login(rid, row.get_str("phone")?, &password, context)
                    .await
                {
                    Err(error)
                        if error.status() == Some(401)
                            && error.body().is_some_and(|body| {
                                body["rsp_code"] == "O0001"
                                    && body["rsp_message"]
                                        == "전화번호 또는 비밀번호가 올바르지 않습니다"
                            }) =>
                    {
                        return Ok(doc! { "decision": "expected_rejection", "http_status": 401 });
                    }
                    Err(error) => return Err(error.into()),
                    Ok(_) => bail!("synthetic wrong password was accepted"),
                }
            }
            "sms" => {
                let sms = self
                    .bank
                    .sms(row.get_str("phone")?, Some(rid), Some(context))
                    .await?
                    .context("no simulated reset code")?;
                let code = value_str(&sms, "code")?;
                ensure!(!code.is_empty(), "no simulated reset code");
                let updated = self.truth.roster.update_one(
                    doc! { "customer_no": &step.actor, "protected": true },
                    doc! { "$set": { "stage6_reset": { "run_id": &self.journal.run_id, "episode_id": &episode.id, "code": code } } },
                ).await?;
                ensure!(
                    updated.matched_count == 1,
                    "reserved SMS code could not be saved for recovery"
                );
                self.credentials()
                    .sms_codes
                    .insert(step.actor.clone(), code.to_owned());
                return Ok(doc! { "decision": "retrieved" });
            }
            "reset_request" => {
                return accepted(
                    self.bank
                        .password_reset_request(rid, row.get_str("phone")?, context)
                        .await?,
                );
            }
            "reset_confirm" => return self.confirm_reset(rid, step, &row, context).await,
            "atm_start" => {
                let response = self
                    .bank
                    .atm_start_session(
                        rid,
                        &self.terminal(step).terminal_id,
                        row.get_str("account_no")?,
                        row.get_str("atm_pin")?,
                        context,
                    )
                    .await?;
                let token = value_str(&response.1, "atm_session_token")?.to_owned();
                let decision = accepted(response)?;
                self.credentials()
                    .atm_tokens
                    .insert(step.actor.clone(), (token, now));
                return Ok(decision);
            }
            "atm_withdraw" | "atm_deposit" => return self.cash(step, rid, key, now, context).await,
            "card" | "inbound" => {
                return self
                    .network(step, &row, now, context, rid, key, &stamp)
                    .await;
            }
            _ => {}
        }
        let token = self
            .customer_token(&step.actor, now, context)
            .context("customer session is unavailable")?;
        let fin = row.get_str("fintech_use_num")?;
        match op {
            "transfer" | "payee" => {
                let peer = self.person(step.peer.as_deref().context("missing transfer peer")?)?;
                let account = peer.get_str("account_no")?;
                if op == "payee" {
                    return accepted(
                        self.bank
                            .register_payee(rid, &token, context, BANK_CODE, account, None)
                            .await?,
                    );
                }
                movement(
                    self.bank
                        .transfer(
                            rid,
                            &token,
                            context,
                            fin,
                            account,
                            peer.get_str("name")?,
                            amount(step)?,
                            Some("결제"),
                            Some(&stamp),
                            None,
                            Some(key),
                        )
                        .await?,
                )
            }
            "balance" => accepted(
                self.bank
                    .balance(rid, &token, context, fin, &stamp, Some(key))
                    .await?,
            ),
            "term_open" => {
                let terms_id = step.args.get("terms_id").context("missing terms_id")?;
                let terms_id = terms_id
                    .as_str()
                    .map_or_else(|| terms_id.to_string(), str::to_owned);
                let response = self
                    .bank
                    .open_deposit(
                        rid,
                        &token,
                        context,
                        fin,
                        &terms_id,
                        amount(step)?,
                        &stamp,
                        Some(key),
                    )
                    .await?;
                let deposit = value_str(&response.1, "deposit_id")?.to_owned();
                let mask = value_str(&response.1, "account_num_masked")?.to_owned();
                ensure!(
                    digits(&deposit, 1, 12)
                        && mask.strip_suffix("***").is_some_and(|s| digits(s, 1, 13)),
                    "invalid opening identity"
                );
                ensure!(
                    response.1["linked_fintech_use_num"] == fin,
                    "opening was linked to a different payer"
                );
                let mut result = accepted(response)?;
                result.extend(doc! { "deposit_id": deposit, "account_num_masked": mask, "payer_account_no": row.get_str("account_no")? });
                Ok(result)
            }
            "term_identity" => {
                let product = product.context("missing opening identity")?;
                let response = self
                    .bank
                    .deposit_identity(rid, &token, context, product.get_str("deposit_id")?)
                    .await?;
                ensure!(
                    response.1["request_id"] == rid,
                    "term identity request correlation failed"
                );
                let verified = verified_pair(&mongodb::bson::to_document(&response.1)?, product)?;
                let mut result = accepted(response)?;
                result.extend(verified);
                Ok(result)
            }
            "term_close" => accepted(
                self.bank
                    .close_deposit(
                        rid,
                        &token,
                        context,
                        product
                            .context("missing verified identity")?
                            .get_str("deposit_id")?,
                        &stamp,
                        Some(key),
                    )
                    .await?,
            ),
            _ => bail!("unknown stage 6 operation"),
        }
    }

    async fn confirm_reset(
        &self,
        rid: &str,
        step: &Step,
        row: &Document,
        context: &Context,
    ) -> Result<Document> {
        let first = Ulid::new().random();
        let second = Ulid::new().random() & 0xFFFF_FFFF_FFFF;
        let password = format!("pw-{first:020x}{second:012x}");
        let code = self
            .credentials()
            .sms_codes
            .get(&step.actor)
            .cloned()
            .context("SMS code is unavailable")?;
        let mut result = accepted(
            self.bank
                .password_reset_confirm(rid, row.get_str("phone")?, &code, &password, context)
                .await?,
        )?;
        let changed = self.truth.roster.update_one(
            doc! { "customer_no": &step.actor, "password": row.get_str("password")? },
            doc! { "$set": { "password": &password, "credential_version": rid }, "$unset": { "stage6_reset": "" } },
        ).await?;
        ensure!(
            changed.matched_count == 1,
            "confirmed reset could not update protected roster"
        );
        let mut credentials = self.credentials();
        credentials
            .people
            .get_mut(&step.actor)
            .context("actor missing from protected roster")?
            .insert("password", password);
        credentials.customer_tokens.remove(&step.actor);
        credentials.sms_codes.remove(&step.actor);
        result.insert("credential_version", rid);
        Ok(result)
    }

    async fn cash(
        &self,
        step: &Step,
        rid: &str,
        key: &str,
        now: Instant,
        context: &Context,
    ) -> Result<Document> {
        ensure!(is_cash(&step.op), "invalid cash operation");
        let token = self
            .atm_token(&step.actor, self.cash_time(now).await?, 0)
            .context("ATM session expired before HTTP; cash was not sent")?;
        let amount = amount(step)?;
        let response = if step.op == "atm_deposit" {
            self.bank
                .atm_deposit(rid, &token, key, amount, context)
                .await?
        } else {
            self.bank
                .atm_withdraw(rid, &token, key, amount, context)
                .await?
        };
        movement(response)
    }

    #[allow(clippy::too_many_arguments)]
    async fn network(
        &self,
        step: &Step,
        row: &Document,
        now: Instant,
        context: &Context,
        rid: &str,
        key: &str,
        stamp: &str,
    ) -> Result<Document> {
        let card = step.op == "card";
        let (client, scope) = if card {
            (CARD_CLIENT_ID, "card")
        } else {
            (OOB_CLIENT_ID, "oob")
        };
        let (token, credential) = {
            let mut tokens = self.network.lock().await;
            let saved = tokens.get(client);
            if let Some(entry) =
                saved.filter(|entry| within(now, entry.started, TimeDelta::days(89)))
            {
                (entry.token.clone(), entry.record.clone())
            } else {
                let record = match saved {
                    Some(entry) => entry.record.clone(),
                    None => self
                        .truth
                        .card_networks
                        .find_one(doc! { "_id": client })
                        .await?
                        .context("synthetic network authorization is missing")?,
                };
                let token = self
                    .bank
                    .client_token(
                        client,
                        record.get_str("client_secret")?,
                        Some(scope),
                        None,
                        Some(&network_context()),
                    )
                    .await?;
                tokens.insert(
                    client.to_owned(),
                    NetworkCredential {
                        token: token.clone(),
                        started: now,
                        record: record.clone(),
                    },
                );
                (token, record)
            }
        };
        if card {
            let mut payload = step.args.clone();
            payload.insert("amount".into(), Value::String(amount(step)?.to_string()));
            payload.insert("idempotency_key".into(), Value::String(key.to_owned()));
            payload.insert(
                "card_no".into(),
                Value::String(row.get_str("card_no")?.to_owned()),
            );
            let response = self
                .bank
                .card_authorize(rid, &token, context, &Value::Object(payload))
                .await?;
            if response.0 == 422
                && response.1["approved"] == false
                && matches!(
                    response.1["decline_reason"].as_str(),
                    Some("blocked_card" | "closed_account" | "insufficient_balance")
                )
            {
                return Ok(doc! { "decision": "rejected", "http_status": 422 });
            }
            ensure!(
                response.1["approved"] == true && response.1["decline_reason"].is_null(),
                "card authorization was not confirmed"
            );
            return accepted(response);
        }
        let sender = argument(step, "sender_kind")?;
        let name = match sender {
            "salary" => "급여 정산",
            "settlement" => "판매 정산",
            "unrelated" => "거래 정산",
            _ => bail!("unknown inbound sender"),
        };
        let response = self
            .bank
            .inbound_deposit(
                rid,
                &token,
                context,
                credential
                    .get_document("sender_accounts")?
                    .get_str(sender)?,
                row.get_str("fintech_use_num")?,
                amount(step)?,
                name,
                stamp,
                None,
                Some(key),
            )
            .await?;
        ensure!(
            response.1["res_list"][0]["bank_rsp_code"] == "000",
            "inbound deposit was not approved"
        );
        accepted(response)
    }
}

fn amount(step: &Step) -> Result<i64> {
    step.args
        .get("amount")
        .and_then(Value::as_i64)
        .context("invalid operation amount")
}

fn accepted((status, body): BankResponse) -> Result<Document> {
    ensure!(
        status == 200
            && body["rsp_code"] == "A0000"
            && body.get("bank_rsp_code").is_none_or(|code| code == "000"),
        "bank did not confirm the expected outcome"
    );
    Ok(doc! { "decision": "approved", "http_status": 200 })
}

fn movement((status, body): BankResponse) -> Result<Document> {
    if status == 422
        && body["rsp_code"] == "A0004"
        && let Some(code @ ("405" | "406")) = body["bank_rsp_code"].as_str()
    {
        return Ok(
            doc! { "decision": "rejected", "http_status": i32::from(status), "bank_code": code },
        );
    }
    accepted((status, body))
}

fn digits(value: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&value.len()) && value.bytes().all(|digit| digit.is_ascii_digit())
}

pub(super) fn verified_pair(body: &Document, opening: &Document) -> Result<Document> {
    let deposit = body.get_str("deposit_id")?;
    let term = body.get_str("term_account_no")?;
    let linked = body.get_str("linked_account_no")?;
    ensure!(
        deposit == opening.get_str("deposit_id")?
            && digits(term, 4, 16)
            && digits(linked, 4, 16)
            && linked == opening.get_str("payer_account_no")?
            && term != linked
            && format!("{}***", &term[..term.len() - 3])
                == opening.get_str("account_num_masked")?,
        "term identity does not match the opening"
    );
    Ok(doc! { "deposit_id": deposit, "term_account_no": term, "linked_account_no": linked })
}
