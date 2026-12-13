# Local Studio

A Mac desktop app for running **Ideogram 4.6 Dev** locally, and **Qwen-Image-2.1** beside
it: an LM Studio style model manager plus a create and edit studio. No node graph.

- **Shell:** Tauri 2 (Rust) with a React + TypeScript interface
- **Core:** `crates/studio-core` (Rust): validation, job queue, engine client, snapback, SQLite library
- **Engine:** Apple MLX through [mflux](https://github.com/felix-ab/mflux/tree/ideogram-4.6), run as a
  supervised Python worker (`worker/worker.py`) that the app starts, watches and restarts.
  The worker loads weights from a local folder with the network switched off; only engine
  setup and model downloads go online.
- **Assistants:** an MCP server in the same binary (`local-studio --mcp`) lets Claude or
  ChatGPT's desktop tools make and edit images here; see "Use it from Claude or ChatGPT".

## Install it

On an Apple Silicon Mac with the Xcode command line tools, Rust, Node.js 18+ and
[uv](https://docs.astral.sh/uv/):

```bash
git clone https://github.com/nikolaevK/local-image-studio.git
cd local-image-studio
./install.sh           # checks the tools, builds Local Studio.app, copies it to Applications
```

If a tool is missing, `install.sh` names it with the command that installs it, and stops.
There is no prebuilt download: the app is built on the Mac it runs on, so macOS does not
quarantine it. `AGENTS.md` has the same steps written for an AI agent to carry out, with the
checks that confirm each one.

Then open **Local Studio** and, in the app:

1. **Models → Set up engine.** Creates a private Python environment in
   `~/Library/Application Support/com.localstudio.desktop/venv` and installs the engine into it:
   82 pinned, hash-checked packages (`worker/engine-requirements.txt`), then mflux at its pinned commit.
   `./install.sh --engine` does the same from the terminal.
2. **Models → Download** a build. With 36 GB of memory or more use **8-bit** (18.8 GB). The
   download is pinned to one revision of the repo, takes only weights (safetensors), configs
   and the tokenizer, and every file's hash is checked before the build counts as installed.
   If the app is quit or the network drops on the way, press Download again: files that
   finished are kept. If Hugging Face refuses (the BF16 build is gated), open the repo page,
   accept the license, and run `<venv>/bin/hf auth login` once.
3. **Studio → describe an image → Generate.** Open any result to edit it.

To work on the app from source instead of installing it:

```bash
./scripts/setup.sh     # checks the tools, installs JS packages
npm run app            # first build takes a few minutes
```

To try the interface without a model: `npm run app:fake` (placeholder images, same code paths).

## What works in this first cut

| Area | State |
| --- | --- |
| Text to image, sizes 1K / 2K / 4K, 9 aspect ratios, seed, 1 / 2 / 4 images | Built. Sizes this Mac's memory cannot hold are disabled (4K is estimated at about 147 GiB) |
| Edit an image by instruction; results link into an edit chain | Built. A source too large for this Mac's memory is edited as a scaled-down copy |
| Snapback (restore pixels the edit did not change) | Built: the engine's own pass (Ideogram's). The Rust pass now only serves the placeholder engine |
| Edit one selected part: drag a box or paint over it, then say what to change | Built. See "Editing a part" below. No pixel outside the selection changes; about 45 s for a part up to about a megapixel, whatever the image's size |
| One-click instructions for a selection: Change text, Remove, Sharpen | Built |
| 1, 2 or 4 tries of an edit | Built. Tries differ by seed. The first to finish opens, unless an instruction is being typed or a part is selected; each lists the others under "Other versions" |
| Change shape: a version of an image in another aspect ratio or size | Built. See "Changing shape and size" below. Another shape is drawn again by the model (about 45 s at 1K); the same shape at another size is resized, larger or smaller |
| Use from an assistant (Claude Desktop, Claude Code, Codex) over MCP | Built. See "Use it from Claude or ChatGPT" below |
| Upscale 2x for small text | Built. Resamples the picture (nothing in it changes), so text fixed afterwards keeps twice the pixels |
| Before / after compare slider, edit chain strip, branches, other versions of the same step | Built |
| Reference images with a live token meter; automatic scale-down to the 20,480 token budget (Ideogram; Qwen-Image-2.1 has no such budget) | Built. Chips are numbered the way a prompt refers to them ("image 1", "image 2"). A reference is read at the size of the picture being made (at least a megapixel), which is what makes this fast |
| Reference images for an edit: **＋ Reference** in the editor attaches library images or files | Built. The image being edited is "image 1", the attached ones "image 2", "image 3"…, up to five. They work with a whole-image edit and with a selected part, and stay attached from one step of an edit chain to the next until the editor is closed |
| Job queue with step progress and cancel | Built. Cancel takes about 0.2 s; the next job reloads the model (about 3 s) |
| Library: favorites, delete, show in Finder, full recipe per image | Built. The gallery sets pictures of any shape in rows that fill the window, uncropped and in order (`src/justify.ts`); the star on a tile marks a favorite without opening it |
| Model manager: RAM fit, pinned and verified download with progress, switch build, low memory mode, unload | Built. Builds are grouped by model: Ideogram 4.6 Dev and Qwen-Image-2.1 (see "Qwen-Image-2.1" below) |
| Drag image files onto the window to import them as references | Built. With the editor open they are attached to the edit. Imports apply the camera's rotation and flatten transparency onto white |

Not built: expanding a picture beyond its edges while keeping every existing pixel (padding
it, grey or blurred, and asking the model to continue the scene left the padding as it was;
Change shape redraws the whole picture instead), transparent backgrounds and layers
(the open model has neither), magic prompt (it needs Ideogram's vision-language adapter, which
this mflux build does not carry), a JSON layout builder (a JSON caption typed or pasted into the
prompt box works as it is), presets and brand kits, LoRA loading, signed installer.

## Editing a part

Ideogram 4.6 Dev edits by instruction and takes no mask. Two things follow from that, and both
showed in real use: it cannot be told *which* line of text or which object is meant, and it
redraws the whole picture, so text that was right can come back wrong. Small text suffers
most: below roughly 20 px of letter height the model does not hold a spelling.

So when a part is selected in the editor (**Select a part** drags a box, **Paint a part**
brushes over it), the app does the pointing and the keeping itself:

1. It cuts a patch around the selection and enlarges it, up to 4x, towards one megapixel.
   The less is selected, the larger it is drawn.
2. It draws a red rectangle around the selection on that patch and tells the model that this
   is "the selected area" and the only thing to edit. This is what makes an instruction hit
   the right line or object.
3. The model edits the patch (about 45 s on an M5 Max; a selection larger than a megapixel
   on a 2K image takes longer, 105 to 117 s for 1.8 MP).
4. The patch goes back through the selection only: its overall colour shift is taken out,
   pixels the edit did not really change keep their original values, and the edge is
   feathered. Nothing outside the selection changes, and the rectangle never reaches the image.

The three buttons fill in instructions whose wording was chosen by trying alternatives on the
real model (`imageops::region_prompt` and `PART_ACTIONS` in `src/Editor.tsx` say what lost):

- **Change text**: `Erase all the text in the selected area and write this exact text there
  instead: "..."`. "Replace the text with" kept one of two headline lines in half the tries.
- **Remove**: `Remove the object in the selected area and show the background behind it.`
  Select the object's shadow or reflection with it: nothing outside the selection changes,
  so a shadow left outside stays. Lines of text went every time (3 of 3); objects in a
  photograph went in 6 of 8 tries (a ball, a boat), so ask for two tries.
- **Sharpen**: redraws a soft part crisply and keeps what it says.

Any other instruction can be typed: "Make the mug bright orange", "Add the text "NEW" in
bold amber capitals".

**＋ Reference** attaches other pictures to an edit, from the library or from files. The
picture being edited is "image 1" and the attached ones are "image 2", "image 3"…, so an
instruction can say `The robot holds a small glass vial like the one in image 2`. To put
something from a reference into one place, select that place: with only the robot's hands
selected, the vial was drawn into them and nothing else changed, where the same request
as a whole-image edit replaced the whole panel with the vial (2 of 2 tries). With a
reference attached, keep the selection clear of the picture's edge (see "What has and has
not been verified").

The model does not always do what it is told, and nothing in the result says so. That is
what the **1x / 2x / 4x tries** control is for: each try uses another seed, and the results
sit under "Edits from here" of the picture they were made from, and under "Other versions"
of each other, to choose from.

### Getting text right

- Put text the picture should show in "double quotes" in the prompt.
- To replace text with a whole-image edit, quote the old text as well as the new:
  `Replace the t-shirt text "NO PROBLEM" with "ALL GOOD"`. See the chains under "What has and
  has not been verified" for how often each wording worked.
- At 1K, expect headline and medium text to be right and the smallest lines to be garbled.
  Fix those afterwards: select the line, press **Change text**, type the words.
- **Fix a long line one sentence at a time.** This matters more than anything else here.
  The model works on a patch of about a megapixel, so the more text a selection holds, the
  smaller each letter is in it. A 92-character footer with two misspelled words, selected
  whole (letters about 22 px tall in the patch), came back still misspelled in 5 of 5 tries
  on the 2K image and in about half the tries on the 1K one: the model copies what is there.
  Its first and last sentences, selected separately (letters about 60 px tall), were each
  right at the first try, 5 of 5.
- For a design with small print, press **Upscale 2x for small text** first and fix the lines
  on the larger image: the corrected text is then kept at twice the pixels instead of being
  scaled back down. The upscale only resamples. Letting the model redraw the whole picture at
  twice the size was tried and is not offered: it sharpened the picture and changed "99%" to
  "90%" on the way.
- Adding the product photo as a second reference to a text fix made the text worse, not better.
- Ideogram's JSON captions (with `"type":"text"` elements and boxes) work when typed or pasted
  as the prompt, and are the way to place text deliberately.

## Use it from Claude or ChatGPT

An assistant can work the app on a person's behalf: write the prompt, start the image, look
at the result and correct it. The bridge is an MCP server built into the app. The assistant's
own app starts `local-studio --mcp` and talks to it; that process opens no window and passes
each request to the running app over a private socket in the app's data folder, opening the
app first if it is closed. Images are made on this Mac by the same queue the window uses, and
they appear in the window's gallery as they finish.

```
assistant's app --(MCP over stdio)--> local-studio --mcp --(assistant.sock)--> Local Studio --> the model
```

Add it once to the assistant's app:

| Assistant | How |
| --- | --- |
| Claude Desktop | Add the JSON below to `~/Library/Application Support/Claude/claude_desktop_config.json`, beside what is already there (Settings, Developer, Edit Config opens the file, in versions that show that page), then quit and reopen Claude. `~/Library/Logs/Claude/mcp-server-local-studio.log` says whether it connected |
| Claude Code | `claude mcp add --scope user local-studio -- "/Applications/Local Studio.app/Contents/MacOS/local-studio" --mcp` |
| Codex CLI, the Codex IDE extension and the ChatGPT desktop app | They share `~/.codex/config.toml`: add the TOML below |

```json
{
  "mcpServers": {
    "local-studio": {
      "command": "/Applications/Local Studio.app/Contents/MacOS/local-studio",
      "args": ["--mcp"]
    }
  }
}
```

```toml
[mcp_servers.local-studio]
command = "/Applications/Local Studio.app/Contents/MacOS/local-studio"
args = ["--mcp"]
```

chatgpt.com and claude.ai in a browser, and the phone apps, cannot reach it: they connect to
servers on the public internet, and this one is a program on the Mac. Giving the app a public
address is not built.

The assistant gets eight tools:

| Tool | What it does |
| --- | --- |
| `studio_status` | Whether the engine and a model are ready, which sizes this Mac can make, what is in the queue |
| `generate_image` | New images from a prompt: shape, 1K or 2K, 1 to 4 images, seed, up to 5 library images as references |
| `edit_image` | A library image changed by instruction; the original is kept |
| `change_shape` | A library image in another shape or size (see "Changing shape and size") |
| `wait_for_images` | Collects images that were not finished when an earlier call answered |
| `list_images`, `get_image` | The library as a list, one line an image, and one image to look at with its whole prompt |
| `import_image` | Copies an image file on this Mac into the library, to edit it or use it as a reference |

Deleting images, engine setup, model downloads and settings are not offered: those stay with
the person, in the window.

Things to know:

- **The prompt is the assistant's work.** The model draws what a prompt says and nothing
  more: given "use this vial and make an ad", it draws the vial. The server tells the
  assistant how this model wants to be prompted (describe the finished picture, put text in
  double quotes, refer to references as "image 1"), and the assistant sees each result, so it
  can correct what came out wrong. In a test, Claude Code turned that one-line brief into a
  full art-directed prompt and three ad variations without being asked how.
- **A call answers within 40 seconds.** An image that needs longer comes back as a job id, and
  the assistant collects it with `wait_for_images`. A 1K image takes 30 to 50 s, so one or
  two calls; a 2K image took 5 min 18 s here, which is eight calls. (40 s because Codex
  stops a tool call after 60 s unless `tool_timeout_sec` is raised.)
- **What leaves the Mac.** The model, the weights and the full-size images stay here. The
  assistant itself is a cloud service: the prompts it writes and the previews it is shown
  (JPEG, at most 1024 px on the long side) go to its provider like the rest of that
  conversation.
- **`import_image` reads a file at a path the assistant names**, anywhere this user account
  can read. Whether the assistant's app asks before each tool call is that app's setting.
- **Nothing listens on the network.** The socket is a file, `assistant.sock` in the data
  folder, open to this user account only.

### With a language model that runs on this Mac

Bionic, LM Studio's agent app, can run the assistant itself on the Mac. A large language
model and the image model then want the same memory: Qwen4 35B (35.6 GB loaded) and the
8-bit build's 20 to 36 GB do not fit in 64 GB together. Started with a second argument,
`local-studio --mcp --take-turns`, the server makes them take turns:

1. Before a call that draws (`generate_image`, `edit_image`, `change_shape`, and
   `wait_for_images` while a job is unfinished), every model LM Studio or Bionic holds is
   unloaded with LM Studio's command line tool, `~/.lmstudio/bin/lms unload --all`.
2. The call waits for its pictures however long they take, up to 30 minutes, instead of
   answering after 40 seconds: an early answer would bring the language model back while
   the picture is still being drawn.
3. The image model is unloaded before the answer goes back.
4. Bionic loads its model again by itself when it reads the answer.

In Bionic: Settings, MCP, **Add custom MCP**, "On this computer". The command is the path
of `local-studio` inside the app. Under "Show advanced options" add two arguments, `--mcp`
and `--take-turns`, and set the request timeout to 2100 seconds: Bionic's default of 60
ends a call before a second image is done.

Things to know:

- **Each turn costs time.** The image model is loaded again for every call that draws, and
  the language model for every answer. LM Studio drops a model's prompt cache when it
  unloads it, so the language model also reads the conversation again from the start.
- **A chat in LM Studio itself does not survive it.** In LM Studio 0.4.31 the reply ended
  when its model was unloaded, and the model was not loaded again. Bionic 1.2.6 carried on.
- **Not for an assistant in the cloud.** There is nothing to unload, and with neither
  LM Studio nor Bionic running, `lms` starts LM Studio's background service.
- **A picture started in the window is not covered.** The language model is unloaded only
  for a call the assistant makes.
- **Every picture stays in the language model's memory.** Qwen4 reads a picture in squares
  of 32 px, one token each, and keeps it for the rest of the session: a session here ran out
  of memory (Metal "Insufficient Memory", the model's process at 56 GB) with 65 pictures in
  it. So with `--take-turns` a preview is at most 896 px on the long side instead of 1024,
  which is 532 tokens for a 2:3 page instead of 672, and `import_image` returns no picture
  of a file the model named itself. Smaller previews were tried and cost lettering: of 42
  lines of balloon lettering on three test pages the model read 40 at 1024 px, 38 at 896,
  35 at 768 and 34 at 640. Two things in Bionic matter more. Its own `view_images` takes
  `quality`: `high` sends the whole file (2,240 tokens for a 1280 x 1808 page), `medium`
  800 px (about 450). And `/compact` in the message box replaces the session so far,
  pictures included, with a summary the model writes (read in Bionic 1.2.6's code, not
  run here).
- **Bionic shows its model little of this server.** Its model reaches every MCP tool through
  one of Bionic's own, `call_mcp_tool(mcp_name, tool_name, params_json)`, and is given the
  tools' names and argument names; it reads a tool's description only if it asks for it, and
  the one text it always has is the description typed into Bionic's MCP entry. So say there
  what matters, for example: "Makes and edits images on this Mac with the Local Studio app.
  In a prompt, put the text a picture should show in “curly quotes”, never straight ones:
  params_json must stay valid JSON."
- **Why curly quotes.** `params_json` is a JSON string the model writes itself. In the
  sessions looked at (Qwen4 35B, 2026-12-12 and 13), 7 of 36 drawing calls were rejected by
  Bionic before they reached the app, each at a straight quote around lettering that the
  model had not escaped. The server takes “curly” quotes and gives the image model straight
  ones.
- **A local model can stop by itself.** In the same sessions six turns ended with no answer
  and no call: the model had written its tool call inside its reasoning, where Bionic does
  not run it. Nothing in this server causes or prevents that. `list_images` used to add to
  the load (up to 50,000 characters a call, cut off by Bionic); it now answers with one line
  an image.

## Changing shape and size

**Change shape** in the editor, and `change_shape` for an assistant, make a version of an image
in another shape or size: a 4:3 advert as 1:1 or 9:16, at 1K or 2K.

- **Another shape.** The model draws the picture again for the new shape, with the image as
  its reference and a fixed instruction (`imageops::reshape_prompt`): the same scene, objects
  and style, the exact wording of every text, composed for the new shape. It is a new
  drawing, not a crop or a stretch, so things move and small details change; 1, 2 or 4 tries
  can be asked for. About 45 s at 1K.
- **The same shape at another size.** The image is resized as it is (Lanczos), in under a
  second, and nothing is redrawn: 1184 x 880 becomes 2368 x 1760 at 2K. Smaller works the
  same way.

Two other ways were tried on the real model and lost. Padding the picture to the new shape
and asking the model to fill the padding leaves the padding as it was, grey or blurred. And
an instruction that does not ask for the frame to be filled gave a 9:16 picture with the wide
layout in a band across the middle and dark fades above and below.

## Qwen-Image-2.1

A second model beside Ideogram 4.6 Dev, chosen on the Models page like any other build. It
runs on the same engine: the pinned mflux commit already carries it, so engine setup installs
nothing new. Both builds come from the model's publisher, the `Qwen` organisation on Hugging Face.

| Build | Repo | Download | Steps | New 1K image | 1K edit | New 2K image |
| --- | --- | --- | --- | --- | --- | --- |
| Turbo, 8-bit | `Qwen/Qwen-Image-2.1-Turbo` | 32.5 GB | 8 | about 15 s | about 20 s | about 90 s |
| 8-bit | `Qwen/Qwen-Image-2.1` | 33.1 GB | 40 | about 70 s | about 80 s | not run |

Times are from an M5 Max with 64 GB. What is different from Ideogram:

- **The repos hold full-precision weights.** The worker quantizes them to 8 bits as it loads
  them, every time; with the files in the system's cache that makes the first image about 3 s
  slower than the next. Loaded, the model takes 16.6 GB.
- **One loaded model draws new pictures and edits**: mflux's `QwenImage21Edit`, which draws
  from text alone as well.
- **Sizes: 1K and 2K.** The model's own sizes end at about four megapixels (2048 x 2048,
  2400 x 1792), so 4K is refused whatever the Mac's memory. The model draws on a 32 px grid
  and the app's sizes sit on a 16 px one: for a chosen size the worker draws the next size up
  and crops the centre; an edit that follows its source is drawn at the nearest grid size and
  resampled to the source's.
- **References.** The image being edited and up to five more, as with Ideogram. The model
  reads each at about a megapixel whatever its size, so there is no token budget and the
  meter is not shown; memory grows with their number instead, by about 2.6 GB each from the
  third on.
- **Memory** (`qwen21_peak_gib` in `params.rs`, with the measurements it is fitted to): 22 to
  24 GB for a 1K image or edit, 26 GB at 2K, 30 GB with five references, 34 GB for a 2K image
  from six. There is no low memory mode. The builds are offered from 36 GB of memory, where a
  1K edit is estimated at 23.9 of the 25.2 GB the app allows itself; that was not run on such a Mac.
- **Snapback** is the engine's pass here too (`diff_snapback` is Ideogram's open-source code
  and does not depend on the model), run in the worker when an edit keeps its source's size.
- **An edit never starts from the noise its source was made from.** Given the seed its first
  reference had been generated with, at the same size, the model returned a harshly
  over-sharpened picture (fine-detail contrast 10 to 29, half the pixels moved by more than
  15 levels of 255) every time. So with references the worker derives the noise from the seed
  and the first reference's content: the same seed with the same pictures still repeats a
  result, and the same edits then came out at the source's sharpness.
- **Editing a part, Change shape and the assistant's tools** run the same code and the same
  prompts as with Ideogram. `studio_status` names the model in use, and each result names its build.
- **Download.** The same kinds of file as for Ideogram, plus the small config files of the
  model's processor and scheduler (`QWEN21_PATTERNS` in the worker): 16 files for Turbo, 25
  for the full model, each hashed against the pinned revision.
- **License.** The Qwen Research License: non-commercial, which it defines as "for research
  or evaluation purposes only". Commercial use needs a separate licence from the publisher.
  The Models page says so under the model's name.

## What has and has not been verified

Verified on 2026-12-10 and 2026-12-11 on an Apple M5 Max with 64 GB, macOS 27.2, with the 8-bit build:

- **The real model, in the app window.** In the built `Local Studio.app`, by mouse and keyboard:
  text to image, a whole-image edit with snapback, a 2K image, cancel of a running job, engine
  setup, Show in Finder. Then the editing tools, on a generated ad (1184 x 880) and a
  2048 x 2048 photograph: Upscale 2x; Select a part with Change text and 2 tries; a
  92-character footer corrected one sentence at a time; Remove; Paint a part with a typed
  instruction ("Add a small white sailboat on the water."); Sharpen; the compare slider; the
  queue card with step progress. The saved files were then compared with their sources: every
  change lies inside its selection (the corrected ad differs from its upscaled original in
  1.03% of its pixels, in the two rows of text that were selected).

  What went wrong in that run, and stays true: Remove left the boat in at the first try and
  took it out at the next two; one of four corrected lines came back with stray quotation
  marks drawn around a word; the footer selected whole was not corrected (see "Getting text
  right"). A further try, or a smaller selection, fixed each.
- **Chains built on one start image, in the app window** (2026-12-11, 1K, 12 steps, typed
  whole-image instructions, 43 to 49 s each). Each step was applied to the result of the one
  before, and each result was looked at:

  | Start image | Steps, in order | Result |
  | --- | --- | --- |
  | A woman at a window in a "NO PROBLEM" t-shirt | new slogan, long curly hair, hands on hips and a smile, night with neon light, a low three-quarter camera angle | All right at the first try except the slogan (below). Face, shirt and room carried through all five steps; after the angle change the slogan follows the fabric |
  | An empty green lift | add a man leaning on the left wall | Right at the first try; panels, handrails and buttons unchanged |
  | A colour illustration of a fox under an oak | redraw as a graphite pencil sketch | Right at the first try; same composition, the sign still reads "FOX HOLLOW" |
  | A helmet and gloves on grey | add a "KODA" patch to the helmet, move it to a glove cuff, make the helmet camouflage | Right at the first try each. Asked for "the left glove", it chose the glove on the right of the picture |

  What went wrong, and stays true. `Change the text on the t-shirt to "ALL GOOD"` replaced
  only the second line and gave "NO ALL GOOD", 3 of 3 tries. `Replace the t-shirt text
  "NO PROBLEM" with "ALL GOOD", two lines: "ALL" above "GOOD"` was right 2 of 2. "Warm
  golden-hour sunlight, an orange sunset sky outside" changed the sky and the buildings and
  hardly the light on the person, with snapback on and off (off also darkened the room); the
  night instruction, which said what light falls on her and from where, relit her.
- **The gallery and the editor's lists.** In the app window, with the real library of 23 to
  41 pictures, at the window's opening size and zoomed to a 3840 px screen: rows fill the
  width, Favorites with nothing in it keeps its way back, the star on a tile, "Other
  versions", a finished edit opening for someone who waits. In the browser mock
  (`npm run dev`), with pictures from 9:16 to 21:9: every full row measured 99.99 to 100% of
  the width and no picture was cropped (1622 px of gallery; 864 px by eye); a finished edit
  did not open over a typed instruction; the library kept its scroll position behind the
  editor. `src/justify.ts` was also run apart from the app on 4000 random libraries (every
  picture in exactly one row, in order; full rows fill the width).
- **The real model, through the core.** `tests/real_model.rs` (not run by default) holds three
  tests. One checks the download, generates, edits, cancels and generates again. Two run the
  editing tools: on a designed poster (replace a two-line headline, fix small print with two
  tries, remove a line, add a word, recolour an object, upscale, fix small print on the 2K
  image, sharpen, compose a scene from two references) and on a photograph (remove an object
  with its shadow, change a name on a bowl, recolour through a painted selection, restyle to
  watercolour, relight to night). They assert sizes, seeds, lineage, what the engine was sent,
  and that no pixel outside a selection changed. Whether a picture shows what was asked for
  cannot be asserted: the 17 pictures of the last run were looked at, and all show what was
  asked for.

  ```bash
  IDEOGRAM_STUDIO_PYTHON="$HOME/Library/Application Support/com.localstudio.desktop/venv/bin/python3" \
      cargo test -p studio-core --test real_model -- --ignored --nocapture --test-threads=1
  ```
- **A first install, from nothing** (2026-12-11). A clone of this repo from GitHub was built
  with `./install.sh` (254 crates; the app landed in Applications and its signature verifies).
  A second build of the same source, under another name so that it had an empty data folder
  of its own, and pointed at a model cache that held only the leftovers of an interrupted
  download, was then opened the way Finder opens an app and taken through the first run by
  mouse: **Set up engine** ("Engine is ready."), **Download** on the 4-bit build,
  **Generate**; then, after the app was quit and reopened, **Download** on the 8-bit build
  and **Generate** again.

  | Build | Files | Bytes on disk | Download | First image (1024 x 1024, 12 steps) |
  | --- | --- | --- | --- | --- |
  | 4-bit | 19 | 10,723,186,707 | 3 min | 29 s |
  | 8-bit | 23 | 18,836,216,825 | 6 min | 27 s, showed what was asked for |

  Both byte counts are exactly what the Hub lists for the files the download takes at the
  pinned revision, and every file's hash was checked again afterwards. The leftovers were
  cleared when the first download began, and a finished file among them was kept. The
  percentage followed the bytes on disk without stepping back; it moves in bursts (up to 20 s
  without change, then a jump). With no build chosen by hand, each became the active build
  when it finished, the 8-bit taking over from the 4-bit. The 4-bit image came from a prompt
  that was cut short in typing ("A white cer"), so it shows only that the build loads and
  draws. All four pinned revisions were also looked up on the Hub: each is its repo's head,
  and the files the download takes add up to 18.84, 14.78, 10.72 and 35.03 GB.
- **The assistant bridge and Change shape, with the real model** (2026-12-11, 8-bit build, in a
  second build of the app under another name, with a data folder of its own).

  *An MCP client.* The official Python client (`mcp` 2.3.0) started `local-studio --mcp` and
  called every tool, once with the `initialize` handshake and once with the 2026-07-28
  revision's `server/discover`. With the app closed, the first call opened it. A
  1024 x 1024 image came back from the first call in 33.5 s. An advert drawn from a library
  image (912 x 1152, 49 s) came back as a job id after 40 s and was collected with
  `wait_for_images`. An edit with two tries, an import and the library calls worked; a 4K
  request was refused with the memory estimate. Every returned picture was looked at, and
  each image showed up in the window's gallery as it finished.

  *An assistant.* Claude Code, given this server and the one line "Use that vial and create
  an ad creative for Meta advertising", asked for the status, looked at the vial, wrote a
  full prompt of its own, made three 4:5 variations with the vial as reference, looked at
  them and started a 2K render of one.

  *A language model on the same Mac.* Bionic 1.2.6 with Qwen4 35B A3B (MLX, 4-bit,
  35.6 GB loaded) on a 64 GB M5 Max, connected to a test build started with
  `--mcp --take-turns`, the 8-bit build. Asked in a chat for one 1K picture, Qwen wrote the
  prompt and called `generate_image`; 33 s passed from Qwen being unloaded to Bionic
  loading it again, 28 of them drawing, and Qwen then described the picture it was shown.
  Asked for three 1K variations in one call, it got all three back in that call after 93 s
  and compared them. Then the same with the build from this repo: one 1K picture, 32 s from
  unload to reload, 28 of them drawing, and Qwen described it. Which models were loaded was
  sampled every 2 to 3 s through all three: no sample had both. Not run this way: an edit,
  a 2K image, references, a call that outlasts the 30 minutes, and a job started in the
  window at the same time.

  *Change shape.* Through `change_shape`: a 4:3 coffee advert as 1:1 and as 9:16, a 4:5
  advert as 16:9 and as 9:16, a square product photograph as 16:9. Each filled its frame and
  kept every word (headline, subline, button, label); in one 9:16 the headline runs slightly
  over the cup. The 4:3 advert at 2K came back resized to 2368 x 1760 in 0.2 s, and its own
  shape and size were refused with a message. In the window, **Change shape** on the 4:3
  advert with the shape it starts on (1:1) drew the square version in 42 s and opened it.

  *References in the editor.* In the window of a test build, on an 880 x 1184 comic page
  with a product photograph attached through **＋ Reference** (one run each, 76 to 79 s).
  As a whole-image edit, "the robot holds up a small glass vial like the one in image 2"
  drew the vial from the photograph, but in place of the whole panel; the other three
  panels did not change. With the robot's hands selected, the vial was drawn into them
  and 4% of the picture's pixels changed, all inside the selection. With a selection that
  ran to the picture's right and bottom edges, the result had a red rectangle in it: there
  the rectangle that marks the selection for the model cannot be drawn on all four sides,
  and the model drew one of its own inside the selection. The same selection without a
  reference came back clean (one run, 46 s). The instruction was put into the box by the
  test build, since text could not be typed into its window from outside.
- **Qwen-Image-2.1** (2026-12-12 and 13, the same Mac, both builds).
  - *The files.* Both repos downloaded with the app's own download command: 16 files (Turbo)
    and 25 (full model), every hash equal to the one the pinned revision names. A separate
    check read each safetensors file's header (1,285 tensors a repo, nothing but a header and
    tensor data in any file) and compared every file's name in the cache with the Hub's
    listing for the revision; the Hub's own scan marks every file safe.
  - *The worker, called directly, with Turbo:* the measurements under `qwen21_peak_gib` in
    `params.rs`, at sizes from 912 x 1136 to 2048 x 2048 and with one to six references; an
    edit that keeps its source's size lands on the source to the pixel (best match at no
    shift for 1024 x 1024, within 2 px for a size off the model's grid). Lettering asked for
    in quotes was right in four of the five pictures looked at for it (a shop sign at 1K, a
    jetty sign at 1536 px and, from the app, the same at 1K and a bakery sign at 2K); a small
    jetty sign in one 1K picture came out garbled. With the full model: two new pictures,
    one edit and one picture from two references, at 1K.
  - *In the window of a test build:* the Models page (the model's own group with its license
    line, Download on both cards finding the files and hashing them, Use this build from
    Ideogram to Turbo to the full model and back, the chip at the top right); Generate with
    step progress, 8 of 8; Select a part, then Remove, on a sign (2.5% of the picture's pixels
    changed, all inside the selection, no trace of the red rectangle); a reference chip
    without the token meter, and with it again once Ideogram was the active build.
  - *Through the assistant's tools, against that build:* `studio_status` naming the model;
    new pictures at 1K, 4:5 and 2K (2368 x 1776, 90 s); an edit given its source's own seed
    (clean, where the same request to the worker before the fix was not); an edit with a
    second image as reference; Change shape to 16:9; a 4K request refused with the reason;
    one new picture and one edit with the full model (65 s and 79 s); and, with Ideogram
    active again in the same build, a poster and an edit with a reference.
  - *`tests/real_model.rs`* (`generate_edit_and_cancel_with_the_real_model`) with
    `IDEOGRAM_STUDIO_BUILD=qwen21-turbo` and again with `8bit`: every step reported in order,
    snapback leaving 74% and 73% of the pixels as they were, cancel in 0.2 s and 0.4 s, the
    next job on a fresh worker.

  What went wrong, and how it stands: the over-sharpened same-seed edits described under
  "Qwen-Image-2.1" (fixed in the worker, and the pictures from before the fix are in the
  measurements); text typed into the test build's window from outside arrived cut short, so
  the window's own Generate ran on the two words that did arrive and the fuller prompts went
  through the assistant's tools.
- **Everything else, against the placeholder engine.** `cargo test -p studio-core`: 23 unit tests
  and 13 end-to-end tests that drive the real worker process, protocol, queue, SQLite store,
  snapback, part edits, upscale, cancel, Change shape, and the MCP server through the
  official Rust client (with and without the handshake, an image collected by a second
  call, the app closed, the models taking turns with a stand-in for `lms`). On a Mac whose `python3` has no Pillow, point
  `IDEOGRAM_STUDIO_PYTHON` at the engine's Python as above.
- `cargo check` of the Tauri shell, `npm run build` (strict TypeScript), `npx tauri build --bundles app`.

Measured with 12 steps (model already on disk; loading it takes 2 to 10 s):

| Job | Time | Peak memory (MLX) |
| --- | --- | --- |
| 1024 x 1024 | 28 s | 20.1 GiB |
| 1536 x 1536 | 92 s | 23.3 GiB |
| 2048 x 2048 | 4 min 21 s | 29.4 GiB |
| Edit of a 1024 x 1024 image | 44 s | 25.9 GiB (11.9 GiB less in low memory mode) |
| Edit of a 1536 x 1536 image | 2 min 35 s | 36.2 GiB |
| Edit of a selected part (any image size, patch of about a megapixel) | 42 to 52 s | 26.2 to 26.7 GiB |
| Edit of a selected part of 1.8 megapixels on a 2K image | 105 to 117 s | not measured |
| 1024 x 1024 from two reference images | 73 to 84 s | not measured |
| Change shape at 1K (4:3 to 1:1, 4:3 and 4:5 to 9:16, 4:5 and 1:1 to 16:9) | 42 to 47 s | not measured |
| 1824 x 2288 (4:5 at 2K) from one reference image | 5 min 18 s | not measured |
| Upscale 2x, or a resize to another size | under a second | no model involved |

Memory grows with the square of the image area while sampling, and encoding the image being
edited costs about 8 GiB per megapixel, so the app estimates each job's peak
(`estimated_peak_gib` in `params.rs`) and keeps it under 70% of the Mac's memory: it switches
a job to low memory mode when that is what makes it fit, scales an edit's source down when even
that is not enough, and refuses a chosen size that cannot fit. On this Mac that allows images
up to about 2816 x 2816 and full-size edits up to about 2112 x 2112.

**Not verified:** with Qwen-Image-2.1: any Mac with less than 64 GB (the 36 GB floor is the
estimate's, not a run), the full model above 1K, Paint a part, Change text, Sharpen and
Upscale, more than one try of an edit, a job cancelled from the window, and a call from
Bionic or Claude with `--take-turns` (the tools were called with a test client, without it); a file dropped on the window while the editor is open, and **From a
file…** in the editor's reference list (the list of library images is what was used; the
file button was pressed in the browser preview, which has no engine); more than one
reference attached to an edit; a tool call from Claude Desktop (version 19.9903 started the server from
the entry above and listed its tools, by its own log; no image was made from it yet); Codex
and the ChatGPT desktop app as clients of the MCP server (their entry follows OpenAI's
documentation; Claude Code and the official Python client are what was run); choosing another shape from the list in the built app's window (there the
button was pressed with the shape it starts on; the list, the three sizes and the Resize
button were worked in the browser preview, which has no engine, and the other shapes were
drawn through the assistant's tool, which runs the same code); Change shape at 2K; the 6-bit and BF16 builds (their revisions are pinned and exist, nothing was
downloaded or run; BF16 is gated behind Ideogram's license page, and keeps its license in a
`model_licenses/` folder that the download filter does not take); the 4-bit build beyond one image, whose prompt was cut short; any Mac other
than this one, so the memory estimates for smaller and larger Macs are extrapolated from the
8-bit measurements; a Mac that has never had the build tools or the engine's packages on it
(the rehearsal above reused this Mac's downloaded crates and Python packages); 4K output (no
memory for it here); the `.dmg` target, and signing with a Developer ID (the app is signed
ad hoc, which is enough for a Mac that builds it itself).

`scripts/spike.py` is the original stand-alone benchmark. It takes a repo name or a folder;
give it the verified snapshot folder under `~/.cache/huggingface/hub/` to stay on the checked files.

## Layout

```
crates/studio-core/   Rust core (no Tauri dependency, fully testable)
  src/params.rs         model limits: sizes, 6:1 ratio, reference token budget
  src/engine.rs         Engine trait + worker client (JSON lines over stdio)
  src/imageops.rs       snapback, thumbnails, resizing, cutting out and pasting back a selected part
  src/remote.rs         what an assistant can ask of the app, served on a socket in the data folder
  src/mcp.rs            the MCP server (`local-studio --mcp`): the tools, and the instructions the assistant reads
  src/models.rs         build catalog, RAM detection, Hugging Face cache paths
  src/store.rs          SQLite library and settings
  src/studio.rs         job queue, downloads, engine setup, the app service
  tests/e2e.rs          end-to-end tests against the placeholder engine
  tests/real_model.rs   the same flow, and the editing tools on a poster and a photograph, against the real model (run on request)
src-tauri/            Tauri shell: commands and events only
src/                  React interface (api.ts has a browser mock for `npm run dev`; justify.ts lays out the gallery's rows)
worker/worker.py      MLX worker (also compiled into the app binary)
worker/engine-requirements.txt   the engine's dependencies, pinned with hashes (also compiled in)
install.sh            build the app and copy it to Applications (runs scripts/setup.sh --install)
scripts/              setup.sh, spike.py
AGENTS.md             install, check and development instructions for an AI agent (CLAUDE.md points to it)
```

The plan called for six small crates. They are modules of one crate for now; each module has
no dependency on its siblings' internals, so splitting later is mechanical.

## Notes

- **Engine source.** Ideogram 4.6 support is on a community fork of mflux that is not in an
  official release. The install is pinned to commit `9bd12ded5`, which was reviewed on
  2026-12-10: it is official mflux plus one commit adding five Python files (645 lines) under
  `src/mflux/models/ideogram4_6/`, with no change to install config and no network, shell or
  file-deleting code; its snapback file is identical to Ideogram's own. The pin lives in
  `DEFAULT_MFLUX_SPEC` (`crates/studio-core/src/studio.rs`) and `scripts/setup.sh`. Every other
  package comes from `worker/engine-requirements.txt`: mflux's own lockfile at that commit,
  exported with hashes, so setup resolves nothing and a tampered download fails to install.
  Override the engine with `IDEOGRAM_STUDIO_MFLUX` (that path installs unpinned dependencies).
  Switch to official mflux once it ships Ideogram 4.6. The fork is one person's branch: if it
  is deleted, a fresh engine setup can no longer fetch the pinned commit.
- **Weights.** Each build is pinned to one repo revision (`revision` in `models.rs`). The
  8-bit, 6-bit and 4-bit builds are a community conversion (`OsaurusAI`), not Ideogram's own
  upload. They are safetensors and JSON only, which hold data and no code, and the tokenizer
  matches the one in Ideogram's official repo. After a download the worker re-hashes every
  file against the hash the revision names; a mismatch removes the file and fails the download.
  The two Qwen-Image-2.1 builds are the publisher's own uploads (`Qwen/…`), at full
  precision, with the same pinning and the same hash check.
- **Safety filters.** Ideogram's reference code can call a hosted moderation service; this
  engine has none, for either model. Each model's license terms apply to what you make, and
  keeping to them is on you.
- **Cancel** stops the worker process (mflux has no cooperative cancel). The next job reloads the model.
  The worker also stops by itself within a second if the app quits or crashes.
- **Memory.** The worker decodes images in strips and caps MLX's buffer cache at 2 GiB. Both
  leave the picture as it was (no pixel moves by more than 3 levels of 255) and cut the peak
  for one 1536 x 1536 image from 41 GB to 28 GB.
- **Rust snapback** follows the idea of Ideogram's pass (blurred difference, threshold, feather)
  but is not a port: it has no shade matching.
- **License.** The Ideogram weights use the Ideogram 4.6 Non-Commercial Model Agreement
  (commercial use only under US$1M annual revenue, client revenue included); the
  Qwen-Image-2.1 weights use the Qwen Research License (research and evaluation only).
  Check the terms before using outputs commercially.
- **Environment variables:** `IDEOGRAM_STUDIO_FAKE=1` (placeholder engine),
  `IDEOGRAM_STUDIO_PYTHON` (use a different Python), `IDEOGRAM_STUDIO_MFLUX` (a different mflux),
  `HF_HOME` / `HF_HUB_CACHE` (weights location).
