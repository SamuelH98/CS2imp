# ⌨️ Command reference

[← Back to the README](../README.md) · [All docs](README.md)

`cs2imp --help` prints every flag. With no arguments, `cs2imp` opens the window.

## Typical use

```bash
# 1. See what it would do (writes nothing)
cs2imp clean map.vmf --trim --cull-faces --dry-run --report report.txt

# 2. Full pipeline from a BSP
cs2imp import --cs2 "C:/.../Counter-Strike Global Offensive" --s1 "D:/csgo/csgo" ^
    --s1-content D:/s1content --bsp kz_map.bsp --addon kz_map --trim
# add --dry-run to print the external commands only
```

Pieces on their own:

```bash
cs2imp sky --bsp map.bsp --out <addon content dir>
cs2imp probes in.vmf
cs2imp lighting in.vmf --sky-vmat materials/skybox/x/x.vmat
cs2imp inspect in.vmf
```

## Commands

| Command | Purpose | Docs |
|---|---|---|
| `cs2imp` / `cs2imp gui` | Open the window | [README](../README.md#2-convert-a-map) |
| `cs2imp convert <map.bsp>` | One-step conversion | below |
| `cs2imp import ...` | Full pipeline with explicit paths | below |
| `cs2imp decompile <map.bsp>` | BSP → VMF only | [decompiler](decompiler.md) |
| `cs2imp clean <in.vmf>` | Cleanup, trim, face culling | [cleanup](cleanup.md) |
| `cs2imp sky ...` | Skybox panorama and cubemap | [sky](sky.md) |
| `cs2imp probes <in.vmf>` | Room-based probe volumes | [cubemaps](cubemaps.md) |
| `cs2imp lighting <in.vmf>` | Sun, ambient and fog | [sky](sky.md#lighting-that-goes-with-it) |
| `cs2imp prefabs <dir> --map <map>` | Move entities between prefab files | [prefabs](prefabs.md) |
| `cs2imp games` | List Source 1 games and packs found | [game files](game-files.md) |
| `cs2imp inspect <in.vmf>` | Summarize a VMF | |
| `cs2imp compare <a.vmf> <b.vmf>` | Compare two VMFs | |
| `cs2imp split-skybox <in.vmf>` | Split the 3D skybox into its own VMF | |
| `cs2imp init-config [tools.cfg]` | Write `tools.cfg` command templates | below |

## `convert`

```bash
cs2imp convert <map.bsp> [--name NAME] [--cs2 DIR] [--s1 DIR] [--game GAME]
                         [--no-trim] [--no-tidy-prefabs] [--tidy-dust]
```

The same one-step conversion the window does. Prefabs are tidied unless `--no-tidy-prefabs`. Materials, models and sounds are read from every installed Source 1 game; the map's own game is searched first. `GAME` is `auto` (default), `csgo`, `portal2`, `l4d2` or `portal`.

## `import`

```bash
cs2imp import --cs2 <CS2 dir> --s1 <source1 game dir> --s1-content <source1 content dir, no spaces>
              (--vmf <file> | --bsp <file>) [--addon NAME] [--map NAME]
              [--config tools.cfg] [--dry-run] [--game GAME]
              [--no-clean] [--trim] [--cull-faces] [--split-skybox]
              [--no-sky] [--no-lighting] [--no-probes] [--no-edge-fade] [--keep-air-gaps]
              [--no-sounds] [--no-particles] [--particle-map particle_map.txt] [--sun-scale 0.01]
              [--tidy-prefabs | --move-sound-to-audio-prefab | --organize-prefabs]
              [--tidy-dust] [--prefab-routes routes.txt]
```

`--cs2` is the CS2 install folder (it contains `game/` and `content/`).

## Switches at a glance

| Flag | Turns off / on | Docs |
|---|---|---|
| `--no-clean`, `--no-tumors`, `--no-void`, `--no-buried` | Cleanup passes | [cleanup](cleanup.md) |
| `--trim`, `--cull-faces` | Opt-in geometry passes | [cleanup](cleanup.md) |
| `--no-sky` | Skybox conversion | [sky](sky.md) |
| `--no-lighting` | Sun and fog conversion | [sky](sky.md) |
| `--no-probes`, `--no-edge-fade` | Cubemaps and probes | [cubemaps](cubemaps.md) |
| `--no-sounds` | Sound conversion | [sounds and particles](sounds-and-particles.md) |
| `--no-particles` | Particle mapping | [sounds and particles](sounds-and-particles.md) |
| `--tidy-prefabs`, `--no-tidy-prefabs` | Prefab routing | [prefabs](prefabs.md) |

## `tools.cfg`

`cs2imp init-config` writes `tools.cfg`, a set of command templates (`decompile`, `import`, `import_materials`, `compile_materials`, `import_model`, `compile_models`). Placeholders: `{bsp}` `{vmf}` `{map}` `{s1game}` `{s1content}` `{cs2}` `{cs2game}` `{addon}`. Quote arguments that may contain spaces. Pass it with `--config tools.cfg`.

The importer command line is copied from the [cs2-map-importer](https://github.com/LaplaceTor/cs2-map-importer) source (`source1import.exe -retail -nop4 -nop4sync -src1gameinfodir … -s2addon … -game csgo maps/<map>.vmf`). Exit codes 0 and 100 are accepted.
