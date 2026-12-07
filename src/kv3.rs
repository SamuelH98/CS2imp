//! KeyValues3 **text** emitter and parser, only as much as `.vpcf` files need. The output format is verified
//! against a real file (`tests/data/lava_fog_lite.vpcf`, from a CS2 install): parsing it and writing it back
//! reproduces it byte for byte (CRLF line ends, tab indentation, `key = ` before a nested block, inline scalar
//! arrays, a comma after every array element, no newline at the end).
//!
//! Header GUIDs are copied from that same file, not invented: encoding `e21c7f3c-8a33-41c5-9977-a76d3a32aa0d`,
//! format `vpcf66` `dd571be4-586e-4f41-8b2d-5bbc969e1c53`.

pub const VPCF_HEADER: &str = "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} format:vpcf66:version{dd571be4-586e-4f41-8b2d-5bbc969e1c53} -->";

#[derive(Clone, Debug, PartialEq)]
pub enum V {
    Bool(bool),
    Int(i64),
    /// Particle files store 32-bit floats; they print as their shortest round-trip form.
    Float(f32),
    Str(String),
    /// `resource:"path"`
    Resource(String),
    Arr(Vec<V>),
    Obj(Vec<(String, V)>),
}

impl V {
    pub fn get(&self, key: &str) -> Option<&V> {
        match self {
            V::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

fn fmt_float(f: f32) -> String {
    let s = format!("{f:?}");
    if s.contains('e') || s.contains('E') {
        // keep plain decimal notation; 9 digits is enough for an f32
        let t = format!("{f:.9}");
        let t = t.trim_end_matches('0');
        return if t.ends_with('.') { format!("{t}0") } else { t.to_string() };
    }
    s
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o
}

fn scalar(v: &V) -> Option<String> {
    Some(match v {
        V::Bool(b) => b.to_string(),
        V::Int(i) => i.to_string(),
        V::Float(f) => fmt_float(*f),
        V::Str(s) => format!("\"{}\"", esc(s)),
        V::Resource(s) => format!("resource:\"{}\"", esc(s)),
        _ => return None,
    })
}

fn bare_key(k: &str) -> bool {
    !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !k.chars().next().unwrap().is_ascii_digit()
}

fn write_value(v: &V, depth: usize, out: &mut String) {
    let ind = "\t".repeat(depth);
    match v {
        V::Obj(items) => {
            out.push_str(&format!("{ind}{{\r\n"));
            for (k, x) in items {
                let key = if bare_key(k) { k.clone() } else { format!("\"{}\"", esc(k)) };
                match scalar(x) {
                    Some(s) => out.push_str(&format!("{ind}\t{key} = {s}\r\n")),
                    None => {
                        match x {
                            V::Arr(a) if a.iter().all(|e| scalar(e).is_some()) => {
                                let inner: Vec<String> = a.iter().map(|e| scalar(e).unwrap()).collect();
                                if inner.is_empty() {
                                    out.push_str(&format!("{ind}\t{key} = [  ]\r\n"));
                                } else {
                                    out.push_str(&format!("{ind}\t{key} = [ {} ]\r\n", inner.join(", ")));
                                }
                            }
                            _ => {
                                out.push_str(&format!("{ind}\t{key} = \r\n"));
                                write_value(x, depth + 1, out);
                                out.push_str("\r\n");
                            }
                        }
                    }
                }
            }
            out.push_str(&format!("{ind}}}"));
        }
        V::Arr(items) => {
            out.push_str(&format!("{ind}[\r\n"));
            for e in items {
                match scalar(e) {
                    Some(s) => out.push_str(&format!("{ind}\t{s},\r\n")),
                    None => {
                        write_value(e, depth + 1, out);
                        out.push_str(",\r\n");
                    }
                }
            }
            out.push_str(&format!("{ind}]"));
        }
        s => out.push_str(&format!("{ind}{}", scalar(s).unwrap())),
    }
}

/// A complete `.vpcf` text: header, then the root object.
pub fn write_vpcf(root: &V) -> String {
    let mut out = String::from(VPCF_HEADER);
    out.push_str("\r\n");
    write_value(root, 0, &mut out);
    out
}

// ------------------------------------------------------------------ parser

struct P<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> P<'a> {
    fn err<T>(&self, m: &str) -> Result<T, String> {
        let line = 1 + self.b[..self.p.min(self.b.len())].iter().filter(|&&c| c == b'\n').count();
        Err(format!("KV3 parse error, line {line}: {m}"))
    }
    fn ws(&mut self) {
        loop {
            while self.p < self.b.len() && (self.b[self.p] as char).is_ascii_whitespace() {
                self.p += 1;
            }
            if self.b[self.p..].starts_with(b"//") {
                while self.p < self.b.len() && self.b[self.p] != b'\n' {
                    self.p += 1;
                }
            } else if self.b[self.p..].starts_with(b"/*") {
                match self.b[self.p + 2..].windows(2).position(|w| w == b"*/") {
                    Some(e) => self.p += e + 4,
                    None => self.p = self.b.len(),
                }
            } else {
                return;
            }
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.p).copied()
    }
    fn string(&mut self) -> Result<String, String> {
        self.p += 1; // opening quote
        let mut o = Vec::new();
        loop {
            match self.peek() {
                None => return self.err("unterminated string"),
                Some(b'"') => {
                    self.p += 1;
                    return String::from_utf8(o).map_err(|_| "KV3: string is not UTF-8".to_string());
                }
                Some(b'\\') => {
                    self.p += 1;
                    match self.peek() {
                        Some(b'n') => o.push(b'\n'),
                        Some(b't') => o.push(b'\t'),
                        Some(c) => o.push(c),
                        None => return self.err("unterminated escape"),
                    }
                    self.p += 1;
                }
                Some(c) => {
                    o.push(c);
                    self.p += 1;
                }
            }
        }
    }
    fn word(&mut self) -> String {
        let s = self.p;
        while self.p < self.b.len() && (self.b[self.p].is_ascii_alphanumeric() || matches!(self.b[self.p], b'_' | b'.' | b'-' | b'+' | b':')) {
            self.p += 1;
        }
        String::from_utf8_lossy(&self.b[s..self.p]).into_owned()
    }
    fn value(&mut self) -> Result<V, String> {
        self.ws();
        match self.peek() {
            Some(b'{') => {
                self.p += 1;
                let mut items = vec![];
                loop {
                    self.ws();
                    match self.peek() {
                        Some(b'}') => {
                            self.p += 1;
                            return Ok(V::Obj(items));
                        }
                        None => return self.err("unterminated object"),
                        _ => {}
                    }
                    let key = if self.peek() == Some(b'"') { self.string()? } else { self.word() };
                    if key.is_empty() {
                        return self.err("expected a key");
                    }
                    self.ws();
                    if self.peek() != Some(b'=') {
                        return self.err("expected `=`");
                    }
                    self.p += 1;
                    let v = self.value()?;
                    items.push((key, v));
                }
            }
            Some(b'[') => {
                self.p += 1;
                let mut items = vec![];
                loop {
                    self.ws();
                    match self.peek() {
                        Some(b']') => {
                            self.p += 1;
                            return Ok(V::Arr(items));
                        }
                        Some(b',') => self.p += 1,
                        None => return self.err("unterminated array"),
                        _ => items.push(self.value()?),
                    }
                }
            }
            Some(b'"') => Ok(V::Str(self.string()?)),
            Some(_) => {
                let w = self.word();
                if let Some(rest) = w.strip_prefix("resource:") {
                    if rest.is_empty() && self.peek() == Some(b'"') {
                        return Ok(V::Resource(self.string()?));
                    }
                    return self.err("bad resource value");
                }
                match w.as_str() {
                    "true" => Ok(V::Bool(true)),
                    "false" => Ok(V::Bool(false)),
                    "" => self.err("unexpected character"),
                    n if n.contains('.') || n.contains('e') || n.contains('E') => n.parse::<f32>().map(V::Float).or_else(|_| self.err(&format!("bad number `{n}`"))),
                    n => n.parse::<i64>().map(V::Int).or_else(|_| self.err(&format!("bad number `{n}`"))),
                }
            }
            None => self.err("unexpected end of file"),
        }
    }
}

/// Parse a KV3 text document (the `<!-- ... -->` header line is skipped). Returns the root value.
pub fn parse(text: &str) -> Result<V, String> {
    let body = if text.trim_start().starts_with("<!--") {
        match text.find("-->") {
            Some(e) => &text[e + 3..],
            None => return Err("KV3: unterminated header comment".into()),
        }
    } else {
        text
    };
    let mut p = P { b: body.as_bytes(), p: 0 };
    let v = p.value()?;
    p.ws();
    if p.p != p.b.len() {
        return p.err("trailing content after the root value");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = include_str!("../tests/data/lava_fog_lite.vpcf");

    #[test]
    fn real_vpcf_parses_and_writes_back_byte_for_byte() {
        let v = parse(REAL).unwrap();
        assert_eq!(v.get("_class"), Some(&V::Str("CParticleSystemDefinition".into())));
        let out = write_vpcf(&v);
        assert!(out == REAL, "writer output differs from the real file");
    }

    #[test]
    fn header_is_the_one_from_the_real_file() {
        assert_eq!(REAL.lines().next().unwrap(), VPCF_HEADER);
        assert!(write_vpcf(&V::Obj(vec![])).starts_with(VPCF_HEADER));
    }

    #[test]
    fn values_and_types() {
        let v = parse(REAL).unwrap();
        assert_eq!(v.get("m_nMaxParticles"), Some(&V::Int(12)));
        assert_eq!(v.get("m_flMaxDrawDistance"), Some(&V::Float(2500.0)));
        assert_eq!(v.get("m_ConstantColor"), Some(&V::Arr(vec![V::Int(255), V::Int(170), V::Int(110), V::Int(255)])));
        let r = match v.get("m_Renderers") { Some(V::Arr(a)) => a.clone(), _ => panic!() };
        assert_eq!(r[0].get("m_bSoftEdges"), Some(&V::Bool(true)));
        match r[0].get("m_vecTexturesInput") {
            Some(V::Arr(t)) => assert_eq!(t[0].get("m_hTexture"), Some(&V::Resource("materials/particle/smoke1/smoke_soft.vtex".into()))),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn floats_print_shortest_with_a_decimal_point() {
        assert_eq!(fmt_float(2500.0), "2500.0");
        assert_eq!(fmt_float(0.15686275), "0.15686275");
        assert_eq!(fmt_float(-3.5), "-3.5");
        assert_eq!(fmt_float(0.0), "0.0");
        assert!(!fmt_float(1e-7).contains('e'));
    }

    #[test]
    fn strings_escape_and_roundtrip() {
        let v = V::Obj(vec![("a".into(), V::Str("he said \"hi\" \\ ok".into())), ("odd key".into(), V::Int(1))]);
        let t = write_vpcf(&v);
        assert_eq!(parse(&t).unwrap(), v);
    }

    #[test]
    fn comments_and_trailing_commas_parse() {
        let t = "<!-- x -->\n{\n// hello\n\ta = [ 1, 2, ]\n\t/* c */ b = true\n}";
        let v = parse(t).unwrap();
        assert_eq!(v.get("a"), Some(&V::Arr(vec![V::Int(1), V::Int(2)])));
        assert_eq!(v.get("b"), Some(&V::Bool(true)));
    }

    #[test]
    fn malformed_input_is_an_error() {
        for bad in ["{", "{ a }", "{ a = }", "{ a = \"x }", "{ a = [ 1 }", "{ a = 1 } junk", "{ a = resource:1 }", ""] {
            assert!(parse(bad).is_err(), "{bad:?} should not parse");
        }
    }
}
