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
| No cubemaps / probes | `probes`, on by default | One `env_combined_light_probe_volume` per **room**, and the number of rooms is worked out from the map. Playable air (the same flood fill the culler uses) is resampled to ~32u cells, every cell gets its clearance to the nearest wall, and a watershed over the clearance splits the air at narrow passes: doorways (opening <= 128u) always separate rooms, wide openings and big halls merge, and small slivers are folded into a neighbour. Tiny disconnected pockets (a cell behind bars) join the nearest room. `--max-room-size` (off by default) cuts rooms wider than that into tiles. Each probe sits at the roomy spot nearest the middle of its room (or at the map's own `env_cubemap` inside it) with a box of the room's air plus `--margin` (default 64u), so neighbours overlap a little, a box goes `--wall-margin` (default 32u) past a room's air through the wall, so floors, ceilings and wall surfaces are inside it, and only reaches `--margin` (64u) into a neighbouring room's air. The number of rooms is always detected (the standalone `probes` command has `--rooms N|MIN-MAX` for experiments); `--no-probes` turns the volumes off. In the window: the *Cubemaps and light probes* checkbox. A probe that overlaps a larger one a lot (>= 20% of its own volume) gets `edge_fade_dists` so the two blend instead of leaving a seam, but only on an axis where a larger neighbour overlaps it on both faces (a fade at a face with nothing behind it would just go dark), at most a quarter of the box and 256u. Probes that do not need it get no key at all. `--no-edge-fade` (the window's *Fade the edges* checkbox) turns it off. |
| Faces that run into the void | `--trim` | Clips brushes that cross the playable region's padded bounding box with an axis-aligned plane (stays convex; new face is nodraw). |
| Buried leftover brushes | `clean` (default) | Flood-fills playable air from spawns, teleport destinations and every sealed pocket marked by a light, prop, item or cubemap that is big enough for a player (a 96u cube must fit; lamp housings and wall cavities are not playable); glass and fences count as open. Removes brushes no playable space can see. Nodraw-only brushes survive only if they border playable air (CS2 has no VIS). If the map only seals at a coarser voxel size (a hairline crack), the fill retries at 1.5x, 2x and 3x the voxel size rather than skipping the step; the face-cull line reports the voxel actually used. `--keep-air-gaps` (the window's *Cull sealed air gaps* checkbox) turns the pocket test off and keeps every pocket with an entity in it. |
| Nodraw / hidden faces | `--cull-faces` | Sets a face to nodraw only when every sample just outside it is inside another opaque brush or in space the air cannot reach (exact test, railing gaps keep their faces), then deletes brushes left with only nodraw that do not border air. |
| Brush entities in the wrong place | decompiler (always) | A compiled brush entity with an origin brush stores its geometry relative to its `origin`. The decompiler now moves it back (texture shift compensated) and rebuilds the `TOOLS/TOOLSORIGIN` brush, so triggers, doors and rotators land where they were instead of at the world origin. |
| Slivers, degenerate brushes | `clean` (default) | Thresholds `--min-volume`, `--min-thickness`. |
| Sounds missing               | `sounds`, on by default (`--no-sounds`) | looping `ambient_generic` (wave has loop points) -> `env_soundscape` with a one-child soundscape event (PlaySound/StopSound -> Enable/Disable); one-shot `ambient_generic` -> `point_soundevent` (`soundName`, `startOnSpawn`; PlaySound/StopSound -> StartSound/StopSound). `env_soundscape` (+ `_proxy`, `_triggerable`) -> `env_soundscape` pointing at a generated soundscape event built from the map's/game's `soundscapes_*.txt` (`playlooping`, `playrandom`, `playsoundscape` inlined; `positionN` targets become world-position events). Waves are copied to `<addon>/sounds/`, events go into `<addon>/soundevents/soundevents_addon.vsndevts` between `// cs2imp begin` / `// cs2imp end`. |
| Particles missing            | `particles`, on by default (`--no-particles`, `--particle-map`) | `.pcf` -> `.vpcf` cannot be converted. Effects listed in `particle_map.txt` (`s1_name = particles/x.vpcf`, in the Source 1 content folder) get their `effect_name` rewritten; all others are listed in `<addon>/particles_src/<map>.particles.txt` with the `.pcf` that defines them, and that `.pcf` is copied next to it. |
| Entities in the wrong prefab | `--tidy-prefabs` (window: a **Tidy prefabs** list with one checkbox each for sounds, omni lights, sky and fog, light probes and `func_dustcloud` (dust clouds are off by default); `--no-tidy-prefabs` / `--tidy-dust` for `convert`), or `--move-sound-to-audio-prefab` / `--organize-prefabs` / `cs2imp prefabs` | After `source1import` has run, moves entities between its per-map prefab files (`maps/prefabs/<map>/<map>_{gameplay,environment,lighting,cubemaps,audio,nav}[_prefab].vmap`) according to `src/prefab_routes.txt` (`classname = prefab`; a trailing `*` matches a prefix; override with `--prefab-routes FILE`). The `[sound]` routes (`point_soundevent` -> `_audio`, next to `env_soundscape`) are confirmed working in Hammer. The other routes are cs2imp's own proposal, one section per checkbox in `prefab_routes.txt`: omni lights (`light_omni*`) -> `_lighting`, `env_sky` / `env_gradient_fog` -> `_environment`, `env_combined_light_probe_volume` -> `_cubemaps`, `func_dustcloud` -> `_environment`. An entity moves with its whole subtree (properties, plug list, transform pin, connections, and for brush entities the `CMapMesh` and polygon-mesh data), gets a fresh `nodeID` in the destination, keeps its `referenceID` unless that is taken, and its `map_subasset_reference_*` entries are carried over. An entity whose subtree is shared with other nodes, or whose name is wired to/from entities that would stay behind (names are local to a prefab file), is left where it is and reported. `*.vmap.cs2imp_bak` backups are written first, every output is re-read and checked before it replaces anything, and any error restores the originals. `cs2imp prefabs <dir> --map <map> --restore` puts the backups back; `--dry-run` shows the plan. |
| Textures/models the importer can't find | always (needs the game's VPKs) | The extracted `materials/` and `models/` are also copied into the importer's game folder (it reads `.vmt`/`.vtf` from there, not from the content folder). After the materials, every model is converted to `.vmdl` with `cs_mdl_import.exe` (`import_model` / `compile_models` in `tools.cfg`). Models that don't convert are listed in the log. **Not verified against a real CS2 install.** |
| Entity I/O that cannot work in CS2 (Hammer "Invalid Output") | always | `fixlogic.rs` (before the importer): removes L4D-only entities (`info_director`, intro scenes/cameras), turns `prop_car_alarm` into a `prop_static`, removes the relays/timers/cases that only those drove, and drops connections to targets that no longer exist. `ioprune.rs` (after the importer): checks every connection in the prefab `.vmap` files against CS2's own entity definitions (`game/core/*.fgd`, `game/csgo/*.fgd`, parsed by `fgd.rs`) and drops those whose output, input or target Hammer would reject. Nothing is dropped unless at least 150 classes were read from the FGDs. It also clears `point_template` `Template01..16` keys (and any key the FGD types as a target) that name an entity that does not exist (Hammer's "Invalid Target"). The FGD folders are `<CS2>/game/core` and `<CS2>/game/csgo` (a 0.1.0-alpha.26 bug passed the CS2 root, so this step was skipped silently). Backups: `*.vmap.cs2imp_bak`. **The connection layout of the `.vmap` is not verified in Hammer** (connections not in the expected format are left alone and counted in the log). |
| Probes/names lost in the import   | always after the importer, when probes or named entities exist | `probefix.rs`: the importer does not treat cs2imp's generated `env_combined_light_probe_volume` as its own. Each probe is matched back by origin (probes are named `cs2imp_probe_NN` in the VMF) and its `box_mins`, `box_maxs`, `edge_fade_dists` and `targetname` are written into the prefab `.vmap`. Once at least one cs2imp probe is confirmed, the importer's own default cubemap/probe entities (`env_cubemap`, `env_cubemap_box`, `env_light_probe_volume`, any other `env_combined_light_probe_volume`) are removed; with none confirmed nothing is removed. Entities that had a `targetname` in the VMF but came out nameless get it back when class + origin match exactly one entity. Backups: `*.vmap.cs2imp_bak` (`cs2imp prefabs <dir> --map <map> --restore`). **Not verified in Hammer**; the log lists the probe keys the importer wrote. |
| Converted models that fail to compile | always, between model import and compile | `fixmdl.rs`: names empty `BodyGroupChoice`s (`choice_<n>`) and writes gray stand-ins for materials a `.vmdl` points at that exist nowhere (e.g. `materials/editor/gray.vmat`). **Not verified against a real CS2 install.** |
| "Invalid Material" in Hammer | always, last step of the import | Every `materials/....vmat` the imported `.vmap` files point at is checked against the addon, CS2's loose `content` and CS2's own `pak01_dir.vpk`. A missing one is pointed at the closest CS2 material with the same name minus its variant ending (`concrete_floor_02_blue` -> `concrete_floor_02a`, ...); with no such material a plain gray stand-in `.vmat` is written at the missing path. Only runs when CS2's packs could be read. Rewritten `.vmap` files get a `*.cs2imp_bak` backup. Tool textures (`materials/tools/`) are left to the existing stub step. |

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

* Prefab files (`src/dmx.rs`): the binary DMX 9 layout was derived from two real importer outputs (`kz_redemption_csgo_audio_prefab.vmap`, `..._gameplay.vmap`, kept in `tests/data`). Reading and writing them again reproduces **both byte for byte** (tests `untouched_roundtrip_is_byte_exact_*`). The reader refuses anything outside what those files show (other DMX encodings, binary/time attribute types) instead of guessing.
* Prefab move (`src/prefabs.rs`), on those same two files: `point_soundevent` moves from `_gameplay` into `_audio`; node IDs stay unique, referenceIDs stay unique, the subasset tables follow, the output re-parses, and an independent parser agrees. Brush entities (`trigger_teleport`, 16 of them with meshes) move together with all their mesh elements and the materials they use. Backup, rollback after a mid-write failure and `--restore` are tested.
* KV3 `.vpcf` output format (`src/kv3.rs`): parsing the real `lava_fog_lite.vpcf` and writing it back reproduces it byte for byte; the header GUIDs are copied from that file.

**Not verified (needs CS2 / Windows):**
* **Prefab move: that Hammer and the CS2 compiler accept the rewritten `.vmap` files.** I cannot open them in Hammer here, so until you confirm that a moved prefab loads and compiles, treat `--move-sound-to-audio-prefab` / `--organize-prefabs` as untested. If Hammer complains, run `cs2imp prefabs <dir> --map <map> --restore` and tell me what it said. Also unverified: the importer's own routing table (only what the two samples show is known), the `[extended]` routes (my proposal, not Valve's), whether `soundevent` is the only other key that feeds `map_subasset_reference_*` for sounds, and files with more complex content than the two samples (the reader stops with an error on anything it has not seen).
* That the importer passes `env_gradient_fog`, `env_sky`, `env_combined_light_probe_volume` through. The
  values are also written to `*.lighting.txt` / `*.probes.txt`, so you can place them by hand.
* That `sky.vfx` takes the equirect PNG directly. If Hammer shows a bad sky, make a texture from
  `*_hcross.png` or `*_equirect.png` in the Asset Browser. `--yaw 90/180/270` rotates the panorama.
* Sun brightness is a heuristic (`--sun-scale`, default 0.01 × S1 intensity). Tune after baking.
* Panorama handedness (mirrored or not) is inferred from the engine's face names; if lettering or
  landmarks look mirrored in game, tell me and it's a one-line flip.

## Game files (materials, textures, models)

cs2imp reads the maps' needed Source 1 files itself from CS:GO's `pak01_dir.vpk` (install the separate **csgo legacy** app on Steam) and from loose folders, writes them into the importer's content folder, and hands Valve's importer a small `csgo` folder with no VPKs in it. This avoids `FATAL ERROR: ...pak01.vpk Failed to load file (invalid)!` from the importer. The log lists any material or model it could not find.

### Portal, Portal 2 and Left 4 Dead 2

If these are installed, cs2imp reads their files too. Each game's own `gameinfo.txt` `SearchPaths` decide what is searched (Portal 2: `update`, `portal2_dlc3..1`, `portal2`; Left 4 Dead 2: `update`, `left4dead2_dlc3..1`, `left4dead2`, `hl2`; Portal: `portal_pak`, the Half-Life 2 packs and `platform_misc`). The map's own game is searched first, guessed from its entities (override with `--game portal2|l4d2|portal|csgo`), and every other installed game fills any gaps. `cs2imp games` lists what was found; set `CS2IMP_STEAM=<folder>` if Steam is not in its default place. Maps with LZMA-compressed lumps (most official Portal 2 / L4D2 maps) are still not supported.

## Antivirus warnings (false positives)

Some antivirus programs flag `cs2imp.exe`. It is an unsigned program that writes files and starts another program (Valve's importer), which is what heuristic scanners react to; the source is all here and builds with plain `cargo build --release`. To check a download:

- Compare its SHA-256 with `SHA256SUMS.txt` on the release page.
- Verify it was built from this repo by GitHub Actions: `gh attestation verify <file> --repo SamuelH98/cs2imp`.
- Or build it yourself from source.

If a vendor flags it, submit the file as a false positive (Microsoft: https://www.microsoft.com/wdsi/filesubmission). Code signing (e.g. the free SignPath Foundation program for open-source projects) is the one fix that removes the warning for good, and is not set up yet.

## Limits

- `.pcf` -> `.vpcf` conversion is **not implemented yet.** Done and verified: the KV3 text writer/parser (`src/kv3.rs`). Not done: the PCF reader, the Source 1 -> CS2 function mapping table and the `particles.rs` integration (`--no-pcf-convert`). Blocked on real input: the map's BSP pak contains no `.pcf`, and no Source 1 install is available to the developer, so a binary PCF reader could not be checked against a real file; the only CS2 `.vpcf` available shows 9 class names, which is too few to build a mapping table without guessing. Existing behaviour (`particle_map.txt` rewrite + report) is unchanged.
- Sound/particle keys are from the VDC docs and your working setup; not yet run inside CS2. Sound-level to distance is a heuristic (70 dB = 1250 units). Soundscape `dsp` presets, `trigger_soundscape` and ambient_generic fades/LFO are not converted.

* The void/trim/cull passes need a sealed map with spawns. They refuse to run on leaks.
* `--trim` cuts along the world axes only; a rotated outer shell is not cut.
* Displacement brushes are never modified. Point `light` entities are not converted.
* Run `--dry-run --report` first. Every removed brush ID is listed.

## Credits

- [LaplaceTor/cs2-map-importer](https://github.com/LaplaceTor/cs2-map-importer) (GPL-3.0): cs2imp's call to Valve's `source1import.exe` follows its approach: `-src1contentdir` for the VMF location, running from `game/csgo/import_scripts`, and linking the Source 1 game folder as a folder named `csgo`. It is also the reference for importing models, materials and sounds from the Source 1 game files.
- [Valve's Source 2 import tools](https://developer.valvesoftware.com/wiki/Counter-Strike_2_Workshop_Tools) (`source1import.exe`), used for the actual conversion.
