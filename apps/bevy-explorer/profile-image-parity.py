#!/usr/bin/env python3
"""Compare the avatar renderer's profile pictures with production's, by hand.

For each profile it fetches the active profile entity from a catalyst, takes the production
service's input from it (`avatars[0].avatar` of the raw content entity), fetches production's
`face.png` and `body.png` for that entity, renders the same avatar with an `avatar_render`
binary, and measures how the two silhouettes differ in framing and at the edges:

  fit     the uniform scale and translation that map the renderer's silhouette onto production's with
          the largest overlap (intersection over union), and the overlap without and with them
  edges   partially transparent pixels per edge pixel, and the colour of those pixels divided by
          their opaque neighbours (equals the alpha when the RGB is premultiplied, 1 when straight)

Brightness and colour are not compared: the renderer's pictures are lit as the Backpack preview, not
as production's. Nothing is built or rendered unless --avatar-render is given; with --prod and
--bevy folders it compares pictures that exist. Writes result.json and one sheet per profile
(prod | renderer | silhouette overlap; face above body) to --out. Exit codes: 0, everything measured and
within every tolerance given; 1, a tolerance given on the command line is exceeded; 2, anything that
stopped a measurement: a usage error, a failed fetch or render, a picture that is missing, malformed or
the wrong size. The offset reported and gated is where the renderer's picture centre lands on
production's, so a centred render that is 1% small has no offset.

The Python standard library only: PNGs are decoded here and the fit is a coarse-to-fine search over
bit-packed silhouettes.

  python3 profile-image-parity.py --out DIR --avatar-render dist/avatar_render --address 0x... \\
      --max-scale-error 0.02 --max-offset 3
  python3 profile-image-parity.py --out DIR --prod DIR/prod --bevy DIR/bevy --bevy-4x DIR/bevy-4x
"""
import argparse
import functools
from http import client as http_client
import itertools
import json
import operator
import os
import re
import shutil
import struct
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
SHOTS = {'face': (256, 256), 'body': (256, 512)}
SUPERSAMPLE = 4
SCALES = (0.6, 2.2)
ALPHA_BINS = ((1, 85), (86, 170), (171, 254))
USER_AGENT = 'profile-image-parity'


# PNG ------------------------------------------------------------------------------------------

class Picture:
    """An 8-bit RGBA picture: `rgba` holds width * height * 4 bytes, row after row."""

    def __init__(self, width, height, rgba):
        self.width, self.height, self.rgba = width, height, bytes(rgba)

    @property
    def alpha(self):
        return self.rgba[3::4]


def _paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    return a if pa <= pb and pa <= pc else b if pb <= pc else c


def _unfilter(kind, row, prior, stride):
    """The row of a scanline whose filter type is `kind`; `stride` is the bytes of one pixel."""
    if kind == 0:
        return row
    if kind == 2:
        return bytearray((x + y) & 255 for x, y in zip(row, prior))
    if kind == 1 and stride == 1:
        return bytearray(itertools.accumulate(row, lambda x, y: (x + y) & 255))
    out = bytearray(row)
    for i in range(len(out)):
        left = out[i - stride] if i >= stride else 0
        up = prior[i]
        if kind == 1:
            out[i] = (out[i] + left) & 255
        elif kind == 3:
            out[i] = (out[i] + (left + up) // 2) & 255
        elif kind == 4:
            out[i] = (out[i] + _paeth(left, up, prior[i - stride] if i >= stride else 0)) & 255
        else:
            raise ValueError(f'unknown PNG filter {kind}')
    return out


def _chunks(data):
    if data[:8] != b'\x89PNG\r\n\x1a\n':
        raise ValueError('not a PNG')
    at = 8
    while at + 8 <= len(data):
        size, name = struct.unpack('>I4s', data[at:at + 8])
        yield name, data[at + 8:at + 8 + size]
        at += 12 + size


def decode_png(data, alpha_only=False):
    """(width, height, bytes): RGBA for a Picture, or just the alpha when `alpha_only`.

    A picture that is malformed or not supported raises ValueError.

    8-bit, not interlaced, any colour type. The alpha of a large picture is unfiltered on its own
    (the filters act on each byte column separately), which is much faster than decoding the colour.
    """
    try:
        return _decode(data, alpha_only)
    except (struct.error, zlib.error, IndexError, KeyError) as error:
        raise ValueError(f'malformed PNG ({type(error).__name__}: {error})') from None


def _decode(data, alpha_only):
    header, idat, palette, trns = None, [], None, None
    for name, body in _chunks(data):
        if name == b'IHDR':
            if len(body) != 13:
                raise ValueError('malformed PNG (the header is not 13 bytes)')
            header = struct.unpack('>IIBBBBB', body)
        elif name == b'IDAT':
            idat.append(body)
        elif name == b'PLTE':
            palette = body
        elif name == b'tRNS':
            trns = body
    if header is None:
        raise ValueError('PNG without a header')
    width, height, depth, kind, _, _, interlace = header
    if depth != 8 or interlace:
        raise ValueError('only 8-bit PNGs that are not interlaced are supported')
    if kind not in (0, 2, 3, 4, 6):
        raise ValueError(f'unsupported PNG colour type {kind}')
    if trns is not None and kind in (0, 2):
        # a colour key: the pixels of one colour are transparent. Both renderers write RGBA, so it is refused
        # rather than read wrongly
        raise ValueError('unsupported PNG (a transparent colour on a grey or RGB picture; use RGBA)')
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[kind]
    raw = zlib.decompress(b''.join(idat))
    line = width * channels + 1
    if len(raw) < line * height:
        raise ValueError('PNG data is short')
    only = 3 if alpha_only and kind == 6 else 1 if alpha_only and kind == 4 else None
    if alpha_only and only is None and kind in (0, 2):
        return width, height, b'\xff' * (width * height)
    stride = 1 if only is not None else channels
    prior = bytes(width if only is not None else width * channels)
    rows = []
    for y in range(height):
        scan = raw[y * line:(y + 1) * line]
        body = scan[1 + only::channels] if only is not None else scan[1:]
        prior = bytes(_unfilter(scan[0], bytearray(body), prior, stride))
        rows.append(prior)
    pixels = b''.join(rows)
    if only is not None:
        return width, height, pixels
    if kind == 6:
        rgba = pixels
    elif kind == 2:
        rgba = bytearray(width * height * 4)
        for c in range(3):
            rgba[c::4] = pixels[c::3]
        rgba[3::4] = b'\xff' * (width * height)
    elif kind == 0 or kind == 4:
        rgba = bytearray(width * height * 4)
        for c in range(3):
            rgba[c::4] = pixels[0::channels]
        rgba[3::4] = pixels[1::2] if kind == 4 else b'\xff' * (width * height)
    else:
        if palette is None:
            raise ValueError('palette PNG without a palette')
        if len(palette) % 3:
            raise ValueError('malformed PNG (the palette is not a whole number of RGB entries)')
        colours = [palette[i:i + 3] + b'\xff' for i in range(0, len(palette), 3)]
        if pixels and max(pixels) >= len(colours):
            raise ValueError('malformed PNG (a pixel names a palette entry that does not exist)')
        for i, a in enumerate(trns or b''):
            colours[i] = colours[i][:3] + bytes([a])
        rgba = b''.join(colours[i] for i in pixels)
    if alpha_only:
        return width, height, bytes(rgba[3::4])
    return width, height, bytes(rgba)


def read_picture(path, alpha_only=False):
    width, height, data = decode_png(Path(path).read_bytes(), alpha_only)
    return (width, height, data) if alpha_only else Picture(width, height, data)


def encode_png(width, height, rgba):
    def chunk(name, body):
        return struct.pack('>I', len(body)) + name + body + struct.pack('>I', zlib.crc32(name + body))
    stride = width * 4
    raw = b''.join(b'\x00' + bytes(rgba[y * stride:(y + 1) * stride]) for y in range(height))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(raw, 6)) + chunk(b'IEND', b''))


# Silhouettes as bit rows -----------------------------------------------------------------------

def threshold_rows(alpha, width, height, threshold=127):
    """One integer per row, bit x set where alpha > threshold."""
    table = bytes(ord('1') if v > threshold else ord('0') for v in range(256))
    return [int(alpha[y * width:(y + 1) * width].translate(table)[::-1], 2) for y in range(height)]


def close_rows(rows, width, radius):
    """Morphological closing by a (2 radius + 1) square, treating the outside of the picture as set
    when eroding so that a silhouette cut by the frame keeps its cut edge."""
    if radius <= 0:
        return rows
    full = (1 << width) - 1

    def sideways(op, row, fill):
        acc = row
        for i in range(1, radius + 1):
            low, high = (1 << i) - 1, ((1 << i) - 1) << (width - i) if i < width else full
            left = ((row << i) & full) | (low if fill else 0)
            right = (row >> i) | (high if fill else 0)
            acc = op(op(acc, left), right)
        return acc

    def vertical(op, items, fill):
        pad = [full if fill else 0] * radius
        padded = pad + items + pad
        return [functools.reduce(op, padded[y:y + 2 * radius + 1]) for y in range(len(items))]

    wide = [sideways(operator.or_, r, False) & full for r in rows]
    grown = vertical(operator.or_, wide, False)
    thin = [sideways(operator.and_, r, True) & full for r in grown]
    return vertical(operator.and_, thin, True)


def runs_of(row):
    """The [start, end) pixel runs of a bit row."""
    text = bin(row)[:1:-1]
    return [(m.start(), m.end()) for m in re.finditer('1+', text)]


class Silhouette:
    """A mask kept as runs per row, so it can be resampled at any scale cheaply.

    `k` is how many mask pixels make one picture pixel: 4 for a picture rendered at 4x per side.
    """

    def __init__(self, rows, width, k=1):
        self.rows, self.width, self.k = rows, width, k
        self.runs = [runs_of(r) for r in rows]
        self.height = len(rows)
        self.area = sum(r.bit_count() for r in rows) / (k * k)

    @classmethod
    def from_alpha(cls, alpha, width, height, k=1, close=0):
        rows = threshold_rows(alpha, width, height)
        return cls(close_rows(rows, width, close * k), width, k)

    def raster(self, scale, res):
        """Bit rows of the mask scaled by `scale`, on a grid of `res` cells per picture pixel."""
        unit = scale * res / self.k
        count = max(1, round(self.height * unit))
        cache, out = {}, []
        for j in range(count):
            src = min(self.height - 1, int((j + 0.5) / unit))
            if src not in cache:
                value = 0
                for a, b in self.runs[src]:
                    a, b = round(a * unit), round(b * unit)
                    if b > a:
                        value |= ((1 << (b - a)) - 1) << a
                cache[src] = value
            out.append(cache[src])
        return out


# The fit ---------------------------------------------------------------------------------------

def _best_shift(target, cells_wide, source, dxs, dys):
    """(overlap, dx, dy) with the largest intersection over union for shifts in dxs by dys.

    The union counts only the part of `source` inside the picture, as a picture cannot show the rest.
    """
    height, rows = len(target), len(source)
    margin = -min(0, min(dxs))
    canvas = ((1 << cells_wide) - 1) << margin
    shifted_target = [t << margin for t in target]
    target_area = sum(t.bit_count() for t in target)
    best = (-1.0, 0, 0)
    for dx in dxs:
        moved = [r << (dx + margin) for r in source]
        inside = [0] + list(itertools.accumulate(v.bit_count() for v in (m & canvas for m in moved)))
        for dy in dys:
            a, b = max(0, dy), min(height, dy + rows)
            if b <= a:
                continue
            inter = sum(map(int.bit_count, map(operator.and_, moved[a - dy:b - dy], shifted_target[a:b])))
            union = inside[b - dy] - inside[a - dy] + target_area - inter
            if union and inter / union > best[0]:
                best = (inter / union, dx, dy)
    return best


def _stage(target_sil, source_sil, picture_size, res, candidates, scale_step, scale_half, cells_half, top):
    """Search around each candidate (scale, dx, dy in picture pixels) on a grid of `res` cells per pixel."""
    target = target_sil.raster(1.0, res)
    wide = max(1, round(picture_size[0] * res))
    found = []
    for scale, dx, dy in candidates:
        steps = int(round(scale_half / scale_step))
        for i in range(-steps, steps + 1):
            s = scale + i * scale_step
            if not SCALES[0] - 1e-9 <= s <= SCALES[1] + 1e-9:
                continue
            raster = source_sil.raster(s, res)
            cx, cy = round(dx * res), round(dy * res)
            iou, bx, by = _best_shift(target, wide, raster, range(cx - cells_half, cx + cells_half + 1),
                                      range(cy - cells_half, cy + cells_half + 1))
            found.append((iou, s, bx / res, by / res))
    return _distinct(found, scale_step, 1.0 / res, top)


def _distinct(found, scale_step, shift_step, top):
    kept = []
    for item in sorted(found, reverse=True):
        if all(abs(item[1] - o[1]) > 2 * scale_step or abs(item[2] - o[2]) > 3 * shift_step
               or abs(item[3] - o[3]) > 3 * shift_step for o in kept):
            kept.append(item)
        if len(kept) == top:
            break
    return kept


def best_fit(prod, bevy, picture_size):
    """The scale s and shift (dx, dy), in picture pixels, with `prod = s * bevy + (dx, dy)` of largest overlap.

    `prod` and `bevy` are Silhouettes. Returns a dict with the scale, dx, dy and `overlap_after`; the
    shift is found to half a pixel and the scale to 0.002; `centre_dx`, `centre_dy` is the shift of the
    picture centre, (scale - 1) * centre + (dx, dy). The search is coarse to fine: a grid of
    8 pixels per cell over the whole range of scales and shifts, then 2 pixels, 1 pixel and half a
    pixel around the best few candidates.
    """
    if not prod.area or not bevy.area:
        raise ValueError('an empty silhouette cannot be fitted')
    width, height = picture_size
    res = 1 / 8
    target = prod.raster(1.0, res)
    wide = max(1, round(width * res))
    found = []
    step = 0.025
    for i in range(int(round((SCALES[1] - SCALES[0]) / step)) + 1):
        s = SCALES[0] + i * step
        raster = bevy.raster(s, res)
        shape = max(r.bit_length() for r in raster)
        dxs = range(-int(shape * 0.75), int(wide * 0.75) + 1)
        dys = range(-int(len(raster) * 0.75), int(len(target) * 0.75) + 1)
        iou, dx, dy = _best_shift(target, wide, raster, dxs, dys)
        found.append((iou, s, dx / res, dy / res))
    candidates = [c[1:] for c in _distinct(found, step, 1 / res, 3)]
    for res, scale_step, scale_half, cells_half, top in ((0.5, 0.0125, 0.05, 5, 3), (1.0, 0.004, 0.02, 3, 2),
                                                          (2.0, 0.002, 0.008, 3, 1)):
        best = _stage(prod, bevy, picture_size, res, candidates, scale_step, scale_half, cells_half, top)
        candidates = [c[1:] for c in best]
    iou, scale, dx, dy = best[0]
    # `dx`, `dy` anchor the transform at the top-left corner; where the picture centre lands is what
    # tells a shifted render from one that is only a little too small or large
    return {'scale': round(scale, 3), 'dx': dx, 'dy': dy,
            'centre_dx': round((scale - 1) * width / 2 + dx, 2), 'centre_dy': round((scale - 1) * height / 2 + dy, 2),
            'overlap_after': round(iou, 4)}


def overlap(rows_a, rows_b):
    """Intersection over union of two bit-row masks of the same size."""
    inter = sum(map(int.bit_count, map(operator.and_, rows_a, rows_b)))
    union = sum(map(int.bit_count, map(operator.or_, rows_a, rows_b)))
    return inter / union if union else 0.0


# Edges -----------------------------------------------------------------------------------------

def edge_stats(picture):
    """Edge figures of one picture.

    `partial_per_edge`: pixels with 0 < alpha < 255 per edge pixel, an edge pixel being an alpha > 127
    pixel with a 4-neighbour inside the picture that is not. `colour_ratio` by alpha bin: the grey
    value of such partial pixels divided by the mean grey of the opaque pixels (alpha 255) in their
    5x5 neighbourhood, taken where at least four exist and their grey is above 40. Premultiplied
    RGB gives a ratio equal to the alpha, straight RGB gives 1. `transparent_rgb_nonzero`: the share of
    alpha-0 pixels whose RGB is not 0.
    """
    w, h, a = picture.width, picture.height, picture.alpha
    r, g, b = picture.rgba[0::4], picture.rgba[1::4], picture.rgba[2::4]
    full = (1 << w) - 1
    rows = threshold_rows(a, w, h)
    edge = 0
    for y, m in enumerate(rows):
        up, down = rows[y - 1] if y else full, rows[y + 1] if y + 1 < h else full
        edge += (m & ~(((m << 1) | 1) & ((m >> 1) | (1 << (w - 1))) & up & down & full)).bit_count()
    partial = len(a) - a.count(0) - a.count(255)
    grey = [(299 * r[i] + 587 * g[i] + 114 * b[i]) / 1000 for i in range(w * h)]
    bins = {f'{lo}-{hi}': [] for lo, hi in ALPHA_BINS}
    for i in (i for i, v in enumerate(a) if 0 < v < 255):
        y, x = divmod(i, w)
        total = count = 0
        for yy in range(max(0, y - 2), min(h, y + 3)):
            base = yy * w
            for xx in range(max(0, x - 2), min(w, x + 3)):
                if a[base + xx] == 255:
                    total += grey[base + xx]
                    count += 1
        if count >= 4 and total / count > 40:
            for lo, hi in ALPHA_BINS:
                if lo <= a[i] <= hi:
                    bins[f'{lo}-{hi}'].append((a[i] / 255, grey[i] / (total / count)))
    ratios = {}
    for name, items in bins.items():
        if len(items) >= 20:
            ratios[name] = {'pixels': len(items), 'mean_alpha': round(sum(p[0] for p in items) / len(items), 3),
                            'colour_ratio': round(sum(p[1] for p in items) / len(items), 3)}
    clear = [i for i, v in enumerate(a) if v == 0]
    return {'partial_per_edge': round(partial / edge, 3) if edge else None, 'partial_pixels': partial,
            'edge_pixels': edge, 'colour_ratio': ratios,
            'transparent_rgb_nonzero': round(sum(1 for i in clear if r[i] or g[i] or b[i]) / len(clear), 4) if clear else None}


def encoding_of(ratios):
    """'premultiplied', 'straight' or 'other': which the colour ratios by alpha bin are closest to."""
    if not ratios:
        return None
    weight = sum(v['pixels'] for v in ratios.values())
    to_alpha = sum(abs(v['colour_ratio'] - v['mean_alpha']) * v['pixels'] for v in ratios.values()) / weight
    to_one = sum(abs(v['colour_ratio'] - 1) * v['pixels'] for v in ratios.values()) / weight
    best, name = min((to_alpha, 'premultiplied'), (to_one, 'straight'))
    return name if best <= 0.1 else 'other'


# Tolerances ------------------------------------------------------------------------------------

def violations(entry, limits):
    """The tolerances in `limits` (an argparse namespace) that one measured picture exceeds."""
    out, fit = [], entry['fit']
    if limits.max_scale_error is not None and abs(fit['scale'] - 1) > limits.max_scale_error:
        out.append(f"scale {fit['scale']} is further than {limits.max_scale_error} from 1")
    if limits.max_offset is not None and max(abs(fit['centre_dx']), abs(fit['centre_dy'])) > limits.max_offset:
        out.append(f"centre offset ({fit['centre_dx']}, {fit['centre_dy']}) px is further than {limits.max_offset} px")
    if limits.min_overlap_before is not None and fit['overlap_before'] < limits.min_overlap_before:
        out.append(f"overlap {fit['overlap_before']} before the fit is under {limits.min_overlap_before}")
    if limits.min_overlap_after is not None and fit['overlap_after'] < limits.min_overlap_after:
        out.append(f"overlap {fit['overlap_after']} after the fit is under {limits.min_overlap_after}")
    prod, bevy = entry['edges']['prod'], entry['edges']['bevy']
    if limits.max_edge_delta is not None and None in (prod['partial_per_edge'], bevy['partial_per_edge']):
        out.append('edge width not measured (a picture has no edge pixels), so --max-edge-delta cannot pass')
    elif limits.max_edge_delta is not None:
        delta = abs(bevy['partial_per_edge'] - prod['partial_per_edge'])
        if delta > limits.max_edge_delta:
            out.append(f"partial pixels per edge pixel {bevy['partial_per_edge']} differs from prod's "
                       f"{prod['partial_per_edge']} by more than {limits.max_edge_delta}")
    if limits.expect_encoding is not None:
        got = entry['edges']['bevy_encoding']
        wanted = limits.expect_encoding
        err = max((abs(v['colour_ratio'] - (v['mean_alpha'] if wanted == 'premultiplied' else 1))
                   for v in bevy['colour_ratio'].values()), default=None)
        if err is None or err > limits.max_encoding_error:
            out.append(f'edge colour is {got} (largest gap to {wanted}: {err}), '
                       f'tolerance {limits.max_encoding_error}')
    return out


# Sheets ----------------------------------------------------------------------------------------

def over_grey(picture, grey=128):
    out = bytearray()
    rgba = picture.rgba
    for i in range(0, len(rgba), 4):
        a = rgba[i + 3]
        out += bytes(((rgba[i + c] * a + grey * (255 - a)) // 255 for c in range(3))) + b'\xff'
    return bytes(out)


def overlay_pixels(prod_rows, bevy_rows, width):
    """Production only red, renderer only cyan, both white, neither dark."""
    out = bytearray()
    for p, b in zip(prod_rows, bevy_rows):
        for x in range(width):
            pp, bb = p >> x & 1, b >> x & 1
            out += bytes((235, 235, 235, 255) if pp and bb else (230, 60, 60, 255) if pp
                         else (60, 200, 230, 255) if bb else (40, 40, 40, 255))
    return bytes(out)


def blow_up(rgba, width, height, factor=2):
    rows = []
    for y in range(height):
        line = b''.join(rgba[(y * width + x) * 4:(y * width + x) * 4 + 4] * factor for x in range(width))
        rows += [line] * factor
    return b''.join(rows)


def sheet(cells):
    """A grid of equally wide cells, `cells` being a list of rows of (width, height, rgba) cells."""
    gap = 6
    width = sum(c[0] for c in cells[0]) + gap * (len(cells[0]) - 1)
    lines = []
    for row in cells:
        tall = max(c[1] for c in row)
        for y in range(tall):
            line = []
            for c in row:
                line.append(c[2][y * c[0] * 4:(y + 1) * c[0] * 4] if y < c[1] else bytes((20, 20, 20, 255)) * c[0])
            lines.append((bytes((20, 20, 20, 255)) * gap).join(line))
        lines += [bytes((20, 20, 20, 255)) * width] * gap
    lines = lines[:-gap]
    return width, len(lines), b''.join(lines)


# Fetching and payloads -------------------------------------------------------------------------

def http(url, data=None, retries=3, timeout=60):
    request = urllib.request.Request(url, data=data, headers={'User-Agent': USER_AGENT, 'Content-Type': 'application/json'})
    for attempt in range(retries):
        try:
            with urllib.request.urlopen(request, timeout=timeout) as reply:
                return reply.read()
        except urllib.error.HTTPError as error:
            if error.code in (400, 401, 403, 404) or attempt == retries - 1:
                raise
        except (urllib.error.URLError, http_client.HTTPException, OSError):
            # a refused or reset connection, a timeout, a body that ends before its Content-Length
            if attempt == retries - 1:
                raise
        time.sleep(1 + attempt)


def profile_from_entity(entity):
    """(entity id, the avatar object) of a raw profile content entity, as the production service takes it."""
    avatars = (entity.get('metadata') or {}).get('avatars') or []
    if not avatars or 'avatar' not in avatars[0]:
        raise ValueError('the entity has no avatars[0].avatar')
    if not isinstance(entity.get('id'), str):
        raise ValueError('the entity has no id')
    return entity['id'], avatars[0]['avatar']


def fetch_profile(catalyst, address):
    """The active profile entity of a wallet: POST {catalyst}/content/entities/active."""
    body = json.dumps({'pointers': [address.lower()]}).encode()
    entities = json.loads(http(f'{catalyst.rstrip("/")}/content/entities/active', body))
    entities = [e for e in entities if e.get('type', 'profile') == 'profile']
    if not entities:
        raise ValueError('no active profile entity')
    return profile_from_entity(max(entities, key=lambda e: e.get('timestamp', 0)))


def read_profile_list(path):
    """Profiles from a file: a JSON list of {"entity", "avatar", "label"?} objects, or addresses one per line."""
    text = Path(path).read_text(encoding='utf-8-sig')
    if text.lstrip().startswith('['):
        items = json.loads(text)
        return [{'label': item.get('label'), 'entity': item['entity'], 'avatar': item['avatar']} if isinstance(item, dict)
                else {'address': item} for item in items]
    lines = (line.split('#')[0].strip() for line in text.splitlines())
    return [{'address': line} for line in lines if line]


def complete_png(data):
    """Whether `data` starts with the PNG signature and ends with the IEND chunk."""
    return data[:8] == b'\x89PNG\r\n\x1a\n' and data[-8:-4] == b'IEND'


def fetch_reference(reference, entity, cache, prod_dir, label):
    """Production's pictures of one entity, into `prod_dir` as `<label>_<shot>.png`.

    The download is kept in `cache` under the entity id, so a label that names another profile on a later
    run never meets an earlier profile's pictures, and a picture that is already there is not fetched again.
    Only a complete PNG is kept: it is checked, written beside its final name and renamed into place, and a
    cached file that is not a complete PNG is fetched again.
    """
    if not re.fullmatch(r'[A-Za-z0-9]+', entity):
        raise ValueError(f'{entity!r} is not an entity id')
    cache.mkdir(parents=True, exist_ok=True)
    for shot in SHOTS:
        kept = cache / f'{entity}_{shot}.png'
        if not (kept.exists() and complete_png(kept.read_bytes())):
            url = f"{reference.rstrip('/')}/entities/{entity}/{shot}.png"
            data = http(url)
            if not complete_png(data):
                raise ValueError(f'{url} did not return a complete PNG ({len(data)} bytes)')
            part = kept.with_name(kept.name + '.part')
            try:
                part.write_bytes(data)
                os.replace(part, kept)
            finally:
                part.unlink(missing_ok=True)
        shutil.copyfile(kept, prod_dir / f'{label}_{shot}.png')


def build_payload(profiles, catalyst, folders, supersample=SUPERSAMPLE):
    """The `avatar_render --avatars` file: one entry per profile and size.

    `profiles` are {"label", "entity", "avatar"}; `folders` maps a size factor (1 and, with
    `supersample`, that factor) to the folder its pictures go to, as `<label>_face.png` and `<label>_body.png`.
    """
    entries = []
    for factor, folder in folders.items():
        for p in profiles:
            face, body = SHOTS['face'], SHOTS['body']
            entries.append({'entity': p['entity'],
                            'destPath': str(Path(folder) / f"{p['label']}_body.png"),
                            'width': body[0] * factor, 'height': body[1] * factor,
                            'faceDestPath': str(Path(folder) / f"{p['label']}_face.png"),
                            'faceWidth': face[0] * factor, 'faceHeight': face[1] * factor,
                            'avatar': p['avatar']})
    return {'baseUrl': catalyst.rstrip('/') + '/content', 'payload': entries}


def assign_labels(profiles):
    """Give each profile its label, `p1`, `p2`... by position unless it brings one. A label becomes part of
    file names, so it may hold only letters, digits, `.`, `_` and `-`, and not start with a dot."""
    taken = set()
    for i, p in enumerate(profiles, 1):
        p['label'] = p.get('label') or f'p{i}'
        if not isinstance(p['label'], str) or not re.fullmatch(r'[A-Za-z0-9_-][A-Za-z0-9._-]*', p['label']):
            raise ValueError(f"label {p['label']!r} is not usable in a file name")
        if p['label'] in taken:
            raise ValueError(f"label {p['label']} is used twice")
        taken.add(p['label'])
    return profiles


# The run ---------------------------------------------------------------------------------------

def measure(label, shot, prod_path, bevy_path, bevy_big_path, close):
    size = SHOTS[shot]
    prod, bevy = read_picture(prod_path), read_picture(bevy_path)
    if (prod.width, prod.height) != size or (bevy.width, bevy.height) != size:
        raise ValueError(f'{label} {shot}: pictures must be {size[0]}x{size[1]}, got '
                         f'{prod.width}x{prod.height} and {bevy.width}x{bevy.height}')
    prod_sil = Silhouette.from_alpha(prod.alpha, *size, close=close)
    big = None
    if bevy_big_path and Path(bevy_big_path).exists():
        w, h, alpha = read_picture(bevy_big_path, alpha_only=True)
        factor = w // size[0]
        if (w, h) != (size[0] * factor, size[1] * factor) or factor < 1:
            raise ValueError(f'{label} {shot}: the large picture is {w}x{h}, not a whole multiple of {size}')
        big = Silhouette.from_alpha(alpha, w, h, k=factor, close=close)
    bevy_sil = big or Silhouette.from_alpha(bevy.alpha, *size, close=close)
    started = time.monotonic()
    fit = best_fit(prod_sil, bevy_sil, size)
    fit['seconds'] = round(time.monotonic() - started, 2)
    one = Silhouette.from_alpha(bevy.alpha, *size, close=close)
    fit['overlap_before'] = round(overlap(prod_sil.rows, one.rows), 4)
    fit['fitted_from'] = f'{big.k}x picture' if big else '1x picture'
    prod_edges, bevy_edges = edge_stats(prod), edge_stats(bevy)
    entry = {'fit': {k: fit[k] for k in ('scale', 'dx', 'dy', 'centre_dx', 'centre_dy', 'overlap_before', 'overlap_after', 'fitted_from', 'seconds')},
             'edges': {'prod': prod_edges, 'bevy': bevy_edges, 'prod_encoding': encoding_of(prod_edges['colour_ratio']),
                       'bevy_encoding': encoding_of(bevy_edges['colour_ratio'])}}
    return entry, prod, bevy, prod_sil, one


def write_sheet(path, label, shots):
    rows = []
    for shot, (prod, bevy, prod_sil, bevy_sil) in shots.items():
        w, h = prod.width, prod.height
        rows.append([(w * 2, h * 2, blow_up(over_grey(prod), w, h)), (w * 2, h * 2, blow_up(over_grey(bevy), w, h)),
                     (w * 2, h * 2, blow_up(overlay_pixels(prod_sil.rows, bevy_sil.rows, w), w, h))])
    width, height, data = sheet(rows)
    Path(path).write_bytes(encode_png(width, height, data))


def render(binary, payload, catalyst, log):
    command = [str(binary), '--avatars', str(payload), '--realm', catalyst, '--content-server', catalyst]
    with open(log, 'wb') as out:
        return subprocess.run(command, stdout=out, stderr=subprocess.STDOUT).returncode


def parse_arguments(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--out', required=True, type=Path, help='folder for result.json, sheets and fetched or rendered pictures')
    p.add_argument('--address', action='append', default=[], help='wallet address; repeat for several')
    p.add_argument('--profiles', type=Path, help='file of addresses, one per line, or JSON [{"entity", "avatar", "label"?}]')
    p.add_argument('--catalyst', default='https://peer.decentraland.org', help='catalyst root for profiles and the renderer')
    p.add_argument('--reference', default='https://profile-images.decentraland.org', help="production's picture service")
    p.add_argument('--avatar-render', type=Path, help='avatar_render binary or wrapper; without it only existing pictures are compared')
    p.add_argument('--prod', type=Path, help='folder of production pictures <label>_face.png, _body.png (default OUT/prod)')
    p.add_argument('--bevy', type=Path, help='folder of renderer pictures (default OUT/bevy)')
    p.add_argument('--bevy-4x', type=Path, dest='bevy_big', help=f'renderer pictures at {SUPERSAMPLE}x per side, the fit source (default OUT/bevy-4x unless --bevy is given; without it the fit uses the 1x pictures)')
    p.add_argument('--no-large', action='store_true', help=f'do not render the {SUPERSAMPLE}x pictures')
    p.add_argument('--shots', default='face,body', help='shots to measure, from face and body (default both)')
    p.add_argument('--close', type=int, default=0, metavar='PX', help='close gaps of this many pixels in the silhouettes before fitting, for wireframe avatars')
    g = p.add_argument_group('tolerances; exit 1 when one given is exceeded')
    g.add_argument('--max-scale-error', type=float, help='largest |scale - 1|; the plan asks for 0.02 on faces, 0.01 on bodies')
    g.add_argument('--max-offset', type=float, help="largest shift of the picture centre in x or y, in pixels")
    g.add_argument('--min-overlap-before', type=float, help='smallest overlap with no fit')
    g.add_argument('--min-overlap-after', type=float, help='smallest overlap after the fit')
    g.add_argument('--max-edge-delta', type=float, help="largest difference of partial pixels per edge pixel from production's")
    g.add_argument('--expect-encoding', choices=('premultiplied', 'straight'), help='edge colour the renderer must have')
    g.add_argument('--max-encoding-error', type=float, default=0.03, help='largest gap between the edge colour ratio and its target (default 0.03)')
    g.add_argument('--ignore', action='append', default=[], metavar='LABEL/SHOT', help='measure but do not gate, e.g. p1/face; repeat')
    args = p.parse_args(argv)
    args.shots = args.shots.split(',')
    if not args.shots or any(shot not in SHOTS for shot in args.shots):
        p.error(f"--shots takes {' and '.join(SHOTS)}, separated by commas")
    return args


# avatar_render's exit when every failure was a file it could not download, which a later run may pass
DOWNLOAD_FAILED_EXIT = 4


def blamed_profiles(log_text, profiles):
    """The labels of the profiles whose entity id a renderer log names."""
    return [p['label'] for p in profiles if p['entity'] in log_text]


def main(argv=None):
    """The exit code: 0, 1 or 2 as in the module docstring. A usage error exits 2 through argparse, and
    whatever else goes wrong ends in a message and 2, never in a traceback, which would exit 1."""
    args = parse_arguments(argv)
    try:
        return run(args)
    except KeyboardInterrupt:
        raise
    except Exception as error:
        print(f'error: {type(error).__name__}: {error}', file=sys.stderr)
        return 2


def run(args):
    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    prod_dir, bevy_dir = args.prod or out / 'prod', args.bevy or out / 'bevy'
    # without the large pictures nothing may be fitted from a folder an earlier run left
    # a folder of 1x pictures named with --bevy has no large pictures beside it unless --bevy-4x names them
    big_dir = None if args.no_large else args.bevy_big or (None if args.bevy else out / 'bevy-4x')
    profiles = [{'address': a} for a in args.address] + (read_profile_list(args.profiles) if args.profiles else [])
    try:
        if profiles:
            assign_labels(profiles)
            for p in profiles:
                if 'entity' not in p:
                    p['entity'], p['avatar'] = fetch_profile(args.catalyst, p['address'])
            profiles_file = out / 'profiles.json'
            profiles_file.write_text(json.dumps(
                [{'label': p['label'], 'entity': p['entity'], 'avatar': p['avatar']} for p in profiles], indent=1))
            prod_dir.mkdir(parents=True, exist_ok=True)
            for p in profiles:
                fetch_reference(args.reference, p['entity'], out / 'reference', prod_dir, p['label'])
            if args.avatar_render:
                folders = {1: bevy_dir} if big_dir is None else {1: bevy_dir, SUPERSAMPLE: big_dir}
                for folder in folders.values():
                    folder.mkdir(parents=True, exist_ok=True)
                payload = out / 'payload.json'
                payload.write_text(json.dumps(build_payload(profiles, args.catalyst, folders)))
                code = render(args.avatar_render, payload, args.catalyst, out / 'avatar_render.log')
                if code:
                    # the renderer stops the whole batch when one avatar fails: no profile has a picture
                    log = out / 'avatar_render.log'
                    named = blamed_profiles(log.read_text(errors='replace'), profiles) if log.exists() else []
                    # 4: every failure was a download that may pass, so the same batch may pass later
                    then = 'run again' if code == DOWNLOAD_FAILED_EXIT else 'run again without that profile'
                    print(f'avatar_render exited {code} and the batch of {len(profiles)} profile(s) has no pictures: it stops '
                          f'every entry when one avatar fails. '
                          + (f"The log names {', '.join(named)} (see {profiles_file}); " if named else 'The log names no profile; ')
                          + f'read {log}, then {then}.', file=sys.stderr)
                    return 2
            labels = [p['label'] for p in profiles]
        else:
            labels = sorted({f.name.rsplit('_', 1)[0] for f in prod_dir.glob('*_face.png')})
            if not labels:
                print('no profiles given and no pictures in ' + str(prod_dir), file=sys.stderr)
                return 2
    except (urllib.error.URLError, http_client.HTTPException, ValueError, OSError) as error:
        print(f'error: {error}', file=sys.stderr)
        return 2
    result, failures, errors = {}, [], []
    for label in labels:
        shots = {}
        for shot in args.shots:
            name = f'{label}_{shot}.png'
            try:
                entry, prod, bevy, prod_sil, bevy_sil = measure(label, shot, prod_dir / name, bevy_dir / name,
                                                                big_dir / name if big_dir else None, args.close)
            except (OSError, ValueError, zlib.error) as error:
                result[f'{label}/{shot}'] = {'error': str(error)}
                errors.append(f'{label}/{shot}: {error}')
                continue
            entry['violations'] = violations(entry, args)
            entry['gated'] = f'{label}/{shot}' not in args.ignore
            result[f'{label}/{shot}'] = entry
            shots[shot] = (prod, bevy, prod_sil, bevy_sil)
            failures += [f'{label}/{shot}: {v}' for v in entry['violations'] if entry['gated']]
        if shots:
            write_sheet(out / f'{label}.png', label, shots)
    (out / 'result.json').write_text(json.dumps(result, indent=1))
    for key, entry in result.items():
        if 'fit' in entry:
            f, e = entry['fit'], entry['edges']
            print(f"{key:12} scale {f['scale']:.3f} centre offset ({f['centre_dx']:+.1f}, {f['centre_dy']:+.1f}) overlap {f['overlap_before']:.3f} -> "
                  f"{f['overlap_after']:.3f}  edge width prod {e['prod']['partial_per_edge']} bevy {e['bevy']['partial_per_edge']}  "
                  f"colour prod {e['prod_encoding']} bevy {e['bevy_encoding']}  ({f['seconds']} s)")
    for line in errors:
        print('ERROR ' + line, file=sys.stderr)
    for line in failures:
        print('FAIL ' + line, file=sys.stderr)
    return 2 if errors else 1 if failures else 0


if __name__ == '__main__':
    sys.exit(main())
