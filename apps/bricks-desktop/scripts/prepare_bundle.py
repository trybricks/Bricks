#!/usr/bin/env python3
"""Download, verify, and stage external desktop bundle dependencies for Bricks."""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import os
import pathlib
import platform
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from dataclasses import dataclass
from typing import Callable, Mapping

SUPPORTED_PLATFORMS: tuple[str, ...] = ("macos-arm64", "windows-x64")
DownloadFn = Callable[[str, pathlib.Path], None]


@dataclass(frozen=True)
class PlatformAsset:
    platform: str
    filename: str
    sha256: str
    archive_type: str  # "tar.gz" | "zip" | "raw"
    binary_name: str = ""
    staged_name: str = ""
    launcher_binary_name: str = ""


@dataclass(frozen=True)
class ExternalLicense:
    name: str
    url: str
    sha256: str


@dataclass(frozen=True)
class ComponentSpec:
    name: str
    version: str
    base_url: str
    stamp_filename: str
    default_dir_name: str
    assets: Mapping[str, PlatformAsset]
    tag: str = ""
    archive_licenses: tuple[str, ...] = ()
    external_licenses: tuple[ExternalLicense, ...] = ()
    windows_binaries: tuple[str, ...] = ()


CUA_DRIVER_VERSION = "0.86.0"
CUA_DRIVER_TAG = f"cua-driver-rs-v{CUA_DRIVER_VERSION}"
CUA_WINDOWS_BINARIES: tuple[str, ...] = (
    "cua-driver.exe",
    "cua-cursor-theme.exe",
    "cua-driver-uia.exe",
)

RIPGREP_VERSION = "16.0.0"
RIPGREP_LICENSES: tuple[str, ...] = (
    "COPYING",
    "LICENSE-MIT",
    "UNLICENSE",
)

AGENT_BROWSER_VERSION = "0.45.1"
AGENT_BROWSER_TAG = f"v{AGENT_BROWSER_VERSION}"

UV_VERSION = "0.14.0"
UV_LICENSE_BASE_URL = f"https://raw.githubusercontent.com/astral-sh/uv/{UV_VERSION}"
# Official uv 0.14.0 release archives do not bundle license files, so fetch
# both upstream notices from the pinned tag and verify their exact SHA-256s.
UV_EXTERNAL_LICENSES: tuple[ExternalLicense, ...] = (
    ExternalLicense(
        name="LICENSE-APACHE",
        url=f"{UV_LICENSE_BASE_URL}/LICENSE-APACHE",
        sha256="c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4",
    ),
    ExternalLicense(
        name="LICENSE-MIT",
        url=f"{UV_LICENSE_BASE_URL}/LICENSE-MIT",
        sha256="1cc45f0d9906624c92d834f7890c75f1f6fc6e5216743a8a26cb089dd0ca72b3",
    ),
)

COMPONENTS: dict[str, ComponentSpec] = {
    "cua-driver": ComponentSpec(
        name="cua-driver",
        version=CUA_DRIVER_VERSION,
        tag=CUA_DRIVER_TAG,
        base_url=f"https://github.com/trycua/cua/releases/download/{CUA_DRIVER_TAG}",
        stamp_filename=".cua-driver-stamp.json",
        default_dir_name=".cua-driver",
        windows_binaries=CUA_WINDOWS_BINARIES,
        assets={
            "macos-arm64": PlatformAsset(
                platform="macos-arm64",
                filename=f"cua-driver-rs-{CUA_DRIVER_VERSION}-darwin-arm64.tar.gz",
                sha256="52e706ac4cc943f4b9cedd03f4818919c7005c4428d021cb7f343cc7d3ee6453",
                archive_type="tar.gz",
            ),
            "windows-x64": PlatformAsset(
                platform="windows-x64",
                filename=f"cua-driver-rs-{CUA_DRIVER_VERSION}-windows-x86_64-binary.zip",
                sha256="f40bbc4763a54d5d490e80fd62fd775010c531621efe3be107e04d03a79a17cd",
                archive_type="zip",
            ),
        },
    ),
    "ripgrep": ComponentSpec(
        name="ripgrep",
        version=RIPGREP_VERSION,
        base_url=f"https://github.com/BurntSushi/ripgrep/releases/download/{RIPGREP_VERSION}",
        stamp_filename=".ripgrep-stamp.json",
        default_dir_name=".ripgrep",
        archive_licenses=RIPGREP_LICENSES,
        assets={
            "macos-arm64": PlatformAsset(
                platform="macos-arm64",
                filename=f"ripgrep-{RIPGREP_VERSION}-aarch64-apple-darwin.tar.gz",
                sha256="5a145656d5067144001bfce6648767fd3254599aa736f1ffdb7fb907760b8ca1",
                archive_type="tar.gz",
                binary_name="rg",
            ),
            "windows-x64": PlatformAsset(
                platform="windows-x64",
                filename=f"ripgrep-{RIPGREP_VERSION}-x86_64-pc-windows-msvc.zip",
                sha256="f418ae83e63046a94a7b5f3a44bf3a169f66e689164856ecee02547131c73931",
                archive_type="zip",
                binary_name="rg.exe",
            ),
        },
    ),
    "agent-browser": ComponentSpec(
        name="agent-browser",
        version=AGENT_BROWSER_VERSION,
        tag=AGENT_BROWSER_TAG,
        base_url=f"https://github.com/vercel-labs/agent-browser/releases/download/{AGENT_BROWSER_TAG}",
        stamp_filename=".agent-browser-stamp.json",
        default_dir_name=".agent-browser",
        assets={
            "macos-arm64": PlatformAsset(
                platform="macos-arm64",
                filename="agent-browser-darwin-arm64",
                sha256="2d066f18d715ef7e89eb5bd4026cd2a266e9532c9e1dcd07fe018bdf87183fc7",
                archive_type="raw",
                staged_name="agent-browser",
            ),
            "windows-x64": PlatformAsset(
                platform="windows-x64",
                filename="agent-browser-win32-x64.exe",
                sha256="a90d64f8b010b0fcba570b4835ccbf8e5b6ca3b0ac9bc325ecb03fa96b19fa29",
                archive_type="raw",
                staged_name="agent-browser.exe",
            ),
        },
    ),
    "uv": ComponentSpec(
        name="uv",
        version=UV_VERSION,
        base_url=f"https://github.com/astral-sh/uv/releases/download/{UV_VERSION}",
        stamp_filename=".uv-stamp.json",
        default_dir_name=".uv",
        external_licenses=UV_EXTERNAL_LICENSES,
        assets={
            "macos-arm64": PlatformAsset(
                platform="macos-arm64",
                filename="uv-aarch64-apple-darwin.tar.gz",
                sha256="9f29a3f22aff771cb5695eb5e3f77e359177e6d09ea0278b0aa3928ec6b63fb1",
                archive_type="tar.gz",
                binary_name="uv",
                launcher_binary_name="bricks-python",
            ),
            "windows-x64": PlatformAsset(
                platform="windows-x64",
                filename="uv-x86_64-pc-windows-msvc.zip",
                sha256="4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f",
                archive_type="zip",
                binary_name="uv.exe",
                launcher_binary_name="bricks-python.exe",
            ),
        },
    ),
}

COMPONENT_ORDER: tuple[str, ...] = ("cua-driver", "ripgrep", "agent-browser", "uv")


# ---------------------------------------------------------------------------
# Shared utilities
# ---------------------------------------------------------------------------


def detect_platform() -> str:
    sys_name = sys.platform
    machine = platform.machine().lower()
    if sys_name == "darwin" and machine in ("arm64", "aarch64"):
        return "macos-arm64"
    if sys_name == "win32" and machine in ("amd64", "x86_64"):
        return "windows-x64"
    raise RuntimeError(f"Unsupported host platform for Bricks bundling: {sys_name}/{machine}")


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_sha256(path: pathlib.Path, expected_sha256: str) -> None:
    actual = sha256_file(path)
    if actual.lower() != expected_sha256.lower():
        raise ValueError(
            f"SHA-256 mismatch for {path.name}: expected {expected_sha256}, got {actual}"
        )


def download_file(url: str, dest: pathlib.Path) -> None:
    req = urllib.request.Request(url, headers={"User-Agent": "bricks-desktop-build"})
    with urllib.request.urlopen(req, timeout=120) as resp, dest.open("wb") as out:
        shutil.copyfileobj(resp, out)


def validate_archive_member_path(raw_name: str, *, allow_backslash: bool) -> tuple[str, ...]:
    if not raw_name or raw_name.startswith(("/", "\\")):
        raise ValueError(f"Unsafe archive member path: {raw_name}")
    if not allow_backslash and "\\" in raw_name:
        raise ValueError(f"Unsafe archive member path: {raw_name}")
    normalized = raw_name.replace("\\", "/") if allow_backslash else raw_name
    parts = tuple(part for part in normalized.split("/") if part)
    if not parts or any(part in ("", ".", "..") for part in parts):
        raise ValueError(f"Unsafe archive member path: {raw_name}")
    if ":" in parts[0]:
        raise ValueError(f"Unsafe archive member path: {raw_name}")
    return parts


def replace_directory(src: pathlib.Path, dest: pathlib.Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists():
        shutil.rmtree(dest)
    src.rename(dest)


def set_file_mode(path: pathlib.Path, *, executable: bool, platform_name: str) -> None:
    if executable and platform_name == "macos-arm64":
        os.chmod(path, 0o755)
    else:
        os.chmod(path, 0o644)


def verify_macos_codesign(bundle_or_bin: pathlib.Path) -> None:
    if sys.platform != "darwin":
        return
    subprocess.run(
        ["codesign", "--verify", "--strict", str(bundle_or_bin)],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def _read_stamp(path: pathlib.Path) -> dict[str, object] | None:
    if not path.is_file():
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    return data if isinstance(data, dict) else None


def _write_stamp(path: pathlib.Path, data: Mapping[str, object]) -> None:
    path.write_text(json.dumps(dict(data), indent=2) + "\n", encoding="utf-8")


def _reset_dir(path: pathlib.Path) -> pathlib.Path:
    if path.exists():
        shutil.rmtree(path)
    path.mkdir(parents=True, exist_ok=True)
    return path


def _iter_safe_archive_files(
    archive_path: pathlib.Path,
    *,
    archive_type: str,
    label: str,
):
    """Yield (member_name, parts, open_stream_fn) for validated regular files."""
    if archive_type == "tar.gz":
        with tarfile.open(archive_path, "r:gz") as tar:
            for member in tar.getmembers():
                if member.issym() or member.islnk():
                    raise ValueError(f"Unexpected link in {label} archive: {member.name}")
                raw = member.name.removeprefix("./")
                if raw in ("", "."):
                    continue
                parts = validate_archive_member_path(raw, allow_backslash=False)
                if member.isdir():
                    continue
                if not member.isfile():
                    raise ValueError(
                        f"Unexpected archive entry type in {label} archive: {member.name}"
                    )

                def _open_tar(m=member, t=tar):
                    src = t.extractfile(m)
                    if src is None:
                        raise ValueError(f"Could not read archive member: {m.name}")
                    return src

                yield member.name, parts, _open_tar
    elif archive_type == "zip":
        with zipfile.ZipFile(archive_path, "r") as zf:
            for info in zf.infolist():
                if stat.S_ISLNK(info.external_attr >> 16):
                    raise ValueError(f"Unexpected symlink in {label} archive: {info.filename}")
                if info.is_dir():
                    continue
                parts = validate_archive_member_path(info.filename, allow_backslash=True)

                def _open_zip(i=info, z=zf):
                    return z.open(i, "r")

                yield info.filename, parts, _open_zip
    else:
        raise ValueError(f"Unsupported archive type for {label}: {archive_type}")


def _extract_selected_files(
    archive_path: pathlib.Path,
    *,
    archive_type: str,
    label: str,
    wanted: set[str],
    dest_for_name: Callable[[str], pathlib.Path],
    max_depth: int | None = 2,
    reject_duplicates: bool = False,
) -> set[str]:
    extracted: set[str] = set()
    for raw_name, parts, open_stream in _iter_safe_archive_files(
        archive_path, archive_type=archive_type, label=label
    ):
        if max_depth is not None and len(parts) > max_depth:
            continue
        name = parts[-1]
        if name not in wanted:
            continue
        if reject_duplicates and name in extracted:
            raise ValueError(f"Duplicate {name} entry in {label} archive: {raw_name}")
        dest = dest_for_name(name)
        dest.parent.mkdir(parents=True, exist_ok=True)
        with open_stream() as src, dest.open("wb") as out:
            shutil.copyfileobj(src, out)
        extracted.add(name)
    return extracted


def _parse_bool(raw: str | None) -> bool | None:
    if raw is None:
        return None
    lowered = raw.strip().lower()
    if lowered == "true":
        return True
    if lowered == "false":
        return False
    raise argparse.ArgumentTypeError(f"Expected true or false, got: {raw}")


def load_base_config(path: pathlib.Path) -> dict[str, object]:
    if not path.is_file():
        raise FileNotFoundError(f"Base Tauri config to merge does not exist: {path}")
    loaded = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(loaded, dict):
        raise ValueError(f"Expected JSON object in base Tauri config: {path}")
    return loaded


def merge_tauri_config(
    *,
    resources: Mapping[str, str],
    base_config: Mapping[str, object] | None = None,
    app_version: str | None = None,
    create_updater_artifacts: bool | None = None,
) -> dict[str, object]:
    config: dict[str, object] = copy.deepcopy(dict(base_config)) if base_config is not None else {}
    existing_bundle = config.get("bundle")
    if existing_bundle is None:
        bundle: dict[str, object] = {}
    elif isinstance(existing_bundle, dict):
        bundle = existing_bundle
    else:
        raise ValueError("Expected 'bundle' in base Tauri config to be a JSON object")

    existing_resources = bundle.get("resources")
    if existing_resources is None:
        merged_resources = dict(resources)
    elif isinstance(existing_resources, dict):
        merged_resources = {**existing_resources, **resources}
    else:
        raise ValueError("Cannot merge bundle resources into non-object bundle.resources")

    bundle["resources"] = merged_resources
    if create_updater_artifacts is not None:
        bundle["createUpdaterArtifacts"] = create_updater_artifacts

    config["bundle"] = bundle
    if app_version:
        config["version"] = app_version
    return config


def _get_asset(spec: ComponentSpec, platform_name: str) -> PlatformAsset:
    if platform_name not in spec.assets:
        raise ValueError(f"Unsupported platform for {spec.name}: {platform_name}")
    return spec.assets[platform_name]


# ---------------------------------------------------------------------------
# Cua Driver
# ---------------------------------------------------------------------------


def extract_cua_macos_bundle(archive_path: pathlib.Path, out_dir: pathlib.Path) -> pathlib.Path:
    out_dir.mkdir(parents=True, exist_ok=True)
    bundle_dir = out_dir / "CuaDriver.app"
    staging_dir = _reset_dir(out_dir / ".staging-CuaDriver.app")

    found = False
    try:
        with tarfile.open(archive_path, "r:gz") as tar:
            for member in tar.getmembers():
                raw = member.name.removeprefix("./")
                if raw in ("", "."):
                    continue
                parts = raw.split("/")
                if "CuaDriver.app" not in parts:
                    continue
                all_parts = validate_archive_member_path(raw, allow_backslash=False)
                idx = all_parts.index("CuaDriver.app")
                rel_parts = all_parts[idx + 1 :]
                if not rel_parts:
                    found = True
                    continue
                if member.issym() or member.islnk():
                    raise ValueError(f"Unexpected link in CuaDriver.app archive: {member.name}")
                dest = staging_dir.joinpath(*rel_parts)
                if member.isdir():
                    dest.mkdir(parents=True, exist_ok=True)
                    found = True
                elif member.isfile():
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    src = tar.extractfile(member)
                    if src is None:
                        raise ValueError(f"Could not read archive member: {member.name}")
                    with src, dest.open("wb") as out:
                        shutil.copyfileobj(src, out)
                    os.chmod(dest, member.mode & 0o777)
                    found = True
                else:
                    raise ValueError(
                        f"Unexpected archive entry type in CuaDriver.app archive: {member.name}"
                    )
    except Exception:
        shutil.rmtree(staging_dir, ignore_errors=True)
        raise

    exe = staging_dir / "Contents" / "MacOS" / "cua-driver"
    if not found or not exe.is_file():
        shutil.rmtree(staging_dir, ignore_errors=True)
        raise FileNotFoundError(f"CuaDriver.app executable missing after extracting {archive_path}")

    replace_directory(staging_dir, bundle_dir)
    return bundle_dir


def extract_cua_windows_binaries(
    archive_path: pathlib.Path,
    out_dir: pathlib.Path,
    *,
    binaries: tuple[str, ...] = CUA_WINDOWS_BINARIES,
) -> list[pathlib.Path]:
    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = _reset_dir(out_dir / ".staging-cua-windows")
    wanted = set(binaries)
    try:
        extracted = _extract_selected_files(
            archive_path,
            archive_type="zip",
            label="cua-driver",
            wanted=wanted,
            dest_for_name=lambda name: staging_dir / name,
            max_depth=None,
            reject_duplicates=False,
        )
        missing = [name for name in binaries if name not in extracted]
        if missing:
            raise FileNotFoundError(
                f"Missing expected Windows Cua Driver binaries in {archive_path.name}: "
                f"{', '.join(missing)}"
            )
        results: list[pathlib.Path] = []
        for name in binaries:
            dest = out_dir / name
            os.replace(staging_dir / name, dest)
            results.append(dest)
        return results
    finally:
        shutil.rmtree(staging_dir, ignore_errors=True)


def _cua_stamp(spec: ComponentSpec, asset: PlatformAsset) -> dict[str, object]:
    return {
        "version": spec.version,
        "tag": spec.tag,
        "platform": asset.platform,
        "sha256": asset.sha256,
    }


def _is_cua_cached(spec: ComponentSpec, asset: PlatformAsset, out_dir: pathlib.Path) -> bool:
    stamp = _read_stamp(out_dir / spec.stamp_filename)
    if stamp is None:
        return False
    if (
        stamp.get("version") != spec.version
        or stamp.get("platform") != asset.platform
        or stamp.get("sha256") != asset.sha256
    ):
        return False
    if asset.platform == "macos-arm64":
        bundle_dir = out_dir / "CuaDriver.app"
        if not (bundle_dir / "Contents" / "MacOS" / "cua-driver").is_file():
            return False
        try:
            verify_macos_codesign(bundle_dir)
        except subprocess.CalledProcessError:
            return False
        return True
    return all((out_dir / name).is_file() for name in spec.windows_binaries)


def stage_cua_driver(
    *,
    platform_name: str,
    out_dir: pathlib.Path,
    download_fn: DownloadFn | None = None,
    verify_signature: bool = True,
) -> pathlib.Path:
    dl = download_fn or download_file
    spec = COMPONENTS["cua-driver"]
    asset = _get_asset(spec, platform_name)
    out_dir.mkdir(parents=True, exist_ok=True)
    if _is_cua_cached(spec, asset, out_dir):
        return out_dir

    url = f"{spec.base_url}/{asset.filename}"
    with tempfile.TemporaryDirectory() as tmp:
        archive_path = pathlib.Path(tmp) / asset.filename
        dl(url, archive_path)
        verify_sha256(archive_path, asset.sha256)
        if asset.platform == "macos-arm64":
            bundle_dir = extract_cua_macos_bundle(archive_path, out_dir)
            if verify_signature:
                verify_macos_codesign(bundle_dir)
        else:
            extract_cua_windows_binaries(
                archive_path, out_dir, binaries=spec.windows_binaries
            )

    _write_stamp(out_dir / spec.stamp_filename, _cua_stamp(spec, asset))
    return out_dir


# ---------------------------------------------------------------------------
# ripgrep
# ---------------------------------------------------------------------------


def extract_ripgrep_archive(
    archive_path: pathlib.Path,
    out_dir: pathlib.Path,
    *,
    asset: PlatformAsset,
    licenses: tuple[str, ...] = RIPGREP_LICENSES,
) -> pathlib.Path:
    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = _reset_dir(out_dir / ".staging-ripgrep")
    (staging_dir / "bin").mkdir(parents=True, exist_ok=True)
    (staging_dir / "licenses").mkdir(parents=True, exist_ok=True)
    wanted = {asset.binary_name, *licenses}

    try:
        extracted = _extract_selected_files(
            archive_path,
            archive_type=asset.archive_type,
            label="ripgrep",
            wanted=wanted,
            dest_for_name=lambda name: (
                staging_dir / "bin" / name
                if name == asset.binary_name
                else staging_dir / "licenses" / name
            ),
            max_depth=2,
            reject_duplicates=False,
        )
        missing = sorted(wanted - extracted)
        if missing:
            raise FileNotFoundError(
                f"Missing expected ripgrep files in archive: {', '.join(missing)}"
            )

        bin_dest = staging_dir / "bin" / asset.binary_name
        if not bin_dest.is_file():
            raise FileNotFoundError(f"ripgrep binary missing after extraction: {bin_dest}")
        set_file_mode(bin_dest, executable=True, platform_name=asset.platform)

        for license_name in licenses:
            lic_dest = staging_dir / "licenses" / license_name
            if not lic_dest.is_file():
                raise FileNotFoundError(
                    f"ripgrep license notice missing after extraction: {lic_dest}"
                )
            set_file_mode(lic_dest, executable=False, platform_name=asset.platform)

        for folder in ("bin", "licenses"):
            replace_directory(staging_dir / folder, out_dir / folder)
    finally:
        shutil.rmtree(staging_dir, ignore_errors=True)

    return out_dir / "bin" / asset.binary_name


def _is_ripgrep_cached(spec: ComponentSpec, asset: PlatformAsset, out_dir: pathlib.Path) -> bool:
    stamp = _read_stamp(out_dir / spec.stamp_filename)
    if stamp is None:
        return False
    if (
        stamp.get("version") != spec.version
        or stamp.get("platform") != asset.platform
        or stamp.get("sha256") != asset.sha256
    ):
        return False
    bin_path = out_dir / "bin" / asset.binary_name
    if not bin_path.is_file():
        return False
    if asset.platform == "macos-arm64" and not os.access(bin_path, os.X_OK):
        return False
    return all((out_dir / "licenses" / name).is_file() for name in spec.archive_licenses)


def stage_ripgrep(
    *,
    platform_name: str,
    out_dir: pathlib.Path,
    download_fn: DownloadFn | None = None,
) -> pathlib.Path:
    dl = download_fn or download_file
    spec = COMPONENTS["ripgrep"]
    asset = _get_asset(spec, platform_name)
    out_dir.mkdir(parents=True, exist_ok=True)
    if _is_ripgrep_cached(spec, asset, out_dir):
        return out_dir

    url = f"{spec.base_url}/{asset.filename}"
    with tempfile.TemporaryDirectory() as tmp:
        archive_path = pathlib.Path(tmp) / asset.filename
        dl(url, archive_path)
        verify_sha256(archive_path, asset.sha256)
        extract_ripgrep_archive(
            archive_path, out_dir, asset=asset, licenses=spec.archive_licenses
        )

    _write_stamp(
        out_dir / spec.stamp_filename,
        {
            "version": spec.version,
            "platform": asset.platform,
            "sha256": asset.sha256,
        },
    )
    return out_dir


# ---------------------------------------------------------------------------
# agent-browser
# ---------------------------------------------------------------------------


def _agent_browser_stamp(spec: ComponentSpec, asset: PlatformAsset) -> dict[str, object]:
    return {
        "version": spec.version,
        "tag": spec.tag,
        "platform": asset.platform,
        "sha256": asset.sha256,
    }


def _is_agent_browser_cached(
    spec: ComponentSpec, asset: PlatformAsset, out_dir: pathlib.Path
) -> bool:
    binary_path = out_dir / asset.staged_name
    if not binary_path.is_file():
        return False
    if asset.platform == "macos-arm64" and not os.access(binary_path, os.X_OK):
        return False
    stamp = _read_stamp(out_dir / spec.stamp_filename)
    return stamp == _agent_browser_stamp(spec, asset)


def stage_agent_browser(
    *,
    platform_name: str,
    out_dir: pathlib.Path,
    download_fn: DownloadFn | None = None,
) -> pathlib.Path:
    dl = download_fn or download_file
    spec = COMPONENTS["agent-browser"]
    asset = _get_asset(spec, platform_name)
    out_dir.mkdir(parents=True, exist_ok=True)
    staged_binary = out_dir / asset.staged_name
    if _is_agent_browser_cached(spec, asset, out_dir):
        return staged_binary

    url = f"{spec.base_url}/{asset.filename}"
    with tempfile.TemporaryDirectory(prefix="agent-browser-stage-", dir=out_dir) as tmp:
        tmp_path = pathlib.Path(tmp)
        downloaded = tmp_path / asset.filename
        dl(url, downloaded)
        verify_sha256(downloaded, asset.sha256)
        staged_tmp = tmp_path / asset.staged_name
        shutil.move(str(downloaded), str(staged_tmp))
        set_file_mode(staged_tmp, executable=True, platform_name=asset.platform)
        os.replace(staged_tmp, staged_binary)
        _write_stamp(out_dir / spec.stamp_filename, _agent_browser_stamp(spec, asset))

    return staged_binary


# ---------------------------------------------------------------------------
# uv + bricks-python launcher
# ---------------------------------------------------------------------------


def extract_uv_archive(
    archive_path: pathlib.Path,
    out_dir: pathlib.Path,
    *,
    asset: PlatformAsset,
) -> pathlib.Path:
    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = _reset_dir(out_dir / ".staging-uv-bin")
    try:
        # Extract ONLY uv (never uvx, uvw, or other helper binaries).
        extracted = _extract_selected_files(
            archive_path,
            archive_type=asset.archive_type,
            label="uv",
            wanted={asset.binary_name},
            dest_for_name=lambda name: staging_dir / name,
            max_depth=2,
            reject_duplicates=True,
        )
        if asset.binary_name not in extracted:
            raise FileNotFoundError(
                f"Missing expected uv binary in archive: {asset.binary_name}"
            )
        staged_bin = staging_dir / asset.binary_name
        if not staged_bin.is_file():
            raise FileNotFoundError(f"uv binary missing after extraction: {staged_bin}")
        entries = sorted(p.name for p in staging_dir.iterdir())
        if entries != [asset.binary_name]:
            raise ValueError(f"Unexpected files in staged uv/bin directory: {entries!r}")
        set_file_mode(staged_bin, executable=True, platform_name=asset.platform)
        target_bin_dir = out_dir / "uv" / "bin"
        replace_directory(staging_dir, target_bin_dir)
        return target_bin_dir / asset.binary_name
    finally:
        shutil.rmtree(staging_dir, ignore_errors=True)


def stage_uv_licenses(
    *,
    out_dir: pathlib.Path,
    licenses: tuple[ExternalLicense, ...] | None = None,
    download_fn: DownloadFn | None = None,
) -> list[pathlib.Path]:
    dl = download_fn or download_file
    spec_licenses = licenses if licenses is not None else COMPONENTS["uv"].external_licenses
    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = _reset_dir(out_dir / ".staging-uv-licenses")
    try:
        for lic in spec_licenses:
            dest = staging_dir / lic.name
            dl(lic.url, dest)
            verify_sha256(dest, lic.sha256)
            set_file_mode(dest, executable=False, platform_name="macos-arm64")
        target_dir = out_dir / "uv" / "licenses"
        replace_directory(staging_dir, target_dir)
        return [target_dir / lic.name for lic in spec_licenses]
    finally:
        shutil.rmtree(staging_dir, ignore_errors=True)


def stage_python_launcher(
    *,
    platform_name: str,
    out_dir: pathlib.Path,
    launcher_bin: pathlib.Path,
) -> pathlib.Path:
    spec = COMPONENTS["uv"]
    asset = _get_asset(spec, platform_name)
    if not launcher_bin.is_file():
        raise FileNotFoundError(f"bricks-python launcher binary not found: {launcher_bin}")

    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = _reset_dir(out_dir / ".staging-python-launcher-bin")
    try:
        dest = staging_dir / asset.launcher_binary_name
        shutil.copy2(launcher_bin, dest)
        set_file_mode(dest, executable=True, platform_name=asset.platform)
        target_dir = out_dir / "python-launcher" / "bin"
        replace_directory(staging_dir, target_dir)
        return target_dir / asset.launcher_binary_name
    finally:
        shutil.rmtree(staging_dir, ignore_errors=True)


def _uv_stamp(spec: ComponentSpec, asset: PlatformAsset) -> dict[str, object]:
    return {
        "version": spec.version,
        "platform": asset.platform,
        "sha256": asset.sha256,
        "licenses": {lic.name: lic.sha256 for lic in spec.external_licenses},
    }


def _is_uv_cached(spec: ComponentSpec, asset: PlatformAsset, out_dir: pathlib.Path) -> bool:
    stamp = _read_stamp(out_dir / spec.stamp_filename)
    if stamp != _uv_stamp(spec, asset):
        return False
    uv_bin_dir = out_dir / "uv" / "bin"
    uv_bin_path = uv_bin_dir / asset.binary_name
    if not uv_bin_dir.is_dir() or not uv_bin_path.is_file():
        return False
    if sorted(p.name for p in uv_bin_dir.iterdir()) != [asset.binary_name]:
        return False
    if asset.platform == "macos-arm64" and not os.access(uv_bin_path, os.X_OK):
        return False
    licenses_dir = out_dir / "uv" / "licenses"
    if not licenses_dir.is_dir():
        return False
    for lic in spec.external_licenses:
        lic_path = licenses_dir / lic.name
        if not lic_path.is_file():
            return False
        if sha256_file(lic_path).lower() != lic.sha256.lower():
            return False
    return True


def _validate_staged_launcher(asset: PlatformAsset, out_dir: pathlib.Path) -> pathlib.Path | None:
    launcher_dir = out_dir / "python-launcher" / "bin"
    launcher_path = launcher_dir / asset.launcher_binary_name
    if not launcher_dir.is_dir() or not launcher_path.is_file():
        return None
    entries = sorted(p.name for p in launcher_dir.iterdir())
    if entries != [asset.launcher_binary_name]:
        raise ValueError(
            f"Unexpected files in staged python-launcher/bin directory: {entries!r}"
        )
    if asset.platform == "macos-arm64" and not os.access(launcher_path, os.X_OK):
        raise PermissionError(f"Staged launcher binary is not executable: {launcher_path}")
    return launcher_path


def stage_uv(
    *,
    platform_name: str,
    out_dir: pathlib.Path,
    launcher_bin: pathlib.Path | None = None,
    require_launcher: bool = False,
    download_fn: DownloadFn | None = None,
) -> pathlib.Path:
    dl = download_fn or download_file
    spec = COMPONENTS["uv"]
    asset = _get_asset(spec, platform_name)
    out_dir.mkdir(parents=True, exist_ok=True)

    if not _is_uv_cached(spec, asset, out_dir):
        url = f"{spec.base_url}/{asset.filename}"
        with tempfile.TemporaryDirectory() as tmp:
            archive_path = pathlib.Path(tmp) / asset.filename
            dl(url, archive_path)
            verify_sha256(archive_path, asset.sha256)
            extract_uv_archive(archive_path, out_dir, asset=asset)

        stage_uv_licenses(
            out_dir=out_dir,
            licenses=spec.external_licenses,
            download_fn=dl,
        )
        _write_stamp(out_dir / spec.stamp_filename, _uv_stamp(spec, asset))

    if launcher_bin is not None:
        stage_python_launcher(
            platform_name=platform_name,
            out_dir=out_dir,
            launcher_bin=launcher_bin,
        )
    elif require_launcher:
        staged = _validate_staged_launcher(asset, out_dir)
        if staged is None:
            raise FileNotFoundError(
                "Missing bricks-python launcher binary; pass --launcher-bin <path> when using --require-launcher"
            )

    if require_launcher:
        staged = _validate_staged_launcher(asset, out_dir)
        if staged is None:
            raise FileNotFoundError(
                f"Staged bricks-python launcher missing under {out_dir / 'python-launcher' / 'bin'}"
            )

    return out_dir


# ---------------------------------------------------------------------------
# Resource mapping & orchestration
# ---------------------------------------------------------------------------


def component_resources(
    component_name: str,
    platform_name: str,
    out_dir: pathlib.Path,
    *,
    include_launcher: bool = True,
) -> dict[str, str]:
    spec = COMPONENTS[component_name]
    asset = _get_asset(spec, platform_name)
    resolved = out_dir.resolve()

    if component_name == "cua-driver":
        if platform_name == "macos-arm64":
            return {str(resolved / "CuaDriver.app"): "CuaDriver.app"}
        return {str(resolved / name): name for name in spec.windows_binaries}

    if component_name == "ripgrep":
        resources = {
            str(resolved / "bin" / asset.binary_name): f"ripgrep/bin/{asset.binary_name}",
        }
        for license_name in spec.archive_licenses:
            resources[str(resolved / "licenses" / license_name)] = (
                f"ripgrep/licenses/{license_name}"
            )
        return resources

    if component_name == "agent-browser":
        return {
            str(resolved / asset.staged_name): f"agent-browser/{asset.staged_name}",
        }

    if component_name == "uv":
        resources = {
            str(resolved / "uv" / "bin" / asset.binary_name): f"uv/bin/{asset.binary_name}",
        }
        for lic in spec.external_licenses:
            resources[str(resolved / "uv" / "licenses" / lic.name)] = (
                f"uv/licenses/{lic.name}"
            )
        if include_launcher:
            resources[
                str(resolved / "python-launcher" / "bin" / asset.launcher_binary_name)
            ] = f"python-launcher/bin/{asset.launcher_binary_name}"
        return resources

    raise ValueError(f"Unknown component: {component_name}")


def resolve_component_dir(
    component_name: str,
    platform_name: str,
    *,
    desktop_root: pathlib.Path,
    bundle_dir: pathlib.Path | None = None,
    out_dir: pathlib.Path | None = None,
) -> pathlib.Path:
    if out_dir is not None:
        return out_dir
    if bundle_dir is not None:
        return bundle_dir / component_name
    spec = COMPONENTS[component_name]
    return desktop_root / spec.default_dir_name / platform_name


def prepare_bundle(
    *,
    platform_name: str,
    components: tuple[str, ...] = COMPONENT_ORDER,
    desktop_root: pathlib.Path | None = None,
    bundle_dir: pathlib.Path | None = None,
    out_dir: pathlib.Path | None = None,
    launcher_bin: pathlib.Path | None = None,
    require_launcher: bool = False,
    download_fn: DownloadFn | None = None,
    verify_signature: bool = True,
) -> dict[str, pathlib.Path]:
    if not components:
        raise ValueError("At least one component must be selected")
    if out_dir is not None and len(components) != 1:
        raise ValueError("--out-dir can only be used when exactly one component is selected via --only")

    root = desktop_root or pathlib.Path(__file__).resolve().parent.parent
    staged_dirs: dict[str, pathlib.Path] = {}

    for name in components:
        if name not in COMPONENTS:
            raise ValueError(f"Unknown component: {name}")
        target_dir = resolve_component_dir(
            name,
            platform_name,
            desktop_root=root,
            bundle_dir=bundle_dir,
            out_dir=out_dir,
        )
        if name == "cua-driver":
            stage_cua_driver(
                platform_name=platform_name,
                out_dir=target_dir,
                download_fn=download_fn,
                verify_signature=verify_signature,
            )
        elif name == "ripgrep":
            stage_ripgrep(
                platform_name=platform_name,
                out_dir=target_dir,
                download_fn=download_fn,
            )
        elif name == "agent-browser":
            stage_agent_browser(
                platform_name=platform_name,
                out_dir=target_dir,
                download_fn=download_fn,
            )
        elif name == "uv":
            stage_uv(
                platform_name=platform_name,
                out_dir=target_dir,
                launcher_bin=launcher_bin,
                require_launcher=require_launcher,
                download_fn=download_fn,
            )
        staged_dirs[name] = target_dir

    return staged_dirs


def build_tauri_config(
    *,
    platform_name: str,
    staged_dirs: Mapping[str, pathlib.Path],
    base_config: Mapping[str, object] | None = None,
    app_version: str | None = None,
    create_updater_artifacts: bool | None = None,
    require_launcher: bool = False,
) -> dict[str, object]:
    resources: dict[str, str] = {}
    for name in COMPONENT_ORDER:
        if name not in staged_dirs:
            continue
        target_dir = staged_dirs[name]
        include_launcher = True
        if name == "uv":
            asset = _get_asset(COMPONENTS["uv"], platform_name)
            has_launcher = _validate_staged_launcher(asset, target_dir) is not None
            if require_launcher and not has_launcher:
                raise FileNotFoundError(
                    "Missing bricks-python launcher binary for Tauri config overlay"
                )
            include_launcher = has_launcher
        resources.update(
            component_resources(
                name,
                platform_name,
                target_dir,
                include_launcher=include_launcher,
            )
        )
    return merge_tauri_config(
        resources=resources,
        base_config=base_config,
        app_version=app_version,
        create_updater_artifacts=create_updater_artifacts,
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--platform",
        choices=SUPPORTED_PLATFORMS,
        default=None,
        help="Target platform (defaults to current host).",
    )
    parser.add_argument(
        "--only",
        dest="only",
        action="append",
        choices=COMPONENT_ORDER,
        default=None,
        help="Stage only the named component(s). Repeat to select multiple (defaults to all).",
    )
    parser.add_argument(
        "--bundle-dir",
        type=pathlib.Path,
        default=None,
        help="Root directory where components are staged as <bundle-dir>/<component>.",
    )
    parser.add_argument(
        "--out-dir",
        type=pathlib.Path,
        default=None,
        help="Explicit staging directory when exactly one component is selected with --only.",
    )
    parser.add_argument(
        "--launcher-bin",
        type=pathlib.Path,
        default=None,
        help="Path to the built bricks-python[.exe] binary to stage under python-launcher/bin/.",
    )
    parser.add_argument(
        "--require-launcher",
        action="store_true",
        help="Fail if bricks-python[.exe] is not provided or already staged (when uv is selected).",
    )
    parser.add_argument(
        "--merge-tauri-config",
        type=pathlib.Path,
        default=None,
        help="Optional existing Tauri --config JSON overlay to merge bundle.resources into.",
    )
    parser.add_argument(
        "--tauri-config-out",
        type=pathlib.Path,
        default=None,
        help="Optional path to write a Tauri --config JSON overlay.",
    )
    parser.add_argument(
        "--app-version",
        default=None,
        help="Optional Bricks Desktop version override for the Tauri config overlay.",
    )
    parser.add_argument(
        "--create-updater-artifacts",
        type=_parse_bool,
        default=None,
        help="Optional boolean override for bundle.createUpdaterArtifacts.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    platform_name = args.platform or detect_platform()
    if args.only:
        selected = tuple(name for name in COMPONENT_ORDER if name in args.only)
    else:
        selected = COMPONENT_ORDER

    if args.out_dir is not None and len(selected) != 1:
        parser.error("--out-dir requires selecting exactly one component with --only")

    staged_dirs = prepare_bundle(
        platform_name=platform_name,
        components=selected,
        bundle_dir=args.bundle_dir,
        out_dir=args.out_dir,
        launcher_bin=args.launcher_bin,
        require_launcher=args.require_launcher,
    )

    for name in selected:
        spec = COMPONENTS[name]
        print(f"Prepared {name} {spec.version} ({platform_name}) at {staged_dirs[name]}")

    if args.tauri_config_out is not None:
        base_config = load_base_config(args.merge_tauri_config) if args.merge_tauri_config else None
        overlay = build_tauri_config(
            platform_name=platform_name,
            staged_dirs=staged_dirs,
            base_config=base_config,
            app_version=args.app_version,
            create_updater_artifacts=args.create_updater_artifacts,
            require_launcher=args.require_launcher and "uv" in selected,
        )
        args.tauri_config_out.parent.mkdir(parents=True, exist_ok=True)
        args.tauri_config_out.write_text(json.dumps(overlay, indent=2) + "\n", encoding="utf-8")
        print(f"Wrote Tauri config overlay to {args.tauri_config_out}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
