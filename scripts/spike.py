#!/usr/bin/env python3
"""Phase 0 spike: measure Ideogram 4.6 Dev on this Mac before trusting the app.

Run it with the engine's Python (created by engine setup):

  "$HOME/Library/Application Support/com.localstudio.desktop/venv/bin/python3" \
      scripts/spike.py --model OsaurusAI/Ideogram-4.6-dev-mflux-8bit --sizes 1024 2048

It times text to image at each size, then one edit (with snapback when the
build supports it), prints peak memory, and saves everything to ./spike-out.
The first run also downloads the weights.
"""

import argparse
import inspect
import json
import os
import time


def peak_gib():
    import mlx.core as mx

    for getter in (getattr(mx, "get_peak_memory", None), getattr(getattr(mx, "metal", None), "get_peak_memory", None)):
        if getter:
            try:
                return getter() / (1 << 30)
            except Exception:
                pass
    return float("nan")


def reset_peak():
    import mlx.core as mx

    for resetter in (getattr(mx, "reset_peak_memory", None), getattr(getattr(mx, "metal", None), "reset_peak_memory", None)):
        if resetter:
            try:
                resetter()
                return
            except Exception:
                pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default="OsaurusAI/Ideogram-4.6-dev-mflux-8bit")
    ap.add_argument("--sizes", type=int, nargs="+", default=[1024, 2048])
    ap.add_argument("--low-memory", action="store_true")
    ap.add_argument("--out", default="spike-out")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    from mflux.models.ideogram4_6 import Ideogram46

    t0 = time.time()
    kwargs = {}
    if "low_memory" in inspect.signature(Ideogram46.__init__).parameters:
        kwargs["low_memory"] = args.low_memory
    model = Ideogram46(args.model, **kwargs)
    load_s = time.time() - t0
    params = inspect.signature(model.generate_image).parameters
    print("generate_image parameters:", ", ".join(params))

    rows = [{"what": "load", "seconds": round(load_s, 1), "peak_gib": round(peak_gib(), 2)}]
    first = None
    for size in args.sizes:
        reset_peak()
        t = time.time()
        result = model.generate_image(
            'A hand-painted wooden shop sign that reads "OPEN" above a bakery door, morning light',
            seed=42,
            width=size,
            height=size,
        )
        image = getattr(result, "image", result)
        path = os.path.join(args.out, "t2i-%d.png" % size)
        image.save(path)
        rows.append({"what": "text to image %d" % size, "seconds": round(time.time() - t, 1), "peak_gib": round(peak_gib(), 2)})
        first = first or image
        print(rows[-1])

    if first is not None and "reference_images" in params:
        reset_peak()
        t = time.time()
        edit_kwargs = {"seed": 7, "reference_images": [first]}
        if "snapback" in params:
            edit_kwargs["snapback"] = True
        result = model.generate_image("Repaint the sign cobalt blue. Keep everything else the same.", **edit_kwargs)
        getattr(result, "image", result).save(os.path.join(args.out, "edit.png"))
        rows.append({
            "what": "edit %d (snapback %s)" % (args.sizes[0], "on" if "snapback" in params else "not supported"),
            "seconds": round(time.time() - t, 1),
            "peak_gib": round(peak_gib(), 2),
        })
        print(rows[-1])
    else:
        print("This mflux build has no reference_images parameter: editing is not available.")

    print("\n%-34s %10s %10s" % ("step", "seconds", "peak GiB"))
    for r in rows:
        print("%-34s %10s %10s" % (r["what"], r["seconds"], r["peak_gib"]))
    with open(os.path.join(args.out, "results.json"), "w") as fh:
        json.dump({"model": args.model, "low_memory": args.low_memory, "rows": rows, "params": list(params)}, fh, indent=2)


if __name__ == "__main__":
    main()
