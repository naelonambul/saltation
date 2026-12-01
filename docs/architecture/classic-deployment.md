# Classic deployment architecture

## Shared data flow

```mermaid
flowchart LR
    bank["Rust Bank"] --> oracle["Oracle ledger and outbox"]
    oracle --> relay["Rust outbox relay"]
    relay --> mongo["MongoDB bank_logs"]
    relay --> kafka["Kafka bank_events"]
    kafka --> bronze["Bronze ingestion<br/>Spark on YARN"]
    kafka --> detect["Real-time detection<br/>Rust consumer"]
    bronze --> warehouse["HDFS<br/>Iceberg Bronze warehouse"]
    bronze --> checkpoint["HDFS<br/>Durable Kafka offset checkpoint"]
```

The relay removes an outbox row after both sinks acknowledge delivery. Bronze resumes from its durable Kafka offsets and deduplicates replay by event ID. Real-time detection consumes the stream independently. [Product specification](../../spec.md#streaming-lakehouse-and-fdsmlops-architecture-stages-912)

## ARM64 on OCI

```mermaid
flowchart TB
    subgraph oci["Single OCI ARM64 host"]
        subgraph network["Private Compose network"]
            bank["Rust Bank"] --> kafka["Single Kafka broker<br/>and KRaft controller"]

            subgraph batch["On-demand batch services"]
                submit["Spark Bronze submitter"] --> rm["YARN ResourceManager"]
                rm --> nm["YARN NodeManager<br/>Spark containers"]
                nm --> nn["HDFS NameNode"]
                nm --> dn["HDFS DataNode"]
                dn -. registers .-> nn
            end

            kafka --> nm
        end
        kafka --- kafka_volume[("Kafka volume")]
        nn --- nn_volume[("NameNode volume")]
        dn --- dn_volume[("DataNode volume<br/>Warehouse and checkpoint blocks")]
    end
```

Bank and Kafka serve the online workload. HDFS and YARN come up for batch processing and keep their state in named volumes across container restarts. The separate `classic-three.yml` overlay tests replication and service recovery on one host. [OCI Classic runbook](../oci-classic-rollout.md)

## x86-64 on VMware

```mermaid
flowchart TB
    subgraph windows["Single Windows VMware host · shared physical SATA SSD"]
        bank["saltation-bank VM<br/>Rust Bank"]

        subgraph kafka["Three Kafka VMs · three replicas"]
            direction LR
            k1["kafka-1<br/>Broker and KRaft controller<br/>Guest-local virtual disk"]
            k2["kafka-2<br/>Broker and KRaft controller<br/>Guest-local virtual disk"]
            k3["kafka-3<br/>Broker and KRaft controller<br/>Guest-local virtual disk"]
        end

        subgraph data["Three data VMs · three HDFS block replicas"]
            direction LR
            d1["data-1<br/>NameNode · ResourceManager · Spark submitter<br/>DataNode · NodeManager<br/>Guest-local virtual disk"]
            d2["data-2<br/>DataNode · NodeManager<br/>Guest-local virtual disk"]
            d3["data-3<br/>DataNode · NodeManager<br/>Guest-local virtual disk"]
        end

        bank -->|"Outbox relay publishes bank_events"| kafka
        kafka -->|"Bronze Spark containers consume bank_events"| data
    end
```

The Bank VM and the six Classic VMs share the Windows host and physical SSD. The Classic tier comprises three Kafka VMs and three HDFS/YARN VMs. [Bank VM inventory](../../infra/lab/vms.tfvars.example.json)

Each data VM pairs a DataNode with a YARN NodeManager so a Spark executor can read a replica from the same guest. `data-1` hosts both single-instance masters. The lab verified recovery from a broker or non-primary data VM outage and observed local HDFS reads during a Bronze snapshot scan. The native rollout was exercised in the lab and is pending merge. [Approved VMware rollout plan](https://github.com/naelonambul/saltation/blob/771930d/changes/x86-classic-rollout/plan.md)
