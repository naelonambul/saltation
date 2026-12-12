import { Fragment } from "react";
import { MessageProcessor, type SurfaceNode } from "./processor";
import "./a2ui.css";

export interface A2uiSurfaceProps {
  envelope: unknown;
  surfaceState?: "pending" | "running" | "complete" | "fallback";
}

function label(path: string) {
  return path.charAt(1).toUpperCase() + path.slice(2).replaceAll("_", " ");
}

function tone(path: string, value: string) {
  if (path === "/scenario") return "neutral";
  if (["urgent_review", "block"].includes(value)) return "danger";
  if (["pending", "fallback", "review", "step_up"].includes(value)) return "warning";
  if (["complete", "allow"].includes(value)) return "success";
  return "neutral";
}

function renderNode(node: SurfaceNode) {
  const { id, component } = node;
  switch (component) {
    case "Column":
    case "Row":
      return <div key={id} className={component === "Column" ? "a2ui-column" : "a2ui-row"}>
        {node.children.map(renderNode)}
      </div>;
    case "Card":
      return <article key={id} className="a2ui-card">{node.children.map(renderNode)}</article>;
    case "Text":
      return node.heading ? <h3 key={id}>{node.text}</h3> : <p key={id}>{node.text}</p>;
    case "Metric": {
      const formatted = node.path === "/severity" ? node.value.toFixed(2) :
        node.value.toLocaleString("en-US", { style: "percent", maximumFractionDigits: 1 });
      return <div key={id} className="a2ui-metric">{label(node.path)} <strong>{formatted}</strong></div>;
    }
    case "Badge":
      return <span key={id} role="status" className="a2ui-badge" data-tone={tone(node.path, node.value)}>
        {label(node.path)}: {node.value}
      </span>;
    case "EvidenceList":
      if (node.path === "/aggregates") {
        return <dl key={id}>{node.value.map(([name, score]) =>
          <Fragment key={name}><dt>{name}</dt><dd>{score}</dd></Fragment>)}</dl>;
      }
      return node.value.length
        ? <ul key={id}>{node.value.map((reason, index) => <li key={index}>{reason}</li>)}</ul>
        : <p key={id}>No reasons reported.</p>;
  }
}

export function A2uiSurface({ envelope, surfaceState }: A2uiSurfaceProps) {
  const result = new MessageProcessor().process(envelope);
  if (!result.ok) return <div role="alert">Surface unavailable. {result.reason}</div>;
  return <div className="a2ui-surface" data-state={surfaceState}
    aria-busy={surfaceState === "pending" || surfaceState === "running"}>
    {renderNode(result.surface.root)}
  </div>;
}
