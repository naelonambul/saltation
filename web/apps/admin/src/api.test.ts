import { afterEach, expect, it, vi } from "vitest";
import { envelope } from "@saltation/a2ui/fixtures";
import { fetchAlerts, fetchAlertSurface, fetchHealth, requestSurfaceGeneration } from "./api";

afterEach(() => { vi.unstubAllGlobals(); });

function respond(response: Response) {
  const mock = vi.fn().mockResolvedValue(response);
  vi.stubGlobal("fetch", mock);
  return mock;
}

it.each(["pending", "running", "complete", "fallback"])("reads a %s surface", async state => {
  const mock = respond(Response.json(envelope(), { headers: { "x-saltation-surface-state": state } }));
  expect(await fetchAlertSurface("a/b ?")).toEqual({ envelope: envelope(), surfaceState: state });
  expect(mock).toHaveBeenCalledWith("/detect-api/v1/alerts/a%2Fb%20%3F/surface", { method: "GET" });
});

it("returns the generated revision and state", async () => {
  const mock = respond(Response.json({ state: "fallback", revision: 3 }));
  expect(await requestSurfaceGeneration("abc", "/api/")).toEqual({ status: 200, state: "fallback", revision: 3 });
  expect(mock).toHaveBeenCalledWith("/api/v1/alerts/abc/surface-requests", { method: "POST" });
});

it("accepts generation in progress without requiring a body", async () => {
  respond(new Response(null, { status: 202 }));
  expect(await requestSurfaceGeneration("abc")).toEqual({ status: 202, state: "running" });
});

it("rejects an unexpected GET 202 or missing state", async () => {
  respond(new Response(null, { status: 202 }));
  await expect(fetchAlertSurface("abc")).rejects.toThrow("HTTP 202");
  respond(Response.json(envelope()));
  await expect(fetchAlertSurface("abc")).rejects.toThrow("surface state");
});

for (const call of [fetchAlertSurface, requestSurfaceGeneration]) {
  it(`${call.name} explains missing alerts, server failures and network errors`, async () => {
    respond(new Response(null, { status: 404 }));
    await expect(call("abc")).rejects.toThrow("Alert not found (404)");
    respond(new Response(null, { status: 503 }));
    await expect(call("abc")).rejects.toThrow("HTTP 503");
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new TypeError("offline")));
    await expect(call("abc")).rejects.toThrow("Cannot reach Detect");
  });
}

it("checks Detect health", async () => {
  const mock = respond(Response.json({ status: "ok" }));
  expect(await fetchHealth()).toEqual({ status: "ok" });
  expect(mock).toHaveBeenCalledWith("/detect-api/healthz", { method: "GET" });
});

it("lists live alerts", async () => {
  const alerts = [{ alert_id: "abc", evidence_id: "e", attack_probability: 0.4,
    decision_status: "pending", route: null, surface_state: "pending" }];
  const mock = respond(Response.json({ alerts }));
  await expect(fetchAlerts("/api/")).resolves.toEqual(alerts);
  expect(mock).toHaveBeenCalledWith("/api/v1/alerts", { method: "GET" });
});

it("reports alert list failures and malformed summaries", async () => {
  respond(new Response(null, { status: 503 }));
  await expect(fetchAlerts()).rejects.toThrow("HTTP 503");
  respond(Response.json({ alerts: [{}] }));
  await expect(fetchAlerts()).rejects.toThrow("invalid alert list");
});
