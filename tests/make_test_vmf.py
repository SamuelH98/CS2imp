#!/usr/bin/env python3
"""Generate a synthetic VMF with known defects to exercise `cs2imp clean`."""
import sys

_id = [100]
def nid():
    _id[0] += 1
    return _id[0]

def box(lo, hi, mat="DEV/DEV_MEASUREWALL01A", mats=None):
    (x0, y0, z0), (x1, y1, z1) = lo, hi
    faces = [
        ((x0, y1, z1), (x1, y1, z1), (x1, y0, z1)),  # top
        ((x0, y0, z0), (x1, y0, z0), (x1, y1, z0)),  # bottom
        ((x0, y1, z1), (x0, y0, z1), (x0, y0, z0)),  # left
        ((x1, y1, z0), (x1, y0, z0), (x1, y0, z1)),  # right
        ((x1, y0, z0), (x0, y0, z0), (x0, y0, z1)),  # front
        ((x1, y1, z1), (x0, y1, z1), (x0, y1, z0)),  # back
    ]
    s = f'\tsolid\n\t{{\n\t\t"id" "{nid()}"\n'
    for i, f in enumerate(faces):
        m = mats[i] if mats else mat
        pl = " ".join("(%g %g %g)" % p for p in f)
        s += f'\t\tside\n\t\t{{\n\t\t\t"id" "{nid()}"\n\t\t\t"plane" "{pl}"\n\t\t\t"material" "{m}"\n\t\t\t"uaxis" "[1 0 0 0] 0.25"\n\t\t\t"vaxis" "[0 -1 0 0] 0.25"\n\t\t}}\n'
    return s + "\t}\n"

ND = "TOOLS/TOOLSNODRAW"
SKY = "TOOLS/TOOLSSKYBOX"
leak = "--leak" in sys.argv
w = []
# room interior 0..1024 x 0..1024 x 0..256, 64-thick shell
w.append(box((-64, -64, -64), (1088, 1088, 0)))            # floor
w.append(box((-64, -64, 256), (1088, 1088, 320)))          # ceiling
w.append(box((-64, -64, 0), (0, 1088, 256)))               # west
if not leak:
    w.append(box((1024, -64, 0), (1088, 1088, 256)))       # east
w.append(box((0, -64, 0), (1024, 0, 256)))                 # south
w.append(box((0, 1024, 0), (1024, 1088, 256)))             # north
w.append(box((400, 400, 0), (500, 500, 100)))              # crate (kept)
w.append(box((5000, 5000, 5000), (5100, 5100, 5100)))      # far void brush
w.append(box((-600, 0, 0), (-500, 100, 100)))              # 500u behind west wall: void
w.append(box((100, 100, -40), (140, 140, -10), mat=ND))    # buried nodraw inside floor
w.append(box((10, 10, 10), (10.5, 10.5, 10.5)))            # tumor sliver
w.append(box((0, 0, 0), (0.05, 1000, 200)))                # thin sliver
sky = "--sky" in sys.argv
extra_ent = ""
if sky:
    B = 20000; I = 256; T = 16
    lo, hi = B, B + I
    w.append(box((lo-T, lo-T, lo-T), (hi+T, hi+T, lo)))
    w.append(box((lo-T, lo-T, hi), (hi+T, hi+T, hi+T)))
    w.append(box((lo-T, lo-T, lo), (lo, hi+T, hi)))
    w.append(box((hi, lo-T, lo), (hi+T, hi+T, hi)))
    w.append(box((lo, lo-T, lo), (hi, lo, hi)))
    w.append(box((lo, hi, lo), (hi, hi+T, hi)))
    w.append(box((20050, 20050, 20050), (20090, 20090, 20090)))   # floating brush in the sky region
    extra_ent = f'''entity
{{
\t"id" "3"
\t"classname" "sky_camera"
\t"origin" "{B+128} {B+128} {B+128}"
\t"scale" "16"
}}
entity
{{
\t"id" "4"
\t"classname" "prop_static"
\t"origin" "20100 20100 20120"
\t"model" "models/props/test.mdl"
}}
'''
body = "".join(w)
vmf = f'''versioninfo
{{
\t"editorversion" "400"
}}
world
{{
\t"id" "1"
\t"classname" "worldspawn"
\t"skyname" "sky_dust"
{body}}}
entity
{{
\t"id" "2"
\t"classname" "info_player_terrorist"
\t"origin" "512 512 20"
}}
'''
sys.stdout.write(vmf + extra_ent)
