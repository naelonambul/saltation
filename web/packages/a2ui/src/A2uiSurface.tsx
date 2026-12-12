import { Fragment } from "react";
import { MessageProcessor, type SurfaceNode } from "./processor";
import "./a2ui.css";

export type Locale = "en" | "ko";

const headings = new Map([
  ["Alert overview", "알림 개요"],
  ["Evidence", "증거"],
  ["Decision", "판정"],
]);

const explanations = new Map([
  ["The detector flagged anomalous activity.", "탐지기가 비정상 활동을 감지했어요."],
  ["Snort reported an alert.", "Snort 보안 경보가 보고됐어요."],
  ["Failed logins contributed to the alert.", "로그인 실패 비율이 경보에 기여했습니다."],
  ["Transaction scoring contributed to the alert.", "거래 위험 점수가 경보에 영향을 줬어요."],
]);

const labels = new Map([
  ["/attack_probability", "공격 확률"],
  ["/severity", "심각도"],
  ["/review_probability", "검토 확률"],
  ["/scenario_confidence", "시나리오 신뢰도"],
  ["/decision_status", "판정 상태"],
  ["/scenario", "시나리오"],
  ["/route", "처리 경로"],
  ["/advisory", "권고"],
]);

const badges = new Map([
  ["pending", "대기 중"],
  ["running", "생성 중"],
  ["complete", "완료"],
  ["fallback", "폴백"],
  ["observe", "관찰"],
  ["review", "검토"],
  ["urgent_review", "긴급 검토"],
  ["standalone", "단독 IDS"],
  ["allow", "허용"],
  ["step_up", "추가 인증"],
  ["block", "차단"],
  ["insufficient_evidence", "근거 부족"],
  ["other", "기타"],
  ["account_takeover", "계정 탈취"],
]);

export function badgeLabel(value: string, locale: Locale) {
  return locale === "ko" ? badges.get(value) ?? value : value;
}

export interface A2uiSurfaceProps {
  locale?: Locale;
  envelope: unknown;
  surfaceState?: "pending" | "running" | "complete" | "fallback";
}

function label(path: string, locale: Locale) {
  if (locale === "ko") return labels.get(path) ?? path;
  return path.charAt(1).toUpperCase() + path.slice(2).replaceAll("_", " ");
}

function tone(path: string, value: string) {
  if (path === "/scenario") return "neutral";
  if (["urgent_review", "block"].includes(value)) return "danger";
  if (["pending", "fallback", "review", "step_up"].includes(value)) return "warning";
  if (value === "running") return "info";
  if (["complete", "allow"].includes(value)) return "success";
  return "neutral";
}

function renderNode(node: SurfaceNode, locale: Locale) {
  const ko = locale === "ko";
  const { id, component } = node;
  switch (component) {
    case "Column":
    case "Row":
      return (
        <div key={id} className={component === "Column" ? "a2ui-column" : "a2ui-row"}>
          {node.children.map(child => renderNode(child, locale))}
        </div>
      );
    case "Card":
      return (
        <article key={id} className="a2ui-card">
          {node.children.map(child => renderNode(child, locale))}
        </article>
      );
    case "Text": {
      const translations = node.heading ? headings : explanations;
      const text = ko ? translations.get(node.text) ?? node.text : node.text;
      return node.heading ? <h3 key={id}>{text}</h3> : <p key={id}>{text}</p>;
    }
    case "Metric": {
      const formatted = node.path === "/severity"
        ? node.value.toFixed(2)
        : node.value.toLocaleString("en-US", { style: "percent", maximumFractionDigits: 1 });
      return (
        <div key={id} className="a2ui-metric">
          <span>{label(node.path, locale)}</span>
          <strong>{formatted}</strong>
        </div>
      );
    }
    case "Badge":
      return (
        <span key={id} role="status" className="a2ui-badge" data-tone={tone(node.path, node.value)}>
          {label(node.path, locale)}: {badgeLabel(node.value, locale)}
        </span>
      );
    case "EvidenceList":
      if (node.path === "/aggregates") {
        return (
          <dl key={id}>
            {node.value.map(([name, score]) => (
              <Fragment key={name}>
                <dt>{name}</dt>
                <dd>{score}</dd>
              </Fragment>
            ))}
          </dl>
        );
      }
      return node.value.length
        ? (
          <ul key={id}>
            {node.value.map((reason, index) => <li key={index}>{reason}</li>)}
          </ul>
        )
        : <p key={id}>{ko ? "보고된 사유가 없어요." : "No reasons reported."}</p>;
  }
}

export function A2uiSurface({ envelope, surfaceState, locale = "en" }: A2uiSurfaceProps) {
  const result = new MessageProcessor().process(envelope);
  const ko = locale === "ko";
  return (
    <section className="a2ui-root" lang={locale} aria-label={ko ? "분석가 화면" : "Analyst surface"}>
      <div className="a2ui-heading">
        <h2>
          {ko ? "알림 A2UI 화면" : "Alert surface"}
          {surfaceState && (
            <span className="a2ui-state-pill" aria-live="polite" data-state={surfaceState}>
              {badgeLabel(surfaceState, locale)}
            </span>
          )}
        </h2>
      </div>
      {result.ok ? (
        <div
          className="a2ui-surface"
          data-state={surfaceState}
          aria-busy={surfaceState === "pending" || surfaceState === "running"}
        >
          {renderNode(result.surface.root, locale)}
        </div>
      ) : (
        <div className="a2ui-error" role="alert">
          {ko
            ? "화면을 표시할 수 없어요. A2UI 메시지를 다시 확인해주세요."
            : `Surface unavailable. ${result.reason}`}
        </div>
      )}
    </section>
  );
}
