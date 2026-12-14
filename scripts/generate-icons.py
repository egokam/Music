#!/usr/bin/env python3

import json
import shutil
import struct
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BRAND = ROOT / "musicicons" / "musiqapp.svg"
SOURCE_PNGS = ROOT / "musicicons" / "pngs" / "hicolor"
LINUX_SIZES = (16, 22, 24, 32, 48, 64, 128, 256, 512)
WINDOWS_SIZES = (16, 32, 48, 64, 128, 256)
TRAY_SIZES = (18, 36)
ICNS_TYPES = (
    ("icp4", 16),
    ("icp5", 32),
    ("icp6", 64),
    ("ic07", 128),
    ("ic08", 256),
    ("ic09", 512),
    ("ic11", 32),
    ("ic12", 64),
    ("ic13", 256),
    ("ic14", 512),
)


def png(size):
    """Reads a supplied PNG and checks its dimensions before embedding it."""
    path = SOURCE_PNGS / f"{size}x{size}" / "apps" / "musiqapp.png"
    blob = path.read_bytes()
    if blob[:8] != b"\x89PNG\r\n\x1a\n" or len(blob) < 24:
        sys.exit(f"icons: {path.relative_to(ROOT)} is not a PNG")
    dimensions = struct.unpack(">II", blob[16:24])
    if dimensions != (size, size):
        sys.exit(f"icons: {path.relative_to(ROOT)} is {dimensions}, expected {size}x{size}")
    return blob


def note_path(svg):
    """Finds the main note shape for monochrome app surfaces and the status item."""
    root = ET.fromstring(svg)
    for element in root.iter():
        if element.tag.endswith("path") and element.get("fill") == "url(#gNote)":
            return element.get("d")
    sys.exit("icons: musiqapp.svg has no note path")


def glyph_svg(path):
    """Draws the supplied note as a white foreground for Icon Composer."""
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" width="1254" height="1254"'
        ' viewBox="0 0 1254 1254">\n'
        f'  <path d="{path}" fill="#fff"/>\n'
        '</svg>\n'
    )


def tray_svg(path):
    """Draws the supplied note as a monochrome macOS status item template."""
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" width="1254" height="1254"'
        ' viewBox="0 0 1254 1254">\n'
        f'  <path d="{path}" fill="#000"/>\n'
        '</svg>\n'
    )


def rasterize(svg_text, pixels, workdir, name):
    """Renders vector artwork on a transparent square canvas."""
    source = workdir / f"{name}.svg"
    target = workdir / f"{name}.png"
    source.write_text(svg_text, encoding="utf-8")
    subprocess.run(
        [
            "rsvg-convert",
            "--width", str(pixels),
            "--height", str(pixels),
            "--keep-aspect-ratio",
            "--background-color", "none",
            "--output", str(target),
            str(source),
        ],
        check=True,
    )
    return target.read_bytes()


def write_ico(entries, path):
    """Packs the supplied PNG sizes into a Windows icon family."""
    header = struct.pack("<HHH", 0, 1, len(entries))
    offset = len(header) + 16 * len(entries)
    directory = b""
    payload = b""
    for pixels, blob in entries:
        directory += struct.pack(
            "<BBBBHHII",
            0 if pixels >= 256 else pixels,
            0 if pixels >= 256 else pixels,
            0,
            0,
            1,
            32,
            len(blob),
            offset,
        )
        payload += blob
        offset += len(blob)
    path.write_bytes(header + directory + payload)


def write_icns(entries, path):
    """Packs the supplied PNG sizes into a macOS icon family."""
    body = b""
    for kind, blob in entries:
        body += kind.encode("ascii") + struct.pack(">I", len(blob) + 8) + blob
    path.write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)


def write_icon_bundle(glyph, path):
    """Writes an adaptive macOS icon bundle using the supplied app mark."""
    black = {"solid": "srgb:0.00000,0.00000,0.00000,1.00000"}
    white = {"solid": "srgb:1.00000,1.00000,1.00000,1.00000"}
    manifest = {
        "fill": black,
        "groups": [
            {
                "layers": [
                    {
                        "image-name": "glyph.svg",
                        "name": "glyph",
                        "fill-specializations": [
                            {"appearance": appearance, "value": white}
                            for appearance in ("dark", "tinted")
                        ],
                    }
                ],
                "shadow": {"kind": "neutral", "opacity": 0.5},
                "translucency": {"enabled": True, "value": 0.5},
            }
        ],
        "supported-platforms": {"squares": ["macOS"]},
    }
    files = {
        path / "icon.json": json.dumps(manifest, indent=2) + "\n",
        path / "Assets" / "glyph.svg": glyph,
    }
    if all(file.exists() and file.read_text(encoding="utf-8") == text for file, text in files.items()):
        return False
    shutil.rmtree(path, ignore_errors=True)
    (path / "Assets").mkdir(parents=True)
    for file, text in files.items():
        file.write_text(text, encoding="utf-8")
    return True


def compile_icon_bundle(bundle, workdir, target):
    """Compiles the adaptive icon with actool on macOS."""
    out = workdir / "actool"
    out.mkdir()
    subprocess.run(
        [
            "xcrun", "actool", str(bundle),
            "--compile", str(out),
            "--app-icon", bundle.stem,
            "--include-all-app-icons",
            "--platform", "macosx",
            "--minimum-deployment-target", "11.0",
            "--output-partial-info-plist", str(out / "partial.plist"),
            "--errors", "--warnings",
            "--output-format", "human-readable-text",
        ],
        check=True,
        stdout=subprocess.DEVNULL,
    )
    shutil.copyfile(out / "Assets.car", target)


def main():
    if not shutil.which("rsvg-convert"):
        sys.exit("icons: rsvg-convert missing, run under `nix shell nixpkgs#librsvg`")

    svg = BRAND.read_text(encoding="utf-8")
    path = note_path(svg)
    app_glyph = glyph_svg(path)
    status_glyph = tray_svg(path)
    assets = ROOT / "assets"

    for target in (
        assets / "icon.svg",
        assets / "icons" / "common" / "musiqapp.svg",
        assets / "linux" / "musiqapp.svg",
        assets / "macos" / "musiqapp.svg",
        assets / "windows" / "musiqapp.svg",
        ROOT / ".github" / "readme-icon.svg",
    ):
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(BRAND, target)

    linux_icons = []
    for size in LINUX_SIZES:
        blob = png(size)
        target = assets / "linux" / "icons" / "hicolor" / f"{size}x{size}" / "apps" / "musiqapp.png"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(blob)
        linux_icons.append((size, blob))

    macos = assets / "macos"
    windows = assets / "windows"
    write_icns([(kind, png(size)) for kind, size in ICNS_TYPES], macos / "musiqapp.icns")
    write_ico([(size, png(size)) for size in WINDOWS_SIZES], windows / "musiqapp.ico")

    tray = assets / "tray"
    tray.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        workdir = Path(tmp)
        for size in TRAY_SIZES:
            (tray / f"template-{size}.png").write_bytes(
                rasterize(status_glyph, size, workdir, f"tray-{size}")
            )

        bundle = macos / "music.icon"
        car = macos / "Assets.car"
        changed = write_icon_bundle(app_glyph, bundle)
        compiled = False
        if sys.platform == "darwin" and (changed or not car.exists()):
            compile_icon_bundle(bundle, workdir, car)
            compiled = True

    print(
        f"icons: {len(linux_icons)} supplied linux pngs, 1 svg per platform, "
        f"1 icns, 1 ico, {len(TRAY_SIZES)} tray pngs, 1 adaptive macos icon"
        f"{', 1 Assets.car' if compiled else ''}"
    )


if __name__ == "__main__":
    main()
