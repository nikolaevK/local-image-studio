# Local Studio: instructions for an AI agent

You are probably here for one of two jobs: to install this app on a Mac and confirm that it
works, or to change its code. Both are covered below. `README.md` says what the app does,
what has been verified and what has not.

## What this is

A Mac desktop app (Tauri 2: Rust and React) that runs the Ideogram 4.6 Dev image model on the
Mac itself, through mflux on Apple MLX, and Qwen-Image-2.1 beside it (README,
"Qwen-Image-2.1"). Apple Silicon only. Nothing is shipped prebuilt: the
app is built from this source, then sets up its own Python environment ("the engine") and
downloads the model weights from Hugging Face. Both of those are buttons in the app.

## Install it on a Mac

Needs: Apple Silicon, 24 GB of memory or more (36 GB for the recommended 8-bit build), and
about 25 GB of free disk for the 8-bit build (weights 18.8 GB, engine about 2.5 GB with its
package cache, the build and the Rust toolchain about 2 GB). The two Qwen-Image-2.1 builds
are optional: 36 GB of memory, and 32.5 GB (Turbo) or 33.1 GB of disk each.

### 1. Tools

Four are needed. Check them:

```bash
xcode-select -p && cargo --version && node --version && uv --version
```

Install what is missing. These change the machine, so if the person has not already asked
you to set it up, say what you are about to install first.

| Tool | Install | Note |
| --- | --- | --- |
| Xcode command line tools | `xcode-select --install` | Opens a system dialog that a person has to confirm. Wait until `xcode-select -p` prints a path. |
| Rust | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh -s -- -y` then `. "$HOME/.cargo/env"` | No password needed. |
| uv | `curl -LsSf https://astral.sh/uv/install.sh \| sh` | Installs to `~/.local/bin`, where the app looks for it. `brew install uv` also works. |
| Node.js 18 or newer | `brew install node` | Without Homebrew: the macOS installer from nodejs.org. Either way a person may have to type a password; do not ask them for it in chat. |

### 2. Build and install

```bash
git clone https://github.com/nikolaevK/local-image-studio.git
cd local-image-studio
./install.sh
```

`install.sh` checks the four tools, installs the JS packages from the lockfile, builds
`Local Studio.app` and copies it to `/Applications` (or `~/Applications` when that is not
writable). The build compiles about 250 crates: under a minute on an M5 Max with the crate
sources already downloaded, several minutes on a first run. It ends with the line
`Installed: /Applications/Local Studio.app`. If a tool is missing it lists which, with the
command to install it, and stops. One warning near the end is expected and is not a failure:
`Warn skipping app notarization, no APPLE_ID …`.

The app is built on the Mac it runs on, so macOS does not quarantine it and there is no
Gatekeeper prompt. It is signed ad hoc, not with a Developer ID.

### 3. First run: three steps in the app

Open it: `open "/Applications/Local Studio.app"`. If you can operate the screen, do these;
if not, give them to the person word for word.

1. **Models** (left rail), then **Set up engine**. The log of the install appears under the
   button. It ends with a notice "Engine is ready." and the badge next to the button changes
   from "Not installed" to "Installed". About a minute with a warm package cache, a few on a
   first run (it downloads Python 3.12 and 82 packages, about 1.1 GB installed).
2. On the card marked **Recommended**, press **Download**. A bar shows the percentage. It
   moves in bursts, because files reach the disk in large pieces: it can stand still for 20
   seconds and then jump, and it sits at 99% for some seconds at the end while every file is
   hashed. Measured on one fast line: 18.8 GB in about six minutes. Then the card
   shows "Active", its button reads "In use", and the chip at the top right reads
   "Ideogram 4.6 Dev" with the build's name. On a Mac with 36 GB or more the recommended
   build is 8-bit, 18.8 GB.
3. **Studio**, type a prompt, **Generate** (or Command-Return). The first image takes longer
   because the model is loaded first. Each finished image appears in the gallery.

`./install.sh --engine` does step 1 from the terminal instead, with the same commands.

### 4. Check the result from the terminal

```bash
APP="$HOME/Library/Application Support/com.localstudio.desktop"

cat "$APP/engine.installed"; echo
# -> mflux @ git+https://github.com/felix-ab/mflux@9bd12ded5edc438676453c09a48f152ed20a82b1

"$APP/venv/bin/python3" "$APP/worker.py" --versions
# -> one JSON line containing "ideogram46": true

cat "$APP"/models/*.installed; echo
# -> one "<repo>@<revision>" per downloaded build, written only after every hash matched

for snapshot in "$HOME"/.cache/huggingface/hub/models--*Ideogram-4.6*/snapshots/*; do
  "$APP/venv/bin/python3" "$APP/worker.py" --verify "$snapshot"
done
# -> {"event": "verified", ... "verified_files": 23} for the 8-bit build (21 for 6-bit, 19 for 4-bit)
# Qwen-Image-2.1 is under models--Qwen--Qwen-Image-2.1*: 16 files for Turbo, 25 for the full model

ls "$APP/library"
# -> one PNG per generated image
```

A build counts as installed when its marker file names the pinned revision and the snapshot
folder exists. `"$APP/venv/bin/python3" "$APP/worker.py" --verify` re-hashes the files, so
it is the check to run if a download is in doubt.

To fetch a build without the app (the same command the Download button runs):

```bash
"$APP/venv/bin/python3" "$APP/worker.py" --download OsaurusAI/Ideogram-4.6-dev-mflux-8bit 572fe0967c7a4cfd428cb6aad9875a7c80a6d117
```

The app still shows **Download** afterwards, because only the app writes the marker.
Pressing it then finds the files, hashes them and finishes in under a minute. Repo names
and revisions for the other builds are in `crates/studio-core/src/models.rs`.

## Where things are

| What | Where |
| --- | --- |
| The app's data: library, settings, engine | `~/Library/Application Support/com.localstudio.desktop/` |
| Generated and imported images | `library/` in that folder (PNG), thumbnails in `thumbs/` |
| Library index and settings | `library.sqlite` in that folder |
| The engine's Python environment | `venv/` in that folder |
| Model weights | `~/.cache/huggingface/hub/` (or wherever `HF_HOME` / `HF_HUB_CACHE` point) |
| Engine log | Models, then "Show engine log" |
| The socket an assistant's MCP server talks to | `assistant.sock` in the data folder, there while the app runs |

## When something goes wrong

| What you see | What it means, and what to do |
| --- | --- |
| Models page: "The uv installer was not found" | Install uv (table above), then quit and reopen the app. |
| Engine setup fails at `uv pip install --no-deps mflux @ git+…` | That step needs `git` (Xcode command line tools) and github.com. The engine is one pinned commit of a community fork of mflux, `felix-ab/mflux`; if the fork is gone the commit cannot be fetched, and that is a matter for the maintainer of this repo, not something to work around by installing another mflux. |
| Engine setup fails with a hash mismatch | A package on PyPI no longer matches `worker/engine-requirements.txt`. Stop and report it. Do not remove the hash check. |
| Download: "Hugging Face refused the download" | Only the BF16 build is gated. The person opens the repo page, accepts the license themselves, then runs `"$APP/venv/bin/hf" auth login`. Do not accept a license or enter a token for them. |
| Download stopped (the app was quit, the network dropped) | Press **Download** again. Files that finished are kept; files that were in flight start over. |
| "… does not match its expected hash and has been removed" | A file arrived damaged. Press **Download** again. |
| A size button (2K, 4K) is disabled | The app estimates each job's peak memory and keeps it under 70% of the Mac's. 4K is estimated at about 147 GiB and is disabled on every current Mac. With Qwen-Image-2.1, 4K is disabled whatever the memory: the model's sizes end at 2K. |
| A job fails | The error is on the job's tile; the engine's own output is under Models, "Show engine log". |
| A fresh start is wanted | Quit the app, then remove the data folder and the model's folder in the Hugging Face cache. The data folder holds the person's images: ask before removing it. |

## Working on the code

```bash
cargo test -p studio-core        # 23 unit and 13 end-to-end tests, placeholder engine, no model
npm run build                    # strict TypeScript, then the production bundle
npm run app:fake                 # the app with placeholder images: no engine, no model
npx tauri build --bundles app    # target/release/bundle/macos/Local Studio.app
```

The end-to-end tests start the real worker process, which needs a `python3` with Pillow. If
the Mac's own has none, point them at the engine's:

```bash
IDEOGRAM_STUDIO_PYTHON="$HOME/Library/Application Support/com.localstudio.desktop/venv/bin/python3" cargo test -p studio-core
```

`tests/real_model.rs` runs the same flows against the real model (README, "What has and has
not been verified"). It is not run by default: it needs the engine and the weights, and
takes minutes. `IDEOGRAM_STUDIO_BUILD` picks the build it runs, for example `qwen21-turbo`.

Things to know before changing anything:

- **The pins are deliberate.** The mflux commit (`DEFAULT_MFLUX_SPEC` in
  `crates/studio-core/src/studio.rs`, repeated in `scripts/setup.sh`), every engine package
  with its hash (`worker/engine-requirements.txt`) and each model's revision
  (`crates/studio-core/src/models.rs`) fix exactly what gets installed and run. Move one
  only after reading what changed upstream, and say so in the commit. For Qwen-Image-2.1 the
  worker uses the engine's `QwenImage21Edit` class, its `ModelConfig.qwen_image_21` and
  `qwen_image_21_turbo`, and `diff_snapback`, as they are at the pinned commit, and tells the
  two checkpoints apart by `sample_sigmas` in the snapshot's `model_index.json`.
- **A model's memory estimate is fitted to measurements** (`estimated_peak_gib` and
  `qwen21_peak_gib` in `params.rs`, each with the numbers it came from). A change to how the
  worker loads or runs a model needs them measured again, not adjusted by eye.
- **`worker/worker.py` and `worker/engine-requirements.txt` are compiled into the binary**
  and written to the data folder when the app starts. A change to either needs a rebuild.
- **An assistant can drive the app** (README, "Use it from Claude or ChatGPT"). The running
  app serves `remote.rs` on `assistant.sock` in the data folder; `local-studio --mcp` is the
  MCP server (`mcp.rs`) an assistant's app starts, and it forwards each tool call to that
  socket. The tool descriptions, the argument descriptions (doc comments in `remote.rs`) and
  `INSTRUCTIONS` are what the assistant reads: changing a word there changes how it prompts.
  `remote::WAIT` is 40 s because Codex gives a tool call 60 s. With `--take-turns`
  (README, "With a language model that runs on this Mac") a call that draws unloads
  LM Studio's or Bionic's models through `~/.lmstudio/bin/lms` first, waits up to
  `remote::TURN_WAIT`, and unloads the image model before it answers; run without either
  app open, `lms` starts LM Studio's background service. Its previews are smaller as well
  (`PREVIEW_TAKING_TURNS` in `mcp.rs`, with the reading test the size came from). Adding the server to a person's
  Claude, Codex or Bionic configuration changes their setup: ask first.
- **Download progress is read from the disk**, from the repo's `blobs` folder in the
  Hugging Face cache (`models::downloaded_bytes`). It depends on how huggingface_hub 1.33
  lays out a download; check it again if that package's pin moves.
- **`src/api.ts` has a browser mock**, so `npm run dev` shows the interface without Tauri.
  It proves nothing about the core.
- **Test what you change in the built app**, with the real model when the change touches
  generation, editing, engine setup or downloads. The core tests use a placeholder engine
  and have missed things that a run in the window found.
- **The library is the person's work.** Tests in the app write real images into it. List
  what you added and ask before deleting anything.
