const readline = require("readline");
const password = encodeURIComponent(process.env.MONGO_GENERATOR_PASSWORD);
const truth = new Mongo(`mongodb://generator:${password}@127.0.0.1:27017/truth`).getDB("truth");
const fields = ["subject_type", "subject_id", "label", "scenario", "scenario_instance_id"];
const labelKey = (label) => JSON.stringify(fields.map((field) => label[field]));

async function read(query) {
    const run = {_id: query.run_id};
    const scope = {run_id: query.run_id};
    const request = {...scope, request_id: query.request_id};
    switch (query.action) {
        case "owner":
            return await truth.runs.findOne(run, {_id: 0, owner: 1, progress: 1});
        case "dispatch": {
            const operation = await truth.stage6_operations.findOne(request, {_id: 0, labels: 1, state: 1});
            if (!operation || operation.state !== "unconfirmed" || !operation.labels.length) return false;
            const expected = operation.labels.map(labelKey).sort();
            const actual = (await truth.labels.find(request).toArray()).map(labelKey).sort();
            return JSON.stringify(expected) === JSON.stringify(actual);
        }
        case "scenarios": {
            const manifest = await truth.runs.findOne(run, {_id: 0, provenance: 0});
            const operations = await truth.stage6_operations.find(scope, {
                _id: 0, owner: 0, run_id: 0, request_key: 0
            }).sort({episode_id: 1, name: 1}).toArray();
            const labels = await truth.labels.find(scope, {_id: 0, run_id: 0}).toArray();
            const requests = Object.fromEntries(operations.map(row => [row.request_id, row.episode_id + "/" + row.name]));
            const ids = new Set(Object.keys(requests));
            if (ids.size !== operations.length || labels.some(label => !ids.has(label.request_id))) {
                throw Error("scenario request IDs do not reconcile with truth");
            }
            return {manifest, operations, labels, requests};
        }
        case "lifecycle": {
            const manifest = await truth.runs.findOne(run, {_id: 0});
            const operations = await truth.stage6_operations.find(scope, {
                _id: 0, request_id: 1, episode_kind: 1, window: 1, state: 1, prior_to_live: 1
            }).toArray();
            const labelCount = await truth.labels.countDocuments(scope);
            return {manifest, operations, labelCount};
        }
        default:
            throw Error("unknown truth query");
    }
}

(async () => {
    await truth.runCommand({ping: 1});
    print("proof:" + JSON.stringify({ready: true}));
    const queries = readline.createInterface({input: process.stdin, crlfDelay: Infinity});
    for await (const line of queries) {
        try {
            print("proof:" + EJSON.stringify({value: await read(JSON.parse(line))}));
        } catch (_) {
            print("proof:" + JSON.stringify({error: "truth query failed"}));
        }
    }
})();
