# Changelog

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
- Rendering is lighter: Tunnel's glow is a pre-made texture instead of a
  huge blurred shadow re-blurred every frame (GPU ≈ 38 → 35 %); textures use
  mipmaps (trilinear filtering) only when drawn at less than half their
  size; Photo Wall rotates the wall once instead of every photo; large
  photos are shrunk with super-sampling before the Lanczos pass (decoding
  CPU in Photo Wall ≈ 68 → 51 %).

### Added
- `make perf-check`: GPU %, rendering and decoding CPU % and fps per style;
  frame statistics (style and snapshot time, items, shadows) in the debug
  log (`RUST_LOG=yourscreensaver::saver::player=debug`).
- `make mem-check`: opens and closes the screensaver several times per
  style and logs the memory after each close (hidden `preview --cycles N
  --seconds S` options).

## 0.1.0 (2026-12-05)

First release: .deb and .rpm packages.
