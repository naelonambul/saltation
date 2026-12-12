import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { fallback, overview } from "@saltation/a2ui/fixtures";
import { App } from "./App";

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
