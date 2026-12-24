# Changelog

## 0.1.2 (2026-12-24)

### Fixed
- Shifting Tiles: photos turning in 3D were cut by black bands and seemed
  to stutter. GSK draws perspective wrongly when only part of the window is
  repainted, so whole frames are painted while a tile flips.
- Shifting Tiles: thin black lines no longer appear across a large photo
  when a wave reaches it.

## 0.1.1 (2026-12-05)

### Fixed
- The daemon kept hundreds of MB after the screensaver closed (≈580 MB
  after a Photo Wall run with v0.1.0). The photos themselves were freed,
  but glibc kept the decoding buffers in fragmented heap arenas. Large
  allocations now use their own memory mappings (`mallopt`
  `M_MMAP_THRESHOLD` = 1 MiB) and the heap is trimmed after closing, so the
  process returns to ~125 MB (GTK/GL initialized) after every run instead
  of growing towards its peak.
- English texts: several labels showed the wrong string (e.g. the Photo
  Wall style was listed as “Photo folder”). The English catalog is
  regenerated from the sources and `make lint` now rejects fuzzy
  translations.

### Changed
- Every style paints a pure black background, so OLED screens stay off
  around the photos.
- Tunnel shows only the photos (no glow, stars or flashes).
- Vintage Prints spread over the whole table instead of piling up in the
  middle.
- Photo Wall is straight (no tilt) and drawn without transform nodes.
- No shadows in any style and no blur in Floating; Vintage Prints shows
  only the photos (no frame or tint).
- Frames whose scene did not change are not drawn again (a print lying on
  the table, a slide holding): Vintage Prints draws ~25 % of the frames
  (GPU 32 → 13 %, render thread 43 → 16 %), Classic render 11 → 7 %,
  Sliding Panels 9 → 5 %.
- Lighter rendering: items that are only scaled and moved are drawn
  without a GSK transform node (GSK drew those through offscreen images
  every frame); trilinear filtering only when a photo is drawn at less
  than half its size; large reductions are super-sampled before Lanczos.
  On an AMD Renoir (`make perf-check`, 90 s per style), GPU busy / render
  thread: Photo Wall 36/51 → 18/20 %, Tunnel 38/43 → 19/28 %, Floating
  45/41 → 28/30 %, Masonry 34/26 → 21/19 %, Vintage Prints 26/38 → 13/16 %.

### Added
- `make perf-check`: GPU %, rendering and decoding CPU % and fps per style;
  frame statistics (style and snapshot time, items, shadows) in the debug
  log (`RUST_LOG=yourscreensaver::saver::player=debug`).
- `make mem-check`: opens and closes the screensaver several times per
  style and logs the memory after each close (hidden `preview --cycles N
  --seconds S` options).

## 0.1.0 (2026-12-05)

First release: .deb and .rpm packages.
