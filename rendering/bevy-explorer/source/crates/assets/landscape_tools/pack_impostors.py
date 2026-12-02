"""Pack the impostor atlases the explorer's bake wrote, without changing a texel.

The bake (`cargo test -p visuals bake_landscape_impostors -- --ignored`, or the client's
`/bake_landscape_impostors`) writes each atlas as a lossless WebP with the explorer's own
encoder, which is a simple one. This writes every `*.webp` under
`src/assets/landscape/impostors/` again with libwebp at its strongest lossless setting, keeping
the colour of texels that nothing covers, and stops before it writes a file whose texels would
not read back as they were. Run from this crate's folder with Python 3.10 or later and Pillow
(built with libwebp):

    python landscape_tools/pack_impostors.py
"""

import io
import sys
from pathlib import Path

from PIL import Image, features

DIR = Path(__file__).resolve().parents[1] / "src/assets/landscape/impostors"


def texels(source: bytes | Path) -> tuple[tuple[int, int], bytes]:
    opened = Image.open(io.BytesIO(source) if isinstance(source, bytes) else source)
    with opened as image:
        image = image.convert("RGBA")
        return image.size, image.tobytes()


def pack(path: Path) -> tuple[int, int]:
    before = path.stat().st_size
    size, data = texels(path)
    packed = io.BytesIO()
    Image.frombytes("RGBA", size, data).save(
        packed, "WEBP", lossless=True, quality=100, method=6, exact=True
    )
    packed = packed.getvalue()
    if texels(packed) != (size, data):
        raise SystemExit(f"{path}: the packed file's texels differ")
    if len(packed) < before:
        path.write_bytes(packed)
    return before, path.stat().st_size


def main() -> None:
    if len(sys.argv) != 1:
        raise SystemExit(__doc__)
    if not features.check("webp"):
        raise SystemExit("this Pillow has no libwebp")
    files = sorted(DIR.glob("*.webp"))
    if not files:
        raise SystemExit(f"no atlases under {DIR}")
    total = [0, 0]
    for path in files:
        before, after = pack(path)
        total[0] += before
        total[1] += after
        print(f"{path.name}: {before:,} -> {after:,} bytes")
    print(f"{len(files)} files: {total[0]:,} -> {total[1]:,} bytes")


if __name__ == "__main__":
    main()
