use std::collections::{BTreeMap, BTreeSet};

use futures_util::TryStreamExt;
use mongodb::bson::{Bson, Document, doc};

use super::{RecoveryError, ScenarioCredits, ScenarioStates, Stage6Journal, TERMINAL, truthy};

impl Stage6Journal {
    pub async fn prune_completed_normal_day(&self, day_iso: &str) -> Result<u64, RecoveryError> {
        let filter = doc! {
            "run_id": &self.run_id,
            "episode_id": { "$regex": normal_day_regex([day_iso]) },
            "state": { "$in": TERMINAL.as_slice() },
        };
        let claim = self.claim_id.lock().await;
        let claim_id = self.require_owner(&claim).await?;
        let archived = self.archived_normal(self.owned_run_key(claim_id)).await?;
        if !archived.contains_key(day_iso) {
            let rollup = self.operation_rollup(filter.clone()).await?;
            if !rollup.is_empty() {
                let path = format!("archived_normal.{day_iso}");
                self.update_run(claim_id, doc! { "$set": { path: rollup } })
                    .await?;
            }
        }
        Ok(self.operations.delete_many(filter).await?.deleted_count)
    }

    async fn archived_normal(&self, key: Document) -> Result<Document, RecoveryError> {
        let run = self
            .runs
            .find_one(key)
            .projection(doc! { "archived_normal": 1 })
            .await?;
        match run.as_ref().and_then(|run| run.get("archived_normal")) {
            None | Some(Bson::Null) => Ok(doc! {}),
            Some(Bson::Document(archived)) => Ok(archived.clone()),
            _ => Err(RecoveryError::conflict(
                "invalid archived stage 6 normal operations",
            )),
        }
    }

    fn unarchived_filter(&self, archived: &Document) -> Document {
        let mut filter = doc! { "run_id": &self.run_id };
        if !archived.is_empty() {
            filter.insert(
                "episode_id",
                doc! {
                    "$not": { "$regex": normal_day_regex(archived.keys().map(String::as_str)) },
                },
            );
        }
        filter
    }

    pub async fn totals(&self) -> Result<Document, RecoveryError> {
        let archived = self.archived_normal(self.run_key()).await?;
        let mut operation_rows = self
            .operations
            .aggregate([
                doc! { "$match": self.unarchived_filter(&archived) },
                doc! { "$group": { "_id": "$state", "count": { "$sum": 1 } } },
            ])
            .await?;
        let mut states = BTreeMap::<String, i64>::new();
        while let Some(row) = operation_rows.try_next().await? {
            states.insert(row.get_str("_id")?.to_owned(), count(&row, "count")?);
        }
        for row in archived_rows(&archived)? {
            *states.entry(row.get_str("state")?.to_owned()).or_default() += count(row, "count")?;
        }

        let mut credit_rows = self.credit.aggregate([
            doc! { "$match": { "run_id": &self.run_id } },
            doc! { "$group": { "_id": { "window": "$window", "kind": "$kind" }, "count": { "$sum": 1 } } },
        ]).await?;
        let mut credit = BTreeMap::<String, Document>::new();
        while let Some(row) = credit_rows.try_next().await? {
            let key = row.get_document("_id")?;
            credit
                .entry(key.get_str("window")?.to_owned())
                .or_default()
                .insert(key.get_str("kind")?, number(count(&row, "count")?));
        }
        let states: Document = states
            .into_iter()
            .map(|(state, count)| (state, number(count)))
            .collect();
        let credit: Document = credit
            .into_iter()
            .map(|(window, counts)| (window, Bson::Document(counts)))
            .collect();
        Ok(doc! { "states": states, "credit": credit })
    }

    pub async fn scenario_outcomes(
        &self,
    ) -> Result<(ScenarioStates, ScenarioCredits), RecoveryError> {
        let mut rows = self.operations.aggregate([
            doc! { "$match": { "run_id": &self.run_id, "episode_kind": { "$not": { "$regex": "^normal_" } } } },
            doc! { "$group": {
                "_id": { "episode": "$episode_id", "actor": "$actor" },
                "states": { "$addToSet": "$state" },
            } },
        ]).await?;
        let mut states = BTreeMap::new();
        while let Some(row) = rows.try_next().await? {
            let group = row.get_document("_id")?;
            let actor = match group.get("actor") {
                None | Some(Bson::Null) => None,
                Some(_) => Some(group.get_str("actor")?.to_owned()),
            };
            let group_states =
                row.get_array("states")?
                    .iter()
                    .map(|state| {
                        state.as_str().map(str::to_owned).ok_or_else(|| {
                            RecoveryError::conflict("invalid stage 6 operation state")
                        })
                    })
                    .collect::<Result<BTreeSet<_>, _>>()?;
            states.insert((group.get_str("episode")?.to_owned(), actor), group_states);
        }
        let mut rows = self
            .credit
            .find(doc! { "run_id": &self.run_id })
            .projection(doc! { "window": 1, "kind": 1, "identity": 1 })
            .await?;
        let mut credits = BTreeSet::new();
        while let Some(row) = rows.try_next().await? {
            credits.insert((
                row.get_str("window")?.to_owned(),
                row.get_str("kind")?.to_owned(),
                row.get_str("identity")?.to_owned(),
            ));
        }
        Ok((states, credits))
    }

    async fn operation_rollup(&self, filter: Document) -> Result<Vec<Document>, RecoveryError> {
        let rows = self
            .operations
            .aggregate([
                doc! { "$match": filter },
                doc! { "$group": {
                    "_id": {
                        "class": "$scenario_class", "persona": "$persona",
                        "state": "$state", "carry_in": "$prior_to_live",
                    },
                    "count": { "$sum": 1 },
                } },
            ])
            .await?;
        rows.map_err(RecoveryError::from).and_then(|row| async move {
            let key = row.get_document("_id")?;
            Ok(doc! {
                "class": key.get("class").cloned().unwrap_or_else(|| Bson::from("unclassified")),
                "persona": key.get("persona").cloned().unwrap_or_else(|| Bson::from("unclassified")),
                "state": key.get_str("state")?,
                "carry_in": truthy(key.get("carry_in")),
                "count": number(count(&row, "count")?),
            })
        }).try_collect().await
    }

    pub async fn operation_breakdown(&self) -> Result<Document, RecoveryError> {
        let archived = self.archived_normal(self.run_key()).await?;
        let active = self
            .operation_rollup(self.unarchived_filter(&archived))
            .await?;
        let mut breakdown = BTreeMap::<&str, BTreeMap<&str, Breakdown>>::new();
        for row in active.iter().chain(archived_rows(&archived)?) {
            let class = row.get_str("class").unwrap_or("unclassified");
            let persona = row.get_str("persona").unwrap_or("unclassified");
            let counts = breakdown
                .entry(class)
                .or_default()
                .entry(persona)
                .or_default();
            counts.add(
                row.get_str("state")?,
                truthy(row.get("carry_in")),
                count(row, "count")?,
            );
        }

        Ok(breakdown
            .into_iter()
            .map(|(class, personas)| {
                let personas: Document = personas
                    .into_iter()
                    .map(|(persona, counts)| {
                        (persona.to_owned(), Bson::Document(counts.document()))
                    })
                    .collect();
                (class.to_owned(), Bson::Document(personas))
            })
            .collect())
    }
}

fn archived_rows(archived: &Document) -> Result<Vec<&Document>, RecoveryError> {
    let invalid = || RecoveryError::conflict("invalid archived stage 6 normal operations");
    let mut rows = Vec::new();
    for values in archived.values() {
        for value in values.as_array().ok_or_else(invalid)? {
            rows.push(value.as_document().ok_or_else(invalid)?);
        }
    }
    Ok(rows)
}

fn normal_day_regex<'a>(days: impl IntoIterator<Item = &'a str>) -> String {
    let escaped = days
        .into_iter()
        .map(|day| {
            let mut literal = String::new();
            for ch in day.chars() {
                if r"\.+*?()|[]{}^$".contains(ch) {
                    literal.push('\\');
                }
                literal.push(ch);
            }
            literal
        })
        .collect::<Vec<_>>();
    format!("^normal_[^:]+:({}):", escaped.join("|"))
}

pub(super) fn count(row: &Document, key: &str) -> Result<i64, RecoveryError> {
    row.get_i64(key)
        .or_else(|_| row.get_i32(key).map(i64::from))
        .map_err(Into::into)
}

fn number(count: i64) -> Bson {
    i32::try_from(count).map_or(Bson::Int64(count), Bson::Int32)
}

#[derive(Default)]
struct Breakdown {
    prepared: i64,
    attempted: i64,
    completed: i64,
    rejected: i64,
    unresolved: i64,
    carried_in: i64,
}

impl Breakdown {
    fn add(&mut self, state: &str, carry_in: bool, count: i64) {
        if state == "prepared" {
            self.prepared += count;
            return;
        }
        self.attempted += count;
        if carry_in {
            self.carried_in += count;
        }
        match state {
            "succeeded" => self.completed += count,
            "declined" => self.rejected += count,
            _ => self.unresolved += count,
        }
    }

    fn document(&self) -> Document {
        doc! {
            "prepared": number(self.prepared), "attempted": number(self.attempted),
            "completed": number(self.completed), "rejected": number(self.rejected),
            "unresolved": number(self.unresolved), "carried_in": number(self.carried_in),
        }
    }
}
