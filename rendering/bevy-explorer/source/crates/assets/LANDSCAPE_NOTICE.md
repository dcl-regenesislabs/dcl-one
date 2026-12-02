# Landscape assets

The files under `src/assets/landscape/`, the impostors excepted, come from the Decentraland Unity explorer,
[decentraland/unity-explorer](https://github.com/decentraland/unity-explorer), and are embedded
into the build as `embedded://landscape/...`.

That repository is licensed under the Apache License 2.0 (its `LICENSE` file). The tree layouts are
Decentraland's own placement data, and the tree, bush and stone models and their textures
Decentraland's own art, published there.

The ground, sand and cliff textures are Decentraland's own assets, published there (confirmed by
the project on 2026-11-12). They are the textures Unity's runtime binds: the splat, ground and sand
colour of its ground material (`DCL/Landscape/Assets/Terrain/TerrainGround.mat`; that material's
ground and sand normal maps never reach its lighting and are not brought), and the colour and
normal map of its cliff material (`DCL/Landscape/Assets/Materials/Cliff.mat`). KTX2 is the intended
format for them; until its encoder is available they are JPEG (colour) and PNG (data and normals),
converted with FFmpeg, and the engine builds their mip chains as they load.

Unity paths are relative to `Explorer/Assets/` in that repository.

The two tree layouts are merged into one file with `landscape_tools/tree_layout.py` (its header
gives the format). The models and their textures are converted with `landscape_tools/fbx_to_glb.py` in Blender 4.5.9 LTS,
run as `blender --background --factory-startup --python-exit-code 1 --python landscape_tools/fbx_to_glb.py -- <arguments>`
from this crate's folder, with `$U` standing for the Unity repository's `Explorer/Assets` folder. The
`mesh` command keeps the first level of detail only and writes no textures; the `texture` command
writes the image at 512x512 with its stored values unchanged.

The impostors under `src/assets/landscape/impostors/` are generated here, not taken from Unity:
each is baked by the explorer itself from the model of the same name under
`src/assets/landscape/trees/` dressed in its textures, so it carries that model's licence. The
bake photographs the model, held still, from 8 by 8 directions over the upper hemisphere, each
view framing the sphere the model's farthest vertex reaches, at 512 by 512 pixels. It writes two
atlases a model, as lossless WebP: `<model>.colour.webp`, the sRGB base colour premultiplied by
its coverage, with the coverage in alpha, each view averaged down to 128 by 128 texels for a tree
and 64 by 64 for a bush (an atlas of 1024 by 1024, or 512 by 512); and `<model>.normal.webp`, the
normal premultiplied the same way and stored about 0.5, with the depth along the view in alpha,
at half as many texels a side. It runs as a test in a renderer with no window, from
`rendering/bevy-explorer/source` on a machine with a GPU:

```sh
LANDSCAPE_IMPOSTORS_OUT="$PWD/crates/assets/src/assets/landscape/impostors" cargo test -p visuals bake_landscape_impostors -- --ignored --nocapture
```

The client's `/bake_landscape_impostors <out_dir>` console command (native builds outside preview
mode) runs the same bake. Both delete the old files first and check each was written anew.
A bake is not byte-for-byte repeatable across machines: the GPU's sampling varies the bytes.
The bake's own WebP encoder is a simple one, so `python landscape_tools/pack_impostors.py`, run
from this crate's folder, then writes each file again with libwebp at its strongest lossless
setting. It changes no texel, and stops before it writes a file that would not read back as it was.

| Files here | Unity repository and commit | Unity source path | Licence | Conversion | Tool and version |
| --- | --- | --- | --- | --- | --- |
| `src/assets/landscape/ground/splat.png` (1024x1024 RGBA PNG) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/SplatAlpha.png` | Apache-2.0 | none (copied byte for byte: linear blend weights, kept lossless) | `cp` (GNU coreutils 8.32) |
| `src/assets/landscape/ground/ground_basecolor.jpg` (1024x1024 JPEG) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/TerrainBase_basecolor.tga` (2048x2048) | Apache-2.0 | scaled to 1024x1024 (area filter), JPEG at `-q:v 2` (high quality): `ffmpeg -i TerrainBase_basecolor.tga -vf scale=1024:1024:flags=area -q:v 2 ground_basecolor.jpg` | FFmpeg 8.1.2 (gyan.dev full build) |
| `src/assets/landscape/ground/sand_basecolor.jpg` (1024x1024 JPEG) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/StylizedGround_v01_basecolor.png` (1024x1024) | Apache-2.0 | JPEG at `-q:v 2` (high quality): `ffmpeg -i StylizedGround_v01_basecolor.png -q:v 2 sand_basecolor.jpg` | FFmpeg 8.1.2 (gyan.dev full build) |
| `src/assets/landscape/cliff/cliff_basecolor.jpg` (1024x1024 JPEG) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/stylizedCliff02_basecolor.png` (1024x1024, 16-bit RGBA, alpha opaque) | Apache-2.0 | JPEG at `-q:v 2` (high quality): `ffmpeg -i stylizedCliff02_basecolor.png -q:v 2 cliff_basecolor.jpg` | FFmpeg 8.1.2 (gyan.dev full build) |
| `src/assets/landscape/cliff/cliff_normal.png` (1024x1024 RGB PNG) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/stylizedCliff02_normal.png` (1024x1024, 16-bit RGBA) | Apache-2.0 | 8-bit RGB PNG: `ffmpeg -i stylizedCliff02_normal.png -pix_fmt rgb24 cliff_normal.png` | FFmpeg 8.1.2 (gyan.dev full build) |
| `src/assets/landscape/layout/landscape.trees` (1,917,356 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `StreamingAssets/GenesisTrees.bin` and `StreamingAssets/WorldsTrees.bin` | Apache-2.0 | merged losslessly: the two place the same instances, so each is stored once with both scales (`python landscape_tools/tree_layout.py $U/StreamingAssets/GenesisTrees.bin $U/StreamingAssets/WorldsTrees.bin`) | Python 3.12.6 |
| `src/assets/landscape/trees/tree01.glb` (143,696 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/TreeOptimized_v01.fbx` | Apache-2.0 | `mesh --fbx $U/DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/TreeOptimized_v01.fbx --object BirchOptimized_v01 --material LeafYellow --material Trunk --out src/assets/landscape/trees/tree01.glb` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/tree02.glb` (176,320 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/TreeOptimized_v02.fbx` | Apache-2.0 | `mesh --fbx $U/DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/TreeOptimized_v02.fbx --object BirchOptimized_v02 --material LeafPink --material Trunk --out src/assets/landscape/trees/tree02.glb` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/tree03.glb` (188,420 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/TreeOptimized_v03.fbx` | Apache-2.0 | `mesh --fbx $U/DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/TreeOptimized_v03.fbx --object BirchOptimized_v03 --material LeafGreen --material Trunk --out src/assets/landscape/trees/tree03.glb` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/bush01.glb` (14,576 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/BushOptimized_v01.fbx` | Apache-2.0 | `mesh --fbx $U/DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/BushOptimized_v01.fbx --object BushOptimized_v01 --material LeafBushGreenDark --out src/assets/landscape/trees/bush01.glb` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/bush02.glb` (70,404 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/BushOptimized_v02.fbx` | Apache-2.0 | `mesh --fbx $U/DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/BushOptimized_v02.fbx --object BushOptimized_v02 --material LeafBushGreen --material Trunk --out src/assets/landscape/trees/bush02.glb` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone01.glb` (11,200 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Rocks/Rock01/Rock01.fbx` | Apache-2.0 | `mesh --fbx $U/DCL/Landscape/Assets/Rocks/Rock01/Rock01.fbx --object Rock01_LOD0 --material Rock01 --out src/assets/landscape/trees/stone01.glb` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone02.glb` (6,060 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Rocks/Rock02/Rock02.fbx` | Apache-2.0 | `mesh --fbx $U/DCL/Landscape/Assets/Rocks/Rock02/Rock02.fbx --object Rocks02_LOD0 --material Rock02 --out src/assets/landscape/trees/stone02.glb` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone03.glb` (6,640 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Rocks/Rock03/Rock03.fbx` | Apache-2.0 | `mesh --fbx $U/DCL/Landscape/Assets/Rocks/Rock03/Rock03.fbx --object Rock03_LOD0 --material Rock03 --out src/assets/landscape/trees/stone03.glb` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/leaf.png` (49,233 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/Leaf_Mask4_basecolor.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/Leaf_Mask4_basecolor.png --size 512 --alpha-from-gray --out src/assets/landscape/trees/leaf.png` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/bush_leaves.png` (47,207 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/Bushes_Leaves.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/TreeOptimisation/TreeOptimizationAssets/Bushes_Leaves.png --size 512 --alpha-from-gray --out src/assets/landscape/trees/bush_leaves.png` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/trunk_color.jpg` (75,296 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Trees/Trunk_Color.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Trees/Trunk_Color.png --size 512 --out src/assets/landscape/trees/trunk_color.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/trunk_normal.jpg` (17,331 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Trees/Trunk_Normal.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Trees/Trunk_Normal.png --size 512 --out src/assets/landscape/trees/trunk_normal.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone01_color.jpg` (15,344 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/stylizedRock01_baseColor.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Textures/stylizedRock01_baseColor.png --size 512 --out src/assets/landscape/trees/stone01_color.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone01_normal.jpg` (28,475 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/stylizedRock01_normal.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Textures/stylizedRock01_normal.png --size 512 --out src/assets/landscape/trees/stone01_normal.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone02_color.jpg` (16,239 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/stylizedRock02_baseColor.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Textures/stylizedRock02_baseColor.png --size 512 --out src/assets/landscape/trees/stone02_color.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone02_normal.jpg` (29,238 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/stylizedRock02_normal.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Textures/stylizedRock02_normal.png --size 512 --out src/assets/landscape/trees/stone02_normal.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone03_color.jpg` (17,278 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/stylizedRock03_baseColor.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Textures/stylizedRock03_baseColor.png --size 512 --out src/assets/landscape/trees/stone03_color.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/stone03_normal.jpg` (28,053 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Textures/stylizedRock03_normal.png` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Textures/stylizedRock03_normal.png --size 512 --out src/assets/landscape/trees/stone03_normal.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/trees/terrain_color.jpg` (18,326 bytes) | decentraland/unity-explorer `206efdac5b8d447899e70dd732f45af9482ed97b` | `DCL/Landscape/Assets/Terrain/TerrainBase_basecolor.tga` | Apache-2.0 | `texture --image $U/DCL/Landscape/Assets/Terrain/TerrainBase_basecolor.tga --size 512 --out src/assets/landscape/trees/terrain_color.jpg` | Blender 4.5.9 LTS |
| `src/assets/landscape/impostors/tree01.colour.webp` (311,400 bytes) | generated | baked from `src/assets/landscape/trees/tree01.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/tree01.normal.webp` (277,256 bytes) | generated | baked from `src/assets/landscape/trees/tree01.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/tree02.colour.webp` (274,390 bytes) | generated | baked from `src/assets/landscape/trees/tree02.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/tree02.normal.webp` (258,696 bytes) | generated | baked from `src/assets/landscape/trees/tree02.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/tree03.colour.webp` (260,458 bytes) | generated | baked from `src/assets/landscape/trees/tree03.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/tree03.normal.webp` (165,910 bytes) | generated | baked from `src/assets/landscape/trees/tree03.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/bush01.colour.webp` (49,882 bytes) | generated | baked from `src/assets/landscape/trees/bush01.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/bush01.normal.webp` (59,712 bytes) | generated | baked from `src/assets/landscape/trees/bush01.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/bush02.colour.webp` (92,484 bytes) | generated | baked from `src/assets/landscape/trees/bush02.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
| `src/assets/landscape/impostors/bush02.normal.webp` (82,910 bytes) | generated | baked from `src/assets/landscape/trees/bush02.glb` | as its model, Apache-2.0 | the bake above, then `landscape_tools/pack_impostors.py` | the explorer; Pillow 12.1.0 with libwebp 1.6.0 |
