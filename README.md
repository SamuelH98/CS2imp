# cs2imp

Source 1 → CS2 map conversion with a cleanup/fix-up stage around Valve's importer. One native Rust program: **no Java, no jar, no browser, nothing to download.** Built and tested against a real compiled map (`kz_redemption_csgo`).

```
cargo build --release          # binary: target/release/cs2imp  (cs2imp.exe on Windows)
cs2imp                         # (or double-click it) opens a window: drop a .bsp, get an addon project
```

## Simple mode (window)

Double-click `cs2imp`, drop a `.bsp` on the window (or click it to browse) and press **Convert**. It finds CS2 through Steam, decompiles the map itself, cleans it, converts sky/lighting/fog, adds probes and runs Valve's importer, writing the project to `<CS2>/content/csgo_addons/<mapname>`. The window shows a progress bar and a short result; nothing scrolls past. Full logs are saved to `cs2imp_work/last_run.log` and only shown if something fails.

If CS2 or Valve's importer (Windows-only) isn't available, everything else is still prepared into `<addon>/prepared/`, and the window tells you so.

The same thing from a terminal: `cs2imp convert map.bsp [--name NAME] [--cs2 DIR] [--trim]`. The advanced commands below remain available.

### Built-in decompiler

BSP → VMF is done by cs2imp itself (`cs2imp decompile map.bsp`), replacing bspsrc. It rebuilds world and brush-entity solids with texture axes, displacements, all entities (outputs become `connections`) and static props. Not rebuilt: overlays, detail sprites, occluders and area portals. LZMA-compressed BSPs (official Valve maps) are rejected with a clear message; use the uncompressed original of a map.

Prefer bspsrc? `cs2imp init-config` writes `tools.cfg`; set `decompile = java -jar bspsrc.jar "{bsp}" -o "{vmf}"` there and pass `--config tools.cfg`.

### Building

Needs Rust. The window uses `eframe`/`egui` and `rfd`. On Linux install `libgtk-3-dev` (for the native file dialogs). Headless build with no GUI libraries: `cargo build --release --no-default-features` (command-line only).

## What it fixes

| Problem | Command / flag | What it does |
|---|---|---|
| Skybox missing or wrong | `sky`, on by default in `import` | Reads the 6 VTF faces (from the BSP's embedded files, or loose folders), works out each face's rotation/flip by matching pixels along the shared cube edges, writes a seamless equirect panorama + h-cross cubemap + a `sky.vfx` `.vmat`. |
| Sun, ambient, fog lost | `lighting`, on by default | `light_environment` gets CS2 keys (`color`, `brightness`, `skytexture` → new `env_sky`); `env_fog_controller` → `env_gradient_fog`. Original S1 keys are kept. |
| No cubemaps / probes | `probes`, on by default | One `env_combined_light_probe_volume` per room at the map's own `env_cubemap` points (thinned), gaps filled by farthest-point sampling. Air is split by walking distance: no box reaches through a wall and boxes do not overlap. |
| Faces that run into the void | `--trim` | Clips brushes that cross the playable region's padded bounding box with an axis-aligned plane (stays convex; new face is nodraw). |
| Buried leftover brushes | `clean` (default) | Flood-fills playable air from spawns, teleport destinations and every sealed pocket marked by a light, prop, item or cubemap; glass and fences count as open. Removes brushes no playable space can see. Nodraw-only brushes survive only if they border playable air (CS2 has no VIS). |
| Nodraw / hidden faces | `--cull-faces` | Sets a face to nodraw only when every sample just outside it is inside another opaque brush or in space the air cannot reach (exact test, railing gaps keep their faces), then deletes brushes left with only nodraw that do not border air. |
| Brush entities in the wrong place | decompiler (always) | A compiled brush entity with an origin brush stores its geometry relative to its `origin`. The decompiler now moves it back (texture shift compensated) and rebuilds the `TOOLS/TOOLSORIGIN` brush, so triggers, doors and rotators land where they were instead of at the world origin. |
| Slivers, degenerate brushes | `clean` (default) | Thresholds `--min-volume`, `--min-thickness`. |
| Sounds missing               | `sounds`, on by default (`--no-sounds`) | looping `ambient_generic` (wave has loop points) -> `env_soundscape` with a one-child soundscape event (PlaySound/StopSound -> Enable/Disable); one-shot `ambient_generic` -> `point_soundevent` (`soundName`, `startOnSpawn`; PlaySound/StopSound -> StartSound/StopSound). `env_soundscape` (+ `_proxy`, `_triggerable`) -> `env_soundscape` pointing at a generated soundscape event built from the map's/game's `soundscapes_*.txt` (`playlooping`, `playrandom`, `playsoundscape` inlined; `positionN` targets become world-position events). Waves are copied to `<addon>/sounds/`, events go into `<addon>/soundevents/soundevents_addon.vsndevts` between `// cs2imp begin` / `// cs2imp end`. |
| Particles missing            | `particles`, on by default (`--no-particles`, `--particle-map`) | `.pcf` -> `.vpcf` cannot be converted. Effects listed in `particle_map.txt` (`s1_name = particles/x.vpcf`, in the Source 1 content folder) get their `effect_name` rewritten; all others are listed in `<addon>/particles_src/<map>.particles.txt` with the `.pcf` that defines them, and that `.pcf` is copied next to it. |

## Typical use

    # 1. See what it would do (writes nothing)
    cs2imp clean map.vmf --trim --cull-faces --dry-run --report report.txt
    # 2. Full pipeline from a BSP
    cs2imp import --cs2 "C:/.../Counter-Strike Global Offensive" --s1 "D:/csgo/csgo" ^
        --s1-content D:/s1content --bsp kz_map.bsp --addon kz_map --trim
    # print the external commands only:      add --dry-run

Pieces on their own: `cs2imp sky --bsp map.bsp --out <addon content dir>`, `cs2imp probes in.vmf`,
`cs2imp lighting in.vmf --sky-vmat materials/skybox/x/x.vmat`, `cs2imp inspect in.vmf`.
`cs2imp init-config` writes `tools.cfg` (decompile / import command templates).

## Verified vs. not verified

Verified here, on the real map:
* BSP → VMF with the built-in decompiler: 3,989 brushes (all 53 displacements included) and 345 entities; the result's extents match the BSP's own world model exactly.
* Sky: VTF decode (DXT1 etc.), seam matching, panorama output — checked by eye; seams are continuous.
* Cleanup, trim, probes, lighting/fog conversion, the whole pipeline (with the Valve importer stubbed).
* The importer command line is copied from the cs2-map-importer source (`source1import.exe -retail -nop4
  -nop4sync -src1gameinfodir … -s2addon … -game csgo maps/<map>.vmf`). Exit codes 0 and 100 are accepted.

**Not verified (needs CS2 / Windows):**
* That the importer passes `env_gradient_fog`, `env_sky`, `env_combined_light_probe_volume` through. The
  values are also written to `*.lighting.txt` / `*.probes.txt`, so you can place them by hand.
* That `sky.vfx` takes the equirect PNG directly. If Hammer shows a bad sky, make a texture from
  `*_hcross.png` or `*_equirect.png` in the Asset Browser. `--yaw 90/180/270` rotates the panorama.
* Sun brightness is a heuristic (`--sun-scale`, default 0.01 × S1 intensity). Tune after baking.
* Panorama handedness (mirrored or not) is inferred from the engine's face names; if lettering or
  landmarks look mirrored in game, tell me and it's a one-line flip.

## Game files (materials, textures, models)

cs2imp reads the maps' needed Source 1 files itself from CS:GO's `pak01_dir.vpk` (install the separate **csgo legacy** app on Steam) and from loose folders, writes them into the importer's content folder, and hands Valve's importer a small `csgo` folder with no VPKs in it. This avoids `FATAL ERROR: ...pak01.vpk Failed to load file (invalid)!` from the importer. The log lists any material or model it could not find.

## Limits

- Sound/particle keys are from the VDC docs and your working setup; not yet run inside CS2. Sound-level to distance is a heuristic (70 dB = 1250 units). Soundscape `dsp` presets, `trigger_soundscape` and ambient_generic fades/LFO are not converted.

* The void/trim/cull passes need a sealed map with spawns. They refuse to run on leaks.
* `--trim` cuts along the world axes only; a rotated outer shell is not cut.
* Displacement brushes are never modified. Point `light` entities are not converted.
* Run `--dry-run --report` first. Every removed brush ID is listed.

## Credits

- [LaplaceTor/cs2-map-importer](https://github.com/LaplaceTor/cs2-map-importer) (GPL-3.0): cs2imp's call to Valve's `source1import.exe` follows its approach: `-src1contentdir` for the VMF location, running from `game/csgo/import_scripts`, and linking the Source 1 game folder as a folder named `csgo`. It is also the reference for importing models, materials and sounds from the Source 1 game files.
- [Valve's Source 2 import tools](https://developer.valvesoftware.com/wiki/Counter-Strike_2_Workshop_Tools) (`source1import.exe`), used for the actual conversion.
