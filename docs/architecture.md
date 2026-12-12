# 🏗️ Architecture

[← Back to the README](../README.md) · [All docs](README.md)

## Pipeline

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

Orange steps are CS2imp. Blue is Valve's own importer. [`fixlogic`](entity-io.md) (L4D-only entity removal) also runs before the importer.

The window's progress bar follows five steps: *Reading the map*, *Cleaning up geometry*, *Converting sky, lighting and probes*, *Creating the CS2 addon*, *Done*.

If CS2 or Valve's importer (Windows-only) is not available, everything before step 4 is still written to `<addon>/prepared/`.

## Source map

| Module | Job | Docs |
|---|---|---|
| `bsp.rs`, `decompile.rs`, `vmf.rs`, `geom.rs` | BSP reader, built-in decompiler, VMF model, geometry helpers | [decompiler](decompiler.md) |
| `clean.rs`, `trim.rs`, `shrink.rs` | Buried-brush removal, trim to the playable region, face culling | [cleanup](cleanup.md) |
| `probes.rs`, `probefix.rs` | Room detection, probe volumes, post-import probe repair | [cubemaps](cubemaps.md) |
| `sky.rs`, `skyconv.rs`, `vtf.rs` | Skybox seam matching, panorama output, VTF decoding | [sky](sky.md) |
| `lighting.rs` | Sun, ambient and fog conversion | [sky](sky.md#lighting-that-goes-with-it) |
| `sounds.rs`, `particles.rs`, `kv3.rs` | Sound events, particle mapping, KV3 `.vpcf` writer | [sounds and particles](sounds-and-particles.md) |
| `fixlogic.rs`, `ioprune.rs`, `fgd.rs` | Entity I/O repair, FGD parser | [entity I/O](entity-io.md) |
| `fixmdl.rs`, `fixmat.rs`, `assets.rs`, `vpk.rs`, `games.rs` | Model and material repair, game-file lookup, VPK reader | [import repairs](import-repairs.md), [game files](game-files.md) |
| `prefabs.rs`, `dmx.rs`, `prefab_routes.txt` | Prefab `.vmap` reading, writing, routing | [prefabs](prefabs.md) |
| `pipeline.rs`, `job.rs`, `progress.rs`, `report.rs` | Orchestration, progress and reports | |
| `gui.rs`, `main.rs` | Window and CLI | [cli](cli.md) |

## Build features

| Feature | Default | Notes |
|---|:-:|---|
| `gui` | on | `eframe`/`egui` window and `rfd` file dialogs. On Linux needs `libgtk-3-dev`. |

```bash
cargo build --release                          # window + CLI
cargo build --release --no-default-features   # CLI only, no GUI libraries
cargo test --release                           # includes byte-exact prefab and KV3 round-trip tests
```

Test data lives in `tests/data` (two real importer prefab outputs and a real `.vpcf`).
