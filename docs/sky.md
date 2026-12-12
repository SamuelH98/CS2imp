# 🌌 Skyboxes

[← Back to the README](../README.md) · [All docs](README.md)

CS2imp turns a Source 1 six-face skybox into a seamless panorama CS2 can use.

```mermaid
flowchart LR
    A["6 VTF faces<br/>from the BSP's embedded files<br/>or loose folders"] --> B["Decode<br/>(DXT1 etc.)"]
    B --> C["Match pixels along the<br/>shared cube edges"]
    C --> D["Work out each face's<br/>rotation and flip"]
    D --> E["Seamless equirect panorama"]
    D --> F["h-cross cubemap"]
    E --> G["sky.vfx .vmat"]

    classDef step fill:#ff8a00,stroke:#1b1b1b,color:#111;
    class A,B,C,D,E,F,G step;
```

1. Reads the 6 VTF faces, from the BSP's embedded files or loose folders.
2. Works out each face's rotation and flip by matching pixels along the shared cube edges.
3. Writes a seamless **equirect panorama**, an **h-cross cubemap** and a `sky.vfx` `.vmat`.

On by default in `import` and `convert` (`--no-sky` to disable).

## Standalone use

```bash
cs2imp sky (--bsp map.bsp | --vmf map.vmf | --skyname NAME) [--search DIR]... --out <addon content dir>
           [--width 4096] [--yaw 0] [--hdr] [--no-cross]
```

| Option | Effect |
|---|---|
| `--bsp`, `--vmf`, `--skyname` | Where to find the sky name and faces |
| `--search DIR` | Extra loose folders to look in (repeatable) |
| `--width` | Panorama width (default 4096) |
| `--yaw 90` / `180` / `270` | Rotate the panorama |
| `--hdr` | HDR output |
| `--no-cross` | Skip the h-cross cubemap |

## Lighting that goes with it

`light_environment` gets CS2 keys (`color`, `brightness`, `skytexture` → new `env_sky`), and `env_fog_controller` becomes `env_gradient_fog`. The original Source 1 keys are kept.

```bash
cs2imp lighting in.vmf [-o out.vmf] [--sky-vmat materials/skybox/x/x.vmat] [--sun-scale 0.01] [--no-fog]
```

Sun brightness is a heuristic: `--sun-scale` defaults to 0.01 × the Source 1 intensity. Tune it after baking.

## Not verified

- That `sky.vfx` takes the equirect PNG directly. If Hammer shows a bad sky, make a texture from `*_hcross.png` or `*_equirect.png` in the Asset Browser.
- Panorama handedness (mirrored or not) is inferred from the engine's face names. If lettering or landmarks look mirrored in game, it is a one-line flip.
- That the importer passes `env_gradient_fog` and `env_sky` through. The values are also written to `*.lighting.txt`.

See [Status](status.md).
