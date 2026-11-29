import hashlib
import json
import sys
from pathlib import Path


def read_events(path, source):
    events = {}
    rows = 0
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            if source == "kafka":
                key, delimiter, line = line.partition("\t")
                if not delimiter:
                    raise ValueError("Kafka record has no key separator")
            record = json.loads(line)
            if source == "kafka" and key != record["event_id"]:
                raise ValueError("Kafka key disagrees with its event_id")
            if source == "bronze":
                record, bronze_id = json.loads(record["raw_json"]), record["event_id"]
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
            rows += 1
    return events, rows


def main(directory):
    sources = {source: read_events(directory / f"{source}.jsonl", source) for source in ("mongo", "kafka", "bronze")}
    mongo, _ = sources["mongo"]
    if not mongo:
        raise ValueError("no events were collected")
    for source in ("kafka", "bronze"):
        actual, _ = sources[source]
        if actual != mongo:
            missing = mongo.keys() - actual.keys()
            extra = actual.keys() - mongo.keys()
            altered = {event for event in mongo.keys() & actual.keys() if mongo[event] != actual[event]}
            raise ValueError(f"{source}: {len(missing)} missing, {len(extra)} extra, {len(altered)} altered")
    print(json.dumps({"unique_events": len(mongo), "kafka_rows": sources["kafka"][1]}))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
