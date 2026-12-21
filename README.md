<div align="center">

<img src="assets/logo-512.png" alt="CS2imp logo: Counter-Strike silhouette with an arrow pointing to the Rust gear" width="260">

# CS2imp

**Convert Source 1 maps to CS2, then fix everything Valve's importer leaves broken.**

One native Rust program. No Java, no jar, no browser, nothing to download.

[![Release](https://img.shields.io/github/v/release/SamuelH98/cs2imp?include_prereleases&style=for-the-badge&color=ff8a00&label=release)](https://github.com/SamuelH98/cs2imp/releases)
[![Build](https://img.shields.io/github/actions/workflow/status/SamuelH98/cs2imp/release.yml?style=for-the-badge&label=build)](https://github.com/SamuelH98/cs2imp/actions/workflows/release.yml)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0--or--later-blue?style=for-the-badge)](Cargo.toml)
[![Rust](https://img.shields.io/badge/built%20with-Rust-dea584?style=for-the-badge&logo=rust&logoColor=white)](https://www.rust-lang.org/)

[![Stars](https://img.shields.io/github/stars/SamuelH98/cs2imp?style=flat-square&logo=github)](https://github.com/SamuelH98/cs2imp/stargazers)
[![Issues](https://img.shields.io/github/issues/SamuelH98/cs2imp?style=flat-square)](https://github.com/SamuelH98/cs2imp/issues)
[![Last commit](https://img.shields.io/github/last-commit/SamuelH98/cs2imp?style=flat-square)](https://github.com/SamuelH98/cs2imp/commits)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-lightgrey?style=flat-square)

[Why](#why) •
[Features](#features) •
[Quick start](#quick-start) •
[How it works](#how-it-works) •
[Docs](docs/README.md) •
[Status](#status) •
[Credits](#credits)

</div>

---

> [!NOTE]
> **A hobby project, built for the CS2KZ mapping team.** CS2imp started as a side project to fix most of the issues the **CS2KZ mapping team** kept running into when bringing CS:GO maps over to CS2: missing skyboxes, lost sun and fog, no cubemaps, hidden geometry, dead entity I/O, "Invalid Material" spam in Hammer. It is built and tested against a real compiled KZ map (`kz_redemption_csgo`), but it is not limited to KZ and works on any Source 1 map.

> [!WARNING]
> CS2imp is **alpha software** (`0.1.0-alpha.29`). Several steps could not be verified inside a real CS2/Hammer install. See [Status](docs/status.md) for exactly what is and is not confirmed.

## Why

Valve's `source1import.exe` converts the map, but not much else. Skies, lighting, cubemaps, sounds, materials, models and a lot of entity logic come out missing or broken, and you end up fixing them by hand in Hammer. CS2imp wraps Valve's importer with a **prepare** stage before it and a **repair** stage after it, so you drop in a `.bsp` and get a project that opens cleanly.

## Features

| | Feature | What you get | Docs |
|:-:|---|---|:-:|
| 🪟 | **Drag-and-drop window** | Drop a `.bsp`, press **Convert**. Progress bar and a short result, no scrolling logs. | [Quick start](#quick-start) |
| 🔓 | **Built-in BSP decompiler** | BSP → VMF in-process, with displacements, entities, outputs and static props. Replaces bspsrc. | [📄](docs/decompiler.md) |
| 🧊 | **Room-aware cubemaps & light probes** | One probe volume per detected room, filled to the walls, with edge fades between neighbours. | [📄](docs/cubemaps.md) |
| 🌌 | **Seamless skyboxes** | Six VTF faces → equirect panorama + h-cross cubemap + `sky.vfx` material. | [📄](docs/sky.md) |
| ☀️ | **Sun, ambient and fog** | `light_environment` and `env_fog_controller` converted to CS2 keys. | [📄](docs/sky.md#lighting-that-goes-with-it) |
| 🧹 | **Geometry cleanup** | Removes buried brushes, slivers and void faces; optional trim and face culling. | [📄](docs/cleanup.md) |
| 🔊 | **Sounds** | `ambient_generic` and soundscapes become CS2 soundscape events and `point_soundevent`s. | [📄](docs/sounds-and-particles.md) |
| 🎞️ | **Textures and models** | Pulled from the game's VPKs, converted and compiled for you. | [📄](docs/game-files.md) |
| 🔌 | **Entity I/O repair** | Drops outputs, inputs and targets that Hammer reports as "Invalid". | [📄](docs/entity-io.md) |
| 🛠️ | **Import repairs** | Keeps probes and names, fixes model compiles, replaces missing materials. | [📄](docs/import-repairs.md) |
| 🗂️ | **Prefab tidying** | Moves entities into the right per-map prefab `.vmap`, with backups and `--restore`. | [📄](docs/prefabs.md) |
| 🎮 | **More than CS:GO** | Also reads Portal, Portal 2 and Left 4 Dead 2 content. | [📄](docs/game-files.md#supported-source-games) |
| 🛡️ | **Verifiable builds** | SHA-256 sums and GitHub build-provenance attestations on every release. | [📄](docs/antivirus.md) |

## Quick start

### 1. Get it

**Download** a build from the [Releases page](https://github.com/SamuelH98/cs2imp/releases):

| Platform | File |
|---|---|
| Windows (x86_64) | `cs2imp-windows-x86_64.exe.zip` |
| Linux (x86_64) | `cs2imp-linux-x86_64.tar.gz` |
| macOS (Intel) | `cs2imp-macos-x86_64.tar.gz` |
| macOS (Apple Silicon) | `cs2imp-macos-aarch64.tar.gz` |

**Or build it yourself** (needs [Rust](https://rustup.rs/); on Linux also `libgtk-3-dev`):

```bash
cargo build --release          # binary: target/release/cs2imp  (cs2imp.exe on Windows)
```

A command-line-only build with no GUI libraries: `cargo build --release --no-default-features`.

### 2. Convert a map

**Window:** double-click `cs2imp`, drop a `.bsp` on it (or click to browse) and press **Convert**. It finds CS2 through Steam, decompiles the map itself, cleans it, converts sky, lighting and fog, adds probes and runs Valve's importer. The project is written to:

```
<CS2>/content/csgo_addons/<mapname>
```

**Terminal:**

```bash
cs2imp convert map.bsp [--name NAME] [--cs2 DIR] [--trim]
```

Full logs go to `cs2imp_work/last_run.log` and are only shown if something fails. If CS2 or Valve's importer (Windows-only) is not available, everything else is still prepared into `<addon>/prepared/` and the window tells you so.

### 3. Prerequisites

- **CS2** with the Workshop Tools (provides `source1import.exe`, Windows only).
- **CS:GO legacy** (the separate app on Steam) for `pak01_dir.vpk`, so materials and models can be found. See [game files](docs/game-files.md).
- The **uncompressed** original of the map. LZMA-compressed BSPs (official Valve maps) are rejected with a clear message.

> Not sure what a flag does? Start with `--dry-run --report report.txt`. It writes nothing and lists every change. All commands are in the [command reference](docs/cli.md).

## How it works

```mermaid
flowchart LR
    BSP[/".bsp"/] --> S1

    subgraph PREP ["1 - 3  Prepare (cs2imp)"]
        direction TB
        S1["Read the map<br/>built-in decompiler: BSP → VMF"]
        S2["Clean up geometry<br/>clean · trim · cull-faces"]
        S3["Convert sky, lighting, probes<br/>sounds · particles"]
        S1 --> S2 --> S3
    end

    S3 --> S4

    subgraph IMPORT ["4  Create the addon"]
        direction TB
        S4["Valve's source1import.exe<br/>map, materials, models"]
    end

    S4 --> S5

    subgraph REPAIR ["5  Repair (cs2imp)"]
        direction TB
        S5["fixmdl<br/>models compile"]
        S6["probefix<br/>probes and names survive"]
        S7["ioprune<br/>no Invalid Output / Target"]
        S8["Material check<br/>no Invalid Material"]
        S9["Prefab tidy<br/>entities in the right .vmap"]
        S5 --> S6 --> S7 --> S8 --> S9
    end

    S9 --> OUT[("CS2 addon<br/>ready for Hammer")]

    classDef cs2imp fill:#ff8a00,stroke:#1b1b1b,color:#111;
    classDef valve fill:#0b2a6b,stroke:#1b1b1b,color:#fff;
    class S1,S2,S3,S5,S6,S7,S8,S9 cs2imp;
    class S4 valve;
```

<sub>Orange steps are CS2imp. Blue is Valve's own importer. More in [architecture](docs/architecture.md).</sub>

## What it fixes

| Problem | Flag / command | Fix | Docs |
|---|---|---|:-:|
| Skybox missing or wrong | `sky` *(default)* | Seamless panorama and `.vmat` | [📄](docs/sky.md) |
| Sun, ambient, fog lost | `lighting` *(default)* | CS2 `light_environment` keys, `env_sky`, `env_gradient_fog` | [📄](docs/sky.md#lighting-that-goes-with-it) |
| No cubemaps or probes | `probes` *(default)* | One filled probe per room | [📄](docs/cubemaps.md) |
| Buried leftover brushes, slivers | `clean` *(default)* | Flood fill from spawns, removes what no playable space can see | [📄](docs/cleanup.md) |
| Faces that run into the void | `--trim` | Clips brushes to the playable region | [📄](docs/cleanup.md#--trim-faces-that-run-into-the-void) |
| Hidden faces | `--cull-faces` | Hidden faces → nodraw, hidden brushes deleted | [📄](docs/cleanup.md#--cull-faces-nodraw-and-hidden-faces) |
| Brush entities in the wrong place | decompiler *(always)* | Origin brushes restored | [📄](docs/decompiler.md) |
| Sounds missing | `sounds` *(default)* | Soundscape events and `point_soundevent` | [📄](docs/sounds-and-particles.md) |
| Particles missing | `particles` *(default)* | Mapped, or listed for hand-fixing | [📄](docs/sounds-and-particles.md#particles) |
| Entities in the wrong prefab | `--tidy-prefabs` | Moves them between prefab `.vmap` files | [📄](docs/prefabs.md) |
| Textures or models not found | *always* | Copied, converted and compiled | [📄](docs/game-files.md) |
| "Invalid Output" / "Invalid Target" | *always* | `fixlogic` and `ioprune` | [📄](docs/entity-io.md) |
| Probes or names lost in import | *always* | `probefix` | [📄](docs/import-repairs.md#probefix) |
| Converted models fail to compile | *always* | `fixmdl` | [📄](docs/import-repairs.md#fixmdl) |
| Non-vis brushes block Valve's face merging | `--split-detail` (off by default) | Takes plain `func_detail` entities (no targetname, no connections) out of the main VMF just before Valve's importer, so it merges the vis world on its own. They are imported afterwards in a second importer run as `<map>_detail` (`maps/<map>_detail.vmf`); load it next to the main map in Hammer. cs2imp does not merge meshes or faces itself. Not yet checked against Valve's importer. |
| Faces poke out into the void | on with `--trim` (`voidcut`) | Splits brushes whose face is partly seen and partly in the void, cuts brushes at any angle to what the playable space sees, and sets faces that only face the void to nodraw. See `docs/cleanup.md`. |
| Too many nodraw faces | `--delete-nodraw` (off by default) | Deletes the faces that render nothing from the imported `.vmap` files, with backups (`cs2imp delnodraw --restore` undoes it). Experimental: the meshes become open, so check collision in Hammer. |
| "Invalid Material" in Hammer | *always* | Closest CS2 material, or a gray stand-in | [📄](docs/import-repairs.md#material-check) |

## 🧊 Spotlight: cubemaps that fill themselves

No hand-placed `env_cubemap`s. CS2imp finds the rooms in your map and drops one light probe volume in each, sized to the room's air plus a margin, reaching through the walls and fading into its neighbours.

```mermaid
flowchart LR
    A["Playable air"] --> B["Clearance to walls"]
    B --> C["Watershed:<br/>doorways ≤ 128u split rooms"]
    C --> D["One probe per room"]
    D --> E["Edge fades where<br/>probes overlap"]

    classDef step fill:#ff8a00,stroke:#1b1b1b,color:#111;
    class A,B,C,D,E step;
```

<p align="center">
  <img src="assets/probes-kz_redemption_csgo.png" alt="Hammer top-down view of kz_redemption_csgo with the white probe boxes CS2imp placed automatically, one per room" width="860">
  <br>
  <sub>Probe volumes (white boxes) placed automatically on <code>kz_redemption_csgo</code>, top-down in Hammer. One box per room, overlapping slightly where rooms meet.</sub>
</p>

Full algorithm, box sizing and options: [**docs/cubemaps.md**](docs/cubemaps.md).

## Documentation

| Page | Covers |
|---|---|
| [🧊 Cubemaps and light probes](docs/cubemaps.md) | Room detection, probe boxes, edge fades |
| [🌌 Skyboxes and lighting](docs/sky.md) | Panorama, cubemap, sun and fog |
| [🧹 Geometry cleanup](docs/cleanup.md) | `clean`, `--trim`, `--cull-faces` |
| [🔓 Built-in decompiler](docs/decompiler.md) | BSP → VMF, bspsrc fallback |
| [🔊 Sounds and particles](docs/sounds-and-particles.md) | Ambient sounds, soundscapes, particle mapping |
| [🔌 Entity I/O repair](docs/entity-io.md) | `fixlogic` and `ioprune` |
| [🛠️ Import repairs](docs/import-repairs.md) | `probefix`, `fixmdl`, material check |
| [🗂️ Prefab tidying](docs/prefabs.md) | Entity routing between prefab `.vmap` files |
| [🎞️ Game files](docs/game-files.md) | VPKs, models, Portal / Portal 2 / L4D2 |
| [⌨️ Command reference](docs/cli.md) | Every command and flag, `tools.cfg` |
| [🏗️ Architecture](docs/architecture.md) | Pipeline, source map, build features |
| [📋 Status](docs/status.md) | Verified vs not verified, known limits |
| [🛡️ Antivirus warnings](docs/antivirus.md) | False positives, verifying a download |

## Status

CS2imp is alpha. Verified on a real map: the decompiler, sky, cleanup, probes, lighting and the whole pipeline (with Valve's importer stubbed), plus byte-exact round-trips of the prefab and KV3 formats. **Not yet verified in a real CS2 and Hammer:** the rewritten prefab `.vmap` files, model import, I/O pruning, `probefix` and a few lighting and sky details. There is no `.pcf` → `.vpcf` converter yet.

Full list: [**docs/status.md**](docs/status.md).

## Contributing

Bug reports and pull requests are welcome, especially from people who can test the unverified items in a real CS2 + Hammer install. Useful bug reports include `cs2imp_work/last_run.log` and the map name.

```bash
cargo test --release      # includes the byte-exact prefab and KV3 round-trip tests
```

## Star history

<a href="https://star-history.com/#SamuelH98/cs2imp&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=SamuelH98/cs2imp&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=SamuelH98/cs2imp&type=Date" />
    <img alt="Star history chart for SamuelH98/cs2imp" src="https://api.star-history.com/svg?repos=SamuelH98/cs2imp&type=Date" width="720" />
  </picture>
</a>

## Contributors

<a href="https://github.com/SamuelH98/cs2imp/graphs/contributors">
  <img alt="Contributors" src="https://contrib.rocks/image?repo=SamuelH98/cs2imp" />
</a>

## Credits

- **The CS2KZ mapping team**, whose pain points CS2imp was built to fix.
- [**LaplaceTor/cs2-map-importer**](https://github.com/LaplaceTor/cs2-map-importer) (GPL-3.0): CS2imp's call to Valve's `source1import.exe` follows its approach (`-src1contentdir` for the VMF location, running from `game/csgo/import_scripts`, and linking the Source 1 game folder as a folder named `csgo`). It is also the reference for importing models, materials and sounds from the Source 1 game files.
- [**Valve's Source 2 import tools**](https://developer.valvesoftware.com/wiki/Counter-Strike_2_Workshop_Tools) (`source1import.exe`): used for the actual conversion.
- [**bspsrc**](https://github.com/ata4/bspsrc): the decompiler CS2imp's built-in one replaces, still usable through `tools.cfg`.
- [**egui / eframe**](https://github.com/emilk/egui) and [**rfd**](https://github.com/PolyMeilex/rfd): the native window and file dialogs.
- [`png`](https://crates.io/crates/png) and [`miniz_oxide`](https://crates.io/crates/miniz_oxide): image and compression support.
- `kz_redemption_csgo`: the real compiled map used for testing.
- [Mermaid](https://mermaid.js.org/), [Shields.io](https://shields.io/), [Star History](https://star-history.com/) and [contrib.rocks](https://contrib.rocks/): README diagrams, badges and charts.

## License

[GPL-3.0-or-later](Cargo.toml)

<div align="center">
<sub>Counter-Strike and Counter-Strike 2 are trademarks of Valve Corporation. CS2imp is an unofficial community tool and is not affiliated with or endorsed by Valve.</sub>
</div>
