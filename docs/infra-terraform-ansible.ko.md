# Terraform 및 Ansible 역할 안내

[English](infra-terraform-ansible.md)

이 문서는 Saltation에서 **Terraform**, **Ansible**, 컨테이너 런타임(**Docker Compose**)이 각각 어떤 책임을 나누어 맡는지 설명합니다.

## 1. 계층별 역할 분담

| 계층 | 도구 | 담당 범위 | 위치 |
|---|---|---|---|
| 클라우드 인프라 (IaC) | **Terraform** | OS 바깥의 OCI 클라우드 리소스: VCN, 서브넷, 게이트웨이, 경로 테이블, 보안 목록, 컴퓨트 인스턴스, 블록 볼륨 | `infra/terraform/oci/` |
| Linux 호스트 보안·런타임 | **Ansible** | SSH로 Linux 서버 안에 접속해 맞추는 OS 설정: 커널 보안, SSH 잠금, `nftables` 호스트 방화벽, Docker/Compose 점검 | `infra/ansible/` |
| 애플리케이션 워크로드 | **Docker Compose** (OCI) | 컨테이너 실행, 서비스 라우팅(`nginx`), 앱 수명주기 | `infra/compose/` |

> **리버스 프록시 / Ingress vs. `nftables`:** L7 프록시(`nginx` 등)는 HTTP/HTTPS 트래픽을 서비스로 라우팅합니다. Linux `nftables`는 L3/L4 호스트 방화벽(기본 입력 차단, 포트·CIDR 허용, 타임아웃 기반 IP 차단)을 담당합니다.

## 2. Terraform (`infra/terraform/oci/`)

Terraform은 현재 운영 중인 OCI Always Free Ampere A1 Flex 환경(`VM.Standard.A1.Flex`, 4 OCPU / 24 GB RAM, 부트 볼륨 50 GB, 추가 블록 볼륨 `ext_1` 150 GB, VCN, 퍼블릭/프라이빗 서브넷, 게이트웨이, 경로 테이블, 보안 목록)을 선언형 코드로 관리합니다.

### 핵심 안전장치

- **재생성 대신 `import`:** OCI Always Free A1 Flex는 용량 확보가 어렵기 때문에, 기존 실운영 리소스를 지우지 않고 로컬 상태로 `import`해 관리합니다.
- **`prevent_destroy = true`:** 관리 대상 13개 OCI 리소스 전체에 `lifecycle { prevent_destroy = true }`를 선언하고, 컴퓨트·볼륨의 ForceNew 필드와 네트워크 리소스의 표시 이름·태그에 `ignore_changes`를 적용해, 해당 보호 설정이 유지되는 동안 실수로 삭제·재생성 플랜이 실행되는 것을 막습니다.
- **Git 시크릿 분리:** 실제 OCID, 퍼블릭 IP, 사용자 지정 SSH 포트는 gitignore된 로컬 파일(`infra/terraform/oci/terraform.tfvars`, `*.tfstate*`, `infra/ansible/inventory.yml`, `~/.oci/config`)에만 보관하고, 저장소에는 예시 파일(`terraform.tfvars.example`, `inventory.example.yml`)만 추적합니다.

### 기본 명령어

```bash
cd infra/terraform/oci
cp terraform.tfvars.example terraform.tfvars   # 로컬 전용 값 입력
terraform init
terraform validate
terraform plan                                  # apply 전 0 to destroy 확인
```

## 3. Ansible (`infra/ansible/`)

Ansible은 SSH로 Linux 서버에 접속해 보안 기준과 런타임 상태를 **멱등(idempotent)**하게 맞춥니다. 같은 플레이북을 여러 번 실행해도 이미 맞춰진 항목은 그대로 두고 달라진 부분만 반영합니다.

### 롤(Role) 구성

1. **`linux_hardening`** (`infra/ansible/roles/linux_hardening/`)
   - 기본 패키지(`ca-certificates`, `curl`, `nftables`) 설치를 보장합니다.
   - `/etc/sysctl.d/90-saltation-hardening.conf`에 네트워크 보안 설정(SYN 쿠키, VPN·다중 인터페이스 호환용 `rp_filter=2`, ICMP 리다이렉트 차단, 비정상 패킷 로깅)을 적용하되, 컨테이너 네트워킹용 IP 포워딩은 그대로 유지합니다.
   - `/etc/ssh/sshd_config.d/90-saltation-hardening.conf`(`PermitRootLogin no`, `PasswordAuthentication no`, `KbdInteractiveAuthentication no`, `X11Forwarding no`, `MaxAuthTries 4`)를 배포하고, `sshd -t` 검증 실패 시 자동 롤백합니다.

2. **`nftables_firewall`** (`infra/ansible/roles/nftables_firewall/`) — *OPNsense 스타일 Linux 호스트 방화벽*
   - 전용 테이블(`destroy table inet saltation_host` / `table inet saltation_host`)만 관리하고 `/etc/nftables.conf`의 단독 전역 `flush ruleset` 줄을 제거해 기본 리로드 시 Docker의 `iptables-nft` 체인이 지워지지 않도록 합니다.
   - `input` 기본 정책은 `drop`(`output`은 `accept`)이며, 아래 트래픽만 허용합니다:
     - `lo` 및 `ct state established,related`
     - 필수 ICMP/ICMPv6 및 DHCPv4/v6 클라이언트 응답
     - 설정된 SSH 포트(`saltation_ssh_port`, 필요 시 `saltation_ssh_allowed_cidrs`로 소스 제한)
     - 선택적 VPN 인터페이스(`saltation_vpn_interfaces`, 예: `tun0`), Docker 브리지(`docker0`, `br-*`), 추가 포트(`saltation_extra_tcp_ports`)
   - 추후 `detect/` 차단 연동에 바로 쓸 수 있는 타임아웃 기반 IPv4 차단 셋(`@blocked_ipv4`, 기본 `1h`)과 속도 제한 드롭 로깅을 포함합니다.
   - `nft -c -f`로 문법을 검증하고 `saltation-host-firewall.service`로 재부팅 후에도 규칙을 유지합니다.

3. **`oci_compose`** (`infra/ansible/roles/oci_compose/`)
   - `/etc/saltation` 디렉터리와 Docker Engine 기동 상태를 확인하고 `docker compose version`으로 Compose 플러그인 설치 여부를 점검합니다(실행 중인 컨테이너는 재시작하지 않음).

### 플레이북 및 실행

- `infra/ansible/playbooks/oci.yml` — `oci_hosts`에 `linux_hardening`, `nftables_firewall`, `oci_compose`를 적용합니다.
- `infra/ansible/playbooks/linux-base.yml` — `systemd`, `nftables`(`destroy table` 지원), 비루트 SSH 접속을 갖춘 Debian/Ubuntu Linux 호스트에 `linux_hardening`, `nftables_firewall`을 적용합니다.

```bash
cd infra/ansible
cp inventory.example.yml inventory.yml          # 로컬 전용, gitignored
ANSIBLE_CONFIG=./ansible.cfg uvx --from ansible-core ansible-playbook -i inventory.yml --syntax-check playbooks/oci.yml
ANSIBLE_CONFIG=./ansible.cfg uvx --from ansible-core ansible-playbook -i inventory.yml --check --diff -K playbooks/oci.yml
```

## 4. OCI 실적용 검증 현황

- **Terraform (`infra/terraform/oci/`):** 실운영 OCI 리소스 13개를 gitignore된 로컬 상태로 `import` 완료, 읽기 전용 `terraform plan` 결과 `0 to add, 0 to change, 0 to destroy`.
- **Ansible (`infra/ansible/playbooks/oci.yml`, 2026-12-13):** OCI ARM64 호스트에 실적용 완료(`ok=20, changed=10, failed=0`). `saltation-host-firewall.service` 활성화(`nftables v1.1.6`), 키 기반 신규 SSH 재접속, 기존 Docker 컨테이너 재시작 없이 정상 유지 확인. 참고: 최초 적용 전 `--check` 드라이런에서는 유닛 파일이 아직 디스크에 없어 `systemd_service` 단계에서 중단되며, 실제 적용 시 정상 생성·기동됩니다.
- **런타임 (`bank/`·`detect/`, 2026-12-14):** OCI ARM64에 `38bff3a` Distroless `runtime-prod`(`bank` 62.3 MB, `detect` 49.2 MB)를 배포하고 `bank-core` 제거·`snort` 재연결 후 `/readyz`·`/healthz`, Kafka `security_events`(`saltation-detect`), 실시간 `gpt-6-luna`(`/v1/decisions`, `/v1/responses`)를 확인했습니다(IP 차단 비활성).
