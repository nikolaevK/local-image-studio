import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { Api } from "./api";
import type { Generation, JobState, Status } from "./types";
import { ASPECTS, REF_TOKEN_BUDGET, TIERS, capReference, referenceTokens, sizeFor } from "./limits";
import { justify } from "./justify";

interface Props {
  api: Api;
  status: Status;
  generations: Generation[];
  jobs: JobState[];
  references: Generation[];
  setReferences: (update: (prev: Generation[]) => Generation[]) => void;
  onOpen: (g: Generation) => void;
  onImported: (g: Generation) => void;
  onFavorite: (g: Generation) => Promise<void>;
  onDismissJob: (id: string) => void;
  goToModels: () => void;
  say: (kind: "ok" | "error", text: string) => void;
  hidden: boolean;
}

// The gallery's rows aim for this height, with this gap between tiles.
const ROW_HEIGHT = 240;
const GAP = 8;
// A tile's width over its height. Every size the app makes fits these limits;
// an imported file that does not is cropped to them in its tile.
const shape = (g: Generation) => Math.min(4, Math.max(0.5, g.width / g.height));

function elapsed(job: JobState): string {
  if (!job.started_at) return "";
  const s = Math.max(0, Math.round((Date.now() - job.started_at) / 1000));
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${s % 60}s`;
}

export function JobTile({ job, onCancel, onDismiss, style }: { job: JobState; onCancel: () => void; onDismiss: () => void; style?: CSSProperties }) {
  const failed = job.status === "failed";
  // `step` is the step being computed, so the steps finished are one fewer.
  const pct = job.total > 0 ? Math.round((Math.max(0, job.step - 1) / job.total) * 100) : 0;
  const label =
    job.status === "queued" ? "Queued"
    : job.status === "loading" ? "Loading model"
    : job.status === "finishing" ? "Finishing"
    : failed ? "Failed"
    : job.step > 0 ? `Step ${job.step} of ${job.total}`
    : "Starting";
  // Keep the elapsed time moving between progress events.
  const timed = !failed && job.started_at !== null;
  const [, tick] = useState(0);
  useEffect(() => {
    if (!timed) return;
    const timer = window.setInterval(() => tick((n) => n + 1), 1000);
    return () => window.clearInterval(timer);
  }, [timed]);
  return (
    <div className={failed ? "tile job failed" : "tile job"} style={style}>
      <div className="job-body">
        <div className="job-label">{label}</div>
        {!failed && (
          <div className="bar">
            <div className={job.status === "running" ? "bar-fill" : "bar-fill indeterminate"} style={job.status === "running" ? { width: `${pct}%` } : undefined} />
          </div>
        )}
        <div className="job-prompt">{failed ? job.error : job.prompt}</div>
        <div className="job-foot">
          <span>{failed ? "" : elapsed(job)}</span>
          <button className="ghost small" onClick={failed ? onDismiss : onCancel}>
            {failed ? "Dismiss" : "Cancel"}
          </button>
        </div>
      </div>
    </div>
  );
}

export default function StudioView(p: Props) {
  const { api, status } = p;
  const [prompt, setPrompt] = useState("");
  const [aspect, setAspect] = useState(0);
  const [tier, setTier] = useState(0);
  const [count, setCount] = useState(1);
  const [seed, setSeed] = useState("");
  const [busy, setBusy] = useState(false);
  const [filter, setFilter] = useState<"all" | "favorites">("all");

  const [w, h] = sizeFor(ASPECTS[aspect].w, ASPECTS[aspect].h, TIERS[tier].base);
  const hasModel = status.active_model !== null;
  const fitsMemory = (base: number) => {
    const [tw, th] = sizeFor(ASPECTS[aspect].w, ASPECTS[aspect].h, base);
    return status.max_pixels === null || tw * th <= status.max_pixels;
  };
  const tooBig = !fitsMemory(TIERS[tier].base);
  const pending = p.jobs.filter((j) => j.kind === "generate" && j.status !== "done" && j.status !== "cancelled");
  const favorites = p.generations.filter((g) => g.favorite);
  // Images on their way come first. They are not favorites yet.
  const tiles: (JobState | Generation)[] = filter === "favorites" ? favorites : [...pending, ...p.generations];

  // The gallery is laid out for the width it has. While another view is open it
  // has none, and keeps the last.
  const wrap = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const watch = new ResizeObserver(([entry]) => {
      if (entry.contentRect.width > 0) setWidth(entry.contentRect.width);
    });
    watch.observe(wrap.current!);
    return () => watch.disconnect();
  }, []);
  const rows = justify(tiles.map((t) => ("path" in t ? shape(t) : 1)), width, ROW_HEIGHT, GAP);

  const submit = async () => {
    if (!prompt.trim() || busy || tooBig) return;
    setBusy(true);
    try {
      const withRefs = p.references.length > 0;
      await api.generate({
        prompt,
        // Output size is always the chosen one, also when references are attached.
        width: w,
        height: h,
        count,
        seed: seed.trim() ? Number(seed) : undefined,
        references: withRefs ? p.references.map((r) => r.path) : undefined,
      });
    } catch (e) {
      p.say("error", String(e));
    } finally {
      setBusy(false);
    }
  };

  const addReferences = async () => {
    try {
      const paths = await api.pickImages();
      for (const path of paths) {
        const g = await api.importImage(path);
        p.onImported(g);
        p.setReferences((prev) => (prev.length < 5 ? [...prev, g] : prev));
      }
    } catch (e) {
      p.say("error", String(e));
    }
  };

  return (
    <div className="studio" style={p.hidden ? { display: "none" } : undefined}>
      <div className="gallery-wrap" ref={wrap}>
        {!hasModel ? (
          <div className="empty">
            <div className="empty-mark">✦</div>
            <h2>Two steps to your first image</h2>
            <ol>
              <li className={status.engine_ready ? "done" : ""}>Set up the engine</li>
              <li>Download a model build that fits this Mac{status.ram_gb ? ` (${status.ram_gb} GB)` : ""}</li>
            </ol>
            <button className="primary" onClick={p.goToModels}>Open Models</button>
          </div>
        ) : p.generations.length === 0 && pending.length === 0 ? (
          <div className="empty">
            <div className="empty-mark">✦</div>
            <h2>Describe an image to begin</h2>
            <p>Results appear here. Open any result to edit it step by step.</p>
          </div>
        ) : (
          <>
            <div className="gallery-head">
              <div className="seg" role="group" aria-label="Images shown">
                <button className={filter === "all" ? "on" : ""} aria-pressed={filter === "all"} onClick={() => setFilter("all")}>
                  All <span className="count">{p.generations.length}</span>
                </button>
                <button className={filter === "favorites" ? "on" : ""} aria-pressed={filter === "favorites"} onClick={() => setFilter("favorites")}>
                  Favorites <span className="count">{favorites.length}</span>
                </button>
              </div>
            </div>
            {tiles.length === 0 ? (
              <div className="empty">
                <div className="empty-mark">★</div>
                <h2>No favorites yet</h2>
                <p>Point at an image and press its star to keep it here.</p>
                <button className="ghost" onClick={() => setFilter("all")}>Show all images</button>
              </div>
            ) : (
              <div className="gallery" style={{ gap: GAP }}>
                {rows.map((row) => (
                  <div className="gallery-row" key={row.start} style={{ height: row.height, gap: GAP }}>
                    {tiles.slice(row.start, row.end).map((t) =>
                      "path" in t ? (
                        <div key={t.id} className="tile" style={{ width: shape(t) * row.height }}>
                          <button className="tile-open" onClick={() => p.onOpen(t)} title={t.prompt}>
                            <img src={api.fileUrl(t.thumb || t.path)} alt={t.prompt} loading="lazy" />
                            <span className="tag">{t.kind === "edit" ? "Edit" : t.kind === "import" ? "Imported" : t.kind === "upscale" ? "Upscaled" : t.kind === "resize" ? "Resized" : `${t.width}×${t.height}`}</span>
                          </button>
                          <button
                            className={t.favorite ? "tile-star on" : "tile-star"}
                            aria-label="Favorite"
                            aria-pressed={t.favorite}
                            title={t.favorite ? "Remove from favorites" : "Add to favorites"}
                            onClick={() => p.onFavorite(t).catch((e) => p.say("error", String(e)))}
                          >
                            {t.favorite ? "★" : "☆"}
                          </button>
                        </div>
                      ) : (
                        <JobTile key={t.id} job={t} style={{ width: row.height }} onCancel={() => api.cancelJob(t.id)} onDismiss={() => p.onDismissJob(t.id)} />
                      ),
                    )}
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </div>

      <div className="composer">
        {p.references.length > 0 && (
          <ReferenceChips api={api} references={p.references} first={1} outputArea={w * h} meter={status.models.find((m) => m.id === status.active_model)?.family !== "qwen21"} onRemove={(r) => p.setReferences((prev) => prev.filter((x) => x.id !== r.id))} />
        )}
        <textarea
          value={prompt}
          placeholder={
            p.references.length
              ? 'Describe the image to make from these references. Call them image 1, image 2… and put any text it should show in "double quotes".'
              : 'Describe the image you want. Put any text it should show in "double quotes".'
          }
          rows={2}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) void submit();
          }}
        />
        <div className="composer-row">
          <button className="chip" onClick={addReferences} title="Add reference images (or drop files on the window)">＋ Reference</button>
          <label className="chip select">
            <select value={aspect} onChange={(e) => setAspect(Number(e.target.value))} aria-label="Aspect ratio">
              {ASPECTS.map((a, i) => <option key={a.label} value={i}>{a.label}</option>)}
            </select>
          </label>
          <div className="seg chip-seg" role="group" aria-label="Resolution">
            {TIERS.map((t, i) => (
              <button key={t.label} className={tier === i ? "on" : ""} disabled={!fitsMemory(t.base)} title={fitsMemory(t.base) ? "" : "Needs more memory than this Mac has"} onClick={() => setTier(i)}>{t.label}</button>
            ))}
          </div>
          <div className="seg chip-seg" role="group" aria-label="Number of images">
            {[1, 2, 4].map((n) => (
              <button key={n} className={count === n ? "on" : ""} onClick={() => setCount(n)}>{n}×</button>
            ))}
          </div>
          <input className="chip seed" value={seed} onChange={(e) => setSeed(e.target.value.replace(/\D/g, "").slice(0, 9))} placeholder="Seed: random" aria-label="Seed" />
          <span className={tooBig ? "warn-text size-note" : "muted size-note"}>{w}×{h}{tooBig ? " · needs more memory than this Mac has" : tier === 2 ? " · 4K is slow and memory heavy" : ""}</span>
          <div className="grow" />
          <button className="primary" disabled={!hasModel || !prompt.trim() || busy || tooBig} onClick={submit} title="⌘ Enter">
            Generate
          </button>
        </div>
      </div>
    </div>
  );
}

/**
 * Attached reference images as numbered chips, with the meter of the model's
 * token budget. `first` is the number the first chip has in a prompt: 1, or 2
 * in the editor, where the image being edited is image 1 and costs `image` tokens.
 * Only Ideogram has such a budget (`meter`): Qwen-Image-2.1 reads every
 * reference at about a megapixel, whatever its size.
 */
export function ReferenceChips(p: { api: Api; references: Generation[]; first: number; outputArea: number; meter: boolean; image?: Generation; onRemove: (g: Generation) => void }) {
  const cost = (r: Generation) => referenceTokens(...capReference(r.width, r.height, p.outputArea));
  const tokens = p.references.reduce((sum, r) => sum + cost(r), p.image ? cost(p.image) : 0);
  const overBudget = tokens > REF_TOKEN_BUDGET;
  return (
    <div className="refs">
      {p.references.map((r, i) => (
        <div className="ref" key={r.id} title={`Call this "image ${i + p.first}" in the prompt`}>
          <img src={p.api.fileUrl(r.thumb || r.path)} alt="" />
          <span className="ref-n">{i + p.first}</span>
          <button className="ref-x" onClick={() => p.onRemove(r)} aria-label="Remove reference">×</button>
        </div>
      ))}
      {p.meter && (
      <div className="ref-meter" title="The model accepts 20,480 reference tokens in total (one per 32×32 px)">
        <div className="bar thin"><div className={overBudget ? "bar-fill warn" : "bar-fill"} style={{ width: `${Math.min(100, (tokens / REF_TOKEN_BUDGET) * 100)}%` }} /></div>
        <span className={overBudget ? "warn-text" : "muted"}>
          {tokens.toLocaleString()} / {REF_TOKEN_BUDGET.toLocaleString()} reference tokens{overBudget ? " · will be scaled down to fit" : ""}
        </span>
      </div>
      )}
    </div>
  );
}
