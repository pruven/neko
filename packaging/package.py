"""Assemble a native Neko archive with its pinned croc companion."""
import argparse
import hashlib
import os
from pathlib import Path, PurePosixPath
import plistlib
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
CROC_VERSION = "11.6.7"
CROC_RELEASE = f"https://github.com/schollz/croc/releases/download/v{CROC_VERSION}/"
# Digests from the upstream v11.6.7 release assets.
TARGETS = {
    "x86_64-unknown-linux-gnu": ("linux-x64", "Linux-64bit.tar.gz", "575a7b4fe53e7b8f2143e30c0f4971b7eb4573af0f921bb5e2db1e703a3bc180"),
    "aarch64-unknown-linux-gnu": ("linux-arm64", "Linux-ARM64.tar.gz", "5af04506c30f525eaf0979a5ab2c84ec5289531d2a95edcb2ae804f7be7eea0d"),
    "x86_64-pc-windows-msvc": ("windows-x64", "Windows-64bit.zip", "44de6a9d107e0021238222f3cbf83696e83d627e951fb0bfe3ad615786e539e0"),
    "aarch64-pc-windows-msvc": ("windows-arm64", "Windows-ARM64.zip", "94f3149757173e1ae3b54ae56433d12504933d8f8c86d5109193e6a11c5d537e"),
    "x86_64-apple-darwin": ("macos-x64", "macOS-64bit.tar.gz", "47b0fd2ac4c7754e7a6ce4ebec545f7d8ed4be83ca7e45d717d1214fe99f8892"),
    "aarch64-apple-darwin": ("macos-arm64", "macOS-ARM64.tar.gz", "3933971f25c70230cb0330ea398c4952b425314e825471c50b07591670541bc4"),
}
CROC_NOTICES = {
    "LICENSE": "croc-LICENSE.txt",
    "THIRD_PARTY_NOTICES.md": "croc-THIRD_PARTY_NOTICES.md",
    "LICENSE.txt": "croc-WORDLIST-LICENSE.txt",
}


def sha256(path):
    with path.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


def install_croc(suffix, digest, scratch, executable_dir, notices_dir):
    archive = scratch / suffix
    with urllib.request.urlopen(f"{CROC_RELEASE}croc_v{CROC_VERSION}_{suffix}", timeout=120) as response:
        with archive.open("wb") as destination:
            shutil.copyfileobj(response, destination)
    if sha256(archive) != digest:
        raise ValueError(f"Checksum mismatch for {archive.name}")

    exe = "croc.exe" if suffix.endswith(".zip") else "croc"
    files = {exe: executable_dir / exe}
    files.update({name: notices_dir / output for name, output in CROC_NOTICES.items()})
    if suffix.endswith(".zip"):
        with zipfile.ZipFile(archive) as source:
            for entry in source.infolist():
                destination = files.get(PurePosixPath(entry.filename).name)
                if destination and not entry.is_dir():
                    destination.write_bytes(source.read(entry))
    else:
        with tarfile.open(archive, "r:gz") as source:
            for entry in source:
                destination = files.get(PurePosixPath(entry.name).name)
                if destination and entry.isfile():
                    with source.extractfile(entry) as data:
                        destination.write_bytes(data.read())

    for destination in files.values():
        if not destination.is_file():
            raise FileNotFoundError(destination)
    files[exe].chmod(0o755)
    return files[exe]


def package(target, binary, output):
    platform, suffix, digest = TARGETS[target]
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    name = f"neko-{version}-{platform}"
    output.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory() as temporary:
        scratch = Path(temporary)
        package_root = scratch / name
        macos = platform.startswith("macos")
        app = package_root / "Neko.app"
        contents = app / "Contents"
        executable_dir = contents / "MacOS" if macos else package_root
        notices_dir = contents / "Resources" if macos else package_root
        executable_dir.mkdir(parents=True)
        notices_dir.mkdir(exist_ok=True)

        executable = executable_dir / ("neko.exe" if platform.startswith("windows") else "neko")
        shutil.copy2(binary, executable)
        executable.chmod(0o755)
        croc = install_croc(suffix, digest, scratch, executable_dir, notices_dir)
        shutil.copy2(ROOT / "README.md", package_root / "README.md")
        (package_root / "docs").mkdir()
        shutil.copy2(ROOT / "docs/neko.png", package_root / "docs/neko.png")

        if macos:
            with (contents / "Info.plist").open("wb") as metadata:
                plistlib.dump({
                    "CFBundleIdentifier": "com.pruven.neko",
                    "CFBundleName": "Neko",
                    "CFBundleExecutable": executable.name,
                    "CFBundlePackageType": "APPL",
                    "CFBundleShortVersionString": version,
                    "CFBundleVersion": version,
                    "LSMinimumSystemVersion": "13.0",
                    "NSHighResolutionCapable": True,
                    "NSLocalNetworkUsageDescription": "Neko finds nearby computers and transfers files directly.",
                }, metadata)
            subprocess.run(["codesign", "--force", "--sign", "-", croc], check=True)
            subprocess.run(["codesign", "--force", "--sign", "-", app], check=True)
            subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)

        # Run the packaged executable from outside its directory with no PATH helper.
        subprocess.run([executable, "--check-backend"], cwd=scratch,
                       env={**os.environ, "PATH": ""}, check=True, timeout=30)
        if macos:
            artifact = output / f"{name}.zip"
            subprocess.run(["ditto", "-c", "-k", "--keepParent", package_root, artifact], check=True)
        elif platform.startswith("windows"):
            artifact = Path(shutil.make_archive(str(output / name), "zip", scratch, name))
        else:
            artifact = output / f"{name}.tar.gz"
            with tarfile.open(artifact, "w:gz") as archive:
                archive.add(package_root, arcname=name)

    artifact.with_name(f"{artifact.name}.sha256").write_text(
        f"{sha256(artifact)}  {artifact.name}\n", encoding="utf-8"
    )
    print(artifact)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=TARGETS, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    package(args.target, args.binary.resolve(), args.output.resolve())
