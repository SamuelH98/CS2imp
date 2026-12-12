# 🧊 Cubemaps and light probes

[← Back to the README](../README.md) · [All docs](README.md)

Hand-placing cubemaps is tedious, and a map with none looks flat in CS2. CS2imp **fills the map with probes for you**: one `env_combined_light_probe_volume` per room, with the number of rooms worked out from the map itself.

## Example: `kz_redemption_csgo`

<p align="center">
  <img src="../assets/probes-kz_redemption_csgo.png" alt="Hammer top-down view of kz_redemption_csgo with the white probe boxes CS2imp placed automatically, one per room" width="860">
  <br>
  <sub>Probe volumes (white boxes) placed automatically, top-down in Hammer. The big central hall is one large volume, the side areas are split into several smaller rooms at their doorways, and neighbouring boxes overlap a little.</sub>
</p>

## How rooms are found

```mermaid
flowchart TD
    A["Playable air<br/>(same flood fill the culler uses)"] --> B["Resample to ~32u cells"]
    B --> C["Clearance of every cell<br/>to the nearest wall"]
    C --> D["Watershed over the clearance"]
    D --> E{"Opening between<br/>two spaces ≤ 128u?"}
    E -- "yes: doorway" --> F["Always separate rooms"]
    E -- "no: wide opening or big hall" --> G["Merge into one room"]
    F --> H["Fold small slivers into a neighbour<br/>Tiny pockets join the nearest room"]
    G --> H
    H --> I["Probe at the roomiest spot near the room centre<br/>(or at the map's own env_cubemap inside it)"]
    I --> J["Box = room air + margin 64u<br/>reaches 32u through walls"]
    J --> K{"Overlaps a larger probe<br/>by ≥ 20% of its volume?"}
    K -- yes --> L["edge_fade_dists on the<br/>overlapping axis only"]
    K -- no --> M["No fade key"]
    L --> N["env_combined_light_probe_volume<br/>named cs2imp_probe_NN"]
    M --> N
    N --> O["After the importer: probefix writes<br/>box, fade and name into the prefab .vmap"]

    classDef step fill:#ff8a00,stroke:#1b1b1b,color:#111;
    classDef decide fill:#0b2a6b,stroke:#1b1b1b,color:#fff;
    class A,B,C,D,F,G,H,I,J,L,M,N,O step;
    class E,K decide;
```

In words:

1. Playable air (the same flood fill the [cleanup](cleanup.md) culler uses) is resampled to ~32u cells.
2. Every cell gets its clearance to the nearest wall.
3. A watershed over the clearance splits the air at narrow passes. **Doorways (opening ≤ 128u) always separate rooms**, wide openings and big halls merge, and small slivers are folded into a neighbour.
4. Tiny disconnected pockets (a cell behind bars) join the nearest room.
5. Each probe sits at the roomy spot nearest the middle of its room, or at the map's own `env_cubemap` inside it.

## Box size

Each probe gets a box of the room's air plus `--margin` (default 64u), so neighbours overlap a little.

- A box goes `--wall-margin` (default 32u) past a room's air through the wall, so floors, ceilings and wall surfaces are inside it.
- A box only reaches `--margin` (64u) into a neighbouring room's air.
- `--max-room-size` (off by default) cuts rooms wider than that into tiles.

## Edge fades

A probe that overlaps a larger one a lot (≥ 20% of its own volume) gets `edge_fade_dists` so the two blend instead of leaving a seam.

- Only on an axis where a larger neighbour overlaps it on **both** faces (a fade at a face with nothing behind it would just go dark).
- At most a quarter of the box and 256u.
- Probes that do not need it get no key at all.

## Options

| Option | Default | Effect |
|---|:-:|---|
| *(automatic)* | on | Rooms are always detected from the map. |
| `--no-probes` | off | Turn the volumes off. Window: **Cubemaps and light probes** checkbox. |
| `--margin` | `64` | How far a box reaches into a neighbouring room's air. |
| `--wall-margin` | `32` | How far a box goes past a room's air through the wall. |
| `--max-room-size` | off | Cut rooms wider than this into tiles. |
| `--no-edge-fade` | off | Disable edge fades. Window: **Fade the edges** checkbox. |
| `--rooms N` or `MIN-MAX` | n/a | Experiments only, on the standalone `cs2imp probes` command. |
| `--merge-threshold` | `0.3` | Standalone `probes` command: room merge threshold. |
| `--fade-overlap` | `0.2` | Standalone `probes` command: overlap needed before a fade is added. |
| `--voxel` | `16` | Standalone `probes` command: voxel size. |

Run it on its own with:

```bash
cs2imp probes in.vmf [-o out.vmf] [--rooms 8-12] [--margin 64] [--dry-run]
```

## After the importer

Valve's importer does not treat cs2imp's generated probes as its own. [`probefix`](import-repairs.md#probefix) matches each probe back by origin and writes its box, fade and name into the prefab `.vmap`, then removes the importer's default cubemap entities.

## Not verified

That the importer passes `env_combined_light_probe_volume` through is not confirmed in a real CS2 install. The values are also written to `*.probes.txt` so you can place them by hand. See [Status](status.md).
