import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { A2uiSurface } from "./index";
import { envelope, model, overview } from "./fixtures";

it("renders the complete analyst layout in source order", () => {
  expect(overview).toHaveLength(20);
  const html = renderToStaticMarkup(<A2uiSurface envelope={envelope(overview)} surfaceState="complete" />);
  expect(html).toContain('<article class="a2ui-card">');
  expect(html).toMatch(/<h3>Alert overview<\/h3>.*a2ui-row.*82.5%.*0.80.*90%.*76%/);
  expect(html).toContain(`<p>${model.explanation}</p>`);
  expect(html).toContain("<h3>Evidence</h3><dl><dt>failed_login_ratio</dt><dd>0.7</dd></dl>");
  expect(html).toContain("<ul><li>failed_login_ratio</li></ul>");
  expect(html).toContain("<h3>Decision</h3>");
  expect(html).toContain('data-tone="success">Decision status: complete');
  expect(html).toContain('data-tone="neutral">Scenario: account_takeover');
  expect(html).toContain('data-tone="warning">Route: review');
  expect(html).toContain('data-tone="danger">Advisory: block');
});

it("renders the Rust fallback template as a valid surface", () => {
  const html = renderToStaticMarkup(<A2uiSurface envelope={envelope()} surfaceState="fallback" />);
  expect(html).toContain('data-state="fallback"');
  expect(html).toMatch(/Decision status: complete.*Attack probability.*82.5%.*<dl>/);
});

it("escapes explanations and handles empty reasons", () => {
  const data = { ...model, explanation: "<script>alert(1)</script> https://example.org", reasons: [] };
  const html = renderToStaticMarkup(<A2uiSurface envelope={envelope(overview, data)} />);
  expect(html).toContain("&lt;script&gt;alert(1)&lt;/script&gt; https://example.org");
  expect(html).not.toMatch(/<script|<a /);
  expect(html).toContain("No reasons reported.");
});

it("announces the rejection reason", () => {
  expect(renderToStaticMarkup(<A2uiSurface envelope={null} />))
    .toContain('role="alert">Surface unavailable. Expected three messages.');
});
