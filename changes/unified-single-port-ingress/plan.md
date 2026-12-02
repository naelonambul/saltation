# Unify bank onto single :8080 ingress with separated sim/internal tokens and ATM terminal auth

## Summary

Consolidate the `bank` service (`SALTATION_ROLE=service`) onto a single business/service HTTP port (`:8080`, removing `:8081`) while keeping `bank-core` (`:8082` private Core RPC) and metrics (`:9100`) intact. Separate the two privileges previously granted by `:8081` into two independent, fail-closed tokens verified in constant time before `RequestContext` construction:

- **`SALTATION_SIM_TOKEN` (`X-Sim-Token`)**: enables trusting `X-Sim-*` simulation headers and sets logical `listener=GENERATOR` and `human=false` consistently across Oracle, outbox, and operational logs. Absent, blank, invalid, or duplicate values fall back silently to `PUBLIC` and `human=true` (ignoring `X-Sim-*`). Grants zero access to `/internal/v1/**`.
- **`SALTATION_INTERNAL_TOKEN` (`X-Internal-Token`)**: gates one unified protected control router covering all `/internal/v1/**` routes (including `features::internal::router()`, card seed, simulated SMS lookup, analyst seed, and deposit identity lookup). Fails closed (`403`) when unset, blank, missing, invalid, or duplicate. Grants zero `X-Sim-*` trust and leaves provenance `PUBLIC`/`human=true` unless `X-Sim-Token` is also valid.

Before exposing ATM on `:8080`, add per-terminal authentication (`0024_atm_terminal_auth.sql`) verified prior to customer PIN verification so unauthenticated callers cannot consume customer PIN attempts or impersonate registered terminals.

Rejected alternative: using a single shared token for both simulation provenance and `/internal/v1/**` control routes would widen the compromise radius of traffic-generation workers to clock manipulation, seeding, and simulated SMS reset-code theft.

## Files and components that change

- `spec.md` (promoted from approved `changes/unified-single-port-ingress/spec.md` at finish): updates F-5, F-30, F-31, F-41, topology/listener table, loopback publications, ATM terminal auth, dual-token rules, trusted proxy headers, and F-34 continuity.
- **Stage 1 (`unified-ingress-trust`)**:
  - `bank/src/main.rs`, `bank/src/app.rs`, `bank/src/shared/context/mod.rs`, `bank/src/shared/telemetry/mod.rs`, `bank/tests/listeners.rs`:
    - Startup validation rejecting equal non-blank `SALTATION_SIM_TOKEN` and `SALTATION_INTERNAL_TOKEN`; constant-time fixed-size digest comparison; ambiguous duplicate headers treated as invalid; secret headers stripped before downstream logging/forwarding.
    - Single unified router on `:8080` combining all business routes (mobile `/v2.0/**`, deposits, loans, card payments at `POST /card/v1/authorize`, inbound deposits, `/oauth/2.0/token`, admin) + one unified protected `/internal/v1/**` control router wrapping `features::internal::router()`, card seed, simulated SMS lookup, analyst seed, and deposit identity lookup.
    - Exact middleware order: `route classification -> credential verification & control denial -> RequestContext construction -> telemetry -> operation middleware -> feature auth & handler`, deriving both Oracle and `app.log` `listener`/`human` from the same resolved `RequestContext`.
    - Keep ATM unmounted on :8080 until Stage 2. Move minimum compose and it-oracle.sh test wiring here: use :8080 and distinct test tokens for Stage 1/2. Allow both secrets blank/unset, disabling both capabilities independently. Implement the protected preflight handler here.
    - SPA CORS preflight preserved without advertising `X-Sim-Token` or `X-Internal-Token`.
    - Remove `:8081` listener bind (`SALTATION_GENERATOR_ADDR`) cleanly across `service` and `all` roles.
- **Stage 2 (`atm-terminal-auth`)**:
  - `bank/migrations/0024_atm_terminal_auth.sql`, `bank/src/shared/db/migrations.rs`, `bank/tests/migrations.rs`:
    - Adds terminal credential hash column (and revocation/status support) to `atm_terminal`, registers migration `24`, and updates migration version assertions to `24`.
  - `bank/src/features/atm/{mod.rs,sql/*}`, `bank/src/features/internal/{mod.rs,sql/*}`, `bank/tests/atm.rs`:
    - Terminal seed issues/stores terminal credential hash; ATM session start requires terminal credential verified before PIN verification (failures before terminal auth do not increment customer PIN failure count), binds session to the authenticated terminal, and neither `X-Sim-Token` nor `X-Internal-Token` confers terminal authority.
    - Migration 0024 adds nullable credential_hash, status and revoked_at. Existing terminals fail closed until provisioned through `POST /internal/v1/seed/atm_terminals`. Idempotent re-seeding provisions or rotates the credential on the same terminal row and invalidates the old credential. Require the terminal credential before PIN verification on session creation. Reauthenticate and verify session ownership on every balance inquiry, cash deposit, cash withdrawal and session end. Mount ATM on :8080 only after both authentication checks are installed.
- **Stage 3 (`single-port-callers-and-deployment`)**:
  - `infra/cloudflare/**`, `contracts/openapi/atm.yaml`, `contracts/openapi/card.yaml`, `contracts/openapi/inbound.yaml`, `contracts/openapi/internal.yaml`, `README.md`, `README.ko.md`: update deployment, contracts and operator docs. Document terminal credentials at session creation and every ATM operation, and X-Internal-Token on protected /internal/v1/** routes. The deployed worker `infra/cloudflare/workers/sal-api.js` returns 404 for `/internal/**` before forwarding, even with a valid `X-Internal-Token`. Strip client CF-Connecting-IP and CF-IPCountry and replace them only with Cloudflare-provided IP and country. Without an authenticated trusted proxy marker, direct bank requests ignore client CF-* headers and use peer IP and null region for human traffic.
  - `generator/src/{app/settings.rs,shared/bank.rs,*}`, `generator/saltation_gen/{client/bank.py,config/__init__.py,cli.py,*}`, and generator tests:
    - Switch to single `:8080` base URL, attach `X-Sim-Token` to simulated requests, attach `X-Internal-Token` only to explicit `/internal/v1/**` control calls, pass ATM terminal credentials, and check the startup response. At startup the generator calls `GET /internal/v1/sim/preflight` with both tokens. This protected route requires X-Internal-Token and returns the resolved RequestContext as `{ "listener": "generator"|"public", "human": bool }`. It has no customer subject or F-34 label obligation. Abort immediately on failure or unless listener is "generator" and human is false.
  - `loadtest/src/{main.rs,workload/client.rs,host/binding.rs,host/docker.rs}`, `loadtest/Dockerfile`, `scripts/dev/ci-loadtest.sh`, and tests/README: switch to `:8080` and `X-Sim-Token`/`X-Internal-Token`, and forward `CARGO_BUILD_JOBS` into `ci-loadtest.sh` Docker test/build invocations so serial Cargo (`CARGO_BUILD_JOBS=1`) is enforced end-to-end.
  - `infra/compose/{compose.yml,.env.example,*}`, `infra/nginx/nginx.conf`, `infra/lab/{README.md,ansible/wire-and-smoke.yml,secrets.yml.example}`, `scripts/dev/it-oracle.sh`:
    - Remove `:8081` publish/wiring, configure `SALTATION_SIM_TOKEN` and `SALTATION_INTERNAL_TOKEN` (backfilled cleanly in `it-oracle.sh` without recreating Oracle volumes), and deny `/internal/` at `nginx`/edge as defense-in-depth.
- **Stage 4 (`unified-ingress-qualification`)**:
  - `scripts/ops/security_negative_test.py`, `scripts/ops/test_security_negative.py`, `bank/tests/listeners.rs`:
    - Replace legacy `:8080` 404 channel assertions with channel-auth contract tests (missing/wrong/swapped scopes, ATM terminal auth), direct-to-bank control denial across all `/internal/v1/**` routes (8 credential combinations), edge denial, and end-to-end provenance verification (`human`, valid `sim`, invalid `sim`) across Oracle, outbox, Mongo, and Bronze reconciliation.

## Order of work

### Stage 1

Run serially from the repository root. Pass CARGO_BUILD_JOBS into each Cargo container.

```sh
set -e
export CARGO_BUILD_JOBS=1
scripts/dev/ci-rust.sh fmt
scripts/dev/ci-rust.sh clippy
scripts/dev/ci-rust.sh test
scripts/dev/it-oracle.sh listeners
```

### Stage 2

Run serially from the repository root. Pass CARGO_BUILD_JOBS into each Cargo container.

```sh
set -e
export CARGO_BUILD_JOBS=1
scripts/dev/it-oracle.sh migrations
scripts/dev/it-oracle.sh atm
```

### Stage 3

Run serially from the repository root. Pass CARGO_BUILD_JOBS into each Cargo container.

```sh
set -e
export CARGO_BUILD_JOBS=1
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env.example --profile local --profile tools config -q
scripts/dev/check-classic-compose.sh
python3 scripts/ops/check_compose_budget.py static --classic
scripts/dev/ci-py.sh test
scripts/dev/ci-generator.sh test
scripts/dev/ci-loadtest.sh test
scripts/dev/it-oracle.sh observability
scripts/dev/it-oracle.sh generator-bc
```

### Stage 4

Promote the approved packet spec.md to root spec.md and commit the qualification changes. On the clean commit run all 29 checks.

Run serially from the repository root. Pass CARGO_BUILD_JOBS into each Cargo container.

```sh
set -e
export CARGO_BUILD_JOBS=1
python3 scripts/repo.py status --change unified-single-port-ingress
python3 scripts/oracle_pr_route.py --local-change unified-single-port-ingress
python3 scripts/repo.py verify --change unified-single-port-ingress --full
```

Require 29 passing checks. Obtain an independent read-only gpt-6.2-astra (low) review, record the reviewed SHA and evidence path in changes/unified-single-port-ingress/review.md, commit it, and verify the final PR head matches the pushed SHA and passes required CI.

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-unified-single-port-ingress` on `change/unified-single-port-ingress`.
- Reuses stopped Compose project `saltation-it-service-core-transfer-result` and its private Oracle/MongoDB volumes via `.evidence/mac-verification/`.
- Task-local ignored overrides and verification logs stay in `.evidence/`.

## Tests and proof

Every stage is verified locally before its local commit, followed by full `python3 scripts/repo.py verify --change unified-single-port-ingress --full` (all 29 gates: `control-plane`, `comment-ratchet`, `ops-*`, `rust-*`, `web-*`, `py-*`, `loadtest-*`, `generator-rust-*`, `pipelines-*`, `ml-*`, `compose-*`, `oracle-integration`, `mobile-browser-dates`) plus an independent Astra Low read-only review on `origin/main...HEAD`.

## Risks and mitigations

- **Silent fallback to `human=true` on stale generator token**: Mitigated by mandatory generator startup preflight requiring lowercase `generator` and `human=false` in the subject-free response before starting any labeled run.
- **Missed `/internal/v1/**` route outside `features::internal`**: Mitigated by composing one single protected control router owning all 5 internal sub-routers and testing every registered control method/path in a table-driven test.
- **Pre-PIN ATM brute force**: Mitigated by verifying terminal credentials before PIN lookup/verification so unauthenticated attempts never consume customer PIN failure counts.
- **Oracle/log listener mismatch**: Mitigated by deriving both `app.log` and Oracle/outbox `listener`/`human` from the same resolved `RequestContext`.

## Rollback or recovery

Revert the branch commits on `change/unified-single-port-ingress` (or revert the single squashed PR) to restore the two-listener `:8080`/`:8081` model. Migration `0024_atm_terminal_auth.sql` is additive on `atm_terminal`.

## Open questions

None once `spec.md` and `plan.md` are approved by the owner.
