#!/usr/bin/env python3
"""Unit tests for apps/bricks-desktop/scripts/prepare_bundle.py."""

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
from unittest import mock
import zipfile

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "apps" / "bricks-desktop" / "scripts"))

import prepare_bundle as pb


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class PrepareBundleTests(unittest.TestCase):
    # ------------------------------------------------------------------
    # Archive builders
    # ------------------------------------------------------------------

    def _make_cua_mac_tar(
        self,
        path: pathlib.Path,
        *,
        include_traversal: bool = False,
        include_symlink: bool = False,
        omit_executable: bool = False,
    ) -> None:
        with tarfile.open(path, "w:gz") as tar:
            if include_traversal:
                bad = tarfile.TarInfo("CuaDriver.app/../../evil")
                bad.size = 3
                tar.addfile(bad, io.BytesIO(b"bad"))
            if include_symlink:
                sym = tarfile.TarInfo("CuaDriver.app/Contents/MacOS/link")
                sym.type = tarfile.SYMTYPE
                sym.linkname = "/etc/passwd"
                tar.addfile(sym)
            entries: list[tuple[str, int, bytes]] = [
                (
                    f"cua-driver-rs-{pb.CUA_DRIVER_VERSION}-darwin-arm64/CuaDriver.app/Contents/Info.plist",
                    0o644,
                    b"<plist/>",
                ),
            ]
            if not omit_executable:
                entries.append(
                    (
                        f"cua-driver-rs-{pb.CUA_DRIVER_VERSION}-darwin-arm64/CuaDriver.app/Contents/MacOS/cua-driver",
                        0o755,
                        b"bin",
                    )
                )
            for rel, mode, data in entries:
                info = tarfile.TarInfo(rel)
                info.size = len(data)
                info.mode = mode
                tar.addfile(info, io.BytesIO(data))

    def _make_cua_win_zip(
        self,
        path: pathlib.Path,
        *,
        missing_uia: bool = False,
        include_traversal: bool = False,
        include_symlink: bool = False,
    ) -> None:
        with zipfile.ZipFile(path, "w") as zf:
            if include_traversal:
                zf.writestr("../cua-driver.exe", b"evil")
            if include_symlink:
                sym = zipfile.ZipInfo("cua-link")
                sym.create_system = 3
                sym.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(sym, b"/etc/passwd")
            zf.writestr("cua-driver.exe", b"driver")
            zf.writestr("cua-cursor-theme.exe", b"theme")
            if not missing_uia:
                zf.writestr("cua-driver-uia.exe", b"uia")
            zf.writestr("cua_driver_sdk.dll", b"ignored")

    def _make_rg_mac_tar(
        self,
        path: pathlib.Path,
        *,
        include_traversal: bool = False,
        include_symlink: bool = False,
        omit_license: str | None = None,
        omit_binary: bool = False,
    ) -> None:
        prefix = f"ripgrep-{pb.RIPGREP_VERSION}-aarch64-apple-darwin"
        with tarfile.open(path, "w:gz") as tar:
            if include_traversal:
                bad = tarfile.TarInfo(f"{prefix}/../../evil")
                bad.size = 3
                tar.addfile(bad, io.BytesIO(b"bad"))
            if include_symlink:
                sym = tarfile.TarInfo(f"{prefix}/rg-link")
                sym.type = tarfile.SYMTYPE
                sym.linkname = "/etc/passwd"
                tar.addfile(sym)
            entries: list[tuple[str, int, bytes]] = [
                (f"{prefix}/doc/GUIDE.md", 0o644, b"guide"),
                (f"{prefix}/complete/_rg", 0o644, b"comp"),
            ]
            if not omit_binary:
                entries.append((f"{prefix}/rg", 0o644, b"macho-rg"))
            for name in pb.RIPGREP_LICENSES:
                if name != omit_license:
                    entries.append((f"{prefix}/{name}", 0o644, f"text-{name}".encode()))
            for rel, mode, data in entries:
                info = tarfile.TarInfo(rel)
                info.size = len(data)
                info.mode = mode
                tar.addfile(info, io.BytesIO(data))

    def _make_rg_win_zip(
        self,
        path: pathlib.Path,
        *,
        include_traversal: bool = False,
        include_symlink: bool = False,
        omit_license: str | None = None,
        omit_binary: bool = False,
    ) -> None:
        prefix = f"ripgrep-{pb.RIPGREP_VERSION}-x86_64-pc-windows-msvc"
        with zipfile.ZipFile(path, "w") as zf:
            if include_traversal:
                zf.writestr(f"{prefix}/../../evil.txt", b"bad")
            if include_symlink:
                sym = zipfile.ZipInfo(f"{prefix}/rg-link")
                sym.create_system = 3
                sym.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(sym, b"/etc/passwd")
            zf.writestr(f"{prefix}/doc/GUIDE.md", b"guide")
            if not omit_binary:
                zf.writestr(f"{prefix}/rg.exe", b"pe-rg")
            for name in pb.RIPGREP_LICENSES:
                if name != omit_license:
                    zf.writestr(f"{prefix}/{name}", f"text-{name}".encode())

    def _make_uv_mac_tar(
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

    def _make_uv_win_zip(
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

    def _with_patched_spec(self, name: str, replacement: pb.ComponentSpec):
        return mock.patch.dict(pb.COMPONENTS, {name: replacement})

    # ------------------------------------------------------------------
    # Pinned versions, digests, and path validation
    # ------------------------------------------------------------------

    def test_pinned_versions_and_checksums(self) -> None:
        cua = pb.COMPONENTS["cua-driver"]
        self.assertEqual(cua.version, "0.86.0")
        self.assertEqual(
            cua.assets["macos-arm64"].sha256,
            "52e706ac4cc943f4b9cedd03f4818919c7005c4428d021cb7f343cc7d3ee6453",
        )
        self.assertEqual(
            cua.assets["windows-x64"].sha256,
            "f40bbc4763a54d5d490e80fd62fd775010c531621efe3be107e04d03a79a17cd",
        )

        rg = pb.COMPONENTS["ripgrep"]
        self.assertEqual(rg.version, "16.0.0")
        self.assertEqual(
            rg.assets["macos-arm64"].sha256,
            "5a145656d5067144001bfce6648767fd3254599aa736f1ffdb7fb907760b8ca1",
        )
        self.assertEqual(
            rg.assets["windows-x64"].sha256,
            "f418ae83e63046a94a7b5f3a44bf3a169f66e689164856ecee02547131c73931",
        )
        self.assertEqual(rg.archive_licenses, ("COPYING", "LICENSE-MIT", "UNLICENSE"))

        ab = pb.COMPONENTS["agent-browser"]
        self.assertEqual(ab.version, "0.45.1")
        self.assertEqual(
            ab.assets["macos-arm64"].sha256,
            "2d066f18d715ef7e89eb5bd4026cd2a266e9532c9e1dcd07fe018bdf87183fc7",
        )
        self.assertEqual(
            ab.assets["windows-x64"].sha256,
            "a90d64f8b010b0fcba570b4835ccbf8e5b6ca3b0ac9bc325ecb03fa96b19fa29",
        )

        uv = pb.COMPONENTS["uv"]
        self.assertEqual(uv.version, "0.14.0")
        self.assertEqual(
            uv.assets["macos-arm64"].sha256,
            "9f29a3f22aff771cb5695eb5e3f77e359177e6d09ea0278b0aa3928ec6b63fb1",
        )
        self.assertEqual(
            uv.assets["windows-x64"].sha256,
            "4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f",
        )
        self.assertEqual(
            {lic.name: lic.sha256 for lic in uv.external_licenses},
            {
                "LICENSE-APACHE": "c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4",
                "LICENSE-MIT": "1cc45f0d9906624c92d834f7890c75f1f6fc6e5216743a8a26cb089dd0ca72b3",
            },
        )

    def test_validate_archive_member_path(self) -> None:
        self.assertEqual(
            pb.validate_archive_member_path("dir/file.txt", allow_backslash=False),
            ("dir", "file.txt"),
        )
        self.assertEqual(
            pb.validate_archive_member_path("dir\\file.txt", allow_backslash=True),
            ("dir", "file.txt"),
        )
        for bad, allow_bs in (
            ("", False),
            ("/etc/passwd", False),
            ("\\windows\\system32", True),
            ("a\\b", False),
            ("../escape", False),
            ("a/../b", False),
            ("./relative", False),
            ("C:/windows/cmd.exe", True),
            ("C:evil.exe", True),
        ):
            with self.assertRaises(ValueError, msg=f"expected rejection for {bad!r}"):
                pb.validate_archive_member_path(bad, allow_backslash=allow_bs)

    # ------------------------------------------------------------------
    # Cua Driver
    # ------------------------------------------------------------------

    def test_cua_macos_bundle_extraction_and_security(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            good = root / "cua-mac.tar.gz"
            self._make_cua_mac_tar(good)
            out_dir = root / "out"
            bundle = pb.extract_cua_macos_bundle(good, out_dir)
            self.assertTrue((bundle / "Contents" / "MacOS" / "cua-driver").is_file())
            self.assertTrue((bundle / "Contents" / "Info.plist").is_file())

            traversal = root / "cua-traversal.tar.gz"
            self._make_cua_mac_tar(traversal, include_traversal=True)
            with self.assertRaises(ValueError):
                pb.extract_cua_macos_bundle(traversal, root / "out-t")

            symlink = root / "cua-symlink.tar.gz"
            self._make_cua_mac_tar(symlink, include_symlink=True)
            with self.assertRaises(ValueError):
                pb.extract_cua_macos_bundle(symlink, root / "out-s")

            missing = root / "cua-missing.tar.gz"
            self._make_cua_mac_tar(missing, omit_executable=True)
            with self.assertRaises(FileNotFoundError):
                pb.extract_cua_macos_bundle(missing, root / "out-m")

    def test_cua_windows_extraction_caching_and_security(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            good_zip = root / "cua-win.zip"
            self._make_cua_win_zip(good_zip)
            out_dir = root / "win-out"
            extracted = pb.extract_cua_windows_binaries(good_zip, out_dir)
            self.assertEqual([p.name for p in extracted], list(pb.CUA_WINDOWS_BINARIES))
            self.assertFalse((out_dir / "cua_driver_sdk.dll").exists())

            bad_missing = root / "cua-missing.zip"
            self._make_cua_win_zip(bad_missing, missing_uia=True)
            with self.assertRaises(FileNotFoundError):
                pb.extract_cua_windows_binaries(bad_missing, root / "bad-m")

            bad_traversal = root / "cua-traversal.zip"
            self._make_cua_win_zip(bad_traversal, include_traversal=True)
            with self.assertRaises(ValueError):
                pb.extract_cua_windows_binaries(bad_traversal, root / "bad-t")

            bad_symlink = root / "cua-symlink.zip"
            self._make_cua_win_zip(bad_symlink, include_symlink=True)
            with self.assertRaises(ValueError):
                pb.extract_cua_windows_binaries(bad_symlink, root / "bad-s")

            good_sha = pb.sha256_file(good_zip)
            orig = pb.COMPONENTS["cua-driver"]
            patched = pb.ComponentSpec(
                **{
                    **orig.__dict__,
                    "assets": {
                        **orig.assets,
                        "windows-x64": pb.PlatformAsset(
                            platform="windows-x64",
                            filename="test.zip",
                            sha256=good_sha,
                            archive_type="zip",
                        ),
                    },
                }
            )
            calls = 0

            def fake_dl(_url: str, dest: pathlib.Path) -> None:
                nonlocal calls
                calls += 1
                dest.write_bytes(good_zip.read_bytes())

            with self._with_patched_spec("cua-driver", patched):
                cache_dir = root / "cached"
                pb.stage_cua_driver(
                    platform_name="windows-x64",
                    out_dir=cache_dir,
                    download_fn=fake_dl,
                    verify_signature=False,
                )
                pb.stage_cua_driver(
                    platform_name="windows-x64",
                    out_dir=cache_dir,
                    download_fn=fake_dl,
                    verify_signature=False,
                )
                self.assertEqual(calls, 1)

            bad_spec = pb.ComponentSpec(
                **{
                    **orig.__dict__,
                    "assets": {
                        **orig.assets,
                        "windows-x64": pb.PlatformAsset(
                            platform="windows-x64",
                            filename="test.zip",
                            sha256="0" * 64,
                            archive_type="zip",
                        ),
                    },
                }
            )
            with self._with_patched_spec("cua-driver", bad_spec):
                with self.assertRaises(ValueError):
                    pb.stage_cua_driver(
                        platform_name="windows-x64",
                        out_dir=root / "bad-sha",
                        download_fn=fake_dl,
                        verify_signature=False,
                    )

    # ------------------------------------------------------------------
    # ripgrep
    # ------------------------------------------------------------------

    def test_ripgrep_extraction_security_and_caching(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            mac_asset = pb.COMPONENTS["ripgrep"].assets["macos-arm64"]
            win_asset = pb.COMPONENTS["ripgrep"].assets["windows-x64"]

            tgz = root / "rg-mac.tar.gz"
            self._make_rg_mac_tar(tgz)
            mac_out = root / "mac-out"
            rg_bin = pb.extract_ripgrep_archive(tgz, mac_out, asset=mac_asset)
            self.assertEqual(rg_bin, mac_out / "bin" / "rg")
            if os.name == "posix":
                self.assertEqual(stat.S_IMODE(rg_bin.stat().st_mode), 0o755)
            for name in pb.RIPGREP_LICENSES:
                lic = mac_out / "licenses" / name
                self.assertTrue(lic.is_file())
                self.assertEqual(lic.read_text(encoding="utf-8"), f"text-{name}")
            self.assertFalse((mac_out / "GUIDE.md").exists())

            for label, kwargs, exc in (
                ("traversal", {"include_traversal": True}, ValueError),
                ("symlink", {"include_symlink": True}, ValueError),
                ("missing_lic", {"omit_license": "UNLICENSE"}, FileNotFoundError),
            ):
                bad = root / f"rg-mac-{label}.tar.gz"
                self._make_rg_mac_tar(bad, **kwargs)
                with self.assertRaises(exc):
                    pb.extract_ripgrep_archive(bad, root / f"bad-mac-{label}", asset=mac_asset)

            good_zip = root / "rg-win.zip"
            self._make_rg_win_zip(good_zip)
            win_out = root / "win-out"
            exe = pb.extract_ripgrep_archive(good_zip, win_out, asset=win_asset)
            self.assertEqual(exe, win_out / "bin" / "rg.exe")

            for label, kwargs, exc in (
                ("traversal", {"include_traversal": True}, ValueError),
                ("symlink", {"include_symlink": True}, ValueError),
                ("missing_bin", {"omit_binary": True}, FileNotFoundError),
            ):
                bad = root / f"rg-win-{label}.zip"
                self._make_rg_win_zip(bad, **kwargs)
                with self.assertRaises(exc):
                    pb.extract_ripgrep_archive(bad, root / f"bad-win-{label}", asset=win_asset)

            good_sha = pb.sha256_file(good_zip)
            orig = pb.COMPONENTS["ripgrep"]
            patched = pb.ComponentSpec(
                **{
                    **orig.__dict__,
                    "assets": {
                        **orig.assets,
                        "windows-x64": pb.PlatformAsset(
                            platform="windows-x64",
                            filename="test-rg.zip",
                            sha256=good_sha,
                            archive_type="zip",
                            binary_name="rg.exe",
                        ),
                    },
                }
            )
            calls = 0

            def fake_dl(_url: str, dest: pathlib.Path) -> None:
                nonlocal calls
                calls += 1
                dest.write_bytes(good_zip.read_bytes())

            with self._with_patched_spec("ripgrep", patched):
                cache_dir = root / "rg-cached"
                pb.stage_ripgrep(platform_name="windows-x64", out_dir=cache_dir, download_fn=fake_dl)
                pb.stage_ripgrep(platform_name="windows-x64", out_dir=cache_dir, download_fn=fake_dl)
                self.assertEqual(calls, 1)

                # Removing a license invalidates the cache.
                (cache_dir / "licenses" / "UNLICENSE").unlink()
                pb.stage_ripgrep(platform_name="windows-x64", out_dir=cache_dir, download_fn=fake_dl)
                self.assertEqual(calls, 2)

            bad_spec = pb.ComponentSpec(
                **{
                    **orig.__dict__,
                    "assets": {
                        **orig.assets,
                        "windows-x64": pb.PlatformAsset(
                            platform="windows-x64",
                            filename="test-rg.zip",
                            sha256="0" * 64,
                            archive_type="zip",
                            binary_name="rg.exe",
                        ),
                    },
                }
            )
            with self._with_patched_spec("ripgrep", bad_spec):
                with self.assertRaises(ValueError):
                    pb.stage_ripgrep(
                        platform_name="windows-x64",
                        out_dir=root / "rg-bad-sha",
                        download_fn=fake_dl,
                    )

    # ------------------------------------------------------------------
    # agent-browser
    # ------------------------------------------------------------------

    def test_agent_browser_verifies_sha256_caches_and_rejects_mismatch(self) -> None:
        payload = b"fake-agent-browser-binary"
        digest = _sha256_bytes(payload)
        orig = pb.COMPONENTS["agent-browser"]
        patched = pb.ComponentSpec(
            **{
                **orig.__dict__,
                "assets": {
                    **orig.assets,
                    "macos-arm64": pb.PlatformAsset(
                        platform="macos-arm64",
                        filename="agent-browser-darwin-arm64",
                        sha256=digest,
                        archive_type="raw",
                        staged_name="agent-browser",
                    ),
                },
            }
        )
        calls = 0

        def fake_dl(_url: str, dest: pathlib.Path) -> None:
            nonlocal calls
            calls += 1
            dest.write_bytes(payload)

        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            out_dir = root / "ab"
            with self._with_patched_spec("agent-browser", patched):
                first = pb.stage_agent_browser(
                    platform_name="macos-arm64", out_dir=out_dir, download_fn=fake_dl
                )
                second = pb.stage_agent_browser(
                    platform_name="macos-arm64", out_dir=out_dir, download_fn=fake_dl
                )
                self.assertEqual(first, second)
                self.assertEqual(first.read_bytes(), payload)
                if os.name == "posix":
                    self.assertEqual(stat.S_IMODE(first.stat().st_mode), 0o755)
                self.assertEqual(calls, 1)

            bad_spec = pb.ComponentSpec(
                **{
                    **orig.__dict__,
                    "assets": {
                        **orig.assets,
                        "macos-arm64": pb.PlatformAsset(
                            platform="macos-arm64",
                            filename="agent-browser-darwin-arm64",
                            sha256="0" * 64,
                            archive_type="raw",
                            staged_name="agent-browser",
                        ),
                    },
                }
            )
            with self._with_patched_spec("agent-browser", bad_spec):
                with self.assertRaises(ValueError):
                    pb.stage_agent_browser(
                        platform_name="macos-arm64",
                        out_dir=root / "ab-bad",
                        download_fn=fake_dl,
                    )

    # ------------------------------------------------------------------
    # uv + bricks-python launcher
    # ------------------------------------------------------------------

    def test_uv_extraction_security(self) -> None:
        mac_asset = pb.COMPONENTS["uv"].assets["macos-arm64"]
        win_asset = pb.COMPONENTS["uv"].assets["windows-x64"]

        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)

            mac_tar = root / "uv-mac.tar.gz"
            self._make_uv_mac_tar(mac_tar, include_uvx=True)
            mac_out = root / "mac-out"
            uv_bin = pb.extract_uv_archive(mac_tar, mac_out, asset=mac_asset)
            self.assertEqual(uv_bin, mac_out / "uv" / "bin" / "uv")
            self.assertEqual(sorted(p.name for p in (mac_out / "uv" / "bin").iterdir()), ["uv"])
            if os.name == "posix":
                self.assertEqual(stat.S_IMODE(uv_bin.stat().st_mode), 0o755)

            for label, kwargs, exc in (
                ("traversal", {"include_traversal": True}, ValueError),
                ("symlink", {"include_symlink": True}, ValueError),
                ("missing", {"omit_binary": True}, FileNotFoundError),
                ("dup", {"include_duplicate_binary": True}, ValueError),
            ):
                bad = root / f"uv-mac-{label}.tar.gz"
                self._make_uv_mac_tar(bad, **kwargs)
                with self.assertRaises(exc):
                    pb.extract_uv_archive(bad, root / f"t-{label}", asset=mac_asset)

            win_zip = root / "uv-win.zip"
            self._make_uv_win_zip(win_zip, include_uvx_and_uvw=True, nested=False)
            win_out = root / "win-out"
            uv_exe = pb.extract_uv_archive(win_zip, win_out, asset=win_asset)
            self.assertEqual(uv_exe, win_out / "uv" / "bin" / "uv.exe")
            self.assertEqual(sorted(p.name for p in (win_out / "uv" / "bin").iterdir()), ["uv.exe"])

            for label, kwargs, exc in (
                ("traversal", {"include_traversal": True}, ValueError),
                ("symlink", {"include_symlink": True}, ValueError),
                ("missing", {"omit_binary": True}, FileNotFoundError),
            ):
                bad = root / f"uv-win-{label}.zip"
                self._make_uv_win_zip(bad, **kwargs)
                with self.assertRaises(exc):
                    pb.extract_uv_archive(bad, root / f"z-{label}", asset=win_asset)

    def test_uv_licenses_caching_and_launcher_staging(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            bad_lic_out = root / "bad-lic"
            with self.assertRaises(ValueError):
                pb.stage_uv_licenses(
                    out_dir=bad_lic_out,
                    download_fn=lambda _u, d: d.write_bytes(b"wrong-license"),
                )
            self.assertFalse((bad_lic_out / "uv" / "licenses").exists())

            tgz = root / "uv-mac.tar.gz"
            self._make_uv_mac_tar(tgz, include_uvx=True)
            good_sha = pb.sha256_file(tgz)

            lic_payloads = {
                "LICENSE-APACHE": b"apache-2.0-text",
                "LICENSE-MIT": b"mit-text",
            }
            fake_licenses = tuple(
                pb.ExternalLicense(
                    name=name,
                    url=f"https://example.invalid/{name}",
                    sha256=_sha256_bytes(data),
                )
                for name, data in lic_payloads.items()
            )
            launcher_src = root / "bricks-python"
            launcher_src.write_bytes(b"macho-launcher-v1")

            orig = pb.COMPONENTS["uv"]
            patched = pb.ComponentSpec(
                **{
                    **orig.__dict__,
                    "external_licenses": fake_licenses,
                    "assets": {
                        **orig.assets,
                        "macos-arm64": pb.PlatformAsset(
                            platform="macos-arm64",
                            filename="test-uv.tar.gz",
                            sha256=good_sha,
                            archive_type="tar.gz",
                            binary_name="uv",
                            launcher_binary_name="bricks-python",
                        ),
                    },
                }
            )
            calls: list[str] = []

            def fake_dl(url: str, dest: pathlib.Path) -> None:
                calls.append(url)
                if url.endswith(".tar.gz"):
                    dest.write_bytes(tgz.read_bytes())
                    return
                for name, payload in lic_payloads.items():
                    if url.endswith(f"/{name}"):
                        dest.write_bytes(payload)
                        return
                raise AssertionError(f"Unexpected download URL: {url}")

            out_dir = root / "staged"
            with self._with_patched_spec("uv", patched):
                # Require launcher without providing one fails loudly.
                with self.assertRaises(FileNotFoundError):
                    pb.stage_uv(
                        platform_name="macos-arm64",
                        out_dir=out_dir,
                        require_launcher=True,
                        download_fn=fake_dl,
                    )
                self.assertEqual(len(calls), 3)

                # Cached uv + licenses prevent re-downloading; launcher staged cleanly.
                pb.stage_uv(
                    platform_name="macos-arm64",
                    out_dir=out_dir,
                    launcher_bin=launcher_src,
                    require_launcher=True,
                    download_fn=fake_dl,
                )
                self.assertEqual(len(calls), 3)
                launcher_dest = out_dir / "python-launcher" / "bin" / "bricks-python"
                self.assertEqual(launcher_dest.read_bytes(), b"macho-launcher-v1")
                if os.name == "posix":
                    self.assertEqual(stat.S_IMODE(launcher_dest.stat().st_mode), 0o755)

                # Tampering with a license invalidates the cache.
                (out_dir / "uv" / "licenses" / "LICENSE-MIT").write_bytes(b"corrupted")
                pb.stage_uv(
                    platform_name="macos-arm64",
                    out_dir=out_dir,
                    require_launcher=True,
                    download_fn=fake_dl,
                )
                self.assertEqual(len(calls), 6)

                # Updating launcher refreshes copy without re-downloading uv.
                launcher_src.write_bytes(b"macho-launcher-v2")
                pb.stage_uv(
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
                    pb.stage_uv(
                        platform_name="macos-arm64",
                        out_dir=out_dir,
                        require_launcher=True,
                        download_fn=fake_dl,
                    )
                extra.unlink()

            bad_spec = pb.ComponentSpec(
                **{
                    **patched.__dict__,
                    "assets": {
                        **patched.assets,
                        "macos-arm64": pb.PlatformAsset(
                            platform="macos-arm64",
                            filename="test-uv.tar.gz",
                            sha256="0" * 64,
                            archive_type="tar.gz",
                            binary_name="uv",
                            launcher_binary_name="bricks-python",
                        ),
                    },
                }
            )
            with self._with_patched_spec("uv", bad_spec):
                with self.assertRaises(ValueError):
                    pb.stage_uv(
                        platform_name="macos-arm64",
                        out_dir=root / "uv-bad-sha",
                        download_fn=fake_dl,
                    )

    # ------------------------------------------------------------------
    # Config merging, directory resolution, and CLI orchestration
    # ------------------------------------------------------------------

    def test_tauri_config_merging_and_validation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            staged = {
                name: root / name for name in pb.COMPONENT_ORDER
            }
            uv_launcher = staged["uv"] / "python-launcher" / "bin" / "bricks-python"
            uv_launcher.parent.mkdir(parents=True)
            uv_launcher.write_bytes(b"launcher")
            uv_launcher.chmod(0o755)

            base = {"bundle": {"resources": {"/existing/file": "existing/file"}}}
            base_path = root / "base.json"
            base_path.write_text(json.dumps(base), encoding="utf-8")

            loaded = pb.load_base_config(base_path)
            overlay = pb.build_tauri_config(
                platform_name="macos-arm64",
                staged_dirs=staged,
                base_config=loaded,
                app_version="2026.12.31",
                create_updater_artifacts=True,
                require_launcher=True,
            )
            self.assertEqual(overlay["version"], "2026.12.31")
            self.assertIs(overlay["bundle"]["createUpdaterArtifacts"], True)
            resources = overlay["bundle"]["resources"]
            self.assertEqual(resources["/existing/file"], "existing/file")
            self.assertEqual(
                resources[str((staged["cua-driver"] / "CuaDriver.app").resolve())],
                "CuaDriver.app",
            )
            self.assertEqual(
                resources[str((staged["ripgrep"] / "bin" / "rg").resolve())],
                "ripgrep/bin/rg",
            )
            for lic in pb.RIPGREP_LICENSES:
                self.assertEqual(
                    resources[str((staged["ripgrep"] / "licenses" / lic).resolve())],
                    f"ripgrep/licenses/{lic}",
                )
            self.assertEqual(
                resources[str((staged["agent-browser"] / "agent-browser").resolve())],
                "agent-browser/agent-browser",
            )
            self.assertEqual(
                resources[str((staged["uv"] / "uv" / "bin" / "uv").resolve())],
                "uv/bin/uv",
            )
            self.assertEqual(
                resources[str(uv_launcher.resolve())],
                "python-launcher/bin/bricks-python",
            )
            # Base dict not mutated.
            self.assertEqual(len(loaded["bundle"]["resources"]), 1)

            # Without launcher omits python-launcher cleanly; require_launcher raises.
            no_launcher_dir = root / "uv-no-launcher"
            win_overlay = pb.build_tauri_config(
                platform_name="windows-x64",
                staged_dirs={"uv": no_launcher_dir},
                app_version="2026.12.31",
                create_updater_artifacts=False,
            )
            self.assertIs(win_overlay["bundle"]["createUpdaterArtifacts"], False)
            self.assertFalse(
                any("python-launcher" in v for v in win_overlay["bundle"]["resources"].values())
            )
            with self.assertRaises(FileNotFoundError):
                pb.build_tauri_config(
                    platform_name="windows-x64",
                    staged_dirs={"uv": no_launcher_dir},
                    require_launcher=True,
                )

            with self.assertRaises(FileNotFoundError):
                pb.load_base_config(root / "missing.json")
            with self.assertRaises(ValueError):
                pb.merge_tauri_config(resources={}, base_config={"bundle": []})
            with self.assertRaises(ValueError):
                pb.merge_tauri_config(resources={}, base_config={"bundle": {"resources": []}})

    def test_directory_resolution_and_cli_options(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            desktop_root = root / "desktop"
            bundle_dir = root / "bundle"
            explicit = root / "custom"

            self.assertEqual(
                pb.resolve_component_dir("ripgrep", "macos-arm64", desktop_root=desktop_root),
                desktop_root / ".ripgrep" / "macos-arm64",
            )
            self.assertEqual(
                pb.resolve_component_dir(
                    "uv", "windows-x64", desktop_root=desktop_root, bundle_dir=bundle_dir
                ),
                bundle_dir / "uv",
            )
            self.assertEqual(
                pb.resolve_component_dir(
                    "agent-browser",
                    "macos-arm64",
                    desktop_root=desktop_root,
                    bundle_dir=bundle_dir,
                    out_dir=explicit,
                ),
                explicit,
            )
            with self.assertRaises(ValueError):
                pb.prepare_bundle(
                    platform_name="macos-arm64",
                    components=("ripgrep", "uv"),
                    out_dir=explicit,
                )
            with self.assertRaises(SystemExit):
                pb.main(["--out-dir", str(explicit)])

            # End-to-end CLI with --only agent-browser --out-dir.
            payload = b"cli-ab-payload"
            orig_ab = pb.COMPONENTS["agent-browser"]
            patched_ab = pb.ComponentSpec(
                **{
                    **orig_ab.__dict__,
                    "assets": {
                        **orig_ab.assets,
                        "windows-x64": pb.PlatformAsset(
                            platform="windows-x64",
                            filename="agent-browser-win32-x64.exe",
                            sha256=_sha256_bytes(payload),
                            archive_type="raw",
                            staged_name="agent-browser.exe",
                        ),
                    },
                }
            )
            cfg_out = root / "out-overlay.json"
            with (
                self._with_patched_spec("agent-browser", patched_ab),
                mock.patch.object(
                    pb, "download_file", side_effect=lambda _u, d: d.write_bytes(payload)
                ),
            ):
                rc = pb.main(
                    [
                        "--platform",
                        "windows-x64",
                        "--only",
                        "agent-browser",
                        "--out-dir",
                        str(explicit),
                        "--tauri-config-out",
                        str(cfg_out),
                        "--app-version",
                        "2026.12.31",
                        "--create-updater-artifacts",
                        "false",
                    ]
                )
            self.assertEqual(rc, 0)
            written = json.loads(cfg_out.read_text(encoding="utf-8"))
            self.assertEqual(written["version"], "2026.12.31")
            self.assertIs(written["bundle"]["createUpdaterArtifacts"], False)
            self.assertEqual(
                written["bundle"]["resources"],
                {
                    str((explicit / "agent-browser.exe").resolve()): "agent-browser/agent-browser.exe"
                },
            )


if __name__ == "__main__":
    unittest.main()
