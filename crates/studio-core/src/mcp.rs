//! The MCP server an assistant's app starts: `local-studio --mcp`.
//!
//! Claude Desktop, Claude Code, Codex and the ChatGPT desktop app each run a
//! local MCP server as a child process and talk to it over stdin and stdout.
//! This is that process. It owns no model and no library: every tool call goes
//! to the running app over the socket in `remote.rs`, and the app is opened
//! first if it is closed. So a picture an assistant asks for is queued, drawn
//! and kept exactly like one asked for in the window.
//!
//! The protocol itself (both the 2025 handshake and the 2026-07-28 one without
//! a handshake) is rmcp's, the official Rust SDK.

use crate::imageops;
use crate::remote::{Call, EditArgs, GenerateArgs, ImageArgs, ImportArgs, ListArgs, Reply, ShapeArgs, WaitArgs};
use base64::Engine as _;
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ServerHandler, ServiceExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// What the assistant is told once, when it connects. The model draws what a
/// prompt says and no more, so most of this is about writing the prompt.
const INSTRUCTIONS: &str = r#"Local Studio makes and edits images on this Mac with the model the person chose in the app, Ideogram 4.6 Dev or Qwen-Image-2.1 (studio_status says which). Every image lands in the app's library, where the person sees it too.

Writing the prompt is your job. The model draws what the prompt describes and does not expand a brief: "make an ad for this vial" returns a picture of the vial. Describe the finished picture instead: the subject, the setting, the composition, the light, the style and, for a design, the layout, the colours and the lettering. Put every piece of text the picture should show in "double quotes" (“curly” ones work as well). Three to six sentences is a good length.

To use a picture of the person's (a product photo, a logo), bring it in with import_image, pass its id in reference_image_ids and call it "image 1" in the prompt, "image 2" for the next. Say what to take from it and where it goes.

generate_image makes a new picture. edit_image changes one that exists and keeps the rest; give it one change per call. change_shape makes a version of a picture in another shape, such as a 4:3 advert as 1:1 or 9:16.

One image takes from about half a minute (1K, no references) to several minutes (2K, or with references), and the first one after the app opens also waits for the model to load. Work at 1K until the picture is right, then ask for 2K. The model does not always do what it is told, and nothing in the result says so: look at every image that comes back, and when the result matters ask for 2 to 4 variations and choose.

Setting up the engine, downloading a model and deleting images are done by the person in the app. studio_status says whether the app is ready."#;

/// How long to wait for the app to answer on its socket after opening it.
const LAUNCH_WAIT: Duration = Duration::from_secs(30);

/// A result carries at most this many pictures, so that it stays well under
/// the megabyte some assistants' apps allow one tool result.
const MAX_PREVIEWS: usize = 4;

/// The long side of a preview in pixels: of one picture, and of each of several.
const PREVIEW: (u32, u32) = (1024, 768);

/// The same for an assistant that takes turns with the image model: a language model on
/// this Mac, which keeps every picture it is shown in memory until its session ends or is
/// compacted. Qwen4 35B reads a picture in squares of 32 px, one token each, so a 2:3
/// page costs it 672 tokens at 1024 px, 532 at 896 and 384 at 768. Shown three test pages
/// of balloon lettering 18 to 64 px high on a 2K page (2026-12-13), it read 40 of 42 lines
/// at 1024 px, 38 at 896, 37 at 832, 35 at 768 and 34 at 640. 896 is the smallest size
/// that lost one line more than the smallest lettering.
const PREVIEW_TAKING_TURNS: (u32, u32) = (896, 768);

#[derive(Clone)]
pub struct Server {
    socket: PathBuf,
    /// The app bundle to open when nothing answers on the socket.
    app: Option<PathBuf>,
    /// `--take-turns`: passed on with every call, see `remote::Call`.
    take_turns: bool,
    tool_router: ToolRouter<Self>,
}

/// Serves MCP on stdin and stdout until the assistant's app closes them.
pub async fn run(socket: PathBuf, app: Option<PathBuf>, take_turns: bool) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (stdin, stdout) = rmcp::transport::stdio();
    serve(socket, app, take_turns, stdin, stdout).await
}

/// Serves MCP on any pair of streams. The tests use an in-memory pair.
pub async fn serve<R, W>(socket: PathBuf, app: Option<PathBuf>, take_turns: bool, read: R, write: W) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let server = Server { socket, app, take_turns, tool_router: Server::tool_router() };
    server.serve((read, write)).await?.waiting().await?;
    Ok(())
}

#[tool_router]
impl Server {
    #[tool(
        description = "Says whether Local Studio is ready: the engine, the model, the image sizes this Mac can make, and what is in the queue. Opens the app if it is closed.",
        annotations(title = "Studio status", read_only_hint = true, open_world_hint = false)
    )]
    async fn studio_status(&self) -> CallToolResult {
        self.forward("studio_status", serde_json::json!({})).await
    }

    #[tool(
        description = "Makes new images from a description, optionally drawing from library images, and returns them to look at. Waits up to 40 seconds; images that need longer are reported as job ids to collect with wait_for_images.",
        annotations(title = "Generate image", read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn generate_image(&self, Parameters(arguments): Parameters<GenerateArgs>) -> CallToolResult {
        self.forward("generate_image", arguments).await
    }

    #[tool(
        description = "Changes a library image by instruction and returns the result to look at. The result is a new image; the original is kept. Waits up to 40 seconds; edits that need longer are reported as job ids to collect with wait_for_images.",
        annotations(title = "Edit image", read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn edit_image(&self, Parameters(arguments): Parameters<EditArgs>) -> CallToolResult {
        self.forward("edit_image", arguments).await
    }

    #[tool(
        description = "Makes a version of a library image in another shape, for example a 4:3 advert as 1:1 or 9:16. The model draws the picture again for the new shape with the same scene, objects and text, so things can move: look at the result. Asked for the image's own shape at another size, it resizes the image as it is, without the model. Waits up to 40 seconds; images that need longer are reported as job ids to collect with wait_for_images.",
        annotations(title = "Change shape", read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn change_shape(&self, Parameters(arguments): Parameters<ShapeArgs>) -> CallToolResult {
        self.forward("change_shape", arguments).await
    }

    #[tool(
        description = "Waits up to 40 seconds for jobs an earlier call reported as not finished, and returns the images that are done. Call it again while jobs remain.",
        annotations(title = "Wait for images", read_only_hint = true, open_world_hint = false)
    )]
    async fn wait_for_images(&self, Parameters(arguments): Parameters<WaitArgs>) -> CallToolResult {
        self.forward("wait_for_images", arguments).await
    }

    #[tool(
        description = "Lists the library's images, newest first, one line each: id, what it is, size, age and the start of its prompt. It returns no pictures; use get_image to look at one and to read its whole prompt.",
        annotations(title = "List images", read_only_hint = true, open_world_hint = false)
    )]
    async fn list_images(&self, Parameters(arguments): Parameters<ListArgs>) -> CallToolResult {
        self.forward("list_images", arguments).await
    }

    #[tool(
        description = "Returns one library image to look at, with its size, prompt and file.",
        annotations(title = "Get image", read_only_hint = true, open_world_hint = false)
    )]
    async fn get_image(&self, Parameters(arguments): Parameters<ImageArgs>) -> CallToolResult {
        self.forward("get_image", arguments).await
    }

    #[tool(
        description = "Copies an image file from this Mac into the library, so that it can be a reference image or be edited. Returns its id. The file itself is left as it is.",
        annotations(title = "Import image", read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn import_image(&self, Parameters(arguments): Parameters<ImportArgs>) -> CallToolResult {
        self.forward("import_image", arguments).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("local-studio", env!("CARGO_PKG_VERSION")).with_title("Local Studio"))
            .with_instructions(INSTRUCTIONS)
    }
}

impl Server {
    /// Passes one tool call to the app and turns its reply into an MCP result.
    /// Whatever goes wrong comes back as a result the assistant can read.
    async fn forward(&self, tool: &str, arguments: impl serde::Serialize) -> CallToolResult {
        let call = Call { tool: tool.to_string(), arguments: serde_json::to_value(arguments).unwrap_or_default(), take_turns: self.take_turns };
        let reply = match self.ask(&call).await {
            Ok(reply) => reply,
            Err(message) => Reply::error(message),
        };
        let mut text = reply.text;
        let mut content = Vec::new();
        let (one, several) = if self.take_turns { PREVIEW_TAKING_TURNS } else { PREVIEW };
        let side = if reply.images.len() == 1 { one } else { several };
        // A model that takes turns named the file it imports, and is not shown it again.
        let shown = if self.take_turns && tool == "import_image" { 0 } else { MAX_PREVIEWS };
        for path in reply.images.iter().take(shown) {
            match imageops::preview_jpeg(Path::new(path), side) {
                Ok(jpeg) => content.push(ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(jpeg), "image/jpeg")),
                Err(e) => text.push_str(&format!("\nNo preview of {path}: {e}")),
            }
        }
        if reply.images.len() > MAX_PREVIEWS {
            text.push_str(&format!("\nOnly the first {MAX_PREVIEWS} pictures are shown. Use get_image for the others."));
        }
        content.insert(0, ContentBlock::text(text));
        match reply.is_error {
            true => CallToolResult::error(content),
            false => CallToolResult::success(content),
        }
    }

    async fn ask(&self, call: &Call) -> Result<Reply, String> {
        let gone = "Local Studio closed before it answered. Open it and try again.";
        let (read, mut write) = self.connect().await?.into_split();
        let mut line = serde_json::to_vec(call).map_err(|e| e.to_string())?;
        line.push(b'\n');
        write.write_all(&line).await.map_err(|_| gone)?;
        match BufReader::new(read).lines().next_line().await {
            Ok(Some(answer)) => serde_json::from_str(&answer).map_err(|e| format!("Local Studio's answer was not understood: {e}")),
            _ => Err(gone.into()),
        }
    }

    /// Connects to the app, opening it first if nothing answers.
    async fn connect(&self) -> Result<UnixStream, String> {
        if let Ok(stream) = UnixStream::connect(&self.socket).await {
            return Ok(stream);
        }
        let Some(app) = &self.app else {
            return Err("Local Studio is not running. Open it and try again.".into());
        };
        // -g: in the background, so the assistant's app keeps the keyboard.
        let opened = tokio::process::Command::new("/usr/bin/open").arg("-g").arg(app).status().await;
        if !opened.is_ok_and(|status| status.success()) {
            return Err(format!("Local Studio could not be opened ({}). Open it and try again.", app.display()));
        }
        let deadline = tokio::time::Instant::now() + LAUNCH_WAIT;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Ok(stream) = UnixStream::connect(&self.socket).await {
                return Ok(stream);
            }
        }
        Err("Local Studio was opened but did not answer. If another version of it is running, quit that one and try again.".into())
    }
}
