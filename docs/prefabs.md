# 🗂️ Prefab tidying

[← Back to the README](../README.md) · [All docs](README.md)

> [!WARNING]
> Experimental. Hammer and the CS2 compiler accepting the rewritten `.vmap` files is not yet confirmed (except the `point_soundevent` route). If Hammer complains, run `--restore` and report what it said.

After `source1import` has run, CS2imp can move entities between its per-map prefab files:

```
maps/prefabs/<map>/<map>_{gameplay,environment,lighting,cubemaps,audio,nav}[_prefab].vmap
```

Routing comes from `src/prefab_routes.txt` (`classname = prefab`; a trailing `*` matches a prefix). Override with `--prefab-routes FILE`.

## Routes

| Entity | Moves to | Status |
|---|---|---|
| `point_soundevent` | `_audio` (next to `env_soundscape`) | Confirmed working in Hammer |
| omni lights (`light_omni*`) | `_lighting` | cs2imp's own proposal |
| `env_sky`, `env_gradient_fog` | `_environment` | cs2imp's own proposal |
| `env_combined_light_probe_volume` | `_cubemaps` | cs2imp's own proposal |
| `func_dustcloud` | `_environment` | cs2imp's own proposal (off by default) |

One section per checkbox in `prefab_routes.txt`.

## What moves with an entity

An entity moves with its whole subtree: properties, plug list, transform pin, connections, and for brush entities the `CMapMesh` and polygon-mesh data. In the destination it:

- gets a fresh `nodeID`,
- keeps its `referenceID` unless that is taken, and
- has its `map_subasset_reference_*` entries carried over.

## What is left alone

An entity whose subtree is shared with other nodes, or whose name is wired to or from entities that would stay behind (names are local to a prefab file), is left where it is and reported.

## Safety

- `*.vmap.cs2imp_bak` backups are written first.
- Every output is re-read and checked before it replaces anything.
- Any error restores the originals.

```bash
cs2imp prefabs <prefab dir> --map <map> --dry-run     # show the plan
cs2imp prefabs <prefab dir> --map <map> --restore     # put the backups back
```

## Switches

| Where | How |
|---|---|
| Window | **Tidy prefabs** list: one switch each for sounds, omni lights, sky and fog, light probes and `func_dustcloud`. Omni lights and dust clouds start switched off |
| `convert` | on by default; `--no-tidy-prefabs`, `--tidy-dust` |
| `import` | `--tidy-prefabs`, or the older `--move-sound-to-audio-prefab` / `--organize-prefabs` |
| Standalone | `cs2imp prefabs ...` with `--extended`, `--prefab-routes`, `--dry-run`, `--restore` |

## How it was checked

The binary DMX 9 layout (`src/dmx.rs`) was derived from two real importer outputs, kept in `tests/data`. Reading and writing them again reproduces **both byte for byte**. The reader refuses anything outside what those files show (other DMX encodings, binary/time attribute types) instead of guessing.

On those same two files, `point_soundevent` moves from `_gameplay` into `_audio`; node IDs and referenceIDs stay unique, the subasset tables follow, the output re-parses, and an independent parser agrees. Brush entities (`trigger_teleport`, 16 of them with meshes) move together with all their mesh elements and materials. Backup, rollback after a mid-write failure and `--restore` are tested.

Still unverified: the importer's own routing table (only what the two samples show is known), the extended routes, whether `soundevent` is the only other key that feeds `map_subasset_reference_*` for sounds, and files with more complex content than the two samples. See [Status](status.md).
