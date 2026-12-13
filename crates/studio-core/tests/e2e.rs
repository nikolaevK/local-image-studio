//! End-to-end test of the whole core against the placeholder engine:
//! real worker process, real protocol, real queue, real SQLite, no model.
//! Needs a Python with Pillow: `python3` on PATH, or the one named by
//! IDEOGRAM_STUDIO_PYTHON (for example the app's own engine environment).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use studio_core::{Config, Event, GenerateRequest, JobStatus, Studio};

type Events = Arc<Mutex<Vec<Event>>>;

fn start(name: &str) -> (Studio, Events, PathBuf) {
    let dir = std::env::temp_dir().join(format!("local-studio-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::env::set_var("IDEOGRAM_STUDIO_FAKE_STEP", "0.05");
    std::env::set_var("IDEOGRAM_STUDIO_FAKE_LOAD", "0.1");
    std::env::set_var("IDEOGRAM_STUDIO_FAKE_DOWNLOAD", "0.2");
    let events: Events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let studio = Studio::start(
        Config { data_dir: dir.clone(), python: std::env::var_os("IDEOGRAM_STUDIO_PYTHON").map(PathBuf::from), fake: true },
        Box::new(move |e| sink.lock().unwrap().push(e)),
    )
    .expect("studio starts");
    (studio, events, dir)
}

async fn wait_for<F: Fn(&[Event]) -> bool>(events: &Events, what: &str, check: F) {
    for _ in 0..600 {
        if check(&events.lock().unwrap()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}: {:?}", events.lock().unwrap());
}

fn job_status(events: &[Event], id: &str) -> Option<JobStatus> {
    events.iter().rev().find_map(|e| match e {
        Event::Job { job } if job.id == id => Some(job.status),
        _ => None,
    })
}

/// Runs `f` on a plain OS thread, the way Tauri runs synchronous commands:
/// with no tokio runtime entered. Catches any bare `tokio::spawn` in the core.
fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(f).join().expect("call panicked off the runtime")
}

async fn install_model(studio: &Studio, events: &Events) {
    let s = studio.clone();
    off_runtime(move || s.download_model("8bit")).unwrap();
    wait_for(events, "model install", |ev| {
        ev.iter().any(|e| matches!(e, Event::Model { id, installed: true, downloading: false, .. } if id == "8bit"))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn generate_then_edit_with_snapback() {
    let (studio, events, dir) = start("flow");

    // Nothing can be queued before a model is installed.
    let early = studio.enqueue(GenerateRequest { prompt: "a cup".into(), ..Default::default() });
    assert!(early.unwrap_err().to_string().contains("Download a model"));

    install_model(&studio, &events).await;
    let status = studio.status();
    assert_eq!(status.active_model.as_deref(), Some("8bit"));
    assert!(status.engine_ready && status.fake);

    // Invalid sizes never reach the engine.
    let bad = studio.enqueue(GenerateRequest {
        prompt: "a cup".into(),
        width: Some(1000),
        height: Some(1024),
        ..Default::default()
    });
    assert!(bad.unwrap_err().to_string().contains("multiple of 16"));
    assert!(studio.enqueue(GenerateRequest { prompt: "   ".into(), ..Default::default() }).is_err());

    // Text to image, two images.
    let s = studio.clone();
    let jobs = off_runtime(move || {
        s.enqueue(GenerateRequest {
            prompt: "A matte black ceramic cup on pale grey paper".into(),
            width: Some(512),
            height: Some(384),
            seed: Some(7),
            count: Some(2),
            ..Default::default()
        })
    })
    .unwrap();
    assert_eq!(jobs.len(), 2);
    let last = jobs[1].id.clone();
    wait_for(&events, "both images", |ev| job_status(ev, &last) == Some(JobStatus::Done)).await;

    let library = studio.list_generations(10, 0).unwrap();
    assert_eq!(library.len(), 2);
    let first = library.iter().find(|g| g.id == jobs[0].id).unwrap().clone();
    assert_eq!((first.width, first.height, first.seed, first.kind.as_str()), (512, 384, 7, "generate"));
    assert_eq!(library.iter().find(|g| g.id == last).unwrap().seed, 8);
    assert!(PathBuf::from(&first.path).is_file() && PathBuf::from(&first.thumb).is_file());
    // Step progress reached the UI.
    assert!(events.lock().unwrap().iter().any(
        |e| matches!(e, Event::Job { job } if job.status == JobStatus::Running && job.step > 0 && job.step < job.total)
    ));

    // Edit the first image. The placeholder engine paints one box and has no
    // snapback of its own, so the Rust pass must run.
    let edit = studio
        .enqueue(GenerateRequest {
            prompt: "Make the cup glossy cobalt blue".into(),
            parent_id: Some(first.id.clone()),
            seed: Some(3),
            ..Default::default()
        })
        .unwrap();
    let edit_id = edit[0].id.clone();
    wait_for(&events, "edit", |ev| job_status(ev, &edit_id) == Some(JobStatus::Done)).await;

    let chain = studio.lineage(&edit_id).unwrap();
    assert_eq!(chain.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), vec![first.id.as_str(), edit_id.as_str()]);
    let edited = &chain[1];
    assert_eq!((edited.kind.as_str(), edited.width, edited.height), ("edit", 512, 384));
    assert!(edited.snapback, "Rust snapback should have run");
    assert_eq!(studio.children(&first.id).unwrap().len(), 1);

    let src = image::open(&first.path).unwrap().to_rgb8();
    let out = image::open(&edited.path).unwrap().to_rgb8();
    let differing = src.pixels().zip(out.pixels()).filter(|(a, b)| a != b).count();
    let total = (src.width() * src.height()) as usize;
    assert!(differing > total / 50, "the edit should be visible ({differing} px differ)");
    assert!(differing < total / 2, "pixels outside the edit should be untouched ({differing} px differ)");

    // Deleting the source keeps the edit and detaches it.
    studio.delete_generation(&first.id).unwrap();
    assert!(!PathBuf::from(&first.path).exists());
    assert_eq!(studio.lineage(&edit_id).unwrap().len(), 1);

    studio.unload_model().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// Qwen-Image-2.1 beside Ideogram: each build is downloaded and chosen on its
/// own, and a job that names no steps gets those of the build that runs it.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_takes_its_steps_from_the_build_that_runs_it() {
    let (studio, events, dir) = start("families");
    install_model(&studio, &events).await;
    let s = studio.clone();
    off_runtime(move || s.download_model("qwen21-turbo")).unwrap();
    wait_for(&events, "the second model", |ev| {
        ev.iter().any(|e| matches!(e, Event::Model { id, installed: true, downloading: false, .. } if id == "qwen21-turbo"))
    })
    .await;

    // Downloading another build does not change the one in use.
    let status = studio.status();
    assert_eq!(status.active_model.as_deref(), Some("8bit"));
    let installed: Vec<_> = status.models.iter().filter(|m| m.installed).map(|m| (m.build.model, m.build.label)).collect();
    assert_eq!(installed, [("Ideogram 4.6 Dev", "8-bit"), ("Qwen-Image-2.1", "Turbo, 8-bit")]);

    let make = |steps: Option<u32>| {
        let job = studio.enqueue(GenerateRequest { prompt: "a cup".into(), width: Some(512), height: Some(384), steps, ..Default::default() });
        job.unwrap().remove(0)
    };
    let ideogram = make(None);
    assert_eq!(ideogram.total, 12);
    wait_for(&events, "the Ideogram image", |ev| job_status(ev, &ideogram.id) == Some(JobStatus::Done)).await;

    studio.set_active_model("qwen21-turbo").unwrap();
    let (qwen, asked) = (make(None), make(Some(4)));
    assert_eq!((qwen.total, asked.total), (8, 4));
    wait_for(&events, "the Qwen images", |ev| job_status(ev, &asked.id) == Some(JobStatus::Done)).await;

    let library = studio.list_generations(10, 0).unwrap();
    let made = |id: &str| library.iter().find(|g| g.id == id).map(|g| (g.model.clone(), g.steps)).unwrap();
    assert_eq!(made(&ideogram.id), ("8bit".to_string(), 12));
    assert_eq!(made(&qwen.id), ("qwen21-turbo".to_string(), 8));
    assert_eq!(made(&asked.id), ("qwen21-turbo".to_string(), 4));

    studio.unload_model().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_running_and_queued_jobs() {
    let (studio, events, dir) = start("cancel");
    install_model(&studio, &events).await;

    let request = |prompt: &str| GenerateRequest {
        prompt: prompt.into(),
        width: Some(256),
        height: Some(256),
        steps: Some(40),
        ..Default::default()
    };
    let running = studio.enqueue(request("first")).unwrap()[0].id.clone();
    let queued = studio.enqueue(request("second")).unwrap()[0].id.clone();
    let after = studio.enqueue(GenerateRequest { steps: Some(4), ..request("third") }).unwrap()[0].id.clone();

    wait_for(&events, "first job running", |ev| {
        ev.iter().any(|e| matches!(e, Event::Job { job } if job.id == running && job.step >= 2))
    })
    .await;
    // Steps count from 1 and never run past the total.
    assert!(events.lock().unwrap().iter().all(|e| !matches!(e, Event::Job { job } if job.step > job.total)));
    let (s, q, r) = (studio.clone(), queued.clone(), running.clone());
    off_runtime(move || {
        s.cancel(&q);
        s.cancel(&r);
        let _ = s.status();
    });

    // The worker is killed, restarted, and the third job still completes.
    wait_for(&events, "third job", |ev| job_status(ev, &after) == Some(JobStatus::Done)).await;
    let ev = events.lock().unwrap();
    assert_eq!(job_status(&ev, &running), Some(JobStatus::Cancelled));
    assert_eq!(job_status(&ev, &queued), Some(JobStatus::Cancelled));
    drop(ev);
    assert_eq!(studio.list_generations(10, 0).unwrap().len(), 1);

    // Cancelling while the model is still loading stops that job too. The
    // worker was just unloaded, so the next job has to load first.
    studio.unload_model().await.unwrap();
    let loading = studio.enqueue(request("fourth")).unwrap()[0].id.clone();
    wait_for(&events, "fourth job loading", |ev| job_status(ev, &loading) == Some(JobStatus::Loading)).await;
    studio.cancel(&loading);
    wait_for(&events, "fourth job cancelled", |ev| job_status(ev, &loading) == Some(JobStatus::Cancelled)).await;
    assert_eq!(studio.list_generations(10, 0).unwrap().len(), 1);

    studio.unload_model().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_references_are_scaled_to_the_budget() {
    let (studio, events, dir) = start("refs");
    install_model(&studio, &events).await;

    // 4096 x 4096 is 16,384 reference tokens and 2560 x 2560 is 6,400:
    // together over the 20,480 budget, so both are scaled down to fit.
    let mut imported = Vec::new();
    for (name, side) in [("big.png", 4096), ("extra.png", 2560)] {
        let file = dir.join(name);
        image::RgbImage::from_pixel(side, side, image::Rgb([180, 90, 40])).save(&file).unwrap();
        imported.push(studio.import_image(file).await.unwrap());
    }
    assert_eq!((imported[0].kind.as_str(), imported[0].width), ("import", 4096));

    let job = studio
        .enqueue(GenerateRequest {
            prompt: "add a logo".into(),
            parent_id: Some(imported[0].id.clone()),
            references: vec![imported[1].path.clone()],
            ..Default::default()
        })
        .unwrap()[0]
        .id
        .clone();
    wait_for(&events, "edit of big image", |ev| {
        matches!(job_status(ev, &job), Some(JobStatus::Done) | Some(JobStatus::Failed))
    })
    .await;
    assert_eq!(job_status(&events.lock().unwrap(), &job), Some(JobStatus::Done));
    let out = studio.lineage(&job).unwrap().pop().unwrap();
    assert_eq!((out.width, out.height), (3872, 3872));
    // The scaled copies are removed once the job is over.
    assert_eq!(std::fs::read_dir(dir.join("tmp")).unwrap().count(), 0);

    studio.unload_model().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_the_model_cannot_take_are_refused() {
    let (studio, events, dir) = start("refuse");
    install_model(&studio, &events).await;
    let refused = |request: GenerateRequest| studio.enqueue(request).unwrap_err().to_string();

    // Too small to edit: the model needs 256 px on each side.
    let small = dir.join("small.png");
    image::RgbImage::from_pixel(200, 800, image::Rgb([10, 20, 30])).save(&small).unwrap();
    let small = studio.import_image(small).await.unwrap();
    let message = refused(GenerateRequest { prompt: "x".into(), parent_id: Some(small.id), ..Default::default() });
    assert!(message.contains("at least 256 px"), "{message}");

    // A reference must be a library image, not any file on disk.
    let outside = dir.join("outside.png");
    image::RgbImage::from_pixel(512, 512, image::Rgb([10, 20, 30])).save(&outside).unwrap();
    let message = refused(GenerateRequest {
        prompt: "x".into(),
        references: vec![outside.to_string_lossy().to_string()],
        ..Default::default()
    });
    assert!(message.contains("not in the library"), "{message}");
    let escaping = dir.join("library/../outside.png").to_string_lossy().to_string();
    let message = refused(GenerateRequest { prompt: "x".into(), references: vec![escaping], ..Default::default() });
    assert!(message.contains("not in the library"), "{message}");

    // A seed too large for the UI to show exactly.
    let message = refused(GenerateRequest { prompt: "x".into(), seed: Some(u64::MAX), ..Default::default() });
    assert!(message.contains("seed"), "{message}");
    let message = refused(GenerateRequest { prompt: "x".into(), parent_id: Some("gone".into()), ..Default::default() });
    assert!(message.contains("no longer in the library"), "{message}");

    assert!(studio.list_jobs().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn unloading_stops_the_running_job_and_a_deleted_source_fails_its_edit() {
    let (studio, events, dir) = start("unload");
    install_model(&studio, &events).await;
    let source = dir.join("source.png");
    image::RgbImage::from_pixel(512, 512, image::Rgb([10, 20, 30])).save(&source).unwrap();
    let source = studio.import_image(source).await.unwrap();

    let slow = studio
        .enqueue(GenerateRequest {
            prompt: "slow".into(),
            width: Some(256),
            height: Some(256),
            steps: Some(40),
            ..Default::default()
        })
        .unwrap()[0]
        .id
        .clone();
    let edit = studio
        .enqueue(GenerateRequest { prompt: "edit".into(), parent_id: Some(source.id.clone()), ..Default::default() })
        .unwrap()[0]
        .id
        .clone();
    studio.delete_generation(&source.id).unwrap();

    wait_for(&events, "slow job running", |ev| {
        ev.iter().any(|e| matches!(e, Event::Job { job } if job.id == slow && job.step >= 2))
    })
    .await;
    studio.unload_model().await.unwrap();

    wait_for(&events, "edit job to end", |ev| job_status(ev, &edit) == Some(JobStatus::Failed)).await;
    let ev = events.lock().unwrap();
    assert_eq!(job_status(&ev, &slow), Some(JobStatus::Cancelled));
    let error = ev.iter().rev().find_map(|e| match e {
        Event::Job { job } if job.id == edit => job.error.clone(),
        _ => None,
    });
    assert!(error.unwrap().contains("deleted before this job started"));
    drop(ev);
    assert!(studio.list_generations(10, 0).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// The editor's painting of a selection: a box, on a canvas a quarter of the image's size.
fn painted_box(canvas: (u32, u32), x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> Vec<u8> {
    let mut painting = image::RgbaImage::new(canvas.0, canvas.1);
    for py in y {
        for px in x.clone() {
            painting.put_pixel(px, py, image::Rgba([200, 255, 77, 255]));
        }
    }
    let mut png = std::io::Cursor::new(Vec::new());
    painting.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_selected_part_is_edited_alone_and_references_are_read_small() {
    let (studio, events, dir) = start("part");
    install_model(&studio, &events).await;

    let file = dir.join("photo.png");
    image::RgbImage::from_fn(1600, 1200, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8]))
        .save(&file)
        .unwrap();
    let photo = studio.import_image(file).await.unwrap();

    // A selection needs something painted, and an image to edit.
    let nothing = painted_box((400, 300), 0..0, 0..0);
    let request = |selection: Vec<u8>, seed| GenerateRequest {
        prompt: "Make it red".into(),
        parent_id: Some(photo.id.clone()),
        selection: Some(selection),
        seed: Some(seed),
        ..Default::default()
    };
    assert!(studio.enqueue(request(nothing, 1)).unwrap_err().to_string().contains("Nothing is selected"));
    let loose = GenerateRequest { prompt: "x".into(), selection: Some(painted_box((4, 3), 0..2, 0..2)), ..Default::default() };
    assert!(studio.enqueue(loose).unwrap_err().to_string().contains("needs an image"));

    // The box covers x 400..800, y 360..600 of the photo. The placeholder
    // engine paints one box into the patch it is given; pick a seed that puts
    // it over the middle of the patch, where the selection is.
    let plan = studio_core::params::plan_region((1600, 1200), (401, 361, 398, 238), u64::MAX);
    let (w, h) = (plan.working.0 as u64, plan.working.1 as u64);
    let (bw, bh) = (w / 4, h / 5);
    let seed = (1..10_000u64)
        .find(|s| {
            let (x0, y0) = (s * 37 % (w - bw), s * 53 % (h - bh));
            x0 < w / 2 - 8 && w / 2 + 8 < x0 + bw && y0 < h / 2 - 8 && h / 2 + 8 < y0 + bh
        })
        .unwrap();
    let job = studio.enqueue(request(painted_box((400, 300), 100..200, 90..150), seed)).unwrap();
    let id = job[0].id.clone();
    wait_for(&events, "the part edit", |ev| job_status(ev, &id).is_some_and(|s| s != JobStatus::Queued && s != JobStatus::Loading && s != JobStatus::Running && s != JobStatus::Finishing)).await;
    assert_eq!(job_status(&events.lock().unwrap(), &id), Some(JobStatus::Done));

    let edited = studio.generation(&id).unwrap().unwrap();
    assert_eq!((edited.kind.as_str(), edited.width, edited.height, edited.snapback), ("edit", 1600, 1200, true));
    assert_eq!(edited.parent_id.as_deref(), Some(photo.id.as_str()));
    let before = image::open(&photo.path).unwrap().to_rgb8();
    let after = image::open(&edited.path).unwrap().to_rgb8();
    let mut changed_inside = 0;
    for (x, y, pixel) in after.enumerate_pixels() {
        if pixel != before.get_pixel(x, y) {
            assert!((400..800).contains(&x) && (360..600).contains(&y), "changed outside the selection at {x},{y}");
            changed_inside += 1;
        }
    }
    assert!(changed_inside > 200, "the edit should show inside the selection ({changed_inside} px changed)");
    assert_eq!(std::fs::read_dir(dir.join("tmp")).unwrap().count(), 0, "the patch file is removed");
    // The model was given the enlarged patch, not the photo.
    let (pw, ph) = plan.working;
    assert!(studio.engine_log().contains(&format!("references: {pw}x{ph}")), "{}", studio.engine_log());

    // A new image from the photo as a reference: read at a megapixel, not at its 1.9.
    let job = studio
        .enqueue(GenerateRequest {
            prompt: "The same scene at night".into(),
            width: Some(512),
            height: Some(512),
            references: vec![photo.path.clone()],
            ..Default::default()
        })
        .unwrap();
    let id = job[0].id.clone();
    wait_for(&events, "the image from a reference", |ev| job_status(ev, &id) == Some(JobStatus::Done)).await;
    assert!(studio.engine_log().contains("512x512, references: 1152x864"), "{}", studio.engine_log());
    assert_eq!(std::fs::read_dir(dir.join("tmp")).unwrap().count(), 0);

    // Upscaling doubles the pixels, links the result to its source, and
    // stops at the largest size the model works with.
    let big = studio.upscale(&photo.id).await.unwrap();
    assert_eq!((big.kind.as_str(), big.width, big.height), ("upscale", 3200, 2400));
    assert_eq!(image::image_dimensions(&big.path).unwrap(), (3200, 2400));
    assert_eq!(studio.lineage(&big.id).unwrap().len(), 2);
    assert!(studio.upscale(&big.id).await.unwrap_err().to_string().contains("larger than the model works with"));

    studio.unload_model().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

// ---- an assistant, through MCP ------------------------------------------- //

use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{RoleClient, RunningService};
use rmcp::ServiceExt;
use studio_core::remote::{self, Call};

/// Connects a real MCP client to the MCP server, which reaches the app's side
/// through `socket` as it does in the built app.
async fn assistant(socket: PathBuf, take_turns: bool) -> RunningService<RoleClient, ()> {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let (read, write) = tokio::io::split(theirs);
    tokio::spawn(async move {
        let _ = studio_core::mcp::serve(socket, None, take_turns, read, write).await;
    });
    ().serve(ours).await.expect("the MCP handshake")
}

async fn tool(client: &RunningService<RoleClient, ()>, name: &'static str, arguments: serde_json::Value) -> CallToolResult {
    let arguments = arguments.as_object().cloned().unwrap_or_default();
    client.call_tool(CallToolRequestParams::new(name).with_arguments(arguments)).await.expect("a tool result")
}

fn text(result: &CallToolResult) -> String {
    result.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.clone()).collect::<Vec<_>>().join("\n")
}

/// The pictures in a result, decoded: what the assistant gets to look at.
fn pictures(result: &CallToolResult) -> Vec<image::DynamicImage> {
    use base64::Engine as _;
    result
        .content
        .iter()
        .filter_map(|c| c.as_image())
        .map(|i| {
            assert_eq!(i.mime_type, "image/jpeg");
            image::load_from_memory(&base64::engine::general_purpose::STANDARD.decode(&i.data).unwrap()).unwrap()
        })
        .collect()
}

/// The id in a line such as "Image <id> (generated): ...".
fn image_id(text: &str) -> String {
    text.split("Image ").nth(1).and_then(|rest| rest.split(' ').next()).expect("an image id").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assistant_generates_and_edits_through_mcp() {
    let (studio, events, dir) = start("mcp");
    let socket = dir.join(remote::SOCKET_NAME);
    remote::serve(studio.clone(), &socket).unwrap();
    // A second copy of the app must not take the socket from the first.
    assert!(remote::serve(studio.clone(), &socket).is_err());
    let client = assistant(socket.clone(), false).await;

    let tools: Vec<String> = client.list_all_tools().await.unwrap().iter().map(|t| t.name.to_string()).collect();
    assert_eq!(tools.len(), 8, "{tools:?}");
    for name in ["studio_status", "generate_image", "edit_image", "change_shape", "wait_for_images", "list_images", "get_image", "import_image"] {
        assert!(tools.iter().any(|t| t == name), "{name} missing from {tools:?}");
    }
    // Nothing that removes or installs is offered.
    assert!(!tools.iter().any(|t| t.contains("delete") || t.contains("download") || t.contains("setup")));
    let info = client.peer_info().expect("server info");
    assert!(info.instructions.as_deref().unwrap_or_default().contains("double quotes"));

    // Before a model is installed the assistant is told what the person has to do.
    let status = tool(&client, "studio_status", serde_json::json!({})).await;
    assert!(text(&status).contains("Model: none downloaded"), "{}", text(&status));
    let early = tool(&client, "generate_image", serde_json::json!({ "prompt": "a cup" })).await;
    assert_eq!(early.is_error, Some(true));
    assert!(text(&early).contains("Download a model"), "{}", text(&early));

    install_model(&studio, &events).await;
    let status = tool(&client, "studio_status", serde_json::json!({})).await;
    assert!(text(&status).contains("Engine: ready.") && text(&status).contains("8-bit build"), "{}", text(&status));

    // Text to image, in a shape given as a ratio.
    let made = tool(
        &client,
        "generate_image",
        serde_json::json!({ "prompt": "A matte black ceramic cup on pale grey paper", "aspect_ratio": "16:9", "seed": 7 }),
    )
    .await;
    assert_eq!(made.is_error, Some(false), "{}", text(&made));
    let first = studio.generation(&image_id(&text(&made))).unwrap().expect("the image is in the library");
    let (w, h) = studio_core::params::size_for(16, 9, 1024);
    assert_eq!((first.width, first.height, first.seed, first.kind.as_str()), (w, h, 7, "generate"));
    let seen = pictures(&made);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].width(), 1024, "one picture is sent 1024 px wide");
    assert!(text(&made).contains(&first.path));

    // A file of the person's, brought in as a reference.
    let file = dir.join("vial.png");
    image::RgbImage::from_pixel(640, 800, image::Rgb([200, 40, 40])).save(&file).unwrap();
    let imported = tool(&client, "import_image", serde_json::json!({ "path": file })).await;
    assert_eq!(imported.is_error, Some(false), "{}", text(&imported));
    let reference = image_id(&text(&imported));
    assert_eq!(pictures(&imported).len(), 1);
    // The window learns of it the same way it learns of a finished job.
    assert!(events.lock().unwrap().iter().any(|e| matches!(e, Event::Generation { generation } if generation.id == reference)));

    // With a reference and no size given, the picture takes the reference's size.
    let from_reference = tool(
        &client,
        "generate_image",
        serde_json::json!({ "prompt": "The vial from image 1 on a marble shelf, labelled “PURE”", "reference_image_ids": [reference] }),
    )
    .await;
    assert_eq!(from_reference.is_error, Some(false), "{}", text(&from_reference));
    let drawn = studio.generation(&image_id(&text(&from_reference))).unwrap().unwrap();
    assert_eq!((drawn.width, drawn.height), (640, 800));
    // Lettering given in curly quotes reaches the model in straight ones.
    assert!(drawn.prompt.ends_with("labelled \"PURE\""), "{}", drawn.prompt);
    assert_eq!(drawn.references, vec![studio.generation(&reference).unwrap().unwrap().path]);

    // An edit: two tries, both shown, both children of the first image.
    let edited = tool(
        &client,
        "edit_image",
        serde_json::json!({ "image_id": first.id, "instruction": "Make the cup glossy cobalt blue", "count": 2 }),
    )
    .await;
    assert_eq!(edited.is_error, Some(false), "{}", text(&edited));
    let seen = pictures(&edited);
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|p| p.width() == 768), "several pictures are sent 768 px wide");
    let children = studio.children(&first.id).unwrap();
    assert_eq!(children.len(), 2);
    assert!(children.iter().all(|g| g.kind == "edit" && g.snapback && (g.width, g.height) == (w, h)));
    assert!(text(&edited).contains(&format!("Edited from image {}", first.id)));

    // Another shape: drawn again from the image, at the new size.
    let tall = tool(&client, "change_shape", serde_json::json!({ "image_id": first.id, "aspect_ratio": "9:16" })).await;
    assert_eq!(tall.is_error, Some(false), "{}", text(&tall));
    let tall = studio.generation(&image_id(&text(&tall))).unwrap().unwrap();
    assert_eq!((tall.width, tall.height), studio_core::params::size_for(9, 16, 1024));
    assert_eq!((tall.kind.as_str(), tall.parent_id.as_deref(), tall.snapback), ("edit", Some(first.id.as_str()), false));
    assert_eq!(tall.prompt, studio_core::imageops::reshape_prompt((9, 16)));
    // The same shape, larger: resized as it is, at once, and shown in the window.
    let larger = tool(&client, "change_shape", serde_json::json!({ "image_id": first.id, "aspect_ratio": "16:9", "size": "2K" })).await;
    assert!(text(&larger).contains("(resized, not redrawn)") && text(&larger).contains(&format!("Resized from image {}", first.id)), "{}", text(&larger));
    assert_eq!(pictures(&larger).len(), 1);
    let larger = studio.generation(&image_id(&text(&larger))).unwrap().unwrap();
    // As wide as a 2K 16:9 picture, and as high as keeps its own proportions.
    let wide = studio_core::params::size_for(16, 9, 2048).0;
    let high = (h as f64 * wide as f64 / w as f64).round() as u32;
    assert_eq!((larger.kind.as_str(), larger.width, larger.height, larger.steps), ("resize", wide, high, 0));
    assert!(events.lock().unwrap().iter().any(|e| matches!(e, Event::Generation { generation } if generation.id == larger.id)));
    studio.delete_generation(&tall.id).unwrap();
    studio.delete_generation(&larger.id).unwrap();

    // The library, as the assistant reads it.
    let listed = tool(&client, "list_images", serde_json::json!({})).await;
    assert!(pictures(&listed).is_empty());
    for id in [&first.id, &reference, &drawn.id, &children[0].id, &children[1].id] {
        assert!(text(&listed).contains(id.as_str()), "{id} missing from {}", text(&listed));
    }
    // One line an image, and the folder of the files once.
    assert_eq!(text(&listed).lines().count(), 6, "{}", text(&listed));
    assert!(text(&listed).contains(&format!("{} | generated | {w} x {h} | just now | A matte black ceramic cup on pale grey paper", first.id)));
    assert!(text(&listed).contains(&format!("{} | edit of {}", children[0].id, first.id)), "{}", text(&listed));
    assert!(text(&listed).lines().next().unwrap().contains(dir.join("library").to_str().unwrap()));
    assert!(text(&tool(&client, "list_images", serde_json::json!({ "limit": 2 })).await).ends_with("list_images with offset 2."));
    let one = tool(&client, "get_image", serde_json::json!({ "image_id": children[0].id })).await;
    assert_eq!(pictures(&one).len(), 1);
    assert!(text(&one).contains("Instruction: Make the cup glossy cobalt blue"));

    // An assistant that takes turns is a language model on this Mac, which keeps every
    // picture it is shown in memory: it gets a smaller one, and none of a file it named.
    let local = assistant(socket, true).await;
    let one = tool(&local, "get_image", serde_json::json!({ "image_id": children[0].id })).await;
    assert_eq!(pictures(&one)[0].width(), 896, "{}", text(&one));
    let again = tool(&local, "import_image", serde_json::json!({ "path": file })).await;
    assert!(pictures(&again).is_empty() && text(&again).contains("Use this id in reference_image_ids"), "{}", text(&again));

    // What it gets wrong comes back as something it can read and correct.
    for (name, arguments, expected) in [
        ("generate_image", serde_json::json!({ "prompt": "a cup", "aspect_ratio": "wide" }), "aspect_ratio must look like"),
        ("generate_image", serde_json::json!({ "prompt": "a cup", "size": "8K" }), "size must be"),
        ("generate_image", serde_json::json!({ "prompt": "a cup", "reference_image_ids": ["nope"] }), "no image with id nope"),
        ("edit_image", serde_json::json!({ "image_id": "nope", "instruction": "bluer" }), "no image with id nope"),
        ("get_image", serde_json::json!({ "image_id": "nope" }), "no image with id nope"),
        ("import_image", serde_json::json!({ "path": dir.join("missing.png") }), "There is no file at"),
        ("wait_for_images", serde_json::json!({ "job_ids": ["nope"] }), "no job or image with id nope"),
        ("change_shape", serde_json::json!({ "image_id": first.id, "aspect_ratio": "16:9" }), "already has this shape and size"),
        ("change_shape", serde_json::json!({ "image_id": first.id, "aspect_ratio": "tall" }), "aspect_ratio must look like"),
        ("change_shape", serde_json::json!({ "image_id": "nope", "aspect_ratio": "1:1" }), "no longer in the library"),
    ] {
        let result = tool(&client, name, arguments).await;
        assert!(text(&result).contains(expected), "{name}: {}", text(&result));
    }
    assert_eq!(studio.list_generations(100, 0).unwrap().len(), 6, "the failed calls made nothing");

    client.cancel().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A real image takes longer than an assistant's app waits for a tool. The
/// call then answers with the job's id, and the image is collected later.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_image_is_collected_with_a_second_call() {
    let (studio, events, dir) = start("mcp-wait");
    install_model(&studio, &events).await;

    let call = Call { tool: "generate_image".into(), arguments: serde_json::json!({ "prompt": "a cup", "count": 2 }), take_turns: false };
    let early = remote::call_within(&studio, call, Duration::from_millis(50)).await;
    assert!(!early.is_error && early.images.is_empty(), "{}", early.text);
    assert!(early.text.contains("Not finished yet. Call wait_for_images with job_ids ["), "{}", early.text);
    let ids: Vec<String> = studio.list_jobs().iter().map(|j| j.id.clone()).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.iter().all(|id| early.text.contains(id.as_str())), "{}", early.text);

    let call = Call { tool: "wait_for_images".into(), arguments: serde_json::json!({ "job_ids": ids }), take_turns: false };
    let later = remote::call_within(&studio, call, Duration::from_secs(30)).await;
    assert!(!later.is_error && !later.text.contains("Not finished"), "{}", later.text);
    assert_eq!(later.images.len(), 2);
    assert!(later.images.iter().all(|path| PathBuf::from(path).is_file()));

    let _ = std::fs::remove_dir_all(&dir);
}

/// A language model that LM Studio or Bionic runs on the same Mac does not fit
/// in memory beside the image model. Asked to take turns, a call that draws has
/// that model unloaded first, waits for its picture past the usual limit, and
/// leaves no image model in memory behind it.
#[tokio::test(flavor = "multi_thread")]
async fn the_models_take_turns_in_memory_when_asked() {
    use std::os::unix::fs::PermissionsExt;
    let (studio, events, dir) = start("mcp-turns");
    install_model(&studio, &events).await;
    // A stand-in for LM Studio's `lms` tool that notes how it was called.
    let (lms, calls) = (dir.join("lms"), dir.join("lms-calls"));
    std::fs::write(&lms, format!("#!/bin/sh\necho \"$@\" >> '{}'\n", calls.display())).unwrap();
    std::fs::set_permissions(&lms, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("LOCAL_STUDIO_LMS", &lms);
    // The image model is in memory for as long as its worker process lives.
    let workers = || {
        let found = std::process::Command::new("pgrep").arg("-f").arg(dir.join("worker.py")).output().unwrap();
        String::from_utf8_lossy(&found.stdout).lines().count()
    };
    let draw = |take_turns| Call { tool: "generate_image".into(), arguments: serde_json::json!({ "prompt": "a cup" }), take_turns };

    let reply = remote::call_within(&studio, draw(false), Duration::from_secs(30)).await;
    assert!(!reply.is_error && reply.images.len() == 1, "{}", reply.text);
    assert!(!calls.exists(), "an ordinary call leaves the language model alone");
    assert_eq!(workers(), 1, "and keeps the image model loaded for the next picture");

    let reply = remote::call_within(&studio, draw(true), Duration::from_millis(50)).await;
    assert!(!reply.is_error && reply.images.len() == 1, "{}", reply.text);
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), "unload --all\n");
    for _ in 0..100 {
        if workers() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(workers(), 0, "the image model has left memory");

    // A call that draws nothing unloads nothing.
    let list = Call { tool: "list_images".into(), arguments: serde_json::json!({}), take_turns: true };
    let reply = remote::call_within(&studio, list, Duration::from_millis(50)).await;
    assert!(!reply.is_error, "{}", reply.text);
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), "unload --all\n");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assistant_is_told_when_the_app_is_closed() {
    let nowhere = std::env::temp_dir().join(format!("local-studio-test-closed-{}.sock", std::process::id()));
    let client = assistant(nowhere, false).await;
    let result = tool(&client, "studio_status", serde_json::json!({})).await;
    assert_eq!(result.is_error, Some(true));
    assert!(text(&result).contains("Local Studio is not running"), "{}", text(&result));
    client.cancel().await.unwrap();
}

/// The 2026-07-28 revision of MCP has no handshake: each request names its
/// protocol version. Newer assistants' apps speak it, older ones the
/// handshake the test above uses, and the server has to answer both.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_also_answers_without_a_handshake() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let (studio, _events, dir) = start("mcp-modern");
    let socket = dir.join(remote::SOCKET_NAME);
    remote::serve(studio, &socket).unwrap();
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let (read, write) = tokio::io::split(theirs);
    tokio::spawn(async move {
        let _ = studio_core::mcp::serve(socket, None, false, read, write).await;
    });
    let (read, mut write) = tokio::io::split(ours);
    let mut lines = BufReader::new(read).lines();

    let meta = serde_json::json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let requests = [
        serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": { "_meta": meta } }),
        serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": { "_meta": meta } }),
        serde_json::json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "studio_status", "arguments": {}, "_meta": meta } }),
    ];
    let mut answers = Vec::new();
    for request in &requests {
        write.write_all(format!("{request}\n").as_bytes()).await.unwrap();
        let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await.expect("an answer in time").unwrap().unwrap();
        let answer: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], request["id"], "{answer}");
        assert!(answer.get("error").is_none(), "{answer}");
        answers.push(answer);
    }
    let versions = answers[0]["result"]["supportedVersions"].to_string();
    assert!(versions.contains("2026-07-28") && versions.contains("2025-11-25"), "{versions}");
    assert_eq!(answers[1]["result"]["tools"].as_array().map(Vec::len), Some(8));
    assert!(answers[2]["result"]["content"][0]["text"].as_str().unwrap_or_default().contains("Engine: ready."), "{}", answers[2]);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Changing an image's shape: another shape is drawn again by the model, the
/// same shape at another size is resampled.
#[tokio::test(flavor = "multi_thread")]
async fn an_image_is_remade_in_another_shape_or_size() {
    use studio_core::{params, Reshaped};

    let (studio, events, dir) = start("reshape");
    install_model(&studio, &events).await;
    let (w, h) = params::size_for(4, 3, 1024);
    let made = studio.enqueue(GenerateRequest { prompt: "a cup".into(), width: Some(w), height: Some(h), ..Default::default() }).unwrap();
    let source = made[0].id.clone();
    wait_for(&events, "the source", |ev| job_status(ev, &source) == Some(JobStatus::Done)).await;

    // 4:3 to 1:1 and to 9:16: jobs, two tries of the first.
    let Reshaped::Queued { jobs: square } = studio.reshape(&source, (1, 1), 1024, Some(2), Some(5)).await.unwrap() else {
        panic!("another shape is drawn by the model");
    };
    let Reshaped::Queued { jobs: tall } = studio.reshape(&source, (9, 16), 1024, None, None).await.unwrap() else {
        panic!("another shape is drawn by the model");
    };
    assert_eq!((square.len(), tall.len()), (2, 1));
    let last = tall[0].id.clone();
    wait_for(&events, "the new shapes", |ev| job_status(ev, &last) == Some(JobStatus::Done)).await;
    for (id, size, seed) in [(&square[0].id, (1024, 1024), Some(5)), (&square[1].id, (1024, 1024), Some(6)), (&last, params::size_for(9, 16, 1024), None)] {
        let g = studio.generation(id).unwrap().unwrap();
        assert_eq!((g.width, g.height), size);
        assert_eq!((g.kind.as_str(), g.parent_id.as_deref(), g.snapback), ("edit", Some(source.as_str()), false));
        assert!(g.prompt.starts_with("Image 1 remade as a "), "{}", g.prompt);
        assert!(seed.map_or(true, |seed| g.seed == seed));
    }
    assert_eq!(studio.children(&source).unwrap().len(), 3);

    // 4:3 at 1K to 4:3 at 2K and back: resampled at once, nothing stretched.
    let Reshaped::Resized { generation: larger } = studio.reshape(&source, (4, 3), 2048, None, None).await.unwrap() else {
        panic!("the same shape is resampled");
    };
    assert_eq!((larger.width, larger.height, larger.kind.as_str(), larger.steps), (w * 2, h * 2, "resize", 0));
    assert_eq!(larger.parent_id.as_deref(), Some(source.as_str()));
    assert!(PathBuf::from(&larger.path).is_file() && PathBuf::from(&larger.thumb).is_file());
    assert_eq!(image::image_dimensions(&larger.path).unwrap(), (w * 2, h * 2));
    let Reshaped::Resized { generation: smaller } = studio.reshape(&larger.id, (4, 3), 1024, None, None).await.unwrap() else {
        panic!("the same shape is resampled");
    };
    assert_eq!((smaller.width, smaller.height), (w, h));
    // Its own shape and size: nothing to do.
    assert!(studio.reshape(&source, (4, 3), 1024, None, None).await.unwrap_err().to_string().contains("already has this shape and size"));
    // A size this Mac's memory cannot draw is refused like any other job (the placeholder engine has no limit).
    assert!(studio.reshape("nope", (1, 1), 1024, None, None).await.is_err());

    let _ = std::fs::remove_dir_all(&dir);
}
