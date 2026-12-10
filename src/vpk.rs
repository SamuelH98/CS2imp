//! Read-only reader for Source 1 `*_dir.vpk` packs (versions 1 and 2), so game files can be pulled out
//! of CS:GO's `pak01_dir.vpk` without Valve's importer having to mount the pack itself.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

struct Entry {
    archive: u16,
    offset: u32,
    length: u32,
    preload: Vec<u8>,
}

pub struct Vpk {
    dir_path: PathBuf,
    /// Offset of the "embedded" file data (entries whose archive index is 0x7FFF), right after the tree.
    data_start: usize,
    dir_bytes: Vec<u8>,
    files: HashMap<String, Entry>,
}

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn cstr(&mut self) -> Result<&'a str, String> {
        let rest = self.b.get(self.p..).ok_or("truncated VPK directory")?;
        let n = rest.iter().position(|&c| c == 0).ok_or("unterminated string in VPK directory")?;
        self.p += n + 1;
        std::str::from_utf8(&rest[..n]).map_err(|_| "non-UTF-8 name in VPK directory".to_string())
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.b.get(self.p..self.p + n).ok_or("truncated VPK directory")?;
        self.p += n;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

impl Vpk {
    pub fn open(dir_path: &Path) -> Result<Vpk, String> {
        let b = fs::read(dir_path).map_err(|e| format!("cannot read {}: {e}", dir_path.display()))?;
        Vpk::parse(b, dir_path.to_path_buf())
    }

    pub fn parse(b: Vec<u8>, dir_path: PathBuf) -> Result<Vpk, String> {
        let mut c = Cur { b: &b, p: 0 };
        if c.u32()? != 0x55AA_1234 {
            return Err("not a VPK (bad signature)".into());
        }
        let version = c.u32()?;
        let tree_size = c.u32()? as usize;
        let header = match version {
            1 => 12,
            2 => 28,
            v => return Err(format!("unsupported VPK version {v}")),
        };
        c.p = header;
        let mut files = HashMap::new();
        loop {
            let ext = c.cstr()?;
            if ext.is_empty() {
                break;
            }
            loop {
                let dir = c.cstr()?;
                if dir.is_empty() {
                    break;
                }
                loop {
                    let name = c.cstr()?;
                    if name.is_empty() {
                        break;
                    }
                    let _crc = c.u32()?;
                    let preload_len = c.u16()? as usize;
                    let archive = c.u16()?;
                    let offset = c.u32()?;
                    let length = c.u32()?;
                    if c.u16()? != 0xFFFF {
                        return Err("bad entry terminator in VPK directory".into());
                    }
                    let preload = c.take(preload_len)?.to_vec();
                    let dir = if dir == " " { "" } else { dir };
                    let ext_s = if ext == " " { "" } else { ext };
                    let mut key = String::new();
                    if !dir.is_empty() {
                        key.push_str(dir);
                        key.push('/');
                    }
                    key.push_str(name);
                    if !ext_s.is_empty() {
                        key.push('.');
                        key.push_str(ext_s);
                    }
                    files.insert(key.replace('\\', "/").to_ascii_lowercase(), Entry { archive, offset, length, preload });
                }
            }
        }
        Ok(Vpk { dir_path, data_start: header + tree_size, dir_bytes: b, files })
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Every stored path that starts with `prefix` (case-insensitive), sorted.
    pub fn paths_with_prefix(&self, prefix: &str) -> Vec<String> {
        let p = norm(prefix);
        let mut v: Vec<String> = self.files.keys().filter(|k| k.starts_with(&p)).cloned().collect();
        v.sort();
        v
    }

    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(&norm(path))
    }

    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        let e = self.files.get(&norm(path))?;
        let mut out = e.preload.clone();
        if e.length > 0 {
            if e.archive == 0x7FFF {
                let s = self.data_start + e.offset as usize;
                out.extend_from_slice(self.dir_bytes.get(s..s + e.length as usize)?);
            } else {
                let name = self.dir_path.file_name()?.to_string_lossy().to_string();
                let base = name.strip_suffix("_dir.vpk").or_else(|| name.strip_suffix("_dir.VPK"))?;
                let p = self.dir_path.with_file_name(format!("{base}_{:03}.vpk", e.archive));
                use std::io::{Read, Seek, SeekFrom};
                let mut f = fs::File::open(p).ok()?;
                f.seek(SeekFrom::Start(e.offset as u64)).ok()?;
                let mut buf = vec![0u8; e.length as usize];
                f.read_exact(&mut buf).ok()?;
                out.extend_from_slice(&buf);
            }
        }
        Some(out)
    }
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

/// Test helper: write `<dir>/<name>_dir.vpk` (a version 1 pack) plus `<name>_000.vpk` holding the given
/// `(path, bytes)` files, and return the `_dir.vpk` path.
#[cfg(test)]
pub(crate) fn write_test_vpk(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
    use std::collections::BTreeMap;
    let mut tree: BTreeMap<String, BTreeMap<String, Vec<(String, usize, usize)>>> = BTreeMap::new();
    let mut data: Vec<u8> = vec![];
    for (path, bytes) in files {
        let path = path.replace('\\', "/");
        let (d, f) = path.rsplit_once('/').unwrap_or((" ", path.as_str()));
        let (stem, ext) = f.rsplit_once('.').unwrap_or((f, " "));
        tree.entry(ext.to_string()).or_default().entry(d.to_string()).or_default().push((stem.to_string(), data.len(), bytes.len()));
        data.extend_from_slice(bytes);
    }
    let mut t: Vec<u8> = vec![];
    let cstr = |t: &mut Vec<u8>, s: &str| {
        t.extend_from_slice(s.as_bytes());
        t.push(0);
    };
    for (ext, dirs) in &tree {
        cstr(&mut t, ext);
        for (d, entries) in dirs {
            cstr(&mut t, d);
            for (stem, off, len) in entries {
                cstr(&mut t, stem);
                t.extend_from_slice(&0u32.to_le_bytes()); // crc
                t.extend_from_slice(&0u16.to_le_bytes()); // preload bytes
                t.extend_from_slice(&0u16.to_le_bytes()); // archive index
                t.extend_from_slice(&(*off as u32).to_le_bytes());
                t.extend_from_slice(&(*len as u32).to_le_bytes());
                t.extend_from_slice(&0xFFFFu16.to_le_bytes());
            }
            t.push(0); // end of this directory's files
        }
        t.push(0); // end of this extension's directories
    }
    t.push(0); // end of extensions
    let mut file = vec![];
    file.extend_from_slice(&0x55AA_1234u32.to_le_bytes());
    file.extend_from_slice(&1u32.to_le_bytes());
    file.extend_from_slice(&(t.len() as u32).to_le_bytes());
    file.extend_from_slice(&t);
    let p = dir.join(format!("{name}_dir.vpk"));
    fs::create_dir_all(dir).unwrap();
    fs::write(&p, file).unwrap();
    fs::write(dir.join(format!("{name}_000.vpk")), data).unwrap();
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-file v1 pack with the data stored in `<name>_000.vpk`, and one tiny file preloaded.
    fn build(dir: &Path) -> PathBuf {
        let mut tree = Vec::new();
        let mut add = |ext: &str, d: &str, name: &str, preload: &[u8], archive: u16, off: u32, len: u32| {
            tree.extend_from_slice(ext.as_bytes());
            tree.push(0);
            tree.extend_from_slice(d.as_bytes());
            tree.push(0);
            tree.extend_from_slice(name.as_bytes());
            tree.push(0);
            tree.extend_from_slice(&0u32.to_le_bytes());
            tree.extend_from_slice(&(preload.len() as u16).to_le_bytes());
            tree.extend_from_slice(&archive.to_le_bytes());
            tree.extend_from_slice(&off.to_le_bytes());
            tree.extend_from_slice(&len.to_le_bytes());
            tree.extend_from_slice(&0xFFFFu16.to_le_bytes());
            tree.extend_from_slice(preload);
            tree.extend_from_slice(&[0, 0, 0]);
        };
        add("vmt", "materials/dev", "dev_floor", b"", 0, 2, 5);
        // a second extension group replaces the three terminators of the first
        let n = tree.len();
        tree.truncate(n - 3);
        tree.extend_from_slice(&[0, 0]);
        let mut t2 = Vec::new();
        std::mem::swap(&mut tree, &mut t2);
        let add2 = |buf: &mut Vec<u8>| {
            buf.extend_from_slice(b"txt\0 \0readme\0");
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&2u16.to_le_bytes());
            buf.extend_from_slice(&0x7FFFu16.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
            buf.extend_from_slice(b"hi");
            buf.extend_from_slice(&[0, 0, 0]);
        };
        let mut all = t2;
        // all currently ends with the extension-level terminator for "vmt" group (dir 0, ext group still open)
        add2(&mut all);
        let mut file = Vec::new();
        file.extend_from_slice(&0x55AA_1234u32.to_le_bytes());
        file.extend_from_slice(&1u32.to_le_bytes());
        file.extend_from_slice(&(all.len() as u32).to_le_bytes());
        file.extend_from_slice(&all);
        let p = dir.join("pak01_dir.vpk");
        fs::write(&p, file).unwrap();
        fs::write(dir.join("pak01_000.vpk"), b"xx$$$$$yy").unwrap();
        p
    }

    #[test]
    fn reads_archive_and_preloaded_files_case_insensitively() {
        let dir = std::env::temp_dir().join(format!("cs2imp_vpk_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = build(&dir);
        let v = Vpk::open(&p).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v.read("Materials\\DEV/dev_floor.vmt").unwrap(), b"$$$$$");
        assert_eq!(v.read("readme.txt").unwrap(), b"hi");
        assert!(v.read("nope.vmt").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Vpk::parse(b"nonsense nonsense".to_vec(), PathBuf::from("x_dir.vpk")).is_err());
    }
}
