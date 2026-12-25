#!/usr/bin/env python3
"""Download, verify, and stage pinned uv and bricks-python launcher for Tauri bundling."""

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
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from dataclasses import dataclass

UV_VERSION = "0.14.0"
RELEASE_BASE_URL = f"https://github.com/astral-sh/uv/releases/download/{UV_VERSION}"
LICENSE_BASE_URL = f"https://raw.githubusercontent.com/astral-sh/uv/{UV_VERSION}"
STAMP_FILENAME = ".uv-stamp.json"

# Official uv 0.14.0 release archives do not bundle license files, so fetch
# both upstream notices from the pinned tag and verify their exact SHA-256s.
LICENSE_SHA256S: dict[str, str] = {
    "LICENSE-APACHE": "c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4",
    "LICENSE-MIT": "1cc45f0d9906624c92d834f7890c75f1f6fc6e5216743a8a26cb089dd0ca72b3",
}
LICENSE_FILES: tuple[str, ...] = tuple(LICENSE_SHA256S.keys())


@dataclass(frozen=True)
class UvAsset:
    platform: str
    filename: str
    sha256: str
    archive_type: str
    uv_binary_name: str
    launcher_binary_name: str


ASSETS: dict[str, UvAsset] = {
    "macos-arm64": UvAsset(
        platform="macos-arm64",
        filename="uv-aarch64-apple-darwin.tar.gz",
        sha256="9f29a3f22aff771cb5695eb5e3f77e359177e6d09ea0278b0aa3928ec6b63fb1",
        archive_type="tar.gz",
        uv_binary_name="uv",
        launcher_binary_name="bricks-python",
    ),
    "windows-x64": UvAsset(
        platform="windows-x64",
        filename="uv-x86_64-pc-windows-msvc.zip",
        sha256="4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f",
        archive_type="zip",
        uv_binary_name="uv.exe",
        launcher_binary_name="bricks-python.exe",
    ),
}


def detect_platform() -> str:
    sys_name = sys.platform
    machine = platform.machine().lower()
    if sys_name == "darwin" and machine in ("arm64", "aarch64"):
        return "macos-arm64"
    if sys_name == "win32" and machine in ("amd64", "x86_64"):
        return "windows-x64"
    raise RuntimeError(f"Unsupported host platform for uv bundling: {sys_name}/{machine}")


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


def _download_file(url: str, dest: pathlib.Path) -> None:
    req = urllib.request.Request(url, headers={"User-Agent": "bricks-desktop-build"})
    with urllib.request.urlopen(req, timeout=120) as resp, dest.open("wb") as out:
        shutil.copyfileobj(resp, out)


def _validate_archive_member_path(raw_name: str, *, allow_backslash: bool) -> tuple[str, ...]:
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


def _replace_directory(src: pathlib.Path, dest: pathlib.Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists():
        shutil.rmtree(dest)
    src.rename(dest)


def _stage_uv_binary(
    *,
    out_dir: pathlib.Path,
    staging_bin_dir: pathlib.Path,
    asset: UvAsset,
    extracted_binary: bool,
) -> pathlib.Path:
    if not extracted_binary:
        shutil.rmtree(staging_bin_dir, ignore_errors=True)
        raise FileNotFoundError(
            f"Missing expected uv binary in archive: {asset.uv_binary_name}"
        )

    staged_bin = staging_bin_dir / asset.uv_binary_name
    if not staged_bin.is_file():
        shutil.rmtree(staging_bin_dir, ignore_errors=True)
        raise FileNotFoundError(f"uv binary missing after extraction: {staged_bin}")

    entries = sorted(p.name for p in staging_bin_dir.iterdir())
    if entries != [asset.uv_binary_name]:
        shutil.rmtree(staging_bin_dir, ignore_errors=True)
        raise ValueError(
            f"Unexpected files in staged uv/bin directory: {entries!r}"
        )

    if asset.platform == "macos-arm64":
        os.chmod(staged_bin, 0o755)
    else:
        os.chmod(staged_bin, 0o644)

    target_bin_dir = out_dir / "uv" / "bin"
    _replace_directory(staging_bin_dir, target_bin_dir)
    return target_bin_dir / asset.uv_binary_name


def extract_macos_tarball(
    archive_path: pathlib.Path,
    out_dir: pathlib.Path,
    asset: UvAsset | None = None,
) -> pathlib.Path:
    asset = asset or ASSETS["macos-arm64"]
    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = out_dir / ".staging-uv-bin"
    if staging_dir.exists():
        shutil.rmtree(staging_dir)
    staging_dir.mkdir(parents=True, exist_ok=True)

    extracted_binary = False

    try:
        with tarfile.open(archive_path, "r:gz") as tar:
            for member in tar.getmembers():
                if member.issym() or member.islnk():
                    raise ValueError(f"Unexpected link in uv archive: {member.name}")
                raw = member.name.removeprefix("./")
                if raw in ("", "."):
                    continue
                parts = _validate_archive_member_path(raw, allow_backslash=False)
                if member.isdir():
                    continue
                if not member.isfile():
                    raise ValueError(
                        f"Unexpected archive entry type in uv archive: {member.name}"
                    )
                # Extract ONLY uv (never uvx or other helper binaries).
                if len(parts) > 2 or parts[-1] != asset.uv_binary_name:
                    continue
                if extracted_binary:
                    raise ValueError(
                        f"Duplicate {asset.uv_binary_name} entry in uv archive: {member.name}"
                    )
                dest = staging_dir / asset.uv_binary_name
                src = tar.extractfile(member)
                if src is None:
                    raise ValueError(f"Could not read archive member: {member.name}")
                with src, dest.open("wb") as out:
                    shutil.copyfileobj(src, out)
                extracted_binary = True
    except Exception:
        shutil.rmtree(staging_dir, ignore_errors=True)
        raise

    return _stage_uv_binary(
        out_dir=out_dir,
        staging_bin_dir=staging_dir,
        asset=asset,
        extracted_binary=extracted_binary,
    )


def extract_windows_zip(
    archive_path: pathlib.Path,
    out_dir: pathlib.Path,
    asset: UvAsset | None = None,
) -> pathlib.Path:
    asset = asset or ASSETS["windows-x64"]
    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = out_dir / ".staging-uv-bin"
    if staging_dir.exists():
        shutil.rmtree(staging_dir)
    staging_dir.mkdir(parents=True, exist_ok=True)

    extracted_binary = False

    try:
        with zipfile.ZipFile(archive_path, "r") as zf:
            for info in zf.infolist():
                if stat.S_ISLNK(info.external_attr >> 16):
                    raise ValueError(f"Unexpected symlink in uv archive: {info.filename}")
                if info.is_dir():
                    continue
                parts = _validate_archive_member_path(info.filename, allow_backslash=True)
                # Extract ONLY uv.exe (never uvx.exe, uvw.exe, or other files).
                if len(parts) > 2 or parts[-1] != asset.uv_binary_name:
                    continue
                if extracted_binary:
                    raise ValueError(
                        f"Duplicate {asset.uv_binary_name} entry in uv archive: {info.filename}"
                    )
                dest = staging_dir / asset.uv_binary_name
                with zf.open(info, "r") as src, dest.open("wb") as out:
                    shutil.copyfileobj(src, out)
                extracted_binary = True
    except Exception:
        shutil.rmtree(staging_dir, ignore_errors=True)
        raise

    return _stage_uv_binary(
        out_dir=out_dir,
        staging_bin_dir=staging_dir,
        asset=asset,
        extracted_binary=extracted_binary,
    )


def stage_licenses(
    *,
    out_dir: pathlib.Path,
    download_fn=_download_file,
) -> list[pathlib.Path]:
    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = out_dir / ".staging-uv-licenses"
    if staging_dir.exists():
        shutil.rmtree(staging_dir)
    staging_dir.mkdir(parents=True, exist_ok=True)

    try:
        for license_name, expected_sha256 in LICENSE_SHA256S.items():
            dest = staging_dir / license_name
            download_fn(f"{LICENSE_BASE_URL}/{license_name}", dest)
            verify_sha256(dest, expected_sha256)
            os.chmod(dest, 0o644)
    except Exception:
        shutil.rmtree(staging_dir, ignore_errors=True)
        raise

    target_dir = out_dir / "uv" / "licenses"
    _replace_directory(staging_dir, target_dir)
    return [target_dir / name for name in LICENSE_FILES]


def stage_launcher(
    *,
    platform_name: str,
    out_dir: pathlib.Path,
    launcher_bin: pathlib.Path,
) -> pathlib.Path:
    if platform_name not in ASSETS:
        raise ValueError(f"Unsupported platform: {platform_name}")
    asset = ASSETS[platform_name]
    if not launcher_bin.is_file():
        raise FileNotFoundError(f"bricks-python launcher binary not found: {launcher_bin}")

    out_dir.mkdir(parents=True, exist_ok=True)
    staging_dir = out_dir / ".staging-python-launcher-bin"
    if staging_dir.exists():
        shutil.rmtree(staging_dir)
    staging_dir.mkdir(parents=True, exist_ok=True)

    try:
        dest = staging_dir / asset.launcher_binary_name
        shutil.copy2(launcher_bin, dest)
        if asset.platform == "macos-arm64":
            os.chmod(dest, 0o755)
        else:
            os.chmod(dest, 0o644)
    except Exception:
        shutil.rmtree(staging_dir, ignore_errors=True)
        raise

    target_dir = out_dir / "python-launcher" / "bin"
    _replace_directory(staging_dir, target_dir)
    return target_dir / asset.launcher_binary_name


def _stamp_data(asset: UvAsset) -> dict[str, object]:
    return {
        "version": UV_VERSION,
        "platform": asset.platform,
        "sha256": asset.sha256,
        "licenses": dict(LICENSE_SHA256S),
    }


def _is_uv_cached(asset: UvAsset, out_dir: pathlib.Path) -> bool:
    stamp_path = out_dir / STAMP_FILENAME
    if not stamp_path.is_file():
        return False
    try:
        stamp = json.loads(stamp_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return False
    if stamp != _stamp_data(asset):
        return False

    uv_bin_dir = out_dir / "uv" / "bin"
    uv_bin_path = uv_bin_dir / asset.uv_binary_name
    if not uv_bin_dir.is_dir() or not uv_bin_path.is_file():
        return False
    if sorted(p.name for p in uv_bin_dir.iterdir()) != [asset.uv_binary_name]:
        return False
    if asset.platform == "macos-arm64" and not os.access(uv_bin_path, os.X_OK):
        return False

    licenses_dir = out_dir / "uv" / "licenses"
    if not licenses_dir.is_dir():
        return False
    for name, expected_sha in LICENSE_SHA256S.items():
        lic_path = licenses_dir / name
        if not lic_path.is_file():
            return False
        if sha256_file(lic_path).lower() != expected_sha.lower():
            return False
    return True


def _validate_staged_launcher(asset: UvAsset, out_dir: pathlib.Path) -> pathlib.Path | None:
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


def prepare_uv(
    *,
    platform_name: str,
    out_dir: pathlib.Path,
    launcher_bin: pathlib.Path | None = None,
    require_launcher: bool = False,
    download_fn=_download_file,
) -> pathlib.Path:
    if platform_name not in ASSETS:
        raise ValueError(f"Unsupported platform: {platform_name}")
    asset = ASSETS[platform_name]
    out_dir.mkdir(parents=True, exist_ok=True)

    if not _is_uv_cached(asset, out_dir):
        url = f"{RELEASE_BASE_URL}/{asset.filename}"
        with tempfile.TemporaryDirectory() as tmp:
            archive_path = pathlib.Path(tmp) / asset.filename
            download_fn(url, archive_path)
            verify_sha256(archive_path, asset.sha256)
            if asset.archive_type == "tar.gz":
                extract_macos_tarball(archive_path, out_dir, asset)
            elif asset.archive_type == "zip":
                extract_windows_zip(archive_path, out_dir, asset)
            else:
                raise ValueError(f"Unsupported archive type: {asset.archive_type}")

        stage_licenses(out_dir=out_dir, download_fn=download_fn)

        stamp_path = out_dir / STAMP_FILENAME
        stamp_path.write_text(
            json.dumps(_stamp_data(asset), indent=2) + "\n",
            encoding="utf-8",
        )

    if launcher_bin is not None:
        stage_launcher(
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


def build_tauri_config(
    *,
    platform_name: str,
    out_dir: pathlib.Path,
    include_launcher: bool = True,
    app_version: str | None = None,
    create_updater_artifacts: bool | None = None,
    base_config: dict | None = None,
) -> dict:
    if platform_name not in ASSETS:
        raise ValueError(f"Unsupported platform: {platform_name}")
    asset = ASSETS[platform_name]
    resolved_out = out_dir.resolve()

    resources: dict[str, str] = {
        str(resolved_out / "uv" / "bin" / asset.uv_binary_name): f"uv/bin/{asset.uv_binary_name}",
    }
    for license_name in LICENSE_FILES:
        resources[str(resolved_out / "uv" / "licenses" / license_name)] = (
            f"uv/licenses/{license_name}"
        )

    if include_launcher:
        resources[str(resolved_out / "python-launcher" / "bin" / asset.launcher_binary_name)] = (
            f"python-launcher/bin/{asset.launcher_binary_name}"
        )

    config: dict[str, object] = copy.deepcopy(base_config) if base_config is not None else {}
    existing_bundle = config.get("bundle")
    if existing_bundle is None:
        bundle: dict[str, object] = {}
    elif isinstance(existing_bundle, dict):
        bundle = existing_bundle
    else:
        raise ValueError("Expected 'bundle' in base Tauri config to be a JSON object")

    existing_resources = bundle.get("resources")
    if existing_resources is None:
        merged_resources = resources
    elif isinstance(existing_resources, dict):
        merged_resources = {**existing_resources, **resources}
    else:
        raise ValueError("Cannot merge uv resources into non-object bundle.resources")

    bundle["resources"] = merged_resources
    if create_updater_artifacts is not None:
        bundle["createUpdaterArtifacts"] = create_updater_artifacts

    config["bundle"] = bundle
    if app_version:
        config["version"] = app_version
    return config


def _parse_bool(raw: str | None) -> bool | None:
    if raw is None:
        return None
    lowered = raw.strip().lower()
    if lowered == "true":
        return True
    if lowered == "false":
        return False
    raise argparse.ArgumentTypeError(f"Expected true or false, got: {raw}")


def _load_base_config(path: pathlib.Path) -> dict:
    if not path.is_file():
        raise FileNotFoundError(f"Base Tauri config to merge does not exist: {path}")
    loaded = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(loaded, dict):
        raise ValueError(f"Expected JSON object in base Tauri config: {path}")
    return loaded


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--platform",
        choices=tuple(ASSETS.keys()),
        default=None,
        help="Target platform (defaults to current host).",
    )
    parser.add_argument(
        "--out-dir",
        type=pathlib.Path,
        default=None,
        help="Directory where uv and python-launcher resources are staged.",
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
        help="Fail if bricks-python[.exe] is not provided or already staged.",
    )
    parser.add_argument(
        "--tauri-config-out",
        type=pathlib.Path,
        default=None,
        help="Optional path to write a Tauri --config JSON overlay.",
    )
    parser.add_argument(
        "--merge-tauri-config",
        type=pathlib.Path,
        default=None,
        help="Optional existing Tauri --config JSON overlay to merge bundle.resources into.",
    )
    parser.add_argument(
        "--app-version",
        default=None,
        help="Optional Bricks Desktop version override for the Tauri config.",
    )
    parser.add_argument(
        "--create-updater-artifacts",
        type=_parse_bool,
        default=None,
        help="Optional boolean override for bundle.createUpdaterArtifacts.",
    )
    args = parser.parse_args(argv)

    platform_name = args.platform or detect_platform()
    default_out = pathlib.Path(__file__).resolve().parent.parent / ".uv" / platform_name
    out_dir = args.out_dir or default_out

    prepare_uv(
        platform_name=platform_name,
        out_dir=out_dir,
        launcher_bin=args.launcher_bin,
        require_launcher=args.require_launcher,
    )

    if args.tauri_config_out:
        asset = ASSETS[platform_name]
        has_launcher = _validate_staged_launcher(asset, out_dir) is not None
        if args.require_launcher and not has_launcher:
            raise FileNotFoundError(
                "Missing bricks-python launcher binary for Tauri config overlay"
            )
        base_config = _load_base_config(args.merge_tauri_config) if args.merge_tauri_config else None
        config = build_tauri_config(
            platform_name=platform_name,
            out_dir=out_dir,
            include_launcher=has_launcher,
            app_version=args.app_version,
            create_updater_artifacts=args.create_updater_artifacts,
            base_config=base_config,
        )
        args.tauri_config_out.parent.mkdir(parents=True, exist_ok=True)
        args.tauri_config_out.write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")

    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
