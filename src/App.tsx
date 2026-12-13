import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getApi, type Api } from "./api";
import type { Generation, JobState, Status } from "./types";
import StudioView from "./StudioView";
import Editor from "./Editor";
import ModelsView from "./ModelsView";

type View = "studio" | "models";
const ACTIVE = new Set(["queued", "loading", "running", "finishing"]);

export default function App() {
  const [api, setApi] = useState<Api | null>(null);
  const [status, setStatus] = useState<Status | null>(null);
  const [generations, setGenerations] = useState<Generation[]>([]);
  const [jobs, setJobs] = useState<JobState[]>([]);
  const [view, setView] = useState<View>("studio");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [references, setReferences] = useState<Generation[]>([]);
  // References attached to edits. They stay while the editor is open, from one
  // step of a chain to the next, and go when it closes.
  const [editReferences, setEditReferences] = useState<Generation[]>([]);
  const editing = useRef(false);
  editing.current = selectedId !== null && view !== "models";
  useEffect(() => {
    if (selectedId === null) setEditReferences([]);
  }, [selectedId]);
  const [setupLog, setSetupLog] = useState<string[]>([]);
  const [notice, setNotice] = useState<{ kind: "ok" | "error"; text: string } | null>(null);

  const say = useCallback((kind: "ok" | "error", text: string) => {
    setNotice({ kind, text });
    window.setTimeout(() => setNotice((n) => (n && n.text === text ? null : n)), 7000);
  }, []);

  const refreshStatus = useCallback(async (a: Api) => setStatus(await a.status()), []);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let stopDrop: (() => void) | undefined;
    let dead = false;
    (async () => {
      const a = await getApi();
      if (dead) return;
      setApi(a);
      const [s, j] = await Promise.all([a.status(), a.listJobs()]);
      // The whole library, a page at a time.
      const g: Generation[] = [];
      for (;;) {
        const page = await a.listGenerations(300, g.length);
        g.push(...page);
        if (page.length < 300) break;
      }
      if (dead) return;
      setStatus(s);
      setGenerations(g);
      setJobs(j);
      stop = await a.onEvent((event) => {
        switch (event.type) {
          case "job":
            setJobs((prev) => {
              const at = prev.findIndex((x) => x.id === event.job.id);
              if (at < 0) return [...prev, event.job];
              const next = prev.slice();
              next[at] = event.job;
              return next;
            });
            break;
          case "generation":
            setGenerations((prev) => (prev.some((x) => x.id === event.generation.id) ? prev : [event.generation, ...prev]));
            break;
          case "model":
            setStatus((prev) =>
              prev
                ? { ...prev, models: prev.models.map((m) => (m.id === event.id ? { ...m, installed: event.installed, downloading: event.downloading, progress: event.progress, error: event.error } : m)) }
                : prev,
            );
            if (!event.downloading) void refreshStatus(a);
            break;
          case "setup_log":
            setSetupLog((prev) => [...prev.slice(-400), event.line]);
            break;
          case "setup_done":
            say(event.ok ? "ok" : "error", event.message);
            setSetupLog((prev) => [...prev, event.ok ? "Done." : `Failed: ${event.message}`]);
            void refreshStatus(a);
            break;
        }
      });
      stopDrop = await a.onFileDrop(async (paths) => {
        for (const path of paths) {
          try {
            const g = await a.importImage(path);
            setGenerations((prev) => [g, ...prev]);
            // A dropped file goes to the composer that is on screen.
            (editing.current ? setEditReferences : setReferences)((prev) => (prev.length < 5 ? [...prev, g] : prev));
          } catch (e) {
            say("error", String(e));
          }
        }
      });
    })();
    return () => {
      dead = true;
      stop?.();
      stopDrop?.();
    };
  }, [refreshStatus, say]);

  const selected = useMemo(() => generations.find((g) => g.id === selectedId) ?? null, [generations, selectedId]);
  const activeJobs = useMemo(() => jobs.filter((j) => ACTIVE.has(j.status)), [jobs]);
  const running = activeJobs.find((j) => j.status !== "queued");
  const activeModel = status?.models.find((m) => m.id === status.active_model);

  if (!api || !status) return <div className="boot">Starting…</div>;

  const removeGeneration = async (g: Generation) => {
    await api.deleteGeneration(g.id);
    setGenerations((prev) => prev.filter((x) => x.id !== g.id).map((x) => (x.parent_id === g.id ? { ...x, parent_id: null } : x)));
    setReferences((prev) => prev.filter((x) => x.id !== g.id));
    setEditReferences((prev) => prev.filter((x) => x.id !== g.id));
    if (selectedId === g.id) setSelectedId(null);
  };

  const dismissJob = (id: string) => setJobs((prev) => prev.filter((j) => j.id !== id));

  const toggleFavorite = async (g: Generation) => {
    const favorite = !g.favorite; // read first: the browser mock changes `g` itself
    await api.setFavorite(g.id, favorite);
    setGenerations((prev) => prev.map((x) => (x.id === g.id ? { ...x, favorite } : x)));
  };

  return (
    <div className="app">
      <nav className="rail">
        <div className="logo" title="Local Studio">✦</div>
        <button className={view === "studio" ? "rail-btn on" : "rail-btn"} onClick={() => { setView("studio"); setSelectedId(null); }}>
          <span className="rail-ico">▦</span>
          Studio
        </button>
        <button className={view === "models" ? "rail-btn on" : "rail-btn"} onClick={() => setView("models")}>
          <span className="rail-ico">⬡</span>
          Models
        </button>
        <div className="rail-spacer" />
        {status.fake && <div className="fake-tag" title="Placeholder engine: images are not from the model">FAKE</div>}
      </nav>

      <main className="main">
        <header className="topbar">
          <div className="title">{view === "models" ? "Models" : selected ? "Edit" : "Create"}</div>
          <div className="topbar-right">
            {activeJobs.length > 0 && (
              <div className="queue-pill" title={running?.prompt}>
                <span className="pulse" />
                {running
                  ? running.status === "loading"
                    ? "Loading model"
                    : running.status === "finishing"
                      ? "Finishing"
                      : running.step > 0
                        ? `Step ${running.step}/${running.total}`
                        : "Starting"
                  : "Queued"}
                {activeJobs.length > 1 && <span className="queue-more">+{activeJobs.length - 1}</span>}
              </div>
            )}
            <button className="model-chip" onClick={() => setView("models")}>
              <span className={activeModel ? "dot ok" : "dot warn"} />
              {activeModel ? `${activeModel.model} · ${activeModel.label}` : "No model"}
            </button>
          </div>
        </header>

        {view === "models" ? (
          <ModelsView api={api} status={status} setupLog={setupLog} onChanged={() => refreshStatus(api)} say={say} />
        ) : selected ? (
          <Editor
            key={selected.id}
            api={api}
            generation={selected}
            generations={generations}
            jobs={jobs}
            onOpen={(g) => setSelectedId(g.id)}
            onClose={() => setSelectedId(null)}
            onDelete={removeGeneration}
            onFavorite={toggleFavorite}
            onUseAsReference={(g) => {
              setReferences((prev) => (prev.some((x) => x.id === g.id) || prev.length >= 5 ? prev : [...prev, g]));
              setSelectedId(null);
            }}
            onCreated={(g) => {
              setGenerations((prev) => [g, ...prev]);
              setSelectedId(g.id);
            }}
            onDismissJob={dismissJob}
            references={editReferences}
            setReferences={setEditReferences}
            onImported={(g) => setGenerations((prev) => [g, ...prev])}
            maxPixels={status.max_pixels}
            maxEditPixels={status.max_edit_pixels}
            referenceMeter={activeModel?.family !== "qwen21"}
            say={say}
          />
        ) : null}
        {/* Stays mounted, so a typed prompt survives a visit to an image or the Models page. */}
        <StudioView
          hidden={view === "models" || selected !== null}
          api={api}
          status={status}
          generations={generations}
          jobs={jobs}
          references={references}
          setReferences={setReferences}
          onOpen={(g) => setSelectedId(g.id)}
          onImported={(g) => setGenerations((prev) => [g, ...prev])}
          onFavorite={toggleFavorite}
          onDismissJob={dismissJob}
          goToModels={() => setView("models")}
          say={say}
        />
      </main>

      {notice && (
        <div className={`toast ${notice.kind}`} role="status" onClick={() => setNotice(null)}>
          {notice.text}
        </div>
      )}
    </div>
  );
}
