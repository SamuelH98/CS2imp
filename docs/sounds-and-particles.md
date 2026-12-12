# 🔊 Sounds and particles

[← Back to the README](../README.md) · [All docs](README.md)

## Sounds

On by default. Disable with `--no-sounds`.

| Source 1 | CS2 |
|---|---|
| looping `ambient_generic` (wave has loop points) | `env_soundscape` with a one-child soundscape event (PlaySound/StopSound → Enable/Disable) |
| one-shot `ambient_generic` | `point_soundevent` (`soundName`, `startOnSpawn`; PlaySound/StopSound → StartSound/StopSound) |
| `env_soundscape`, `_proxy`, `_triggerable` | `env_soundscape` pointing at a generated soundscape event |

The generated event is built from the map's or game's `soundscapes_*.txt`:

- `playlooping`, `playrandom` and `playsoundscape` are inlined
- `positionN` targets become world-position events

Waves are copied to `<addon>/sounds/`. Events go into `<addon>/soundevents/soundevents_addon.vsndevts` between `// cs2imp begin` and `// cs2imp end`.

### Not converted

Soundscape `dsp` presets, `trigger_soundscape` and `ambient_generic` fades/LFO. Sound level to distance is a heuristic (70 dB = 1250 units).

## Particles

On by default. Disable with `--no-particles`; point at a map file with `--particle-map`.

`.pcf` → `.vpcf` **cannot be converted yet**, so:

- Effects listed in `particle_map.txt` (`s1_name = particles/x.vpcf`, in the Source 1 content folder) get their `effect_name` rewritten.
- All others are listed in `<addon>/particles_src/<map>.particles.txt` with the `.pcf` that defines them, and that `.pcf` is copied next to it.

### Why there is no PCF converter

Done and verified: the KV3 text writer/parser (`src/kv3.rs`). Parsing a real `lava_fog_lite.vpcf` and writing it back reproduces it byte for byte.

Not done: the PCF reader, the Source 1 → CS2 function mapping table and the `particles.rs` integration (`--no-pcf-convert`). It is blocked on real input: the test map's BSP pak contains no `.pcf`, and the only CS2 `.vpcf` available shows 9 class names, which is too few to build a mapping table without guessing.

Sound and particle keys come from the VDC docs and a working setup; they have not yet been run inside CS2.
