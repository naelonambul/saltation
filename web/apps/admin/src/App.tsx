import { useState, type FormEvent } from "react";
import { A2uiSurface, type A2uiSurfaceProps } from "@saltation/a2ui";
import { envelope, overview } from "@saltation/a2ui/fixtures";
import { fetchAlertSurface, requestSurfaceGeneration } from "./api";

function Surface({ envelope, surfaceState }: A2uiSurfaceProps) {
  return <section aria-label="Analyst surface">
    <h2>Alert surface <span aria-live="polite" data-state={surfaceState}>{surfaceState}</span></h2>
    <A2uiSurface envelope={envelope} surfaceState={surfaceState} />
  </section>;
}

function Live() {
  const [id, setId] = useState("");
  const [surface, setSurface] = useState<A2uiSurfaceProps>();
  const [progress, setProgress] = useState("");
  const [error, setError] = useState("");

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (progress) return;
    const generate = (event.nativeEvent as SubmitEvent).submitter?.id === "generate";
    setSurface(undefined);
    setError("");
    try {
      if (generate) {
        setProgress("Requesting generation…");
        await requestSurfaceGeneration(id.trim());
      }
      setProgress("Loading surface…");
      setSurface(await fetchAlertSurface(id.trim()));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Unable to load surface.");
    } finally {
      setProgress("");
    }
  }

  return <>
    <form onSubmit={submit}>
      <label htmlFor="alert_id">Alert ID</label>
      <input id="alert_id" name="alert_id" required disabled={!!progress} value={id}
        onChange={event => {
          setId(event.target.value);
          setSurface(undefined);
          setError("");
        }} />
      <button disabled={!!progress}>Load surface</button>
      <button id="generate" disabled={!!progress}>Generate surface</button>
    </form>
    <div role="status" aria-live="polite">{progress || (surface && `Surface loaded: ${surface.surfaceState}`)}</div>
    {error && <p role="alert">{error}</p>}
    {surface && <Surface {...surface} />}
  </>;
}

export function App({ initialPreview = "complete" }: { initialPreview?: "complete" | "fallback" }) {
  const [live, setLive] = useState(false);
  const [preview, setPreview] = useState(initialPreview);
  return <>
    <header>
      <strong>Saltation</strong>
      <div role="group" aria-label="Data source">
        <button aria-pressed={!live} onClick={() => setLive(false)}>Preview</button>
        <button aria-pressed={live} onClick={() => setLive(true)}>Live Detect API</button>
      </div>
    </header>
    <main>
      <h1>Analyst triage</h1>
      {live ? <Live /> : <>
        <label>Preview template
          <select value={preview} onChange={event =>
            setPreview(event.target.value === "fallback" ? "fallback" : "complete")}>
            <option value="complete">A2UI v1.0 · 20 components</option>
            <option value="fallback">Rust fallback · 4 components</option>
          </select>
        </label>
        <Surface envelope={envelope(preview === "complete" ? overview : undefined)} surfaceState={preview} />
      </>}
    </main>
  </>;
}
