//! Just enough VBSP to pull the entity lump and the embedded pakfile (a ZIP) out of a .bsp.

use std::collections::HashMap;

fn i32le(b: &[u8], o: usize) -> Result<i32, String> {
    b.get(o..o + 4).map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| "BSP truncated".to_string())
}
fn u16le(b: &[u8], o: usize) -> usize {
    u16::from_le_bytes([b[o], b[o + 1]]) as usize
}
fn u32le(b: &[u8], o: usize) -> usize {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize
}

pub struct Bsp {
    /// VBSP version from the header (17-18 = pre-release HL2, 19 = Half-Life 2 / CS:S era / Portal, 20 = Orange Box on: TF2, EP2, L4D, Alien Swarm, late CS:S / DoD:S, 21 = CS:GO, Portal 2, L4D2).
    pub version: i32,
    /// How the lump directory is laid out (see [`Layout`]).
    pub layout: Layout,
    pub entities: String,
    /// Embedded files, lower-cased forward-slash paths -> bytes.
    pub pak: HashMap<String, Vec<u8>>,
}

/// Field order of the 64 lump directory entries. Almost every Source 1 game stores `{fileofs, filelen, version,
/// fourCC}`; Left 4 Dead 2 stores `{version, fileofs, filelen, fourCC}`. Read with the wrong order, the entity lump
/// of an L4D2 map "starts" at offset 0, so the map looks truncated or garbage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Standard,
    L4d2,
}

/// Lump data starts after the header: 4 ident + 4 version + 64 * 16 lump entries + 4 map revision.
const HEADER_END: i64 = 8 + 64 * 16 + 4;

/// `(offset, length, fourCC)` of lump `idx` read in the given field order.
fn entry(b: &[u8], idx: usize, layout: Layout) -> Result<(i32, i32, i32), String> {
    let o = 8 + idx * 16;
    let (f0, f1, f2, f3) = (i32le(b, o)?, i32le(b, o + 4)?, i32le(b, o + 8)?, i32le(b, o + 12)?);
    Ok(match layout {
        Layout::Standard => (f0, f1, f3),
        Layout::L4d2 => (f1, f2, f3),
    })
}

/// Which field order this file uses. A layout is right when every non-empty lump lies after the header and inside
/// the file; the standard order is tried first, so every game but L4D2 is unaffected.
pub fn layout(b: &[u8]) -> Layout {
    let fits = |l: Layout| {
        (0..64).all(|i| match entry(b, i, l) {
            Ok((ofs, len, _)) => len == 0 || (len > 0 && (ofs as i64) >= HEADER_END && ofs as i64 + len as i64 <= b.len() as i64),
            Err(_) => false,
        })
    };
    if fits(Layout::Standard) {
        Layout::Standard
    } else if fits(Layout::L4d2) {
        Layout::L4d2
    } else {
        Layout::Standard
    }
}

/// `(file offset, length)` of lump `idx`, whatever the directory layout. Compressed lumps are refused.
pub fn lump_range(b: &[u8], idx: usize) -> Result<(usize, usize), String> {
    let (ofs, len, four_cc) = entry(b, idx, layout(b))?;
    if four_cc != 0 {
        return Err("this BSP has LZMA-compressed lumps (an official or repacked map), which cs2imp cannot read yet. Use the uncompressed original of the map.".to_string());
    }
    if ofs < 0 || len < 0 || (ofs as i64 + len as i64) as usize > b.len() {
        return Err(format!("lump {idx} out of range"));
    }
    Ok((ofs as usize, len as usize))
}

/// Raw bytes of lump `idx` (header entries are 16 bytes each, starting at offset 8).
pub fn lump<'a>(b: &'a [u8], idx: usize) -> Result<&'a [u8], String> {
    let (ofs, len) = lump_range(b, idx)?;
    Ok(&b[ofs..ofs + len])
}

pub fn parse(b: &[u8]) -> Result<Bsp, String> {
    if b.len() < 8 + 64 * 16 || &b[0..4] != b"VBSP" {
        return Err("not a VBSP file".into());
    }
    let entities = String::from_utf8_lossy(lump(b, 0)?).trim_end_matches('\0').to_string();
    // The embedded files are optional: a map without them (or with a compressed pakfile) still converts.
    let pak = lump(b, 40).ok().and_then(|z| unzip(z).ok()).unwrap_or_default();
    Ok(Bsp { version: i32le(b, 4)?, layout: layout(b), entities, pak })
}

/// Extract the value of the first `"skyname"` key from entity-lump text.
pub fn skyname(ents: &str) -> Option<String> {
    for line in ents.lines() {
        let t: Vec<&str> = line.split('"').collect();
        if t.len() >= 4 && t[1].eq_ignore_ascii_case("skyname") {
            return Some(t[3].to_string());
        }
    }
    None
}

pub fn unzip(z: &[u8]) -> Result<HashMap<String, Vec<u8>>, String> {
    let mut out = HashMap::new();
    if z.len() < 22 {
        return Ok(out);
    }
    let mut eocd = None;
    let mut i = z.len() - 22;
    loop {
        if z[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
            eocd = Some(i);
            break;
        }
        if i == 0 || z.len() - i > 70000 {
            break;
        }
        i -= 1;
    }
    let e = eocd.ok_or("no zip directory in pakfile")?;
    let n = u16le(z, e + 10);
    let mut p = u32le(z, e + 16);
    for _ in 0..n {
        if p + 46 > z.len() || z[p..p + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let method = u16le(z, p + 10);
        let csize = u32le(z, p + 20);
        let (nl, el, cl) = (u16le(z, p + 28), u16le(z, p + 30), u16le(z, p + 32));
        let lho = u32le(z, p + 42);
        let name = String::from_utf8_lossy(&z[p + 46..p + 46 + nl]).replace('\\', "/").to_ascii_lowercase();
        p += 46 + nl + el + cl;
        if lho + 30 > z.len() {
            continue;
        }
        let (lnl, lel) = (u16le(z, lho + 26), u16le(z, lho + 28));
        let start = lho + 30 + lnl + lel;
        if start + csize > z.len() {
            continue;
        }
        let raw = &z[start..start + csize];
        let data = match method {
            0 => raw.to_vec(),
            8 => match miniz_oxide::inflate::decompress_to_vec(raw) {
                Ok(d) => d,
                Err(_) => continue,
            },
            _ => continue,
        };
        out.insert(name, data);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A BSP with only an entity lump, with its directory entry written in either field order.
    fn bsp(version: i32, l4d2: bool, ents: &str) -> Vec<u8> {
        let ofs = (8 + 64 * 16 + 4) as i32;
        let mut b = vec![0u8; ofs as usize];
        b[0..4].copy_from_slice(b"VBSP");
        b[4..8].copy_from_slice(&version.to_le_bytes());
        let (len, e) = (ents.len() as i32, 8);
        let f: [i32; 4] = if l4d2 { [0, ofs, len, 0] } else { [ofs, len, 0, 0] };
        for (i, v) in f.iter().enumerate() {
            b[e + i * 4..e + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(ents.as_bytes());
        b
    }

    #[test]
    fn reads_both_lump_directory_layouts() {
        let ents = "{\n\"classname\" \"worldspawn\"\n}\n";
        for (l4d2, want) in [(false, Layout::Standard), (true, Layout::L4d2)] {
            let b = bsp(21, l4d2, ents);
            assert_eq!(layout(&b), want);
            let p = parse(&b).unwrap();
            assert_eq!((p.version, p.layout, p.entities.as_str()), (21, want, ents));
        }
    }

    #[test]
    fn empty_bsp_defaults_to_the_standard_layout() {
        let b = bsp(19, false, "");
        assert_eq!(layout(&b), Layout::Standard);
        assert_eq!(parse(&b).unwrap().version, 19);
    }
}
