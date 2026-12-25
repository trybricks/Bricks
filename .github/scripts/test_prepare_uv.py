#!/usr/bin/env python3
"""Unit tests for apps/bricks-desktop/scripts/prepare_uv.py."""

from __future__ import annotations

import hashlib
import io
import json
import os
import pathlib
import stat
import sys
import tarfile
import tempfile
import unittest
import zipfile

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "apps" / "bricks-desktop" / "scripts"))

import prepare_uv


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class PrepareUvTests(unittest.TestCase):
    def _make_mac_tar(
        self,
        path: pathlib.Path,
        *,
        include_traversal: bool = False,
        include_symlink: bool = False,
        include_uvx: bool = True,
        omit_binary: bool = False,
        include_duplicate_binary: bool = False,
    ) -> None:
        prefix = "uv-aarch64-apple-darwin"
        with tarfile.open(path, "w:gz") as tar:
            if include_traversal:
                bad = tarfile.TarInfo(f"{prefix}/../../evil")
                bad.size = 3
                tar.addfile(bad, io.BytesIO(b"bad"))
            if include_symlink:
                sym = tarfile.TarInfo(f"{prefix}/uv-link")
                sym.type = tarfile.SYMTYPE
                sym.linkname = "/etc/passwd"
                tar.addfile(sym)

            entries: list[tuple[str, int, bytes]] = []
            if include_uvx:
                entries.append((f"{prefix}/uvx", 0o755, b"fake-uvx"))
            if not omit_binary:
                entries.append((f"{prefix}/uv", 0o755, b"macho-uv"))
            if include_duplicate_binary:
                entries.append(("uv", 0o755, b"duplicate-uv"))

            for rel, mode, data in entries:
                info = tarfile.TarInfo(rel)
                info.size = len(data)
                info.mode = mode
                tar.addfile(info, io.BytesIO(data))

    def _make_win_zip(
        self,
        path: pathlib.Path,
        *,
        include_traversal: bool = False,
        include_symlink: bool = False,
        include_uvx_and_uvw: bool = True,
        omit_binary: bool = False,
        nested: bool = False,
    ) -> None:
        prefix = "uv-x86_64-pc-windows-msvc/" if nested else ""
        with zipfile.ZipFile(path, "w") as zf:
            if include_traversal:
                zf.writestr(f"{prefix}../../evil.txt", b"bad")
            if include_symlink:
                sym = zipfile.ZipInfo(f"{prefix}uv-link")
                sym.create_system = 3
                sym.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(sym, b"/etc/passwd")
            if include_uvx_and_uvw:
                zf.writestr(f"{prefix}uvx.exe", b"pe-uvx")
                zf.writestr(f"{prefix}uvw.exe", b"pe-uvw")
            if not omit_binary:
                zf.writestr(f"{prefix}uv.exe", b"pe-uv")

    def _fake_download_factory(
        self,
        *,
        archive_path: pathlib.Path,
        license_payloads: dict[str, bytes],
        calls: list[str],
    ):
        def fake_download(url: str, dest: pathlib.Path) -> None:
            calls.append(url)
            if url.endswith((".tar.gz", ".zip")):
                dest.write_bytes(archive_path.read_bytes())
                return
            for name, payload in license_payloads.items():
                if url.endswith(f"/{name}"):
                    dest.write_bytes(payload)
                    return
            raise AssertionError(f"Unexpected download URL: {url}")

        return fake_download

    def test_pinned_version_and_checksums(self) -> None:
        self.assertEqual(prepare_uv.UV_VERSION, "0.14.0")
        self.assertEqual(
            prepare_uv.ASSETS["macos-arm64"].sha256,
            "9f29a3f22aff771cb5695eb5e3f77e359177e6d09ea0278b0aa3928ec6b63fb1",
        )
        self.assertEqual(
            prepare_uv.ASSETS["windows-x64"].sha256,
            "4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f",
        )
        self.assertEqual(
            set(prepare_uv.LICENSE_SHA256S.keys()),
            {"LICENSE-APACHE", "LICENSE-MIT"},
        )

    def test_extracts_only_uv_from_macos_tarball(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            tgz = root / "uv-mac.tar.gz"
            self._make_mac_tar(tgz, include_uvx=True)
            out_dir = root / "out"
            bin_path = prepare_uv.extract_macos_tarball(tgz, out_dir)
            self.assertEqual(bin_path, out_dir / "uv" / "bin" / "uv")
            self.assertTrue(bin_path.is_file())
            self.assertFalse((out_dir / "uv" / "bin" / "uvx").exists())
            self.assertEqual(
                sorted(p.name for p in (out_dir / "uv" / "bin").iterdir()),
                ["uv"],
            )
            if os.name == "posix":
                self.assertEqual(stat.S_IMODE(bin_path.stat().st_mode), 0o755)

    def test_extracts_only_uv_exe_from_windows_zip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            zpath = root / "uv-win.zip"
            self._make_win_zip(zpath, include_uvx_and_uvw=True, nested=False)
            out_dir = root / "out"
            exe = prepare_uv.extract_windows_zip(zpath, out_dir)
            self.assertEqual(exe, out_dir / "uv" / "bin" / "uv.exe")
            self.assertTrue(exe.is_file())
            self.assertFalse((out_dir / "uv" / "bin" / "uvx.exe").exists())
            self.assertFalse((out_dir / "uv" / "bin" / "uvw.exe").exists())
            self.assertEqual(
                sorted(p.name for p in (out_dir / "uv" / "bin").iterdir()),
                ["uv.exe"],
            )

    def test_rejects_traversal_symlinks_missing_and_duplicate_entries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)

            traversal_tar = root / "traversal.tar.gz"
            self._make_mac_tar(traversal_tar, include_traversal=True)
            with self.assertRaises(ValueError):
                prepare_uv.extract_macos_tarball(traversal_tar, root / "t1")

            symlink_tar = root / "symlink.tar.gz"
            self._make_mac_tar(symlink_tar, include_symlink=True)
            with self.assertRaises(ValueError):
                prepare_uv.extract_macos_tarball(symlink_tar, root / "t2")

            missing_tar = root / "missing.tar.gz"
            self._make_mac_tar(missing_tar, omit_binary=True)
            with self.assertRaises(FileNotFoundError):
                prepare_uv.extract_macos_tarball(missing_tar, root / "t3")

            dup_tar = root / "dup.tar.gz"
            self._make_mac_tar(dup_tar, include_duplicate_binary=True)
            with self.assertRaises(ValueError):
                prepare_uv.extract_macos_tarball(dup_tar, root / "t4")

            traversal_zip = root / "traversal.zip"
            self._make_win_zip(traversal_zip, include_traversal=True)
            with self.assertRaises(ValueError):
                prepare_uv.extract_windows_zip(traversal_zip, root / "z1")

            symlink_zip = root / "symlink.zip"
            self._make_win_zip(symlink_zip, include_symlink=True)
            with self.assertRaises(ValueError):
                prepare_uv.extract_windows_zip(symlink_zip, root / "z2")

            missing_zip = root / "missing.zip"
            self._make_win_zip(missing_zip, omit_binary=True)
            with self.assertRaises(FileNotFoundError):
                prepare_uv.extract_windows_zip(missing_zip, root / "z3")

    def test_prepare_uv_verifies_sha256_licenses_caches_and_stages_launcher(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            tgz = root / "uv-mac.tar.gz"
            self._make_mac_tar(tgz, include_uvx=True)
            good_sha = prepare_uv.sha256_file(tgz)

            lic_payloads = {
                "LICENSE-APACHE": b"apache-2.0-text",
                "LICENSE-MIT": b"mit-text",
            }
            lic_shas = {k: _sha256_bytes(v) for k, v in lic_payloads.items()}

            launcher_src = root / "bricks-python"
            launcher_src.write_bytes(b"macho-launcher-v1")

            orig_asset = prepare_uv.ASSETS["macos-arm64"]
            orig_lics = dict(prepare_uv.LICENSE_SHA256S)
            prepare_uv.ASSETS["macos-arm64"] = prepare_uv.UvAsset(
                platform="macos-arm64",
                filename="test-uv.tar.gz",
                sha256=good_sha,
                archive_type="tar.gz",
                uv_binary_name="uv",
                launcher_binary_name="bricks-python",
            )
            prepare_uv.LICENSE_SHA256S.clear()
            prepare_uv.LICENSE_SHA256S.update(lic_shas)
            try:
                calls: list[str] = []
                fake_dl = self._fake_download_factory(
                    archive_path=tgz,
                    license_payloads=lic_payloads,
                    calls=calls,
                )
                out_dir = root / "staged"

                # Require launcher without providing one fails loudly.
                with self.assertRaises(FileNotFoundError):
                    prepare_uv.prepare_uv(
                        platform_name="macos-arm64",
                        out_dir=out_dir,
                        require_launcher=True,
                        download_fn=fake_dl,
                    )
                self.assertEqual(len(calls), 3)

                # Cached uv + licenses prevent re-downloading; launcher is staged cleanly.
                prepare_uv.prepare_uv(
                    platform_name="macos-arm64",
                    out_dir=out_dir,
                    launcher_bin=launcher_src,
                    require_launcher=True,
                    download_fn=fake_dl,
                )
                self.assertEqual(len(calls), 3)
                launcher_dest = out_dir / "python-launcher" / "bin" / "bricks-python"
                self.assertTrue(launcher_dest.is_file())
                self.assertEqual(launcher_dest.read_bytes(), b"macho-launcher-v1")
                if os.name == "posix":
                    self.assertEqual(stat.S_IMODE(launcher_dest.stat().st_mode), 0o755)
                self.assertEqual(
                    sorted(p.name for p in (out_dir / "python-launcher" / "bin").iterdir()),
                    ["bricks-python"],
                )
                for name, data in lic_payloads.items():
                    lic_dest = out_dir / "uv" / "licenses" / name
                    self.assertTrue(lic_dest.is_file())
                    self.assertEqual(lic_dest.read_bytes(), data)

                # Tampering with a license invalidates the cache.
                (out_dir / "uv" / "licenses" / "LICENSE-MIT").write_bytes(b"corrupted")
                prepare_uv.prepare_uv(
                    platform_name="macos-arm64",
                    out_dir=out_dir,
                    require_launcher=True,
                    download_fn=fake_dl,
                )
                self.assertEqual(len(calls), 6)

                # Updating launcher refreshes staged copy without re-downloading uv.
                launcher_src.write_bytes(b"macho-launcher-v2")
                prepare_uv.prepare_uv(
                    platform_name="macos-arm64",
                    out_dir=out_dir,
                    launcher_bin=launcher_src,
                    require_launcher=True,
                    download_fn=fake_dl,
                )
                self.assertEqual(len(calls), 6)
                self.assertEqual(launcher_dest.read_bytes(), b"macho-launcher-v2")

                # Extra unexpected file in python-launcher/bin fails validation.
                extra = out_dir / "python-launcher" / "bin" / "uv"
                extra.write_bytes(b"should-not-be-here")
                with self.assertRaises(ValueError):
                    prepare_uv.prepare_uv(
                        platform_name="macos-arm64",
                        out_dir=out_dir,
                        require_launcher=True,
                        download_fn=fake_dl,
                    )
                extra.unlink()

                # Bad archive SHA-256 fails before extraction.
                prepare_uv.ASSETS["macos-arm64"] = prepare_uv.UvAsset(
                    platform="macos-arm64",
                    filename="test-uv.tar.gz",
                    sha256="0" * 64,
                    archive_type="tar.gz",
                    uv_binary_name="uv",
                    launcher_binary_name="bricks-python",
                )
                with self.assertRaises(ValueError):
                    prepare_uv.prepare_uv(
                        platform_name="macos-arm64",
                        out_dir=root / "bad-sha",
                        download_fn=fake_dl,
                    )
            finally:
                prepare_uv.ASSETS["macos-arm64"] = orig_asset
                prepare_uv.LICENSE_SHA256S.clear()
                prepare_uv.LICENSE_SHA256S.update(orig_lics)

    def test_stage_licenses_rejects_checksum_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = pathlib.Path(tmp) / "out"

            def bad_dl(_url: str, dest: pathlib.Path) -> None:
                dest.write_bytes(b"wrong-license")

            with self.assertRaises(ValueError):
                prepare_uv.stage_licenses(out_dir=out_dir, download_fn=bad_dl)
            self.assertFalse((out_dir / "uv" / "licenses").exists())

    def test_merges_tauri_config_overlay(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            uv_dir = root / "uv-stage"
            base = {
                "version": "2026.12.25",
                "bundle": {
                    "createUpdaterArtifacts": False,
                    "resources": {
                        "/tmp/agent-browser": "agent-browser/agent-browser",
                    },
                },
            }
            merged = prepare_uv.build_tauri_config(
                platform_name="macos-arm64",
                out_dir=uv_dir,
                include_launcher=True,
                base_config=base,
            )
            self.assertEqual(merged["version"], "2026.12.25")
            self.assertIs(merged["bundle"]["createUpdaterArtifacts"], False)
            resources = merged["bundle"]["resources"]
            resolved = uv_dir.resolve()
            self.assertEqual(
                resources["/tmp/agent-browser"],
                "agent-browser/agent-browser",
            )
            self.assertEqual(
                resources[str(resolved / "uv" / "bin" / "uv")],
                "uv/bin/uv",
            )
            self.assertEqual(
                resources[str(resolved / "uv" / "licenses" / "LICENSE-APACHE")],
                "uv/licenses/LICENSE-APACHE",
            )
            self.assertEqual(
                resources[str(resolved / "uv" / "licenses" / "LICENSE-MIT")],
                "uv/licenses/LICENSE-MIT",
            )
            self.assertEqual(
                resources[str(resolved / "python-launcher" / "bin" / "bricks-python")],
                "python-launcher/bin/bricks-python",
            )
            # Ensure base dict was not mutated.
            self.assertEqual(len(base["bundle"]["resources"]), 1)

            # Without launcher omits python-launcher resource cleanly.
            no_launcher = prepare_uv.build_tauri_config(
                platform_name="windows-x64",
                out_dir=uv_dir,
                include_launcher=False,
                app_version="2026.12.26",
                create_updater_artifacts=True,
            )
            self.assertEqual(no_launcher["version"], "2026.12.26")
            self.assertIs(no_launcher["bundle"]["createUpdaterArtifacts"], True)
            win_res = no_launcher["bundle"]["resources"]
            self.assertEqual(win_res[str(resolved / "uv" / "bin" / "uv.exe")], "uv/bin/uv.exe")
            self.assertFalse(any("python-launcher" in v for v in win_res.values()))

            with self.assertRaises(ValueError):
                prepare_uv.build_tauri_config(
                    platform_name="windows-x64",
                    out_dir=uv_dir,
                    base_config={"bundle": {"resources": ["legacy-array"]}},
                )


if __name__ == "__main__":
    unittest.main()
