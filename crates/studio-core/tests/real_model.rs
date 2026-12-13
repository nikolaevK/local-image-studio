//! The core against the real model: download check, generate, edit, cancel,
//! and the tools an image is worked on with afterwards.
//! Not run by default. It needs the engine environment, downloads the weights
//! if they are not in the Hugging Face cache yet, and takes a few minutes.
//!
//!   IDEOGRAM_STUDIO_PYTHON="$HOME/Library/Application Support/com.localstudio.desktop/venv/bin/python3" \
//!     cargo test -p studio-core --test real_model -- --ignored --nocapture
//!
//! IDEOGRAM_STUDIO_BUILD picks the build (default 8bit). The images are left
//! in the folder it prints, to look at.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use studio_core::store::Generation;
use studio_core::{Config, Event, GenerateRequest, JobStatus, Studio};

type Events = Arc<Mutex<Vec<Event>>>;

async fn wait_for<F: Fn(&[Event]) -> bool>(events: &Events, what: &str, minutes: u64, check: F) {
    let deadline = Instant::now() + Duration::from_secs(60 * minutes);
    while Instant::now() < deadline {
        if check(&events.lock().unwrap()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("timed out waiting for {what}");
}

fn last_job(events: &[Event], id: &str) -> Option<(JobStatus, Option<String>)> {
    events.iter().rev().find_map(|e| match e {
        Event::Job { job } if job.id == id => Some((job.status, job.error.clone())),
        _ => None,
    })
}

async fn finish(events: &Events, studio: &Studio, id: &str, what: &str) {
    wait_for(events, what, 15, |ev| {
        matches!(last_job(ev, id), Some((JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled, _)))
    })
    .await;
    let (status, error) = last_job(&events.lock().unwrap(), id).unwrap();
    assert_eq!(status, JobStatus::Done, "{what}: {error:?}\n{}", studio.engine_log());
}

/// Starts the core in a fresh folder with the real engine, and downloads (or
/// finds in the cache) and verifies the pinned revision of the build.
async fn start(name: &str) -> (Studio, Events, studio_core::Status) {
    let python = std::env::var_os("IDEOGRAM_STUDIO_PYTHON").expect("set IDEOGRAM_STUDIO_PYTHON to the engine's python3");
    let build = std::env::var("IDEOGRAM_STUDIO_BUILD").unwrap_or_else(|_| "8bit".into());
    let dir = std::env::temp_dir().join(format!("local-studio-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let events: Events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let studio = Studio::start(
        Config { data_dir: dir.clone(), python: Some(PathBuf::from(python)), fake: false },
        Box::new(move |e| sink.lock().unwrap().push(e)),
    )
    .expect("studio starts");
    println!("output folder: {}", dir.display());

    let started = Instant::now();
    studio.download_model(&build).unwrap();
    wait_for(&events, "the model download", 120, |ev| {
        ev.iter().any(|e| matches!(e, Event::Model { id, downloading: false, .. } if *id == build))
    })
    .await;
    let status = studio.status();
    let model = status.models.iter().find(|m| m.build.id == build).unwrap();
    assert!(model.installed, "download failed: {:?}", model.error);
    assert_eq!(status.active_model.as_deref(), Some(build.as_str()));
    println!("model verified in {:.0?}; this Mac: {} GB, largest image {:?} px, largest edit {:?} px", started.elapsed(), status.ram_gb, status.max_pixels, status.max_edit_pixels);
    (studio, events, status)
}

/// A selection as the editor sends it: a painting on a canvas, which need
/// not be the image's size.
fn painted(canvas: (u32, u32), inside: impl Fn(u32, u32) -> bool) -> Vec<u8> {
    let painting = image::RgbaImage::from_fn(canvas.0, canvas.1, |x, y| image::Rgba(if inside(x, y) { [200, 255, 77, 255] } else { [0; 4] }));
    let mut png = std::io::Cursor::new(Vec::new());
    painting.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

type Area = (u32, u32, u32, u32);

/// The box (x, y, width, height), painted on a canvas of the image's size.
fn boxed(image: (u32, u32), (x, y, w, h): Area) -> Vec<u8> {
    painted(image, |px, py| (x..x + w).contains(&px) && (y..y + h).contains(&py))
}

/// The instructions the editor's buttons fill in for a selection.
fn change_text(to: &str) -> String {
    format!("Erase all the text in the selected area and write this exact text there instead: \"{to}\" Same font, size and colour. Keep everything else the same.")
}
const REMOVE: &str = "Remove the object in the selected area and show the background behind it. Keep everything else the same.";
const SHARPEN: &str = "Redraw the selected area sharper, in high resolution, with clean edges and crisp, legible text. Keep the content, layout, text and colours exactly the same.";

/// Edits the part of `parent` that `selection` paints, `tries` times over,
/// and checks what must always hold: each result is an edit of the parent, of
/// its size, and differs from it nowhere outside `area`. Whether the model
/// did what was asked is for a person to look at: the files are printed,
/// with how many pixels changed by a lot.
async fn edit_part(
    studio: &Studio,
    events: &Events,
    parent: &Generation,
    (name, instruction): (&str, &str),
    (selection, area): (Vec<u8>, Area),
    (seed, tries): (u64, u32),
) -> Generation {
    let started = Instant::now();
    let jobs = studio
        .enqueue(GenerateRequest {
            prompt: instruction.into(),
            parent_id: Some(parent.id.clone()),
            selection: Some(selection),
            seed: Some(seed),
            count: Some(tries),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(jobs.len(), tries as usize);
    for job in &jobs {
        finish(events, studio, &job.id, name).await;
    }
    let before = image::open(&parent.path).unwrap().to_rgb8();
    let (x, y, w, h) = area;
    for (n, job) in jobs.iter().enumerate() {
        let edited = studio.generation(&job.id).unwrap().unwrap();
        assert_eq!((edited.kind.as_str(), edited.width, edited.height), ("edit", parent.width, parent.height));
        assert_eq!((edited.parent_id.as_deref(), edited.seed, edited.prompt.as_str()), (Some(parent.id.as_str()), (seed + n as u64) as i64, instruction));
        let after = image::open(&edited.path).unwrap().to_rgb8();
        let mut much = 0;
        for (px, py, pixel) in after.enumerate_pixels() {
            let old = before.get_pixel(px, py);
            if pixel != old {
                assert!((x..x + w).contains(&px) && (y..y + h).contains(&py), "{name}: changed outside the selection at {px},{py}");
                much += usize::from((0..3).any(|c| pixel.0[c].abs_diff(old.0[c]) > 40));
            }
        }
        println!("{name}, try {} ({:.1} s in the engine, {much} px changed by a lot): {}", n + 1, edited.seconds, edited.path);
    }
    println!("{name}: {:.0?} for {tries}", started.elapsed());
    studio.generation(&jobs[0].id).unwrap().unwrap()
}

async fn generate(studio: &Studio, events: &Events, name: &str, request: GenerateRequest) -> Generation {
    let job = studio.enqueue(request).unwrap()[0].id.clone();
    finish(events, studio, &job, name).await;
    let made = studio.generation(&job).unwrap().unwrap();
    println!("{name} ({:.1} s in the engine): {}", made.seconds, made.path);
    made
}

/// The poster the editing tools are tried on, as one of Ideogram's JSON
/// captions: every element has a box (y0, x0, y1, x1 in thousandths), so the
/// test knows where to select.
const POSTER: &str = r##"{"high_level_description":"A clean coffee shop advertisement poster with a white mug, a headline, the shop's name and a line of small print.","style_description":{"aesthetics":"minimal, modern, high contrast","lighting":"soft studio light","medium":"graphic_design","art_style":"flat editorial poster design with one product photograph","color_palette":["#14233F","#FFFFFF","#F2B84B"]},"compositional_deconstruction":{"background":"A flat deep navy blue background.","elements":[{"type":"text","bbox":[80,100,230,900],"text":"OPEN 24 HOURS","desc":"Large bold white sans-serif headline in capital letters, centred."},{"type":"obj","bbox":[300,300,760,700],"desc":"A plain white ceramic coffee mug with a little steam, photographed front on."},{"type":"text","bbox":[800,220,850,780],"text":"CAFE NOVA","desc":"Medium amber sans-serif capital letters with wide letter spacing, centred."},{"type":"text","bbox":[900,150,940,850],"text":"Fresh coffee, pastries and sandwiches. Free refills before 8 am.","desc":"One line of small thin white sans-serif text, centred."}]}}"##;

/// The tools an image is worked on with after it is made, in the order a
/// person would use them on an advert: a chain of edits to selected parts
/// (change a headline, correct small print, remove an element, add text,
/// recolour an object), two tries of one edit, an upscale, then small print
/// and a sharpening at twice the pixels, and a new image from two references.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the engine environment and the model weights"]
async fn the_editing_tools_on_a_designed_poster() {
    let (studio, events, _) = start("real-tools").await;
    let size = (928, 1152);
    let poster = generate(&studio, &events, "the poster", GenerateRequest { prompt: POSTER.into(), width: Some(size.0), height: Some(size.1), seed: Some(21), ..Default::default() }).await;

    // Each edit is made on the result of the one before. The second is asked
    // for twice over, as two tries.
    let edits: [(&str, Area, String, u32); 5] = [
        ("headline", (50, 60, 828, 240), change_text("OPEN LATE"), 1),
        ("small print", (90, 1016, 748, 90), change_text("Fresh coffee, pastries and soup. Free refills before 9 am."), 2),
        ("remove the name", (160, 896, 608, 110), REMOVE.into(), 1),
        ("add text", (30, 480, 220, 160), "Add the text \"NEW\" in bold amber capital letters on the navy background.".into(), 1),
        ("recolour the mug", (240, 320, 450, 580), "Make the mug bright orange. Keep its shape, the steam and the background the same.".into(), 1),
    ];
    let mut current = poster.clone();
    for (n, (name, area, instruction, tries)) in edits.into_iter().enumerate() {
        current = edit_part(&studio, &events, &current, (name, &instruction), (boxed(size, area), area), (40 + n as u64, tries)).await;
    }
    assert_eq!(studio.lineage(&current.id).unwrap().len(), 6);

    // Twice the pixels, then the small print again (the same selection,
    // doubled), and the headline, which the resampling left soft, sharpened.
    let big = studio.upscale(&current.id).await.unwrap();
    let double = (size.0 * 2, size.1 * 2);
    assert_eq!((big.kind.as_str(), big.width, big.height), ("upscale", double.0, double.1));
    let print = (180, 2032, 1496, 180);
    let fine = edit_part(
        &studio,
        &events,
        &big,
        ("small print at twice the pixels", &change_text("Fresh coffee, pastries and soup. Free refills before 10 am, every day of the week.")),
        (boxed(double, print), print),
        (50, 1),
    )
    .await;
    let headline = (100, 120, 1656, 480);
    let sharp = edit_part(&studio, &events, &fine, ("sharpen the headline", SHARPEN), (boxed(double, headline), headline), (51, 1)).await;

    // A new image from two references. The large one is read at the size of
    // the picture being made, not at its own four megapixels.
    let scene = generate(
        &studio,
        &events,
        "an image from two references",
        GenerateRequest {
            prompt: "A photograph of a small café counter in morning light. The poster from image 1 hangs framed on the wall behind the counter, and the mug from image 2 stands on the counter in the foreground.".into(),
            width: Some(1024),
            height: Some(1024),
            seed: Some(60),
            references: vec![sharp.path.clone(), poster.path.clone()],
            ..Default::default()
        },
    )
    .await;
    assert_eq!((scene.kind.as_str(), scene.width, scene.height), ("generate", 1024, 1024));
    assert!(studio.engine_log().contains("1024x1024, references: 896x1120, 928x1152"), "{}", studio.engine_log());
    assert_eq!(studio.list_generations(20, 0).unwrap().len(), 11);

    studio.unload_model().await.unwrap();
}

/// The photograph the tools are tried on, with a box for every element.
const PHOTO: &str = r##"{"high_level_description":"A golden retriever sitting on a wooden porch beside a red ball and a steel dog bowl with a name on it.","style_description":{"aesthetics":"warm, natural, candid","lighting":"soft late afternoon sunlight","photo":"35mm lens, eye level, shallow depth of field, sharp focus on the dog","medium":"photograph"},"compositional_deconstruction":{"background":"A wooden porch with weathered grey planks and a pale blue clapboard wall behind.","elements":[{"type":"obj","bbox":[140,330,900,700],"desc":"A golden retriever sitting upright, facing the camera, mouth open, wearing a blue bandana."},{"type":"obj","bbox":[720,110,880,250],"desc":"A bright red rubber ball lying on the planks."},{"type":"obj","bbox":[690,740,900,950],"desc":"A stainless steel dog bowl on the planks."},{"type":"text","bbox":[770,790,840,900],"text":"MAX","desc":"Bold black capital letters printed on the side of the bowl."}]}}"##;

/// The same tools on a photograph, where nothing is flat: an object (a red
/// one, inside the red mark) is taken off a floor of planks, lettering on an
/// object is changed, and a part that was painted rather than boxed, on a
/// canvas half the image's size, is recoloured. Then the whole picture is
/// restyled and relit, each from a description.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the engine environment and the model weights"]
async fn the_editing_tools_on_a_photograph() {
    let (studio, events, _) = start("real-photo").await;
    let size = (1152, 864);
    let photo = generate(&studio, &events, "the photograph", GenerateRequest { prompt: PHOTO.into(), width: Some(size.0), height: Some(size.1), seed: Some(31), ..Default::default() }).await;

    // The ball and the shadow it casts to its right.
    let ball = (105, 600, 345, 200);
    let no_ball = edit_part(&studio, &events, &photo, ("remove the ball", REMOVE), (boxed(size, ball), ball), (70, 1)).await;
    let name = (890, 655, 160, 90);
    let renamed = edit_part(&studio, &events, &no_ball, ("the name on the bowl", &change_text("BUDDY")), (boxed(size, name), name), (71, 1)).await;
    // An ellipse over the bandana: centre 540,404 and radii 130,110 in the
    // image. Its bounding box is checked two pixels wide of that, for the
    // painting's scaling.
    let bandana = painted((size.0 / 2, size.1 / 2), |x, y| {
        let (dx, dy) = ((x as f32 - 270.0) / 65.0, (y as f32 - 202.0) / 55.0);
        dx * dx + dy * dy <= 1.0
    });
    let red = edit_part(&studio, &events, &renamed, ("recolour the bandana", "Make the bandana bright red."), (bandana, (408, 292, 264, 224)), (72, 1)).await;
    // The corner of that box is outside the ellipse, and so untouched.
    assert_eq!(image::open(&red.path).unwrap().to_rgb8().get_pixel(416, 300), image::open(&renamed.path).unwrap().to_rgb8().get_pixel(416, 300));

    let whole = [
        ("restyle", "Turn this photograph into a watercolour painting: soft translucent washes of colour, visible paper texture, loose brush edges and a muted palette. Keep the composition the same."),
        ("relight", "Make it night time: a dark blue evening, the porch lit by one warm lamp from the left, with long soft shadows. Keep everything else the same."),
    ];
    for (n, (name, instruction)) in whole.into_iter().enumerate() {
        let edited = generate(&studio, &events, name, GenerateRequest { prompt: instruction.into(), parent_id: Some(red.id.clone()), seed: Some(80 + n as u64), ..Default::default() }).await;
        assert_eq!((edited.kind.as_str(), edited.width, edited.height, edited.parent_id.as_deref()), ("edit", size.0, size.1, Some(red.id.as_str())));
    }
    assert_eq!(studio.list_generations(20, 0).unwrap().len(), 6);

    studio.unload_model().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the engine environment and the model weights"]
async fn generate_edit_and_cancel_with_the_real_model() {
    let (studio, events, status) = start("real").await;

    // The build under test sets the number of steps: 12 for Ideogram, 8 for
    // Qwen-Image-2.1 Turbo, 40 for the full Qwen-Image-2.1.
    let build_steps = studio_core::models::build(status.active_model.as_deref().unwrap()).unwrap().steps;

    // A size this Mac cannot hold, or the model does not draw, is refused
    // before it reaches the engine.
    if status.max_pixels.is_some_and(|max| max < 4096 * 4096) {
        let refused = studio.enqueue(GenerateRequest { prompt: "x".into(), width: Some(4096), height: Some(4096), ..Default::default() });
        let message = refused.unwrap_err().to_string();
        assert!(message.contains("memory") || message.contains("largest pictures"), "{message}");
    }

    // Text to image.
    let started = Instant::now();
    let job = studio
        .enqueue(GenerateRequest {
            prompt: "A red enamel mug on a wooden desk beside an open notebook, soft window light. The mug has the word \"LOCAL\" printed on it in white capital letters.".into(),
            width: Some(1024),
            height: Some(1024),
            seed: Some(7),
            ..Default::default()
        })
        .unwrap()[0]
        .id
        .clone();
    finish(&events, &studio, &job, "text to image").await;
    let first = studio.generation(&job).unwrap().unwrap();
    println!("generated {} x {} in {:.0?} ({:.1} s in the engine): {}", first.width, first.height, started.elapsed(), first.seconds, first.path);
    assert_eq!((first.width, first.height, first.seed, first.steps), (1024, 1024, 7, build_steps));
    assert!(PathBuf::from(&first.thumb).is_file());
    // Every sampling step was reported, in order.
    let steps: Vec<u32> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Job { job: j } if j.id == job && j.status == JobStatus::Running && j.step > 0 => Some(j.step),
            _ => None,
        })
        .collect();
    assert_eq!(steps, (1..=build_steps).collect::<Vec<u32>>());
    // A real picture, not a flat or noisy frame: many distinct colours, and
    // neighbouring pixels mostly alike.
    let image = image::open(&first.path).unwrap().to_rgb8();
    let colours: std::collections::HashSet<[u8; 3]> = image.pixels().map(|p| p.0).collect();
    let smooth = image
        .enumerate_pixels()
        .filter(|(x, y, p)| *x > 0 && (0..3).all(|c| p.0[c].abs_diff(image.get_pixel(x - 1, *y).0[c]) < 24))
        .count() as f64
        / (1023.0 * 1024.0);
    assert!(colours.len() > 5_000 && smooth > 0.8, "{} colours, {smooth:.2} smooth", colours.len());

    // Edit it. The engine's snapback keeps every pixel the edit did not change.
    let started = Instant::now();
    let job = studio
        .enqueue(GenerateRequest {
            prompt: "Make the mug cobalt blue. Keep everything else the same.".into(),
            parent_id: Some(first.id.clone()),
            seed: Some(3),
            ..Default::default()
        })
        .unwrap()[0]
        .id
        .clone();
    finish(&events, &studio, &job, "edit").await;
    let edited = studio.generation(&job).unwrap().unwrap();
    println!("edited in {:.0?} ({:.1} s in the engine): {}", started.elapsed(), edited.seconds, edited.path);
    assert_eq!((edited.kind.as_str(), edited.width, edited.height, edited.snapback), ("edit", 1024, 1024, true));
    assert_eq!(studio.lineage(&edited.id).unwrap().len(), 2);
    let after = image::open(&edited.path).unwrap().to_rgb8();
    let changed = image.pixels().zip(after.pixels()).filter(|(a, b)| a != b).count() as f64 / (1024.0 * 1024.0);
    println!("the edit changed {:.1}% of the pixels", changed * 100.0);
    assert!(changed > 0.005, "the edit should be visible");
    assert!(changed < 0.9, "snapback should have restored the untouched pixels");

    // Cancel a running job, then run another: the worker comes back.
    let job = studio
        .enqueue(GenerateRequest { prompt: "A lighthouse at dusk".into(), width: Some(1024), height: Some(1024), ..Default::default() })
        .unwrap()[0]
        .id
        .clone();
    wait_for(&events, "the third job to reach step 3", 10, |ev| {
        ev.iter().any(|e| matches!(e, Event::Job { job: j } if j.id == job && j.step >= 3))
    })
    .await;
    let started = Instant::now();
    studio.cancel(&job);
    wait_for(&events, "the cancel", 1, |ev| matches!(last_job(ev, &job), Some((JobStatus::Cancelled, _)))).await;
    println!("cancelled in {:.1?}", started.elapsed());
    let started = Instant::now();
    let job = studio
        .enqueue(GenerateRequest {
            prompt: "A paper boat on a puddle, overcast light".into(),
            width: Some(768),
            height: Some(512),
            steps: Some(8),
            seed: Some(11),
            ..Default::default()
        })
        .unwrap()[0]
        .id
        .clone();
    finish(&events, &studio, &job, "the job after a cancel").await;
    let small = studio.generation(&job).unwrap().unwrap();
    println!("after the cancel: {} x {} in {:.0?} with a fresh worker: {}", small.width, small.height, started.elapsed(), small.path);
    assert_eq!((small.width, small.height, small.steps), (768, 512, 8));
    assert_eq!(studio.list_generations(10, 0).unwrap().len(), 3);

    studio.unload_model().await.unwrap();
}
