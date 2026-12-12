import { useEffect, useState, type FormEvent } from "react";
import { A2uiSurface, badgeLabel, type A2uiSurfaceProps, type Locale } from "@saltation/a2ui";
import { envelope, overview } from "@saltation/a2ui/fixtures";
import { type AlertSummary, fetchAlerts, fetchAlertSurface, requestSurfaceGeneration } from "./api";

const errors = new Map([
  ["Cannot reach Detect. Check the API address and connection.", "Detect에 연결하지 못했어요. API 주소와 연결 상태를 확인해주세요."],
  ["Alert not found (404). Check the alert ID.", "알림을 찾지 못했어요(404). 알림 ID를 다시 확인해주세요."],
  ["Detect returned invalid JSON.", "Detect가 보낸 JSON 형식을 읽지 못했어요."],
  ["Enter a valid alert ID.", "올바른 알림 ID를 입력해주세요."],
  ["Detect returned a missing or invalid surface state.", "화면 상태 값을 확인하지 못했어요."],
  ["Detect returned an invalid generation result.", "A2UI 생성 결과를 확인하지 못했어요."],
  ["Detect returned an invalid alert list.", "알림 목록을 불러오지 못했어요."],
  ["Unable to load surface.", "화면을 불러오지 못했어요."],
]);

function errorMessage(message: string, locale: Locale) {
  if (locale === "en") return message;
  const status = message.match(/HTTP [0-9]+/)?.[0];
  return errors.get(message) ?? (status ? `Detect 요청에 실패했어요(${status}).` : "Detect 요청에 실패했어요.");
}

function statusTone(value: string) {
  if (["urgent_review", "block"].includes(value)) return "danger";
  if (["pending", "fallback", "review", "step_up"].includes(value)) return "warning";
  if (value === "running") return "info";
  if (["complete", "allow"].includes(value)) return "success";
  return "neutral";
}

function WarningIcon() {
  return (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <circle cx="12" cy="12" r="9.25" stroke="currentColor" strokeWidth="1.75" />
      <path d="M12 8v5" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
      <circle cx="12" cy="16.25" r="1" fill="currentColor" />
    </svg>
  );
}

function ChevronRightIcon() {
  return (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <path d="M9.5 6.5L15 12l-5.5 5.5" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

export function AlertList({ alerts, selected, disabled, select, locale = "en" }: {
  locale?: Locale;
  alerts: AlertSummary[];
  selected: string;
  disabled: boolean;
  select: (id: string) => void;
}) {
  const ko = locale === "ko";
  if (!alerts.length) {
    return (
      <div className="k-empty">
        <p className="k-empty-title">{ko ? "아직 들어온 알림이 없어요." : "No alerts yet."}</p>
        <p className="k-empty-sub">
          {ko ? "새 보안 경보가 감지되면 여기에 바로 표시돼요." : "Incoming security alerts will appear here."}
        </p>
      </div>
    );
  }
  return (
    <ul className="alerts" aria-label={ko ? "실시간 알림" : "Live alerts"}>
      {alerts.map(alert => (
        <li key={alert.alert_id}>
          <button
            aria-pressed={selected === alert.alert_id}
            type="button"
            className="k-alert-row"
            disabled={disabled}
            onClick={() => select(alert.alert_id)}
          >
            <span className="k-alert-main">
              <code className="k-alert-id">{alert.alert_id}</code>
              <span className="k-alert-prob">
                {ko ? "공격 확률" : "Attack probability"} {(alert.attack_probability * 100).toFixed(1)}%
              </span>
            </span>
            <span className="k-alert-badges">
              <span className="k-badge" data-tone={statusTone(alert.decision_status)}>
                {ko ? "판정" : "Decision"} {badgeLabel(alert.decision_status, locale)}
              </span>
              <span className="k-badge" data-tone={statusTone(alert.surface_state)}>
                {ko ? "화면" : "Surface"} {badgeLabel(alert.surface_state, locale)}
              </span>
            </span>
            <span className="k-alert-chevron">
              <ChevronRightIcon />
            </span>
          </button>
        </li>
      ))}
    </ul>
  );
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

  return (
    <div className="k-stack">
      <section className="k-block" aria-label={ko ? "실시간 알림 목록" : "Live alert queue"}>
        <div className="k-block-head">
          <div className="k-block-title-group">
            <h2 className="k-h2">{ko ? "실시간 알림" : "Live alerts"}</h2>
            {alerts && (
              <span className="k-count">{ko ? `${alerts.length}건` : `${alerts.length} total`}</span>
            )}
          </div>
          <button
            type="button"
            className="k-btn k-btn-secondary k-btn-sm"
            disabled={refreshing}
            onClick={() => {
              setListError("");
              setRefreshing(true);
            }}
          >
            {ko ? "알림 새로고침" : "Refresh alerts"}
          </button>
        </div>

        {refreshing && (
          <p className="k-status-note" role="status">
            {ko ? "알림을 불러오고 있어요…" : "Loading alerts…"}
          </p>
        )}

        {listError && (
          <p className="k-error-banner" role="alert">
            <WarningIcon />
            <span>{errorMessage(listError, locale)}</span>
          </p>
        )}

        {alerts && (
          <AlertList
            locale={locale}
            alerts={alerts}
            selected={id}
            disabled={!!progress}
            select={load}
          />
        )}
      </section>

      <section className="k-block" aria-label={ko ? "알림 ID 조회" : "Alert lookup"}>
        <div className="k-block-head">
          <h2 className="k-h2">{ko ? "알림 ID로 바로 찾기" : "Inspect by alert ID"}</h2>
        </div>

        <form className="k-form" onSubmit={submit}>
          <div className="k-field">
            <label className="k-label" htmlFor="alert_id">
              {ko ? "알림 ID" : "Alert ID"}
            </label>
            <input
              id="alert_id"
              name="alert_id"
              className="k-input"
              required
              disabled={!!progress}
              placeholder={ko ? "예: alert-2026-001" : "e.g. alert-2026-001"}
              value={id}
              onChange={event => {
                setId(event.target.value);
                setSurface(undefined);
                setError("");
              }}
            />
          </div>
          <div className="k-form-actions">
            <button type="submit" className="k-btn k-btn-primary" disabled={!!progress}>
              {ko ? "화면 불러오기" : "Load surface"}
            </button>
            <button id="generate" type="submit" className="k-btn k-btn-tint" disabled={!!progress}>
              {ko ? "A2UI 생성하기" : "Generate surface"}
            </button>
          </div>
        </form>

        <div className="k-live-status" role="status" aria-live="polite">
          {progress === "generate" && (ko ? "A2UI 생성을 요청하고 있어요…" : "Requesting generation…")}
          {progress === "load" && (ko ? "화면을 불러오고 있어요…" : "Loading surface…")}
          {surface?.surfaceState && (
            <>
              {ko ? "화면을 불러왔어요" : "Surface loaded"}: {badgeLabel(surface.surfaceState, locale)}
            </>
          )}
        </div>

        {error && (
          <p className="k-error-banner" role="alert">
            <WarningIcon />
            <span>{errorMessage(error, locale)}</span>
          </p>
        )}
      </section>

      {surface && <A2uiSurface {...surface} locale={locale} />}
    </div>
  );
}

export function App({ initialPreview = "complete", initialLocale = "en" }: {
  initialPreview?: "complete" | "fallback";
  initialLocale?: Locale;
}) {
  const [locale, setLocale] = useState(initialLocale);
  const ko = locale === "ko";
  const [live, setLive] = useState(false);
  const [preview, setPreview] = useState(initialPreview);

  return (
    <div lang={locale}>
      <header className="k-topbar">
        <div className="k-topbar-inner">
          <div className="k-brand">
            <span className="k-brand-mark" aria-hidden="true" />
            <strong>Saltation</strong>
          </div>

          <div className="k-controls">
            <div className="k-seg" role="group" aria-label={ko ? "데이터 소스" : "Data source"}>
              <button
                type="button"
                className="k-seg-item"
                onClick={() => setLive(false)}
                aria-pressed={!live}
              >
                {ko ? "프리뷰" : "Preview"}
              </button>
              <button
                type="button"
                className="k-seg-item"
                onClick={() => setLive(true)}
                aria-pressed={live}
              >
                {ko ? "라이브 Detect API" : "Live Detect API"}
              </button>
            </div>

            <div className="language k-seg" role="group" aria-label={ko ? "언어" : "Language"}>
              <button
                type="button"
                className="k-seg-item"
                lang="en"
                onClick={() => setLocale("en")}
                aria-pressed={!ko}
              >
                EN
              </button>
              <button
                type="button"
                className="k-seg-item"
                lang="ko"
                onClick={() => setLocale("ko")}
                aria-pressed={ko}
              >
                한국어
              </button>
            </div>
          </div>
        </div>
      </header>

      <main className="k-main">
        <div className="k-hero">
          <p className="k-eyebrow">{ko ? "보안 알림 분류" : "Security operations"}</p>
          <h1 className="k-title">{ko ? "알림 분류" : "Analyst triage"}</h1>
          <p className="k-lead">
            {live
              ? (ko
                ? "실시간 경보를 선택해 위험도와 근거를 바로 확인해요."
                : "Select a live alert to inspect risk metrics, evidence, and decision status.")
              : (ko
                ? "A2UI 알림 화면을 템플릿별로 미리 확인해요."
                : "Preview analyst A2UI alert surfaces across complete and fallback templates.")}
          </p>
        </div>

        {live ? (
          <Live locale={locale} />
        ) : (
          <div className="k-stack">
            <section className="k-block k-template-bar">
              <label className="k-select-field">
                <span className="k-label">{ko ? "프리뷰 템플릿" : "Preview template"}</span>
                <select
                  className="k-select"
                  value={preview}
                  onChange={event =>
                    setPreview(event.target.value === "fallback" ? "fallback" : "complete")}
                >
                  <option value="complete">
                    {ko ? "A2UI v1.0 · 20개 컴포넌트" : "A2UI v1.0 · 20 components"}
                  </option>
                  <option value="fallback">
                    {ko ? "Rust 폴백 · 4개 컴포넌트" : "Rust fallback · 4 components"}
                  </option>
                </select>
              </label>
            </section>

            <A2uiSurface
              locale={locale}
              envelope={envelope(preview === "complete" ? overview : undefined)}
              surfaceState={preview}
            />
          </div>
        )}
      </main>
    </div>
  );
}
