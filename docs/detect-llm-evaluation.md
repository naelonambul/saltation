# Detect LLM & A2UI v1.0 Model Evaluation (Cloud vs. Local)

> Korean translation: [detect-llm-evaluation.ko.md](detect-llm-evaluation.ko.md)

This document summarizes empirical evaluations of Stage 12 `detect/` across two deployment profiles:

- **Cloud (OpenAI):** `gpt-6-luna` (`/v1/decisions`, and `/v1/responses` with `reasoning.effort=max` and `service_tier=fast`), with reference layout runs on `gpt-6.3-astra` (`low`) and `gpt-6.2-sol` (`low`).
- **Local (`llama.cpp b13171`, single 24 GiB workstation GPU — RTX 3090):**
  - **Decision scoring:** `Qwen3.5-4B` Clef (`model-Q8_0.gguf`, `/v1/systemone`, `-b 2048 -ub 2048`).
  - **A2UI v1.0 generation (Qwen):** `Qwen3.5-4B` (`UD-Q4_K_XL`), `Qwen3.5-9B` (`UD-Q4_K_XL`), and `Qwen3.8-27B` (`UD-Q4_K_M`).
  - **A2UI v1.0 generation (Gemma 4 QAT):** `Gemma 4 E2B`, `Gemma 4 E4B`, `Gemma 4 12B`, and `Gemma 4 26B-A4B` (`UD-Q4_K_XL`).

## 1. Benchmark Design

- **Dataset:** 12 labeled synthetic `triage-v1` scenarios:
  - 3 benign (`benign_idle`, `benign_normal_traffic`, `benign_minor_noise`)
  - 2 standalone IDS alerts requiring abstention (`standalone_ids_moderate`, `standalone_port_scan`)
  - 1 borderline `step_up` (`borderline_step_up`)
  - 3 corroborated high-risk `step_up` (`corroborated_ato_step_up`, `corroborated_snort_exfil`, `corroborated_tx_velocity`)
  - 3 critical `block` (`critical_block_ato`, `critical_block_snort_burst`, `critical_block_tx_only`)
- **Validation contract:** Every generated A2UI v1.0 draft is checked with a Python benchmark validator modeled on `detect/src/surfaces.rs` (`saltation:analyst-v1` catalog, `<= 32` components, depth `<= 6`, rooted at `root`, no cycles, dangling children, or unreachable nodes, allowlisted non-null `@path`, required `/decision_status` `Badge`, and `explanation` strictly grounded in `reasons`). (The Python validator rejects null bindings and permits Unicode alphanumeric IDs; Rust `surfaces.rs` checks path existence and enforces ASCII IDs. All 84 tuned local outputs were also verified to use ASCII IDs only.)
- **Percentile convention:** Reported p95 values across 12 samples use the lower-order-statistic convention (second-largest of 12 observations).

---

## 2. Layer 1 — Decision Scoring (12 Cases)

| Metric | Local `Qwen3.5-4B` (`/v1/systemone`) | Cloud `gpt-6-luna` (`/v1/decisions`) |
|---|---:|---:|
| HTTP 200 with extractable scores | **12/12 (100%)** | **12/12 (100%)** |
| Review Brier score (lower is better) | **0.0264** | 0.0472 |
| Severity MAE vs. target (lower is better) | **0.254** | 0.412 |
| Benign false positives (`review >= 0.70` or `severity >= 2.0`) | **0/3 (0%)** | **0/3 (0%)** |
| Critical urgent misses (`review < 0.90` or `severity < 3.5`) | **0/3 (0%)** | 1/3 (33%) (`critical_block_tx_only`) |
| Standalone abstention (`insufficient_evidence`) | **2/2 (100%)** | **2/2 (100%)** |
| Corroborated scenario discrimination | **Active** (`A` on ATO, `other` on Exfil) | Conservative (`insufficient_evidence` on all 12) |
| Mean / p95 latency | **95.2 ms / 98.4 ms** | 366.9 ms (227.0 ms warm, excl. 1,905.5 ms cold) / 256.9 ms |

### Layer 1 Findings
1. **Local `Qwen3.5-4B` achieved lower Brier score (`0.0264` vs. `0.0472`), lower severity MAE (`0.254` vs. `0.412`), lower critical miss rate (`0/3` vs. `1/3`), and lower latency (`2.39x` vs. warm / `3.86x` vs. overall mean)**, while tying `gpt-6-luna` on benign false positives (`0/3`) and standalone abstention (`2/2`).
2. **Note on wire model-identity check:** All 12 raw `llama-server` Clef responses returned HTTP 200 with valid numerical scores, but their server-reported model alias differed from the fixed model constant checked in `detect/src/decisions.rs`; configure `--alias` to match the expected model identity in production.
3. **`gpt-6-luna` under-scored a transaction-heavy critical alert with moderate IDS probability** (`critical_block_tx_only`: `attack_probability=0.40`, `transaction_score=0.99`, `advisory="block"` -> `review=0.85`, `severity=2.32` vs. Qwen `review=0.941`, `severity=3.54`). The deterministic floor in `detect/src/decisions.rs` (`advisory == "block"` -> `Route::UrgentReview`) prevented a routing miss.

---

## 3. Layer 2 — A2UI v1.0 Surface Generation (12 Cases)

### 3.1 Cloud Models (OpenAI `/v1/responses`)

| Model | Valid A2UI | Grounded Explanation | High/Critical Coverage | Avg Components | Mean / p95 Latency |
|---|---:|---:|---:|---:|---:|
| **`gpt-6-luna` (`max` / `fast`)** | **12/12** | **7/7** | **6/6** | 21.2 | **5.98 s / 7.40 s** |
| `gpt-6.2-sol` (`low`, reference) | **12/12** | **7/7** | **6/6** | 20.8 | 6.35 s / 7.02 s |
| `gpt-6.3-astra` (`low`, reference) | **12/12** | **7/7** | **6/6** | **23.6** | 10.79 s / 11.39 s |

In their successful runs (`gpt-6-luna` and `gpt-6.2-sol` via OpenAI API; `gpt-6.3-astra` via an authorized proxy after the OCI project key returned HTTP 403 for that model), all three cloud models passed 12/12 validation with rich multi-component layouts. `gpt-6-luna` (`max`/`fast`) was the fastest cloud option (`5.98 s` mean).

### 3.2 Local Models (`llama.cpp b13171`, Unified Tuned Schema)

All seven local models were evaluated with the **exact same request schema, prompt, and sampling parameters** implemented in `detect/src/gateway.rs` (only the model alias differed).

| Family | Model | Valid / Exact Structure | Grounded Explanation | High/Crit · Core12 | Spam | Mean Latency (Min–Max) | Peak VRAM |
|---|---|---:|---:|---:|---:|---:|---:|
| **Qwen** | `Qwen3.5-4B` (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | **1.02 s** (`0.88–1.18 s`) | 3,360 MiB |
| **Qwen** | `Qwen3.5-9B` (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 1.44 s (`1.24–1.63 s`) | 5,754 MiB |
| **Qwen** | `Qwen3.8-27B` (`UD-Q4_K_M`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 3.22 s (`2.89–3.47 s`) | 15,498 MiB |
| **Gemma 4** | `Gemma 4 E2B` QAT (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 1.14 s (`0.93–1.32 s`) | **1,706 MiB** |
| **Gemma 4** | `Gemma 4 E4B` QAT (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 1.47 s (`1.24–1.71 s`) | 3,048 MiB |
| **Gemma 4** | `Gemma 4 12B` QAT (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 2.01 s (`1.79–2.20 s`) | 7,222 MiB |
| **Gemma 4** | **`Gemma 4 26B-A4B` QAT (`UD-Q4_K_XL`)** | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | **1.22 s** (`1.01–1.39 s`) | 14,330 MiB |

### 3.3 Cumulative Local Schema Tuning

Before tuning `detect/src/gateway.rs` for `llama.cpp` GBNF decoding:
- Untuned `Qwen3.8-27B` (generic schema, thinking disabled) passed only **1/12** (`11.87 s`).
- A thinking-enabled retry reached **6/12** (`37.39 s`) but failed all empty-`reasons` cases (`bad_text`) and spammed duplicate `/explanation` nodes while omitting core metrics (`0/5` high/critical coverage).
- The cumulative local `llama` configuration in `detect/src/gateway.rs` (items 1, 2, and 5 introduced earlier; items 3 and 4 added in this change) resolved all failure modes across both Qwen and Gemma 4 families without affecting cloud providers:
  1. Emit `explanation` before `components`, with an enum restricted to `reasons` (or `[null]` when empty).
  2. Omit the `Text` variant when `reasons` is empty; require `{"@path": "/explanation"}` when non-empty.
  3. Set `minItems == maxItems == 1 + leaves.len()` and state the literal `root` `Column` JSON in the prompt (`No whitespace.`), preventing early-close `dangling_child` and `missing_root` errors in 4B/9B models.
  4. Restrict local `Badge` and `Metric` `@path` enums to the exact leaves requested by the layout, lifting `Gemma 4 E2B` from `5/12` (`/scenario` substitution) to `12/12` while keeping all **36/36 generated Qwen message contents byte-identical**.
  5. Deterministic sampling: `temperature=0`, `seed=42`, `repeat_penalty=1.0`, `presence_penalty=0`, `max_tokens=512`, `chat_template_kwargs: {"enable_thinking": false}`.

### 3.4 Explanation-Selection Quality (7 Explanation-Bearing Cases, 5 Multi-Reason)

All four Gemma 4 models, `Qwen3.5-9B`, and `Qwen3.8-27B` selected the exact same grounded reason ID across all 7 explanation-bearing cases (2 single-reason, 5 multi-reason). `Qwen3.5-4B` differed on 2 multi-reason cases (`corroborated_snort_exfil` and `corroborated_ato_step_up`), picking `snort_alert` instead of `ids_anomaly` (more specific on the Snort exfil scenario). All selections were strictly grounded in `reasons`.

---

## 4. Single-GPU Co-Residency Measurements (24 GiB RTX 3090)

Running `Qwen3.5-4B` decision (`model-Q8_0.gguf`, `-c 2048 -b 2048 -ub 2048 --flash-attn on`) simultaneously with a Gemma 4 QAT layout server (`-c 4096 -np 1 --flash-attn on -ctk q8_0 -ctv q8_0 --jinja --reasoning off --reasoning-format deepseek`) was verified live on a single 24 GiB RTX 3090 (`24,575 MiB` CUDA-reported capacity):

| Pairing | Combined Peak VRAM | Remaining VRAM | GPU Layers Offloaded | Live A2UI Latency | Co-Residency Status |
|---|---:|---:|---|---:|---|
| `Qwen3.5-4B` decision + **`Gemma 4 26B-A4B` QAT** | **18,630 MiB (75.8%)** | **5,945 MiB (~5.8 GiB)** | `33/33` + `31/31` (100%) | **1.42 s** | **Verified (no swap)** |
| `Qwen3.5-4B` decision + **`Gemma 4 12B` QAT** | **11,522 MiB (46.9%)** | **13,053 MiB (~12.7 GiB)** | `33/33` + `49/49` (100%) | 2.16 s | **Verified (no swap)** |
| `Qwen3.5-4B` decision + `Qwen3.8-27B` (`UD-Q4_K_M`) | Untested concurrently (`15,498 MiB` standalone) | — | Swap state machine in `supervisor.rs` (`main.rs` currently wires `SimulatedRuntime`) | 3.22 s (standalone) | Swap runtime not yet wired in `main.rs` |

`Gemma 4 26B-A4B` QAT (~25.2B total / 3.8B active parameters per token) achieved **39% lower mean layout latency than `Gemma 4 12B`** and **62% lower mean layout latency than `Qwen3.8-27B`**, while co-residing with the decision server with **5,945 MiB VRAM remaining**.

---

## 5. Recommended Production Profiles

| Profile | Decision Model | A2UI Layout Model | Characteristics |
|---|---|---|---|
| **Cloud (1-node OCI)** | OpenAI `gpt-6-luna` (`/v1/decisions`) | OpenAI `gpt-6-luna` (`max` / `fast`) | Zero local GPU required; `12/12` rich layouts (~21 components), estimated `~6.2 s` sum of warm stage latencies; deterministic safety floor in `decisions.rs`. |
| **Local All-Rounder (No Swap, Recommended)** | Local `Qwen3.5-4B` (`/v1/systemone`) | **Local `Gemma 4 26B-A4B` QAT** | `12/12` A2UI, estimated `~1.3–1.5 s` sum of stage latencies, **18,630 MiB** measured combined peak VRAM (`5,945 MiB` free), zero swap overhead; expected headroom for broader future workloads beyond bounded layout assembly. |
| **Local Ultra-Light** | Local `Qwen3.5-4B` (`/v1/systemone`) | Local `Qwen3.5-4B` (`UD-Q4_K_XL`) | Fastest measured layout latency (`1.02 s`, `3,360 MiB` standalone; combined residency untested); `Gemma 4 E2B` (`1,706 MiB` standalone) has the lowest measured layout VRAM. |
| **Local Large Dense** | Local `Qwen3.5-4B` (`/v1/systemone`) | Local `Qwen3.8-27B` (`UD-Q4_K_M`) | Large dense 27B option (`12/12`, `3.22 s` standalone; tied with other tuned local models on this 12-case suite); `detect/src/supervisor.rs` implements the swap state machine, while `detect/src/main.rs` currently wires `SimulatedRuntime` and rejects direct local providers when supervision is enabled. |
