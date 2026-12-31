//! Trust is restricted to these exact reference builds. Never run code from an inspection.
use horizon_native_java::{ClassFile, NativeJar};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

pub fn bounded_read(source: impl Read, max: u64) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    source
        .take(max + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > max {
        return Err("input exceeds size limit".into());
    }
    Ok(buf)
}

pub struct Verified(zip::ZipArchive<Cursor<Vec<u8>>>);

impl Verified {
    pub fn open(path: &Path, hash: &str, build: &str) -> Result<Self, String> {
        let bytes = bounded_read(File::open(path).map_err(|e| e.to_string())?, 18_000_000)?;
        if format!("{:x}", Sha256::digest(&bytes)) != hash {
            return Err(format!("expected the unmodified {build} JAR"));
        }
        zip::ZipArchive::new(Cursor::new(bytes))
            .map(Self)
            .map_err(|e| e.to_string())
    }
    pub fn classes(&self) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        for entry in self.0.file_names() {
            let path = entry.map_err(|e| e.to_string())?;
            if let Some(name) = path.strip_suffix(".class") {
                names.push(name.to_owned());
            }
        }
        Ok(names)
    }
    pub fn entry(&mut self, name: &str) -> Result<Vec<u8>, String> {
        bounded_read(
            self.0.by_name(name).map_err(|e| format!("{name}: {e}"))?,
            4 * 1024 * 1024,
        )
    }
    pub fn parsed(&mut self, name: &str) -> Result<ClassFile, String> {
        ClassFile::parse(&self.entry(&format!("{name}.class"))?).map_err(|e| e.to_string())
    }
    pub fn class(&mut self, name: &str) -> Result<NativeJar, String> {
        Ok(NativeJar::from_classes([self.parsed(name)?]))
    }
    pub fn json(&mut self, name: &str) -> Result<serde_json::Value, String> {
        serde_json::from_slice(&self.entry(name)?).map_err(|e| format!("{name}: {e}"))
    }
}
