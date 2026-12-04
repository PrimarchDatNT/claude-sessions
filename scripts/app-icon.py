"""Writes assets/app-icon.svg, the Claude Sessions icon: the file manager's dark continuous-corner tile
(same shape, gradient, glow and rim, see ~/Desktop/DE/file-manager/scripts/app-icon.py) holding a green
terminal window: vertical tabs joined by tree lines on the left (one waiting, amber dot), a prompt on the right.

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

tile = squircle(100, 100, 824)
inner = squircle(102, 102, 820)

def rrect(x, y, w, h, r):
    return (f"M{x+r},{y} H{x+w-r} Q{x+w},{y} {x+w},{y+r} V{y+h-r} Q{x+w},{y+h} {x+w-r},{y+h} "
            f"H{x+r} Q{x},{y+h} {x},{y+h-r} V{y+r} Q{x},{y} {x+r},{y} Z")


# Window geometry
L, R, T, B = 212, 812, 262, 782
rad = 44
HB = 334                      # header band bottom
SB = 404                      # sidebar right edge
window = rrect(L, T, R - L, B - T, rad)
header = (f"M{L+rad},{T} H{R-rad} Q{R},{T} {R},{T+rad} V{HB} H{L} V{T+rad} Q{L},{T} {L+rad},{T} Z")
sidebar = f"M{L},{HB} H{SB} V{B} H{L+rad} Q{L},{B} {L},{B-rad} Z"

tabs_y = [418, 520, 622]      # centers of the three tab chips
chip = 66
line_x = 248

svg = f"""<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
  <defs>
    <linearGradient id="tile" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#363c45"/>
      <stop offset="1" stop-color="#16191e"/>
    </linearGradient>
    <radialGradient id="glow" cx="0.5" cy="0.62" r="0.55">
      <stop offset="0" stop-color="#41c77c" stop-opacity="0.22"/>
      <stop offset="1" stop-color="#41c77c" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="rim" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#ffffff" stop-opacity="0.22"/>
      <stop offset="0.5" stop-color="#ffffff" stop-opacity="0.03"/>
      <stop offset="1" stop-color="#ffffff" stop-opacity="0.08"/>
    </linearGradient>
    <linearGradient id="front" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#5ee39a"/>
      <stop offset="1" stop-color="#2fae67"/>
    </linearGradient>
    <linearGradient id="band" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#36ad69"/>
      <stop offset="1" stop-color="#2a9459"/>
    </linearGradient>
    <filter id="tileShadow" x="-20%" y="-20%" width="140%" height="140%">
      <feDropShadow dx="0" dy="10" stdDeviation="12" flood-color="#000" flood-opacity="0.35"/>
    </filter>
    <filter id="soft" x="-20%" y="-20%" width="140%" height="140%">
      <feDropShadow dx="0" dy="8" stdDeviation="12" flood-color="#04140b" flood-opacity="0.5"/>
    </filter>
    <clipPath id="tileClip"><path d="{tile}"/></clipPath>
  </defs>

  <path d="{tile}" fill="url(#tile)" filter="url(#tileShadow)"/>
  <g clip-path="url(#tileClip)">
    <rect x="100" y="100" width="824" height="824" fill="url(#glow)"/>
  </g>
  <path d="{inner}" fill="none" stroke="url(#rim)" stroke-width="4"/>

  <!-- the terminal window -->
  <g filter="url(#soft)">
    <path d="{window}" fill="url(#front)"/>
  </g>
  <path d="{header}" fill="url(#band)"/>
  <g fill="#ffffff" fill-opacity="0.6">
    <circle cx="{L+52}" cy="{(T+HB)//2}" r="11"/>
    <circle cx="{L+90}" cy="{(T+HB)//2}" r="11"/>
    <circle cx="{L+128}" cy="{(T+HB)//2}" r="11"/>
  </g>
  <path d="M{L},{HB} H{R}" stroke="#a4f5c8" stroke-opacity="0.65" stroke-width="4"/>

  <!-- vertical tabs on a slightly darker sidebar, joined by tree lines -->
  <path d="{sidebar}" fill="#0b3a20" fill-opacity="0.16"/>
  <g fill="#ffffff" opacity="0.6">
    <rect x="{line_x-6}" y="{HB+36}" width="12" height="{tabs_y[2]-HB-30}" rx="6"/>
    {''.join(f'<rect x="{line_x}" y="{y-6}" width="{SB-chip-24-line_x+8}" height="12" rx="6"/>' for y in tabs_y)}
  </g>
  {''.join(f'<rect x="{SB-chip-24}" y="{y-chip//2}" width="{chip}" height="{chip}" rx="17" fill="#ffffff" fill-opacity="{op}"/>' for y, op in zip(tabs_y, (0.97, 0.72, 0.72)))}
  <!-- the second tab waits for you -->
  <circle cx="{SB-24}" cy="{tabs_y[1]-chip//2}" r="16" fill="#e8b33c" stroke="#3fbf78" stroke-width="7"/>

  <!-- the terminal: a command, its output, the prompt with the cursor -->
  <g fill="none" stroke="#ffffff" stroke-width="26" stroke-linecap="round" stroke-linejoin="round">
    <path d="M458,{tabs_y[0]-34} L504,{tabs_y[0]} L458,{tabs_y[0]+34}" stroke-opacity="0.95"/>
    <path d="M458,{tabs_y[2]-34} L504,{tabs_y[2]} L458,{tabs_y[2]+34}" stroke-opacity="0.95"/>
  </g>
  <rect x="540" y="{tabs_y[0]-19}" width="216" height="38" rx="19" fill="#ffffff" fill-opacity="0.92"/>
  <rect x="458" y="{tabs_y[1]-19}" width="250" height="38" rx="19" fill="#ffffff" fill-opacity="0.62"/>
  <rect x="540" y="{tabs_y[2]-30}" width="42" height="60" rx="8" fill="#ffffff" fill-opacity="0.95"/>
</svg>
"""
open(sys.argv[1], "w").write(svg)
