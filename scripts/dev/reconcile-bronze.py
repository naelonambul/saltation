import hashlib
import json
import sys
from pathlib import Path


def read_events(path, source):
    events = {}
    raw_hashes = {}
    rows = 0
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            if source == "kafka":
                key, delimiter, line = line.partition("\t")
                if not delimiter:
                    raise ValueError("Kafka record has no key separator")
            raw_json = line.removesuffix("\n")
            record = json.loads(raw_json)
            if source == "kafka" and key != record["event_id"]:
                raise ValueError("Kafka key disagrees with its event_id")
            if source == "bronze":
                raw_json, bronze_id = record["raw_json"], record["event_id"]
                record = json.loads(raw_json)
                if record["event_id"] != bronze_id:
                    raise ValueError("Bronze event_id disagrees with its raw payload")
            if source == "mongo" and record.pop("_id") != record["event_id"]:
                raise ValueError("MongoDB _id disagrees with its event_id")
            event_id = record["event_id"]
            canonical = json.dumps(record, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
            digest = hashlib.sha256(canonical.encode()).hexdigest()
            if event_id in events and (events[event_id] != digest or source != "kafka"):
                raise ValueError(f"{source} duplicated or altered event {event_id}")
            events[event_id] = digest
            if source != "mongo":
                raw_digest = hashlib.sha256(raw_json.encode()).hexdigest()
                if event_id in raw_hashes and raw_hashes[event_id] != raw_digest:
                    raise ValueError(f"{source} changed raw bytes for event {event_id}")
                raw_hashes[event_id] = raw_digest
            rows += 1
    return events, raw_hashes, rows


def main(directory):
    sources = {source: read_events(directory / f"{source}.jsonl", source) for source in ("mongo", "kafka", "bronze")}
    mongo, _, _ = sources["mongo"]
    if not mongo:
        raise ValueError("no events were collected")
    for source in ("kafka", "bronze"):
        actual, _, _ = sources[source]
        if actual != mongo:
            missing = mongo.keys() - actual.keys()
            extra = actual.keys() - mongo.keys()
            altered = {event for event in mongo.keys() & actual.keys() if mongo[event] != actual[event]}
            raise ValueError(f"{source}: {len(missing)} missing, {len(extra)} extra, {len(altered)} altered")
    if sources["bronze"][1] != sources["kafka"][1]:
        raise ValueError("Bronze raw JSON bytes differ from Kafka")
    print(json.dumps({"unique_events": len(mongo), "kafka_rows": sources["kafka"][2]}))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
