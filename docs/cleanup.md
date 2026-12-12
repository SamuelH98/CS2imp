# 🧹 Geometry cleanup

[← Back to the README](../README.md) · [All docs](README.md)

Three passes tidy the decompiled VMF before Valve's importer sees it: `clean` (default), `--trim` and `--cull-faces`.

> **Always run `--dry-run --report` first.** Every removed brush ID is listed.
>
> ```bash
> cs2imp clean map.vmf --trim --cull-faces --dry-run --report report.txt
> ```

## `clean` (default): buried leftover brushes

Flood-fills playable air from:

- spawns,
- teleport destinations, and
- every sealed pocket marked by a light, prop, item or cubemap that is big enough for a player (a 96u cube must fit; lamp housings and wall cavities are not playable).

Glass and fences count as open. It removes brushes no playable space can see. Nodraw-only brushes survive only if they border playable air, because CS2 has no VIS.

**Hairline cracks:** if the map only seals at a coarser voxel size, the fill retries at 1.5x, 2x and 3x the voxel size rather than skipping the step. The face-cull line in the log reports the voxel actually used.

`--keep-air-gaps` (window: **Cull sealed air gaps**) turns the pocket test off and keeps every pocket with an entity in it.

### Slivers and degenerate brushes

Also part of `clean`. Thresholds are `--min-volume` (default 1.0 units³) and `--min-thickness` (default 0.1).

## `--trim`: faces that run into the void

Clips brushes that cross the playable region's padded bounding box with an axis-aligned plane. Brushes stay convex and the new face is nodraw. It then does a per-brush shrink/split and hides unseen faces.

## `--cull-faces`: nodraw and hidden faces

Sets a face to nodraw only when every sample just outside it is inside another opaque brush or in space the air cannot reach. The test is exact, so railing gaps keep their faces. Brushes left with only nodraw that do not border air are then deleted. Use `--voxel 4` with it.

## Options

| Option | Default | Effect |
|---|:-:|---|
| `--no-tumors`, `--no-void`, `--no-buried` | off | Disable one pass |
| `--min-volume F` | `1.0` | Tumor volume threshold, units³ |
| `--min-thickness F` | `0.1` | Sliver thickness threshold |
| `--trim` | off | Clip brushes to the playable region |
| `--cull-faces` | off | Retexture sides that never see playable air to nodraw |
| `--void-depth F` | `128` | Keep brushes this close to playable air |
| `--voxel F` | `8` | Flood fill voxel size |
| `--keep-air-gaps` | off | Keep every pocket with an entity in it |

## Brush entities in the wrong place

The built-in [decompiler](decompiler.md) handles this always. A compiled brush entity with an origin brush stores its geometry relative to its `origin`. The decompiler moves it back (texture shift compensated) and rebuilds the `TOOLS/TOOLSORIGIN` brush, so triggers, doors and rotators land where they were instead of at the world origin.

## Limits

- The void, trim and cull passes need a **sealed map with spawns**. They refuse to run on leaks.
- `--trim` cuts along the world axes only; a rotated outer shell is not cut.
- Displacement brushes are never modified.
