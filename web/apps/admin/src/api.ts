import type { A2uiSurfaceProps } from "@saltation/a2ui";

const defaultBase = import.meta.env.VITE_DETECT_BASE_URL || "/detect-api";

async function request(base: string, path: string, method = "GET") {
  let response: Response;
  try {
    response = await fetch(base.replace(/\/$/, "") + path, { method });
  } catch {
    throw new Error("Cannot reach Detect. Check the API address and connection.");
  }
  if (response.status === 404 && path.startsWith("/v1/alerts/")) {
    throw new Error("Alert not found (404). Check the alert ID.");
  }
  if (response.status !== 200 && !(method === "POST" && response.status === 202)) {
    throw new Error(`Detect request failed (HTTP ${response.status}).`);
  }
  return response;
}

async function readJson(response: Response) {
  try {
    return await response.json();
  } catch {
    throw new Error("Detect returned invalid JSON.");
  }
}

function alertPath(id: string) {
  if (!id.trim() || id === "." || id === "..") throw new Error("Enter a valid alert ID.");
  return `/v1/alerts/${encodeURIComponent(id)}/surface`;
}

export async function fetchAlertSurface(alertId: string, baseUrl = defaultBase): Promise<A2uiSurfaceProps> {
  const response = await request(baseUrl, alertPath(alertId));
  const state = response.headers.get("x-saltation-surface-state");
  if (state !== "pending" && state !== "running" && state !== "complete" && state !== "fallback") {
    throw new Error("Detect returned a missing or invalid surface state.");
  }
  return { envelope: await readJson(response), surfaceState: state };
}

export async function requestSurfaceGeneration(alertId: string, baseUrl = defaultBase) {
  const response = await request(baseUrl, alertPath(alertId) + "-requests", "POST");
  const status = response.status;
  if (status === 202) return { status, state: "running" } as const;
  const result = await readJson(response);
  if ((result?.state !== "complete" && result?.state !== "fallback") || !Number.isInteger(result.revision)) {
    throw new Error("Detect returned an invalid generation result.");
  }
  return { status, state: result.state as "complete" | "fallback", revision: result.revision as number };
}

export async function fetchHealth(baseUrl = defaultBase) {
  return readJson(await request(baseUrl, "/healthz"));
}

export interface AlertSummary {
  alert_id: string;
  evidence_id: string;
  attack_probability: number;
  decision_status: string;
  route: string | null;
  surface_state: NonNullable<A2uiSurfaceProps["surfaceState"]>;
}

export async function fetchAlerts(baseUrl = defaultBase): Promise<AlertSummary[]> {
  const result = await readJson(await request(baseUrl, "/v1/alerts"));
  if (!Array.isArray(result?.alerts) || !result.alerts.every((a: AlertSummary) =>
    typeof a?.alert_id === "string" && typeof a.evidence_id === "string" &&
    typeof a.attack_probability === "number" && typeof a.decision_status === "string" &&
    (a.route === null || typeof a.route === "string") &&
    ["pending", "running", "complete", "fallback"].includes(a.surface_state))) {
    throw new Error("Detect returned an invalid alert list.");
  }
  return result.alerts;
}
