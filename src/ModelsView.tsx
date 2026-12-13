import { useEffect, useRef, useState } from "react";
import type { Api } from "./api";
import type { Status } from "./types";

interface Props {
  api: Api;
  status: Status;
  setupLog: string[];
  onChanged: () => void;
  say: (kind: "ok" | "error", text: string) => void;
}

export default function ModelsView({ api, status, setupLog, onChanged, say }: Props) {
  const [settingUp, setSettingUp] = useState(status.setup_running);
  const [showLog, setShowLog] = useState(false);
  const [engineLog, setEngineLog] = useState("");
  const logEnd = useRef<HTMLDivElement>(null);

  useEffect(() => setSettingUp(status.setup_running), [status.setup_running]);
  useEffect(() => logEnd.current?.scrollIntoView({ block: "end" }), [setupLog.length]);

  const run = async (action: () => Promise<void>) => {
    try {
      await action();
      onChanged();
    } catch (e) {
      say("error", String(e));
    }
  };

  const setup = () =>
    run(async () => {
      setSettingUp(true);
      try {
        await api.setupEngine();
      } catch (e) {
        setSettingUp(false);
        throw e;
      }
    });

  return (
    <div className="models">
      <section className="panel">
        <div className="panel-head">
          <div>
            <h3>Engine</h3>
            <p className="muted">
              Apple MLX through mflux, in a private Python environment inside the app's folder.
              {status.ram_gb > 0 && ` This Mac has ${status.ram_gb} GB of memory.`}
            </p>
          </div>
          <div className="panel-actions">
            <span className={status.engine_ready ? "badge ok" : "badge"}>{status.fake ? "Placeholder engine" : status.engine_ready ? "Installed" : "Not installed"}</span>
            <button className={status.engine_ready ? "ghost" : "primary"} disabled={settingUp} onClick={setup}>
              {settingUp ? "Installing…" : status.engine_ready ? "Reinstall or update" : "Set up engine"}
            </button>
          </div>
        </div>
        {!status.uv_found && (
          <p className="warn-text">
            The <code>uv</code> installer was not found. Run <code>brew install uv</code> in Terminal, then come back.
          </p>
        )}
        <p className="muted small-text">
          Installs <code>{status.mflux_spec}</code>. Ideogram 4.6 support currently lives on that community fork, not in an official mflux release. The commit is pinned, and every other package is installed at a fixed version and hash.
        </p>
        {setupLog.length > 0 && (
          <pre className="log">
            {setupLog.slice(-120).join("\n")}
            <div ref={logEnd} />
          </pre>
        )}
        <div className="row">
          <label className="check" title="Loads the text encoder only while a prompt is encoded. Slower per image, far lower peak memory. Ideogram builds only.">
            <input type="checkbox" checked={status.low_memory} onChange={(e) => run(() => api.setLowMemory(e.target.checked))} />
            Low memory mode
          </label>
          <button className="ghost small" onClick={() => run(() => api.unloadModel())}>Unload model from memory</button>
          <button
            className="ghost small"
            onClick={async () => {
              setEngineLog(await api.engineLog());
              setShowLog((v) => !v);
            }}
          >
            {showLog ? "Hide engine log" : "Show engine log"}
          </button>
        </div>
        {showLog && <pre className="log">{engineLog || "The engine has not written anything yet."}</pre>}
      </section>

      {[...new Set(status.models.map((m) => m.model))].map((model) => {
        const builds = status.models.filter((m) => m.model === model);
        return (
      <section key={model} className="model-group">
        <div>
          <h3>{model}</h3>
          <p className="muted small-text">Licensed under the {builds[0].license}. Check its terms before commercial use.</p>
        </div>
      <div className="cards">
        {builds.map((m) => {
          const active = status.active_model === m.id;
          const recommended = status.recommended_model === m.id;
          return (
            <section key={m.id} className={active ? "card active" : "card"}>
              <div className="card-head">
                <h3>{m.label}</h3>
                {recommended && <span className="badge accent">Recommended</span>}
                {active && <span className="badge ok">Active</span>}
              </div>
              <p className="muted">{m.note}</p>
              <dl>
                <dt>Download</dt><dd>{m.download_gb} GB</dd>
                <dt>Peak memory at 1K</dt><dd>{m.peak_gib} GiB</dd>
                <dt>This Mac</dt>
                <dd className={m.fits ? "" : "warn-text"}>{m.fits ? "Fits" : `Wants ${m.min_ram_gb} GB or more`}</dd>
              </dl>
              <code className="repo">{m.repo}</code>
              {m.error && <p className="warn-text">{m.error}</p>}
              {m.downloading ? (
                <div className="dl">
                  <div className="bar"><div className="bar-fill" style={{ width: `${Math.round(m.progress * 100)}%` }} /></div>
                  <span className="muted">Downloading · {Math.round(m.progress * 100)}%</span>
                </div>
              ) : m.installed ? (
                <button className="ghost" disabled={active} onClick={() => run(() => api.setActiveModel(m.id))}>
                  {active ? "In use" : "Use this build"}
                </button>
              ) : (
                <button className={recommended ? "primary" : "ghost"} disabled={!status.engine_ready} onClick={() => run(() => api.downloadModel(m.id))} title={status.engine_ready ? "" : "Set up the engine first"}>
                  Download
                </button>
              )}
            </section>
          );
        })}
      </div>
      </section>
        );
      })}
      <p className="muted small-text foot">
        Weights are stored in the Hugging Face cache (<code>~/.cache/huggingface</code>).
      </p>
    </div>
  );
}
