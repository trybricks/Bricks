#!/usr/bin/env python3
"""Unit tests for release workflow helper scripts."""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import build_updater_manifest
import render_release_notes
import virustotal_scan


class VirusTotalPolicyTests(unittest.TestCase):
    def _report(self, malicious: int, bitdefender: str = "undetected", kaspersky: str = "undetected") -> dict:
        return {
            "data": {
                "attributes": {
                    "last_analysis_stats": {
                        "malicious": malicious,
                        "suspicious": 0,
                        "undetected": 70 - malicious,
                        "harmless": 0,
                    },
                    "last_analysis_results": {
                        "Bitdefender": {"category": bitdefender},
                        "Kaspersky": {"category": kaspersky},
                    },
                }
            }
        }

    def test_allows_under_five_when_priority_engines_clean(self) -> None:
        verdict = virustotal_scan.evaluate_file_report(self._report(4))
        self.assertTrue(verdict["passed"])
        self.assertEqual(verdict["malicious"], 4)
        self.assertEqual(verdict["total"], 70)

    def test_blocks_at_five_or_more(self) -> None:
        verdict = virustotal_scan.evaluate_file_report(self._report(5))
        self.assertFalse(verdict["passed"])
        self.assertIn("malicious=5 >= 5", verdict["reasons"])

    def test_blocks_if_bitdefender_or_kaspersky_flags(self) -> None:
        bd = virustotal_scan.evaluate_file_report(self._report(1, bitdefender="malicious"))
        self.assertFalse(bd["passed"])
        kp = virustotal_scan.evaluate_file_report(self._report(1, kaspersky="suspicious"))
        self.assertFalse(kp["passed"])

    def test_blocks_empty_analysis_stats(self) -> None:
        empty = {"data": {"attributes": {"last_analysis_stats": {}, "last_analysis_results": {}}}}
        verdict = virustotal_scan.evaluate_file_report(empty)
        self.assertFalse(verdict["passed"])
        self.assertIn("empty VirusTotal analysis stats", verdict["reasons"])


class ReleaseNotesTests(unittest.TestCase):
    def test_nightly_notes_match_user_constraints(self) -> None:
        body = render_release_notes.render_notes(
            release_kind="nightly",
            title="Bricks Nightly 2026.11.14-0200",
            tag="nightly-2026.11.14-0200",
            date_utc="2026-11-14 02:00 UTC",
            version="2026.11.14",
            commit_sha="04699ce1234567890abcdef1234567890abcdef1",
            tests_status="passed",
            vt_summary="  - `Bricks_2026.11.14_macos-arm64.dmg`: `0/70` ([Report](https://www.virustotal.com/gui/file/abc))\n",
        )
        self.assertNotIn("\u2014", body)
        self.assertIn("I do not pay", body)
        self.assertNotIn("we do not pay", body.lower())
        self.assertNotIn("opt-level", body)
        self.assertNotIn("Verify Your Download", body)
        self.assertNotIn("Changes Since", body)
        self.assertIn("### Automatic release methodology & checks", body)
        self.assertIn("### Download Guide", body)
        self.assertIn("Easy full uninstall:", body)

    def test_odr_skip_tests_note(self) -> None:
        body = render_release_notes.render_notes(
            release_kind="on-demand",
            title="Bricks On-Demand 2026.11.14-1735",
            tag="odr-2026.11.14-1735",
            date_utc="2026-11-14 17:35 UTC",
            version="2026.11.14",
            commit_sha="04699ce1234567890abcdef1234567890abcdef1",
            tests_status="skipped",
            vt_summary="  - `a.zip`: `0/70` ([Report](https://www.virustotal.com/gui/file/def))\n",
            repo="owner/my-repo",
        )
        self.assertIn("skip_tests=true", body)
        self.assertIn("git clone https://github.com/owner/my-repo.git", body)
        self.assertIn("cd my-repo", body)

    def test_pending_vt_notes_render_without_vt_summary(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out_path = pathlib.Path(tmp) / "notes.md"
            rc = render_release_notes.main(
                [
                    "--release-kind",
                    "release",
                    "--title",
                    "Bricks 2026.12.26",
                    "--tag",
                    "v2026.12.26",
                    "--date-utc",
                    "2026-12-26 18:00 UTC",
                    "--version",
                    "2026.12.26",
                    "--commit-sha",
                    "04699ce1234567890abcdef1234567890abcdef1",
                    "--tests-status",
                    "passed",
                    "--out",
                    str(out_path),
                ]
            )
            self.assertEqual(rc, 0)
            body = out_path.read_text(encoding="utf-8")
            self.assertNotIn("\u2014", body)
            self.assertIn("ClamAV (`0` infected); VirusTotal scan in progress", body)
            self.assertNotIn("malicious < 5", body)


class UpdaterManifestTests(unittest.TestCase):
    def test_builds_manifest_for_release_assets(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets = pathlib.Path(tmp)
            names = [
                "Bricks_2026.11.14_macos-arm64.app.tar.gz",
                "Bricks_2026.11.14_windows-x64-setup.exe",
            ]
            for idx, name in enumerate(names):
                (assets / name).write_bytes(b"binary")
                (assets / f"{name}.sig").write_text(f"sig-{idx}\n", encoding="utf-8")

            manifest = build_updater_manifest.build_manifest(
                assets_dir=assets,
                version="v2026.11.14",
                tag="v2026.11.14",
                repo="trybricks/Bricks",
                pub_date="2026-11-14T20:00:00Z",
                notes="First CalVer release",
            )
            self.assertEqual(manifest["version"], "2026.11.14")
            self.assertEqual(manifest["pub_date"], "2026-11-14T20:00:00Z")
            self.assertEqual(manifest["notes"], "First CalVer release")
            platforms = manifest["platforms"]
            self.assertEqual(
                platforms["darwin-aarch64"],
                {
                    "signature": "sig-0",
                    "url": "https://github.com/trybricks/Bricks/releases/download/v2026.11.14/Bricks_2026.11.14_macos-arm64.app.tar.gz",
                },
            )
            self.assertEqual(platforms["windows-x86_64-nsis"]["signature"], "sig-1")
            self.assertEqual(platforms["windows-x86_64"]["signature"], "sig-1")
            self.assertNotIn("windows-x86_64-msi", platforms)

    def test_missing_signature_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets = pathlib.Path(tmp)
            (assets / "Bricks_2026.11.14_macos-arm64.app.tar.gz").write_bytes(b"binary")
            with self.assertRaises(FileNotFoundError):
                build_updater_manifest.build_manifest(
                    assets_dir=assets,
                    version="2026.11.14",
                    tag="v2026.11.14",
                    repo="trybricks/Bricks",
                    pub_date="2026-11-14T20:00:00Z",
                )


class VirusTotalBatchScanTests(unittest.TestCase):
    def _clean_report(self) -> dict:
        return VirusTotalPolicyTests()._report(0)

    def test_uploads_all_missing_before_polling_and_preserves_order(self) -> None:
        from unittest import mock

        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            a_bin = root / "a.dmg"
            b_bin = root / "b.zip"
            c_bin = root / "c.exe"
            a_bin.write_bytes(b"alpha")
            b_bin.write_bytes(b"bravo")
            c_bin.write_bytes(b"charlie")

            hashes = {
                a_bin.name: virustotal_scan.sha256_file(a_bin),
                b_bin.name: virustotal_scan.sha256_file(b_bin),
                c_bin.name: virustotal_scan.sha256_file(c_bin),
            }
            events: list[str] = []
            ready_hashes = {hashes[b_bin.name]}
            analysis_polls: dict[str, int] = {}

            def fake_vt_request(method: str, url: str, _api_key: str, _limiter: object) -> tuple[int, dict]:
                events.append(f"{method}:{url.rsplit('/', 2)[-2]}/{url.rsplit('/', 1)[-1]}")
                if "/files/" in url:
                    file_hash = url.rsplit("/", 1)[-1]
                    if file_hash in ready_hashes:
                        return 200, self._clean_report()
                    return 404, {}
                if "/analyses/" in url:
                    analysis_id = url.rsplit("/", 1)[-1]
                    analysis_polls[analysis_id] = analysis_polls.get(analysis_id, 0) + 1
                    # c finishes on first poll; a takes two polls.
                    if analysis_id == "ana-c.exe" or analysis_polls[analysis_id] >= 2:
                        ready_hashes.add(hashes[analysis_id.removeprefix("ana-")])
                        return 200, {"data": {"attributes": {"status": "completed"}}}
                    return 200, {"data": {"attributes": {"status": "in-progress"}}}
                raise AssertionError(f"Unexpected URL: {url}")

            def fake_upload(_url: str, path: pathlib.Path, _api_key: str, _limiter: object) -> str:
                events.append(f"UPLOAD:{path.name}")
                return f"ana-{path.name}"

            with (
                mock.patch.object(virustotal_scan, "vt_request", side_effect=fake_vt_request),
                mock.patch.object(virustotal_scan, "upload_multipart", side_effect=fake_upload),
                mock.patch.object(virustotal_scan.time, "sleep", return_value=None),
            ):
                verdicts = virustotal_scan.scan_artifacts(
                    [a_bin, b_bin, c_bin],
                    api_key="dummy",
                    limiter=virustotal_scan.RateLimiter(0),
                    max_malicious=5,
                    poll_interval_secs=0.0,
                )

            self.assertEqual([v["name"] for v in verdicts], ["a.dmg", "b.zip", "c.exe"])
            self.assertTrue(all(v["passed"] for v in verdicts))

            upload_indices = [i for i, e in enumerate(events) if e.startswith("UPLOAD:")]
            poll_indices = [i for i, e in enumerate(events) if e.startswith("GET:analyses/")]
            self.assertEqual(len(upload_indices), 2)
            self.assertLess(max(upload_indices), min(poll_indices))
            # c finishes before a's second poll -> non-blocking round-robin.
            self.assertLess(
                events.index(f"GET:files/{hashes['c.exe']}", min(poll_indices)),
                events.index(f"GET:files/{hashes['a.dmg']}", min(poll_indices)),
            )


if __name__ == "__main__":
    unittest.main()
