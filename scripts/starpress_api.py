#!/usr/bin/env python3
"""Scriptable star-marking Python API & live next-pedal-push preview server for Starpress.

Zero third-party dependencies (Python 3.9+ stdlib only).

Library usage:
    from starpress_api import StarpressClient, run_script_hook

    def make_stars(frame_jpeg: bytes, alignment: dict | None, context: dict) -> dict:
        # Inspect frame_jpeg (bytes) or alignment (tracked AprilTag pose / override)
        return {
            "name": "Custom Constellation",
            "preset": "cf-white",
            "alignment": {"tx_mm": 0.0, "ty_mm": 0.0, "rotation_deg": 0.0, "label": "Bench"},
            "stars": {
                "width_mm": 52.0,
                "height_mm": 52.0,
                "star_count": 36,
                "dot_count": 48,
                "seed": 42,
                "keepouts": [{"shape": "circle", "cx": 0.0, "cy": 0.0, "radius": 8.0}],
            },
        }

    run_script_hook(
        "http://127.0.0.1:3000",
        make_stars,
        preview_port=3001,
    )

CLI usage:
    python3 scripts/starpress_api.py --url http://127.0.0.1:3000 --preview-port 3001 \
        --stars 36 --dots 48 --tx 2.0 --ty -1.5 --rot 15
"""

from __future__ import annotations

import argparse
import http.server
import importlib.util
import json
import os
import random
import socketserver
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Callable, Optional

ScriptCallback = Callable[[bytes, Optional[dict[str, Any]], dict[str, Any]], Any]


class StarpressError(RuntimeError):
    """Raised when the Starpress HTTP API returns an error."""


class StarpressClient:
    """Thin stdlib HTTP client for Starpress's scriptable marking API."""

    def __init__(self, base_url: str = "http://127.0.0.1:3000", timeout: float = 15.0) -> None:
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout

    def _request(
        self,
        method: str,
        path: str,
        payload: Optional[dict[str, Any]] = None,
    ) -> tuple[int, bytes, str]:
        url = f"{self.base_url}{path}"
        data = None
        headers: dict[str, str] = {}
        if payload is not None:
            data = json.dumps(payload).encode("utf-8")
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                return resp.status, resp.read(), resp.headers.get("Content-Type", "")
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", errors="replace")
            raise StarpressError(f"{method} {path} failed ({exc.code}): {body}") from exc
        except urllib.error.URLError as exc:
            raise StarpressError(f"Could not reach Starpress at {url}: {exc.reason}") from exc

    def context(self, *, include_frame: bool = False, include_preview: bool = False) -> dict[str, Any]:
        qs = urllib.parse.urlencode(
            {
                "include_frame": "true" if include_frame else "false",
                "include_preview": "true" if include_preview else "false",
            }
        )
        _, raw, _ = self._request("GET", f"/api/script/context?{qs}")
        return json.loads(raw.decode("utf-8"))

    def frame_jpeg(self) -> bytes:
        """Fetch the latest live camera frame as raw JPEG bytes (b'' if no frame yet)."""
        try:
            _, raw, _ = self._request("GET", "/api/script/frame.jpg")
            return raw
        except StarpressError as exc:
            if "(503)" in str(exc):
                return b""
            raise

    def mark(self, request: dict[str, Any]) -> dict[str, Any]:
        """Stage and synchronously compile artwork for the next foot pedal push."""
        _, raw, _ = self._request("POST", "/api/script/mark", request)
        return json.loads(raw.decode("utf-8"))

    def arm(self, *, ignore_door: bool = False, ignore_calibration: bool = False) -> dict[str, Any]:
        """Arm the physical foot pedal (never fires UV without physical pedal consent)."""
        _, raw, _ = self._request(
            "POST",
            "/api/script/arm",
            {"ignore_door": ignore_door, "ignore_calibration": ignore_calibration},
        )
        return json.loads(raw.decode("utf-8"))

    def disarm(self) -> dict[str, Any]:
        _, raw, _ = self._request("POST", "/api/script/disarm", {})
        return json.loads(raw.decode("utf-8"))

    def preview_svg(self) -> str:
        _, raw, _ = self._request("GET", "/api/script/preview.svg")
        return raw.decode("utf-8")

    def preview_html(self) -> str:
        _, raw, _ = self._request("GET", "/api/script/preview")
        return raw.decode("utf-8")


def _normalize_callback_result(
    result: Any,
    default_alignment: Optional[dict[str, Any]],
    *,
    arm: bool,
    ignore_door: bool,
    ignore_calibration: bool,
) -> dict[str, Any]:
    if isinstance(result, str):
        payload: dict[str, Any] = {"svg": result}
    elif isinstance(result, dict):
        payload = dict(result)
    else:
        raise TypeError(
            f"Script callback must return a dict (ScriptMarkRequest) or SVG str, got {type(result).__name__}"
        )
    if default_alignment is not None and "alignment" not in payload:
        payload["alignment"] = default_alignment
    if arm and "arm" not in payload:
        payload["arm"] = True
    if ignore_door and "ignore_door" not in payload:
        payload["ignore_door"] = True
    if ignore_calibration and "ignore_calibration" not in payload:
        payload["ignore_calibration"] = True
    return payload


def run_once(
    client: StarpressClient,
    callback: ScriptCallback,
    *,
    alignment: Optional[dict[str, Any]] = None,
    arm: bool = False,
    ignore_door: bool = False,
    ignore_calibration: bool = False,
) -> dict[str, Any]:
    """Capture current live frame + alignment, invoke callback, and stage the result."""
    ctx = client.context(include_preview=False)
    frame = client.frame_jpeg()
    active_alignment = alignment if alignment is not None else ctx.get("alignment")
    raw_result = callback(frame, active_alignment, ctx)
    payload = _normalize_callback_result(
        raw_result,
        alignment,
        arm=arm,
        ignore_door=ignore_door,
        ignore_calibration=ignore_calibration,
    )
    return client.mark(payload)


def _inject_rerun_button(html: str, port: int) -> str:
    """Adapt Starpress's zero-blue preview HTML for the script-hosted preview port."""
    adapted = (
        html.replace('"/api/script/context?include_preview=true"', '"/state.json"')
        .replace('"/api/script/frame.jpg"', '"/frame.jpg"')
        .replace('"/api/script/preview.svg"', '"/preview.svg"')
        .replace('href="/api/script/preview.svg"', 'href="/preview.svg"')
        .replace('href="/api/script/frame.jpg"', 'href="/frame.jpg"')
        .replace('href="/api/script/context?include_preview=true"', 'href="/state.json"')
        .replace("LIVE PREVIEW", f"SCRIPT PREVIEW :{port}")
    )
    rerun_btn = (
        '<button id="rerun-btn" class="pill link" '
        'style="cursor:pointer;color:#ffb547;border-color:#c4842a">'
        "Re-run Script</button>"
    )
    rerun_js = """
<script>
(() => {
  const btn = document.getElementById("rerun-btn");
  if (!btn) return;
  btn.addEventListener("click", async () => {
    const prev = btn.textContent;
    btn.textContent = "Running…";
    btn.disabled = true;
    try {
      const res = await fetch("/rerun", { method: "POST" });
      btn.textContent = res.ok ? "Updated ✓" : "Error";
    } catch (_) {
      btn.textContent = "Error";
    }
    setTimeout(() => { btn.textContent = prev; btn.disabled = false; }, 900);
  });
})();
</script>
"""
    if '<a class="pill link" href="/preview.svg"' in adapted:
        adapted = adapted.replace(
            '<a class="pill link" href="/preview.svg"',
            rerun_btn + '\n      <a class="pill link" href="/preview.svg"',
            1,
        )
    if "</body>" in adapted:
        adapted = adapted.replace("</body>", rerun_js + "</body>", 1)
    return adapted


class _ReusableTCPServer(socketserver.ThreadingMixIn, socketserver.TCPServer):
    allow_reuse_address = True
    daemon_threads = True


def _phase_step(ctx: dict[str, Any]) -> str:
    phase = ctx.get("phase")
    if isinstance(phase, dict):
        return str(phase.get("step", ""))
    return str(phase or "")


def _format_staged_summary(resp: dict[str, Any]) -> str:
    np = resp["next_pedal"]
    msg = (
        f"Staged '{np['doc_name']}' v{resp['doc_version']}: "
        f"{resp['stars_placed']} stars, {np['strokes']} strokes, "
        f"{np['polylines']} polylines, {np['total_seconds']:.1f}s "
        f"(armed={np['armed']}, ready_to_arm={np['ready_to_arm']})"
    )
    if resp.get("arm_error"):
        msg += f" [arm refused: {resp['arm_error']}]"
    return msg


def run_script_hook(
    base_url: str,
    callback: ScriptCallback,
    *,
    preview_port: Optional[int] = None,
    preview_host: str = "0.0.0.0",
    alignment: Optional[dict[str, Any]] = None,
    arm: bool = False,
    ignore_door: bool = False,
    ignore_calibration: bool = False,
    watch_seconds: float = 0.0,
    repeat_on_pedal: bool = False,
) -> dict[str, Any]:
    """Run a star-marking script callback and optionally host a live preview server.

    When `preview_port` is given, blocks and serves a zero-blue live next-pedal-push
    preview on `http://<preview_host>:<preview_port>/` (with `/preview.svg`, `/frame.jpg`,
    `/state.json`, and `POST /rerun`) until interrupted with Ctrl+C.

    When `repeat_on_pedal` is True, watches for each physical foot-pedal mark to complete
    and automatically re-runs the callback (rolling a fresh random splash) and re-arms.
    Never auto-rearms on a machine fault.
    """
    client = StarpressClient(base_url)
    run_lock = threading.Lock()
    last_response = run_once(
        client,
        callback,
        alignment=alignment,
        arm=arm,
        ignore_door=ignore_door,
        ignore_calibration=ignore_calibration,
    )
    print(f"[starpress_api] {_format_staged_summary(last_response)}", flush=True)

    if preview_port is None and not repeat_on_pedal:
        return last_response

    def trigger_rerun() -> dict[str, Any]:
        nonlocal last_response
        with run_lock:
            last_response = run_once(
                client,
                callback,
                alignment=alignment,
                arm=arm,
                ignore_door=ignore_door,
                ignore_calibration=ignore_calibration,
            )
            print(f"[starpress_api] {_format_staged_summary(last_response)}", flush=True)
            return last_response

    stop_event = threading.Event()
    if watch_seconds > 0.0:
        def _watch_loop() -> None:
            while not stop_event.wait(watch_seconds):
                try:
                    trigger_rerun()
                except Exception as exc:
                    print(f"[starpress_api] watch rerun failed: {exc}", file=sys.stderr)

        threading.Thread(target=_watch_loop, daemon=True).start()

    def _pedal_repeat_loop() -> None:
        saw_marking = False
        fault_warned = False
        while not stop_event.wait(0.25):
            try:
                ctx = client.context(include_preview=False)
                step = _phase_step(ctx)
                if step == "marking":
                    saw_marking = True
                    fault_warned = False
                elif step == "fault":
                    saw_marking = False
                    if not fault_warned:
                        print(
                            "[starpress_api] Machine faulted — auto-rearm paused until inspected.",
                            file=sys.stderr,
                            flush=True,
                        )
                        fault_warned = True
                elif saw_marking and step == "disarmed":
                    saw_marking = False
                    # Brief pause so camera frame & laser settlement finish cleanly.
                    if stop_event.wait(0.4):
                        return
                    print("[starpress_api] Pedal run finished — staging next splash...", flush=True)
                    trigger_rerun()
            except Exception as exc:
                print(f"[starpress_api] pedal watch error: {exc}", file=sys.stderr, flush=True)

    if preview_port is None:
        print(
            f"[starpress_api] Watching pedal runs on {client.base_url} "
            "(Ctrl+C to stop)...",
            flush=True,
        )
        try:
            _pedal_repeat_loop()
        except KeyboardInterrupt:
            stop_event.set()
        return last_response

    if repeat_on_pedal:
        threading.Thread(target=_pedal_repeat_loop, daemon=True).start()

    class PreviewHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            pass

        def _send(self, status: int, content_type: str, body: bytes) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:
            path = urllib.parse.urlsplit(self.path).path
            try:
                if path in ("/", "/preview"):
                    html = _inject_rerun_button(client.preview_html(), preview_port)
                    self._send(200, "text/html; charset=utf-8", html.encode("utf-8"))
                elif path == "/state.json":
                    ctx = client.context(include_preview=True)
                    ctx["frame"]["url"] = "/frame.jpg"
                    ctx["preview_url"] = "/"
                    ctx["preview_svg_url"] = "/preview.svg"
                    ctx["preview_port"] = preview_port
                    self._send(200, "application/json", json.dumps(ctx).encode("utf-8"))
                elif path == "/preview.svg":
                    svg = client.preview_svg()
                    self._send(200, "image/svg+xml; charset=utf-8", svg.encode("utf-8"))
                elif path == "/frame.jpg":
                    jpeg = client.frame_jpeg()
                    if not jpeg:
                        self._send(503, "text/plain", b"No camera frame available yet")
                    else:
                        self._send(200, "image/jpeg", jpeg)
                else:
                    self._send(404, "text/plain", b"Not found")
            except Exception as exc:
                self._send(502, "text/plain; charset=utf-8", str(exc).encode("utf-8"))

        def do_POST(self) -> None:
            path = urllib.parse.urlsplit(self.path).path
            if path != "/rerun":
                self._send(404, "text/plain", b"Not found")
                return
            try:
                resp = trigger_rerun()
                self._send(200, "application/json", json.dumps(resp).encode("utf-8"))
            except Exception as exc:
                self._send(500, "text/plain; charset=utf-8", str(exc).encode("utf-8"))

    with _ReusableTCPServer((preview_host, preview_port), PreviewHandler) as httpd:
        print(
            f"[starpress_api] Next-pedal-push preview serving on http://{preview_host}:{preview_port}/ "
            f"(upstream {client.base_url})",
            flush=True,
        )
        try:
            httpd.serve_forever()
        except KeyboardInterrupt:
            pass
        finally:
            stop_event.set()
    return last_response


def _load_user_callback(spec: str) -> ScriptCallback:
    if ":" not in spec:
        raise ValueError("--script must be in 'path/to/script.py:function_name' format")
    file_path, func_name = spec.rsplit(":", 1)
    abs_path = os.path.abspath(file_path)
    mod_spec = importlib.util.spec_from_file_location("starpress_user_script", abs_path)
    if mod_spec is None or mod_spec.loader is None:
        raise ImportError(f"Unable to load Python script from {abs_path}")
    module = importlib.util.module_from_spec(mod_spec)
    mod_spec.loader.exec_module(module)
    fn = getattr(module, func_name, None)
    if not callable(fn):
        raise AttributeError(f"Function '{func_name}' not found or not callable in {abs_path}")
    return fn


def _parse_keepouts(rects: list[str], circles: list[str]) -> list[dict[str, Any]]:
    zones: list[dict[str, Any]] = []
    for raw in rects:
        parts = [float(p.strip()) for p in raw.split(",")]
        if len(parts) != 4:
            raise ValueError(f"--keepout-rect expects x,y,width,height; got '{raw}'")
        zones.append(
            {
                "shape": "rect",
                "x": parts[0],
                "y": parts[1],
                "width": parts[2],
                "height": parts[3],
            }
        )
    for raw in circles:
        parts = [float(p.strip()) for p in raw.split(",")]
        if len(parts) != 3:
            raise ValueError(f"--keepout-circle expects cx,cy,radius; got '{raw}'")
        zones.append(
            {
                "shape": "circle",
                "cx": parts[0],
                "cy": parts[1],
                "radius": parts[2],
            }
        )
    return zones


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Starpress scriptable star-marking CLI & live next-pedal-push preview server"
    )
    parser.add_argument("--url", default="http://127.0.0.1:3000", help="Starpress server URL")
    parser.add_argument(
        "--preview-port",
        type=int,
        default=None,
        help="Serve live next-pedal-push preview on this local port",
    )
    parser.add_argument(
        "--preview-host", default="0.0.0.0", help="Bind address for --preview-port (default 0.0.0.0)"
    )
    parser.add_argument(
        "--script",
        default=None,
        help="User Python callback 'path/to/file.py:func' receiving (frame_jpeg, alignment, ctx)",
    )
    parser.add_argument("--name", default="Script Starfield", help="Document / layer name")
    parser.add_argument("--preset", default="cf-white", help="Built-in material preset id")
    parser.add_argument("--stars", type=int, default=36, help="Number of 4-point sparkle stars")
    parser.add_argument("--dots", type=int, default=48, help="Number of circular star dots")
    parser.add_argument("--width", type=float, default=56.0, help="Starfield width in mm")
    parser.add_argument("--height", type=float, default=56.0, help="Starfield height in mm")
    parser.add_argument("--seed", type=int, default=1, help="Deterministic PRNG seed (0 = random)")
    parser.add_argument(
        "--repeat-random",
        action="store_true",
        help="Roll a fresh random star splash and re-stage (and re-arm if --arm) after every completed foot-pedal mark",
    )
    parser.add_argument("--tx", type=float, default=0.0, help="Alignment X offset in bed mm")
    parser.add_argument("--ty", type=float, default=0.0, help="Alignment Y offset in bed mm")
    parser.add_argument("--rot", type=float, default=0.0, help="Alignment clockwise rotation deg")
    parser.add_argument(
        "--use-workpiece-pose",
        action="store_true",
        help="Compose alignment on top of tracked AprilTag workpiece pose",
    )
    parser.add_argument("--align-label", default=None, help="Label shown on alignment overlay")
    parser.add_argument(
        "--keepout-rect",
        action="append",
        default=[],
        help="Keepout rectangle 'x,y,width,height' in local mm (repeatable)",
    )
    parser.add_argument(
        "--keepout-circle",
        action="append",
        default=[],
        help="Keepout circle 'cx,cy,radius' in local mm (repeatable)",
    )
    parser.add_argument("--arm", action="store_true", help="Arm physical foot pedal after staging")
    parser.add_argument("--ignore-calibration", action="store_true")
    parser.add_argument("--ignore-door", action="store_true")
    parser.add_argument(
        "--watch",
        type=float,
        default=0.0,
        help="Re-run callback every N seconds while serving --preview-port",
    )
    parser.add_argument(
        "--save-preview-svg",
        default=None,
        help="Save the compiled next-pedal-push SVG preview to a file",
    )
    args = parser.parse_args(argv)

    keepouts = _parse_keepouts(args.keepout_rect, args.keepout_circle)
    alignment: Optional[dict[str, Any]] = None
    if (
        args.tx != 0.0
        or args.ty != 0.0
        or args.rot != 0.0
        or args.use_workpiece_pose
        or args.align_label
    ):
        alignment = {
            "tx_mm": args.tx,
            "ty_mm": args.ty,
            "rotation_deg": args.rot,
            "use_workpiece_pose": args.use_workpiece_pose,
            "label": args.align_label or ("Workpiece" if args.use_workpiece_pose else "CLI Offset"),
        }

    rng = random.SystemRandom()
    if args.script:
        callback = _load_user_callback(args.script)
    else:
        def callback(
            frame_jpeg: bytes,
            active_alignment: Optional[dict[str, Any]],
            ctx: dict[str, Any],
        ) -> dict[str, Any]:
            _ = (frame_jpeg, active_alignment, ctx)
            seed = rng.randrange(1, 2**63) if (args.repeat_random or args.seed == 0) else args.seed
            return {
                "name": args.name,
                "replace": True,
                "preset": args.preset,
                "stars": {
                    "width_mm": args.width,
                    "height_mm": args.height,
                    "seed": seed,
                    "star_count": args.stars,
                    "dot_count": args.dots,
                    "keepouts": keepouts,
                },
            }

    if args.preview_port is None and not args.repeat_random:
        client = StarpressClient(args.url)
        resp = run_once(
            client,
            callback,
            alignment=alignment,
            arm=args.arm,
            ignore_door=args.ignore_door,
            ignore_calibration=args.ignore_calibration,
        )
        print(_format_staged_summary(resp))
        if args.save_preview_svg:
            with open(args.save_preview_svg, "w", encoding="utf-8") as fh:
                fh.write(client.preview_svg())
            print(f"Saved preview SVG to {args.save_preview_svg}")
        return 0

    if args.save_preview_svg:
        client = StarpressClient(args.url)
        run_once(
            client,
            callback,
            alignment=alignment,
            arm=args.arm,
            ignore_door=args.ignore_door,
            ignore_calibration=args.ignore_calibration,
        )
        with open(args.save_preview_svg, "w", encoding="utf-8") as fh:
            fh.write(client.preview_svg())
        print(f"Saved preview SVG to {args.save_preview_svg}")

    run_script_hook(
        args.url,
        callback,
        preview_port=args.preview_port,
        preview_host=args.preview_host,
        alignment=alignment,
        arm=args.arm,
        ignore_door=args.ignore_door,
        ignore_calibration=args.ignore_calibration,
        watch_seconds=args.watch,
        repeat_on_pedal=args.repeat_random,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
