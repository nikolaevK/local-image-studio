export type JobStatus = "queued" | "loading" | "running" | "finishing" | "done" | "failed" | "cancelled";

export interface JobState {
  id: string;
  kind: "generate" | "edit";
  prompt: string;
  status: JobStatus;
  step: number;
  total: number;
  error: string | null;
  parent_id: string | null;
  created_at: number;
  started_at: number | null;
  finished_at: number | null;
}

export interface Generation {
  id: string;
  created_at: number;
  kind: "generate" | "edit" | "import" | "upscale" | "resize";
  prompt: string;
  width: number;
  height: number;
  seed: number;
  steps: number;
  model: string;
  parent_id: string | null;
  references: string[];
  path: string;
  thumb: string;
  seconds: number;
  snapback: boolean;
  favorite: boolean;
}

/** What changing an image's shape did: queued a redraw, or resized the image at once. */
export type Reshaped = { type: "queued"; jobs: JobState[] } | { type: "resized"; generation: Generation };

export interface ModelStatus {
  id: string;
  family: "ideogram46" | "qwen21";
  /** The model's name ("Ideogram 4.6 Dev", "Qwen-Image-2.1"); `label` names the build of it. */
  model: string;
  license: string;
  label: string;
  repo: string;
  download_gb: number;
  peak_gib: number;
  min_ram_gb: number;
  note: string;
  installed: boolean;
  downloading: boolean;
  progress: number;
  error: string | null;
  fits: boolean;
}

export interface Status {
  ram_gb: number;
  fake: boolean;
  engine_ready: boolean;
  uv_found: boolean;
  setup_running: boolean;
  mflux_spec: string;
  models: ModelStatus[];
  active_model: string | null;
  recommended_model: string | null;
  low_memory: boolean;
  /** Largest image in pixels this Mac can make, and edit at full size. null: no limit. */
  max_pixels: number | null;
  max_edit_pixels: number | null;
  data_dir: string;
}

export interface GenerateRequest {
  prompt: string;
  width?: number;
  height?: number;
  seed?: number;
  steps?: number;
  count?: number;
  parent_id?: string;
  references?: string[];
  snapback?: boolean;
  /** Edit only a part of `parent_id`: a PNG with that part painted, as bytes. */
  selection?: number[];
}

export type StudioEvent =
  | { type: "job"; job: JobState }
  | { type: "generation"; generation: Generation }
  | { type: "model"; id: string; installed: boolean; downloading: boolean; progress: number; error: string | null }
  | { type: "setup_log"; line: string }
  | { type: "setup_done"; ok: boolean; message: string };
