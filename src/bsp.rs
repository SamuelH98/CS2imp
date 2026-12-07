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
    pub entities: String,
    /// Embedded files, lower-cased forward-slash paths -> bytes.
    pub pak: HashMap<String, Vec<u8>>,
}

/// Raw bytes of lump `idx` (header entries are 16 bytes each, starting at offset 8).
pub fn lump<'a>(b: &'a [u8], idx: usize) -> Result<&'a [u8], String> {
    let o = 8 + idx * 16;
    let (ofs, len) = (i32le(b, o)?, i32le(b, o + 4)?);
    let four_cc = i32le(b, o + 12)?;
    if four_cc != 0 {
        return Err("this BSP has LZMA-compressed lumps (an official or repacked map), which cs2imp cannot read yet. Use the uncompressed original of the map.".to_string());
    }
    if ofs < 0 || len < 0 || (ofs + len) as usize > b.len() {
        return Err(format!("lump {idx} out of range"));
    }
    Ok(&b[ofs as usize..(ofs + len) as usize])
}

pub fn parse(b: &[u8]) -> Result<Bsp, String> {
    if b.len() < 8 + 64 * 16 || &b[0..4] != b"VBSP" {
        return Err("not a VBSP file".into());
    }
    let entities = String::from_utf8_lossy(lump(b, 0)?).trim_end_matches('\0').to_string();
    // The embedded files are optional: a map without them (or with a compressed pakfile) still converts.
    let pak = lump(b, 40).ok().and_then(|z| unzip(z).ok()).unwrap_or_default();
    Ok(Bsp { entities, pak })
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
