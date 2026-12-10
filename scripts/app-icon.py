"""Draws the Claude Sessions icon: assets/app-icon.png (1024 px, the master the installers resize),
assets/app-icon-512.png (embedded: the macOS window icon) and assets/app-icon-128.png (embedded: the Linux window
and tray icon, small so its decoded copy is 64 KB).

Drawn here as SVG and rendered with rsvg-convert, in one style with the icons of tre-term and agent-client: a green
tile with rounded corners and a soft light from the top; on it a light card at the top right showing the app (a
vertical list of tabs, the selected one with its status pill) and a glossy badge at the bottom left with a white
✻, Claude Code's spinner, each with a soft shadow. The tile is 824 px on the 1024 canvas with a shadow under it
(the macOS icon grid).

    python3 scripts/app-icon.py      # needs rsvg-convert (librsvg)
"""
import math
import os
import subprocess
import tempfile

# tile, badge and card ink: green
TOP, BOTTOM, DEEP, INK = "#72E6A0", "#17B25A", "#0A6A34", "#1BAF5A"

W = 1024
TILE_RX = 236
CX0, CY0, CW, CH, CRX = 388, 150, 500, 580, 58  # card
BX, BY, BS, BRX = 112, 468, 440, 104  # badge
GX, GY = BX + BS / 2, BY + BS / 2  # glyph center
GRID, GRID_AT = 824, 100  # the tile's size and margin on the 1024 canvas


def line(x1, y1, x2, y2, color, op=1.0, w=24):
    return (f'<line x1="{x1:.1f}" y1="{y1:.1f}" x2="{x2:.1f}" y2="{y2:.1f}" stroke="{color}" stroke-opacity="{op}" '
            f'stroke-width="{w}" stroke-linecap="round"/>')


def rrect(x, y, w, h, rx, fill, op=1.0):
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{rx}" fill="{fill}" fill-opacity="{op}"/>'


def card(ink):
    """The app: a section label, then tabs (icon + title), the second one selected with its status pill."""
    s = [line(440, 210, 590, 210, ink, 0.72, 18)]
    rows = [(276, 790, 440), (348, 760, 440), (420, 820, 440), (520, 800, 600), (592, 740, 600), (664, 820, 600)]
    for i, (y, end, x) in enumerate(rows):
        sel = i == 1
        if sel:
            s.append(rrect(420, y - 30, 452, 60, 22, ink, 0.16))
        s.append(rrect(x, y - 17, 34, 34, 9, ink, 1.0 if sel else 0.6))
        s.append(line(x + 56, y, 690 if sel else end, y, ink, 0.9 if sel else 0.72, 20))
        if sel:
            s.append(rrect(720, y - 14, 120, 28, 14, ink))
    return "".join(s)


def glyph():
    """✻: eight rounded spokes."""
    s = []
    for k in range(8):
        a = math.radians(k * 45 - 90)
        s.append(line(GX, GY, GX + 104 * math.cos(a), GY + 104 * math.sin(a), "#fff", 1, 44))
    return "".join(s)


def tile():
    big = f"translate({GX},{GY}) scale(1.16) translate({-GX},{-GY})"
    return f"""
<defs>
  <clipPath id="clip"><rect width="{W}" height="{W}" rx="{TILE_RX}"/></clipPath>
  <linearGradient id="tg" x1="0.2" y1="0" x2="0.5" y2="1"><stop offset="0" stop-color="{TOP}"/><stop offset="1" stop-color="{BOTTOM}"/></linearGradient>
  <radialGradient id="th" cx="0.22" cy="0.06" r="0.85"><stop offset="0" stop-color="#fff" stop-opacity="0.30"/><stop offset="0.6" stop-color="#fff" stop-opacity="0"/></radialGradient>
  <linearGradient id="tb" x1="0" y1="0" x2="0" y2="1"><stop offset="0.80" stop-color="{DEEP}" stop-opacity="0"/><stop offset="1" stop-color="{DEEP}" stop-opacity="0.30"/></linearGradient>
  <linearGradient id="rim" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity="0.55"/><stop offset="0.22" stop-color="#fff" stop-opacity="0"/><stop offset="0.85" stop-color="#fff" stop-opacity="0"/><stop offset="1" stop-color="{DEEP}" stop-opacity="0.35"/></linearGradient>
  <linearGradient id="cg" x1="0" y1="0" x2="0.8" y2="1"><stop offset="0" stop-color="#fff" stop-opacity="0.96"/><stop offset="1" stop-color="#fff" stop-opacity="0.80"/></linearGradient>
  <radialGradient id="bh" cx="0.25" cy="0.05" r="0.9"><stop offset="0" stop-color="#fff" stop-opacity="0.28"/><stop offset="0.6" stop-color="#fff" stop-opacity="0"/></radialGradient>
  <filter id="blur24" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="24"/></filter>
  <filter id="blur14" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="14"/></filter>
  <filter id="blur6" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="6"/></filter>
</defs>
<g clip-path="url(#clip)">
  <rect width="{W}" height="{W}" fill="url(#tg)"/>
  <rect width="{W}" height="{W}" fill="url(#th)"/>
  <rect width="{W}" height="{W}" fill="url(#tb)"/>
  <rect x="{CX0}" y="{CY0 + 18}" width="{CW}" height="{CH}" rx="{CRX}" fill="{DEEP}" fill-opacity="0.22" filter="url(#blur14)"/>
  <rect x="{CX0}" y="{CY0}" width="{CW}" height="{CH}" rx="{CRX}" fill="url(#cg)"/>
  <rect x="{CX0 + 2}" y="{CY0 + 2}" width="{CW - 4}" height="{CH - 4}" rx="{CRX - 2}" fill="none" stroke="#fff" stroke-opacity="0.7" stroke-width="3"/>
  {card(INK)}
  <rect x="{BX}" y="{BY + 26}" width="{BS}" height="{BS}" rx="{BRX}" fill="{DEEP}" fill-opacity="0.50" filter="url(#blur24)"/>
  <rect x="{BX}" y="{BY}" width="{BS}" height="{BS}" rx="{BRX}" fill="url(#tg)"/>
  <rect x="{BX}" y="{BY}" width="{BS}" height="{BS}" rx="{BRX}" fill="url(#bh)"/>
  <rect x="{BX + 3}" y="{BY + 3}" width="{BS - 6}" height="{BS - 6}" rx="{BRX - 3}" fill="none" stroke="url(#rim)" stroke-width="6"/>
  <g transform="translate(0,9)" opacity="0.32" filter="url(#blur6)"><g transform="{big}">{glyph().replace('#fff', DEEP)}</g></g>
  <g transform="{big}">{glyph()}</g>
  <rect x="3" y="3" width="{W - 6}" height="{W - 6}" rx="{TILE_RX - 3}" fill="none" stroke="url(#rim)" stroke-width="6"/>
</g>"""


def svg():
    k = GRID / W
    r = TILE_RX * k
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{W}" viewBox="0 0 {W} {W}">
<defs>
  <filter id="sh1" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="28"/></filter>
  <filter id="sh2" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="10"/></filter>
</defs>
<rect x="{GRID_AT}" y="{GRID_AT + 20}" width="{GRID}" height="{GRID}" rx="{r}" fill="#000" fill-opacity="0.22" filter="url(#sh1)"/>
<rect x="{GRID_AT}" y="{GRID_AT + 8}" width="{GRID}" height="{GRID}" rx="{r}" fill="#000" fill-opacity="0.22" filter="url(#sh2)"/>
<g transform="translate({GRID_AT},{GRID_AT}) scale({k})">{tile()}</g>
</svg>
"""


def main():
    os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
    with tempfile.TemporaryDirectory() as t:
        src = os.path.join(t, "icon.svg")
        with open(src, "w") as f:
            f.write(svg())
        for name, n in (("app-icon.png", 1024), ("app-icon-512.png", 512), ("app-icon-128.png", 128)):
            subprocess.run(["rsvg-convert", "-w", str(n), "-h", str(n), src, "-o", os.path.join("assets", name)], check=True)
    print("assets/app-icon.png, assets/app-icon-512.png, assets/app-icon-128.png")


if __name__ == "__main__":
    main()
