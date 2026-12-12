# 🔌 Entity I/O repair

[← Back to the README](../README.md) · [All docs](README.md)

Entity I/O that cannot work in CS2 shows up in Hammer as "Invalid Output", "Invalid Input" or "Invalid Target". Two passes remove it, one before and one after Valve's importer. Both run always.

```mermaid
flowchart LR
    A["VMF"] --> B["fixlogic<br/>before the importer"]
    B --> C["Valve's importer"]
    C --> D["ioprune<br/>after the importer"]
    D --> E["Clean prefab .vmap files"]

    classDef cs2imp fill:#ff8a00,stroke:#1b1b1b,color:#111;
    classDef valve fill:#0b2a6b,stroke:#1b1b1b,color:#fff;
    class A,B,D,E cs2imp;
    class C valve;
```

## `fixlogic.rs` (before the importer)

- Removes L4D-only entities (`info_director`, intro scenes and cameras).
- Turns `prop_car_alarm` into a `prop_static`.
- Removes the relays, timers and cases that only those drove.
- Drops connections to targets that no longer exist.

## `ioprune.rs` (after the importer)

Checks every connection in the prefab `.vmap` files against CS2's own entity definitions (`game/core/*.fgd`, `game/csgo/*.fgd`, parsed by `fgd.rs`) and drops those whose output, input or target Hammer would reject.

- Nothing is dropped unless **at least 150 classes** were read from the FGDs.
- It also clears `point_template` `Template01..16` keys (and any key the FGD types as a target) that name an entity that does not exist. That is Hammer's "Invalid Target".
- The FGD folders are `<CS2>/game/core` and `<CS2>/game/csgo`. A 0.1.0-alpha.26 bug passed the CS2 root, so this step was skipped silently.

## Backups

`*.vmap.cs2imp_bak` files are written before anything changes.

## Not verified

The connection layout of the `.vmap` is not verified in Hammer. Connections not in the expected format are left alone and counted in the log. See [Status](status.md).
