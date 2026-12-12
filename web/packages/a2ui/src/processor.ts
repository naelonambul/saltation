type Fields = Record<string, unknown>;

export type SurfaceNode = { id: string } & (
  | { component: "Column" | "Row" | "Card"; children: SurfaceNode[] }
  | { component: "Text"; heading: boolean; text: string }
  | { component: "Metric"; path: string; value: number }
  | { component: "Badge"; path: string; value: string }
  | { component: "EvidenceList"; path: "/aggregates"; value: [string, number][] }
  | { component: "EvidenceList"; path: "/reasons"; value: string[] }
);

export type ProcessResult =
  | { ok: true; surface: { surfaceId: string; root: SurfaceNode } }
  | { ok: false; reason: string };

function object(value: unknown): value is Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function exact(value: unknown, ...keys: string[]): value is Fields {
  return object(value) && Object.keys(value).length === keys.length &&
    keys.every(key => Object.hasOwn(value, key));
}

export function resolvePointer(model: unknown, pointer: string): unknown {
  try {
    if (pointer === "") return model;
    if (!pointer.startsWith("/")) return undefined;
    for (const token of pointer.slice(1).split("/")) {
      if (/~(?![01])/.test(token)) return undefined;
      const key = token.replaceAll("~1", "/").replaceAll("~0", "~");
      if (["__proto__", "constructor", "prototype"].includes(key)) return undefined;
      if (Array.isArray(model)) {
        if (!/^(0|[1-9]\d*)$/.test(key) || !Object.hasOwn(model, key)) return undefined;
        model = model[Number(key)];
      } else {
        if (!object(model) || !Object.hasOwn(model, key)) return undefined;
        model = model[key];
      }
    }
    return model;
  } catch {
    return undefined;
  }
}

const rejections = new WeakSet<object>();

class Invalid extends Error {
  constructor(reason: string) {
    super(reason);
    rejections.add(this);
  }
}

function probability(value: unknown): value is number {
  return typeof value === "number" && value >= 0 && value <= 1;
}

function message(input: unknown, name: string, payload: string) {
  if (!exact(input, "version", name) || input.version !== "1.0") {
    throw new Invalid("Expected A2UI 1.0 " + name + ".");
  }
  const body = input[name];
  if (!exact(body, "surfaceId", payload, ...(name === "updateDataModel" ? ["path"] : []))) {
    throw new Invalid("Invalid " + name + " fields.");
  }
  return body;
}

function binding(input: unknown) {
  if (!exact(input, "@path") || typeof input["@path"] !== "string") {
    throw new Invalid("Invalid data binding.");
  }
  return input["@path"];
}

function leaf(id: string, node: Fields, data: Fields): SurfaceNode {
  const { component } = node;
  if (component === "Text" && Object.hasOwn(node, "text")) {
    const text = node.text;
    if (text === "Alert overview" || text === "Evidence" || text === "Decision") {
      return { id, component, text, heading: true };
    }
    const explanation = resolvePointer(data, "/explanation");
    if (binding(text) === "/explanation" && typeof explanation === "string") {
      return { id, component, text: explanation, heading: false };
    }
    throw new Invalid("Invalid explanation.");
  }
  if (!Object.hasOwn(node, "value")) throw new Invalid("Missing component value.");
  const path = binding(node.value);
  const value = resolvePointer(data, path);
  switch (component) {
    case "Metric":
      if (["/attack_probability", "/severity", "/review_probability", "/scenario_confidence"].includes(path) &&
          typeof value === "number" && Number.isFinite(value) &&
          (path === "/severity" || probability(value))) return { id, component, path, value };
      break;
    case "Badge":
      if (["/decision_status", "/scenario", "/route", "/advisory"].includes(path) &&
          typeof value === "string" && value.trim()) return { id, component, path, value };
      break;
    case "EvidenceList":
      if (path === "/aggregates" && object(value)) {
        const entries = Object.entries(value).map(([key, score]): [string, number] => {
          if (typeof score !== "number" || !Number.isFinite(score)) throw new Invalid("Invalid aggregate.");
          return [key, score];
        });
        return { id, component, path, value: entries };
      }
      if (path === "/reasons" && Array.isArray(value) && value.length <= 256) {
        const reasons = Array.from(value);
        if (reasons.every(reason => typeof reason === "string")) return { id, component, path, value: reasons };
      }
      break;
    default:
      throw new Invalid("Unsupported component.");
  }
  throw new Invalid("Unsupported binding or missing data.");
}

export class MessageProcessor {
  process(envelope: unknown): ProcessResult {
    try {
      if (!Array.isArray(envelope) || envelope.length !== 3) throw new Invalid("Expected three messages.");
      const { surfaceId, catalogId } = message(envelope[0], "createSurface", "catalogId");
      const update = message(envelope[1], "updateComponents", "components");
      const model = message(envelope[2], "updateDataModel", "value");
      if (typeof surfaceId !== "string" || !surfaceId || surfaceId !== update.surfaceId ||
          surfaceId !== model.surfaceId) throw new Invalid("Invalid or mismatched surface ID.");
      if (catalogId !== "saltation:analyst-v1") throw new Invalid("Unsupported catalog.");
      const data = model.value;
      if (model.path !== "/" || !object(data) ||
          !probability(resolvePointer(data, "/attack_probability"))) {
        throw new Invalid("Invalid root data model.");
      }
      const aggregates = resolvePointer(data, "/aggregates");
      if (!object(aggregates) || Object.keys(aggregates).length > 256 ||
          !Object.values(aggregates).every(Number.isFinite)) {
        throw new Invalid("Invalid aggregates.");
      }
      const nodes = update.components;
      if (!Array.isArray(nodes) || !nodes.length || nodes.length > 32) {
        throw new Invalid("Expected 1 to 32 components.");
      }
      const remaining = new Map<string, Fields>();
      for (const node of nodes) {
        if (!object(node) || !Object.hasOwn(node, "id") || !Object.hasOwn(node, "component") ||
            Object.keys(node).length !== 3 || typeof node.id !== "string" ||
            !/^[A-Za-z0-9_-]{1,64}$/.test(node.id) || remaining.has(node.id)) {
          throw new Invalid("Invalid component fields or duplicate ID.");
        }
        remaining.set(node.id, { ...node });
      }
      let status = false;
      const visit = (id: unknown, depth: number): SurfaceNode => {
        if (depth > 6) throw new Invalid("Component depth exceeds six.");
        if (typeof id !== "string") throw new Invalid("Invalid child ID.");
        const node = remaining.get(id);
        if (!node) throw new Invalid("Missing or repeated component reference.");
        remaining.delete(id);
        const { component } = node;
        if (component === "Row" || component === "Column") {
          const children = node.children;
          if (!Object.hasOwn(node, "children") || !Array.isArray(children) || children.length > 31) {
            throw new Invalid("Invalid children.");
          }
          return { id, component, children: Array.from(children, child => visit(child, depth + 1)) };
        }
        if (component === "Card" && Object.hasOwn(node, "child")) {
          return { id, component, children: [visit(node.child, depth + 1)] };
        }
        const result = leaf(id, node, data);
        if (result.component === "Badge" && result.path === "/decision_status") status = true;
        return result;
      };
      const root = visit("root", 1);
      if (remaining.size) throw new Invalid("Unreachable component.");
      if (!status) throw new Invalid("Missing decision status badge.");
      return { ok: true, surface: { surfaceId, root } };
    } catch (error) {
      return { ok: false, reason: rejections.has(error as object) ? (error as Invalid).message : "Invalid surface." };
    }
  }
}
