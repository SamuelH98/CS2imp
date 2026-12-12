# 🎞️ Game files (materials, textures, models)

[← Back to the README](../README.md) · [All docs](README.md)

CS2imp reads the Source 1 files a map needs itself:

- from CS:GO's `pak01_dir.vpk` (install the separate **CS:GO legacy** app on Steam), and
- from loose folders.

It writes them into the importer's content folder and hands Valve's importer a small `csgo` folder with no VPKs in it. This avoids:

```
FATAL ERROR: ...pak01.vpk Failed to load file (invalid)!
```

The log lists any material or model it could not find.

## What happens to them

1. The extracted `materials/` and `models/` are written to the content folder and also copied into the importer's game folder (it reads `.vmt`/`.vtf` from there, not from the content folder).
2. Materials are converted from a file list and compiled (`import_materials` / `compile_materials` in `tools.cfg`).
3. Every model is converted to `.vmdl` with `cs_mdl_import.exe` (`import_model` / `compile_models`). Models that don't convert are listed in the log.
4. [`fixmdl`](import-repairs.md#fixmdl) repairs converted models that would fail to compile.

Model import is **not verified against a real CS2 install**.

## Supported source games

If these are installed, cs2imp reads their files too. Each game's own `gameinfo.txt` `SearchPaths` decide what is searched.

| Game | Search path |
|---|---|
| **CS:GO** | `pak01_dir.vpk` and loose folders |
| **Portal 2** | `update`, `portal2_dlc3..1`, `portal2` |
| **Left 4 Dead 2** | `update`, `left4dead2_dlc3..1`, `left4dead2`, `hl2` |
| **Portal** | `portal_pak`, the Half-Life 2 packs, `platform_misc` |

The map's own game is searched first, guessed from its entities. Override with `--game auto`, `csgo`, `portal2`, `l4d2` or `portal`. Every other installed game fills any gaps.

```bash
cs2imp games [--steam <Steam or library folder>]    # list what was found
```

Set `CS2IMP_STEAM=<folder>` if Steam is not in its default place.

> Maps with LZMA-compressed lumps (most official Portal 2 and L4D2 maps) are still not supported.

## L4D2 entities

L4D-only entities that cannot work in CS2 are removed by [`fixlogic`](entity-io.md).
