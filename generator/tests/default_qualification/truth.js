const credentials = (user, name, database, host = "127.0.0.1") =>
    new Mongo(`mongodb://${user}:${encodeURIComponent(process.env[name])}@${host}:27017/${database}`).getDB(database);

const truth = credentials("generator", "MONGO_GENERATOR_PASSWORD", "truth");
const logs = credentials("bank", "MONGO_BANK_PASSWORD", "bank_logs", process.env.QUALIFICATION_LOG_HOST);
const run = truth.runs.findOne({_id: process.env.QUALIFICATION_RUN});
const scope = {run_id: process.env.QUALIFICATION_RUN};

if (!run || !run.completed) throw Error("completion journal missing");
const labelFields = ["subject_type", "subject_id", "label", "scenario", "scenario_instance_id"];
const subjectKey = (row) => JSON.stringify([row.request_id, row.subject_type, row.subject_id]);
const labelValue = (row) => JSON.stringify(labelFields.map(field => row[field]));
const labels = new Map();
const requests = new Set();
let duplicateLabels = 0;
for (const row of truth.labels.find(scope, {_id: 0})) {
    const key = subjectKey(row);
    if (labels.has(key)) duplicateLabels++;
    labels.set(key, labelValue(row));
    requests.add(row.request_id);
    if (row.subject_type === "account") print(`account-label|${row.request_id}|${row.subject_id}|${row.label}`);
}
const types = new Map();
const start = Date.parse(run.inputs.backfill_start);
const end = Date.parse(run.inputs.backfill_end);
let badEventTimes = 0;
let malformedCardEvents = 0;
let firstRecorded = Infinity;
let lastRecorded = -Infinity;
for (const row of logs.events.find({request_id: {$type: "string"}}, {
    _id: 0, request_id: 1, event_type: 1, payload: 1, occurred_at: 1, recorded_at: 1,
})) {
    if (requests.has(row.request_id)) {
        const occurred = Date.parse(row.occurred_at);
        const recorded = Date.parse(row.recorded_at);
        if (!(occurred >= start && occurred < end && Number.isFinite(recorded))) badEventTimes++;
        firstRecorded = Math.min(firstRecorded, recorded);
        lastRecorded = Math.max(lastRecorded, recorded);
        if (["card.authorized", "card.declined"].includes(row.event_type)) {
            const card = row.payload ?? {};
            if (!card.merchant_name || !/^[0-9]{4}$/.test(card.mcc) || !/^[A-Z]{2}$/.test(card.country)
                || !["KRW", "USD", "EUR", "JPY", "CNY"].includes(card.currency) || !(Number(card.amount) > 0)
                || !["in_person", "online"].includes(card.entry_mode)
                || (card.entry_mode === "in_person" &&
                    (card.latitude == null || card.longitude == null
                    || !(Math.abs(Number(card.latitude)) <= 90 && Math.abs(Number(card.longitude)) <= 180)))) {
                malformedCardEvents++;
            }
        }
    }
    if (row.event_type === "request.completed" && row.payload?.http_status === 503) continue;
    if (!types.has(row.request_id)) types.set(row.request_id, {});
    const events = types.get(row.request_id);
    events[row.event_type] = (events[row.event_type] ?? 0) + 1;
}
const domainEvents = {
    login: "login.succeeded", bad_login: "login.failed", reset_request: "password_reset.requested",
    reset_confirm: "password_reset.completed", atm_start: "atm.session_started",
    atm_deposit: "atm.operation", atm_withdraw: "atm.operation",
};
const normalDays = {};
let missingOperationLabels = 0;
let missingOperationEvents = 0;
for (const op of truth.stage6_operations.find(scope, {
    _id: 0, episode_id: 1, state: 1, request_id: 1, labels: 1, operation: 1,
})) {
    const normal = /^normal_[^:]+:(\d{4}-\d{2}-\d{2}):/.exec(op.episode_id);
    if (normal) normalDays[normal[1]] = (normalDays[normal[1]] ?? 0) + 1;
    if (["succeeded", "declined"].includes(op.state)) {
        if (!op.labels.length || op.labels.some(row => labels.get(subjectKey(row)) !== labelValue(row))) {
            missingOperationLabels++;
        }
        if (["sms", "term_identity"].includes(op.operation)) {
            print(`internal-id|${op.request_id}`);
            continue;
        }
        const events = types.get(op.request_id) ?? {};
        const kind = op.operation === "card"
            ? (op.state === "declined" ? "card.declined" : "card.authorized")
            : domainEvents[op.operation];
        if (events["request.completed"] !== 1 || (kind && events[kind] !== 1)) missingOperationEvents++;
    }
}
for (const id of requests) print(`truth-id|${id}`);
for (const [id, events] of types) if (events["request.completed"] === 1) print(`event-id|${id}`);
if (process.env.QUALIFICATION_LOG_HOST === "relay-mongo") {
    for (const row of logs.events.find({}, {_id: 0, event_id: 1})) print(`delivered-id|${row.event_id}`);
}
print("truth-report|" + EJSON.stringify({
    summary: run.summary,
    inputs: run.inputs,
    provenance: run.provenance,
    archivedNormal: run.archived_normal ?? {},
    normalDays,
    duplicateLabels,
    missingOperationLabels,
    missingOperationEvents,
    malformedCardEvents,
    badEventTimes,
    firstRecorded,
    lastRecorded,
}));
