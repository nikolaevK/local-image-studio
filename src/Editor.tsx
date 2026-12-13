import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import type { Api } from "./api";
import type { Generation, JobState } from "./types";
import { JobTile, ReferenceChips } from "./StudioView";
import { ASPECTS, MAX_AREA, SIDE_MAX, TIERS, sameShape, sizeFor } from "./limits";

interface Props {
  api: Api;
  generation: Generation;
  generations: Generation[];
  jobs: JobState[];
  onOpen: (g: Generation) => void;
  onClose: () => void;
  onDelete: (g: Generation) => Promise<void>;
  onFavorite: (g: Generation) => Promise<void>;
  onUseAsReference: (g: Generation) => void;
  /** A new image that did not come from a job: add it to the library and open it. */
  onCreated: (g: Generation) => void;
  onDismissJob: (id: string) => void;
  /** Images attached to edits as further references: "image 2", "image 3"… The image being edited is image 1. */
  references: Generation[];
  setReferences: (update: (prev: Generation[]) => Generation[]) => void;
  /** A file brought into the library as a reference. */
  onImported: (g: Generation) => void;
  /** Largest image in pixels this Mac can draw. null: no limit. */
  maxPixels: number | null;
  /** Largest image in pixels this Mac can edit at full size. null: no limit. */
  maxEditPixels: number | null;
  /** Whether the active model has a reference token budget to show. */
  referenceMeter: boolean;
  say: (kind: "ok" | "error", text: string) => void;
}

/** What an edit applies to: the whole image, or a part selected with a box or a brush. "shape" makes a version in another shape or size instead. */
type Tool = "whole" | "box" | "brush" | "shape";

// Instructions that worked on the real model for one selected part. `|` marks
// where the cursor goes.
const PART_ACTIONS: { label: string; title: string; text: string }[] = [
  {
    label: "Change text",
    title: "Replace or correct the text in the selection. Select one sentence or a few words at a time.",
    text: 'Erase all the text in the selected area and write this exact text there instead: "|" Same font, size and colour. Keep everything else the same.',
  },
  {
    label: "Remove",
    title: "Take what is selected out of the picture. Select its shadow or reflection with it.",
    text: "Remove the object in the selected area and show the background behind it. Keep everything else the same.|",
  },
  {
    label: "Sharpen",
    title: "Redraw the selection with more detail, for a soft or upscaled part",
    text: "Redraw the selected area sharper, in high resolution, with clean edges and crisp, legible text. Keep the content, layout, text and colours exactly the same.|",
  },
];

export default function Editor(p: Props) {
  const { api, generation: g } = p;
  const [instruction, setInstruction] = useState("");
  const [tool, setTool] = useState<Tool>("whole");
  const [painted, setPainted] = useState(false);
  const paper = useRef<HTMLCanvasElement>(null);
  const drag = useRef<{ x: number; y: number } | null>(null);
  const box = useRef<HTMLTextAreaElement>(null);
  const [snapback, setSnapback] = useState(true);
  const [tries, setTries] = useState(1);
  const [busy, setBusy] = useState(false);
  const [split, setSplit] = useState(100);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [chain, setChain] = useState<Generation[]>([g]);

  // Library changes (a finished edit, a delete) can change the chain.
  const libraryKey = p.generations.length;
  useEffect(() => {
    let dead = false;
    api.lineage(g.id).then((c) => !dead && setChain(c.length ? c : [g])).catch(() => {});
    return () => {
      dead = true;
    };
  }, [api, g, libraryKey]);

  const parent = useMemo(() => p.generations.find((x) => x.id === g.parent_id) ?? null, [p.generations, g.parent_id]);
  const branches = useMemo(() => p.generations.filter((x) => x.parent_id === g.id).reverse(), [p.generations, g.id]);
  // Other edits of the image this one was made from: the other tries, for one.
  const versions = useMemo(
    () => (g.parent_id ? p.generations.filter((x) => x.parent_id === g.parent_id && x.id !== g.id).reverse() : []),
    [p.generations, g.parent_id, g.id],
  );
  const pendingOn = (id: string | null) => p.jobs.filter((j) => id !== null && j.parent_id === id && j.status !== "done" && j.status !== "cancelled");

  // A finished edit opens by itself, but only for someone who is waiting for
  // it: not over an instruction being typed or a part being selected, which
  // opening another image would throw away. It is listed at the left either way.
  const awaited = useRef(new Set<string>());
  useEffect(() => {
    const done = p.generations.filter((x) => awaited.current.delete(x.id));
    if (done.length > 0 && !instruction.trim() && !painted) p.onOpen(done[done.length - 1]);
  }, [p.generations]);

  // The selection is painted on a canvas over the image, at up to 1024 px.
  // The core scales it to the image, so the canvas need not match it.
  const paperScale = Math.min(1, 1024 / Math.max(g.width, g.height));
  const paperWidth = Math.round(g.width * paperScale);
  const paperHeight = Math.round(g.height * paperScale);
  const selecting = tool === "box" || tool === "brush";
  const shaping = tool === "shape";

  // Further references for the edit, chosen from the library or from files.
  const references = p.references.filter((r) => r.id !== g.id);
  const [picking, setPicking] = useState(false);
  const attach = (r: Generation) => p.setReferences((prev) => (prev.length < 5 && !prev.some((x) => x.id === r.id) ? [...prev, r] : prev));
  const attachFiles = async () => {
    try {
      for (const path of await api.pickImages()) {
        const imported = await api.importImage(path);
        p.onImported(imported);
        attach(imported);
      }
    } catch (e) {
      p.say("error", String(e));
    }
  };

  const choose = (next: Tool) => {
    if (next === "whole" || next === "shape") setPainted(false); // the canvas goes, and the selection with it
    setTool(next);
  };

  // Change shape. It starts on a shape other than the image's own, at the image's own size tier.
  const [aspect, setAspect] = useState(() => ASPECTS.findIndex((a) => !sameShape([g.width, g.height], [a.w, a.h])));
  const [tier, setTier] = useState(() => (g.width * g.height > 1536 * 1536 ? 1 : 0));
  const shapeSize = (base: number) => sizeFor(ASPECTS[aspect].w, ASPECTS[aspect].h, base);
  // The image's own shape at another size is resized as it is, evenly; another shape is drawn again by the model.
  const resizing = sameShape([g.width, g.height], shapeSize(TIERS[tier].base));
  const newSize = (base: number): [number, number] => {
    const [w, h] = shapeSize(base);
    const scale = Math.max(w, h) / Math.max(g.width, g.height);
    return resizing ? [Math.round(g.width * scale), Math.round(g.height * scale)] : [w, h];
  };
  const [newW, newH] = newSize(TIERS[tier].base);
  const sameSize = newW === g.width && newH === g.height;
  const fitsMemory = (base: number) => {
    const [w, h] = newSize(base);
    return resizing || p.maxPixels === null || w * h <= p.maxPixels;
  };
  const tooBig = !fitsMemory(TIERS[tier].base);

  // Where on the canvas a pointer is, whatever size the image is shown at.
  const at = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const canvas = e.currentTarget;
    const shown = canvas.getBoundingClientRect();
    const fit = Math.min(shown.width / canvas.width, shown.height / canvas.height);
    return {
      x: (e.clientX - shown.left - (shown.width - canvas.width * fit) / 2) / fit,
      y: (e.clientY - shown.top - (shown.height - canvas.height * fit) / 2) / fit,
    };
  };

  const paint = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const ctx = e.currentTarget.getContext("2d");
    const from = drag.current;
    if (!ctx || !from) return;
    const to = at(e);
    ctx.fillStyle = ctx.strokeStyle = "#c8ff4d";
    if (tool === "box") {
      // A new box replaces the selection.
      ctx.clearRect(0, 0, paperWidth, paperHeight);
      ctx.fillRect(Math.min(from.x, to.x), Math.min(from.y, to.y), Math.abs(to.x - from.x), Math.abs(to.y - from.y));
      setPainted(Math.abs(to.x - from.x) >= 2 && Math.abs(to.y - from.y) >= 2);
    } else {
      // Brush strokes add to it.
      ctx.lineWidth = Math.max(paperWidth, paperHeight) / 28;
      ctx.lineCap = ctx.lineJoin = "round";
      ctx.beginPath();
      ctx.moveTo(from.x, from.y);
      ctx.lineTo(to.x, to.y);
      ctx.stroke();
      drag.current = to;
      setPainted(true);
    }
  };

  const selection = () =>
    new Promise<number[] | undefined>((resolve) => {
      const canvas = paper.current;
      if (!selecting || !canvas) return resolve(undefined);
      canvas.toBlob((blob) => {
        if (!blob) return resolve(undefined);
        void blob.arrayBuffer().then((bytes) => resolve(Array.from(new Uint8Array(bytes))));
      }, "image/png");
    });

  const fillIn = (text: string) => {
    const cursor = text.indexOf("|");
    setInstruction(text.replace("|", ""));
    requestAnimationFrame(() => {
      box.current?.focus();
      box.current?.setSelectionRange(cursor, cursor);
    });
  };

  const apply = async () => {
    if (!instruction.trim() || busy) return;
    if (selecting && !painted) return p.say("error", "Select the part to change first: drag over it on the image.");
    setBusy(true);
    try {
      const jobs = await api.generate({
        prompt: instruction,
        parent_id: g.id,
        references: references.length > 0 ? references.map((r) => r.path) : undefined,
        snapback,
        count: tries,
        selection: await selection(),
      });
      jobs.forEach((j) => awaited.current.add(j.id));
      setInstruction("");
    } catch (e) {
      p.say("error", String(e));
    } finally {
      setBusy(false);
    }
  };

  const reshape = async () => {
    setBusy(true);
    try {
      const made = await api.reshape(g.id, [ASPECTS[aspect].w, ASPECTS[aspect].h], TIERS[tier].base, tries);
      if (made.type === "resized") p.onCreated(made.generation);
      else made.jobs.forEach((j) => awaited.current.add(j.id));
    } catch (e) {
      p.say("error", String(e));
    } finally {
      setBusy(false);
    }
  };

  const upscale = async () => {
    setBusy(true);
    try {
      p.onCreated(await api.upscale(g.id));
    } catch (e) {
      p.say("error", String(e));
    } finally {
      setBusy(false);
    }
  };
  // The model draws text badly below a certain size in pixels; twice the pixels give it room.
  const canUpscale = Math.max(g.width, g.height) * 2 <= SIDE_MAX && g.width * g.height * 4 <= MAX_AREA;

  const showCompare = parent !== null && parent.width === g.width && parent.height === g.height;

  return (
    <div className="editor">
      <aside className="history">
        <button className="ghost back" onClick={p.onClose}>← Library</button>
        <div className="side-label">Edit chain</div>
        {chain.map((step, i) => (
          <button key={step.id} className={step.id === g.id ? "step on" : "step"} onClick={() => p.onOpen(step)} title={step.prompt}>
            <img src={api.fileUrl(step.thumb || step.path)} alt="" />
            <span>{i === 0 ? (step.kind === "import" ? "Imported" : "Original") : step.kind === "upscale" ? "Upscaled 2×" : step.kind === "resize" ? "Resized" : `Edit ${i}`}</span>
          </button>
        ))}
        {[
          { label: "Other versions", of: g.parent_id, images: versions },
          { label: "Edits from here", of: g.id, images: branches },
        ].map((list) => {
          const jobs = pendingOn(list.of);
          return (
            <Fragment key={list.label}>
              {list.images.length + jobs.length > 0 && <div className="side-label">{list.label}</div>}
              {list.images.map((b) => (
                <button key={b.id} className="step" onClick={() => p.onOpen(b)} title={b.prompt}>
                  <img src={api.fileUrl(b.thumb || b.path)} alt="" />
                  <span>{b.prompt}</span>
                </button>
              ))}
              {jobs.map((job) => (
                <JobTile key={job.id} job={job} onCancel={() => api.cancelJob(job.id)} onDismiss={() => p.onDismissJob(job.id)} />
              ))}
            </Fragment>
          );
        })}
      </aside>

      <section className="stage">
        <div className="canvas">
          <div className="frame" style={{ aspectRatio: `${g.width} / ${g.height}` }}>
            <img src={api.fileUrl(g.path)} alt={g.prompt} />
            {showCompare && parent && split < 100 && (
              <>
                <img className="before" src={api.fileUrl(parent.path)} alt="Before" style={{ clipPath: `inset(0 0 0 ${split}%)` }} />
                <div className="split-line" style={{ left: `${split}%` }} />
              </>
            )}
            {selecting && (
              <canvas
                ref={paper}
                className="selection"
                width={paperWidth}
                height={paperHeight}
                aria-label="Selected part of the image"
                onPointerDown={(e) => {
                  e.currentTarget.setPointerCapture(e.pointerId);
                  drag.current = at(e);
                  paint(e);
                }}
                onPointerMove={paint}
                onPointerUp={() => (drag.current = null)}
                onPointerCancel={() => (drag.current = null)}
              />
            )}
          </div>
        </div>
        {showCompare && (
          <div className="compare">
            <span className="muted">After</span>
            <input type="range" min={0} max={100} value={split} onChange={(e) => setSplit(Number(e.target.value))} aria-label="Compare with the image before this edit" />
            <span className="muted">Before</span>
          </div>
        )}
        <div className="composer edit">
          <div className="composer-row">
            <div className="seg" role="group" aria-label="What the edit applies to">
              <button className={tool === "whole" ? "on" : ""} onClick={() => choose("whole")}>Whole image</button>
              <button className={tool === "box" ? "on" : ""} onClick={() => choose("box")} title="Drag a box around the part to change">Select a part</button>
              <button className={tool === "brush" ? "on" : ""} onClick={() => choose("brush")} title="Paint over the part to change">Paint a part</button>
              <button className={shaping ? "on" : ""} onClick={() => choose("shape")} title="Make a version in another shape or size: 4:3 as 1:1 or 9:16, for example">Change shape</button>
            </div>
            {selecting &&
              PART_ACTIONS.map((a) => (
                <button key={a.label} className="chip" title={a.title} onClick={() => fillIn(a.text)}>{a.label}</button>
              ))}
          </div>
          <div className="muted hint">
            {shaping
              ? sameSize
                ? "The image already has this shape and size."
                : resizing
                  ? "The image's own shape at another size: it is resized as it is, not drawn again."
                  : "The model draws the picture again in the new shape, with the same scene and the same text. Things can move a little: ask for several tries and choose."
              : !selecting
              ? references.length > 0
                ? 'This picture is image 1. Call the attached ones "image 2", "image 3"… in the instruction and say what to take from them. Each one adds time.'
                : "Small text or one detail to fix? Select that part: it is redrawn enlarged, and nothing else changes. To replace text, quote the old text and the new."
              : painted
                ? "Only the selected part changes. The less you select, the larger it is redrawn: fix a long line of small text one sentence at a time."
                : tool === "box" ? "Drag a box around the part to change." : "Paint over the part to change."}
            {selecting && references.length > 0 && ' Call the attached pictures "image 2", "image 3"… in the instruction.'}
          </div>
          {!shaping && picking && (
            <div className="ref-pick" role="group" aria-label="Images to attach as references">
              <button className="chip" onClick={attachFiles}>From a file…</button>
              {p.generations
                .filter((x) => x.id !== g.id && !references.some((r) => r.id === x.id))
                .map((x) => (
                  <button key={x.id} className="ref" title={x.prompt} disabled={references.length >= 5} onClick={() => attach(x)}>
                    <img src={api.fileUrl(x.thumb || x.path)} alt={x.prompt.slice(0, 80)} loading="lazy" />
                  </button>
                ))}
            </div>
          )}
          {!shaping && references.length > 0 && (
            <ReferenceChips
              api={api}
              references={references}
              first={2}
              outputArea={selecting ? 1024 * 1024 : g.width * g.height}
              meter={p.referenceMeter}
              image={g}
              onRemove={(r) => p.setReferences((prev) => prev.filter((x) => x.id !== r.id))}
            />
          )}
          {!shaping && <textarea
            ref={box}
            value={instruction}
            rows={2}
            placeholder={
              selecting
                ? 'Describe the change to the selected part. Example: change the text to read exactly: "Not for human use."'
                : "Describe one change. Example: make the cup glossy cobalt blue, keep everything else the same"
            }
            onChange={(e) => setInstruction(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) void apply();
            }}
          />}
          <div className="composer-row">
            {shaping && (
              <>
                <label className="chip select">
                  <select value={aspect} onChange={(e) => setAspect(Number(e.target.value))} aria-label="New shape">
                    {ASPECTS.map((a, i) => <option key={a.label} value={i}>{a.label}</option>)}
                  </select>
                </label>
                <div className="seg chip-seg" role="group" aria-label="New size">
                  {TIERS.map((t, i) => (
                    <button key={t.label} className={tier === i ? "on" : ""} disabled={!fitsMemory(t.base)} title={fitsMemory(t.base) ? "" : "Needs more memory than this Mac has"} onClick={() => setTier(i)}>{t.label}</button>
                  ))}
                </div>
                <span className={tooBig ? "warn-text size-note" : "muted size-note"}>{g.width}×{g.height} → {newW}×{newH}{tooBig ? " · needs more memory than this Mac has" : ""}</span>
              </>
            )}
            {!shaping && (
              <button className="chip" aria-expanded={picking} onClick={() => setPicking(!picking)} title="Attach images from the library or from files for the edit to draw from (or drop files on the window)">＋ Reference</button>
            )}
            {tool === "whole" && (
              <label className="check" title="Restore every pixel the edit did not change, so repeated edits do not drift">
                <input type="checkbox" checked={snapback} onChange={(e) => setSnapback(e.target.checked)} />
                Keep untouched pixels (snapback)
              </label>
            )}
            {tool === "whole" && p.maxEditPixels !== null && g.width * g.height > p.maxEditPixels && (
              <span className="muted">Larger than this Mac can edit at full size: the edit is made on a scaled-down copy. A selected part is edited at full detail.</span>
            )}
            <div className="grow" />
            {!(shaping && resizing) && (
              <div className="seg chip-seg" role="group" aria-label="Number of tries" title="The model does not always follow an instruction. Several tries give several results to choose from.">
                {[1, 2, 4].map((n) => (
                  <button key={n} className={tries === n ? "on" : ""} onClick={() => setTries(n)}>{n}×</button>
                ))}
              </div>
            )}
            {shaping ? (
              <button className="primary" disabled={busy || sameSize || tooBig} onClick={reshape}>{resizing ? "Resize" : "Change shape"}</button>
            ) : (
              <button className="primary" disabled={!instruction.trim() || busy} onClick={apply} title="⌘ Enter">{selecting ? "Apply to selection" : "Apply edit"}</button>
            )}
          </div>
        </div>
      </section>

      <aside className="details">
        <div className="side-label">{g.kind === "edit" ? "Instruction" : g.kind === "import" ? "File" : g.kind === "upscale" ? "Upscale" : g.kind === "resize" ? "Resize" : "Prompt"}</div>
        <p className="prompt-text">{g.prompt}</p>
        <dl>
          <dt>Size</dt><dd>{g.width} × {g.height}</dd>
          {g.steps > 0 && (<><dt>Seed</dt><dd>{g.seed}</dd></>)}
          {g.steps > 0 && (<><dt>Steps</dt><dd>{g.steps}</dd></>)}
          {g.model && (<><dt>Build</dt><dd>{g.model}</dd></>)}
          {g.seconds > 0 && (<><dt>Time</dt><dd>{g.seconds.toFixed(1)} s</dd></>)}
          {g.kind === "edit" && (<><dt>Snapback</dt><dd>{g.snapback ? "On" : "Off"}</dd></>)}
        </dl>
        <div className="actions">
          <button className="ghost" onClick={() => p.onFavorite(g)}>{g.favorite ? "★ Favorited" : "☆ Favorite"}</button>
          <button className="ghost" onClick={() => p.onUseAsReference(g)}>Use as reference</button>
          {canUpscale && (
            <button
              className="ghost"
              disabled={busy}
              onClick={upscale}
              title="Doubles the pixel size without changing the picture. Then select small text and use Change text: with twice the pixels it comes out readable."
            >
              Upscale 2× for small text
            </button>
          )}
          <button className="ghost" onClick={() => navigator.clipboard?.writeText(g.prompt).then(() => p.say("ok", "Prompt copied"))}>Copy prompt</button>
          <button className="ghost" onClick={() => api.reveal(g.id).catch((e) => p.say("error", String(e)))}>Show in Finder</button>
          {confirmDelete ? (
            <div className="confirm">
              <span>Delete this image?</span>
              <button className="danger" onClick={() => p.onDelete(g)}>Delete</button>
              <button className="ghost" onClick={() => setConfirmDelete(false)}>Keep</button>
            </div>
          ) : (
            <button className="ghost danger-text" onClick={() => setConfirmDelete(true)}>Delete</button>
          )}
        </div>
      </aside>
    </div>
  );
}
