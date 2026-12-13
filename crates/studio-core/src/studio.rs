//! The app service: job queue, model management, engine setup and the library.
//! The shell (Tauri) calls these methods and forwards `Event`s to the UI.

use crate::engine::{run_oneshot, Engine, EngineJob, Progress, WorkerEngine, WORKER_SOURCE};
use crate::models::{self, ModelBuild};
use crate::params::{self, ParamError};
use crate::store::{Generation, Store};
use crate::{imageops, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

/// Where the engine's Python package comes from. Ideogram 4.6 support lives on
/// a community fork until it is merged into mflux proper. This is pinned to the
/// exact commit that was reviewed (official mflux plus one commit adding five
/// Python files for Ideogram 4.6), so a later change to the fork cannot alter
/// what gets installed. Move the pin deliberately, after reading the new diff.
pub const DEFAULT_MFLUX_SPEC: &str =
    "mflux @ git+https://github.com/felix-ab/mflux@9bd12ded5edc438676453c09a48f152ed20a82b1";

/// Every other package the engine needs, pinned to an exact version and hash
/// (taken from mflux's own lockfile at that commit). Compiled into the binary
/// like the worker script, so engine setup resolves nothing at install time.
const ENGINE_REQUIREMENTS: &str = include_str!("../../../worker/engine-requirements.txt");

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    /// Python for the worker. Defaults to `<data_dir>/venv/bin/python3`.
    pub python: Option<PathBuf>,
    /// Use the placeholder engine (no model, no MLX).
    pub fake: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Loading,
    Running,
    Finishing,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobState {
    pub id: String,
    /// "generate" or "edit".
    pub kind: String,
    pub prompt: String,
    pub status: JobStatus,
    pub step: u32,
    pub total: u32,
    pub error: Option<String>,
    pub parent_id: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GenerateRequest {
    pub prompt: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub seed: Option<u64>,
    pub steps: Option<u32>,
    /// How many images to queue (seeds count up from `seed`).
    pub count: Option<u32>,
    /// Edit this library image. The result is linked to it.
    pub parent_id: Option<String>,
    /// Extra reference images (absolute paths).
    #[serde(default)]
    pub references: Vec<String>,
    pub snapback: Option<bool>,
    /// Edit only a part of `parent_id`: the editor's painting of that part, as
    /// a PNG of any size with the image's shape. What is painted is selected.
    pub selection: Option<Vec<u8>>,
}

/// What `Studio::reshape` did with an image.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reshaped {
    /// Another shape: the model draws the picture again. These are its jobs.
    Queued { jobs: Vec<JobState> },
    /// The same shape at another size: resampled, and in the library already.
    Resized { generation: Generation },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Job { job: JobState },
    Generation { generation: Generation },
    Model { id: String, installed: bool, downloading: bool, progress: f32, error: Option<String> },
    SetupLog { line: String },
    SetupDone { ok: bool, message: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelStatus {
    #[serde(flatten)]
    pub build: ModelBuild,
    pub installed: bool,
    pub downloading: bool,
    pub progress: f32,
    pub error: Option<String>,
    pub fits: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub ram_gb: u32,
    pub fake: bool,
    pub engine_ready: bool,
    pub uv_found: bool,
    pub setup_running: bool,
    pub mflux_spec: String,
    pub models: Vec<ModelStatus>,
    pub active_model: Option<String>,
    pub recommended_model: Option<String>,
    pub low_memory: bool,
    /// Largest image, in pixels, the active build is estimated to make within
    /// this Mac's memory, and the largest it can edit at full size. `None`
    /// when there is no limit to apply.
    pub max_pixels: Option<u64>,
    pub max_edit_pixels: Option<u64>,
    pub data_dir: String,
}

#[derive(Debug, Clone, Default)]
struct DownloadState {
    downloading: bool,
    progress: f32,
    error: Option<String>,
}

struct QueuedJob {
    request: GenerateRequest,
    seed: u64,
}

/// One lock for the whole queue, so "is this job waiting or running?" and the
/// answer to a cancel can never disagree.
#[derive(Default)]
struct Queue {
    pending: HashMap<String, QueuedJob>,
    running: Option<String>,
    /// The running job was asked to stop (cancel, or the model was unloaded).
    stop_running: bool,
}

type Sink = Box<dyn Fn(Event) + Send + Sync>;

struct Inner {
    /// Commands arrive on whatever thread the shell uses (Tauri runs sync
    /// commands off the async runtime), so background work is always spawned
    /// through this handle, never with a bare `tokio::spawn`.
    rt: tokio::runtime::Handle,
    cfg: Config,
    store: Store,
    engine: WorkerEngine,
    python: PathBuf,
    script: PathBuf,
    env: Vec<(String, String)>,
    sink: Sink,
    jobs: Mutex<Vec<JobState>>,
    queue: Mutex<Queue>,
    wake: UnboundedSender<String>,
    downloads: Mutex<HashMap<String, DownloadState>>,
    setup_running: AtomicBool,
}

#[derive(Clone)]
pub struct Studio {
    inner: Arc<Inner>,
}

/// Files a job made for the engine, removed when the job ends, however it ends.
#[derive(Default)]
struct TempFiles(Vec<PathBuf>);

impl Drop for TempFiles {
    fn drop(&mut self) {
        for file in &self.0 {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Largest seed the UI can show exactly (JavaScript's safe integer limit, less
/// room for the per-image offsets).
const MAX_SEED: u64 = (1 << 53) - 16;

fn random_seed() -> u64 {
    let bytes = *uuid::Uuid::new_v4().as_bytes();
    (u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) & 0x7fff_ffff) as u64
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// GUI apps on macOS start with a bare PATH, so look in the usual places too.
fn find_program(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![
        home().join(".local/bin"),
        home().join(".cargo/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
    ];
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn child_path_env() -> String {
    let existing = std::env::var("PATH").unwrap_or_default();
    format!(
        "{}:{}:/opt/homebrew/bin:/usr/local/bin:{}",
        home().join(".local/bin").display(),
        home().join(".cargo/bin").display(),
        existing
    )
}

impl Studio {
    /// Opens the library and starts the job queue. Call from inside a tokio
    /// runtime; every other method may be called from any thread.
    pub fn start(cfg: Config, sink: Sink) -> Result<Studio> {
        let rt = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Other("Studio::start must be called from inside a tokio runtime".into()))?;
        let dir = &cfg.data_dir;
        // Scaled-down references from a run that was interrupted.
        let _ = std::fs::remove_dir_all(dir.join("tmp"));
        for sub in ["library", "thumbs", "tmp", "models"] {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        let script = dir.join("worker.py");
        std::fs::write(&script, WORKER_SOURCE)?;
        let store = Store::open(&dir.join("library.sqlite"))?;

        let venv_python = dir.join("venv/bin/python3");
        let python = match &cfg.python {
            Some(p) => p.clone(),
            None if cfg.fake && !venv_python.exists() => find_program("python3").unwrap_or(venv_python),
            None => venv_python,
        };
        let mut env = vec![
            ("PATH".to_string(), child_path_env()),
            ("HF_HUB_DISABLE_TELEMETRY".to_string(), "1".to_string()),
        ];
        if cfg.fake {
            env.push(("IDEOGRAM_STUDIO_FAKE".to_string(), "1".to_string()));
        }
        // The worker that generates images loads weights from a local folder and
        // has no reason to reach the network. Only setup and downloads go online.
        let mut engine_env = env.clone();
        engine_env.push(("HF_HUB_OFFLINE".to_string(), "1".to_string()));
        let engine = WorkerEngine::new(&python, &script, engine_env);

        let (wake, mut rx) = unbounded_channel::<String>();
        let inner = Arc::new(Inner {
            rt: rt.clone(),
            cfg,
            store,
            engine,
            python,
            script,
            env,
            sink,
            jobs: Mutex::new(Vec::new()),
            queue: Mutex::new(Queue::default()),
            wake,
            downloads: Mutex::new(HashMap::new()),
            setup_running: AtomicBool::new(false),
        });

        let worker = inner.clone();
        rt.spawn(async move {
            // One job at a time: the model owns the GPU and most of the RAM.
            while let Some(id) = rx.recv().await {
                let job = {
                    let mut queue = worker.queue.lock().unwrap();
                    let Some(job) = queue.pending.remove(&id) else {
                        continue; // cancelled while queued
                    };
                    queue.running = Some(id.clone());
                    queue.stop_running = false;
                    job
                };
                let result = worker.clone().process(&id, &job).await;
                let stopped = {
                    let mut queue = worker.queue.lock().unwrap();
                    queue.running = None;
                    queue.stop_running
                };
                match result {
                    Ok(generation) => {
                        worker.update_job(&id, |j| {
                            j.status = JobStatus::Done;
                            j.step = j.total;
                            j.finished_at = Some(now_ms());
                        });
                        (worker.sink)(Event::Generation { generation });
                    }
                    // Stopping the worker makes the engine call fail; that
                    // failure is the cancel, not an error to show.
                    Err(_) if stopped => worker.update_job(&id, |j| {
                        j.status = JobStatus::Cancelled;
                        j.finished_at = Some(now_ms());
                    }),
                    Err(e) => worker.update_job(&id, |j| {
                        j.status = JobStatus::Failed;
                        j.error = Some(e.to_string());
                        j.finished_at = Some(now_ms());
                    }),
                }
            }
        });

        Ok(Studio { inner })
    }

    // ---- status ---------------------------------------------------------- //

    pub fn status(&self) -> Status {
        let i = &self.inner;
        let ram_gb = models::system_ram_gb();
        let downloads = i.downloads.lock().unwrap();
        let models: Vec<ModelStatus> = models::BUILDS
            .iter()
            .map(|b| {
                let d = downloads.get(b.id).cloned().unwrap_or_default();
                ModelStatus {
                    build: b.clone(),
                    installed: i.installed(b),
                    downloading: d.downloading,
                    progress: d.progress,
                    error: d.error,
                    fits: ram_gb == 0 || ram_gb >= b.min_ram_gb,
                }
            })
            .collect();
        Status {
            ram_gb,
            fake: i.cfg.fake,
            engine_ready: i.engine_ready(),
            uv_found: find_program("uv").is_some(),
            setup_running: i.setup_running.load(Ordering::SeqCst),
            mflux_spec: mflux_spec(),
            active_model: i.active_build().map(|b| b.id.to_string()),
            recommended_model: models::recommended(ram_gb).map(|b| b.id.to_string()),
            low_memory: i.low_memory(),
            max_pixels: i.max_pixels(false),
            max_edit_pixels: i.max_pixels(true),
            data_dir: i.cfg.data_dir.to_string_lossy().to_string(),
            models,
        }
    }

    pub fn engine_log(&self) -> String {
        self.inner.engine.log_tail(200)
    }

    // ---- settings -------------------------------------------------------- //

    pub fn set_active_model(&self, id: &str) -> Result<()> {
        let build = models::build(id).ok_or_else(|| Error::Other(format!("unknown model build: {id}")))?;
        if !self.inner.installed(build) {
            return Err(Error::Other(format!("{} is not downloaded yet", build.label)));
        }
        self.inner.store.set_setting("active_model", id)
    }

    pub fn set_low_memory(&self, on: bool) -> Result<()> {
        self.inner.store.set_setting("low_memory", if on { "1" } else { "0" })
    }

    /// Frees the model's memory. A job that is running is cancelled.
    pub async fn unload_model(&self) -> Result<()> {
        {
            let mut queue = self.inner.queue.lock().unwrap();
            if queue.running.is_some() {
                queue.stop_running = true;
            }
        }
        self.inner.engine.unload().await
    }

    // ---- library --------------------------------------------------------- //

    pub fn list_generations(&self, limit: u32, offset: u32) -> Result<Vec<Generation>> {
        self.inner.store.list(limit, offset)
    }

    pub fn generation(&self, id: &str) -> Result<Option<Generation>> {
        self.inner.store.get(id)
    }

    pub fn lineage(&self, id: &str) -> Result<Vec<Generation>> {
        self.inner.store.lineage(id)
    }

    pub fn children(&self, id: &str) -> Result<Vec<Generation>> {
        self.inner.store.children(id)
    }

    pub fn set_favorite(&self, id: &str, favorite: bool) -> Result<()> {
        self.inner.store.set_favorite(id, favorite)
    }

    /// Removes an image from the library, and its files when they live in the app's folder.
    pub fn delete_generation(&self, id: &str) -> Result<()> {
        if let Some(g) = self.inner.store.delete(id)? {
            for file in [&g.path, &g.thumb] {
                let path = Path::new(file);
                if !file.is_empty() && path.starts_with(&self.inner.cfg.data_dir) {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        Ok(())
    }

    /// Copies an outside image into the library so it can be edited.
    pub async fn import_image(&self, source: PathBuf) -> Result<Generation> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || -> Result<Generation> {
            let id = uuid::Uuid::new_v4().to_string();
            let dest = inner.cfg.data_dir.join("library").join(format!("{id}.png"));
            let thumb = inner.cfg.data_dir.join("thumbs").join(format!("{id}.jpg"));
            let img = imageops::open_for_import(&source)?;
            img.save_with_format(&dest, image::ImageFormat::Png)?;
            imageops::write_thumbnail(&dest, &thumb, 640)?;
            let name = source.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let g = Generation {
                id,
                created_at: now_ms(),
                kind: "import".into(),
                prompt: name,
                width: img.width(),
                height: img.height(),
                seed: 0,
                steps: 0,
                model: String::new(),
                parent_id: None,
                references: vec![],
                path: dest.to_string_lossy().to_string(),
                thumb: thumb.to_string_lossy().to_string(),
                seconds: 0.0,
                snapback: false,
                favorite: false,
            };
            inner.store.insert(&g)?;
            Ok(g)
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))?
    }

    /// Tells the shell about an image that reached the library by another way
    /// than a job, so the window can show it.
    pub(crate) fn announce(&self, generation: &Generation) {
        (self.inner.sink)(Event::Generation { generation: generation.clone() });
    }

    /// Doubles an image's pixel size by resampling it. The content stays as
    /// it is; what is gained is room: a part selected in the result is edited
    /// with twice the pixels, which is what small text needs. The model is
    /// deliberately not asked to redraw the whole picture larger: when that
    /// was tried on an advert it rewrote text that had been right ("99%"
    /// came back as "90%").
    pub async fn upscale(&self, id: &str) -> Result<Generation> {
        let source = self.generation(id)?.ok_or_else(|| Error::Other("That image is no longer in the library.".into()))?;
        let (width, height) = (source.width * 2, source.height * 2);
        if width.max(height) > params::SIDE_MAX || width as u64 * height as u64 > params::MAX_AREA {
            return Err(Error::Other(format!("{width} x {height} is larger than the model works with.")));
        }
        let note = format!("Upscaled from {} x {}", source.width, source.height);
        self.resampled(source, width, height, "upscale", note).await
    }

    /// Makes a version of an image in another shape or size, for example a
    /// 4:3 picture as 1:1 or 9:16. `aspect` and `base` are those of
    /// `params::size_for`.
    ///
    /// Another shape is drawn by the model, with the image as its reference
    /// and `imageops::reshape_prompt` as the instruction: `count` tries,
    /// queued like edits of the image. The same shape at another size is
    /// resampled, larger or smaller, which keeps the content exactly; see
    /// `upscale` for why the model is not asked to do that.
    pub async fn reshape(&self, id: &str, aspect: (u32, u32), base: u32, count: Option<u32>, seed: Option<u64>) -> Result<Reshaped> {
        let source = self.generation(id)?.ok_or_else(|| Error::Other("That image is no longer in the library.".into()))?;
        let (width, height) = params::size_for(aspect.0, aspect.1, base);
        if params::same_shape((source.width, source.height), (width, height)) {
            // Scaled evenly to the new size's longer side, so nothing is stretched.
            let scale = width.max(height) as f64 / source.width.max(source.height) as f64;
            let (width, height) = ((source.width as f64 * scale).round() as u32, (source.height as f64 * scale).round() as u32);
            if (width, height) == (source.width, source.height) {
                return Err(Error::Other(format!("The image already has this shape and size ({width} x {height}).")));
            }
            let note = format!("Resized from {} x {}", source.width, source.height);
            return Ok(Reshaped::Resized { generation: self.resampled(source, width, height, "resize", note).await? });
        }
        let jobs = self.enqueue(GenerateRequest {
            prompt: imageops::reshape_prompt(aspect),
            width: Some(width),
            height: Some(height),
            seed,
            count,
            parent_id: Some(source.id),
            // Every pixel is drawn anew: there are none to put back.
            snapback: Some(false),
            ..Default::default()
        })?;
        Ok(Reshaped::Queued { jobs })
    }

    /// Adds a copy of `source` resampled to `width` x `height` to the library.
    async fn resampled(&self, source: Generation, width: u32, height: u32, kind: &'static str, note: String) -> Result<Generation> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || -> Result<Generation> {
            let id = uuid::Uuid::new_v4().to_string();
            let dest = inner.cfg.data_dir.join("library").join(format!("{id}.png"));
            let thumb = inner.cfg.data_dir.join("thumbs").join(format!("{id}.jpg"));
            imageops::write_resized(Path::new(&source.path), &dest, width, height)?;
            imageops::write_thumbnail(&dest, &thumb, 640)?;
            let g = Generation {
                id,
                created_at: now_ms(),
                kind: kind.into(),
                prompt: note,
                width,
                height,
                seed: 0,
                steps: 0,
                model: String::new(),
                parent_id: Some(source.id),
                references: vec![],
                path: dest.to_string_lossy().to_string(),
                thumb: thumb.to_string_lossy().to_string(),
                seconds: 0.0,
                snapback: false,
                favorite: false,
            };
            inner.store.insert(&g)?;
            Ok(g)
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))?
    }

    // ---- jobs ------------------------------------------------------------ //

    pub fn list_jobs(&self) -> Vec<JobState> {
        self.inner.jobs.lock().unwrap().clone()
    }

    /// Validates a request and queues one job per requested image.
    pub fn enqueue(&self, mut request: GenerateRequest) -> Result<Vec<JobState>> {
        let i = &self.inner;
        request.prompt = request.prompt.trim().to_string();
        if request.prompt.is_empty() {
            return Err(ParamError::EmptyPrompt.into());
        }
        let Some(build) = i.active_build() else {
            return Err(Error::Other("Download a model first (Models tab).".into()));
        };
        if !i.engine_ready() {
            return Err(Error::Other("Set up the engine first (Models tab).".into()));
        }
        let editing = request.parent_id.is_some();
        if let Some(parent) = &request.parent_id {
            let Some(parent) = i.store.get(parent)? else {
                return Err(Error::Other("The image to edit is no longer in the library.".into()));
            };
            params::validate_reference(parent.width, parent.height)?;
            if let Some(selection) = &request.selection {
                if imageops::read_selection(selection, parent.width, parent.height)?.is_none() {
                    return Err(Error::Other("Nothing is selected. Drag or paint over the part to change.".into()));
                }
                // The result has the image's own size, whatever was asked for.
                (request.width, request.height) = (None, None);
            }
        } else if request.selection.is_some() {
            return Err(Error::Other("A selection needs an image to edit.".into()));
        }
        // References are library images (the UI imports a file before using
        // it), so the engine is never pointed at a path outside the app's folder.
        let library = i.cfg.data_dir.join("library");
        for reference in &request.references {
            let path = Path::new(reference);
            if path.parent() != Some(library.as_path()) || !path.is_file() {
                return Err(Error::Other(format!("Reference image is not in the library: {reference}")));
            }
            let (w, h) = imageops::dimensions(path)?;
            params::validate_reference(w, h)?;
        }
        match (request.width, request.height) {
            (Some(w), Some(h)) => {
                params::validate_size(w, h)?;
                if w as u64 * h as u64 > build.max_area() {
                    return Err(Error::Other(format!(
                        "{w} x {h} is more than {} draws: its largest pictures are 2K, about 2048 x 2048. Choose a smaller size.",
                        build.model
                    )));
                }
                // References can be scaled down to fit in memory; a chosen
                // output size cannot.
                let needs = build.estimated_peak_gib(true, (w, h), &[]);
                if i.memory_limit_gib().is_some_and(|limit| needs > limit) {
                    return Err(Error::Other(format!(
                        "{w} x {h} needs about {needs:.0} GB of memory with the {} build, and this Mac has {} GB. Choose a smaller size.",
                        build.label,
                        models::system_ram_gb()
                    )));
                }
            }
            _ if editing || !request.references.is_empty() => {
                // Follow the reference's size.
                request.width = None;
                request.height = None;
            }
            _ => {
                request.width = Some(1024);
                request.height = Some(1024);
            }
        }
        request.steps = request.steps.map(|steps| steps.clamp(1, 50));
        let count = request.count.unwrap_or(1).clamp(1, 8);
        let base_seed = request.seed.unwrap_or_else(random_seed);
        if base_seed > MAX_SEED {
            return Err(Error::Other(format!("The seed must be {MAX_SEED} or lower.")));
        }

        let mut queued = Vec::new();
        for n in 0..count {
            let id = uuid::Uuid::new_v4().to_string();
            let state = JobState {
                id: id.clone(),
                kind: if editing { "edit".into() } else { "generate".into() },
                prompt: request.prompt.clone(),
                status: JobStatus::Queued,
                step: 0,
                total: request.steps.unwrap_or(build.steps),
                error: None,
                parent_id: request.parent_id.clone(),
                created_at: now_ms(),
                started_at: None,
                finished_at: None,
            };
            {
                let mut jobs = i.jobs.lock().unwrap();
                jobs.push(state.clone());
                // Keep the list bounded by forgetting the oldest finished jobs.
                let mut excess = jobs.len().saturating_sub(200);
                jobs.retain(|j| {
                    let finished = matches!(j.status, JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled);
                    let drop = excess > 0 && finished;
                    excess -= drop as usize;
                    !drop
                });
            }
            i.queue
                .lock()
                .unwrap()
                .pending
                .insert(id.clone(), QueuedJob { request: request.clone(), seed: base_seed + n as u64 });
            (i.sink)(Event::Job { job: state.clone() });
            let _ = i.wake.send(id);
            queued.push(state);
        }
        Ok(queued)
    }

    pub fn cancel(&self, id: &str) {
        let i = &self.inner;
        let mut queue = i.queue.lock().unwrap();
        if queue.running.as_deref() == Some(id) {
            // Past the engine, the image exists and only bookkeeping is left:
            // let it finish rather than throw the loaded model away.
            let finishing = i.jobs.lock().unwrap().iter().any(|j| j.id == id && j.status == JobStatus::Finishing);
            if !finishing {
                queue.stop_running = true;
                i.engine.cancel(); // the queue loop marks the job cancelled
            }
        } else if queue.pending.remove(id).is_some() {
            drop(queue);
            i.update_job(id, |j| {
                j.status = JobStatus::Cancelled;
                j.finished_at = Some(now_ms());
            });
        }
    }

    // ---- models ---------------------------------------------------------- //

    /// Downloads a build's pinned revision into the Hugging Face cache and
    /// verifies every file's hash. Progress arrives as `Event::Model`.
    pub fn download_model(&self, id: &str) -> Result<()> {
        let i = self.inner.clone();
        let build = models::build(id).ok_or_else(|| Error::Other(format!("unknown model build: {id}")))?;
        if !i.engine_ready() {
            return Err(Error::Other("Set up the engine first.".into()));
        }
        {
            let mut downloads = i.downloads.lock().unwrap();
            let state = downloads.entry(id.to_string()).or_default();
            if state.downloading {
                return Ok(());
            }
            *state = DownloadState { downloading: true, progress: 0.0, error: None };
        }
        i.emit_model(build);

        let rt = i.rt.clone();
        rt.spawn(async move {
            let dir = models::repo_cache_dir(build.repo);
            if !i.cfg.fake {
                // The placeholder engine downloads nothing and must leave the real cache alone.
                models::remove_partial_downloads(&dir);
            }
            let done = Arc::new(AtomicBool::new(false));
            let poller = {
                let (i, done) = (i.clone(), done.clone());
                tokio::spawn(async move {
                    let expected = build.download_gb as f64 * 1e9;
                    while !done.load(Ordering::SeqCst) {
                        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                        let dir = dir.clone();
                        let size =
                            tokio::task::spawn_blocking(move || models::downloaded_bytes(&dir)).await.unwrap_or(0);
                        let progress = ((size as f64 / expected) as f32).clamp(0.0, 0.99);
                        if let Some(state) = i.downloads.lock().unwrap().get_mut(build.id) {
                            if !state.downloading {
                                break;
                            }
                            // A finished file changes places on disk; never show that as a step back.
                            state.progress = state.progress.max(progress);
                        }
                        i.emit_model(build);
                    }
                })
            };
            let args = ["--download", build.repo, build.revision];
            let result = run_oneshot(&i.python, &i.script, &args, &i.env).await;
            done.store(true, Ordering::SeqCst);
            let _ = poller.await;
            let error = match result {
                Ok(_) => std::fs::write(i.marker(build), marker_text(build)).err().map(|e| e.to_string()),
                Err(e) => Some(e.to_string()),
            };
            i.downloads.lock().unwrap().insert(
                build.id.to_string(),
                DownloadState { downloading: false, progress: if error.is_none() { 1.0 } else { 0.0 }, error },
            );
            i.emit_model(build);
        });
        Ok(())
    }

    // ---- engine setup ---------------------------------------------------- //

    /// Creates the engine's private Python environment with uv and installs
    /// mflux into it: first every dependency from the pinned, hash-checked
    /// list, then mflux itself at its pinned commit with `--no-deps`. Output
    /// streams to the UI as `Event::SetupLog`.
    pub fn setup_engine(&self) -> Result<()> {
        let i = self.inner.clone();
        let Some(uv) = find_program("uv") else {
            return Err(Error::Other(
                "uv is not installed. Install it with `brew install uv` (or see docs.astral.sh/uv), then try again."
                    .into(),
            ));
        };
        if i.setup_running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let rt = i.rt.clone();
        rt.spawn(async move {
            let venv = i.cfg.data_dir.join("venv");
            let python = venv.join("bin/python3");
            let venv_s = venv.to_string_lossy().to_string();
            let python_s = python.to_string_lossy().to_string();
            let spec = mflux_spec();
            let _ = std::fs::remove_file(i.engine_marker());
            let install = |extra: &[&str]| -> Vec<String> {
                let mut args = vec!["pip".to_string(), "install".into(), "--python".into(), python_s.clone()];
                args.extend(extra.iter().map(|a| a.to_string()));
                args
            };
            let mut steps: Vec<Vec<String>> =
                vec![vec!["venv".into(), "--python".into(), "3.12".into(), "--allow-existing".into(), venv_s]];
            if spec == DEFAULT_MFLUX_SPEC {
                let requirements = i.cfg.data_dir.join("engine-requirements.txt");
                if let Err(e) = std::fs::write(&requirements, ENGINE_REQUIREMENTS) {
                    i.setup_running.store(false, Ordering::SeqCst);
                    (i.sink)(Event::SetupDone { ok: false, message: e.to_string() });
                    return;
                }
                steps.push(install(&["--require-hashes", "-r", &requirements.to_string_lossy()]));
                steps.push(install(&["--no-deps", &spec]));
            } else {
                // A different mflux (IDEOGRAM_STUDIO_MFLUX) needs its own
                // dependencies, which the pinned list cannot promise.
                steps.push(install(&[&spec, "huggingface_hub", "pillow"]));
            }
            let mut outcome: std::result::Result<(), String> = Ok(());
            for args in steps {
                (i.sink)(Event::SetupLog { line: format!("$ uv {}", args.join(" ")) });
                match i.run_logged(&uv, &args).await {
                    Ok(true) => {}
                    Ok(false) => {
                        outcome = Err(format!("`uv {}` failed. See the log.", args[..2.min(args.len())].join(" ")));
                        break;
                    }
                    Err(e) => {
                        outcome = Err(e.to_string());
                        break;
                    }
                }
            }
            if outcome.is_ok() {
                match run_oneshot(&python, &i.script, &["--versions"], &i.env).await {
                    Ok(v) => {
                        (i.sink)(Event::SetupLog { line: format!("installed: {v}") });
                        if v["ideogram46"] == false {
                            outcome = Err(format!(
                                "mflux installed, but it has no Ideogram 4.6 model: {}",
                                v["ideogram46_error"].as_str().unwrap_or("unknown error")
                            ));
                        }
                    }
                    Err(e) => outcome = Err(e.to_string()),
                }
            }
            if outcome.is_ok() {
                if let Err(e) = std::fs::write(i.engine_marker(), &spec) {
                    outcome = Err(e.to_string());
                }
            }
            i.setup_running.store(false, Ordering::SeqCst);
            (i.sink)(match outcome {
                Ok(()) => Event::SetupDone { ok: true, message: "Engine is ready.".into() },
                Err(message) => Event::SetupDone { ok: false, message },
            });
        });
        Ok(())
    }
}

fn mflux_spec() -> String {
    std::env::var("IDEOGRAM_STUDIO_MFLUX").unwrap_or_else(|_| DEFAULT_MFLUX_SPEC.to_string())
}

/// What a build's "installed" marker holds. It names the revision, so moving a
/// pin makes the build show as not downloaded until the new files are verified.
fn marker_text(build: &ModelBuild) -> String {
    format!("{}@{}", build.repo, build.revision)
}

impl Inner {
    fn marker(&self, build: &ModelBuild) -> PathBuf {
        self.cfg.data_dir.join("models").join(format!("{}.installed", build.id))
    }

    fn installed(&self, build: &ModelBuild) -> bool {
        std::fs::read_to_string(self.marker(build)).is_ok_and(|m| m == marker_text(build))
            && (self.cfg.fake || models::snapshot_dir(build).is_dir())
    }

    /// Written when engine setup finishes and its self-check passes.
    fn engine_marker(&self) -> PathBuf {
        self.cfg.data_dir.join("engine.installed")
    }

    /// The app's own environment counts once setup completed for the mflux
    /// this build pins, so a half-finished install or an older pin shows as
    /// "not installed". A Python the user supplied is taken as it is.
    fn engine_ready(&self) -> bool {
        self.python.is_file()
            && (self.cfg.fake
                || self.cfg.python.is_some()
                || std::fs::read_to_string(self.engine_marker()).is_ok_and(|m| m == mflux_spec()))
    }

    /// The chosen build if it is installed, else the best installed one.
    fn active_build(&self) -> Option<&'static ModelBuild> {
        let chosen = self.store.setting("active_model").ok().flatten();
        chosen
            .as_deref()
            .and_then(models::build)
            .filter(|b| self.installed(b))
            .or_else(|| models::BUILDS.iter().find(|b| self.installed(b)))
    }

    fn low_memory(&self) -> bool {
        match self.store.setting("low_memory").ok().flatten().as_deref() {
            Some("1") => true,
            Some("0") => false,
            // With plenty of RAM, keep the text encoder loaded: faster prompts.
            _ => {
                let ram = models::system_ram_gb();
                ram != 0 && ram < 48
            }
        }
    }

    /// The most memory one image may be estimated to need, in GiB. No limit
    /// when the Mac's memory is unknown or the engine is the placeholder.
    fn memory_limit_gib(&self) -> Option<f64> {
        let ram = models::system_ram_gb();
        (!self.cfg.fake && ram != 0).then(|| ram as f64 * params::MEMORY_SHARE)
    }

    fn max_pixels(&self, editing: bool) -> Option<u64> {
        let build = self.active_build()?;
        // In low memory mode, which a job too large for the other one runs in.
        let fits = params::max_pixels(self.memory_limit_gib()?, editing, |output, references| {
            build.estimated_peak_gib(true, output, references)
        });
        Some(fits.min(build.max_area()))
    }

    fn emit_model(&self, build: &ModelBuild) {
        let d = self.downloads.lock().unwrap().get(build.id).cloned().unwrap_or_default();
        (self.sink)(Event::Model {
            id: build.id.to_string(),
            installed: self.installed(build),
            downloading: d.downloading,
            progress: d.progress,
            error: d.error,
        });
    }

    fn update_job(&self, id: &str, change: impl FnOnce(&mut JobState)) {
        let updated = {
            let mut jobs = self.jobs.lock().unwrap();
            jobs.iter_mut().find(|j| j.id == id).map(|j| {
                change(j);
                j.clone()
            })
        };
        if let Some(job) = updated {
            (self.sink)(Event::Job { job });
        }
    }

    async fn run_logged(self: &Arc<Self>, program: &Path, args: &[String]) -> Result<bool> {
        let mut child = tokio::process::Command::new(program)
            .args(args)
            .envs(self.env.iter().cloned())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            let me = self.clone();
            readers.push(tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    (me.sink)(Event::SetupLog { line });
                }
            }));
        }
        if let Some(err) = child.stderr.take() {
            let me = self.clone();
            readers.push(tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    (me.sink)(Event::SetupLog { line });
                }
            }));
        }
        let status = child.wait().await?;
        for reader in readers {
            let _ = reader.await;
        }
        Ok(status.success())
    }

    async fn process(self: Arc<Self>, id: &str, job: &QueuedJob) -> Result<Generation> {
        let request = &job.request;
        let build = self.active_build().ok_or_else(|| Error::Other("No model is downloaded.".into()))?;
        // References: the image being edited first, then any extras.
        let parent = match &request.parent_id {
            Some(pid) => Some(self.store.get(pid)?.ok_or_else(|| {
                Error::Other("The image to edit was deleted before this job started.".into())
            })?),
            None => None,
        };
        let mut reference_paths: Vec<PathBuf> = Vec::new();
        if let Some(p) = &parent {
            reference_paths.push(PathBuf::from(&p.path));
        }
        reference_paths.extend(request.references.iter().map(PathBuf::from));
        if reference_paths.iter().any(|p| !p.is_file()) {
            return Err(Error::Other("A reference image was deleted before this job started.".into()));
        }
        let mut temp_files = TempFiles::default();
        // A selected part: the model edits an enlarged patch around it, which
        // is put back through the selection once it is done.
        let mut region = None;
        if let (Some(selection), Some(p)) = (&request.selection, &parent) {
            let dest = self.cfg.data_dir.join("tmp").join(format!("{id}-part.png"));
            temp_files.0.push(dest.clone());
            let (source, selection, out) = (PathBuf::from(&p.path), selection.clone(), dest.clone());
            let max_pixels = self.max_pixels(true).unwrap_or(u64::MAX);
            let cut = tokio::task::spawn_blocking(move || imageops::cut_region(&source, &selection, max_pixels, &out))
                .await
                .map_err(|e| Error::Other(e.to_string()))??;
            region = Some(cut.ok_or_else(|| Error::Other("Nothing is selected.".into()))?);
            reference_paths[0] = dest;
        }
        let mut actual = Vec::new();
        for path in &reference_paths {
            actual.push(imageops::dimensions(path)?);
        }
        // Without a chosen size the output follows the first reference.
        let chosen_size = request.width.zip(request.height);
        // No reference is read at more pixels than the picture being made.
        let output_area = chosen_size.or(actual.first().copied()).map_or(0, |(w, h)| w as u64 * h as u64);
        let sizes: Vec<(u32, u32)> = actual.iter().map(|&size| params::cap_reference(size, output_area)).collect();
        let encoded: Vec<(u32, u32)> = sizes.iter().map(|&(w, h)| params::snap_reference(w, h)).collect();
        let limit = self.memory_limit_gib();
        let output = |references: &[(u32, u32)]| chosen_size.or(references.first().copied()).unwrap_or((1024, 1024));
        let peak = |low_memory: bool, references: &[(u32, u32)]| build.estimated_peak_gib(low_memory, output(references), references);
        // A job too large to fit beside the text encoder runs in low memory
        // mode, whatever the setting says: a few seconds slower, not a Mac
        // out of memory. Qwen-Image-2.1 has no such mode.
        let qwen = build.family == models::Family::Qwen21;
        let low_memory = !qwen && (self.low_memory() || limit.is_some_and(|limit| peak(false, &encoded) > limit));
        self.update_job(id, |j| {
            j.status = JobStatus::Loading;
            j.started_at = Some(now_ms());
        });
        // The worker loads the pinned snapshot folder, never a repo name, so
        // it cannot fetch anything or pick up a different revision.
        let model = if self.cfg.fake { build.repo.into() } else { models::snapshot_dir(build) };
        self.engine.load(&model.to_string_lossy(), low_memory).await?;
        if self.queue.lock().unwrap().stop_running {
            return Err(Error::Cancelled); // asked to stop before there was a worker to stop
        }

        // References over the model's token budget, or too large for this
        // Mac's memory, are scaled down to fit, and with them an edit's output,
        // which is also kept to the largest picture the model draws. The
        // budget is Ideogram's: Qwen-Image-2.1 reads every reference at about
        // a megapixel itself.
        let fitted = params::fit_references(&sizes, |references| {
            let (w, h) = output(references);
            (qwen || params::within_token_budget(references))
                && w as u64 * h as u64 <= build.max_area()
                && limit.map_or(true, |limit| peak(low_memory, references) <= limit)
        });
        let mut source_scaled = false;
        for (n, (path, (w, h))) in reference_paths.iter_mut().zip(fitted).enumerate() {
            if (w, h) == params::snap_reference(actual[n].0, actual[n].1) {
                continue; // the engine reads the file at this size as it is
            }
            let dest = self.cfg.data_dir.join("tmp").join(format!("{id}-ref{n}.png"));
            temp_files.0.push(dest.clone());
            let (src, out) = (path.clone(), dest.clone());
            tokio::task::spawn_blocking(move || imageops::write_resized(&src, &out, w, h))
                .await
                .map_err(|e| Error::Other(e.to_string()))??;
            *path = dest;
            source_scaled |= n == 0;
        }

        let output = self.cfg.data_dir.join("library").join(format!("{id}.png"));
        // The build that runs the job sets the default, not the one that was
        // active when the job was queued.
        let steps = request.steps.unwrap_or(build.steps);
        // A region edit keeps the rest of the image by construction.
        let want_snapback = parent.is_some() && region.is_none() && request.snapback.unwrap_or(true);
        let engine_job = EngineJob {
            id: id.to_string(),
            // The library keeps the instruction as it was typed.
            prompt: match region {
                Some(_) => imageops::region_prompt(&request.prompt),
                None => request.prompt.clone(),
            },
            size: request.width.zip(request.height),
            seed: job.seed,
            steps,
            references: reference_paths.clone(),
            snapback: want_snapback,
            output: output.clone(),
        };

        let (tx, mut rx) = unbounded_channel::<Progress>();
        let me = self.clone();
        let job_id = id.to_string();
        let forward = tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                me.update_job(&job_id, |j| {
                    j.status = JobStatus::Running;
                    j.step = p.step;
                    j.total = p.total;
                });
            }
        });
        self.update_job(id, |j| j.status = JobStatus::Running);
        let result = self.engine.generate(&engine_job, tx).await;
        let _ = forward.await;
        let out = result?;

        self.update_job(id, |j| j.status = JobStatus::Finishing);
        let thumb = self.cfg.data_dir.join("thumbs").join(format!("{id}.jpg"));
        // Snapback in Rust when the engine did not do it itself and the edit
        // kept the source's size (the source was not scaled for the budget).
        let rust_snapback = want_snapback && !out.snapback_applied && !source_scaled;
        let source_path = parent.as_ref().map(|p| PathBuf::from(&p.path));
        let (output_c, thumb_c) = (output.clone(), thumb.clone());
        let (width, height, snapped) = tokio::task::spawn_blocking(move || -> Result<(u32, u32, bool)> {
            let mut snapped = false;
            if let (Some((plan, mask)), Some(source_path)) = (&region, &source_path) {
                let source = image::open(source_path)?.to_rgb8();
                let patch = image::open(&output_c)?.to_rgb8();
                imageops::paste_region(&source, &patch, plan, mask).save_with_format(&output_c, image::ImageFormat::Png)?;
                snapped = true;
            } else if let (true, Some(source_path)) = (rust_snapback, source_path) {
                let source = image::open(&source_path)?.to_rgb8();
                let edited = image::open(&output_c)?.to_rgb8();
                if let Some((blended, _)) = imageops::snapback(&source, &edited, Default::default()) {
                    blended.save_with_format(&output_c, image::ImageFormat::Png)?;
                    snapped = true;
                }
            }
            imageops::write_thumbnail(&output_c, &thumb_c, 640)?;
            let (w, h) = imageops::dimensions(&output_c)?;
            Ok((w, h, snapped))
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))??;

        let generation = Generation {
            id: id.to_string(),
            created_at: now_ms(),
            kind: if parent.is_some() { "edit".into() } else { "generate".into() },
            prompt: request.prompt.clone(),
            width,
            height,
            seed: job.seed as i64,
            steps,
            model: build.id.to_string(),
            parent_id: parent.map(|p| p.id),
            references: request.references.clone(),
            path: output.to_string_lossy().to_string(),
            thumb: thumb.to_string_lossy().to_string(),
            seconds: out.seconds,
            snapback: out.snapback_applied || snapped,
            favorite: false,
        };
        self.store.insert(&generation)?;
        Ok(generation)
    }
}
