"""Makes the Claude Sessions icon from an image-model render: assets/app-icon.png (1024 px, the master the
installers resize), assets/app-icon-512.png (embedded: the macOS window icon) and assets/app-icon-128.png (embedded:
the Linux window and tray icon, small so its decoded copy is 64 KB).

The render: a glossy green ceramic tile with a white app window on it (vertical tabs on the left, a dark
terminal with a green >_ on the right), from Z-Image Turbo (q8, 9 steps, run with mflux on a Mac):
  1. 768 x 768, seed 23, PROMPT below;
  2. that image Lanczos-scaled to 1280 x 1280, then image-to-image at 1280 with strength 0.7 (same prompt and
     seed), which keeps the layout and redraws the detail:
     mflux-generate-z-image-turbo --model z-image-turbo-q8 --prompt "$PROMPT" --width 1280 --height 1280 \\
         --steps 9 --seed 23 --image up1280.png 0.7 --vae-tiling --output render.png

    python3 scripts/app-icon.py render.png      # needs opencv-python and numpy

It cuts the tile out of the light gray background (the convex hull of its saturated or dark pixels, pulled in
a little so no gray fringe is left), scales its longer side to 824 px centered on the 1024 canvas (the macOS
icon grid: 100 px margins), keeps the tile's own outline (square, a narrow bevel), and adds a soft shadow.
"""
import sys

import cv2
import numpy as np

PROMPT = (
    "A single 3D app icon on a plain seamless light gray background, seen straight from the front. On the plain "
    "background lies a thick square glossy ceramic tile in vivid fresh green, like a glazed floor tile: perfectly "
    "flat top face, straight vertical sides, a crisp narrow beveled edge and only slightly rounded corners, "
    "centered and filling most of the frame. On the tile sits a glossy white app window with crisp straight edges "
    "and slightly rounded corners and three small red, yellow and green dots on its top bar; on its left side a "
    "vertical column of three small square tab buttons, the top one green and the other two light gray; on its "
    "right a dark charcoal screen showing the terminal prompt \">_\" in bold bright green. Clean 3D render, glossy "
    "glazed ceramic and plastic materials, crisp straight edges, soft studio lighting, smooth specular "
    "highlights, vibrant saturated colors, high detail."
)


def tile_mask(rgb):
    """255 inside the tile, antialiased edge; the tile is the largest saturated or dark blob, its hull filled."""
    hsv = cv2.cvtColor(rgb, cv2.COLOR_RGB2HSV)
    m = ((hsv[..., 1] > 45) | (hsv[..., 2] < 150)).astype(np.uint8)
    m = cv2.morphologyEx(m, cv2.MORPH_OPEN, np.ones((5, 5), np.uint8))
    _, lab, stats, _ = cv2.connectedComponentsWithStats(m, 8)
    m = (lab == 1 + int(np.argmax(stats[1:, cv2.CC_STAT_AREA]))).astype(np.uint8)
    cnts, _ = cv2.findContours(m, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_NONE)
    out = np.zeros(m.shape, np.uint8)
    cv2.drawContours(out, [cv2.convexHull(np.vstack(cnts))], -1, 255, thickness=cv2.FILLED, lineType=cv2.LINE_AA)
    k = max(1, rgb.shape[0] // 640)  # ~2 px in at 1280
    return cv2.erode(out, cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (2 * k + 1, 2 * k + 1)))


def icon(rgb):
    """The 1024 px RGBA icon (straight alpha) from a render."""
    m = tile_mask(rgb)
    x, y, w, h = cv2.boundingRect((m > 127).astype(np.uint8))
    s = 824 / max(w, h)
    M = np.array([[s, 0, 512 - (x + w / 2) * s], [0, s, 512 - (y + h / 2) * s]], np.float32)
    down = s < 1
    col = cv2.warpAffine(rgb, M, (1024, 1024), flags=cv2.INTER_AREA if down else cv2.INTER_LANCZOS4,
                         borderMode=cv2.BORDER_REPLICATE).astype(np.float32)
    a = cv2.warpAffine(m, M, (1024, 1024), flags=cv2.INTER_AREA if down else cv2.INTER_LINEAR).astype(np.float32) / 255
    shadow = cv2.GaussianBlur(np.roll(a, 12, axis=0), (0, 0), 14) * 0.28  # 12 px down, black
    A = a + shadow * (1 - a)
    rgb_out = np.where(A[..., None] > 1e-4, col * (a / np.maximum(A, 1e-4))[..., None], 0)
    return np.dstack([np.clip(rgb_out, 0, 255), np.clip(A * 255, 0, 255)]).round().astype(np.uint8)


def main(render):
    rgb = cv2.cvtColor(cv2.imread(render), cv2.COLOR_BGR2RGB)
    big = cv2.cvtColor(icon(rgb), cv2.COLOR_RGBA2BGRA)
    cv2.imwrite("assets/app-icon.png", big, [cv2.IMWRITE_PNG_COMPRESSION, 9])
    small(big, 512)
    small(big, 128)


def small(big, n):
    """assets/app-icon-N.png from the master"""
    # premultiplied for the downscale, so the transparent edge doesn't pull in black
    f = big.astype(np.float32)
    f[..., :3] *= f[..., 3:] / 255
    f = cv2.resize(f, (n, n), interpolation=cv2.INTER_AREA)
    f[..., :3] /= np.maximum(f[..., 3:], 1e-3) / 255
    cv2.imwrite(f"assets/app-icon-{n}.png", np.clip(f, 0, 255).round().astype(np.uint8), [cv2.IMWRITE_PNG_COMPRESSION, 9])


if __name__ == "__main__":
    main(sys.argv[1])
