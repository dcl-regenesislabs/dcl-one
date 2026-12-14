# NFT frames play their media

- Status: Proposed
- Date: 2026-12-03

## Decision

An `NftShape` loads its token's `image_url` through the asset server and the `ipfs` reader, as
every other asset is loaded, in two steps:

1. **The media kind.** A loader on the `nftmedia` extension reads the URL's first 32 bytes
   (`IpfsKey::Prefix`) and tells the media by its magic bytes: a GIF, or a WebP whose `VP8X`
   header has the animation flag, is an animation; an MP4 (an ISO media `ftyp` box) or a WebM
   (an EBML header) is a video; anything else is a still image. A file already held whole in the
   disk or web cache answers from there. Otherwise the reader asks the host for those bytes as a
   range, through the request slots of the asset's queue, reads no further when a host sends the
   whole body, and never caches or shares them with a download of the whole file. A kind that
   can't be read is a still image.
2. **The media.**
   - A still image loads through the image loader, as before.
   - A video plays on an engine video player: a `VideoPlayer` the `nft` crate puts on the
     frame's own entity, marked `av::EngineVideo`. It plays looped, at full volume under the
     user's streaming volume, silent outside its scene. An engine video never reports state to
     its scene (`PbVideoEvent`), and it plays under its own cap (`av::MAX_ENGINE_VIDEOS`,
     nearest first), so an NFT never takes the slot of a scene's own screen
     (`AppConfig::max_videos`). Its file is not downloaded to draw it: the player reads it.
   - An animation loads a second asset type on the same URL, an `NftAnimation` from the
     `nftanim` loader, which decodes its frames on the async compute pool. The asset server
     keeps one load per URL, shares its handle with every frame showing it and drops it with the
     last one. The frames image is the asset's labeled `frame`, which every frame showing it
     draws. An animated WebP shows the image loader's still until then, and the reader shares
     the download with the still's and caches it. A GIF loads no still, as the image loader
     reads no GIF: the frame stays black until its animation's first frame draws it.

The animation decode (the `image` crate's GIF and WebP decoders, on desktop and on the web
alike):

- Each frame shows for its own delay; a delay of 10 ms or less shows for 100 ms, as browsers do.
- Frames are composited to the full canvas and kept as RGBA in one buffer, their longest side at
  most 512 px and halved before a frame is appended while one animation's frames would pass
  48 MiB. The buffer grows by doubling, never past that budget.
- The source is at most 32 MiB, and a canvas side over 4096 px is refused before any frame is
  decoded, with the decoder's own dimension and allocation limits set.
- An animation with one frame, more than 1000 frames, more than 1000 × 512 × 512 canvas pixels
  to composite over all its frames, or frames that don't fit at 64 px, shows its first frame. So
  does one that would pass 256 MiB for every animation together; it is not tried again when the
  budget frees. The asset holds its share of that budget and releases it when it is dropped.
- An animation advances only while the camera sees a frame showing it, and only the four seen
  nearest the player advance; the others hold their frame. Each new frame is copied into the
  image and uploaded at a low priority, as video frames are.

`animation_url` is never read: a token whose `image_url` is a still shows that still.

## Why

- Loading through the asset server and the `ipfs` reader gives the NFT's files what every asset
  has: one load per path, shared handles, the drop with the last user, the disk and web caches,
  the scene-priority request slots and tracing.
- The first bytes tell the media more reliably than a `Content-Type` (a GIF served as WebP is
  still a GIF), and reading only them keeps a video NFT from being downloaded whole before it
  plays.
- `nft` depends on `av` and not the reverse, so no crate moves. Reusing `VideoPlayer` keeps one
  playback path (ffmpeg on desktop, the page's `<video>` on the web) with its existing `http(s)`
  restriction, reopen policy and volume rules; the marker removes only what belongs to a
  scene's own player.
- The node's media converter never turns a GIF into a video, and a `<video>` element can't play
  a GIF or an animated WebP, so an animation that plays on both platforms has to be decoded in
  the engine. The 600-frame GIF token of a published scene (100 ms frames) decodes to a 60 s
  loop at 128 px within the per-animation budget.
- A video slot shared with scene screens would let an NFT nearer than a scene's screen stop it,
  with the default of one slot.
- Decoded frames grow with frame count times size; the per-animation halving and the total
  budget bound that memory, and a first frame is the fallback past either. A token minter
  controls the bytes, so the declared canvas and the source length are bounded before anything
  is allocated for them, and the frame and compositing limits bound the decoding work.
- Decoding is CPU work, which on the web runs on the async compute workers rather than the
  engine worker.
- Each frame change uploads a whole texture, so the number of animations advancing at once is
  capped as the number of videos playing is, and the uploads yield to scene assets.

## Consequences

- Every NFT waits for its first bytes before it draws: a cache hit, or one small request through
  the request slots.
- Web playback needs the media host to allow cross-origin reads (`<video crossOrigin=anonymous>`,
  and the reader's fetch for the bytes and the animation), as still NFT images already do.
- A GIF draws black until its frames are decoded; a still GIF then shows its one frame.
- Still images load through the image loader with no size limit of their own.
- A load ends when its last frame goes: dropping the last handle cancels it, on desktop and on
  the web, so a decode still queued never runs. A decode already running on the async compute
  pool finishes its work, and its result is dropped.
- Every video NFT gets a player, as every scene video does; the cap decides which play, not
  how many decoders are open.
- The runtime debug panel's NFT frames section (`/nft_media`) counts frames by media kind, the
  animations playing and shown still against the advancing cap, the engine videos playing
  against their cap and the animation memory held. The Media player section lists engine videos
  as such and leaves them out of the parcel counts.
