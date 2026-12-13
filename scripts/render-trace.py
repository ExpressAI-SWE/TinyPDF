"""Summarize TINYPDF_RENDER_TRACE=1 stderr. Times refer to UI models, not scanout."""

import argparse
import json
import math
from pathlib import Path


def distribution(values):
    if not values:
        return None
    ordered = sorted(values)
    return {f"p{p}": ordered[math.ceil(len(ordered) * p / 100) - 1] / 1000
            for p in (50, 95, 99, 100)}


def summarize(lines):
    views, jobs, delivery = [], [], []
    for line in lines:
        if not line.startswith(("view_us=", "raster ", "delivery ")):
            continue
        fields = dict(token.split("=", 1) for token in line.split() if "=" in token)
        if line.startswith("view_us="):
            views.append({k: float(v) for k, v in fields.items()})
        elif line.startswith("raster "):
            jobs.append(fields)
        else:
            delivery.append(int(fields["wait_us"]))
    if not views:
        raise ValueError("No view samples. Launch with TINYPDF_RENDER_TRACE=1.")
    initial = []
    for frame in views:
        if frame["page"] != views[0]["page"]:
            break
        initial.append(frame)
    # A staging sample describes queued pixels. The previous complete view
    # stays visible until publication, so separate hold time from missing area.
    holds = []
    hold_start = None
    for frame in views:
        if frame.get("staging") and hold_start is None:
            hold_start = frame["view_us"]
        if not frame.get("staging") and hold_start is not None:
            holds.append(frame["view_us"] - hold_start)
            hold_start = None
    return {
        "pending_view_ms": distribution(holds),
        "unfinished_view": hold_start is not None,
        "uncovered_published_samples": (sum(1 for v in views if not v["staging"] and v["missing"])
                                         if "staging" in views[0] else None),
        "first_coherent_model_ms": next((v["view_us"] / 1000 for v in initial if not v["missing"]), None),
        "first_final_model_ms": next((v["view_us"] / 1000 for v in initial if v["final"] == v["total"]), None),
        "missing_logical_pixel_seconds": sum(a["missing_px"] * (b["view_us"] - a["view_us"]) / 1e6
                                             for a, b in zip(views, views[1:])),
        "peak_cache_bytes": max(sum(v[k] for k in ("detail_bytes", "preview_bytes", "thumb_bytes"))
                                for v in views),
        "jobs": len(jobs),
        "cancelled_raster_ms": sum(int(j["raster_us"]) for j in jobs if j["cancelled"] == "true") / 1000,
        "queue_ms": distribution([int(j["queue_us"]) for j in jobs]),
        "raster_ms": distribution([int(j["raster_us"]) for j in jobs]),
        "delivery_ms": distribution(delivery),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    print(json.dumps(summarize(parser.parse_args().log.read_text(encoding="utf-8").splitlines()), indent=2))
