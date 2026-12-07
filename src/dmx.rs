//! Minimal reader/writer for Valve's binary DMX, **`encoding binary 9`** only (what Hammer's `.vmap`
//! files use: `<!-- dmx encoding binary 9 format vmap 40 -->`).
//!
//! The layout below was derived from, and is verified against, two real files written by Valve's
//! `source1import` (`kz_redemption_csgo_audio_prefab.vmap`, `..._gameplay.vmap`, in `tests/data`):
//! reading and writing them again reproduces both byte for byte (see the tests). Anything the samples do
//! not cover is rejected with an error instead of being guessed, so a file this module cannot handle
//! exactly is never rewritten lossily.
//!
//! ```text
//! header line "<!-- dmx encoding binary 9 format <fmt> <ver> -->\n", then one NUL byte
//! i32 prefix element count; each: i32 attribute count, then attributes with INLINE names/strings
//! i32 string-table count, then that many NUL-terminated strings
//! i32 element count
//! element headers: { i32 class (string idx), i32 name (string idx), [u8;16] guid } * count
//! element bodies:  { i32 attribute count, attributes } * count
//! attribute: i32 name (string idx) (inline NUL string in the prefix), u8 type, value
//! type: base type, or `0x20 | base` for an array (i32 count, then the values)
//! values: Element = i32 index (-1 = null); String = i32 string idx, but INLINE NUL-terminated inside
//!         arrays and in the prefix; fixed-size types are raw little-endian bytes.
//! ```
//! Base types seen in the samples: 1 element, 2 int, 3 float, 4 bool, 5 string, 8 color, 10 vector3,
//! 12 qangle, 15 uint64 (and arrays of 1, 2, 5, 9, 10, 11). Fixed sizes for 9, 11, 13, 14 and 16 follow
//! the same rule (float vectors, 4x4 matrix, byte) but did not occur in the samples. Binary (6) and
//! type 7 are rejected.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Name {
    /// Index into the string table (inside elements).
    Idx(i32),
    /// Inline NUL-terminated name (prefix elements only).
    Inline(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    /// Index into `Doc::elements`, or -1.
    Element(i32),
    /// String-table index.
    StrIdx(i32),
    /// Inline NUL-terminated string.
    StrInline(Vec<u8>),
    /// Fixed-size value, raw little-endian bytes.
    Raw(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    One(Scalar),
    Many(Vec<Scalar>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    pub name: Name,
    /// The type byte as stored (array flag `0x20` included).
    pub ty: u8,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub class: i32,
    pub name: i32,
    pub guid: [u8; 16],
    pub attrs: Vec<Attr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Doc {
    /// The header line including its trailing `\n` (the NUL after it is implied).
    pub header: Vec<u8>,
    pub prefix: Vec<Vec<Attr>>,
    pub strings: Vec<Vec<u8>>,
    pub elements: Vec<Element>,
}

#[derive(Debug)]
pub struct DmxError(pub String);

impl fmt::Display for DmxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<DmxError> for String {
    fn from(e: DmxError) -> String {
        e.0
    }
}

const ARRAY: u8 = 0x20;
const HEADER_START: &[u8] = b"<!-- dmx encoding binary 9 format ";

fn fixed_size(base: u8) -> Option<usize> {
    Some(match base {
        2 | 3 | 8 => 4,
        4 | 16 => 1,
        9 | 15 => 8,
        10 | 12 => 12,
        11 | 13 => 16,
        14 => 64,
        _ => return None,
    })
}

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn err<T>(&self, what: &str) -> Result<T, DmxError> {
        Err(DmxError(format!("DMX: {what} (at byte {})", self.p)))
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], DmxError> {
        if self.b.len() - self.p < n {
            return self.err("unexpected end of file");
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, DmxError> {
        Ok(self.take(1)?[0])
    }
    fn i32(&mut self) -> Result<i32, DmxError> {
        let s = self.take(4)?;
        Ok(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    /// A count that must plausibly fit in the rest of the file (`min` bytes per item).
    fn count(&mut self, min: usize) -> Result<usize, DmxError> {
        let n = self.i32()?;
        if n < 0 || (n as usize).saturating_mul(min) > self.b.len() - self.p {
            return self.err(&format!("implausible count {n}"));
        }
        Ok(n as usize)
    }
    fn cstr(&mut self) -> Result<Vec<u8>, DmxError> {
        match self.b[self.p..].iter().position(|&c| c == 0) {
            Some(e) => {
                let v = self.b[self.p..self.p + e].to_vec();
                self.p += e + 1;
                Ok(v)
            }
            None => self.err("unterminated string"),
        }
    }
}

fn read_scalar(c: &mut Cur, base: u8, inline_str: bool) -> Result<Scalar, DmxError> {
    Ok(match base {
        1 => Scalar::Element(c.i32()?),
        5 if inline_str => Scalar::StrInline(c.cstr()?),
        5 => Scalar::StrIdx(c.i32()?),
        b => match fixed_size(b) {
            Some(n) => Scalar::Raw(c.take(n)?.to_vec()),
            None => return c.err(&format!("unsupported attribute type {b}")),
        },
    })
}

fn read_attr(c: &mut Cur, prefix: bool) -> Result<Attr, DmxError> {
    let name = if prefix { Name::Inline(c.cstr()?) } else { Name::Idx(c.i32()?) };
    let ty = c.u8()?;
    let base = ty & !ARRAY;
    let value = if ty & ARRAY != 0 {
        let n = c.count(1)?;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(read_scalar(c, base, true)?);
        }
        Value::Many(v)
    } else {
        Value::One(read_scalar(c, base, prefix)?)
    };
    Ok(Attr { name, ty, value })
}

fn write_i32(o: &mut Vec<u8>, v: i32) {
    o.extend_from_slice(&v.to_le_bytes());
}

fn write_scalar(o: &mut Vec<u8>, s: &Scalar) {
    match s {
        Scalar::Element(i) | Scalar::StrIdx(i) => write_i32(o, *i),
        Scalar::StrInline(b) => {
            o.extend_from_slice(b);
            o.push(0);
        }
        Scalar::Raw(b) => o.extend_from_slice(b),
    }
}

fn write_attr(o: &mut Vec<u8>, a: &Attr) {
    match &a.name {
        Name::Idx(i) => write_i32(o, *i),
        Name::Inline(b) => {
            o.extend_from_slice(b);
            o.push(0);
        }
    }
    o.push(a.ty);
    match &a.value {
        Value::One(s) => write_scalar(o, s),
        Value::Many(v) => {
            write_i32(o, v.len() as i32);
            for s in v {
                write_scalar(o, s);
            }
        }
    }
}

impl Doc {
    pub fn read(bytes: &[u8]) -> Result<Doc, DmxError> {
        if !bytes.starts_with(HEADER_START) {
            return Err(DmxError("not a binary DMX 9 file (only `encoding binary 9` is supported)".into()));
        }
        let nl = match bytes.iter().position(|&c| c == b'\n') {
            Some(i) => i,
            None => return Err(DmxError("DMX: header line has no newline".into())),
        };
        let header = bytes[..=nl].to_vec();
        let mut c = Cur { b: bytes, p: nl + 1 };
        if c.u8()? != 0 {
            return c.err("expected NUL after the header line");
        }
        let np = c.count(4)?;
        let mut prefix = Vec::with_capacity(np);
        for _ in 0..np {
            let na = c.count(2)?;
            let mut attrs = Vec::with_capacity(na);
            for _ in 0..na {
                attrs.push(read_attr(&mut c, true)?);
            }
            prefix.push(attrs);
        }
        let ns = c.count(1)?;
        let mut strings = Vec::with_capacity(ns);
        for _ in 0..ns {
            strings.push(c.cstr()?);
        }
        let ne = c.count(24)?;
        let mut elements: Vec<Element> = Vec::with_capacity(ne);
        for _ in 0..ne {
            let class = c.i32()?;
            let name = c.i32()?;
            let mut guid = [0u8; 16];
            guid.copy_from_slice(c.take(16)?);
            elements.push(Element { class, name, guid, attrs: vec![] });
        }
        for i in 0..ne {
            let na = c.count(5)?;
            let mut attrs = Vec::with_capacity(na);
            for _ in 0..na {
                attrs.push(read_attr(&mut c, false)?);
            }
            elements[i].attrs = attrs;
        }
        if c.p != bytes.len() {
            return c.err(&format!("{} unexpected trailing bytes", bytes.len() - c.p));
        }
        let doc = Doc { header, prefix, strings, elements };
        doc.validate()?;
        Ok(doc)
    }

    /// Indices must point inside the string table / element list.
    fn validate(&self) -> Result<(), DmxError> {
        let ns = self.strings.len() as i32;
        let ne = self.elements.len() as i32;
        let bad = |what: &str, i: i32| Err(DmxError(format!("DMX: {what} index {i} out of range")));
        for (n, e) in self.elements.iter().enumerate() {
            if e.class < 0 || e.class >= ns {
                return bad("class", e.class);
            }
            if e.name < 0 || e.name >= ns {
                return bad("element name", e.name);
            }
            for a in &e.attrs {
                if let Name::Idx(i) = a.name {
                    if i < 0 || i >= ns {
                        return bad("attribute name", i);
                    }
                }
                let scal: Vec<&Scalar> = match &a.value {
                    Value::One(s) => vec![s],
                    Value::Many(v) => v.iter().collect(),
                };
                for s in scal {
                    match s {
                        Scalar::StrIdx(i) if *i < 0 || *i >= ns => return bad("string", *i),
                        Scalar::Element(i) if *i < -1 || *i >= ne => {
                            return Err(DmxError(format!("DMX: element {n} references element {i}, out of range")))
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    pub fn write(&self) -> Vec<u8> {
        let mut o = self.header.clone();
        o.push(0);
        write_i32(&mut o, self.prefix.len() as i32);
        for p in &self.prefix {
            write_i32(&mut o, p.len() as i32);
            for a in p {
                write_attr(&mut o, a);
            }
        }
        write_i32(&mut o, self.strings.len() as i32);
        for s in &self.strings {
            o.extend_from_slice(s);
            o.push(0);
        }
        write_i32(&mut o, self.elements.len() as i32);
        for e in &self.elements {
            write_i32(&mut o, e.class);
            write_i32(&mut o, e.name);
            o.extend_from_slice(&e.guid);
        }
        for e in &self.elements {
            write_i32(&mut o, e.attrs.len() as i32);
            for a in &e.attrs {
                write_attr(&mut o, a);
            }
        }
        o
    }

    pub fn string(&self, i: i32) -> &[u8] {
        self.strings.get(i as usize).map(|v| v.as_slice()).unwrap_or(b"")
    }

    /// Index of `s` in the string table, appending it when absent. Appending never changes an existing index.
    pub fn intern(&mut self, s: &[u8]) -> i32 {
        if let Some(i) = self.strings.iter().position(|x| x == s) {
            return i as i32;
        }
        self.strings.push(s.to_vec());
        (self.strings.len() - 1) as i32
    }

    pub fn class_of(&self, el: usize) -> &[u8] {
        self.string(self.elements[el].class)
    }

    pub fn attr(&self, el: usize, name: &str) -> Option<&Attr> {
        self.elements[el].attrs.iter().find(|a| matches!(a.name, Name::Idx(i) if self.string(i) == name.as_bytes()))
    }

    pub fn attr_mut(&mut self, el: usize, name: &str) -> Option<&mut Attr> {
        let idx = self.strings.iter().position(|s| s == name.as_bytes())? as i32;
        self.elements[el].attrs.iter_mut().find(|a| a.name == Name::Idx(idx))
    }

    /// A single string attribute (table index) as text.
    pub fn attr_str(&self, el: usize, name: &str) -> Option<String> {
        match &self.attr(el, name)?.value {
            Value::One(Scalar::StrIdx(i)) => Some(String::from_utf8_lossy(self.string(*i)).into_owned()),
            _ => None,
        }
    }

    pub fn attr_i32(&self, el: usize, name: &str) -> Option<i32> {
        match &self.attr(el, name)?.value {
            Value::One(Scalar::Raw(b)) if b.len() == 4 => Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            _ => None,
        }
    }

    pub fn attr_u64(&self, el: usize, name: &str) -> Option<u64> {
        match &self.attr(el, name)?.value {
            Value::One(Scalar::Raw(b)) if b.len() == 8 => Some(u64::from_le_bytes(b[..8].try_into().ok()?)),
            _ => None,
        }
    }

    /// A single element reference (`None` for null).
    pub fn attr_el(&self, el: usize, name: &str) -> Option<usize> {
        match &self.attr(el, name)?.value {
            Value::One(Scalar::Element(i)) if *i >= 0 => Some(*i as usize),
            _ => None,
        }
    }

    /// An element-reference array.
    pub fn attr_els(&self, el: usize, name: &str) -> Vec<usize> {
        match self.attr(el, name).map(|a| &a.value) {
            Some(Value::Many(v)) => v.iter().filter_map(|s| if let Scalar::Element(i) = s { (*i >= 0).then_some(*i as usize) } else { None }).collect(),
            _ => vec![],
        }
    }

    /// Every element index this element's attributes point at.
    pub fn refs_of(&self, el: usize) -> Vec<usize> {
        let mut out = vec![];
        for a in &self.elements[el].attrs {
            if a.ty & !ARRAY != 1 {
                continue;
            }
            match &a.value {
                Value::One(Scalar::Element(i)) if *i >= 0 => out.push(*i as usize),
                Value::Many(v) => out.extend(v.iter().filter_map(|s| if let Scalar::Element(i) = s { (*i >= 0).then_some(*i as usize) } else { None })),
                _ => {}
            }
        }
        out
    }
}

pub fn raw_i32(v: i32) -> Value {
    Value::One(Scalar::Raw(v.to_le_bytes().to_vec()))
}

pub fn raw_u64(v: u64) -> Value {
    Value::One(Scalar::Raw(v.to_le_bytes().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUDIO: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_audio_prefab.vmap");
    const GAMEPLAY: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_gameplay.vmap");

    #[test]
    fn untouched_roundtrip_is_byte_exact_audio() {
        let d = Doc::read(AUDIO).unwrap();
        assert_eq!(d.elements.len(), 16);
        assert!(d.write() == AUDIO, "audio prefab did not round-trip");
    }

    #[test]
    fn untouched_roundtrip_is_byte_exact_gameplay() {
        let d = Doc::read(GAMEPLAY).unwrap();
        assert_eq!(d.elements.len(), 1681);
        assert!(d.write() == GAMEPLAY, "gameplay prefab did not round-trip");
    }

    #[test]
    fn reads_the_known_structure() {
        let d = Doc::read(AUDIO).unwrap();
        assert_eq!(d.class_of(0), b"CMapRootElement");
        let ent = (0..d.elements.len()).find(|&i| d.class_of(i) == b"CMapEntity").unwrap();
        let props = d.attr_el(ent, "entity_properties").unwrap();
        assert_eq!(d.attr_str(props, "classname").as_deref(), Some("env_soundscape"));
        assert_eq!(d.attr_str(props, "soundscape").as_deref(), Some("kz_redemption_csgo.ambient_scape_3"));
        assert_eq!(d.attr_i32(ent, "nodeID"), Some(2));
        assert_eq!(d.attr_u64(ent, "referenceID"), Some(0xf38f4e0e0c53e83c));
        // prefix: parallel subasset arrays
        let names: Vec<_> = d.prefix[0].iter().map(|a| match &a.name { Name::Inline(b) => String::from_utf8_lossy(b).into_owned(), _ => String::new() }).collect();
        assert_eq!(names, ["map_asset_references", "map_subasset_reference_types", "map_subasset_reference_names", "map_subasset_reference_counts"]);
    }

    #[test]
    fn edits_survive_a_write_read_cycle() {
        let mut d = Doc::read(AUDIO).unwrap();
        let s = d.intern(b"a brand new string");
        assert_eq!(d.intern(b"a brand new string"), s);
        d.elements[0].attrs.push(Attr { name: Name::Idx(s), ty: 2, value: raw_i32(-7) });
        let out = d.write();
        let back = Doc::read(&out).unwrap();
        assert_eq!(back, d);
        assert_eq!(back.attr_i32(0, "a brand new string"), Some(-7));
    }

    #[test]
    fn rejects_other_encodings_and_garbage() {
        assert!(Doc::read(b"").is_err());
        assert!(Doc::read(b"<!-- dmx encoding binary 5 format pcf 1 -->\n\0").is_err());
        assert!(Doc::read(b"<!-- dmx encoding keyvalues2 1 format vmap 40 -->\n").is_err());
        assert!(Doc::read(b"<!-- dmx encoding binary 9 format vmap 40 -->\n").is_err());
    }

    #[test]
    fn truncated_files_error_without_panicking() {
        for cut in (0..AUDIO.len()).step_by(37) {
            assert!(Doc::read(&AUDIO[..cut]).is_err(), "cut at {cut} should fail");
        }
        let mut trailing = AUDIO.to_vec();
        trailing.push(0);
        assert!(Doc::read(&trailing).is_err());
    }

    #[test]
    fn corrupt_indices_are_caught() {
        // flip an element class index far out of range: header of element 0 follows the string table
        let d = Doc::read(AUDIO).unwrap();
        let mut bad = d.clone();
        bad.elements[1].class = 9999;
        assert!(Doc::read(&bad.write()).is_err());
        let mut bad = d.clone();
        bad.elements[0].attrs[4].value = Value::One(Scalar::Element(500));
        assert!(Doc::read(&bad.write()).is_err());
    }

    #[test]
    fn unsupported_types_are_refused() {
        let mut d = Doc::read(AUDIO).unwrap();
        d.elements[0].attrs.push(Attr { name: Name::Idx(0), ty: 6, value: Value::One(Scalar::Raw(vec![0, 0, 0, 0])) });
        assert!(Doc::read(&d.write()).is_err());
    }
}
