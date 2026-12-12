# OCI ARM64 classic downstream rollout

The rollout uses the OCI Compose core with the Classic downstream overlay. The Rust relay writes to MongoDB `bank_logs` and Kafka `bank_events` before deleting Oracle outbox rows.

## OCI deployment files

Use `infra/compose/compose.yml`, `classic.yml`, `classic-bank.yml`, `classic-limits.yml`, optional `security.yml`, and optional `detect.yml` in that order. Start core services with `--profile local`. Provision `bank_events` (and `security_events` when `security.yml` is active) before enabling producers.

```bash
dc=(docker compose --env-file infra/compose/.env -f infra/compose/compose.yml
    -f infra/compose/classic.yml -f infra/compose/classic-bank.yml
    -f infra/compose/classic-limits.yml -f infra/compose/security.yml --profile local)
"${dc[@]}" up -d --wait kafka
"${dc[@]}" exec -T kafka bash /opt/saltation/ensure-bank-topic.sh kafka:9092 bank_events 1
"${dc[@]}" exec -T kafka bash /opt/saltation/ensure-bank-topic.sh kafka:9092 security_events 1
```

With `security.yml`, passive Snort 3 (`0.20 vCPU / 256m`, `NET_RAW`) writes per-run spools; Alloy v1.10.1 sends alerts to Loki (without `filename`) + Kafka `security_events` and `conn` flows to Kafka only (`Saltation security` dashboard). `mongo` is capped at `0.20 vCPU / 3056m` so `classic-security-bronze` fits `3.90 vCPU / 21.99 GB`. Topics retain 7 days or ~2 GiB.

### Optional `detect.yml` overlay

Add `-f infra/compose/detect.yml --profile detect` for ARM64 `detect/` (`detect/Dockerfile`, UID `10001`, read-only rootfs, `cap_drop: ALL`, `0.25 vCPU / 256m`, `127.0.0.1:3001:3000`, `/healthz`). Defaults to `/etc/saltation/model` + mock providers (live OpenAI needs `DECISION_PROVIDER`/`LLM_PROVIDER`, `OPENAI_API_KEY`, `*_LIVE_APPROVED_SYNTHETIC=true`, `*_APPROVED_INPUT_SHA256`; OpenAI-compat uses `LLM_BASE_URL`/`LLM_MODEL`). Excluded from Classic qualification; stop `detect` before Classic runtime budget checks. [Evaluation](detect-llm-evaluation.md).

## Batch phase

Run batch jobs during the maintenance window or while the load driver is idle. Bring up the HDFS and YARN services and confirm a live DataNode and running NodeManager before the batch. Keep HDFS and Kafka data on persistent volumes.

```bash
"${dc[@]}" --profile bronze up -d --wait namenode datanode resourcemanager nodemanager
"${dc[@]}" exec -T namenode /opt/hadoop/bin/hdfs dfsadmin -report
"${dc[@]}" exec -T resourcemanager /opt/hadoop/bin/yarn node -list
"${dc[@]}" --profile bronze run --rm -T bronze
"${dc[@]}" --profile bronze run --rm -T bronze --mode security --bootstrap-servers kafka:9092 \
    --topic security_events --checkpoint hdfs://namenode:8020/saltation/checkpoints/bronze_security
"${dc[@]}" --profile bronze run --rm -T bronze --mode silver-security
```

Bronze writes to Iceberg's Hadoop catalog (`lake`) and reports `BRONZE_SNAPSHOT_ID` in the YARN driver log (`SUCCEEDED`). Default checkpoints are `/saltation/checkpoints/bronze` (bank) and `/saltation/checkpoints/bronze_security` (security). `--mode silver-security` merges into `lake.silver.security_alerts`, `lake.silver.security_connections`, and `lake.silver.security_features_1m`, printing a JSON publication manifest with `silver_snapshots["lake.silver.security_features_1m"]`.

Inspect a **bank** Bronze snapshot (JSON Lines readback) by substituting its numeric ID:

```bash
"${dc[@]}" --profile bronze run --rm -T bronze --snapshot-id "$snapshot" \
    --output "hdfs://namenode:8020/saltation/readback/$snapshot"
```

For `ids-baseline` training (which expects a local Security Silver Parquet directory rather than bank JSON Lines), record the `lake.silver.security_features_1m` snapshot ID from the `--mode silver-security` manifest, export `SELECT * FROM lake.silver.security_features_1m VERSION AS OF <snapshot_id>` as Parquet to HDFS and copy it locally (`hdfs dfs -get`) into `${INPUT}/ids`, and stage the matching labels JSON at `${INPUT}/labels.json`. Then stop Hadoop/YARN before running Classic one-off `ml` (`0.40 vCPU / 1g`: `ids-baseline --snapshot-id <snapshot_id>` or `fds-baseline`, which reads its snapshot ID from the bank export `manifest.json`; see [docs/dev-host.md](dev-host.md#classic-ml-baselines)):

```bash
"${dc[@]}" stop nodemanager resourcemanager datanode namenode
```

Iceberg handles byte-identical repeated events by ID. If malformed bytes halt ingestion, record the YARN application ID, preserve the checkpoint and export the Kafka record at that partition/offset before repairing the source. For recovery to a replacement topic, reconstruct the retained range with a validated replacement, verify IDs/hashes against the source and resume under a fresh checkpoint. For an already committed conflict, investigate both versions before resuming. An interrupted writer can leave `.bronze-writer.lock`; confirm all YARN writer apps have terminated before removing it.

## Verification commands

- `SALTATION_CLASSIC_PROJECT=saltation-classic-topology-01 scripts/dev/it-classic-topology.sh` starts a dedicated three-node profile. It checks Kafka KRaft replication, HDFS block replication, YARN registration, and recovery after one instance of each worker service stops. Reserve a new project name for each proof.
- `SALTATION_IT_PROJECT=saltation-it-classic-proof-01 scripts/dev/it-oracle.sh classic-e2e` runs the isolated synthetic ledger fixture, Kafka outage, checkpoint resume, replay and exact snapshot comparison. The proof requires empty Kafka and HDFS volumes. Data and logs are separate from regular services.
- Run `generator/tests/oci-default-qualification.sh preflight --classic PROJECT IMAGE@sha256:DIGEST FIRST_DATE EVIDENCE_DIR CONNECTOR` on the OCI host to check the pinned Rust generator image and private Classic Compose configuration. Use a fresh project named `saltation-rust-qualification-<suffix>`. Use `qualify --classic` with a new evidence directory for the 20,000-customer, nine-day run. It provisions the dedicated Kafka topic, audits effective resource limits, runs the generator acceptance checks, and reconciles Kafka and MongoDB event IDs. Use `verify EVIDENCE_DIR` to replay the evidence checks.
- Run `scripts/dev/it-classic-transfer.sh PROJECT CONNECTOR BANK_REVISION DRIVER FIRST_DATE EVIDENCE_DIR` on the OCI host for the private Rust transfer qualification. Use a fresh `saltation-classic-transfer-<suffix>` project with the nine Classic services and no host port publications. The operator runs the fixed workload under its own effective quota, advances the isolated clock through daily close and captures ledger and Docker lifecycle evidence. See [the transfer driver instructions](../loadtest/README.md#private-oci-classic-run).
- `python3 scripts/ops/check_compose_budget.py static --classic` checks candidate ceilings for server, generator, loadtest and Bronze phases. Run `python3 scripts/ops/check_compose_budget.py runtime --classic --project <project> --external-connector <name> --effective` on OCI to confirm effective cgroups. Include `--plan-driver bronze` to check the prospective batch with the storage services active. Do not run the baseline and classic deployment together on this host.

CPU and RAM in `classic-limits.yml` are candidate ceilings for the capped OCI repeat. The sizing run kept the existing core ceilings and measured the new services without Compose ceilings. YARN held the highest sustained batch CPU demand. Kafka, the DataNode and the Spark submit container needed more memory than the initial smoke estimates suggested. The candidate uses the measured memory peaks with headroom and moves some CPU budget from observability to the batch and delivery services. The load driver received more CPU for its repeat after it hit its original cgroup quota during the sizing run. The capped repeat determines whether the CPU allotments can sustain the required load and batch behavior.

## OCI correctness evidence

The isolated ARM64 run passed the card and ATM ledger verifier. After Kafka was stopped and restarted, the outbox drained and the HDFS checkpoint resumed from offset 23 to 25. Spark on YARN produced Bronze snapshot `935192206556084204`. A replay from the beginning retained that snapshot ID. Exact snapshot readback matched 25 unique events in both MongoDB and Kafka. Kafka matched the Bronze raw JSON byte for byte. The Kafka CLI printed a deprecated-option banner during capture. The reconciliation was rerun against the same export after removing that exact banner, and the harness now uses `--formatter-property`.

The separate three-node Compose proof observed three Kafka replicas in sync, three live HDFS block replicas and three registered YARN NodeManagers. Kafka accepted writes and HDFS served reads with one broker, DataNode and NodeManager stopped. The three services rejoined. A Spark application also placed its driver and executor on different NodeManagers.

The OCI sizing run used the prescribed N-1 through N-3 offered-load schedules, with the driver in the isolated Compose project and the edge connector running. N-5 recorded zero close mismatches, duplicate movements and sign violations after each scenario. The driver missed scheduled dispatches, leaving N-1 through N-3 incomplete. The observed service containers stayed healthy without restarts or OOM kills during those runs. With the driver stopped, YARN completed Bronze snapshot `1362213850896199812` and the committed HDFS checkpoint matched the Kafka end offset `114408`.

The capped, automated recovery test passed the ledger fixture, resumed at offset 23 and committed offset 25. A full replay retained snapshot `5067347274836587856`. The harness compared all 25 events across MongoDB, Kafka and Bronze and recovered the same Kafka bytes from Bronze. Effective cgroup checks included the edge connector and reported 3.90 vCPU for the Bronze phase and 3.84 vCPU for the load phase.

The capped N-1 and N-2 repeats met the observed response and ledger checks and each missed one scheduled request. The original capped N-3 driver reached its memory limit and was OOM-killed. A fresh N-3 run used the new memory ceiling and default Python garbage collection and finished the workload without an OOM. Its Oracle verifier could not resolve every attempt outcome. OCI workload qualification remains incomplete.

An isolated OCI diagnostic removed the Compose CPU and memory ceilings. The uncapped N-3 run completed Oracle reconciliation, and the Python driver still missed planned dispatches. In four repeats of the final step, the only changed setting was the Python garbage collection threshold. Raising it increased missed dispatches, and most misses overlapped garbage collection. The capped run separately recorded Oracle pool acquisition timeouts during CPU throttling. Both observations remain relevant to the capped qualification.

An exploratory Rust sender used Tokio and reqwest against a local macOS mock HTTP transfer server. In one 200 TPS, 180-second run per sender, Rust dispatched all 36,000 requests and Python missed 11, with one additional dispatch over the 10 ms tolerance. Python had lower p99 dispatch delay, at 0.94 ms versus 2.58 ms for Rust. The mock server matched both request identifiers for every dispatched request. The existing Oracle verifier accepted successful and rejected Rust records against fixture query results and rejected mismatched identifiers. OCI SSH was unavailable during the prototype comparison.

The isolated OCI Classic run with the pinned Rust generator completed the 20,000-customer, nine-day qualification. All nine daily closes had zero mismatches, the Oracle verifier found no duplicate money movements, and the outbox drained. The dedicated Kafka topic and MongoDB contained the same event IDs, and the run crossed the normal journal retention boundary. The server and generator effective-budget checks included the edge connector. The test project published no host ports and recorded no unexpected exits, restarts, unhealthy transitions or OOM kills. The generator run evidence is under `.evidence/benchmarks/oci-classic-rollout/oci-private-classic.0WsKTT/classic-1130221357/`.

The private OCI Classic Rust transfer run `20261201T003653Z-b0336bf9c3dd` finished `INCOMPLETE`. N-1 and N-2 passed the prescribed workload and N-5 after the simulated daily close. The 100 TPS offered-load step in N-3 missed two planned dispatches. At the 200 TPS step the driver dispatched every slot and Bank returned seven HTTP 503 responses. A targeted read-only lookup found no stored request outcome or postings for those seven attempts, so N-3 lacks complete N-5 evidence. The saved pool samples reached capacity during that step. The run did not identify the cause of the individual 503 responses. N-8 found no Docker lifecycle violations or evidence gaps. The monitored pre-run and post-run quotas matched the approved Classic settings, including the native driver and external connector. The formal run used the same Rust binary as the reviewed build. The additional runner guards were exercised read-only on the same fixture after the run. Evidence is under `.evidence/benchmarks/oci-classic-rollout/transfer-1201002416/`.

Evidence is under `.evidence/benchmarks/oci-classic-rollout/` in `e2e.p5E1Bf/`, `e2e.ubKoWD/`, `topology/`, `capped-runtime/`, `workload-measured/`, `workload-capped/`, `workload-capped-n3/` and `cpu-control.WSZiKG/`. The local sender comparison is under `.evidence/loadtest/rust-probe.w7H22l/`. Keep raw Oracle results in ignored evidence.
