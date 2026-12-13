//! Thin Tauri shell: every command forwards to `studio_core::Studio`, and every
//! core event is re-emitted to the UI on the "studio" channel.

use std::path::PathBuf;
use studio_core::store::Generation;
use studio_core::{Config, GenerateRequest, JobState, Reshaped, Status, Studio};
use tauri::{Emitter, Manager, State};

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[tauri::command]
fn get_status(studio: State<'_, Studio>) -> Status {
    studio.status()
}

#[tauri::command]
fn engine_log(studio: State<'_, Studio>) -> String {
    studio.engine_log()
}

#[tauri::command]
fn setup_engine(studio: State<'_, Studio>) -> CmdResult<()> {
    studio.setup_engine().map_err(err)
}

#[tauri::command]
fn download_model(studio: State<'_, Studio>, id: String) -> CmdResult<()> {
    studio.download_model(&id).map_err(err)
}

#[tauri::command]
fn set_active_model(studio: State<'_, Studio>, id: String) -> CmdResult<()> {
    studio.set_active_model(&id).map_err(err)
}

#[tauri::command]
fn set_low_memory(studio: State<'_, Studio>, on: bool) -> CmdResult<()> {
    studio.set_low_memory(on).map_err(err)
}

#[tauri::command]
async fn unload_model(studio: State<'_, Studio>) -> CmdResult<()> {
    studio.unload_model().await.map_err(err)
}

#[tauri::command]
fn generate(studio: State<'_, Studio>, request: GenerateRequest) -> CmdResult<Vec<JobState>> {
    studio.enqueue(request).map_err(err)
}

#[tauri::command]
fn cancel_job(studio: State<'_, Studio>, id: String) {
    studio.cancel(&id)
}

#[tauri::command]
fn list_jobs(studio: State<'_, Studio>) -> Vec<JobState> {
    studio.list_jobs()
}

#[tauri::command]
fn list_generations(studio: State<'_, Studio>, limit: u32, offset: u32) -> CmdResult<Vec<Generation>> {
    studio.list_generations(limit, offset).map_err(err)
}

#[tauri::command]
fn lineage(studio: State<'_, Studio>, id: String) -> CmdResult<Vec<Generation>> {
    studio.lineage(&id).map_err(err)
}

#[tauri::command]
fn children(studio: State<'_, Studio>, id: String) -> CmdResult<Vec<Generation>> {
    studio.children(&id).map_err(err)
}

#[tauri::command]
fn set_favorite(studio: State<'_, Studio>, id: String, favorite: bool) -> CmdResult<()> {
    studio.set_favorite(&id, favorite).map_err(err)
}

#[tauri::command]
fn delete_generation(studio: State<'_, Studio>, id: String) -> CmdResult<()> {
    studio.delete_generation(&id).map_err(err)
}

#[tauri::command]
async fn import_image(studio: State<'_, Studio>, path: String) -> CmdResult<Generation> {
    studio.import_image(PathBuf::from(path)).await.map_err(err)
}

#[tauri::command]
async fn upscale(studio: State<'_, Studio>, id: String) -> CmdResult<Generation> {
    studio.upscale(&id).await.map_err(err)
}

/// A version of an image in another shape or size; see `Studio::reshape`.
#[tauri::command]
async fn reshape(studio: State<'_, Studio>, id: String, aspect: (u32, u32), base: u32, count: Option<u32>) -> CmdResult<Reshaped> {
    studio.reshape(&id, aspect, base, count, None).await.map_err(err)
}

/// Shows a library image in Finder. Takes the image's id and looks the file up,
/// so the page can never hand `open` a path or an option of its choosing.
#[tauri::command]
fn reveal_in_finder(studio: State<'_, Studio>, id: String) -> CmdResult<()> {
    let generation = studio.generation(&id).map_err(err)?.ok_or("That image is no longer in the library.")?;
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/open").args(["-R", &generation.path]).spawn().map_err(err)?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = generation;
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();
    // `local-studio --mcp` is the MCP server an assistant's app starts
    // (studio_core::mcp). It opens no window; it passes tool calls to the app.
    if std::env::args().any(|arg| arg == "--mcp") {
        let data_dir = PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join("Library/Application Support")
            .join(&context.config().identifier);
        // The bundle this binary sits in (X.app/Contents/MacOS/local-studio),
        // for opening the app when it is closed. None in a development build.
        let app = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.ancestors().nth(3).map(PathBuf::from))
            .filter(|bundle| bundle.extension().is_some_and(|e| e == "app"));
        let socket = data_dir.join(studio_core::remote::SOCKET_NAME);
        // For an assistant that is a language model on this Mac (LM Studio, Bionic).
        let take_turns = std::env::args().any(|arg| arg == "--take-turns");
        if let Err(e) = tauri::async_runtime::block_on(studio_core::mcp::run(socket, app, take_turns)) {
            eprintln!("local-studio --mcp: {e}");
            std::process::exit(1);
        }
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let socket = data_dir.join(studio_core::remote::SOCKET_NAME);
            let config = Config {
                data_dir,
                python: std::env::var_os("IDEOGRAM_STUDIO_PYTHON").map(PathBuf::from),
                fake: std::env::var("IDEOGRAM_STUDIO_FAKE").map(|v| v == "1").unwrap_or(false),
            };
            let handle = app.handle().clone();
            // `Studio::start` spawns its queue task, so enter the async runtime first.
            let studio = tauri::async_runtime::block_on(async move {
                let studio = Studio::start(
                    config,
                    Box::new(move |event| {
                        let _ = handle.emit("studio", &event);
                    }),
                )?;
                // Assistants reach the app through this socket (studio_core::remote).
                // The app works without it, so a failure here is only reported.
                if let Err(e) = studio_core::remote::serve(studio.clone(), &socket) {
                    eprintln!("Assistants cannot reach this copy of the app: {e}");
                }
                Ok::<_, studio_core::Error>(studio)
            })?;
            app.manage(studio);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            engine_log,
            setup_engine,
            download_model,
            set_active_model,
            set_low_memory,
            unload_model,
            generate,
            cancel_job,
            list_jobs,
            list_generations,
            lineage,
            children,
            set_favorite,
            delete_generation,
            import_image,
            upscale,
            reshape,
            reveal_in_finder
        ])
        .run(context)
        .expect("error while running Local Studio");
}
