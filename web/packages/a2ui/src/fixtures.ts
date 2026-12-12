export const fallback = [
  { id: "root", component: "Column", children: ["status", "risk", "facts"] },
  { id: "status", component: "Badge", value: { "@path": "/decision_status" } },
  { id: "risk", component: "Metric", value: { "@path": "/attack_probability" } },
  { id: "facts", component: "EvidenceList", value: { "@path": "/aggregates" } },
];

export const overview = [
  { id: "root", component: "Column", children: ["overview", "evidence", "decision"] },
  { id: "overview", component: "Card", child: "summary" },
  { id: "summary", component: "Column", children: ["title", "metrics", "explanation"] },
  { id: "title", component: "Text", text: "Alert overview" },
  { id: "metrics", component: "Row", children: ["risk", "severity", "review", "confidence"] },
  { id: "severity", component: "Metric", value: { "@path": "/severity" } },
  { id: "review", component: "Metric", value: { "@path": "/review_probability" } },
  { id: "confidence", component: "Metric", value: { "@path": "/scenario_confidence" } },
  { id: "explanation", component: "Text", text: { "@path": "/explanation" } },
  { id: "evidence", component: "Column", children: ["evidenceTitle", "facts", "reasons"] },
  { id: "evidenceTitle", component: "Text", text: "Evidence" },
  { id: "reasons", component: "EvidenceList", value: { "@path": "/reasons" } },
  { id: "decision", component: "Column", children: ["decisionTitle", "status", "scenario", "route", "advisory"] },
  { id: "decisionTitle", component: "Text", text: "Decision" },
  { id: "scenario", component: "Badge", value: { "@path": "/scenario" } },
  { id: "route", component: "Badge", value: { "@path": "/route" } },
  { id: "advisory", component: "Badge", value: { "@path": "/advisory" } },
  ...fallback.slice(1),
];

export const model = {
  decision_status: "complete", attack_probability: 0.825, aggregates: { failed_login_ratio: 0.7 },
  severity: 0.8, review_probability: 0.9, scenario_confidence: 0.76,
  scenario: "account_takeover", route: "review", advisory: "block",
  reasons: ["failed_login_ratio"], explanation: "Failed logins contributed to the alert.",
};

export function envelope(components: unknown[] = fallback, value: unknown = model) {
  const surfaceId = "alert-1";
  return [
    { version: "1.0", createSurface: { surfaceId, catalogId: "saltation:analyst-v1" } },
    { version: "1.0", updateComponents: { surfaceId, components } },
    { version: "1.0", updateDataModel: { surfaceId, path: "/", value } },
  ] as const;
}
