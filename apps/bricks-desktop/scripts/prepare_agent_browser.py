#!/usr/bin/env python3
"""Download, verify, and stage the pinned vercel-labs/agent-browser binary for Bricks desktop bundles.

Follows the same composable overlay pattern as prepare_cua_driver.py and prepare_ripgrep.py.
Uses the official Rust native binaries (no Node.js runtime, no bundled Chromium).
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import os
import platform
import shutil
import stat
import sys
import tempfile
import urllib.request
from dataclasses import dataclass
from pathlib import Path

AGENT_BROWSER_VERSION = "0.45.1"
AGENT_BROWSER_TAG = f"v{AGENT_BROWSER_VERSION}"
RELEASE_BASE_URL = (
    f"https://github.com/vercel-labs/agent-browser/releases/download/{AGENT_BROWSER_TAG}"
)
STAMP_FILENAME = ".agent-browser-stamp.json"


@dataclass(frozen=True)
class AgentBrowserAsset:
    platform: str
    filename: str
    staged_name: str
    sha256: str


ASSETS: dict[str, AgentBrowserAsset] = {
    "macos-arm64": AgentBrowserAsset(
        platform="macos-arm64",
        filename="agent-browser-darwin-arm64",
        staged_name="agent-browser",
        sha256="2d066f18d715ef7e89eb5bd4026cd2a266e9532c9e1dcd07fe018bdf87183fc7",
    ),
    "windows-x64": AgentBrowserAsset(
        platform="windows-x64",
        filename="agent-browser-win32-x64.exe",
        staged_name="agent-browser.exe",
        sha256="a90d64f8b010b0fcba570b4835ccbf8e5b6ca3b0ac9bc325ecb03fa96b19fa29",
    ),
}


def detect_platform() -> str:
    sys_name = sys.platform
    machine = platform.machine().lower()
    if sys_name == "darwin" and machine in ("arm64", "aarch64"):
        return "macos-arm64"
    if sys_name == "win32" and machine in ("amd64", "x86_64"):
        return "windows-x64"
    raise RuntimeError(f"Unsupported platform for agent-browser bundling: {sys_name}/{machine}")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def verify_sha256(path: Path, expected: str) -> None:
    actual = sha256_file(path)
    if actual.lower() != expected.lower():
        raise ValueError(
            f"SHA-256 mismatch for {path.name}: expected {expected}, got {actual}"
        )


def download_asset(asset: AgentBrowserAsset, dest: Path) -> None:
    url = f"{RELEASE_BASE_URL}/{asset.filename}"
    req = urllib.request.Request(url, headers={"User-Agent": "bricks-prepare-agent-browser"})
    with urllib.request.urlopen(req, timeout=120) as resp, dest.open("wb") as out:
        shutil.copyfileobj(resp, out)


def _stamp_data(asset: AgentBrowserAsset) -> dict[str, str]:
    return {
        "version": AGENT_BROWSER_VERSION,
        "tag": AGENT_BROWSER_TAG,
        "platform": asset.platform,
        "sha256": asset.sha256,
    }


def _is_cached(out_dir: Path, asset: AgentBrowserAsset) -> bool:
    stamp_path = out_dir / STAMP_FILENAME
    binary_path = out_dir / asset.staged_name
    if not stamp_path.is_file() or not binary_path.is_file():
        return False
    if asset.platform == "macos-arm64" and not os.access(binary_path, os.X_OK):
        return False
    try:
        stamp = json.loads(stamp_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return False
    return stamp == _stamp_data(asset)


def prepare_agent_browser(
    plat: str,
    out_dir: Path,
    downloader=download_asset,
) -> Path:
    if plat not in ASSETS:
        raise ValueError(f"Unsupported platform: {plat}")
    asset = ASSETS[plat]
    out_dir.mkdir(parents=True, exist_ok=True)
    staged_binary = out_dir / asset.staged_name

    if _is_cached(out_dir, asset):
        return staged_binary

    with tempfile.TemporaryDirectory(prefix="agent-browser-stage-", dir=out_dir) as tmp:
        tmp_path = Path(tmp)
        downloaded = tmp_path / asset.filename
        downloader(asset, downloaded)
        verify_sha256(downloaded, asset.sha256)

        staged_tmp = tmp_path / asset.staged_name
        shutil.move(str(downloaded), str(staged_tmp))
        if plat == "macos-arm64":
            staged_tmp.chmod(
                stat.S_IRUSR
                | stat.S_IWUSR
                | stat.S_IXUSR
                | stat.S_IRGRP
                | stat.S_IXGRP
                | stat.S_IROTH
                | stat.S_IXOTH
            )
        else:
            staged_tmp.chmod(stat.S_IRUSR | stat.S_IWUSR | stat.S_IRGRP | stat.S_IROTH)

        shutil.move(str(staged_tmp), str(staged_binary))
        (out_dir / STAMP_FILENAME).write_text(
            json.dumps(_stamp_data(asset), indent=2) + "\n",
            encoding="utf-8",
        )

    return staged_binary


def build_tauri_config_overlay(
    staged_binary: Path,
    base_config: dict | None = None,
    app_version: str | None = None,
    create_updater_artifacts: str | None = None,
) -> dict:
    config = copy.deepcopy(base_config) if base_config is not None else {}
    if app_version:
        config["version"] = app_version

    bundle = config.setdefault("bundle", {})
    if not isinstance(bundle, dict):
        raise ValueError("Expected bundle in base Tauri config to be a JSON object")
    resources = bundle.setdefault("resources", {})
    if not isinstance(resources, dict):
        raise ValueError("Expected bundle.resources in base Tauri config to be a JSON object")

    resources[str(staged_binary.resolve())] = f"agent-browser/{staged_binary.name}"

    if create_updater_artifacts is not None:
        if create_updater_artifacts.lower() == "true":
            bundle["createUpdaterArtifacts"] = True
        elif create_updater_artifacts.lower() == "false":
            bundle["createUpdaterArtifacts"] = False
        else:
            bundle["createUpdaterArtifacts"] = create_updater_artifacts

    return config


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--platform",
        choices=sorted(ASSETS.keys()),
        default=None,
        help="Target platform (defaults to current host).",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=None,
        help="Staging directory (defaults to apps/bricks-desktop/.agent-browser/<platform>).",
    )
    parser.add_argument(
        "--merge-tauri-config",
        type=Path,
        default=None,
        help="Optional base Tauri JSON config overlay to merge bundle.resources into.",
    )
    parser.add_argument(
        "--tauri-config-out",
        type=Path,
        default=None,
        help="Write the generated Tauri JSON config overlay to this path.",
    )
    parser.add_argument(
        "--app-version",
        default=None,
        help="Optional top-level version override in generated Tauri config.",
    )
    parser.add_argument(
        "--create-updater-artifacts",
        default=None,
        help="Optional bundle.createUpdaterArtifacts override (true|false|<value>).",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    plat = args.platform or detect_platform()
    desktop_root = Path(__file__).resolve().parent.parent
    out_dir = args.out_dir or (desktop_root / ".agent-browser" / plat)

    staged = prepare_agent_browser(plat, out_dir)
    print(f"Prepared agent-browser {AGENT_BROWSER_VERSION} ({plat}) at {staged}")

    if args.tauri_config_out is not None:
        base_config = None
        if args.merge_tauri_config is not None:
            base_config = json.loads(args.merge_tauri_config.read_text(encoding="utf-8"))
        overlay = build_tauri_config_overlay(
            staged,
            base_config=base_config,
            app_version=args.app_version,
            create_updater_artifacts=args.create_updater_artifacts,
        )
        args.tauri_config_out.parent.mkdir(parents=True, exist_ok=True)
        args.tauri_config_out.write_text(
            json.dumps(overlay, indent=2) + "\n",
            encoding="utf-8",
        )
        print(f"Wrote Tauri config overlay to {args.tauri_config_out}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
