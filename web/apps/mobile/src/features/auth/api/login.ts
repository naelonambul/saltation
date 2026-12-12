import { bank, errorMessage } from "../../../shared/api";
import { deviceId, getToken, setToken } from "../../../shared/session";

export async function login(phone: string, password: string): Promise<{ ok: true } | { ok: false; message: string }> {
  const { data, error, response } = await bank.POST("/v2.0/ext/auth/login", {
    body: { phone, password, device_id: deviceId() },
  });
  if (
    response.status === 200 && data?.rsp_code === "A0000" && data.token_type === "Bearer" &&
    typeof data.access_token === "string" && /^[A-Za-z0-9_-]{43}$/.test(data.access_token)
  ) {
    setToken(data.access_token);
    return { ok: true };
  }
  return { ok: false, message: errorMessage(error) };
}

export async function logout(): Promise<void> {
  const token = getToken();
  setToken(undefined);
  if (!token) return;
  await bank.POST("/oauth/2.0/revoke", {
    headers: { Authorization: `Bearer ${token}` },
    keepalive: true,
  }).catch(() => undefined);
}
