# 🛠️ Import repairs

[← Back to the README](../README.md) · [All docs](README.md)

Steps that run after (or around) Valve's importer to fix what it gets wrong. They all run automatically.

| Step | Fixes | Jump |
|---|---|---|
| `probefix` | Probes and names lost in the import | [↓](#probefix) |
| `fixmdl` | Converted models that fail to compile | [↓](#fixmdl) |
| Material check | "Invalid Material" in Hammer | [↓](#material-check) |
| Model and texture copy | Textures and models the importer can't find | [↓](#models-and-textures) |

For entity I/O see [entity-io.md](entity-io.md).

<a id="probefix"></a>

## `probefix.rs`: probes and names lost in the import

Runs after the importer when probes or named entities exist.

The importer does not treat cs2imp's generated `env_combined_light_probe_volume` as its own. So:

1. Each probe is matched back by origin (probes are named `cs2imp_probe_NN` in the VMF).
2. Its `box_mins`, `box_maxs`, `edge_fade_dists` and `targetname` are written into the prefab `.vmap`.
3. Once at least one cs2imp probe is confirmed, the importer's own default cubemap and probe entities are removed: `env_cubemap`, `env_cubemap_box`, `env_light_probe_volume` and any other `env_combined_light_probe_volume`. **With none confirmed, nothing is removed.**
4. Entities that had a `targetname` in the VMF but came out nameless get it back when class and origin match exactly one entity.

Backups: `*.vmap.cs2imp_bak` (`cs2imp prefabs <dir> --map <map> --restore`). The log lists the probe keys the importer wrote.

<a id="fixmdl"></a>

## `fixmdl.rs`: converted models that fail to compile

Runs between model import and compile.

- Names empty `BodyGroupChoice`s (`choice_<n>`).
- Writes gray stand-ins for materials a `.vmdl` points at that exist nowhere (for example `materials/editor/gray.vmat`).

<a id="material-check"></a>

## Material check: "Invalid Material" in Hammer

The last step of the import. Every `materials/....vmat` the imported `.vmap` files point at is checked against:

1. the addon,
2. CS2's loose `content`, and
3. CS2's own `pak01_dir.vpk`.

A missing one is pointed at the closest CS2 material with the same name minus its variant ending (`concrete_floor_02_blue` → `concrete_floor_02a`). With no such material, a plain gray stand-in `.vmat` is written at the missing path.

- Only runs when CS2's packs could be read.
- Rewritten `.vmap` files get a `*.cs2imp_bak` backup.
- Tool textures (`materials/tools/`) are left to the existing stub step.

<a id="models-and-textures"></a>

## Textures and models the importer can't find

See [game-files.md](game-files.md). The extracted `materials/` and `models/` are copied into the importer's game folder (it reads `.vmt`/`.vtf` from there, not from the content folder). After the materials, every model is converted to `.vmdl` with `cs_mdl_import.exe`. Models that don't convert are listed in the log.

## Not verified

`probefix`, `fixmdl` and the model import are **not verified against a real CS2 install / in Hammer**. See [Status](status.md).
