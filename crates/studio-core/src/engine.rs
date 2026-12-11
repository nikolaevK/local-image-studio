//! The engine boundary. The app only knows the `Engine` trait; the first
//! implementation drives a Python worker (mflux on Apple MLX) over JSON lines.
//! A native engine (stable-diffusion.cpp via FFI) can replace it later without
//! touching the queue, the store or the UI.

use crate::{Error, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::Mutex;

/// The worker script is compiled into the binary and written next to the app's
/// data on start, so there is nothing to locate or bundle separately.
pub const WORKER_SOURCE: &str = include_str!("../../../worker/worker.py");

#[derive(Debug, Clone)]
pub struct EngineJob {
    pub id: String,
    pub prompt: String,
    /// `None` on an edit means "same size as the reference".
    pub size: Option<(u32, u32)>,
    pub seed: u64,
    pub steps: u32,
    pub references: Vec<PathBuf>,
    pub snapback: bool,
    pub output: PathBuf,
}

#[derive(Debug, Clone)]
pub struct EngineOutput {
    pub path: PathBuf,
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    /// True when the engine already ran its own snapback pass.
    pub snapback_applied: bool,
}

/// `step` is the sampling step now being computed, counted from 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Progress {
    pub step: u32,
    pub total: u32,
}

#[async_trait]
pub trait Engine: Send + Sync {
    /// Loads a model build. A no-op when that build is already loaded.
    async fn load(&self, model: &str, low_memory: bool) -> Result<()>;
    /// Text to image, or an edit when the job carries reference images.
    async fn generate(&self, job: &EngineJob, progress: UnboundedSender<Progress>) -> Result<EngineOutput>;
    /// Stops whatever is running. The in-flight call returns an error.
    fn cancel(&self);
    /// Frees the model's memory.
    async fn unload(&self) -> Result<()>;
}

struct Io {
    stdin: ChildStdin,
    events: UnboundedReceiver<Value>,
    loaded: Option<(String, bool)>,
}

pub struct WorkerEngine {
    python: PathBuf,
    script: PathBuf,
    env: Vec<(String, String)>,
    io: Mutex<Option<Io>>,
    child: Arc<StdMutex<Option<Child>>>,
    log: Arc<StdMutex<VecDeque<String>>>,
    /// Runtime to reap killed workers on; `cancel` may be called off-runtime.
    rt: Option<tokio::runtime::Handle>,
}

impl WorkerEngine {
    pub fn new(python: impl Into<PathBuf>, script: impl Into<PathBuf>, env: Vec<(String, String)>) -> Self {
        Self {
            python: python.into(),
            script: script.into(),
            env,
            io: Mutex::new(None),
            child: Arc::new(StdMutex::new(None)),
            log: Arc::new(StdMutex::new(VecDeque::new())),
            rt: tokio::runtime::Handle::try_current().ok(),
        }
    }

    pub fn python(&self) -> &Path {
        &self.python
    }

    /// Last lines the worker wrote to stderr, for error messages and the log view.
    pub fn log_tail(&self, lines: usize) -> String {
        let log = self.log.lock().unwrap();
        let skip = log.len().saturating_sub(lines);
        log.iter().skip(skip).cloned().collect::<Vec<_>>().join("\n")
    }

    fn kill_child(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.start_kill();
            // Reap it in the background so it does not linger as a zombie.
            let handle = self.rt.clone().or_else(|| tokio::runtime::Handle::try_current().ok());
            if let Some(handle) = handle {
                handle.spawn(async move {
                    let _ = child.wait().await;
                });
            }
        }
    }

    fn child_alive(&self) -> bool {
        match self.child.lock().unwrap().as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    async fn spawn(&self) -> Result<Io> {
        self.kill_child();
        if !self.python.exists() {
            return Err(Error::Engine(format!(
                "Python for the engine was not found at {}. Run engine setup first.",
                self.python.display()
            )));
        }
        let mut child = Command::new(&self.python)
            .arg("-u")
            .arg(&self.script)
            .envs(self.env.iter().cloned())
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Engine(format!("could not start the engine worker: {e}")))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        *self.child.lock().unwrap() = Some(child);

        let (tx, events) = unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(value) = serde_json::from_str::<Value>(&line) {
                    if tx.send(value).is_err() {
                        break;
                    }
                }
            }
        });

        let log = self.log.clone();
        tokio::spawn(async move {
            // Keep finished lines for the log. Progress bars redraw themselves
            // with '\r'; those partial lines are dropped.
            let mut buf = [0u8; 4096];
            let mut current: Vec<u8> = Vec::new();
            loop {
                let n = match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                for &byte in &buf[..n] {
                    match byte {
                        b'\r' => current.clear(),
                        b'\n' => {
                            let line = String::from_utf8_lossy(&current).trim().to_string();
                            current.clear();
                            if !line.is_empty() {
                                let mut log = log.lock().unwrap();
                                if log.len() >= 300 {
                                    log.pop_front();
                                }
                                log.push_back(line);
                            }
                        }
                        _ => current.push(byte),
                    }
                }
            }
        });

        let mut io = Io { stdin, events, loaded: None };
        // The worker says "ready" once Python is up.
        let ready = tokio::time::timeout(std::time::Duration::from_secs(90), async {
            loop {
                match io.events.recv().await {
                    Some(v) if v["event"] == "ready" => return true,
                    Some(_) => continue,
                    None => return false,
                }
            }
        })
        .await
        .unwrap_or(false);
        if !ready {
            self.kill_child();
            return Err(Error::Engine(format!("the engine worker did not start.\n{}", self.log_tail(15))));
        }
        Ok(io)
    }

    async fn send(io: &mut Io, value: &Value) -> Result<()> {
        let mut line = serde_json::to_string(value).map_err(|e| Error::Other(e.to_string()))?;
        line.push('\n');
        io.stdin.write_all(line.as_bytes()).await?;
        io.stdin.flush().await?;
        Ok(())
    }

    /// The worker went away mid-call: it crashed, or `cancel` stopped it.
    fn died(&self, guard: &mut Option<Io>) -> Error {
        *guard = None;
        self.kill_child();
        Error::Engine(format!("the engine worker stopped unexpectedly.\n{}", self.log_tail(15)))
    }
}

#[async_trait]
impl Engine for WorkerEngine {
    async fn load(&self, model: &str, low_memory: bool) -> Result<()> {
        let mut guard = self.io.lock().await;
        let wanted = (model.to_string(), low_memory);
        let reusable = match guard.as_ref() {
            // A worker that holds another build is replaced, not reloaded: a
            // fresh process is the only way to be sure the old weights are gone.
            Some(io) => self.child_alive() && io.loaded.as_ref().map_or(true, |l| *l == wanted),
            None => false,
        };
        if !reusable {
            *guard = None;
            *guard = Some(self.spawn().await?);
        }
        let io = guard.as_mut().unwrap();
        if io.loaded.as_ref() == Some(&wanted) {
            return Ok(());
        }
        if Self::send(io, &json!({"cmd": "load", "model": model, "low_memory": low_memory})).await.is_err() {
            return Err(self.died(&mut guard));
        }
        loop {
            match io.events.recv().await {
                Some(v) if v["event"] == "loaded" => {
                    io.loaded = Some(wanted);
                    return Ok(());
                }
                Some(v) if v["event"] == "error" => {
                    let message = v["message"].as_str().unwrap_or("unknown error").to_string();
                    return Err(Error::Engine(format!("could not load the model: {message}")));
                }
                Some(_) => continue,
                None => return Err(self.died(&mut guard)),
            }
        }
    }

    async fn generate(&self, job: &EngineJob, progress: UnboundedSender<Progress>) -> Result<EngineOutput> {
        let mut guard = self.io.lock().await;
        let Some(io) = guard.as_mut() else {
            return Err(Error::Engine("no model is loaded".into()));
        };
        // Drop anything left over from loading.
        while io.events.try_recv().is_ok() {}
        let refs: Vec<String> = job.references.iter().map(|p| p.to_string_lossy().to_string()).collect();
        let cmd = json!({
            "cmd": "generate",
            "id": job.id,
            "prompt": job.prompt,
            "seed": job.seed,
            "steps": job.steps,
            "width": job.size.map(|s| s.0),
            "height": job.size.map(|s| s.1),
            "reference_images": refs,
            "snapback": job.snapback,
            "output": job.output.to_string_lossy(),
        });
        if Self::send(io, &cmd).await.is_err() {
            return Err(self.died(&mut guard));
        }
        loop {
            let Some(v) = io.events.recv().await else {
                return Err(self.died(&mut guard));
            };
            match v["event"].as_str() {
                Some("progress") => {
                    let step = v["step"].as_u64().unwrap_or(0) as u32;
                    let total = v["total"].as_u64().unwrap_or(0) as u32;
                    let _ = progress.send(Progress { step, total });
                }
                Some("done") => {
                    return Ok(EngineOutput {
                        path: job.output.clone(),
                        seconds: v["seconds"].as_f64().unwrap_or(0.0),
                        width: v["width"].as_u64().unwrap_or(0) as u32,
                        height: v["height"].as_u64().unwrap_or(0) as u32,
                        snapback_applied: v["snapback_applied"].as_bool().unwrap_or(false),
                    });
                }
                Some("error") => {
                    let message = v["message"].as_str().unwrap_or("unknown error").to_string();
                    return Err(Error::Engine(message));
                }
                _ => continue,
            }
        }
    }

    fn cancel(&self) {
        // mflux has no cooperative cancel, so stop the process. The next job
        // starts a fresh worker and reloads the model.
        self.kill_child();
    }

    async fn unload(&self) -> Result<()> {
        // Ending the process is the only way to be sure the memory is returned.
        self.kill_child();
        *self.io.lock().await = None;
        Ok(())
    }
}

/// Runs the worker in a one-shot mode and returns the JSON line it printed.
pub async fn run_oneshot(python: &Path, script: &Path, args: &[&str], env: &[(String, String)]) -> Result<Value> {
    let output = Command::new(python)
        .arg("-u")
        .arg(script)
        .args(args)
        .envs(env.iter().cloned())
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| Error::Engine(format!("could not start the engine worker: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let last = stdout.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok());
    match last {
        Some(v) if v["event"] == "error" => {
            Err(Error::Engine(v["message"].as_str().unwrap_or("unknown error").to_string()))
        }
        Some(v) => Ok(v),
        None => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(12).collect();
            Err(Error::Engine(format!(
                "the engine worker gave no answer.\n{}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            )))
        }
    }
}
