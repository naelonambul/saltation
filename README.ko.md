<div align="center">

<img src="docs/assets/saltation-banner.jpg" alt="바람과 진동에 모래가 흩날리는 사막 사구" width="100%" />

# sal·ta·tion (/sælˈteɪʃən/)

**실시간 이상거래 탐지(FDS) 및 MLOps 파이프라인을 위한 오픈뱅킹 규격 시뮬레이션 은행 서버 & 합성 사기 데이터 생성기**

[English](README.md) | **한국어** · [아키텍처 의사결정 기록](DECISIONS.ko.md)

<br />

![Rust](https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white)
![Oracle 19c](https://img.shields.io/badge/Oracle_19c-F80000?style=for-the-badge)
![MongoDB](https://img.shields.io/badge/MongoDB-47A248?style=for-the-badge&logo=mongodb&logoColor=white)
![TypeScript](https://img.shields.io/badge/TypeScript-3178C6?style=for-the-badge&logo=typescript&logoColor=white)
![React](https://img.shields.io/badge/React-20232A?style=for-the-badge&logo=react&logoColor=61DAFB)
![OpenAPI](https://img.shields.io/badge/OpenAPI-6BA539?style=for-the-badge&logo=openapiinitiative&logoColor=white)
<br />
![Apache Kafka](https://img.shields.io/badge/Apache_Kafka-231F20?style=for-the-badge&logo=apachekafka&logoColor=white)
![Apache Hadoop](https://img.shields.io/badge/Apache_Hadoop-66CCFF?style=for-the-badge&logo=apachehadoop&logoColor=black)
![Apache Spark](https://img.shields.io/badge/Apache_Spark-E25A1C?style=for-the-badge&logo=apachespark&logoColor=white)
![Apache Iceberg](https://img.shields.io/badge/Apache_Iceberg-0052CC?style=for-the-badge)
![Snort 3](https://img.shields.io/badge/Snort_3-D32F2F?style=for-the-badge&logo=snort&logoColor=white)
![ONNX](https://img.shields.io/badge/ONNX-005CED?style=for-the-badge&logo=onnx&logoColor=white)
<br />
![Oracle Cloud](https://img.shields.io/badge/Oracle_Cloud-C74634?style=for-the-badge)
![VMware](https://img.shields.io/badge/VMware-607078?style=for-the-badge&logo=vmware&logoColor=white)
![Docker](https://img.shields.io/badge/Docker-2496ED?style=for-the-badge&logo=docker&logoColor=white)
![Terraform](https://img.shields.io/badge/Terraform-844FBA?style=for-the-badge&logo=terraform&logoColor=white)
![Ansible](https://img.shields.io/badge/Ansible-EE0000?style=for-the-badge&logo=ansible&logoColor=white)
![Grafana](https://img.shields.io/badge/Grafana-F46800?style=for-the-badge&logo=grafana&logoColor=white)
![Prometheus](https://img.shields.io/badge/Prometheus-E6522C?style=for-the-badge&logo=prometheus&logoColor=white)
![License](https://img.shields.io/badge/License-MIT-CA8A04?style=for-the-badge)

</div>

---

## 목차

- [개요](#개요)
- [시스템 아키텍처](#시스템-아키텍처)
- [엔지니어링 설계](#엔지니어링-설계)
  - [1. 단일 원화(KRW) 원장 및 잠금 순서](#1-단일-원화krw-원장-및-잠금-순서)
  - [2. Plain Oracle SQL 및 순수 Rust `oracledb` 세션 풀](#2-plain-oracle-sql-및-순수-rust-oracledb-세션-풀)
  - [3. 트랜잭셔널 아웃박스 및 백프레셔](#3-트랜잭셔널-아웃박스-및-백프레셔)
  - [4. 시뮬레이션 영업일 시계 및 일마감](#4-시뮬레이션-영업일-시계-및-일마감)
  - [5. 채널 구성: 오픈뱅킹, ATM, 체크카드망](#5-채널-구성-오픈뱅킹-atm-체크카드망)
  - [6. API 요청 결과 및 거절된 거래 시도 기록](#6-api-요청-결과-및-거절된-거래-시도-기록)
- [사기 시나리오 (A–G), 페르소나 및 정답 라벨](#사기-시나리오-ag-페르소나-및-정답-라벨)
- [저장소 디렉토리 구조](#저장소-디렉토리-구조)
- [빠른 시작](#빠른-시작)
- [검증 및 체크](#검증-및-체크)
- [단계별 구현 로드맵](#단계별-구현-로드맵)
- [개발 워크플로우](#개발-워크플로우)

---

## 개요

공개된 금융 사기 데이터셋은 정적 테이블 형태여서 실시간 이벤트 스트림이나 로그인·기기·세션 컨텍스트, 다중 채널(모바일 앱, ATM, 카드 결제망) 이력이 없고, 새로운 사기 패턴을 주입해 파이프라인의 반응을 측정할 수도 없습니다. 반면 실제 은행 데이터는 개인정보 및 법적 규제로 외부에서 사용할 수 없습니다.

Saltation은 실시간 금융 이상거래 탐지(FDS) MLOps 파이프라인의 데이터 소스를 제공하기 위해 구축한 시뮬레이션 은행 서버이자 합성 트래픽 생성기입니다.

1. **은행 서버 (`bank/`)**: [금융결제원 오픈뱅킹공동업무 이용기관 API 명세서 v3.3.6](spec.md)과 금융 마이데이터(MyData) 은행권 논리 데이터 모델을 기반으로 **Oracle Database 19c Enterprise Edition**를 사용하는 Rust API 서버입니다. 입출금 계좌, 이체, 수취인, 무이자 정기예금 및 대출, 체크카드 결제, 인증, 기기/세션 추적을 3개 채널(모바일 웹 API, 시뮬레이션 ATM, 시뮬레이션 카드망)과 분석가용 읽기 전용 어드민 API로 제공합니다.
2. **합성 활동 생성기 (`generator/`)**: 내부 시딩 인터페이스와 시뮬레이션 영업일 시계를 사용해 HTTP로 과거 이력(백필)을 생성한 뒤 실시간 모드로 전환합니다. 기본 목표는 고객 20,000명과 365영업일이며, 전체 규모의 실행 검증은 Stage 8에 포함됩니다. 일반 고객 페르소나(직장인, 학생, 자영업자, 고령층)와 사기 시나리오 **A~G**, 정상 유사 거래(Lookalikes)를 함께 구동하며, 정답 라벨은 은행 서버가 접근할 수 없는 별도 데이터베이스(`truth`)에 기록합니다.
3. **정형 원장, 이벤트 스트림 및 패시브 IDS**: 관계형 원장 데이터는 Oracle Database에 저장하고, 비즈니스 이벤트(`saltation.log/1`)는 트랜잭셔널 아웃박스를 통해 MongoDB(`bank_logs`)와 Apache Kafka(`bank_events`)로 이중 전달해 Spark/YARN Iceberg Bronze로 적재합니다. OCI Compose(`infra/compose/security.yml`)에서는 Alloy가 패시브 Snort 3 경보를 Loki와 Kafka(`security_events`)로, 연결 흐름은 Kafka로만 전달해 Security Silver(`lake.silver.security_features_1m`)와 오프라인 ONNX 학습(`ml/`)에 연결합니다. 운영 JSON 로그(`app.log`)와 Prometheus 메트릭은 Loki와 Grafana로 수집합니다.
4. **HTTP 탐지·A2UI 트리아지 (`detect/`, `web/apps/admin`)**: Rust `saltation-detect`가 `saltation-ids` ONNX로 HTTP 이벤트를 채점하고 경계형 결정/LLM 게이트웨이(OpenAI·로컬 `llama.cpp`)로 A2UI v1.0 서피스를 생성해 `@saltation/a2ui`·`@saltation/admin`(EN/KO)에 렌더링합니다. [평가 보고서](docs/detect-llm-evaluation.ko.md).

> 프로젝트 전반의 주요 아키텍처·드라이버·스트리밍/레이크하우스·IDS·운영 선택의 배경과 이력은 [아키텍처 의사결정 기록](DECISIONS.ko.md)([English](DECISIONS.md))에 정리되어 있습니다.

---

## 시스템 아키텍처

아래 다이어그램은 현재 구현된 스택(HTTP `detect/` 및 `@saltation/admin` 트리아지 앱 포함)과 후속 **Stage 8**(Cloudflare 터널)·**Stage 12** Kafka 컨슈머 연동(점선 테두리)을 함께 나타냅니다.

```mermaid
flowchart LR
  classDef duneDark fill:#1E293B,stroke:#D97706,stroke-width:2px,color:#F8FAFC
  classDef dunePlanned fill:#0F172A,stroke:#94A3B8,stroke-width:2px,stroke-dasharray: 5 5,color:#CBD5E1
  classDef duneSpice fill:#78350F,stroke:#F59E0B,stroke-width:2px,color:#FEF3C7
  classDef duneRust fill:#9A3412,stroke:#FB923C,stroke-width:2px,color:#FFF7ED
  classDef duneSand fill:#451A03,stroke:#D97706,stroke-width:2px,color:#FDE68A
  classDef duneBlue fill:#1E3A8A,stroke:#60A5FA,stroke-width:2px,color:#EFF6FF

  subgraph Edge["엣지 & 웹 (`local` Compose / Stage 8 터널)"]
    Browser["고객 / 분석가 브라우저"]:::duneDark
    CF["Cloudflare Tunnel & Access\n(예정: Stage 8)"]:::dunePlanned
    Web["nginx :8088 (모바일 SPA)"]:::duneDark
    AdminDev["@saltation/admin :5174 (Vite dev)"]:::duneDark
  end

  subgraph Internal["내부 네트워크 (Internal)"]
    Gen["Rust 합성 데이터 생성기 (saltation-gen)\n(페르소나, 시나리오 A-G, M1-M4, Lookalikes)"]:::duneSpice
  end

  subgraph Core["Rust 은행 워크스페이스 (axum / tokio)"]
    PubL["bank :8080 (단일 프로세스: bank-service -> CoreOps -> bank-core)"]:::duneRust
    MetL["메트릭 :9100 (job=bank)"]:::duneRust
    Relay["트랜잭셔널 아웃박스 릴레이 (MongoDB + Kafka)"]:::duneRust
  end

  subgraph Data["데이터 및 정답 저장소"]
    Oracle[("Oracle Database 19c EE\n(원장, 거래요청, 아웃박스, 영업일 시계)")]:::duneSand
    MongoLogs[("MongoDB: bank_logs\n(비즈니스 이벤트)")]:::duneSand
    MongoTruth[("MongoDB: truth\n(정답 라벨 & 실행 매니페스트)")]:::duneSand
  end

  subgraph Obs["관측 스택 및 패시브 IDS"]
    Snort["패시브 Snort 3\n(OCI security.yml)"]:::duneBlue
    Alloy["Grafana Alloy\n(job=bank + Snort 분기)"]:::duneBlue
    Loki[("Loki")]:::duneBlue
    Prom[("Prometheus")]:::duneBlue
    Grafana["Grafana :3000"]:::duneBlue
  end

  subgraph Classic["Classic 스트리밍, 레이크하우스 및 오프라인 ML"]
    Kafka["Apache Kafka (KRaft)\n(bank_events, security_events)"]:::duneSpice
    Spark["Spark on YARN\n(Bronze & Security Silver)"]:::duneSpice
    Iceberg[("HDFS / Apache Iceberg\n(Bronze & Security Silver)")]:::duneSand
    ML["오프라인 ML (ml/)\n(fds-baseline, ids-baseline ONNX)"]:::duneDark
    Detect["HTTP 탐지 & A2UI (detect/)\n(선택 detect.yml :3001)"]:::duneRust
  end

  Browser -->|local 프로파일 HTTP| Web
  Browser -->|local 프로파일 HTTP| PubL
  Browser -.->|Stage 8 HTTPS| CF
  CF -.-> Web
  CF -.-> PubL
  Gen -->|HTTP + X-Sim-Token| PubL
  Gen -->|HTTP 전송 전 저널 및 라벨 기록| MongoTruth
  PubL --> Oracle
  Oracle -->|500건 단위 배치| Relay
  Relay -->|배치 삽입| MongoLogs
  Relay -->|이중 싱크 발행| Kafka
  Snort -->|스풀| Alloy
  Core -->|JSON 라인 로그| Alloy
  Alloy -->|app.log 및 Snort 경보| Loki --> Grafana
  Alloy -->|security_events| Kafka
  Kafka --> Spark --> Iceberg --> ML
  Kafka -.->|컨슈머 예정| Detect
  MetL --> Prom --> Grafana
```

OCI ARM64 및 네이티브 VMware x86-64 Classic 토폴로지 상세는 [`docs/architecture/classic-deployment.md`](docs/architecture/classic-deployment.md)를 참고하세요. 순수 Rust ONNX 스코어러(`bank/crates/saltation-ids`)는 HTTP 기반 `detect/` 서비스에 연결되어 있으며, 실시간 Kafka 컨슈머와 `bank` 바이너리 직접 연동은 후속 과제입니다.

### 리스너 및 네트워크 경계

은행 클라이언트와 생성기는 단일 통합 `bank` 프로세스(`:8080`)를 공유합니다. `bank-service`는 내부 HTTP 홉 없이 타입드 `CoreOps` 트레이트(`LocalCoreOps`)로 `bank-core`를 인프로세스 호출하면서 컴파일 타임 크레이트 경계를 유지합니다. `/healthz`는 프로세스 생존성(`200`)을 나타냅니다. `/readyz`는 Oracle 연결만 확인(`SELECT 1 FROM DUAL`)하며 검사 실패 시 `503`을 반환합니다.

| 리스너 | 포트 / 호출 용도 네트워크 | 라우트 | 컨텍스트 처리 |
|---|---|---|---|
| **bank** | `:8080` (`edge`, `internal`) | `/healthz`, `/readyz`, `/oauth/2.0/**`, `/v2.0/**`, `/mydata/v1/**`, `/savings/v1/**`, `/pension/v1/**`, `/insurance/v1/**`, `/investment/v1/**`, `/installment/v1/**`, `/admin/v1/**`, `/atm/v1/**`, `/card/v1/**`, `/internal/v1/**` | 유효한 `X-Sim-Token`이 있는 요청만 생성기 트래픽으로 기록합니다. 내부 제어에는 `X-Internal-Token`이 필요합니다. |
| **Metrics** | `bank:9100` (`obs`, 루프백 `127.0.0.1:9100`) | `/metrics` | Prometheus가 `job="bank"`로 수집하며, Alloy가 `/var/log/saltation/app*.log`(`job="bank"`)를 수집합니다. |
| **detect** | `:3000` (`detect.yml`, `127.0.0.1:3001`) | `GET /healthz`, `/readyz`, `/v1/alerts`, `/v1/alerts/{id}`, `/v1/alerts/{id}/{evidence,decision,surface}`, `POST /v1/events`, `POST /v1/alerts/{id}/surface-requests` | 인메모리; 아웃바운드 `/v1/{decisions,systemone,responses,chat/completions}`. |

---

## 엔지니어링 설계

### 1. 단일 원화(KRW) 원장 및 잠금 순서

계좌 잔액, `ACCOUNT_TRANSACTION` 행, `TRANSFER` 레코드, `DAILY_ACCOUNT_TOTAL` 행은 공유 원장 모듈([`bank/crates/core/src/shared/ledger/`](bank/crates/core/src/shared/ledger))만 수정합니다. 불변 계좌 이동 원장(이체 쌍 균형 및 N-5 원장 정합성 불변식)을 사용합니다. 모든 원장 금액은 정수 원화(`NUMBER(15,0)`, 1원 ~ 999,999,999,999원)입니다.

```mermaid
sequenceDiagram
  autonumber
  participant C as 클라이언트 / 생성기
  participant B as 은행 핸들러
  participant Clk as 시뮬레이션 시계 배리어
  participant O as Oracle 19c EE
  participant R as 아웃박스 릴레이
  participant M as MongoDB (bank_logs)

  C->>B: 자금 이동 요청 (멱등 키 + 페이로드)
  B->>Clk: 영업 시간 1회 조회 및 시계 배리어 통과
  B->>O: INSERT INTO TRANSACTION_REQUEST (scope, key, request_hash)
  alt 중복된 멱등 키
    O-->>B: Unique 제약 충돌 -> 선행 트랜잭션 대기 후 요청 해시 비교
    B-->>C: 해시 일치 시 기존 응답 반환, 불일치 시 409 거절
  else 신규 요청
    B->>O: 관련 계좌들을 account_id 오름차순으로 SELECT ... FOR UPDATE 잠금
    B->>O: 해당 영업일의 DAILY_ACCOUNT_TOTAL 행 잠금
    B->>B: 계좌 상태, 소유권, 잔액, 한도 검증
    alt 검증 통과
      B->>O: 원장에 TRANSFER, ACCOUNT_TRANSACTION, 잔액, 일별 합계 기록
      B->>O: 도메인 이벤트 및 request.completed 이벤트를 OUTBOX에 INSERT 후 COMMIT
      B-->>C: 200 OK
    else 비즈니스 거절
      B->>O: TRANSACTION_REQUEST 상태를 REJECTED로 갱신 + OUTBOX 이벤트 기록 후 COMMIT
      B-->>C: 거절 응답 (잔액 변동 없음)
    end
  end
  R->>O: 미전달 OUTBOX 행을 event_id 순으로 최대 500건 조회
  R->>M: _id = event_id 기준 배치 삽입 (저널 쓰기 확인)
  R->>O: 전달된 행을 OUTBOX에서 DELETE 후 COMMIT
```

- **잠금 순서**: 두 개 이상의 당행 계좌를 다루는 연산(`transfer`, `term_open`, `term_close`, `loan_disburse`, `loan_repay`)은 단일 Oracle 트랜잭션에서 대상 계좌들을 `account_id` 오름차순으로 `SELECT ... FOR UPDATE` 잠금합니다.
- **부호 규칙 (F-21)**:
  - 입출금 및 정기예금 계좌의 잔액은 보유 금액이고, 대출 계좌의 잔액은 상환할 대출 원금입니다.
  - 당행 계좌 간 `transfer`, `term_open`, `term_close`는 두 계좌에 절댓값이 같고 부호가 반대인 두 행을 기록합니다.
  - `loan_disburse`(대출 실행)와 `loan_repay`(대출 상환)는 연결 입출금 계좌와 대출 계좌에 금액과 부호가 같은 두 행을 기록합니다.
  - `card_payment`(체크카드 결제)는 카드 계좌에 음수 원화 금액(`-krw_amount`) 한 행을 기록합니다.

### 2. Plain Oracle SQL 및 순수 Rust `oracledb` 세션 풀

- **No ORM / No Query Builder**: 모든 SQL은 각 기능 슬라이스의 `sql/` 디렉토리(예: [`bank/crates/core/src/features/transfers/sql/`](bank/crates/core/src/features/transfers/sql))에 별도 `.sql` 파일로 작성되어 컴파일 타임에 임베딩되며, 바인드 변수로만 실행됩니다. 파일 상단 주석에 구문 이름, 목적, 예상 접근 경로(Access Path)를 적어 `EXPLAIN PLAN` 및 `DBMS_XPLAN.DISPLAY_CURSOR`로 확인합니다.
- **순수 Rust `oracledb` 어댑터 및 FIFO 세션 풀** ([`bank/crates/common/src/shared/db/`](bank/crates/common/src/shared/db)):
  - C 기반 Oracle Instant Client 라이브러리 없이 순수 Rust `oracledb` 드라이버를 사용합니다.
  - 어댑터가 자체 세션 풀을 관리하여 각 세션을 `+09:00`(KST)으로 초기화하고, 대기 요청에 도착 순서(FIFO)대로 세션을 할당하며, 획득 타임아웃 초과 시 재시도 가능한 `503` 응답을 반환합니다.
- **타입화된 MyData 읽기 모델 및 스냅샷 격리** ([`bank/crates/service/src/features/mydata/`](bank/crates/service/src/features/mydata)):
  - `GET /mydata/v1/accounts`는 6개 상품 컬렉션 조회를 Oracle `SET TRANSACTION READ ONLY` 스냅샷 내부에서 타입화된 `Serialize` 구조체로 프로젝션하며, 롤백 정리와 풀 세션 반환 후 제한된 비동기 `ORA-01466` 재시도를 보장합니다.
  - `READ ONLY`는 일관된 DB 스냅샷을 제공하지만 Core 자금 이동과 Service 상품 최종화는 별도 트랜잭션으로 처리되므로, MyData는 두 쓰기 간 결과적 일관성(eventual consistency)을 가집니다. 커밋된 Core 이동이 보이더라도 해당 상품 의도(intent)가 아직 대기(pending) 상태일 수 있으며, 클라이언트 재시도나 운영 대사로 최종 정산됩니다.
  - `GET /internal/v1/product-operations/pending`은 `X-Internal-Token` 인증을 요구하며 마스킹된 참조키, 도메인, 경과 시간, 결정 시각을 반환합니다. `POST /internal/v1/product-operations/reconcile` 역시 동일 인증을 사용하며 `{"domain":"pension","reference":"<redacted reference>"}`만 허용해 저장된 의도를 Core 이동 상태와 대사합니다. Core 결과가 미확정이면 대기 상태를 유지하고, 해시만 저장된 레거시 보험 의도는 일치하는 클라이언트 재시도가 필요합니다. 대체 계좌·금액을 받지 않으며 단순히 오래됐다는 이유로 작업을 삭제하지 않습니다. 도메인별 대기 건수와 최대 경과 시간 메트릭은 5분 경과 시 경고를 발생시킵니다.
- **SQL 및 인덱스 튜닝** ([`scripts/dev/oracle-tune/`](scripts/dev/oracle-tune)):
  - 20,000명 고객 및 3년 분량 시뮬레이션 스키마(`SALTATION_TUNE`)에서 ASH(Active Session History), 세션 카운터, `ALLSTATS LAST` 실행 계획을 기반으로 측정했습니다.
  - 요청당 중복 왕복 쿼리를 줄이고, 거래 내역 페이지네이션과 일마감 쿼리에 맞춰 인덱스 컬럼 순서를 조정했으며, 미사용 인덱스를 제거하고 복원된 아웃박스 워크로드의 옵티마이저 통계를 검증했습니다.

### 3. 트랜잭셔널 아웃박스 및 백프레셔

- **4 GB 상한 전용 테이블스페이스 (F-36a)**: `OUTBOX` 테이블은 자동 확장이 4 GB로 제한된 전용 테이블스페이스에 위치하여 이벤트 적체가 원장 저장 공간을 침범하지 않습니다. 테이블스페이스가 가득 차면 이벤트를 기록해야 하는 트랜잭션은 이벤트를 건너뛰지 않고 재시도 가능한 에러로 롤백됩니다.
- **배치 릴레이**: [`bank/crates/core/src/features/outbox_relay/`](bank/crates/core/src/features/outbox_relay)가 `event_id` 순서로 최대 500건을 읽어 MongoDB `bank_logs.events`에 삽입하고 저널 쓰기를 확인한 뒤 전달된 행을 Oracle에서 삭제합니다. 재시도에는 동일한 `_id = event_id`를 사용하므로 중복 키 오류는 무시합니다.
- **백프레셔 워터마크**: 백필 중 미전달 이벤트가 **50,000건**을 넘으면 생성기는 요청 전송과 시계 전진을 멈추고, **10,000건** 아래로 내려가면 재개합니다. `scripts/dev/it-oracle.sh outbox-outage`가 부하 상태에서 MongoDB를 120초간 중단시켜 이를 검증합니다.

### 4. 시뮬레이션 영업일 시계 및 일마감

- **이중 모드 시계** ([`bank/crates/core/src/shared/clock/`](bank/crates/core/src/shared/clock)): 영업 시간은 Oracle `SIM_CLOCK` 테이블에 저장됩니다. 모든 연산은 시작 시점에 영업 시간을 한 번 읽어 `occurred_at`(영업 시각)과 `recorded_at`(시스템 시각)을 기록하며, 영업 시간 컬럼에는 DB 기본값을 두지 않습니다.
- **시계 배리어**: `backfill` 모드에서 시계를 전진시킬 때는 진행 중인 연산이 끝날 때까지 최대 10초간 대기하고, 롤오버가 끝날 때까지 새 연산을 막습니다. `live` 모드로의 전환은 단방향이며 이후에는 시스템 시각을 따릅니다.
- **일마감 롤오버 작업** ([`bank/crates/core/src/shared/rollover/`](bank/crates/core/src/shared/rollover)): 영업일이 넘어갈 때마다 날짜 순서대로 등록된 작업이 실행됩니다.
  1. **정기예금 만기 처리**: 만기 계좌의 원금을 연결 입출금 계좌로 옮기고 정기예금 계좌를 닫습니다.
  2. **휴면 전환**: 365영업일 동안 고객 주도 거래가 없는 계좌를 `dormant`로 전환하고(이후 고객 거래 발생 시 `active`로 전환), `ACCOUNT_STATUS_HISTORY`에 기록합니다.
  3. **일마감 검증** ([`bank/crates/core/src/features/daily_close/`](bank/crates/core/src/features/daily_close)): 계좌 및 영업일별로 `기초 잔액 + 당일 거래 합계 == 당일 마지막 거래 후 잔액`과 `TRANSFER`의 F-21 부호 규칙을 검사해 `DAILY_CLOSE`에 저장합니다.

### 5. 채널 구성: 오픈뱅킹, ATM, 체크카드망

- **모바일 오픈뱅킹 (`/v2.0/**`)**: 금융결제원 v3.3.6 경로, 필드 길이(`aNS`, `N`, `AN`, 한글 문자 수 기준 `AH(n)`), 응답 코드를 따릅니다. 전화번호/비밀번호 로그인(5회 실패 시 30분 잠금), SMS 발송함 비밀번호 재설정, 기기 등록, 수취인 관리, 수취인 조회, 이체, 외부 이용기관 입금(`oob` 스코프), 정기예금, 대출을 제공합니다.
- **ATM 채널 (`/atm/v1/**`)**: 위·경도 좌표가 시딩된 국내 ATM 단말기 인터페이스로, PIN 3회 오류 시 익영업일까지 잠금, 3분 세션, 현금 출금 한도(1회 100만 원, 1일 600만 원)를 적용합니다.
- **체크카드망 채널 (`/card/v1/authorize`)**: `card` 스코프 클라이언트 자격증명으로 인증합니다. 5개 통화 고정 정수 환율(`KRW`, `USD` 1,300원, `EUR` 1,400원, `JPY` 100엔당 900원, `CNY` 200원), ISO 3166-1 alpha-2 국가 코드, 4자리 MCC, 대면(`in_person`) 결제 시 좌표를 검증하며 승인 및 거절 내역을 모두 기록합니다.

### 6. API 요청 결과 및 거절된 거래 시도 기록

- **`request.completed` 이벤트**: 서비스 리스너의 결과 기록 대상 API 요청은 라우트 템플릿, HTTP 상태, 응답 코드, 소요 시간을 담은 `request.completed` 아웃박스 이벤트를 1건 남깁니다(상태 변경 시 핸들러 트랜잭션 내부에서, 조회 및 사전 거절 시 미들웨어에서 기록). `OPTIONS`, `/healthz`, `/metrics`, `/internal/**`는 기록 대상에서 제외됩니다.
- **거절된 자금 이동 시도**: `401`, `403`, 인증 잠금, 잘못된 PIN, 잔액 부족, 한도 초과, 정지/미등록 카드, 멱등 충돌, 중복 요청 ID로 거절된 자금 이동 요청은 `TRANSACTION_REQUEST`에 거절 시도로 기록됩니다. 잔액 부족처럼 이체 요청이 멱등 키를 확보한 뒤 거절된 경우, 재요청에 같은 결과를 반환하도록 키와 응답을 보존합니다.

---

## 사기 시나리오 (A–G), 페르소나 및 정답 라벨

[`generator/src/`](generator/src)은 4가지 일반 고객 페르소나(**직장인**, **학생**, **자영업자**, **고령층**)와 사기 시나리오, 정상 유사 거래(Lookalikes)를 함께 구동합니다.

### 시나리오 매트릭스

연간(Year)은 20,000명 고객 기준 기본 증폭 계수(`20x`) 적용 시 365일 백필 목표 건수이고, 실시간(Live)은 24시간 실시간 구동 시 최소 발생 건수입니다.

| ID | 시나리오 | 생성기 동작 | 필수 Oracle 및 `bank_logs` 레코드 | 연간 (365일) | 실시간 (24시간) |
|---|---|---|---|---:|---:|
| **A** | **계정 탈취 (Account Takeover)** | 새 기기 및 해외/낯선 지역에서 로그인 실패 연속 발생; SMS 비밀번호 재설정; 로그인; 수취인 등록; 고액 이체 | `LOGIN_ATTEMPT` 실패, `PASSWORD_RESET`, `DEVICE`, `PAYEE`, `TRANSFER`; `login.failed`, `password_reset.*`, `device.new`, `payee.added`, `request.completed` | 200 | 2 |
| **B** | **보이스피싱 피해자 (Voice-Phishing Victim)** | 고령층 위주 피해자가 본인 기기로 조작; 정기예금 중도해지 또는 대출 실행; 신규 수취인(대포통장 **C**)으로 이체; 고액 ATM 출금 | `TRANSFER` (`term_close` / `loan_disburse`), **C** 계좌로의 `transfer`, `atm_cash`, `ATM_SESSION`; `atm.*` 이벤트 | 200 | 2 |
| **C** | **대포통장 (Money Mule Account)** | 신규 또는 휴면 계좌로 **B** 피해자 및 외부 송금인 자금 유입 직후 ATM 출금; 다른 대포통장과 기기 ID 또는 IP 공유 | 유입 `transfer` 및 `inbound` 행, `atm_cash` 행, `ACCOUNT_STATUS_HISTORY` (`dormant` → `active`), 공유 `DEVICE` ID | 100 계좌 | 2 |
| **D** | **구조화 분할 거래 (Structuring)** | 최소 3영업일, 최소 2개 계좌에 걸쳐 계좌별 일일 현금 입금액을 900만~999만 9,999원 사이(1,000만 원 기준 미만)로 분할 입금 | `atm_cash` 행, `DAILY_ACCOUNT_TOTAL` 현금 입금 합계 | 100 | 2 |
| **E** | **빈도 / 금액 이상 (Velocity / Amount Anomaly)** | A~D나 G 패턴 없이 단시간 이체 연속 발생 또는 고객 평소 기준을 크게 넘는 단일 이체 | `transfer` 행 | 300 | 2 |
| **F** | **시간대 / 지역 이상 (Time / Location Anomaly)** | A~D나 G 패턴 없이 페르소나가 사용하지 않는 시간대나 낯선 국내외 지역에서의 활동 | `LOGIN_ATTEMPT`, 지역 포함 `AUTH_SESSION`, `request.completed` 이벤트 | 300 | 2 |
| **G** | **해외 카드 부정 결제 (Card Misuse Abroad)** | 전후 24시간 윈도우 내 고객의 세션 및 ATM 사용은 국내에 있는 상태에서, 결제 이력이 없는 해외 가맹점에서 외화(`USD`, `EUR`, `JPY`, `CNY`)로 대면/온라인 카드 결제 발생 | `CARD_AUTHORIZATION` (승인 및 거절), `card_payment` 행, 국내 `AUTH_SESSION` / `ATM_SESSION`; `card.authorized`, `card.declined` | 200 | 2 |
| **—** | **정상 유사 거래 (Benign Lookalikes)** | 해외여행, 실제 해외여행 중 대면 카드 결제, 해외 온라인 쇼핑, 휴대폰 기기 변경, 일회성 고액 구매, 가구 내 공용 네트워크 | 금액, 시간대, 국가에서 **A**, **E**, **F**, **G**와 분포가 겹침 | 2,000 | 7 |

A–G 외에도 `saltation-gen generator-mydata`가 MyData Tier 1/2 금융 상품 사기 시나리오(**M1**: 건강보험 반복 청구, **M2**: 2인 페어링 자동차보험 청구, **M3**: 할부 개설 직후 MyData 조회, **M4**: 투자 매매·출금 및 연금 출금)를 일반 상품 활동과 함께 구동하며, 동일한 `--run-id`로 다시 실행하는 저널 기반 복구와 전송 전 `truth.labels` 기록을 지원합니다. 비정상 종료로 소유권이 남아 있다면 이전 프로세스가 종료되었는지 확인한 뒤, `_id`가 실행 ID이고 `kind`가 `generator-mydata`인 `truth.runs` 문서의 `owner` 값을 읽어 `--recover-exited-owner <OWNER>`로 전달합니다.

### 정답 라벨(Ground Truth) 분리

- **DB 계정 분리**: 생성기는 `generator` MongoDB 계정으로 `truth` 데이터베이스에 라벨과 실행 매니페스트를 기록합니다. 은행 서버의 `bank` 계정은 `bank_logs`만 접근하며, 생성기는 Oracle 접속 정보를 갖지 않습니다.
- **요청 전 저널링**: 시나리오 드라이버는 요청 전에 복구 저널과 계좌 또는 고객별 라벨을 저장합니다. 라벨의 키는 `(request_id, subject_type, subject_id)`입니다. 빠른 시작의 `run-normal`도 요청 전에 라벨을 기록합니다.
- **양방향 계좌 라벨**: **B** 피해자 계좌에서 **C** 대포통장으로 이체할 때는 동일한 `request_id` 아래 송금 계좌에 `B`, 수취 계좌에 `C` 라벨을 각각 기록합니다.

---

## 저장소 디렉토리 구조

코드는 기능별 수직 슬라이스(vertical slices)로 구성되며, 단방향 의존성 규칙(`app -> features -> shared`)을 자동 체크로 검증합니다.

```text
saltation/
├── contracts/                 # OpenAPI 3.1 명세, 로그/탐지 스키마, A2UI 카탈로그, 코드 테이블
│   ├── openapi/               # public.yaml, mydata.yaml, atm.yaml, card.yaml, admin.yaml, internal.yaml
│   ├── schemas/               # saltation.log/1 및 detect/decision/surface 스키마
│   ├── catalogs/              # A2UI v1.0 분석가 서피스 카탈로그 (analyst-v1.json)
│   └── codes/                 # 응답 코드, 은행 코드, ISO 국가 및 통화 테이블
├── bank/                      # Rust 5-크레이트 Cargo 워크스페이스 (axum, tokio, oracledb, mongodb)
│   ├── migrations/            # 번호순 Plain SQL Oracle 마이그레이션 (0001..0031)
│   ├── crates/
│   │   ├── common/            # bank-common: Oracle 풀, sql_stmt!, 인증, 텔레메트리, 타입드 CoreOps DTO
│   │   ├── core/              # bank-core: 인프로세스 LocalCoreOps, 원장, 시계/롤오버, outbox_relay, daily_close
│   │   ├── service/           # bank-service: 공개 HTTP 라우터, MyData 읽기 모델, 상품 오케스트레이션
│   │   └── saltation-ids/     # 순수 Rust ONNX RandomForest 스코어러 & FDS-IDS 상관분석
│   ├── src/                   # 단일 프로세스 `bank` 조립 바이너리 (bank-service + bank-core)
│   └── tests/                 # 계약, 세션 풀, SQL 실행 계획, Oracle 통합 테스트
├── detect/                    # Rust HTTP 탐지, 경계형 결정/LLM 게이트웨이, A2UI v1.0 및 supervisor
├── generator/                 # Rust 합성 트래픽, 사기(A-G), MyData(M1-M4) 생성기
├── loadtest/                  # Rust 이체 부하 드라이버(N-1..N-3) 및 Oracle N-5 원장 대사기
├── pipelines/                 # Classic Spark/YARN DataFrame Bronze·Silver 잡 (은행 + 보안)
├── ml/                        # 오프라인 Parquet→ONNX RandomForest 베이스라인 (fds-baseline, ids-baseline)
├── web/                       # TypeScript + React 워크스페이스 (apps/mobile, apps/admin, packages/api-client, packages/a2ui)
├── infra/                     # 컨테이너 및 런타임 설정
│   ├── compose/               # Compose 스택 (classic.yml, classic-three.yml, security.yml, detect.yml)
│   ├── kafka/                 # Kafka KRaft 토픽 및 브로커 스크립트
│   ├── hadoop/                # HDFS, YARN, Spark/Iceberg 제출 및 Ivy 설정
│   ├── cloudflare/            # Cloudflare Tunnel 및 Workers (`sal-api.js`)
│   ├── security/              # Snort 3 패시브 NIDS 설정 (`snort.lua`, `rules/local.rules`)
│   ├── oracle/                # Oracle 19c EE (19.19) ARM64 이미지 빌드, 초기화 SQL, 스모크
│   ├── mongo/                 # MongoDB 초기화 스크립트 (bank_logs, truth 분리)
│   ├── nginx/                 # 정적 SPA 서버 설정
│   ├── lab/                   # 네이티브 x86-64 VMware + Ansible 플레이북 (코어 + Classic 3노드)
│   └── observability/         # Alloy v1.10.1 (은행 + Snort 분기), Loki, Prometheus, Grafana 대시보드
├── scripts/                   # 저장소 정책, SQL 포매터(`sql_fmt.py`), 운영 검사, CI 스크립트
├── docs/                      # 참고 문서 (architecture/classic-deployment.md, dev-host.md, oci-classic-rollout.md, host-setup.md, detect-llm-evaluation.ko.md)
├── intent.md                  # 제품 베이스라인: 문제 정의, 목표, 제약 조건, 성공 기준
├── spec.md                    # 제품 베이스라인: 기능 및 비기능 요구사항 명세
├── DECISIONS.md               # 주요 제품 및 아키텍처 결정 (영문)
└── DECISIONS.ko.md            # 주요 제품 및 아키텍처 결정 (국문)
```

---

## 빠른 시작

코어 빌드·테스트 툴체인은 컨테이너 안에서 실행됩니다(`scripts/dev/ci-detect.sh`는 호스트 Cargo를 직접 호출합니다). 호스트에는 **Docker**(Compose 및 Buildx 포함), **Git**, **Bash**, **Python 3**이 필요합니다. 자세한 내용은 [`docs/dev-host.md`](docs/dev-host.md)를 참고하세요.

### 1. Oracle Database 19c EE 이미지 빌드

OTN 개발자 라이선스에 동의하고 내려받은 Oracle 19c 설치 아카이브로 로컬에서 `saltation/oracle-ee:19.19` 이미지를 빌드합니다.

```sh
ORACLE_ZIP=/path/to/LINUX.ARM64_1919000_db_home.zip infra/oracle/build.sh
infra/oracle/smoke.sh
```

### 2. Compose 스택 기동 (`local` 프로파일)

```sh
cp infra/compose/.env.example infra/compose/.env    # 플레이스홀더를 로컬 시크릿 값으로 교체
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile local up -d --build --wait
```

최초 기동 시 데이터베이스 생성에 10~20분이 걸리며, 이후 기동에서는 기존 볼륨을 재사용합니다.

호스트 루프백 바인딩(`infra/compose/compose.yml`, 선택 `detect.yml`, 로컬 dev):

| 서비스 | 호스트 루프백 주소 | 비고 |
|---|---|---|
| **모바일 웹 앱** | `http://localhost:8088` | 경량 고객용 SPA(`web/apps/mobile`); 컨테이너 `web` 이미지는 모바일만 서빙 |
| **어드민 트리아지 UI** | `http://127.0.0.1:5174` | `@saltation/admin` Vite 개발 서버(`EN/KO`, A2UI v1.0, `/detect-api` → `:3001` 프록시) |
| **Detect A2UI 서비스** | `http://127.0.0.1:3001/healthz` | 선택 `infra/compose/detect.yml` (`--profile detect`, 기본 mock 프로바이더) |
| **은행 서비스 리스너** | `http://127.0.0.1:8080/healthz` | 오픈뱅킹(`/v2.0/**`) 및 어드민(`/admin/v1/**`) API |
| **은행 서비스 메트릭** | `http://127.0.0.1:9100/metrics` | `BANK_METRICS_PUBLISH`로 설정 (기본값 `127.0.0.1:9100`) |
| **Grafana** | `http://127.0.0.1:3000` | `Saltation bank`·`Saltation security` 대시보드, Loki, Prometheus |
| **Oracle Database 19c EE** | `127.0.0.1:1521` | `ORACLE_PUBLISH`로 설정 (기본값 `127.0.0.1:1521`) |
| **MongoDB** | `127.0.0.1:27017` | `MONGO_PUBLISH`로 설정 (기본값 `127.0.0.1:27017`) |

Loki와 Prometheus는 내부 Docker 네트워크에서만 접근할 수 있습니다.

### 3. 데이터 시딩 및 생성기 실행

생성기를 실행하기 전에 Compose 환경 파일의 `SALTATION_SIM_TOKEN`과 `SALTATION_INTERNAL_TOKEN`에 서로 다른 비밀값을 설정합니다.

공유 OCI 호스트에서는 도구를 실행하기 전에 [CPU 예산 사전 점검(preflight)](docs/dev-host.md#oci-arm-resource-budget)을 먼저 확인하세요.

새 데이터베이스는 `backfill` 모드로 시작합니다. `generator` 서비스(`tools` 프로파일)로 고객과 외부 거래처를 시딩하고 시계를 `live`로 전환한 뒤 거래를 실행할 수 있습니다.

```sh
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator seed --customers 1000
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator seed-parties --counterparties 50
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator clock show
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator clock live
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator run-normal --minutes 10 --rate 5
```

---

## 검증 및 체크

새로 클론한 뒤 API와 생성기를 검증하려면 [에이전트용 테스트 가이드](docs/agent-testing.md)와 [Detect LLM 평가 보고서](docs/detect-llm-evaluation.ko.md)를 참고하세요. 로컬 `detect/` 검증은 `scripts/dev/ci-detect.sh gate`로 실행합니다(`repository.yml`에는 아직 미연결).

[repository 워크플로우](.github/workflows/repository.yml)의 검증 명령을 로컬에서 실행할 수 있습니다. `scripts/oracle_pr_route.py`가 `docs/` 하위 허용 문서 전용 변경으로 판정하면 제품 검사만 생략하며, 텍스트 정책·주석 검사·저장소 단위 테스트·Rust 경계·Oracle 공개 정책은 계속 검증합니다.

재사용 가능한 `saltation-it` 테스트 데이터베이스에 대해 개별 통합 스위트만 실행할 수도 있습니다.

```sh
scripts/dev/it-oracle.sh transfers
scripts/dev/it-oracle.sh outcomes
scripts/dev/it-oracle.sh outbox-outage
scripts/dev/it-oracle.sh e2e
```

---

## 단계별 구현 로드맵

[`spec.md` § Delivery](spec.md)의 단계별 계획에 따라 개발합니다. **Stage 1~6은 `main`에 머지 완료되었습니다.**

| 단계 | 범위 | 주요 산출물 | 상태 |
|---:|---|---|---|
| **1** | **워킹 스켈레톤 (`product-init`)** | 루트 [`intent.md`](intent.md) 및 [`spec.md`](spec.md); Compose 스택(`local` 프로파일); 코어 마이그레이션; 로그인, 잔액, 내역, 이체, 아웃박스 릴레이, 초기 모바일 플로우, 기본 생성기 | **Merged** |
| **2** | **원장 및 상품 (API 서버)** | 수취인, 수취인 조회, 한도, 외부 입금, 정기예금, 대출, 비밀번호 재설정, 기기, 시뮬레이션 시계 및 일마감 롤오버, 일마감 대사, 요청 결과 및 거절 시도 기록 | **Merged** (`#8`, `#9`) |
| **3** | **ATM 채널 (API 서버)** | `/atm/v1/**` 엔드포인트, 단말기 좌표, PIN 인증 및 잠금, 3분 세션, 현금 입출금 원장 처리 | **Merged** (`#11`) |
| **4** | **카드 채널 (API 서버)** | 체크카드 스키마 및 시딩, `card` 클라이언트 토큰, 고정 환율·MCC·가맹점 좌표를 포함한 `/card/v1/authorize` 처리 | **Merged** (`#16`, `#18`) |
| **5** | **어드민 인터페이스 (API 서버)** | 분석가 로그인(`/admin/v1/login`) 및 F-39 조회용 읽기 전용 엔드포인트 | **Merged** (`#19`) |
| **6** | **생성기 시나리오** | 페르소나, 시나리오 **A~G**, Lookalikes, 크래시 복구 저널 및 양방향 주체 라벨, 백필 시계 및 아웃박스 히스테리시스, 실행 매니페스트 | **Merged** (`#20`) |
| **—** | **드라이버 및 Oracle 튜닝** | 순수 Rust `oracledb` 드라이버 및 FIFO 세션 풀(`#13`), KST 브라우저 날짜 처리(`#12`), 테스트 속도 개선(`#14`, `#21`), Oracle SQL/인덱스 튜닝(`#15`, `#17`, `#22`) | **Merged** |
| **—** | **MyData, IDS 파이프라인 및 MLOps 단순화** | MyData Tier 1/2 도메인 및 M1–M4 생성기 시나리오(`#110`–`#121`); Snort 3 패시브 IDS + Classic Spark/YARN Bronze/Silver + `saltation-ids` ONNX 스코어러(`#135`–`#136`); 선택적 Rust 플랫폼 퇴역, `bank-core` 내부 HTTP RPC 제거 및 단일 프로세스 모듈러 모놀리스 통합, `generator`/`loadtest` MLOps 집중 축소(`#137`–`#139`) | **Merged** |
| **7** | **웹 UI** | 잔여 F-38 모바일 화면 및 전체 F-39 은행 어드민 화면; 경보 트리아지 A2UI 앱(`@saltation/admin` + `@saltation/a2ui`, EN/KO) 머지 완료(`#165`–`#168`) | **부분 완료** |
| **8** | **운영 (Operations)** | 도구 구현 완료: Cloudflare Workers(`infra/cloudflare/workers/`), 부정 테스트·보관 주기 스크립트, Grafana 대시보드, Rust `loadtest` 드라이버. 수용 검증 대기: 운영 Tunnel 배포, 상한 적용 N-1..N-3 적격 검증, 365일 백필 + 24시간 라이브 실행 | **도구 머지 완료 / 수용 대기** |
| **12** | **탐지·A2UI** | HTTP `detect/`(`saltation-ids`, 결정/LLM 게이트웨이, A2UI v1.0, 시뮬레이션 supervisor, `detect.yml`)·평가 문서(`#160`–`#164`, `#167`, `#169`–`#170`); Kafka 컨슈머·영구 경보 예정 | **부분 완료** |

---

## 개발 워크플로우

오너가 명시적으로 요청한 범위에서 작업합니다. 제품 요구사항이 바뀌면 루트의 [intent.md](intent.md)와 [spec.md](spec.md)를 갱신하고, 주요 결정은 [DECISIONS.md](DECISIONS.md)([한국어](DECISIONS.ko.md))에 기록합니다. PR에 검증 근거와 롤백 절차를 남깁니다. CI의 `summary` 통과 후 오너가 검토하고 스쿼시 머지합니다. [작업 지침](AGENTS.md)과 [리뷰 정책](REVIEW.md)을 따릅니다.

---

## 라이선스

[MIT License](LICENSE). Oracle Database 19c Enterprise Edition 설치 바이너리는 저장소에 포함되지 않으며, 개인 포트폴리오 개발 및 시연 목적의 오라클 개발자 라이선스 범위 내에서 사용됩니다.
