"""Writes assets/app-icon.svg, the Claude Sessions icon, in the soft 3D style of glossy app tiles: a green
continuous-corner tile (lighter at the top, a sheen and a light rim) holding a white terminal window with
depth (an edge under it and a soft shadow): a header with the three window dots, vertical tabs joined by
tree lines on the left (the first one open, the second waiting: amber dot), a prompt on the right.

    python3 scripts/app-icon.py assets/app-icon.svg
    rsvg-convert -w 512 -h 512 assets/app-icon.svg -o assets/app-icon-512.png   # embedded window icon
"""
import math, sys

def squircle(x0, y0, size, r=None, steps=90):
    # Rounded square with continuous (curvature-matched) corners, like Apple's icon tile: each
    # corner is a superellipse quadrant spanning 1.53 x the radius, joined to straight sides.
    r = r if r is not None else 0.2237 * size
    a = 1.528665 * r
    n = 3.26  # same 45-degree point as a circular corner of radius r
    x1, y1 = x0 + size, y0 + size
    corners = [  # center, start angle (radians), direction of x/y
        ((x1 - a, y0 + a), (1, -1), 0),     # top right: t from 0 (right side) to pi/2 (top)
        ((x0 + a, y0 + a), (-1, -1), 1),    # top left
        ((x0 + a, y1 - a), (-1, 1), 0),     # bottom left
        ((x1 - a, y1 - a), (1, 1), 1),      # bottom right
    ]
    pts = []
    for (cx, cy), (sx, sy), rev in corners:
        rng = range(steps + 1)
        for i in (reversed(rng) if rev else rng):
            t = (math.pi / 2) * i / steps
            dx = a * math.cos(t) ** (2 / n)
            dy = a * math.sin(t) ** (2 / n)
            pts.append(f"{cx + sx * dx:.2f},{cy + sy * dy:.2f}")
    return "M" + " L".join(pts) + " Z"

def rrect(x, y, w, h, r):
    return (f"M{x+r},{y} H{x+w-r} Q{x+w},{y} {x+w},{y+r} V{y+h-r} Q{x+w},{y+h} {x+w-r},{y+h} "
            f"H{x+r} Q{x},{y+h} {x},{y+h-r} V{y+r} Q{x},{y} {x+r},{y} Z")

tile = squircle(100, 100, 824)
inner = squircle(104, 104, 816)

# the window
L, R, T, B = 200, 824, 226, 770
rad = 62
HB = 306                      # header bottom
SB = 414                      # sidebar right edge
EDGE = 20                     # depth: the edge under the window
window = rrect(L, T, R - L, B - T, rad)
under = rrect(L, T + EDGE, R - L, B - T, rad)
header = f"M{L+rad},{T} H{R-rad} Q{R},{T} {R},{T+rad} V{HB} H{L} V{T+rad} Q{L},{T} {L+rad},{T} Z"
sidebar = f"M{L},{HB} H{SB} V{B} H{L+rad} Q{L},{B} {L},{B-rad} Z"

tabs_y = [392, 504, 616]      # centers of the three tabs
chip = 82
chip_x = SB - chip - 34
line_x = 256

def chevron(x, y):
    return f"M{x},{y-32} L{x+42},{y} L{x},{y+32}"

svg = f"""<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
  <defs>
    <linearGradient id="tile" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#7be8a6"/>
      <stop offset="0.45" stop-color="#3ccd78"/>
      <stop offset="1" stop-color="#1c9c52"/>
    </linearGradient>
    <radialGradient id="sheen" cx="0.5" cy="0.0" r="0.75">
      <stop offset="0" stop-color="#ffffff" stop-opacity="0.38"/>
      <stop offset="0.6" stop-color="#ffffff" stop-opacity="0.06"/>
      <stop offset="1" stop-color="#ffffff" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="shade" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0.6" stop-color="#05351a" stop-opacity="0"/>
      <stop offset="1" stop-color="#05351a" stop-opacity="0.22"/>
    </linearGradient>
    <linearGradient id="rim" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#ffffff" stop-opacity="0.75"/>
      <stop offset="0.25" stop-color="#ffffff" stop-opacity="0.12"/>
      <stop offset="0.8" stop-color="#ffffff" stop-opacity="0"/>
      <stop offset="1" stop-color="#0a4a26" stop-opacity="0.35"/>
    </linearGradient>
    <linearGradient id="face" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#ffffff"/>
      <stop offset="1" stop-color="#e9eef2"/>
    </linearGradient>
    <linearGradient id="edge" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#c9d3da"/>
      <stop offset="1" stop-color="#a9b6bf"/>
    </linearGradient>
    <linearGradient id="head" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#f6f8fa"/>
      <stop offset="1" stop-color="#e4e9ed"/>
    </linearGradient>
    <linearGradient id="green" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#5fe293"/>
      <stop offset="1" stop-color="#20a85a"/>
    </linearGradient>
    <linearGradient id="chip" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#dfe5ea"/>
      <stop offset="1" stop-color="#c8d1d8"/>
    </linearGradient>
    <linearGradient id="amber" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#ffcf5c"/>
      <stop offset="1" stop-color="#f59f0b"/>
    </linearGradient>
    <linearGradient id="bar" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#cfd7de"/>
      <stop offset="1" stop-color="#bcc6ce"/>
    </linearGradient>
    <!-- the tile's edge rounds off: darker toward the outline, a pillow -->
    <filter id="pillow" x="-10%" y="-10%" width="120%" height="120%">
      <feGaussianBlur stdDeviation="22"/>
    </filter>
    <filter id="tileShadow" x="-20%" y="-20%" width="140%" height="140%">
      <feDropShadow dx="0" dy="14" stdDeviation="16" flood-color="#000" flood-opacity="0.28"/>
    </filter>
    <filter id="windowShadow" x="-25%" y="-25%" width="150%" height="160%">
      <feDropShadow dx="0" dy="26" stdDeviation="22" flood-color="#04401d" flood-opacity="0.5"/>
    </filter>
    <filter id="small" x="-40%" y="-40%" width="180%" height="190%">
      <feDropShadow dx="0" dy="5" stdDeviation="5" flood-color="#0b3a20" flood-opacity="0.28"/>
    </filter>
    <clipPath id="tileClip"><path d="{tile}"/></clipPath>
    <clipPath id="windowClip"><path d="{window}"/></clipPath>
  </defs>

  <!-- the tile: gradient, a sheen from the top, darker toward the bottom, a light rim -->
  <path d="{tile}" fill="url(#tile)" filter="url(#tileShadow)"/>
  <g clip-path="url(#tileClip)">
    <rect x="100" y="100" width="824" height="824" fill="url(#sheen)"/>
    <rect x="100" y="100" width="824" height="824" fill="url(#shade)"/>
    <path d="{tile}" fill="none" stroke="#0a5a2c" stroke-opacity="0.42" stroke-width="56" filter="url(#pillow)"/>
  </g>
  <path d="{inner}" fill="none" stroke="url(#rim)" stroke-width="6"/>

  <!-- the window: soft shadow, an edge under it for depth, then the face -->
  <path d="{under}" fill="url(#edge)" filter="url(#windowShadow)"/>
  <path d="{window}" fill="url(#face)"/>
  <g clip-path="url(#windowClip)">
    <path d="{header}" fill="url(#head)"/>
    <path d="{sidebar}" fill="#e3e9ee" fill-opacity="0.7"/>
    <rect x="{L}" y="{HB-2}" width="{R-L}" height="3" fill="#d2dae0"/>
    <rect x="{SB-1}" y="{HB}" width="3" height="{B-HB}" fill="#d9e0e5"/>
  </g>
  <path d="{window}" fill="none" stroke="#ffffff" stroke-opacity="0.9" stroke-width="3"/>
  <g filter="url(#small)">
    <circle cx="{L+56}" cy="{(T+HB)//2}" r="13" fill="#ff6159"/>
    <circle cx="{L+98}" cy="{(T+HB)//2}" r="13" fill="#ffbd2e"/>
    <circle cx="{L+140}" cy="{(T+HB)//2}" r="13" fill="#28c941"/>
  </g>

  <!-- vertical tabs joined by tree lines: the first one open, the second waiting for you -->
  <g fill="#bfc9d1">
    <rect x="{line_x-6}" y="{tabs_y[0]}" width="12" height="{tabs_y[2]-tabs_y[0]}" rx="6"/>
    {''.join(f'<rect x="{line_x}" y="{y-6}" width="{chip_x-line_x+6}" height="12" rx="6"/>' for y in tabs_y)}
  </g>
  <g filter="url(#small)">
    <rect x="{chip_x}" y="{tabs_y[0]-chip//2}" width="{chip}" height="{chip}" rx="20" fill="url(#green)"/>
    <rect x="{chip_x}" y="{tabs_y[1]-chip//2}" width="{chip}" height="{chip}" rx="20" fill="url(#chip)"/>
    <rect x="{chip_x}" y="{tabs_y[2]-chip//2}" width="{chip}" height="{chip}" rx="20" fill="url(#chip)"/>
    <circle cx="{chip_x+chip-4}" cy="{tabs_y[1]-chip//2+4}" r="19" fill="url(#amber)" stroke="#ffffff" stroke-width="6"/>
  </g>
  {''.join(f'<rect x="{chip_x+6}" y="{y-chip//2+5}" width="{chip-12}" height="{chip//2-6}" rx="15" fill="#ffffff" fill-opacity="{op}"/>' for y, op in zip(tabs_y, (0.24, 0.45, 0.45)))}

  <!-- the terminal: a command, its output, the prompt with the cursor -->
  <g filter="url(#small)">
    <path d="{chevron(462, tabs_y[0])}" fill="none" stroke="url(#green)" stroke-width="28" stroke-linecap="round" stroke-linejoin="round"/>
    <path d="{chevron(462, tabs_y[2])}" fill="none" stroke="url(#green)" stroke-width="28" stroke-linecap="round" stroke-linejoin="round"/>
    <rect x="550" y="{tabs_y[0]-21}" width="216" height="42" rx="21" fill="url(#bar)"/>
    <rect x="462" y="{tabs_y[1]-21}" width="262" height="42" rx="21" fill="url(#bar)" fill-opacity="0.75"/>
    <rect x="550" y="{tabs_y[2]-33}" width="42" height="66" rx="9" fill="url(#green)"/>
  </g>
</svg>
"""
open(sys.argv[1], "w").write(svg)
