import { useEffect, useState, type FormEvent } from "react";
import { A2uiSurface, badgeLabel, type A2uiSurfaceProps, type Locale } from "@saltation/a2ui";
import { envelope, overview } from "@saltation/a2ui/fixtures";
import { type AlertSummary, fetchAlerts, fetchAlertSurface, requestSurfaceGeneration } from "./api";

const errors = new Map([
  ["Cannot reach Detect. Check the API address and connection.", "Detect에 연결할 수 없습니다. API 주소와 연결을 확인하세요."],
  ["Alert not found (404). Check the alert ID.", "알림을 찾을 수 없습니다(404). 알림 ID를 확인하세요."],
  ["Detect returned invalid JSON.", "Detect가 반환한 JSON이 올바르지 않습니다."],
  ["Enter a valid alert ID.", "올바른 알림 ID를 입력하세요."],
  ["Detect returned a missing or invalid surface state.", "화면 상태가 없거나 올바르지 않습니다."],
  ["Detect returned an invalid generation result.", "A2UI 생성 결과가 올바르지 않습니다."],
  ["Detect returned an invalid alert list.", "알림 목록이 올바르지 않습니다."],
  ["Unable to load surface.", "화면을 불러올 수 없습니다."],
]);

function errorMessage(message: string, locale: Locale) {
  if (locale === "en") return message;
  const status = message.match(/HTTP [0-9]+/)?.[0];
  return errors.get(message) ?? (status ? `Detect 요청에 실패했습니다(${status}).` : "Detect 요청에 실패했습니다.");
}

export function AlertList({ alerts, selected, disabled, select, locale = "en" }: {
  locale?: Locale;
  alerts: AlertSummary[];
  selected: string;
  disabled: boolean;
  select: (id: string) => void;
}) {
  const ko = locale === "ko";
  if (!alerts.length) return <p>{ko ? "아직 알림이 없습니다." : "No alerts yet."}</p>;
  return <ul className="alerts" aria-label={ko ? "실시간 알림" : "Live alerts"}>
    {alerts.map(alert => <li key={alert.alert_id}>
      <button disabled={disabled} aria-pressed={selected === alert.alert_id}
        onClick={() => select(alert.alert_id)}>
        <code>{alert.alert_id}</code>
        <span>{ko ? "공격 확률" : "Attack probability"} {(alert.attack_probability * 100).toFixed(1)}%</span>
        <span>{ko ? "판정" : "Decision"} {badgeLabel(alert.decision_status, locale)}</span>
        <span>{ko ? "화면" : "Surface"} {badgeLabel(alert.surface_state, locale)}</span>
      </button>
    </li>)}
  </ul>;
}

function Live({ locale }: { locale: Locale }) {
  const ko = locale === "ko";
  const [alerts, setAlerts] = useState<AlertSummary[]>();
  const [listError, setListError] = useState("");
  const [refreshing, setRefreshing] = useState(true);

  useEffect(() => {
    if (!refreshing) return;
    let active = true;
    fetchAlerts().then(items => {
      if (active) { setAlerts(items); setListError(""); }
    }).catch(cause => {
      if (active) setListError(cause.message);
    }).finally(() => {
      if (active) setRefreshing(false);
    });
    return () => { active = false; };
  }, [refreshing]);

  const [id, setId] = useState("");
  const [surface, setSurface] = useState<A2uiSurfaceProps>();
  const [progress, setProgress] = useState<"generate" | "load" | "">("");
  const [error, setError] = useState("");

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (progress) return;
    const generate = (event.nativeEvent as SubmitEvent).submitter?.id === "generate";
    void load(id.trim(), generate);
  }

  async function load(alertId: string, generate = false) {
    setId(alertId);
    setSurface(undefined);
    setError("");
    try {
      if (generate) {
        setProgress("generate");
        await requestSurfaceGeneration(alertId);
      }
      setProgress("load");
      setSurface(await fetchAlertSurface(alertId));
      if (generate) setRefreshing(true);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Unable to load surface.");
    } finally {
      setProgress("");
    }
  }

  return <>
    <button disabled={refreshing} onClick={() => {
      setListError("");
      setRefreshing(true);
    }}>{ko ? "알림 새로고침" : "Refresh alerts"}</button>
    {refreshing && <p role="status">{ko ? "알림을 불러오는 중…" : "Loading alerts…"}</p>}
    {listError && <p role="alert">{errorMessage(listError, locale)}</p>}
    {alerts && <AlertList locale={locale} alerts={alerts} selected={id} disabled={!!progress} select={load} />}
    <form onSubmit={submit}>
      <label htmlFor="alert_id">{ko ? "알림 ID" : "Alert ID"}</label>
      <input id="alert_id" name="alert_id" required disabled={!!progress} value={id}
        onChange={event => {
          setId(event.target.value);
          setSurface(undefined);
          setError("");
        }} />
      <button disabled={!!progress}>{ko ? "화면 불러오기" : "Load surface"}</button>
      <button id="generate" disabled={!!progress}>{ko ? "A2UI 생성" : "Generate surface"}</button>
    </form>
    <div role="status" aria-live="polite">
      {progress === "generate" && (ko ? "A2UI 생성을 요청하는 중…" : "Requesting generation…")}
      {progress === "load" && (ko ? "화면을 불러오는 중…" : "Loading surface…")}
      {surface?.surfaceState && <>{ko ? "화면 로드 완료" : "Surface loaded"}: {badgeLabel(surface.surfaceState, locale)}</>}
    </div>
    {error && <p role="alert">{errorMessage(error, locale)}</p>}
    {surface && <A2uiSurface {...surface} locale={locale} />}
  </>;
}

export function App({ initialPreview = "complete", initialLocale = "en" }: {
  initialPreview?: "complete" | "fallback";
  initialLocale?: Locale;
}) {
  const [locale, setLocale] = useState(initialLocale);
  const ko = locale === "ko";
  const [live, setLive] = useState(false);
  const [preview, setPreview] = useState(initialPreview);
  return <div lang={locale}>
    <header>
      <strong>Saltation</strong>
      <div role="group" aria-label={ko ? "데이터 소스" : "Data source"}>
        <button aria-pressed={!live} onClick={() => setLive(false)}>{ko ? "프리뷰" : "Preview"}</button>
        <button aria-pressed={live} onClick={() => setLive(true)}>{ko ? "라이브 Detect API" : "Live Detect API"}</button>
      </div>
      <div className="language" role="group" aria-label={ko ? "언어" : "Language"}>
        <button lang="en" aria-pressed={!ko} onClick={() => setLocale("en")}>EN</button>
        <button lang="ko" aria-pressed={ko} onClick={() => setLocale("ko")}>한국어</button>
      </div>
    </header>
    <main>
      <h1>{ko ? "알림 분류" : "Analyst triage"}</h1>
      {live ? <Live locale={locale} /> : <>
        <label>{ko ? "프리뷰 템플릿" : "Preview template"}
          <select value={preview} onChange={event =>
            setPreview(event.target.value === "fallback" ? "fallback" : "complete")}>
            <option value="complete">{ko ? "A2UI v1.0 · 20개 컴포넌트" : "A2UI v1.0 · 20 components"}</option>
            <option value="fallback">{ko ? "Rust 폴백 · 4개 컴포넌트" : "Rust fallback · 4 components"}</option>
          </select>
        </label>
        <A2uiSurface locale={locale} envelope={envelope(preview === "complete" ? overview : undefined)} surfaceState={preview} />
      </>}
    </main>
  </div>;
}
