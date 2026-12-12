import { expect, it } from "vitest";
import { MessageProcessor, resolvePointer } from "./processor";
import { envelope, fallback, model } from "./fixtures";

const processor = new MessageProcessor();
const [create, update, data] = envelope();
const [root, status, risk, facts] = fallback;

function chain(depth: number) {
  return [...Array.from({ length: depth - 1 }, (_, i) => ({
    id: i ? String(i) : "root", component: "Card", child: i === depth - 2 ? "status" : String(i + 1),
  })), status];
}

it("allows depth six", () => {
  expect(processor.process(envelope(chain(6))).ok).toBe(true);
});

it.each(Object.entries({
  version: [{ ...create, version: "0.9" }, update, data],
  order: [create, data, update],
  extra: [create, update, data, data],
  catalog: [{ ...create, createSurface: { ...create.createSurface, catalogId: "other" } }, update, data],
  surface: [create, { ...update, updateComponents: { ...update.updateComponents, surfaceId: "x" } }, data],
  path: [create, update, { ...data, updateDataModel: { ...data.updateDataModel, path: "/x" } }],
  unknown: envelope([root, status, { ...risk, component: "Link" }, facts]),
  cycle: envelope([{ ...root, children: ["status", "root"] }, status]),
  shared: envelope([{ ...root, children: ["status", "status"] }, status]),
  depth: envelope(chain(7)),
  count: envelope(Array.from({ length: 33 }, (_, i) => ({ ...status, id: i ? String(i) : "root" }))),
  unreachable: envelope([...fallback, { ...status, id: "other" }]),
  duplicate: envelope([...fallback, status]),
  missingRoot: envelope([status]),
  missingChild: envelope([root, status]),
  invalidId: envelope([{ ...root, children: ["!"] }, { ...status, id: "!" }]),
  extraField: envelope([root, status, { ...risk, url: "unsafe" }, facts]),
  wrongBinding: envelope([root, status, { ...risk, value: { "@path": "/route" } }, facts]),
  pollution: envelope([root, status, { ...risk, value: { "@path": "/__proto__" } }, facts]),
  missingStatus: envelope([root, { ...status, value: { "@path": "/route" } }, risk, facts]),
  missingData: envelope(fallback, { ...model, attack_probability: undefined }),
  invalidAggregate: envelope(fallback, { ...model, aggregates: { key: {} } }),
  malformed: [null, update, data],
}))("rejects %s", (_, input) => {
  expect(processor.process(input)).toMatchObject({ ok: false, reason: expect.any(String) });
});

it("resolves RFC 6901 escapes and own properties only", () => {
  const value = { "a/b": { "~": [false] }, "": 0 };
  expect(resolvePointer(value, "")).toBe(value);
  expect(resolvePointer(value, "/")).toBe(0);
  expect(resolvePointer(value, "/a~1b/~0/0")).toBe(false);
  expect(resolvePointer(Object.create({ inherited: true }), "/inherited")).toBeUndefined();
  for (const key of ["__proto__", "prototype", "constructor", "~2"]) {
    expect(resolvePointer({ nested: { [key]: true } }, "/nested/" + key)).toBeUndefined();
  }
});

it("rejects invalid required fields even when unbound", () => {
  for (const invalid of [{ attack_probability: 1.1 }, { aggregates: null }]) {
    expect(processor.process(envelope([{ ...status, id: "root" }], { ...model, ...invalid })).ok).toBe(false);
  }
});

it("rejects oversized evidence lists", () => {
  const data = { ...model, aggregates: Object.fromEntries(Array.from({ length: 257 }, (_, i) => [i, i])) };
  expect(processor.process(envelope(fallback, data)).ok).toBe(false);
});
