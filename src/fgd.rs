//! Reader for Valve's FGD entity-definition files, the same ones Hammer validates entity I/O against.
//!
//! CS2 ships them as `game/core/*.fgd` and `game/csgo/*.fgd`. From them we only need, per class: its `base(...)`
//! parents and the `input` / `output` names it declares. That is enough to tell whether a connection the importer
//! wrote (`OnCarAlarmStart` on `prop_car_alarm`, `ShowSprite` on `env_sprite`, ...) is one Hammer will accept,
//! without keeping a hand-written list per game or per map.
//!
//! The parser is deliberately forgiving: it skips every directive and every key it does not understand, and an
//! unknown class is reported as *unknown* (not as "has no inputs"), so callers never act on a class we could not read.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Default, Debug, Clone)]
struct Class {
    bases: Vec<String>,
    inputs: HashSet<String>,
    outputs: HashSet<String>,
}

#[derive(Default, Debug, Clone)]
pub struct Defs {
    classes: HashMap<String, Class>,
}

/// Inputs every entity accepts in Source 2 (declared on `Targetname` in the FGDs, listed again so a class whose
/// `base()` chain we could not follow is never blamed for them).
const UNIVERSAL_INPUTS: &[&str] = &[
    "kill", "killhierarchy", "addoutput", "fireuser1", "fireuser2", "fireuser3", "fireuser4", "setparent", "clearparent",
    "setparentattachment", "setparentattachmentmaintainoffset", "callscriptfunction", "runscriptcode",
];
/// Fewer classes than this means the definitions were not really loaded (CS2's have several hundred).
const MIN_CLASSES: usize = 150;
const UNIVERSAL_OUTPUTS: &[&str] = &["onuser1", "onuser2", "onuser3", "onuser4", "onkilled"];

#[derive(Debug, PartialEq)]
enum Tok {
    Str(String),
    Word(String),
    Sym(char),
}

fn lex(src: &str) -> Vec<Tok> {
    let c: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = vec![];
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() || ch == '\u{feff}' {
            i += 1;
        } else if ch == '/' && c.get(i + 1) == Some(&'/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if ch == '"' {
            let mut s = String::new();
            i += 1;
            while i < c.len() && c[i] != '"' {
                s.push(c[i]);
                i += 1;
            }
            i += 1;
            out.push(Tok::Str(s));
        } else if "()[]{},=:+".contains(ch) {
            out.push(Tok::Sym(ch));
            i += 1;
        } else if ch.is_alphanumeric() || "_@.-$#".contains(ch) {
            let mut w = String::new();
            while i < c.len() && (c[i].is_alphanumeric() || "_@.-$#".contains(c[i])) {
                w.push(c[i]);
                i += 1;
            }
            out.push(Tok::Word(w));
        } else {
            i += 1; // any other stray character
        }
    }
    out
}

fn open_close(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

/// `i` is at an opening bracket: the index just past its matching close (or the end).
fn skip_group(t: &[Tok], mut i: usize) -> usize {
    let mut stack: Vec<char> = vec![];
    while i < t.len() {
        if let Tok::Sym(c) = &t[i] {
            if let Some(close) = open_close(*c) {
                stack.push(close);
            } else if stack.last() == Some(c) {
                stack.pop();
                if stack.is_empty() {
                    return i + 1;
                }
            }
        }
        i += 1;
    }
    t.len()
}

fn is_directive(t: &Tok) -> bool {
    matches!(t, Tok::Word(w) if w.starts_with('@'))
}

impl Defs {
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.classes.len()
    }

    /// Add the definitions in `src`. A class defined twice (different files) is merged.
    pub fn parse(&mut self, src: &str) {
        let t = lex(src);
        let mut i = 0;
        while i < t.len() {
            let Tok::Word(w) = &t[i] else {
                i += 1;
                continue;
            };
            if !w.starts_with('@') {
                i += 1;
                continue;
            }
            let kw = w.to_ascii_lowercase();
            i += 1;
            if kw.ends_with("class") {
                i = self.parse_class(&t, i);
            } else {
                // @include, @mapsize, @AutoVisGroup, ...: skip to the next directive, balanced groups as one unit
                while i < t.len() && !is_directive(&t[i]) {
                    i = match &t[i] {
                        Tok::Sym(c) if open_close(*c).is_some() => skip_group(&t, i),
                        _ => i + 1,
                    };
                }
            }
        }
    }

    /// `i` is just after `@XxxClass`. Returns the index after the class body.
    fn parse_class(&mut self, t: &[Tok], mut i: usize) -> usize {
        let mut bases: Vec<String> = vec![];
        // header: base(a, b) / studio("x") / metadata { ... } ... up to the `=`
        while i < t.len() {
            match &t[i] {
                Tok::Word(w) if w.eq_ignore_ascii_case("base") && matches!(t.get(i + 1), Some(Tok::Sym('('))) => {
                    let end = skip_group(t, i + 1);
                    for tok in &t[i + 2..end.saturating_sub(1).max(i + 2)] {
                        if let Tok::Word(b) = tok {
                            bases.push(b.to_ascii_lowercase());
                        }
                    }
                    i = end;
                }
                Tok::Sym(c) if open_close(*c).is_some() => i = skip_group(t, i),
                Tok::Sym('=') => {
                    i += 1;
                    break;
                }
                tok if is_directive(tok) => return i,
                _ => i += 1,
            }
        }
        let Some(Tok::Word(name)) = t.get(i) else { return i };
        let name = name.to_ascii_lowercase();
        i += 1;
        // `: "description" + "more"` up to the body
        while i < t.len() && !matches!(t[i], Tok::Sym('[')) {
            if is_directive(&t[i]) {
                return i;
            }
            i += 1;
        }
        if i >= t.len() {
            return i;
        }
        let end = skip_group(t, i);
        let class = self.classes.entry(name).or_default();
        for b in bases {
            if !class.bases.contains(&b) {
                class.bases.push(b);
            }
        }
        // body: only top level of the body holds `input` / `output` declarations (flags and choices nest deeper)
        let mut depth = 0usize;
        let mut j = i;
        while j < end {
            match &t[j] {
                Tok::Sym('[') => depth += 1,
                Tok::Sym(']') => depth = depth.saturating_sub(1),
                Tok::Word(w) if depth == 1 => {
                    let w = w.to_ascii_lowercase();
                    if (w == "input" || w == "output") && matches!(t.get(j + 1), Some(Tok::Word(_))) && matches!(t.get(j + 2), Some(Tok::Sym('('))) {
                        if let Some(Tok::Word(n)) = t.get(j + 1) {
                            let n = n.to_ascii_lowercase();
                            if w == "input" {
                                class.inputs.insert(n);
                            } else {
                                class.outputs.insert(n);
                            }
                        }
                    }
                }
                _ => {}
            }
            j += 1;
        }
        end
    }

    /// Read every `*.fgd` directly inside `<cs2game>/core` and `<cs2game>/csgo` (not `tools/`, not the Source 1
    /// FGDs under `csgo/import_scripts`). Returns the definitions and the files read.
    pub fn load(cs2game: &Path) -> Result<(Defs, Vec<String>), String> {
        let mut defs = Defs::default();
        let mut files = vec![];
        for dir in ["core", "csgo"] {
            let Ok(rd) = fs::read_dir(cs2game.join(dir)) else { continue };
            let mut paths: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x.eq_ignore_ascii_case("fgd"))).collect();
            paths.sort();
            for p in paths {
                if let Ok(bytes) = fs::read(&p) {
                    defs.parse(&String::from_utf8_lossy(&bytes));
                    files.push(p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
                }
            }
        }
        if defs.is_empty() {
            return Err(format!("no entity definitions (*.fgd) found in {}/core or {}/csgo", cs2game.display(), cs2game.display()));
        }
        Ok((defs, files))
    }

    fn collect(&self, class: &str, input: bool, seen: &mut HashSet<String>, out: &mut HashSet<String>) {
        if !seen.insert(class.to_string()) {
            return;
        }
        if let Some(c) = self.classes.get(class) {
            out.extend(if input { &c.inputs } else { &c.outputs }.iter().cloned());
            for b in &c.bases {
                self.collect(b, input, seen, out);
            }
        }
    }

    /// Hammer judges a connection against these definitions, so a class that is missing from them has no valid
    /// inputs or outputs. That is only a safe conclusion when we really read CS2's definitions (hundreds of classes),
    /// not when a file failed to load or parse.
    pub fn looks_complete(&self) -> bool {
        self.classes.len() >= MIN_CLASSES
    }

    /// Would Hammer accept `input` on an entity of `class`? Unknown classes accept only the universal inputs, but
    /// only when [`looks_complete`](Self::looks_complete); otherwise everything is assumed fine.
    pub fn accepts_input(&self, class: &str, input: &str) -> bool {
        self.accepts(class, input, true)
    }

    /// Would Hammer accept `output` as an output of an entity of `class`? (Same rules as `accepts_input`.)
    pub fn declares_output(&self, class: &str, output: &str) -> bool {
        self.accepts(class, output, false)
    }

    fn accepts(&self, class: &str, name: &str, input: bool) -> bool {
        match self.has(class, name, input) {
            Some(b) => b,
            None if class.is_empty() || !self.looks_complete() => true,
            None => (if input { UNIVERSAL_INPUTS } else { UNIVERSAL_OUTPUTS }).contains(&name.to_ascii_lowercase().as_str()),
        }
    }

    /// Does `class` exist in the definitions? (Lower-case or any case.)
    pub fn knows(&self, class: &str) -> bool {
        self.classes.contains_key(&class.to_ascii_lowercase())
    }

    /// `None` when the class is not in the definitions (we cannot judge), else whether it accepts `input`.
    pub fn has_input(&self, class: &str, input: &str) -> Option<bool> {
        self.has(class, input, true)
    }

    /// `None` when the class is not in the definitions, else whether it declares `output`.
    pub fn has_output(&self, class: &str, output: &str) -> Option<bool> {
        self.has(class, output, false)
    }

    fn has(&self, class: &str, name: &str, input: bool) -> Option<bool> {
        let class = class.to_ascii_lowercase();
        let name = name.to_ascii_lowercase();
        if !self.classes.contains_key(&class) {
            return None;
        }
        if (if input { UNIVERSAL_INPUTS } else { UNIVERSAL_OUTPUTS }).contains(&name.as_str()) {
            return Some(true);
        }
        let mut all = HashSet::new();
        self.collect(&class, input, &mut HashSet::new(), &mut all);
        Some(all.contains(&name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FGD: &str = r#"
// a comment
@mapsize(-16384, 16384)
@include "base.fgd"
@AutoVisGroup = "Entities"
[
	"Logic"
	[
		"logic_relay"
	]
]

@BaseClass = Targetname
[
	targetname(target_source) : "Name" : : "The name other entities use."
	input Kill(void) : "Removes this entity."
	output OnUser1(void) : "Fired by FireUser1."
]

@BaseClass base(Targetname) = Enabled
[
	start_disabled(boolean) : "Start Disabled" : 0
	input Enable(void) : "Enable"
	input Disable(void) : "Disable"
	spawnflags(flags) =
	[
		1 : "Start Asleep" : 0
		2 : "input fake" : 0
	]
]

@PointClass base(Targetname, Enabled)
	iconsprite("editor/logic_relay.vmat")
	metadata { entity_tool_name = "Relay" }
= logic_relay : "A message forwarder. " +
	"Second line."
[
	output OnTrigger(void) : "Fired when triggered."
	input Trigger(void) : "Trigger the relay."
	choices(choices) : "Mode" : 0 =
	[
		0 : "output no" : "a"
	]
]

@SolidClass base(Targetname) = func_brush : "Brush"
[
	input Color(color255) : "Set colour"
]
"#;

    fn defs() -> Defs {
        let mut d = Defs::default();
        d.parse(FGD);
        d
    }

    #[test]
    fn reads_classes_inputs_outputs_and_follows_base_chains() {
        let d = defs();
        assert_eq!(d.len(), 4, "directives and the vis group are not classes");
        assert_eq!(d.has_input("logic_relay", "Trigger"), Some(true));
        assert_eq!(d.has_output("logic_relay", "OnTrigger"), Some(true));
        // inherited through base(Targetname, Enabled) and Enabled's own base(Targetname)
        assert_eq!(d.has_input("logic_relay", "Enable"), Some(true));
        assert_eq!(d.has_output("logic_relay", "ONUSER1"), Some(true));
        assert_eq!(d.has_input("func_brush", "Color"), Some(true));
        assert_eq!(d.has_input("func_brush", "Enable"), Some(false));
    }

    #[test]
    fn words_inside_flags_and_choices_are_not_inputs() {
        let d = defs();
        assert_eq!(d.has_input("logic_relay", "fake"), Some(false));
        assert_eq!(d.has_output("logic_relay", "no"), Some(false));
    }

    #[test]
    fn unknown_class_is_unknown_not_empty() {
        let d = defs();
        assert_eq!(d.has_output("prop_car_alarm", "OnCarAlarmStart"), None);
        assert!(!d.knows("prop_car_alarm") && d.knows("LOGIC_RELAY"));
    }

    #[test]
    fn universal_inputs_are_always_accepted_and_definitions_merge_across_files() {
        let mut d = defs();
        assert_eq!(d.has_input("func_brush", "FireUser3"), Some(true));
        d.parse("@PointClass = logic_relay [ input Extra(void) : \"x\" ]");
        assert_eq!(d.has_input("logic_relay", "Extra"), Some(true));
        assert_eq!(d.has_input("logic_relay", "Trigger"), Some(true), "first file's declarations survive");
    }

    #[test]
    fn unknown_class_is_judged_only_when_the_definitions_look_complete() {
        let mut d = defs();
        assert!(!d.looks_complete());
        assert!(d.declares_output("prop_car_alarm", "OnCarAlarmStart"), "tiny definition set: assume fine");
        for i in 0..MIN_CLASSES {
            d.parse(&format!("@PointClass = filler_{i} [ ]"));
        }
        assert!(d.looks_complete());
        assert!(!d.declares_output("prop_car_alarm", "OnCarAlarmStart"));
        assert!(!d.accepts_input("env_sprite", "ShowSprite"));
        assert!(d.accepts_input("env_sprite", "Kill") && d.declares_output("env_sprite", "OnUser1"), "universal ones always pass");
        assert!(d.accepts_input("", "Anything"), "an entity with no class is not judged");
        assert!(d.declares_output("logic_relay", "OnTrigger") && !d.declares_output("logic_relay", "OnNope"));
    }

    #[test]
    fn base_cycles_do_not_hang() {
        let mut d = Defs::default();
        d.parse("@BaseClass base(B) = A [ input X(void) ]\n@BaseClass base(A) = B [ input Y(void) ]");
        assert_eq!(d.has_input("a", "y"), Some(true));
        assert_eq!(d.has_input("b", "x"), Some(true));
    }

    #[test]
    fn load_reads_core_and_csgo_but_not_import_scripts() {
        let t = std::env::temp_dir().join(format!("cs2imp_fgd_{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        for (f, body) in [
            ("core/base.fgd", "@PointClass = a_core [ input One(void) ]"),
            ("csgo/csgo.fgd", "@PointClass = a_csgo [ output OnTwo(void) ]"),
            ("csgo/import_scripts/bin/csgo.fgd", "@PointClass = source1_only [ ]"),
            ("core/tools/x.fgd", "@PointClass = tool_only [ ]"),
        ] {
            let p = t.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        let (d, files) = Defs::load(&t).unwrap();
        assert_eq!(files, vec!["base.fgd", "csgo.fgd"]);
        assert!(d.knows("a_core") && d.knows("a_csgo") && !d.knows("source1_only") && !d.knows("tool_only"));
        assert!(Defs::load(&t.join("nothing")).is_err());
        let _ = fs::remove_dir_all(&t);
    }
}
