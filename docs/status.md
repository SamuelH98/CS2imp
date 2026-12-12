# 📋 Status: verified and not verified

[← Back to the README](../README.md) · [All docs](README.md)

CS2imp is **alpha** (`0.1.0-alpha.29`). Built and tested against one real compiled map (`kz_redemption_csgo`), but not everything could be checked inside a real CS2 and Hammer.

## ✅ Verified

| Area | Notes |
|---|---|
| BSP → VMF decompiler | 3,989 brushes (all 53 displacements) and 345 entities; the result's extents match the BSP's own world model exactly |
| Sky | VTF decode (DXT1 etc.), seam matching and panorama output, checked by eye; seams are continuous |
| Cleanup, trim, probes, lighting and fog conversion | Whole pipeline run with Valve's importer stubbed |
| Importer command line | Copied from the cs2-map-importer source; exit codes 0 and 100 accepted |
| Prefab `.vmap` reader/writer (`src/dmx.rs`) | Two real importer outputs (`kz_redemption_csgo_audio_prefab.vmap`, `..._gameplay.vmap`) read and written back **byte for byte** (`untouched_roundtrip_is_byte_exact_*`). The reader refuses anything outside what those files show instead of guessing |
| Prefab move (`src/prefabs.rs`) | On those same two files: `point_soundevent` moves `_gameplay` → `_audio`; node and reference IDs stay unique; subasset tables follow; the output re-parses and an independent parser agrees; 16 `trigger_teleport` brush entities move with their meshes and materials; backup, rollback and `--restore` tested |
| KV3 `.vpcf` writer (`src/kv3.rs`) | A real `lava_fog_lite.vpcf` parses and writes back byte for byte; header GUIDs copied from that file |

## ⚠️ Not verified (needs CS2 / Windows)

| Area | What to do if it goes wrong |
|---|---|
| **Hammer and the CS2 compiler accepting the rewritten prefab `.vmap` files.** Until someone confirms a moved prefab loads and compiles, treat `--move-sound-to-audio-prefab` / `--organize-prefabs` as untested | `cs2imp prefabs <dir> --map <map> --restore`, then report what Hammer said |
| The importer's own routing table (only what two samples show is known), the `[extended]` routes (a proposal, not Valve's), whether `soundevent` is the only other key feeding `map_subasset_reference_*`, and files more complex than the two samples (the reader stops with an error on anything it has not seen) | Report the error |
| The importer passing `env_gradient_fog`, `env_sky` and `env_combined_light_probe_volume` through | Values are also written to `*.lighting.txt` / `*.probes.txt` so you can place them by hand |
| `sky.vfx` taking the equirect PNG directly | Make a texture from `*_hcross.png` or `*_equirect.png` in the Asset Browser. `--yaw 90/180/270` rotates the panorama |
| Sun brightness | Heuristic (`--sun-scale`, default 0.01 × S1 intensity). Tune after baking |
| Panorama handedness | Inferred from the engine's face names; a mirrored sky is a one-line flip, so report it |
| Model import (`cs_mdl_import.exe`) and [`fixmdl`](import-repairs.md#fixmdl) | Not verified against a real CS2 install |
| [`ioprune`](entity-io.md) | The connection layout of the `.vmap` is not verified in Hammer; connections not in the expected format are left alone and counted in the log |
| [`probefix`](import-repairs.md#probefix) | Not verified in Hammer; the log lists the probe keys the importer wrote |
| Sound and particle keys | From the VDC docs and a working setup; not yet run inside CS2 |

## Known limits

- **`.pcf` → `.vpcf` conversion is not implemented.** See [sounds and particles](sounds-and-particles.md#why-there-is-no-pcf-converter).
- Sound level to distance is a heuristic (70 dB = 1250 units). Soundscape `dsp` presets, `trigger_soundscape` and `ambient_generic` fades/LFO are not converted.
- The void, trim and cull passes need a sealed map with spawns. They refuse to run on leaks.
- `--trim` cuts along the world axes only; a rotated outer shell is not cut.
- Displacement brushes are never modified. Point `light` entities are not converted.
- The decompiler does not rebuild overlays, detail sprites, occluders or area portals.
- LZMA-compressed BSPs (official Valve maps, most official Portal 2 and L4D2 maps) are not supported.

## Help us verify

If you have CS2 and Hammer, the most useful thing you can do is test the ⚠️ items and open an issue with `cs2imp_work/last_run.log` and the map name.
