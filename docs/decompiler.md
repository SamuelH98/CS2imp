# 🔓 Built-in decompiler

[← Back to the README](../README.md) · [All docs](README.md)

BSP → VMF is done by CS2imp itself, replacing bspsrc:

```bash
cs2imp decompile map.bsp [-o map.vmf]
```

## What it rebuilds

- world and brush-entity solids, with texture axes
- displacements
- all entities (outputs become `connections`)
- static props
- brush entities with an origin brush, moved back to where they were with a rebuilt `TOOLS/TOOLSORIGIN` brush (texture shift compensated)

## Not rebuilt

Overlays, detail sprites, occluders and area portals.

## Compressed BSPs

LZMA-compressed BSPs (official Valve maps) are rejected with a clear message. Use the uncompressed original of a map.

## Verified

On a real map (`kz_redemption_csgo`): 3,989 brushes (all 53 displacements included) and 345 entities. The result's extents match the BSP's own world model exactly.

## Prefer bspsrc?

```bash
cs2imp init-config          # writes tools.cfg
```

Set this in `tools.cfg`, then pass `--config tools.cfg`:

```
decompile = java -jar bspsrc.jar "{bsp}" -o "{vmf}"
```
