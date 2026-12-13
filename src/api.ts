// One place for everything the UI asks of the Rust core. Outside Tauri (plain
// `npm run dev` in a browser) a small in-memory mock stands in, so the
// interface can be worked on without building the app.
import type { GenerateRequest, Generation, JobState, Reshaped, Status, StudioEvent } from "./types";
import { sameShape, sizeFor } from "./limits";

const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

type Handler = (event: StudioEvent) => void;

export interface Api {
  status(): Promise<Status>;
  engineLog(): Promise<string>;
  setupEngine(): Promise<void>;
  downloadModel(id: string): Promise<void>;
  setActiveModel(id: string): Promise<void>;
  setLowMemory(on: boolean): Promise<void>;
  unloadModel(): Promise<void>;
  generate(request: GenerateRequest): Promise<JobState[]>;
  cancelJob(id: string): Promise<void>;
  listJobs(): Promise<JobState[]>;
  listGenerations(limit: number, offset: number): Promise<Generation[]>;
  lineage(id: string): Promise<Generation[]>;
  children(id: string): Promise<Generation[]>;
  setFavorite(id: string, favorite: boolean): Promise<void>;
  deleteGeneration(id: string): Promise<void>;
  importImage(path: string): Promise<Generation>;
  /** Doubles an image's pixel size without changing its content. */
  upscale(id: string): Promise<Generation>;
  /** A version of an image in another shape (redrawn by the model, `count` tries) or, in its own shape, at another size (resized as it is). */
  reshape(id: string, aspect: [number, number], base: number, count: number): Promise<Reshaped>;
  reveal(id: string): Promise<void>;
  pickImages(): Promise<string[]>;
  onEvent(handler: Handler): Promise<() => void>;
  onFileDrop(handler: (paths: string[]) => void): Promise<() => void>;
  fileUrl(path: string): string;
}

async function tauriApi(): Promise<Api> {
  const { invoke, convertFileSrc } = await import("@tauri-apps/api/core");
  const { listen } = await import("@tauri-apps/api/event");
  return {
    status: () => invoke("get_status"),
    engineLog: () => invoke("engine_log"),
    setupEngine: () => invoke("setup_engine"),
    downloadModel: (id) => invoke("download_model", { id }),
    setActiveModel: (id) => invoke("set_active_model", { id }),
    setLowMemory: (on) => invoke("set_low_memory", { on }),
    unloadModel: () => invoke("unload_model"),
    generate: (request) => invoke("generate", { request }),
    cancelJob: (id) => invoke("cancel_job", { id }),
    listJobs: () => invoke("list_jobs"),
    listGenerations: (limit, offset) => invoke("list_generations", { limit, offset }),
    lineage: (id) => invoke("lineage", { id }),
    children: (id) => invoke("children", { id }),
    setFavorite: (id, favorite) => invoke("set_favorite", { id, favorite }),
    deleteGeneration: (id) => invoke("delete_generation", { id }),
    importImage: (path) => invoke("import_image", { path }),
    upscale: (id) => invoke("upscale", { id }),
    reshape: (id, aspect, base, count) => invoke("reshape", { id, aspect, base, count }),
    reveal: (id) => invoke("reveal_in_finder", { id }),
    pickImages: async () => {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const picked = await open({
        multiple: true,
        filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg", "webp"] }],
      });
      if (!picked) return [];
      return Array.isArray(picked) ? picked : [picked];
    },
    onEvent: async (handler) => listen<StudioEvent>("studio", (e) => handler(e.payload)),
    onFileDrop: async (handler) => {
      try {
        const { getCurrentWebview } = await import("@tauri-apps/api/webview");
        return await getCurrentWebview().onDragDropEvent((e) => {
          if (e.payload.type === "drop") handler(e.payload.paths);
        });
      } catch {
        return () => {};
      }
    },
    fileUrl: (path) => convertFileSrc(path),
  };
}

// --------------------------------------------------------------------------- //
// Browser mock
// --------------------------------------------------------------------------- //

function mockApi(): Api {
  const handlers = new Set<Handler>();
  const emit = (e: StudioEvent) => handlers.forEach((h) => h(e));
  const jobs: JobState[] = [];
  const library: Generation[] = [];
  const now = () => Date.now();
  let n = 0;
  const uid = () => `mock-${++n}-${Math.random().toString(36).slice(2, 8)}`;
  const status: Status = {
    ram_gb: 64,
    fake: true,
    engine_ready: true,
    uv_found: true,
    setup_running: false,
    mflux_spec: "mflux @ git+https://github.com/felix-ab/mflux@ideogram-4.6",
    active_model: "8bit",
    recommended_model: "8bit",
    low_memory: false,
    max_pixels: 2816 * 2816,
    max_edit_pixels: 2112 * 2112,
    data_dir: "/mock",
    models: [
      { id: "8bit", family: "ideogram46", model: "Ideogram 4.6 Dev", license: "Ideogram 4.6 Non-Commercial Model Agreement", label: "8-bit", repo: "OsaurusAI/Ideogram-4.6-dev-mflux-8bit", download_gb: 18.8, peak_gib: 18.75, min_ram_gb: 36, note: "Closest to full precision. Best default when it fits.", installed: true, downloading: false, progress: 1, error: null, fits: true },
      { id: "6bit", family: "ideogram46", model: "Ideogram 4.6 Dev", license: "Ideogram 4.6 Non-Commercial Model Agreement", label: "6-bit", repo: "OsaurusAI/Ideogram-4.6-dev-mflux-6bit", download_gb: 14.8, peak_gib: 16.59, min_ram_gb: 32, note: "Balanced size and fidelity.", installed: false, downloading: false, progress: 0, error: null, fits: true },
      { id: "4bit", family: "ideogram46", model: "Ideogram 4.6 Dev", license: "Ideogram 4.6 Non-Commercial Model Agreement", label: "4-bit", repo: "OsaurusAI/Ideogram-4.6-dev-mflux-4bit", download_gb: 10.7, peak_gib: 14.43, min_ram_gb: 24, note: "Smallest. Drifts furthest from the reference output.", installed: false, downloading: false, progress: 0, error: null, fits: true },
      { id: "bf16", family: "ideogram46", model: "Ideogram 4.6 Dev", license: "Ideogram 4.6 Non-Commercial Model Agreement", label: "BF16 (full precision)", repo: "ideogram-ai/Ideogram-4.6-dev", download_gb: 35, peak_gib: 31.81, min_ram_gb: 64, note: "Official weights. Gated: accept the license on Hugging Face first. Untested with this app.", installed: false, downloading: false, progress: 0, error: null, fits: true },
      { id: "qwen21-turbo", family: "qwen21", model: "Qwen-Image-2.1", license: "Qwen Research License", label: "Turbo, 8-bit", repo: "Qwen/Qwen-Image-2.1-Turbo", download_gb: 32.5, peak_gib: 27, min_ram_gb: 48, note: "The fast version: 8 steps.", installed: false, downloading: false, progress: 0, error: null, fits: true },
    ],
  };

  const picture = (w: number, h: number, seed: number, label: string, box?: boolean) => {
    const hue = (seed * 47) % 360;
    const extra = box
      ? `<rect x="${w * 0.55}" y="${h * 0.2}" width="${w * 0.25}" height="${h * 0.25}" rx="12" fill="hsl(${(hue + 150) % 360} 80% 55%)"/>`
      : "";
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="hsl(${hue} 55% 38%)"/><stop offset="1" stop-color="hsl(${(hue + 70) % 360} 60% 16%)"/></linearGradient></defs><rect width="100%" height="100%" fill="url(#g)"/><circle cx="${w * 0.35}" cy="${h * 0.55}" r="${Math.min(w, h) * 0.22}" fill="hsl(${(hue + 200) % 360} 70% 70%)" opacity="0.85"/>${extra}<text x="${w * 0.05}" y="${h * 0.1}" font-family="sans-serif" font-size="${Math.min(w, h) * 0.035}" fill="white" opacity="0.8">${label.replace(/[<&>]/g, "").slice(0, 60)}</text></svg>`;
    return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
  };

  let busy = false;
  const queue: { job: JobState; request: GenerateRequest; seed: number }[] = [];
  const pump = () => {
    if (busy) return;
    const next = queue.shift();
    if (!next) return;
    busy = true;
    const { job, request, seed } = next;
    Object.assign(job, { status: "loading", started_at: now() });
    emit({ type: "job", job: { ...job } });
    const tick = () => {
      if (job.status === "cancelled") {
        busy = false;
        return pump();
      }
      job.status = "running";
      job.step += 1;
      emit({ type: "job", job: { ...job } });
      if (job.step < job.total) return void setTimeout(tick, 220);
      const parent = library.find((g) => g.id === request.parent_id);
      const w = request.width ?? parent?.width ?? 1024;
      const h = request.height ?? parent?.height ?? 1024;
      const url = picture(w, h, parent ? parent.seed : seed, request.prompt, !!parent);
      const generation: Generation = {
        id: job.id, created_at: now(), kind: parent ? "edit" : "generate", prompt: request.prompt, width: w, height: h,
        seed, steps: job.total, model: "8bit", parent_id: parent?.id ?? null, references: request.references ?? [],
        path: url, thumb: url, seconds: (now() - (job.started_at ?? now())) / 1000, snapback: !!parent && request.snapback !== false, favorite: false,
      };
      library.unshift(generation);
      Object.assign(job, { status: "done", finished_at: now() });
      emit({ type: "job", job: { ...job } });
      emit({ type: "generation", generation });
      busy = false;
      pump();
    };
    setTimeout(tick, 400);
  };

  // A few starter images so the gallery is not empty in the browser.
  ["Matte black ceramic cup on pale grey paper", "Poster headline reading OPEN WEIGHTS", "Product shot, amber glass bottle, soft daylight"].forEach((prompt, i) => {
    const [w, h] = [[1024, 1024], [1024, 1280], [1344, 768]][i];
    const url = picture(w, h, i + 3, prompt);
    library.push({ id: uid(), created_at: now() - i * 60000, kind: "generate", prompt, width: w, height: h, seed: i + 3, steps: 12, model: "8bit", parent_id: null, references: [], path: url, thumb: url, seconds: 54, snapback: false, favorite: i === 0 });
  });

  const mock: Api = {
    status: async () => structuredClone(status),
    engineLog: async () => "mock engine: no log",
    setupEngine: async () => {
      ["$ uv venv --python 3.12", "Using CPython 3.12", "$ uv pip install mflux huggingface_hub pillow", "Resolved 41 packages", "Installed 41 packages"].forEach((line, i) =>
        setTimeout(() => emit({ type: "setup_log", line }), 300 * (i + 1)),
      );
      setTimeout(() => emit({ type: "setup_done", ok: true, message: "Engine is ready." }), 1900);
    },
    downloadModel: async (id) => {
      const m = status.models.find((x) => x.id === id);
      if (!m) return;
      m.downloading = true;
      const timer = setInterval(() => {
        m.progress = Math.min(1, m.progress + 0.08);
        if (m.progress >= 1) {
          clearInterval(timer);
          m.downloading = false;
          m.installed = true;
        }
        emit({ type: "model", id, installed: m.installed, downloading: m.downloading, progress: m.progress, error: null });
      }, 250);
    },
    setActiveModel: async (id) => void (status.active_model = id),
    setLowMemory: async (on) => void (status.low_memory = on),
    unloadModel: async () => {},
    generate: async (request) => {
      const count = Math.min(8, Math.max(1, request.count ?? 1));
      const base = request.seed ?? Math.floor(Math.random() * 1e9);
      const made: JobState[] = [];
      for (let i = 0; i < count; i++) {
        const job: JobState = { id: uid(), kind: request.parent_id ? "edit" : "generate", prompt: request.prompt, status: "queued", step: 0, total: request.steps ?? 12, error: null, parent_id: request.parent_id ?? null, created_at: now(), started_at: null, finished_at: null };
        jobs.push(job);
        queue.push({ job, request, seed: base + i });
        made.push({ ...job });
        emit({ type: "job", job: { ...job } });
      }
      pump();
      return made;
    },
    cancelJob: async (id) => {
      const job = jobs.find((j) => j.id === id);
      if (!job || job.status === "done") return;
      job.status = "cancelled";
      const at = queue.findIndex((q) => q.job.id === id);
      if (at >= 0) queue.splice(at, 1);
      emit({ type: "job", job: { ...job } });
    },
    listJobs: async () => jobs.map((j) => ({ ...j })),
    listGenerations: async (limit, offset) => library.slice(offset, offset + limit),
    lineage: async (id) => {
      const chain: Generation[] = [];
      let cur = library.find((g) => g.id === id);
      while (cur) {
        chain.unshift(cur);
        const pid: string | null = cur.parent_id;
        cur = pid ? library.find((g) => g.id === pid) : undefined;
      }
      return chain;
    },
    children: async (id) => library.filter((g) => g.parent_id === id).reverse(),
    setFavorite: async (id, favorite) => {
      const g = library.find((x) => x.id === id);
      if (g) g.favorite = favorite;
    },
    deleteGeneration: async (id) => {
      const at = library.findIndex((g) => g.id === id);
      if (at >= 0) library.splice(at, 1);
      library.forEach((g) => g.parent_id === id && (g.parent_id = null));
    },
    importImage: async (path) => {
      const url = picture(1200, 900, 11, "imported");
      const g: Generation = { id: uid(), created_at: now(), kind: "import", prompt: path.split("/").pop() ?? "import", width: 1200, height: 900, seed: 0, steps: 0, model: "", parent_id: null, references: [], path: url, thumb: url, seconds: 0, snapback: false, favorite: false };
      library.unshift(g);
      return g;
    },
    upscale: async (id) => {
      const source = library.find((x) => x.id === id);
      if (!source) throw new Error("That image is no longer in the library.");
      const g: Generation = { ...source, id: uid(), created_at: now(), kind: "upscale", prompt: `Upscaled from ${source.width} x ${source.height}`, width: source.width * 2, height: source.height * 2, seed: 0, steps: 0, model: "", parent_id: id, references: [], seconds: 0, snapback: false, favorite: false };
      library.unshift(g);
      return g;
    },
    reshape: async (id, aspect, base, count) => {
      const source = library.find((x) => x.id === id);
      if (!source) throw new Error("That image is no longer in the library.");
      const [width, height] = sizeFor(aspect[0], aspect[1], base);
      if (!sameShape([source.width, source.height], [width, height])) {
        return { type: "queued", jobs: await mock.generate({ prompt: `Image 1 remade as a ${aspect[0]}:${aspect[1]} picture.`, parent_id: id, width, height, count, snapback: false }) };
      }
      const scale = Math.max(width, height) / Math.max(source.width, source.height);
      const g: Generation = { ...source, id: uid(), created_at: now(), kind: "resize", prompt: `Resized from ${source.width} x ${source.height}`, width: Math.round(source.width * scale), height: Math.round(source.height * scale), seed: 0, steps: 0, model: "", parent_id: id, references: [], seconds: 0, snapback: false, favorite: false };
      library.unshift(g);
      return { type: "resized", generation: g };
    },
    reveal: async () => {},
    pickImages: async () => ["/mock/reference.png"],
    onEvent: async (handler) => {
      handlers.add(handler);
      return () => handlers.delete(handler);
    },
    onFileDrop: async () => () => {},
    fileUrl: (path) => path,
  };
  return mock;
}

let cached: Promise<Api> | null = null;
export function getApi(): Promise<Api> {
  if (!cached) cached = inTauri ? tauriApi() : Promise.resolve(mockApi());
  return cached;
}
