#!/usr/bin/env python3
"""Local Studio engine worker.

Runs Ideogram 4.6 Dev through mflux (Apple MLX) and talks to the Rust core
over JSON lines: commands arrive on stdin, events leave on stdout. Everything
else a library prints is sent to stderr, where the Rust side keeps a log tail
for error messages.

Commands (one JSON object per line):
  {"cmd": "load", "model": "<local snapshot folder>", "low_memory": true}
  {"cmd": "generate", "id": "...", "prompt": "...", "seed": 1, "steps": 12,
   "width": 1024, "height": 1024, "reference_images": ["/abs/a.png"],
   "snapback": true, "output": "/abs/out.png"}
  {"cmd": "unload"}
  {"cmd": "shutdown"}

Events:
  {"event": "ready", "fake": false}
  {"event": "loaded", "model": "..."}
  {"event": "progress", "id": "...", "step": 3, "total": 12}   (step 3 has started)
  {"event": "done", "id": "...", "output": "...", "seconds": 41.2,
   "width": 1024, "height": 1024, "snapback_applied": true}
  {"event": "error", "id": "...", "message": "..."}

One-shot modes (print one JSON line, then exit):
  worker.py --download <hf repo> <revision>   (downloads, then verifies every file's hash)
  worker.py --verify <snapshot folder>        (the verification step on its own)
  worker.py --versions

Set IDEOGRAM_STUDIO_FAKE=1 to run without mflux or a model. The worker then
draws placeholder images with Pillow, which is enough to exercise the whole app.
"""

import contextlib
import inspect
import json
import os
import sys
import threading
import time
import traceback

# Reserve the real stdout for the protocol; route stray prints to stderr.
_proto = os.fdopen(os.dup(1), "w", buffering=1)
os.dup2(2, 1)
sys.stdout = sys.stderr

FAKE = os.environ.get("IDEOGRAM_STUDIO_FAKE") == "1"


def emit(**event):
    _proto.write(json.dumps(event) + "\n")
    _proto.flush()


def log(*parts):
    print(*parts, file=sys.stderr, flush=True)


def exit_with_parent():
    """Stops this process once the app that started it is gone.

    A worker in the middle of an image, or of a download, does not read stdin,
    so without this it would outlive a quit or a crash of the app and keep the
    GPU and tens of GB of memory busy until it was done.
    """
    parent = os.getppid()

    def watch():
        while os.getppid() == parent:
            time.sleep(1)
        os._exit(1)

    threading.Thread(target=watch, daemon=True).start()


# --------------------------------------------------------------------------- #
# Real engine: mflux on MLX
# --------------------------------------------------------------------------- #


@contextlib.contextmanager
def report_steps(on_step):
    """Calls `on_step` as each sampling step starts.

    mflux's Ideogram 4.6 loop reports no progress of its own. It compiles one
    function named `velocity` and calls it once per step, so for the length of
    one generate call `mx.compile` is wrapped to count those calls. If a later
    mflux changes that loop, generation is unaffected: the bar just stops moving.
    """
    import mlx.core as mx

    real_compile = mx.compile

    def compile_and_count(fn, *args, **kwargs):
        compiled = real_compile(fn, *args, **kwargs)
        if getattr(fn, "__name__", "") != "velocity":
            return compiled

        def stepped(*a, **k):
            on_step()
            return compiled(*a, **k)

        return stepped

    mx.compile = compile_and_count
    try:
        yield
    finally:
        mx.compile = real_compile


class MfluxEngine:
    def __init__(self):
        self.model = None
        self.model_id = None

    def load(self, model_id, low_memory):
        from mflux.models.ideogram4_6 import Ideogram46

        kwargs = {}
        params = inspect.signature(Ideogram46.__init__).parameters
        if "low_memory" in params:
            kwargs["low_memory"] = bool(low_memory)
        self.model = None  # free the previous model before loading another
        self.model = Ideogram46(model_id, **kwargs)
        self.model_id = model_id
        # Two memory settings that leave the picture as it was (measured: no
        # pixel moves by more than 3 levels of 255). Decoding in strips avoids
        # a full-size, full-precision copy of every decoder layer, and the cap
        # stops MLX keeping tens of GiB of freed buffers after each image.
        # Together: 41 -> 28 GB peak for one 1536 x 1536 image, at the same speed.
        try:
            import mlx.core as mx
            from mflux.models.common.vae.block_decoder import VAEBlockDecoder

            self.model.vae.decode_mode = VAEBlockDecoder.LOW_MEMORY
            mx.set_cache_limit(2 << 30)
        except Exception as exc:  # noqa: BLE001 - a different mflux: keep its defaults
            log("memory settings not applied:", exc)

    def unload(self):
        self.model = None
        self.model_id = None
        try:
            import gc

            import mlx.core as mx

            gc.collect()
            mx.clear_cache()
        except Exception:  # best effort
            pass

    def generate(self, job, on_step):
        from PIL import Image

        if self.model is None:
            raise RuntimeError("no model loaded")
        params = inspect.signature(self.model.generate_image).parameters
        accepts_any = any(p.kind is inspect.Parameter.VAR_KEYWORD for p in params.values())

        def supported(name):
            return accepts_any or name in params

        kwargs = {"seed": int(job["seed"])}
        steps = int(job.get("steps") or 12)
        if supported("num_steps"):
            kwargs["num_steps"] = steps
        elif supported("num_inference_steps"):
            kwargs["num_inference_steps"] = steps
        if job.get("width") and job.get("height"):
            kwargs["width"] = int(job["width"])
            kwargs["height"] = int(job["height"])

        refs = job.get("reference_images") or []
        snapback_applied = False
        if refs:
            if not supported("reference_images"):
                raise RuntimeError("this mflux build does not accept reference_images, so it cannot edit")
            kwargs["reference_images"] = [Image.open(p).convert("RGB") for p in refs]
            # mflux turns snapback on by default, so pass the choice both ways.
            if supported("snapback"):
                kwargs["snapback"] = bool(job.get("snapback"))
                snapback_applied = kwargs["snapback"]

        with report_steps(on_step):
            result = self.model.generate_image(job["prompt"], **kwargs)
        image = getattr(result, "image", result)  # mflux GeneratedImage or a PIL image
        image.save(job["output"])
        return image.size, snapback_applied


# --------------------------------------------------------------------------- #
# Fake engine: placeholder images, no model
# --------------------------------------------------------------------------- #


class FakeEngine:
    def __init__(self):
        self.model_id = None

    def load(self, model_id, low_memory):
        time.sleep(float(os.environ.get("IDEOGRAM_STUDIO_FAKE_LOAD", "0.6")))
        self.model_id = model_id

    def unload(self):
        self.model_id = None

    def generate(self, job, on_step):
        from PIL import Image, ImageDraw

        delay = float(os.environ.get("IDEOGRAM_STUDIO_FAKE_STEP", "0.15"))
        for _ in range(int(job.get("steps") or 12)):
            on_step()
            time.sleep(delay)

        seed = int(job["seed"])
        refs = job.get("reference_images") or []
        if refs:
            image = Image.open(refs[0]).convert("RGB")
            if job.get("width") and job.get("height"):
                image = image.resize((int(job["width"]), int(job["height"])))
            w, h = image.size
            draw = ImageDraw.Draw(image)
            # A visible, local "edit": one filled box whose place depends on the seed.
            bw, bh = max(w // 4, 8), max(h // 5, 8)
            x0 = (seed * 37) % max(w - bw, 1)
            y0 = (seed * 53) % max(h - bh, 1)
            draw.rectangle([x0, y0, x0 + bw, y0 + bh], fill=((seed * 67) % 256, (seed * 29) % 256, (seed * 97) % 256))
        else:
            w, h = int(job.get("width") or 1024), int(job.get("height") or 1024)
            a = ((seed * 67) % 200 + 30, (seed * 29) % 200 + 30, (seed * 97) % 200 + 30)
            b = (255 - a[0], 255 - a[1], 255 - a[2])
            image = Image.linear_gradient("L").resize((w, h))
            image = Image.merge("RGB", [image.point(lambda v, a=a[i], b=b[i]: a + (b - a) * v // 255) for i in range(3)])
            draw = ImageDraw.Draw(image)
            draw.text((24, 24), "FAKE ENGINE\n" + job["prompt"][:200], fill=(255, 255, 255))
        image.save(job["output"])
        return image.size, False


# --------------------------------------------------------------------------- #
# One-shot modes
# --------------------------------------------------------------------------- #


# Everything the loader reads, and nothing else: weights only as safetensors
# (plain tensors, no code), plus configs and the tokenizer.
DOWNLOAD_PATTERNS = [
    "model_index.json",
    "transformer/*.safetensors",
    "transformer/*.json",
    "text_encoder/*.safetensors",
    "text_encoder/*.json",
    "vae/*.safetensors",
    "vae/*.json",
    "tokenizer/*.json",
    "tokenizer/*.jinja",
    "LICENSE*",
    "NOTICE*",
]


def verify_snapshot(path):
    """Re-hashes a downloaded snapshot and returns how many files it checked.

    Each file in a hub snapshot is a link to a blob entry named after the
    file's hash (sha256 for large files, git's sha1 for small ones), and those
    names are fixed by the pinned revision. So a match proves the bytes on disk
    are exactly the ones that revision names. The name is read from the link
    itself, not from where the data finally lives: newer hub versions keep
    large files in a shared store under a different name. A file that fails is
    removed, so the next download fetches it again.
    """
    import hashlib

    checked = 0
    for root, _dirs, files in os.walk(path):
        for name in files:
            link = os.path.join(root, name)
            if not os.path.islink(link):
                continue  # copied, not linked (no symlink support): no hash to compare with
            entry = os.path.join(root, os.readlink(link))
            expected = os.path.basename(entry)
            problem = None
            if not os.path.exists(link):
                problem = "is missing"
            elif len(expected) in (40, 64):
                if len(expected) == 64:
                    digest = hashlib.sha256()
                else:
                    digest = hashlib.sha1(b"blob %d\0" % os.path.getsize(link))
                with open(link, "rb") as fh:
                    for chunk in iter(lambda: fh.read(8 << 20), b""):
                        digest.update(chunk)
                if digest.hexdigest() != expected:
                    problem = "does not match its expected hash"
                checked += 1
            if problem:
                for stale in (os.path.realpath(link), entry, link):
                    if os.path.lexists(stale):
                        os.remove(stale)
                raise RuntimeError(
                    "%s %s and has been removed. Download the model again to replace it."
                    % (os.path.relpath(link, path), problem)
                )
    return checked


def oneshot_download(repo, revision):
    if FAKE:
        time.sleep(float(os.environ.get("IDEOGRAM_STUDIO_FAKE_DOWNLOAD", "1.0")))
        emit(event="downloaded", repo=repo, path="")
        return 0
    try:
        from huggingface_hub import snapshot_download

        path = snapshot_download(repo_id=repo, revision=revision, allow_patterns=DOWNLOAD_PATTERNS)
        files = verify_snapshot(path)
        emit(event="downloaded", repo=repo, path=path, verified_files=files)
        return 0
    except Exception as exc:  # noqa: BLE001
        message = str(exc)
        name = type(exc).__name__
        if "Gated" in name or "401" in message or "403" in message:
            message = (
                "Hugging Face refused the download. Open https://huggingface.co/%s, accept the license, "
                'then sign in on this Mac with `"%s" auth login`. (%s)'
                % (repo, os.path.join(os.path.dirname(sys.executable), "hf"), name)
            )
        emit(event="error", message=message)
        return 1


def oneshot_verify(path):
    try:
        emit(event="verified", path=path, verified_files=verify_snapshot(path))
        return 0
    except Exception as exc:  # noqa: BLE001
        emit(event="error", message=str(exc))
        return 1


def oneshot_versions():
    info = {"event": "versions", "python": sys.version.split()[0], "fake": FAKE}
    for name in ("mflux", "mlx", "huggingface_hub", "PIL"):
        try:
            module = __import__(name)
            info[name] = getattr(module, "__version__", "installed")
        except Exception as exc:  # noqa: BLE001
            info[name] = None
            info[name + "_error"] = str(exc)
    if not FAKE:
        try:
            from mflux.models.ideogram4_6 import Ideogram46  # noqa: F401

            info["ideogram46"] = True
        except Exception as exc:  # noqa: BLE001
            info["ideogram46"] = False
            info["ideogram46_error"] = str(exc)
    emit(**info)
    return 0


def describe(job):
    """One line for the engine log: the sizes a job runs at."""
    from PIL import Image

    references = []
    for path in job.get("reference_images") or []:
        with Image.open(path) as image:
            references.append("%dx%d" % image.size)
    size = "%sx%s" % (job["width"], job["height"]) if job.get("width") else "the first reference's size"
    return "job %s: %s, references: %s" % (job.get("id"), size, ", ".join(references) or "none")


# --------------------------------------------------------------------------- #
# Main loop
# --------------------------------------------------------------------------- #


def main():
    exit_with_parent()
    if len(sys.argv) >= 4 and sys.argv[1] == "--download":
        return oneshot_download(sys.argv[2], sys.argv[3])
    if len(sys.argv) >= 3 and sys.argv[1] == "--verify":
        return oneshot_verify(sys.argv[2])
    if len(sys.argv) >= 2 and sys.argv[1] == "--versions":
        return oneshot_versions()

    engine = FakeEngine() if FAKE else MfluxEngine()
    emit(event="ready", fake=FAKE)

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            emit(event="error", message="invalid JSON command")
            continue
        cmd = msg.get("cmd")
        try:
            if cmd == "load":
                engine.load(msg["model"], msg.get("low_memory", True))
                emit(event="loaded", model=msg["model"])
            elif cmd == "generate":
                started = time.time()
                log(describe(msg))
                total = int(msg.get("steps") or 12)
                steps = iter(range(1, total + 1))

                def on_step(job_id=msg.get("id"), steps=steps, total=total):
                    emit(event="progress", id=job_id, step=next(steps, total), total=total)

                (width, height), snapback_applied = engine.generate(msg, on_step)
                emit(
                    event="done",
                    id=msg.get("id"),
                    output=msg["output"],
                    seconds=round(time.time() - started, 2),
                    width=width,
                    height=height,
                    snapback_applied=snapback_applied,
                )
            elif cmd == "unload":
                engine.unload()
                emit(event="unloaded")
            elif cmd == "shutdown":
                break
            else:
                emit(event="error", id=msg.get("id"), message="unknown command: %r" % (cmd,))
        except Exception as exc:  # noqa: BLE001
            traceback.print_exc()
            emit(event="error", id=msg.get("id"), message="%s: %s" % (type(exc).__name__, exc))
    return 0


if __name__ == "__main__":
    sys.exit(main())
