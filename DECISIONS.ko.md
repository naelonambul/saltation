# 의사결정 기록 (Decisions)

[English](DECISIONS.md)

이 문서는 퇴역한 `changes/` 패킷 아카이브를 대체해 Saltation의 Git 히스토리 전반에 걸친 주요 제품·아키텍처·운영 의사결정을 기록합니다.

## 2026-11-12 — 금융결제원 오픈뱅킹 / Oracle 19c EE 베이스라인 및 API 우선 개발 확정

Oracle Database 19c EE, Rust 은행 서버(`bank/`), 트랜잭셔널 아웃박스, 운영 저장소와 격리된 합성 생성기(`truth`)를 프로젝트 기본 축으로 확정했습니다. Stage 7 웹 UI는 API 서버 단계 완료 이후로 미루고, 체크카드 결제 및 해외 카드 부정사용(시나리오 G)을 베이스라인에 포함했습니다. [PR #1](https://github.com/naelonambul/saltation/pull/1), [PR #6](https://github.com/naelonambul/saltation/pull/6), [PR #7](https://github.com/naelonambul/saltation/pull/7)

## 2026-11-15 — 모든 API 요청 결과 및 거절된 자금이동 시도 영구 기록

자격 있는 모든 Service API 요청에 `request.completed` 이벤트를 발행하고 거절된 자금이동 시도(`TRANSACTION_REQUEST` 상태 `REJECTED`)를 저장해, 하류 FDS 파이프라인이 정상 원장 기록뿐 아니라 실패·거절된 사기 신호까지 관측할 수 있게 했습니다. [PR #9](https://github.com/naelonambul/saltation/pull/9)

## 2026-11-16 — C 기반 Oracle 드라이버를 순수 Rust `oracledb` 및 FIFO 세션 풀로 교체

컨테이너의 Oracle Instant Client 의존성을 없애기 위해 Oracle 공식 순수 Rust `oracledb` 드라이버를 채택하고, 모든 세션을 `+09:00`(KST)으로 고정하며 포화 시 제한 대기 후 `503`을 반환하는 자체 FIFO 세션 풀로 감쌌습니다. [PR #13](https://github.com/naelonambul/saltation/pull/13)

## 2026-11-16 — 공개 저장소에서 Oracle Database 측정 벤치마크 수치 제외

OTN 개발자 라이선스 준수를 위해 원시 Oracle 응답시간·지연·대기 통계를 추적 문서와 PR에서 제외하고 CI 공개 정책 검사와 `REVIEW.md`로 강제하되, 구조적 SQL/인덱스 튜닝 방법론과 진단 스크립트는 유지했습니다. [PR #15](https://github.com/naelonambul/saltation/pull/15), [PR #17](https://github.com/naelonambul/saltation/pull/17), [PR #22](https://github.com/naelonambul/saltation/pull/22), [PR #67](https://github.com/naelonambul/saltation/pull/67)

## 2026-11-21 — Docker 없는 네이티브 x86-64 VMware 멀티 VM 랩 토폴로지 추가

OCI ARM64 Docker Compose와 Terraform + Ansible(`win-vmware-lab`) 기반 네이티브 x86-64 Linux VM 간 이중 배포 동등성을 수립하고, Oracle·MongoDB·Bank·Web·Generator를 전용 게스트 VM으로 분리했습니다. [PR #29](https://github.com/naelonambul/saltation/pull/29), [PR #30](https://github.com/naelonambul/saltation/pull/30), [PR #75](https://github.com/naelonambul/saltation/pull/75)

## 2026-11-23 ~ 2026-11-28 — OCI ARM 리소스 예산, F-27a 정산 유지보수 창, 루프백 신뢰 경계 강제

OCI 4 vCPU / 24 GB RAM 호스트에서 운영 단계별 정적·런타임 cgroup 사전 점검(preflight)을 강제하고, 호스트 포트 바인딩을 루프백 전용으로 제한했으며, F-27a 자정 정산 유지보수 창과 F-32 세션 재사용을 도입했습니다. [PR #36](https://github.com/naelonambul/saltation/pull/36), [PR #58](https://github.com/naelonambul/saltation/pull/58), [PR #68](https://github.com/naelonambul/saltation/pull/68)

## 2026-11-28 — Fail-closed OpenAPI 및 이벤트 페이로드 계약 검증 도입

OpenAPI와 대조하는 생성기 계약 레지스트리와 `contracts/schemas/`의 이벤트별 JSON 스키마를 추가해, 생산자나 엔드포인트가 공개 계약에서 벗어나면 CI가 즉시 실패하도록 했습니다. [PR #70](https://github.com/naelonambul/saltation/pull/70), [PR #71](https://github.com/naelonambul/saltation/pull/71)

## 2026-11-29 — Apache Kafka, Hadoop HDFS, Iceberg, Spark on YARN(Classic 스택) 채택

순수 Rust 하류 스택(Iggy, RustFS, Lakekeeper, Sail — [PR #74](https://github.com/naelonambul/saltation/pull/74)–[PR #85](https://github.com/naelonambul/saltation/pull/85))을 프로토타이핑한 뒤, `pipelines/`와 `ml/`을 최상위 모듈로 분리하고 OCI ARM64와 x86-64 배포 모두에서 Apache Kafka(KRaft), Hadoop HDFS, Apache Iceberg, Spark on YARN을 표준 스택으로 채택했습니다. [PR #80](https://github.com/naelonambul/saltation/pull/80), [PR #87](https://github.com/naelonambul/saltation/pull/87)

## 2026-11-30 ~ 2026-12-03 — 부하 테스트 드라이버 및 합성 데이터 생성기를 Rust로 전환

N-1..N-3 부하 조건에서 Python GC로 인한 송출 누락을 없애고 생성기 실행을 단일화하기 위해 Python 부하 드라이버와 합성 생성기를 네이티브 Rust 바이너리(`saltation-loadtest`, `saltation-gen`)로 교체했습니다. [PR #88](https://github.com/naelonambul/saltation/pull/88), [PR #90](https://github.com/naelonambul/saltation/pull/90), [PR #109](https://github.com/naelonambul/saltation/pull/109)

## 2026-12-01 — OCI ARM64 기본 배포로 Classic 채택

단일 파이프라인과 운영 경로를 유지하기 위해 OCI ARM64 MLOps 기본 배포를 Classic 스택으로 확정했습니다. [PR #91](https://github.com/naelonambul/saltation/pull/91)

## 2026-12-02 ~ 2026-12-05 — 은행 인그레스 `:8080` 단일화 및 MyData Tier 1/2 스냅샷 격리·내구 복구 추가

`X-Sim-Token` / `X-Internal-Token` 분리와 ATM 단말 인증을 적용해 인그레스를 `:8080`으로 단일화했습니다. 할부·보험·적금·투자·연금 등 MyData Tier 1/2 도메인에 `SET TRANSACTION READ ONLY` 타입화 읽기 프로젝션과 일마감 안전 대기 작업 대사(reconciliation)를 추가했습니다. [PR #105](https://github.com/naelonambul/saltation/pull/105), [PR #106](https://github.com/naelonambul/saltation/pull/106), [PR #108](https://github.com/naelonambul/saltation/pull/108), [PR #112](https://github.com/naelonambul/saltation/pull/112), [PR #113](https://github.com/naelonambul/saltation/pull/113), [PR #119](https://github.com/naelonambul/saltation/pull/119), [PR #129](https://github.com/naelonambul/saltation/pull/129)

## 2026-12-04 — 멀티 크레이트 Cargo 워크스페이스로 Service/Core 경계 강제

`bank/`를 `bank-common`, `bank-core`, `bank-service`, 루트 `bank`로 분리해 `bank-service`가 `bank-core`, `rdkafka`, `mongodb`, `shared::ledger`, `outbox_relay`에 컴파일 타임 의존성을 갖지 못하도록 하고 CI `cargo tree` 게이트로 강제했습니다. [PR #117](https://github.com/naelonambul/saltation/pull/117)

## 2026-12-05 — 셀프호스티드 Oracle CI를 macOS ARM64 Mac mini 러너로 이전

라이브 OCI 스택에서 CI 부하를 격리하기 위해 Oracle 통합 테스트 및 주간 신규 DB 워크플로우를 셀프호스티드 macOS ARM64 Colima 러너로 이전하고, 신뢰 기준 커밋 기반 문서 전용 CI 라우팅은 유지했습니다. [PR #25](https://github.com/naelonambul/saltation/pull/25), [PR #93](https://github.com/naelonambul/saltation/pull/93), [PR #125](https://github.com/naelonambul/saltation/pull/125), [PR #134](https://github.com/naelonambul/saltation/pull/134)

## 2026-12-06 — 패시브 IDS 및 ONNX 스코어링 추가

Snort 3를 패시브 IDS로 두고 이벤트를 Classic Spark/YARN Bronze 및 Silver 파이프라인으로 전달하며, 학습된 모델 추론에는 Rust `saltation-ids` ONNX 스코어러를 사용합니다. 이를 통해 탐지기를 인라인에 두지 않고도 보안 데이터 경로를 확보했습니다. 현재 상태: Snort 3, Alloy, Security Silver, 오프라인 `ids-baseline` 학습은 OCI Compose에 구성되었고 `saltation-ids`는 CI로 검증되는 순수 Rust 라이브러리로 제공되며, 실시간 Kafka 컨슈머 연동(`detect/`)은 Stage 12 예정 작업으로 남아 있습니다. [PR #135](https://github.com/naelonambul/saltation/pull/135), [PR #136](https://github.com/naelonambul/saltation/pull/136)

## 2026-12-06 — 선택적 Rust 플랫폼 퇴역

이중 경로 유지 부담을 없애기 위해 Classic 배포 플랫폼만 유지하고 선택적 Rust 하류 스택을 제거했습니다. Rust `saltation-ids` 스코어러는 유지하고 CI에서 계속 검증합니다. [PR #137](https://github.com/naelonambul/saltation/pull/137)

## 2026-12-06 — 은행 서버를 모듈러 모놀리스로 통합

내부 `bank-core` HTTP RPC([PR #96](https://github.com/naelonambul/saltation/pull/96)–[PR #103](https://github.com/naelonambul/saltation/pull/103) 도입)를 인프로세스 `CoreOps` 호출로 대체했습니다. Cargo 워크스페이스의 모듈 경계는 유지하면서 내부 네트워크 경계와 프로세스 분리 운영 복잡도를 제거했습니다. [PR #138](https://github.com/naelonambul/saltation/pull/138)

## 2026-12-06 — 생성기와 부하 테스트를 MLOps 중심으로 단순화

MLOps 검증에 필요한 합성 데이터 생성과 워크로드를 중심으로 `generator`와 `loadtest`를 단순화했습니다. [PR #139](https://github.com/naelonambul/saltation/pull/139)

## 2026-12-07 — Issue #64 슬림 템플릿 워크플로우 채택

Saltation `5cfb287`에서 템플릿 `96b6d732d90970972e857e5a5405f8624a6714b7`로 업그레이드했습니다. `changes/`와 `scripts/repo.py`를 퇴역시키고 과거 패킷은 Git 히스토리에 보존합니다. 제품 요구사항은 루트 문서에, 주요 의사결정은 이 문서에, 검증 및 롤백 절차는 PR에 기록합니다. 제품 검사는 CI에서 직접 실행하며 신뢰 기준 라우팅, Oracle OTN 공개 검사, 필수 `summary` 게이트를 유지합니다. [PR #141](https://github.com/naelonambul/saltation/pull/141), [Template issue #64](https://github.com/naelonambul/sdlc-project-template-agent/issues/64)

## 2026-12-07 — 네이티브 x86-64 Classic 3노드 Kafka 및 HDFS/YARN 랩 플레이북 추가

Windows VMware 랩을 32 GB 호스트 RAM 안에 들어가는 11-VM Classic 프로파일(Kafka KRaft 브로커 3대 + HDFS/YARN 데이터 VM 3대)로 확장하고, 스토리지 영속성 및 Bronze 체크포인트·대사 검증 플레이북을 함께 제공합니다. [PR #144](https://github.com/naelonambul/saltation/pull/144)

## 2026-12-08 — `scripts/sql_fmt.py`로 Oracle DML SQL 포맷 표준화

토큰 동등성 검증이 내장된 Python 표준 라이브러리 전용 Oracle SQL 포매터·린터(`scripts/sql_fmt.py`)를 추가해 505개 DML `.sql` 파일을 좌측 키워드 거터, 수직 `AS`/`=` 정렬, `WHERE 1=1` 다중 `AND` 규칙으로 통일했으며, `oracledb`가 거부하는 끝 세미콜론을 추가하지 않도록 했습니다. [PR #145](https://github.com/naelonambul/saltation/pull/145)
