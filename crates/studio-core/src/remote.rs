//! What an assistant may ask of the running app, and the socket it asks over.
//!
//! The app listens on a Unix socket in its data folder. A caller sends one
//! `Call` per line and gets one `Reply` line back. The only caller is the MCP
//! server in `mcp.rs`, a separate process that the assistant's own app starts:
//! it forwards every tool call here, so there is one queue, one model in
//! memory and one library, the app's.
//!
//! An assistant can make and edit images, give one another shape, look at the
//! library and bring an image file into it. It cannot delete anything, set up the engine or
//! download a model: those stay with the person.

use crate::store::Generation;
use crate::studio::{GenerateRequest, JobState, JobStatus, Reshaped, Studio};
use crate::{params, Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

/// The socket's file name inside the app's data folder.
pub const SOCKET_NAME: &str = "assistant.sock";

/// How long a call waits for its images before it answers "not finished yet".
/// Assistants' apps give up on a tool call after a while (Codex after 60 s by
/// default), so a long job is collected with `wait_for_images` instead.
const WAIT: Duration = Duration::from_secs(40);

/// How long a call waits when the models take turns (see `run`). The language
/// model is out of memory for the wait, so "not finished yet" would only bring
/// it back while the picture is still being drawn. Four 2K images take about
/// 20 minutes.
const TURN_WAIT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Serialize, Deserialize)]
pub struct Call {
    pub tool: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
    /// Set by `local-studio --mcp --take-turns`: the assistant is a language
    /// model that LM Studio or Bionic runs on this Mac, and the two models do
    /// not fit in memory together.
    #[serde(default)]
    pub take_turns: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    /// Library images for the assistant to look at, as absolute paths.
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub is_error: bool,
}

impl Reply {
    pub fn error(text: impl Into<String>) -> Reply {
        Reply { text: text.into(), images: vec![], is_error: true }
    }
}

// The doc comments on these fields are what the assistant reads as each
// argument's description.

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct GenerateArgs {
    /// A full description of the finished picture: subject, setting, composition, light and
    /// style; for a design also the layout, colours and lettering. Put every piece of text the
    /// picture should show in quotes, "straight" or “curly”: if you write these arguments as a
    /// JSON string yourself, use curly ones, which need no escaping. Call reference images
    /// "image 1", "image 2".
    pub prompt: String,
    /// Shape as "W:H", for example "1:1", "4:5", "9:16" or "16:9". Default "1:1". With
    /// reference images and neither this nor `size` given, the picture takes the first
    /// reference's size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<String>,
    /// "1K" (about one megapixel, the default) or "2K" (four times the pixels and several
    /// times the wait).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// How many variations to make, 1 to 4, each with its own seed. Default 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// Seed for a repeatable result. Random when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Ids of library images to draw from, at most 5. The prompt refers to them as
    /// "image 1", "image 2", in this order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_image_ids: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct EditArgs {
    /// Id of the library image to change. The result is a new image; this one is kept.
    pub image_id: String,
    /// One change, and what to keep, for example: make the mug glossy cobalt blue, keep
    /// everything else the same. To replace text, quote the old text and the new, in "straight"
    /// or “curly” quotes.
    pub instruction: String,
    /// How many tries to make, 1 to 4, each with its own seed. Default 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// Seed for a repeatable result. Random when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Put back the pixels the edit did not visibly change, so the rest of the picture stays
    /// exactly as it was. Default true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_untouched_pixels: Option<bool>,
    /// Ids of further library images to draw from, at most 5. The image being edited is
    /// "image 1"; these follow as "image 2", "image 3".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_image_ids: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ShapeArgs {
    /// Id of the library image. The result is a new image; this one is kept.
    pub image_id: String,
    /// The new shape as "W:H", for example "1:1", "4:5", "9:16" or "16:9".
    pub aspect_ratio: String,
    /// "1K" (about one megapixel, the default) or "2K".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// How many tries to make, 1 to 4, each with its own seed. Default 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// Seed for a repeatable result. Random when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct WaitArgs {
    /// The job ids a `generate_image` or `edit_image` call reported as not finished.
    pub job_ids: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ListArgs {
    /// How many images to list, newest first. Default 20, at most 100.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// How many of the newest images to skip. Default 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ImageArgs {
    /// Id of a library image.
    pub image_id: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ImportArgs {
    /// Absolute path of an image file on this Mac (PNG, JPEG or WebP).
    pub path: String,
}

/// Starts answering calls on `socket`. Call from inside the tokio runtime, as
/// with `Studio::start`.
pub fn serve(studio: Studio, socket: &Path) -> std::io::Result<()> {
    if std::os::unix::net::UnixStream::connect(socket).is_ok() {
        // Another copy of the app is answering there. Leave it to it.
        return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "another copy of the app is running"));
    }
    // A file left behind by a copy that is gone would make the bind fail.
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(connection(studio.clone(), stream));
        }
    });
    Ok(())
}

async fn connection(studio: Studio, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let reply = match serde_json::from_str::<Call>(&line) {
            Ok(request) => call(&studio, request).await,
            Err(e) => Reply::error(format!("Not a call: {e}")),
        };
        let mut out = serde_json::to_vec(&reply).unwrap_or_default();
        out.push(b'\n');
        if write.write_all(&out).await.is_err() {
            break;
        }
    }
}

/// Carries out one call. A failure is a reply too, for the assistant to read.
pub async fn call(studio: &Studio, request: Call) -> Reply {
    call_within(studio, request, WAIT).await
}

/// `call` with the wait for images given, so that a test need not take `WAIT`.
pub async fn call_within(studio: &Studio, request: Call, patience: Duration) -> Reply {
    run(studio, request, patience).await.unwrap_or_else(|e| Reply::error(e.to_string()))
}

/// Carries out a call, with the models taking turns in memory when it asks for
/// that and draws: the language model is unloaded first, the call waits for its
/// pictures however long they take, and the image model is unloaded before the
/// answer goes back. The assistant's app loads its model again by itself when
/// it reads the answer (Bionic 1.2.6 does; a chat in LM Studio 0.4.31 does not).
async fn run(studio: &Studio, request: Call, patience: Duration) -> Result<Reply> {
    let idle = || studio.list_jobs().iter().all(|j| finished(j.status));
    let draws = match request.tool.as_str() {
        "generate_image" | "edit_image" | "change_shape" => true,
        "wait_for_images" => !idle(),
        _ => false,
    };
    if !(request.take_turns && draws) {
        return answer(studio, request, patience).await;
    }
    free_language_models().await?;
    let reply = answer(studio, request, TURN_WAIT).await;
    // Not while the person has a job of their own running in the window.
    if idle() {
        studio.unload_model().await?;
    }
    reply
}

/// Unloads every model LM Studio or Bionic holds, with LM Studio's command line
/// tool: whichever of the two apps is running answers it.
async fn free_language_models() -> Result<()> {
    let lms = std::env::var_os("LOCAL_STUDIO_LMS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".lmstudio/bin/lms"));
    let failed = |why: String| Error::Other(format!("The language model could not be unloaded to make room ({}): {why}", lms.display()));
    let done = tokio::process::Command::new(&lms).args(["unload", "--all"]).output().await.map_err(|e| failed(e.to_string()))?;
    match done.status.success() {
        true => Ok(()),
        false => Err(failed(String::from_utf8_lossy(&done.stderr).trim().to_string())),
    }
}

async fn answer(studio: &Studio, request: Call, patience: Duration) -> Result<Reply> {
    fn args<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T> {
        serde_json::from_value(value).map_err(|e| Error::Other(format!("Arguments not understood: {e}")))
    }
    match request.tool.as_str() {
        "studio_status" => Ok(Reply { text: status(studio), ..Default::default() }),
        "generate_image" => generate(studio, args(request.arguments)?, patience).await,
        "edit_image" => edit(studio, args(request.arguments)?, patience).await,
        "change_shape" => {
            let a: ShapeArgs = args(request.arguments)?;
            let (aspect, base) = (parse_aspect(&a.aspect_ratio)?, parse_tier(a.size.as_deref().unwrap_or("1K"))?);
            match studio.reshape(&a.image_id, aspect, base, Some(a.count.unwrap_or(1).clamp(1, 4)), a.seed).await? {
                Reshaped::Queued { jobs } => Ok(wait(studio, jobs.into_iter().map(|j| j.id).collect(), patience).await),
                Reshaped::Resized { generation } => {
                    studio.announce(&generation);
                    Ok(Reply { text: describe(&generation, true), images: vec![generation.path], is_error: false })
                }
            }
        }
        "wait_for_images" => {
            let WaitArgs { job_ids } = args(request.arguments)?;
            Ok(wait(studio, job_ids, patience).await)
        }
        "list_images" => list(studio, args(request.arguments)?),
        "get_image" => {
            let ImageArgs { image_id } = args(request.arguments)?;
            let image = library_image(studio, &image_id)?;
            Ok(Reply { text: describe(&image, true), images: vec![image.path], is_error: false })
        }
        "import_image" => {
            let ImportArgs { path } = args(request.arguments)?;
            let path = PathBuf::from(path);
            if !path.is_file() {
                return Err(Error::Other(format!("There is no file at {}. Give the absolute path of an image file on this Mac.", path.display())));
            }
            let image = studio.import_image(path).await?;
            // The app's window learns of new images through this event.
            studio.announce(&image);
            let text = format!("{}\nUse this id in reference_image_ids, or as image_id in edit_image.", describe(&image, false));
            Ok(Reply { text, images: vec![image.path], is_error: false })
        }
        other => Err(Error::Other(format!("There is no tool named {other}."))),
    }
}

fn status(studio: &Studio) -> String {
    let s = studio.status();
    let model = s.active_model.as_deref().and_then(|id| s.models.iter().find(|m| m.build.id == id));
    let fits = |side: u64| s.max_pixels.map_or(true, |max| side * side <= max);
    let sizes: Vec<&str> = [("1K", 1024), ("2K", 2048), ("4K", 4096)].iter().filter(|t| fits(t.1)).map(|t| t.0).collect();
    let jobs = studio.list_jobs();
    let waiting = jobs.iter().filter(|j| j.status == JobStatus::Queued).count();
    let running: Vec<String> = jobs.iter().filter(|j| !finished(j.status) && j.status != JobStatus::Queued).map(progress).collect();
    [
        match s.engine_ready {
            true => "Engine: ready.".to_string(),
            false => "Engine: not set up. The person does this in the app: Models, then \"Set up engine\".".to_string(),
        },
        match model {
            Some(m) => format!("Model: {}, {} build.", m.build.model, m.build.label),
            None => "Model: none downloaded. The person does this in the app: Models, then Download.".to_string(),
        },
        format!("This Mac: {} GB of memory. Sizes that fit: {}.", s.ram_gb, sizes.join(", ")),
        match running.is_empty() && waiting == 0 {
            true => "Queue: empty.".to_string(),
            false => format!("Queue: {} waiting. {}", waiting, running.join(" ")),
        },
    ]
    .join("\n")
}

async fn generate(studio: &Studio, a: GenerateArgs, patience: Duration) -> Result<Reply> {
    let references = reference_paths(studio, &a.reference_image_ids)?;
    let follow_reference = !references.is_empty() && a.aspect_ratio.is_none() && a.size.is_none();
    let size = match follow_reference {
        true => None,
        false => Some(output_size(a.aspect_ratio.as_deref().unwrap_or("1:1"), a.size.as_deref().unwrap_or("1K"))?),
    };
    let jobs = studio.enqueue(GenerateRequest {
        prompt: straight_quotes(&a.prompt),
        width: size.map(|s| s.0),
        height: size.map(|s| s.1),
        seed: a.seed,
        count: Some(a.count.unwrap_or(1).clamp(1, 4)),
        references,
        ..Default::default()
    })?;
    Ok(wait(studio, jobs.into_iter().map(|j| j.id).collect(), patience).await)
}

async fn edit(studio: &Studio, a: EditArgs, patience: Duration) -> Result<Reply> {
    let jobs = studio.enqueue(GenerateRequest {
        prompt: straight_quotes(&a.instruction),
        seed: a.seed,
        count: Some(a.count.unwrap_or(1).clamp(1, 4)),
        parent_id: Some(library_image(studio, &a.image_id)?.id),
        references: reference_paths(studio, &a.reference_image_ids)?,
        snapback: a.keep_untouched_pixels,
        ..Default::default()
    })?;
    Ok(wait(studio, jobs.into_iter().map(|j| j.id).collect(), patience).await)
}

/// The library as a list, one line an image. With every whole prompt, forty
/// images came to 50,000 characters, more than Bionic passes on to its model.
fn list(studio: &Studio, a: ListArgs) -> Result<Reply> {
    let (limit, offset) = (a.limit.unwrap_or(20).clamp(1, 100), a.offset.unwrap_or(0));
    let images = studio.list_generations(limit, offset)?;
    let Some(first) = images.first() else {
        return Ok(Reply { text: "No images here.".into(), ..Default::default() });
    };
    // Every library file is <id>.png in one folder, so the folder is said once.
    let folder = Path::new(&first.path).parent().unwrap_or(Path::new("")).display();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let mut lines = vec![format!("Newest first. The file of an image is {folder}/<id>.png. get_image shows one with its whole prompt.")];
    lines.extend(images.iter().map(|g| line(g, now)));
    if images.len() as u32 == limit {
        lines.push(format!("There may be more: list_images with offset {}.", offset + limit));
    }
    Ok(Reply { text: lines.join("\n"), ..Default::default() })
}

/// One image on one line: id, what it is, size, age and the start of its prompt.
fn line(g: &Generation, now_ms: i64) -> String {
    let resized = matches!(g.kind.as_str(), "upscale" | "resize");
    let what = match (&g.parent_id, g.kind.as_str()) {
        (_, "import") => "imported".to_string(),
        (Some(parent), _) if resized => format!("resized from {parent}"),
        (Some(parent), _) => format!("edit of {parent}"),
        _ => "generated".to_string(),
    };
    let minutes = (now_ms - g.created_at).max(0) / 60_000;
    let age = match minutes {
        0 => "just now".to_string(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    };
    let mut text = format!("{} | {what} | {} x {} | {age}", g.id, g.width, g.height);
    // A resized image carries a note, not a prompt of its own.
    if !resized && !g.prompt.is_empty() {
        let prompt = g.prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        let cut: String = prompt.chars().take(100).collect();
        text.push_str(&format!(" | {cut}{}", if cut.len() < prompt.len() { "…" } else { "" }));
    }
    text
}

/// Lettering may be given in curly quotes; the image models get straight ones.
/// An assistant that writes its arguments as a JSON string (Bionic's
/// call_mcp_tool) breaks that string with every straight quote it forgets to
/// escape: 7 of 36 drawing calls in the sessions looked at never arrived here.
fn straight_quotes(text: &str) -> String {
    text.replace(['“', '”'], "\"")
}

fn library_image(studio: &Studio, id: &str) -> Result<Generation> {
    studio.generation(id)?.ok_or_else(|| Error::Other(format!("There is no image with id {id} in the library.")))
}

fn reference_paths(studio: &Studio, ids: &[String]) -> Result<Vec<String>> {
    if ids.len() > 5 {
        return Err(Error::Other("At most 5 reference images.".into()));
    }
    ids.iter().map(|id| Ok(library_image(studio, id)?.path)).collect()
}

fn output_size(aspect: &str, tier: &str) -> Result<(u32, u32)> {
    let (ratio, base) = (parse_aspect(aspect)?, parse_tier(tier)?);
    Ok(params::size_for(ratio.0, ratio.1, base))
}

fn parse_aspect(aspect: &str) -> Result<(u32, u32)> {
    aspect
        .split_once(':')
        .and_then(|(w, h)| Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?)))
        .filter(|&(w, h)| w > 0 && h > 0)
        .ok_or_else(|| Error::Other(format!("aspect_ratio must look like \"4:5\", not \"{aspect}\".")))
}

/// The side of the square with a tier's area, as `params::size_for` takes it.
fn parse_tier(tier: &str) -> Result<u32> {
    match tier.to_ascii_uppercase().as_str() {
        "1K" => Ok(1024),
        "2K" => Ok(2048),
        "4K" => Ok(4096),
        _ => Err(Error::Other(format!("size must be \"1K\" or \"2K\", not \"{tier}\"."))),
    }
}

fn finished(status: JobStatus) -> bool {
    matches!(status, JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled)
}

fn progress(job: &JobState) -> String {
    match job.status {
        JobStatus::Queued => format!("Job {}: waiting in the queue.", job.id),
        JobStatus::Loading => format!("Job {}: loading the model.", job.id),
        _ => format!("Job {}: step {} of {}.", job.id, job.step, job.total),
    }
}

/// Waits until every job has ended or `patience` is over, then says where each stands.
async fn wait(studio: &Studio, ids: Vec<String>, patience: Duration) -> Reply {
    let deadline = Instant::now() + patience;
    loop {
        let jobs = studio.list_jobs();
        let running = ids.iter().any(|id| jobs.iter().any(|j| &j.id == id && !finished(j.status)));
        if !running || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let jobs = studio.list_jobs();
    let (mut lines, mut images, mut unfinished) = (Vec::new(), Vec::new(), Vec::new());
    for id in &ids {
        let job = jobs.iter().find(|j| &j.id == id);
        match (job, job.map(|j| j.status)) {
            (Some(job), Some(JobStatus::Failed)) => {
                lines.push(format!("Job {id} failed: {}", job.error.as_deref().unwrap_or("no reason given")));
            }
            (Some(_), Some(JobStatus::Cancelled)) => lines.push(format!("Job {id} was cancelled in the app.")),
            (Some(job), Some(status)) if !finished(status) => {
                lines.push(progress(job));
                unfinished.push(id.clone());
            }
            // Done, or finished so long ago that the queue has forgotten it:
            // a finished job's image has the job's id.
            _ => match studio.generation(id) {
                Ok(Some(image)) => {
                    lines.push(describe(&image, false));
                    images.push(image.path);
                }
                _ => lines.push(format!("There is no job or image with id {id}.")),
            },
        }
    }
    if !unfinished.is_empty() {
        lines.push(format!(
            "Not finished yet. Call wait_for_images with job_ids {} to collect the rest.",
            serde_json::to_string(&unfinished).unwrap_or_default()
        ));
    }
    Reply { text: lines.join("\n"), images, is_error: false }
}

fn describe(g: &Generation, with_prompt: bool) -> String {
    // Resampled from its parent, not drawn by the model.
    let resized = matches!(g.kind.as_str(), "upscale" | "resize");
    let mut text = match g.kind.as_str() {
        "import" => format!("Image {} (imported): {} x {}.", g.id, g.width, g.height),
        _ if resized => format!("Image {} (resized, not redrawn): {} x {}.", g.id, g.width, g.height),
        kind => format!(
            "Image {} ({}): {} x {}, seed {}, {} steps, {} build, {:.0} s.",
            g.id,
            if kind == "edit" { "edit" } else { "generated" },
            g.width,
            g.height,
            g.seed,
            g.steps,
            g.model,
            g.seconds
        ),
    };
    if with_prompt && !g.prompt.is_empty() && !resized {
        let label = match g.kind.as_str() {
            "edit" => "Instruction",
            "import" => "Imported from",
            _ => "Prompt",
        };
        text.push_str(&format!("\n{label}: {}", g.prompt));
    }
    if let Some(parent) = &g.parent_id {
        text.push_str(&format!("\n{} image {parent}.", if resized { "Resized from" } else { "Edited from" }));
    }
    text.push_str(&format!("\nFile: {}", g.path));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_come_from_a_shape_and_a_tier() {
        assert_eq!(output_size("1:1", "1K").unwrap(), (1024, 1024));
        assert_eq!(output_size("16:9", "1k").unwrap(), params::size_for(16, 9, 1024));
        assert_eq!(output_size(" 4 : 5 ", "2K").unwrap(), params::size_for(4, 5, 2048));
        for (aspect, tier) in [("wide", "1K"), ("16x9", "1K"), ("0:1", "1K"), ("1:1", "8K")] {
            assert!(output_size(aspect, tier).is_err(), "{aspect} {tier}");
        }
    }

    #[test]
    fn a_list_line_stays_short_and_lettering_gets_straight_quotes() {
        let hour = 3_600_000;
        let mut g = Generation {
            id: "a1".into(),
            created_at: 10 * hour,
            kind: "generate".into(),
            prompt: format!("A poster\nthat reads \"SALE\". {}", "Long. ".repeat(500)),
            width: 832,
            height: 1248,
            seed: 1,
            steps: 12,
            model: "8bit".into(),
            parent_id: None,
            references: vec![],
            path: "/library/a1.png".into(),
            thumb: String::new(),
            seconds: 30.0,
            snapback: false,
            favorite: false,
        };
        let listed = line(&g, 13 * hour);
        assert!(listed.starts_with("a1 | generated | 832 x 1248 | 3 h ago | A poster that reads \"SALE\". Long."), "{listed}");
        assert!(listed.ends_with('…') && listed.chars().count() < 150, "{listed}");

        (g.kind, g.parent_id, g.prompt) = ("edit".into(), Some("b2".into()), "Make it blue".into());
        assert_eq!(line(&g, 10 * hour + 120_000), "a1 | edit of b2 | 832 x 1248 | 2 min ago | Make it blue");
        (g.kind, g.prompt) = ("resize".into(), "Resized to 2K".into());
        assert_eq!(line(&g, 60 * hour), "a1 | resized from b2 | 832 x 1248 | 2 d ago");
        (g.kind, g.parent_id, g.prompt) = ("import".into(), None, "vial.png".into());
        assert_eq!(line(&g, 10 * hour), "a1 | imported | 832 x 1248 | just now | vial.png");

        assert_eq!(straight_quotes("A sign that reads “OPEN”, it's lit"), "A sign that reads \"OPEN\", it's lit");
    }
}
