//! Minimal KeyValues (VMF) parser and writer.

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub name: String,
    pub props: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn new(name: &str) -> Self {
        Node { name: name.to_string(), ..Default::default() }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.props
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: &str, val: String) {
        if let Some(p) = self.props.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
            p.1 = val;
        } else {
            self.props.push((key.to_string(), val));
        }
    }

    pub fn kids<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name.eq_ignore_ascii_case(name))
    }
}

enum Tok {
    Str(String),
    Open,
    Close,
}

fn tokenize(src: &str) -> Result<Vec<Tok>, String> {
    let src = src.trim_start_matches('\u{feff}');
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if i + 1 < b.len() && b[i + 1] == b'/' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'{' => {
                out.push(Tok::Open);
                i += 1;
            }
            b'}' => {
                out.push(Tok::Close);
                i += 1;
            }
            b'"' => {
                let start = i + 1;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += 1;
                }
                if i >= b.len() {
                    return Err("unterminated quoted string".into());
                }
                out.push(Tok::Str(src[start..i].to_string()));
                i += 1;
            }
            _ => {
                let start = i;
                while i < b.len()
                    && !matches!(b[i], b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b'"')
                {
                    i += 1;
                }
                out.push(Tok::Str(src[start..i].to_string()));
            }
        }
    }
    Ok(out)
}

fn parse_block(toks: &[Tok], pos: &mut usize, node: &mut Node, top: bool) -> Result<(), String> {
    loop {
        match toks.get(*pos) {
            None => {
                return if top { Ok(()) } else { Err("unexpected end of file inside block".into()) };
            }
            Some(Tok::Close) => {
                if top {
                    return Err("unmatched '}'".into());
                }
                *pos += 1;
                return Ok(());
            }
            Some(Tok::Open) => return Err("unexpected '{'".into()),
            Some(Tok::Str(k)) => match toks.get(*pos + 1) {
                Some(Tok::Open) => {
                    *pos += 2;
                    let mut c = Node::new(k);
                    parse_block(toks, pos, &mut c, false)?;
                    node.children.push(c);
                }
                Some(Tok::Str(v)) => {
                    if top {
                        return Err(format!("unexpected top-level key \"{k}\""));
                    }
                    node.props.push((k.clone(), v.clone()));
                    *pos += 2;
                }
                _ => return Err(format!("key \"{k}\" has no value")),
            },
        }
    }
}

pub fn parse(src: &str) -> Result<Vec<Node>, String> {
    let toks = tokenize(src)?;
    let mut root = Node::new("");
    let mut pos = 0;
    parse_block(&toks, &mut pos, &mut root, true)?;
    Ok(root.children)
}

fn write_node(n: &Node, depth: usize, out: &mut String) {
    let ind = "\t".repeat(depth);
    out.push_str(&format!("{ind}{}\n{ind}{{\n", n.name));
    for (k, v) in &n.props {
        out.push_str(&format!("{ind}\t\"{k}\" \"{v}\"\n"));
    }
    for c in &n.children {
        write_node(c, depth + 1, out);
    }
    out.push_str(&format!("{ind}}}\n"));
}

pub fn write(nodes: &[Node]) -> String {
    let mut s = String::new();
    for n in nodes {
        write_node(n, 0, &mut s);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let src = "versioninfo\n{\n\t\"a\" \"1\"\n}\nworld // c\n{\n\t\"skyname\" \"x y\"\n\tsolid\n\t{\n\t\t\"id\" \"5\"\n\t}\n}\n";
        let n = parse(src).unwrap();
        assert_eq!(n.len(), 2);
        assert_eq!(n[1].get("skyname"), Some("x y"));
        assert_eq!(n[1].children[0].get("id"), Some("5"));
        let again = parse(&write(&n)).unwrap();
        assert_eq!(again[1].children[0].get("id"), Some("5"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("world {").is_err());
        assert!(parse("}").is_err());
    }
}
