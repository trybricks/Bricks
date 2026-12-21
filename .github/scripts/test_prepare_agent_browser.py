from __future__ import annotations

import hashlib
import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT_PATH = (
    Path(__file__).resolve().parent.parent.parent
    / "apps"
    / "bricks-desktop"
    / "scripts"
    / "prepare_agent_browser.py"
)

spec = importlib.util.spec_from_file_location("prepare_agent_browser", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
mod = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = mod
spec.loader.exec_module(mod)


class PrepareAgentBrowserTests(unittest.TestCase):
    def test_pinned_version_and_checksums(self) -> None:
        self.assertEqual(mod.AGENT_BROWSER_VERSION, "0.45.1")
        self.assertEqual(
            mod.ASSETS["macos-arm64"].sha256,
            "2d066f18d715ef7e89eb5bd4026cd2a266e9532c9e1dcd07fe018bdf87183fc7",
        )
        self.assertEqual(
            mod.ASSETS["windows-x64"].sha256,
            "a90d64f8b010b0fcba570b4835ccbf8e5b6ca3b0ac9bc325ecb03fa96b19fa29",
        )

    def test_verifies_sha256_caches_and_rejects_mismatch(self) -> None:
        payload = b"fake-agent-browser-binary"
        digest = hashlib.sha256(payload).hexdigest()
        fake_asset = mod.AgentBrowserAsset(
            platform="windows-x64",
            filename="agent-browser-win32-x64.exe",
            staged_name="agent-browser.exe",
            sha256=digest,
        )
        calls = 0

        def fake_dl(_asset, dest: Path) -> None:
            nonlocal calls
            calls += 1
            dest.write_bytes(payload)

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "ab"
            with mock.patch.dict(mod.ASSETS, {"windows-x64": fake_asset}):
                first = mod.prepare_agent_browser("windows-x64", out_dir, downloader=fake_dl)
                second = mod.prepare_agent_browser("windows-x64", out_dir, downloader=fake_dl)
                self.assertEqual(first, second)
                self.assertEqual(first.read_bytes(), payload)
                self.assertEqual(calls, 1)

            bad_out = Path(tmp) / "ab-bad"
            bad_asset = mod.AgentBrowserAsset(
                platform="windows-x64",
                filename="agent-browser-win32-x64.exe",
                staged_name="agent-browser.exe",
                sha256="0" * 64,
            )
            with mock.patch.dict(mod.ASSETS, {"windows-x64": bad_asset}):
                with self.assertRaises(ValueError):
                    mod.prepare_agent_browser("windows-x64", bad_out, downloader=fake_dl)

    def test_merges_bundle_resources_overlay(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            bin_path = Path(tmp) / "agent-browser"
            bin_path.write_bytes(b"ok")
            base = {"bundle": {"resources": {"/other/rg": "ripgrep/rg"}}}
            merged = mod.build_tauri_config_overlay(
                bin_path,
                base_config=base,
                app_version="2026.12.20",
                create_updater_artifacts="false",
            )
            self.assertEqual(merged["version"], "2026.12.20")
            self.assertIs(merged["bundle"]["createUpdaterArtifacts"], False)
            self.assertEqual(merged["bundle"]["resources"]["/other/rg"], "ripgrep/rg")
            self.assertEqual(
                merged["bundle"]["resources"][str(bin_path.resolve())],
                "agent-browser/agent-browser",
            )
            # Ensure base dict was not mutated.
            self.assertEqual(len(base["bundle"]["resources"]), 1)

    def test_rejects_invalid_base_bundle_type(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            bin_path = Path(tmp) / "agent-browser"
            bin_path.write_bytes(b"ok")
            with self.assertRaises(ValueError):
                mod.build_tauri_config_overlay(bin_path, base_config={"bundle": []})
            with self.assertRaises(ValueError):
                mod.build_tauri_config_overlay(
                    bin_path, base_config={"bundle": {"resources": []}}
                )


if __name__ == "__main__":
    unittest.main()
