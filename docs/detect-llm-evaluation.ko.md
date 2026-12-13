# Detect LLM 및 A2UI v1.0 모델 평가 보고서 (클라우드 vs. 로컬)

> 영문 원본: [detect-llm-evaluation.md](detect-llm-evaluation.md)

이 문서는 Stage 12 `detect/` 서비스의 두 가지 운영 프로파일에 대한 실측 평가 결과를 정리합니다.

- **클라우드 (OpenAI):** `gpt-6-luna` (`/v1/decisions`, 그리고 `reasoning.effort=max`·`service_tier=fast` 설정의 `/v1/responses`) 및 참고 비교군 `gpt-6.3-astra` (`low`), `gpt-6.2-sol` (`low`).
- **로컬 (`llama.cpp b13171`, 단일 24 GiB 워크스테이션 GPU — RTX 3090):**
  - **결정 스코어링:** `Qwen3.5-4B` Clef (`model-Q8_0.gguf`, `/v1/systemone`, `-b 2048 -ub 2048`).
  - **A2UI v1.0 생성 (Qwen):** `Qwen3.5-4B` (`UD-Q4_K_XL`), `Qwen3.5-9B` (`UD-Q4_K_XL`), `Qwen3.8-27B` (`UD-Q4_K_M`).
  - **A2UI v1.0 생성 (Gemma 4 QAT):** `Gemma 4 E2B`, `Gemma 4 E4B`, `Gemma 4 12B`, `Gemma 4 26B-A4B` (`UD-Q4_K_XL`).

## 1. 평가 설계

- **데이터셋:** 라벨링된 합성 `triage-v1` 시나리오 12건
  - 정상 3건 (`benign_idle`, `benign_normal_traffic`, `benign_minor_noise`)
  - 보류(abstention) 필요한 단독 IDS 경보 2건 (`standalone_ids_moderate`, `standalone_port_scan`)
  - 경계선 `step_up` 1건 (`borderline_step_up`)
  - 복수 신호로 뒷받침된 고위험 `step_up` 3건 (`corroborated_ato_step_up`, `corroborated_snort_exfil`, `corroborated_tx_velocity`)
  - 치명 `block` 3건 (`critical_block_ato`, `critical_block_snort_burst`, `critical_block_tx_only`)
- **검증 기준:** 생성된 모든 A2UI v1.0 초안은 `detect/src/surfaces.rs`를 본뜬 Python 벤치마크 검증기로 검사합니다 (`saltation:analyst-v1` 카탈로그, 컴포넌트 `<= 32`, 깊이 `<= 6`, `root` 기준 단일 트리, 순환 참조·존재하지 않는 자식 참조 및 도달 불가능한 노드 금지, 허용된 non-null `@path`, 필수 `/decision_status` `Badge`, `reasons` 기반 `explanation` 근거 일치). (Python 검증기는 null 바인딩을 거부하고 유니코드 영숫자 ID를 허용하며, Rust `surfaces.rs`는 경로 존재 여부와 ASCII ID를 검사합니다. 튜닝된 로컬 출력 84건은 모두 ASCII ID만 사용함을 별도 확인했습니다.)
- **백분위수 기준:** 12개 표본의 p95 값은 하위 순서 통계량 기준(12개 중 두 번째로 큰 관측값)으로 산출했습니다.

---

## 2. 1계층 — 결정 스코어링 평가 (12건)

| 지표 | 로컬 `Qwen3.5-4B` (`/v1/systemone`) | 클라우드 `gpt-6-luna` (`/v1/decisions`) |
|---|---:|---:|
| 점수 추출 가능한 HTTP 200 응답 | **12/12 (100%)** | **12/12 (100%)** |
| Review Brier 점수 (낮을수록 우수) | **0.0264** | 0.0472 |
| Severity MAE (낮을수록 우수) | **0.254** | 0.412 |
| 정상 오탐 (`review >= 0.70` 또는 `severity >= 2.0`) | **0/3 (0%)** | **0/3 (0%)** |
| 치명 경보 누락 (`review < 0.90` 또는 `severity < 3.5`) | **0/3 (0%)** | 1/3 (33%) (`critical_block_tx_only`) |
| 단독 경보 보류 (`insufficient_evidence`) | **2/2 (100%)** | **2/2 (100%)** |
| 복수 신호로 뒷받침된 시나리오 변별 | **활성** (ATO `A`, Exfil `other`) | 보수적 (12건 모두 `insufficient_evidence`) |
| 평균 / p95 지연 시간 | **95.2 ms / 98.4 ms** | 366.9 ms (웜 227.0 ms, 첫 1,905.5 ms 콜드 제외) / 256.9 ms |

### 1계층 핵심 결과
1. **로컬 `Qwen3.5-4B`는 정상 오탐(`0/3`)과 단독 경보 보류(`2/2`)에서 `gpt-6-luna`와 동률을 이루면서, 더 낮은 Brier 점수(`0.0264` vs. `0.0472`), 더 낮은 Severity MAE(`0.254` vs. `0.412`), 더 낮은 치명 경보 누락률(`0/3` vs. `1/3`), 더 낮은 지연 시간(웜 기준 `2.39배` / 전체 평균 기준 `3.86배`)을 기록했습니다.**
2. **모델 식별자 검증 참고:** `llama-server` Clef 응답 12건 모두 유효한 수치 점수를 포함한 HTTP 200을 반환했으나, 서버가 반환한 모델 별칭이 `detect/src/decisions.rs`의 고정 모델 상수와 달라 운영 환경에서는 `--alias`를 일치시켜야 합니다.
3. **`gpt-6-luna`는 IDS 공격 확률이 중간 수준인 거래 중심 치명 경보를 과소평가했습니다** (`critical_block_tx_only`: `attack_probability=0.40`, `transaction_score=0.99`, `advisory="block"` → Luna `review=0.85`, `severity=2.32` vs. Qwen `review=0.941`, `severity=3.54`). `detect/src/decisions.rs`의 결정론적 안전 하한(`advisory == "block"` → `Route::UrgentReview`)이 라우팅 누락을 막아주었습니다.

---

## 3. 2계층 — A2UI v1.0 서피스 생성 평가 (12건)

### 3.1 클라우드 모델 (OpenAI `/v1/responses`)

| 모델 | 유효 A2UI | 근거 설명 | High/Critical 커버 | 평균 컴포넌트 | 평균 / p95 지연 |
|---|---:|---:|---:|---:|---:|
| **`gpt-6-luna` (`max` / `fast`)** | **12/12** | **7/7** | **6/6** | 21.2 | **5.98 s / 7.40 s** |
| `gpt-6.2-sol` (`low`, 참고) | **12/12** | **7/7** | **6/6** | 20.8 | 6.35 s / 7.02 s |
| `gpt-6.3-astra` (`low`, 참고) | **12/12** | **7/7** | **6/6** | **23.6** | 10.79 s / 11.39 s |

성공 실행(`gpt-6-luna`·`gpt-6.2-sol`은 OpenAI API 직접 호출, `gpt-6.3-astra`는 OCI 프로젝트 키에서 HTTP 403 반환 후 인가된 프록시 경유 실행)에서 클라우드 3종 모두 12/12 검증을 통과하며 풍부한 레이아웃을 생성했습니다. 그중 `gpt-6-luna` (`max`/`fast`)가 평균 `5.98 s`로 가장 빨랐습니다.

### 3.2 로컬 모델 (`llama.cpp b13171`, 단일 통합 튜닝 스키마)

로컬 7종 모두 `detect/src/gateway.rs`에 구현된 **완전히 동일한 요청 스키마·프롬프트·샘플링 설정**으로 평가했습니다(모델 alias만 변경).

| 계열 | 모델 | 유효 / 정확 구조 | 근거 설명 | High/Crit · 전체 코어 | 스팸 | 평균 지연 (최소–최대) | 최대 VRAM |
|---|---|---:|---:|---:|---:|---:|---:|
| **Qwen** | `Qwen3.5-4B` (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | **1.02 s** (`0.88–1.18 s`) | 3,360 MiB |
| **Qwen** | `Qwen3.5-9B` (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 1.44 s (`1.24–1.63 s`) | 5,754 MiB |
| **Qwen** | `Qwen3.8-27B` (`UD-Q4_K_M`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 3.22 s (`2.89–3.47 s`) | 15,498 MiB |
| **Gemma 4** | `Gemma 4 E2B` QAT (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 1.14 s (`0.93–1.32 s`) | **1,706 MiB** |
| **Gemma 4** | `Gemma 4 E4B` QAT (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 1.47 s (`1.24–1.71 s`) | 3,048 MiB |
| **Gemma 4** | `Gemma 4 12B` QAT (`UD-Q4_K_XL`) | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | 2.01 s (`1.79–2.20 s`) | 7,222 MiB |
| **Gemma 4** | **`Gemma 4 26B-A4B` QAT (`UD-Q4_K_XL`)** | **12/12** | **7/7** | **6/6 · 12/12** | 0/12 | **1.22 s** (`1.01–1.39 s`) | 14,330 MiB |

### 3.3 누적 로컬 스키마 튜닝

`detect/src/gateway.rs`를 `llama.cpp` GBNF 디코딩에 맞게 튜닝하기 전에는:
- 무튜닝 `Qwen3.8-27B` (범용 스키마, thinking 비활성화): **1/12** 통과 (`11.87 s`).
- thinking 활성화 재시도: **6/12** (`37.39 s`)까지 올랐으나 `reasons`가 빈 5건이 모두 `bad_text`로 실패했고, 통과한 초안도 `/explanation` 텍스트를 중복 남발하며 핵심 지표를 누락(`0/5` 커버리지).
- `detect/src/gateway.rs`의 누적 로컬 `llama` 설정(1·2·5번은 선행 반영, 3·4번은 이번 변경으로 추가)을 통해 클라우드 프로바이더에 영향 없이 Qwen·Gemma 4 전 계열이 `12/12`를 달성했습니다:
  1. `explanation`을 `components`보다 먼저 배치하고, enum을 `reasons`(비어 있으면 `[null]`)로 제한.
  2. `reasons`가 비어 있으면 `Text` 변형을 제거하고, 비어 있지 않으면 `{"@path": "/explanation"}`만 허용.
  3. `minItems == maxItems == 1 + leaves.len()`으로 배열 길이를 고정하고 프롬프트에 `root` `Column` 리터럴 JSON과 `No whitespace.`를 명시해 4B/9B 모델의 조기 종료(`dangling_child`)와 루트 누락(`missing_root`)을 차단.
  4. 로컬 `Badge`·`Metric`의 `@path` enum을 실제 요청된 leaf 경로로만 제한해 `Gemma 4 E2B`를 `5/12`(`/scenario` 오치환)에서 `12/12`로 끌어올렸으며, Qwen 3종에서 생성된 메시지 본문 36건 모두 바이트 단위로 동일함을 확인.
  5. 결정론적 샘플링: `temperature=0`, `seed=42`, `repeat_penalty=1.0`, `presence_penalty=0`, `max_tokens=512`, `chat_template_kwargs: {"enable_thinking": false}`.

### 3.4 근거 선택 품질 (근거가 있는 7건, 그중 다중 근거 5건)

Gemma 4 4종 전부와 `Qwen3.5-9B`, `Qwen3.8-27B`는 근거가 있는 7건(단일 근거 2건, 다중 근거 5건) 모두에서 완전히 동일한 사유 ID를 선택했습니다. `Qwen3.5-4B`는 다중 근거 2건(`corroborated_snort_exfil`, `corroborated_ato_step_up`)에서 `ids_anomaly` 대신 `snort_alert`를 골랐으며(Snort 유출 시나리오에서는 더 구체적), 전 모델이 유효한 `reasons` 범위 내에서 선택했습니다.

---

## 4. 단일 24 GiB GPU(RTX 3090) 동시 상주 실측

단일 24 GiB RTX 3090(CUDA 보고 용량 `24,575 MiB`)에서 `Qwen3.5-4B` 결정형 서버(`model-Q8_0.gguf`, `-c 2048 -b 2048 -ub 2048 --flash-attn on`)와 Gemma 4 QAT 레이아웃 서버(`-c 4096 -np 1 --flash-attn on -ctk q8_0 -ctv q8_0 --jinja --reasoning off --reasoning-format deepseek`)를 동시에 띄워 실측 검증했습니다.

| 조합 | 합산 최대 VRAM | 잔여 VRAM | GPU 레이어 오프로드 | 실측 A2UI 지연 | 동시 상주 상태 |
|---|---:|---:|---|---:|---|
| `Qwen3.5-4B` 결정형 + **`Gemma 4 26B-A4B` QAT** | **18,630 MiB (75.8%)** | **5,945 MiB (~5.8 GiB)** | `33/33` + `31/31` (100%) | **1.42 s** | **검증 완료 (무스왑)** |
| `Qwen3.5-4B` 결정형 + **`Gemma 4 12B` QAT** | **11,522 MiB (46.9%)** | **13,053 MiB (~12.7 GiB)** | `33/33` + `49/49` (100%) | 2.16 s | **검증 완료 (무스왑)** |
| `Qwen3.5-4B` 결정형 + `Qwen3.8-27B` (`UD-Q4_K_M`) | 동시 구동 미측정 (단독 `15,498 MiB`) | — | `supervisor.rs` 스왑 상태 머신 구현 (`main.rs`는 현재 `SimulatedRuntime` 연결) | 3.22 s (단독) | `main.rs` 실런타임 미연결 |

`Gemma 4 26B-A4B` QAT(총 약 25.2B / 토큰당 활성 파라미터 3.8B)이며, **`Gemma 4 12B`보다 평균 레이아웃 지연이 39% 낮고**, **`Qwen3.8-27B`보다 62% 낮으면서도** 결정형 서버와 동시 상주 후 **5,945 MiB VRAM 여유**를 남겼습니다.

---

## 5. 권장 운영 프로파일

| 프로파일 | 결정 모델 | A2UI 레이아웃 모델 | 특성 |
|---|---|---|---|
| **클라우드 (단일 노드 OCI)** | OpenAI `gpt-6-luna` (`/v1/decisions`) | OpenAI `gpt-6-luna` (`max` / `fast`) | 로컬 GPU 불필요; `12/12` 풍부한 레이아웃(평균 ~21개 컴포넌트), 개별 측정 웜 단계 지연 합산 추정 `~6.2 s`; `decisions.rs` 결정론적 안전 하한 적용. |
| **로컬 올라운드 (무스왑, 권장)** | 로컬 `Qwen3.5-4B` (`/v1/systemone`) | **로컬 `Gemma 4 26B-A4B` QAT** | `12/12` A2UI, 개별 단계 지연 합산 추정 `~1.3–1.5 s`, 실측 합산 최대 VRAM **18,630 MiB**(`5,945 MiB` 여유), 스왑 지연 없음; 향후 고정형 레이아웃 외 확장 작업 여력 기대. |
| **로컬 초경량** | 로컬 `Qwen3.5-4B` (`/v1/systemone`) | 로컬 `Qwen3.5-4B` (`UD-Q4_K_XL`) | 가장 낮은 실측 레이아웃 지연(`1.02 s`, 단독 `3,360 MiB`, 동시 상주 미측정); 최소 레이아웃 VRAM은 `Gemma 4 E2B`(단독 `1,706 MiB`). |
| **로컬 대형 Dense 모델** | 로컬 `Qwen3.5-4B` (`/v1/systemone`) | 로컬 `Qwen3.8-27B` (`UD-Q4_K_M`) | 27B Dense(`12/12`, `3.22 s`, 12건 동률); `supervisor.rs` 구현, `main.rs`는 `SimulatedRuntime` 연결·감독 활성 시 직접 로컬(`qwen`/`llama`) 거부. |
