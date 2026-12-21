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

### Cutting at any angle (`voidcut`, part of `--trim`)

`trim` and the per-brush shrink cut along the world axes, so a brush that overshoots diagonally (a rotated roof, a slanted wall, a beam) keeps its overshoot. `voidcut` runs after them and clips every brush by the hull of the playable air that can see it, plus 32 units, in 26 directions (the axes, the edge and body diagonals) and at the brush's own slanted side angles. The brush stays convex and the new faces are nodraw.

After the hull cut, `voidcut` deals with faces that run from the playable space out into the void, such as a ledge or wall that continues through the map's wall:

* **Split.** A brush with a face that is partly seen and partly in front of nothing is split by a plane perpendicular to that face, where the seen part ends (or the plane that separates them best, repeated like a k-d tree for faces that are interleaved). Splitting changes no geometry: the pieces together are exactly the brush, so no collision and nothing visible is lost.
* **Nodraw.** A face that never has playable air in front of it (sampled at most 16 units apart) is set to nodraw. The void part of a split face is such a face, so it stops rendering.

It cannot remove anything you can see: a hull cut is rejected if a single sampled point of a face that playable air sees would fall off the brush, and the whole step is thrown away if the map no longer seals. Run it alone with `cs2imp voidcut map.vmf -o out.vmf`.

To find a face that pokes into the void, stand where you can see it, run `getpos` in the console and use `cs2imp voidfaces map.vmf --at X,Y,Z`. It lists faces that are partly seen and partly fronted by unreachable space, with the brush id and both extents. Faces whose seen and void parts are tangled together can be left over (reported as "unresolved").

### Deleting nodraw faces (`--delete-nodraw`)

Nodraw faces render nothing but stay in the imported map. `--delete-nodraw` (GUI: "Delete hidden (nodraw) faces"; alone: `cs2imp delnodraw <addon content dir> --map <map>`) removes them from the importer's `.vmap` files after the import, with a backup of every file (`--restore` puts them back).

Each mesh is rebuilt from the faces that stay: the half-edge tables are renumbered, the holes get boundary loops, and the vertex, corner, edge and face data nothing refers to is dropped. A rebuilt mesh is checked (opposite pairs, loops, index ranges), and the faces that were visible must have the same corners and materials afterwards, otherwise the file is left alone. Meshes made only of nodraw faces are kept as they are (they are blockers).

This is experimental: a mesh with deleted faces is open and no longer has a closed volume, so a brush whose hidden sides were its only backing may stop colliding from behind. Check the result in Hammer.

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
