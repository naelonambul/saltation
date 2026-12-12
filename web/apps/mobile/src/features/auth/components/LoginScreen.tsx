import { useRef, useState } from "react";

import { Field, Notice, Screen } from "../../../shared/ui";
import { login } from "../api/login";

export function LoginScreen({ onLoggedIn }: { onLoggedIn: () => void }) {
  const [phone, setPhone] = useState("");
  const [password, setPassword] = useState("");
  const [message, setMessage] = useState<string>();
  const [busy, setBusy] = useState(false);
  const inFlight = useRef(false);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (inFlight.current || !phone || !password) return;
    inFlight.current = true;
    setBusy(true);
    setMessage(undefined);
    try {
      const result = await login(phone, password);
      if (result.ok) onLoggedIn();
      else setMessage(result.message);
    } catch {
      setMessage("서버에 연결하지 못했습니다. 잠시 후 다시 시도해 주세요.");
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  }

  return (
    <Screen title="살테이션은행">
      <form className="stack" onSubmit={submit}>
        <p className="lead">전화번호와 비밀번호로 로그인하세요.</p>
        <Field name="phone" label="전화번호" inputMode="tel" value={phone} disabled={busy} onChange={setPhone} />
        <Field name="password" label="비밀번호" type="password" value={password} disabled={busy} onChange={setPassword} />
        {message && <Notice kind="error">{message}</Notice>}
        <button className="primary" type="submit" disabled={busy || !phone || !password}>
          {busy ? "확인 중…" : "로그인"}
        </button>
      </form>
    </Screen>
  );
}
