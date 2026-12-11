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
