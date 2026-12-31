"""Refresh Opry's layered SVG colors and export the app icons with Inkscape.

Edit shapes in assets/app-icon.svg, assets/logo-{light,dark}.svg, web/icon.svg
and assets/ui-icons.svg. Keep data-fill and data-stroke linked to web/tokens.css.
Run python scripts/make_icons.py with Inkscape on PATH or set INKSCAPE to its executable.
"""

import os
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory
from xml.dom import minidom

ROOT = Path(__file__).resolve().parent.parent
WEB = ROOT / "web"
ASSETS = ROOT / "assets"
INK_NS = "http://www.inkscape.org/namespaces/inkscape"


def inkscape():
    if override := os.environ.get("INKSCAPE"):
        return override
    if found := shutil.which("inkscape"):
        return found
    if os.name == "nt":
        import winreg

        key = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\inkscape.exe"
        for hive in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
            try:
                with winreg.OpenKey(hive, key) as entry:
                    binary = Path(winreg.QueryValueEx(entry, None)[0])
            except FileNotFoundError:
                continue
            console = binary.with_suffix(".com")
            return console if console.is_file() else binary
    raise SystemExit("Install Inkscape or set INKSCAPE to its executable.")


def read_token_blocks():
    text = (WEB / "tokens.css").read_text(encoding="utf-8")
    light, dark = text.split(':root[data-theme="dark"]', 1)
    pattern = r"--([a-z-]+):\s*(#[0-9a-fA-F]{6})\s*;"
    return dict(re.findall(pattern, light)), dict(re.findall(pattern, dark))


def refresh_colors(path, tokens):
    """Update only token-bound paints, including styles written by Inkscape."""
    with minidom.parse(str(path)) as doc:
        before = doc.toxml()
        for element in doc.getElementsByTagName("*"):
            for prop in ("fill", "stroke"):
                role = element.getAttribute(f"data-{prop}")
                if not role:
                    continue
                color = tokens[role]
                style = element.getAttribute("style")
                pattern = rf"((?:^|;)\s*{prop}\s*:\s*)[^;]+"
                updated, count = re.subn(pattern, rf"\g<1>{color}", style)
                if count:
                    element.setAttribute("style", updated)
                if element.hasAttribute(prop) or not count:
                    element.setAttribute(prop, color)
        if doc.toxml() != before:
            path.write_text(doc.toxml() + "\n", encoding="utf-8", newline="\n")


def sprite():
    """Each translated layer holds one 24-unit symbol. The page supplies the stroke."""
    lines = [
        '<svg xmlns="http://www.w3.org/2000/svg">',
        "  <!-- Opry's icons. Each takes its colour from the text around it; none carries a colour. -->",
    ]
    names = set()
    with minidom.parse(str(ASSETS / "ui-icons.svg")) as doc:
        for layer in doc.documentElement.childNodes:
            if layer.nodeType != layer.ELEMENT_NODE or layer.getAttributeNS(INK_NS, "groupmode") != "layer":
                continue
            shapes = []
            for shape in layer.childNodes:
                if shape.nodeType != shape.ELEMENT_NODE:
                    continue
                if shape.localName not in ("path", "circle", "rect", "line", "ellipse", "polyline", "polygon"):
                    raise ValueError(f"Expected a simple icon shape, got {shape.tagName}")
                for name in list(shape.attributes.keys()):
                    if ":" in name or name in ("id", "style", "fill", "stroke") or name.startswith("stroke-"):
                        shape.removeAttribute(name)
                shapes.append(shape.toxml())
            name = layer.getAttribute("id")
            if not re.fullmatch(r"[a-z][a-z0-9-]*", name) or name in names or not shapes:
                raise ValueError(f"Each icon needs a unique layer ID and at least one shape. Check {name!r}.")
            names.add(name)
            lines.append(f'  <symbol id="{name}" viewBox="0 0 24 24">{"".join(shapes)}</symbol>')
    if not names:
        raise ValueError("No icon layers found.")
    return "\n".join([*lines, "</svg>", ""])


def export_icons(binary, master):
    with TemporaryDirectory() as folder:
        exports = []
        for size in (180, 192, 512):
            out = Path(folder) / f"icon-{size}.png"
            subprocess.run(
                [binary, master, "--export-area-page", f"--export-width={size}",
                 "--export-png-color-mode=RGB_8", f"--export-filename={out}"],
                check=True,
            )
            header = out.read_bytes()[:26]
            if header[:8] != b"\x89PNG\r\n\x1a\n" or header[16:] != size.to_bytes(4, "big") * 2 + b"\x08\x02":
                raise ValueError(f"Expected a {size} x {size} RGB PNG from Inkscape.")
            exports.append(out)
        for path in exports:
            shutil.copyfile(path, WEB / path.name)
            print(path.name, path.stat().st_size, "bytes")


def main():
    binary = inkscape()
    light, dark = read_token_blocks()
    master = ASSETS / "app-icon.svg"
    refresh_colors(master, light)
    refresh_colors(WEB / "icon.svg", light)
    refresh_colors(ASSETS / "logo-light.svg", light)
    refresh_colors(ASSETS / "logo-dark.svg", light | dark)
    export_icons(binary, master)
    (WEB / "icons.svg").write_text(sprite(), encoding="utf-8", newline="\n")

    listing = WEB / "manifest.webmanifest"
    text = listing.read_text(encoding="utf-8")
    for field, role in (("background_color", "surface-page"), ("theme_color", "brand-ground")):
        text = re.sub(rf'"{field}": "[^"]*"', f'"{field}": "{light[role]}"', text)
    listing.write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
