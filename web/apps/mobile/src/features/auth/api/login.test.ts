import { afterEach, expect, it, vi } from "vitest";

import { getToken, setToken } from "../../../shared/session";

afterEach(() => vi.unstubAllGlobals());

it("stores only a successful login's bearer token", async () => {
  const setItem = vi.fn();
  vi.stubGlobal("sessionStorage", { getItem: () => null, setItem });
  vi.stubGlobal("localStorage", { getItem: () => "device" });
  const fetch = vi.fn<typeof globalThis.fetch>();
  vi.stubGlobal("fetch", fetch);
  vi.resetModules();
  const { login } = await import("./login");
  const success = { rsp_code: "A0000", token_type: "Bearer", access_token: "a".repeat(43) };
  for (const data of [
    {},
    { ...success, rsp_code: "O0001" },
    { ...success, token_type: "Basic" },
    { ...success, access_token: "short" },
    { ...success, access_token: " ".repeat(43) },
  ]) {
    fetch.mockResolvedValueOnce(Response.json(data));
    expect((await login("010", "password")).ok).toBe(false);
  }
  fetch.mockResolvedValueOnce(Response.json(success, { status: 202 }));
  expect((await login("010", "password")).ok).toBe(false);
  expect(setItem).not.toHaveBeenCalled();

  fetch.mockResolvedValueOnce(Response.json(success));
  expect(await login("010", "password")).toEqual({ ok: true });
  expect(setItem).toHaveBeenCalledWith("saltation.token", success.access_token);
});

it.each([200, 503, "offline"] as const)("logs out locally and preserves a later session when revoke returns %s", async (status) => {
  const storage = new Map<string, string>();
  vi.stubGlobal("sessionStorage", {
    getItem: (key: string) => storage.get(key),
    setItem: (key: string, value: string) => storage.set(key, value),
    removeItem: (key: string) => storage.delete(key),
  });
  const fetch = vi.fn<typeof globalThis.fetch>();
  if (status === "offline") fetch.mockRejectedValueOnce(new TypeError("offline"));
  else fetch.mockResolvedValueOnce(Response.json({}, { status }));
  vi.stubGlobal("fetch", fetch);
  vi.resetModules();
  const { logout } = await import("./login");

  setToken("old");
  const pending = logout();
  expect(getToken()).toBeUndefined();
  setToken("new");
  await pending;

  expect(getToken()).toBe("new");
  expect(fetch).toHaveBeenCalledTimes(1);
  const request = fetch.mock.calls[0]![0] as Request;
  expect(new URL(request.url).pathname).toBe("/oauth/2.0/revoke");
  expect(request.headers.get("Authorization")).toBe("Bearer old");
  expect(request.keepalive).toBe(true);
});
