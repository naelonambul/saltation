import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { fallback, overview } from "@saltation/a2ui/fixtures";
import { AlertList, App } from "./App";

it("opens with the full analyst preview", () => {
  expect(overview).toHaveLength(20);
  const html = renderToStaticMarkup(<App />);
  expect(html).toContain('class="a2ui-surface" data-state="complete"');
  expect(html).toMatch(/Alert overview.*82.5%.*Evidence.*failed_login_ratio.*Decision.*Advisory: block/);
});

it("renders the compact Rust preview", () => {
  expect(fallback).toHaveLength(4);
  const html = renderToStaticMarkup(<App initialPreview="fallback" />);
  expect(html).toContain('class="a2ui-surface" data-state="fallback"');
  expect(html).toMatch(/Decision status: complete.*Attack probability.*82.5%.*failed_login_ratio/);
  expect(html).not.toContain("Alert overview");
});

it("renders selectable live summaries", () => {
  const html = renderToStaticMarkup(<AlertList selected="abc" disabled={false} select={() => {}}
    alerts={[{ alert_id: "abc", evidence_id: "e", attack_probability: 0.4,
      decision_status: "complete", route: "review", surface_state: "pending" }]} />);
  expect(html).toMatch(/<ul.*<li><button aria-pressed="true".*abc.*40.0%.*Decision complete.*Surface pending/);
});

it("selects Korean for both the admin controls and preview", () => {
  const html = renderToStaticMarkup(<App initialLocale="ko" />);
  expect(html).toMatch(/<div lang="ko">.*프리뷰.*라이브 Detect API.*aria-pressed="true">한국어/);
  expect(html).toMatch(/프리뷰 템플릿.*20개 컴포넌트.*Rust 폴백 · 4개 컴포넌트/);
  expect(html).toMatch(/알림 A2UI 화면.*완료.*알림 개요.*공격 확률.*권고: 차단/);
});
