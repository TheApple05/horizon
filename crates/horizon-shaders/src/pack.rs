//! A pack is a folder or a `.zip` whose root holds a folder named `shaders`; everything else at
//! the root (licences, readmes, decoy folders) is ignored (spec 1.1). Every path a pack uses is
//! relative to that `shaders` folder, written with `/`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};

use zip::ZipArchive;

const ROOT: &str = "shaders";
// Legacy packs use the native package reader's entry, file, and total expansion budgets. The
// archive cap also leaves room for incompressible files and the ZIP directory.
const MAX_ARCHIVE_BYTES: u64 = 16 << 20;
const MAX_ENTRIES: usize = 512;
const MAX_PATH_BYTES: usize = 1024;
const MAX_FILE_BYTES: u64 = 1 << 20;
const MAX_TOTAL_BYTES: u64 = 8 << 20;
const MAX_COMPRESSION_RATIO: u64 = 200;
const COMPRESSION_RATIO_ALLOWANCE: u64 = 4 << 10;

pub struct Pack {
    name: String,
    files: Files,
    /// The values the player chose for the pack's options, applied to its sources as they are
    /// read (`options::apply`).
    chosen: BTreeMap<String, String>,
}

enum Files {
    /// The pack's `shaders` folder.
    Folder(PathBuf),
    /// Validated entries under `shaders/`, by their path inside that folder.
    Zip(BTreeMap<String, Vec<u8>>),
}

#[derive(Debug)]
pub enum PackError {
    Io(io::Error),
    Zip(String),
    /// A readable folder or archive with no `shaders` folder at its root.
    NoShadersFolder,
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Zip(e) => write!(f, "not a readable zip: {e}"),
            Self::NoShadersFolder => f.write_str("no shaders folder at the root of the pack"),
        }
    }
}

impl std::error::Error for PackError {}

impl From<io::Error> for PackError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl Pack {
    /// Opens a pack folder or a `.zip` archive.
    pub fn open(path: &Path) -> Result<Self, PackError> {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let files = if path.is_dir() {
            let root = path.join(ROOT);
            if !root.is_dir() {
                return Err(PackError::NoShadersFolder);
            }
            Files::Folder(root)
        } else {
            let file = fs::File::open(path)?;
            let mut bytes = Vec::new();
            file.take(MAX_ARCHIVE_BYTES + 1).read_to_end(&mut bytes)?;
            Self::zip_files(bytes)?
        };
        Ok(Self {
            name,
            files,
            chosen: BTreeMap::new(),
        })
    }

    /// An archive held in memory; `name` is what [`Pack::name`] returns.
    pub fn from_zip_bytes(name: &str, bytes: Vec<u8>) -> Result<Self, PackError> {
        let files = Self::zip_files(bytes)?;
        Ok(Self {
            name: name.to_owned(),
            files,
            chosen: BTreeMap::new(),
        })
    }

    fn zip_files(bytes: Vec<u8>) -> Result<Files, PackError> {
        if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
            return Err(PackError::Zip(format!(
                "archive is over {} MiB",
                MAX_ARCHIVE_BYTES >> 20
            )));
        }
        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|e| PackError::Zip(e.to_string()))?;
        if archive.len() > MAX_ENTRIES {
            return Err(PackError::Zip(format!(
                "archive has over {MAX_ENTRIES} entries"
            )));
        }
        let mut files = BTreeMap::new();
        let mut total = 0;
        for i in 0..archive.len() {
            // Root-level extras are outside the pack. Don't require a decoder for them.
            let Some(name) = archive.name_for_index(i) else {
                continue;
            };
            let name = name
                .map_err(|e| PackError::Zip(e.to_string()))?
                .replace('\\', "/");
            if name.len() > MAX_PATH_BYTES {
                return Err(PackError::Zip(format!(
                    "archive path is over {MAX_PATH_BYTES} bytes"
                )));
            }
            if let Some(inner) = name.strip_prefix(ROOT).and_then(|n| n.strip_prefix('/'))
                && !inner.is_empty()
                && !inner.ends_with('/')
            {
                let entry = archive
                    .by_index(i)
                    .map_err(|e| PackError::Zip(e.to_string()))?;
                if entry.is_dir() {
                    continue;
                }
                let ratio_limit = entry
                    .compressed_size()
                    .saturating_mul(MAX_COMPRESSION_RATIO)
                    .saturating_add(COMPRESSION_RATIO_ALLOWANCE);
                check_expansion(inner, entry.size(), ratio_limit, total)?;
                let remaining = MAX_FILE_BYTES
                    .min(MAX_TOTAL_BYTES.saturating_sub(total))
                    .min(ratio_limit);
                let mut bytes = Vec::new();
                entry
                    .take(remaining + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| PackError::Zip(format!("{inner}: {e}")))?;
                total = check_expansion(inner, bytes.len() as u64, ratio_limit, total)?;
                files.insert(inner.to_owned(), bytes);
            }
        }
        if files.is_empty() {
            return Err(PackError::NoShadersFolder);
        }
        Ok(Files::Zip(files))
    }

    /// The pack with options at the values in `chosen` (name to value, `true` or `false` for a
    /// switch) instead of their defaults. A value the option doesn't list (a file edited by
    /// hand) is left out.
    pub fn with_chosen(mut self, chosen: BTreeMap<String, String>) -> Self {
        let options = crate::options(&self);
        self.chosen = chosen
            .into_iter()
            .filter(|(name, value)| options.get(name).is_some_and(|o| o.values.contains(value)))
            .collect();
        self
    }

    /// The folder or file name the pack was opened from (`BSL.zip`).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The bytes of a file, by its path inside `shaders` (`lang/en_us.lang`). `None` when it
    /// doesn't exist or the path leaves the folder.
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        let path = normalize(path)?;
        match &self.files {
            Files::Folder(root) => fs::read(root.join(&path)).ok(),
            Files::Zip(files) => files.get(&path).cloned(),
        }
    }

    /// A text file, decoded as UTF-8 (invalid bytes replaced) without its byte-order mark, with
    /// the chosen option values in its sources.
    pub fn read_text(&self, path: &str) -> Option<String> {
        let bytes = self.read(path)?;
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let source = !path.ends_with(".properties") && !path.ends_with(".lang");
        Some(if source && !self.chosen.is_empty() {
            crate::options::apply(text, &self.chosen)
        } else {
            text.to_owned()
        })
    }

    pub fn exists(&self, path: &str) -> bool {
        let Some(path) = normalize(path) else {
            return false;
        };
        match &self.files {
            Files::Folder(root) => root.join(path).is_file(),
            Files::Zip(files) => files.contains_key(&path),
        }
    }

    /// The names of the files directly inside a folder of the pack (`""` for `shaders` itself),
    /// sorted.
    pub fn list(&self, dir: &str) -> Vec<String> {
        let Some(dir) = normalize(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = match &self.files {
            Files::Folder(root) => fs::read_dir(root.join(&dir))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect(),
            Files::Zip(files) => {
                let prefix = if dir.is_empty() {
                    String::new()
                } else {
                    format!("{dir}/")
                };
                files
                    .keys()
                    .filter_map(|k| k.strip_prefix(&prefix))
                    .filter(|rest| !rest.contains('/'))
                    .map(str::to_owned)
                    .collect()
            }
        };
        names.sort();
        names
    }

    /// Every file of the pack, by its path inside `shaders`, sorted.
    pub fn all_files(&self) -> Vec<String> {
        let mut names = match &self.files {
            Files::Folder(root) => {
                let mut names = Vec::new();
                let mut dirs = vec![String::new()];
                while let Some(dir) = dirs.pop() {
                    for e in fs::read_dir(root.join(&dir))
                        .into_iter()
                        .flatten()
                        .flatten()
                    {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let path = if dir.is_empty() {
                            name
                        } else {
                            format!("{dir}/{name}")
                        };
                        match e.file_type() {
                            Ok(t) if t.is_dir() => dirs.push(path),
                            Ok(t) if t.is_file() => names.push(path),
                            _ => {}
                        }
                    }
                }
                names
            }
            Files::Zip(files) => files.keys().cloned().collect(),
        };
        names.sort();
        names
    }
}

fn check_expansion(
    name: &str,
    expanded: u64,
    ratio_limit: u64,
    total: u64,
) -> Result<u64, PackError> {
    if expanded > MAX_FILE_BYTES {
        return Err(PackError::Zip(format!(
            "{name} expands past {} MiB",
            MAX_FILE_BYTES >> 20
        )));
    }
    let total = total
        .checked_add(expanded)
        .filter(|total| *total <= MAX_TOTAL_BYTES)
        .ok_or_else(|| {
            PackError::Zip(format!(
                "archive expands past {} MiB",
                MAX_TOTAL_BYTES >> 20
            ))
        })?;
    if expanded > ratio_limit {
        return Err(PackError::Zip(format!(
            "{name} exceeds the {MAX_COMPRESSION_RATIO}:1 compression ratio"
        )));
    }
    Ok(total)
}

/// `a/./b/../c` → `a/c`; `None` for a path that climbs out of `shaders`.
pub(crate) fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// A zip of `(path, contents)` pairs, paths from the archive root.
    pub(crate) fn zip<C: AsRef<[u8]>>(files: &[(&str, C)]) -> Vec<u8> {
        zip_with_method(files, zip::CompressionMethod::Deflated)
    }

    fn zip_with_method<C: AsRef<[u8]>>(
        files: &[(&str, C)],
        method: zip::CompressionMethod,
    ) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(method);
        for (path, contents) in files {
            w.start_file(*path, options).unwrap();
            w.write_all(contents.as_ref()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// A fresh empty folder under the system's temp folder.
    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("horizon-shaders-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn zip_packs_read_only_the_shaders_folder() {
        let bytes = zip(&[
            ("License.txt", "x"),
            ("shaderFile_A.placebo/shaders.properties", "decoy"),
            ("shaders/shaders.properties", "sun=false"),
            ("shaders/lang/en_US.lang", "a=b"),
            ("shaders/lang/fr_FR.lang", "a=c"),
            ("shaders/lib/common.glsl", ""),
        ]);
        let pack = Pack::from_zip_bytes("P.zip", bytes).unwrap();
        assert_eq!(pack.read_text("shaders.properties").unwrap(), "sun=false");
        assert!(pack.exists("lib/common.glsl"));
        assert!(pack.exists("lib/../shaders.properties"));
        assert!(!pack.exists("../License.txt"));
        assert!(!pack.exists("License.txt"));
        assert_eq!(pack.list("lang"), ["en_US.lang", "fr_FR.lang"]);
        assert_eq!(pack.list(""), ["shaders.properties"]);
    }

    #[test]
    fn archives_without_a_shaders_folder_are_not_packs() {
        let bytes = zip(&[("Pack/shaders/final.fsh", ""), ("readme.txt", "")]);
        assert!(matches!(
            Pack::from_zip_bytes("P.zip", bytes),
            Err(PackError::NoShadersFolder)
        ));
        assert!(matches!(
            Pack::from_zip_bytes("P.zip", b"not a zip".to_vec()),
            Err(PackError::Zip(_))
        ));
    }

    #[test]
    fn zip_container_limits_are_enforced_before_loading_files() {
        let bytes = vec![0; MAX_ARCHIVE_BYTES as usize + 1];
        let Err(PackError::Zip(error)) = Pack::from_zip_bytes("large.zip", bytes) else {
            panic!("an oversized archive was accepted");
        };
        assert!(error.contains("archive is over"));

        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for i in 0..=MAX_ENTRIES {
            archive.start_file(format!("ignored/{i}"), options).unwrap();
        }
        let bytes = archive.finish().unwrap().into_inner();
        let Err(PackError::Zip(error)) = Pack::from_zip_bytes("entries.zip", bytes) else {
            panic!("an archive with too many entries was accepted");
        };
        assert!(error.contains("over 512 entries"));

        let path = format!("shaders/{}", "x".repeat(MAX_PATH_BYTES));
        let bytes = zip(&[(path.as_str(), "x")]);
        let Err(PackError::Zip(error)) = Pack::from_zip_bytes("path.zip", bytes) else {
            panic!("an archive with an oversized path was accepted");
        };
        assert!(error.contains("path is over 1024 bytes"));
    }

    #[test]
    fn disk_zip_reads_files_at_the_limit_and_ignores_unrelated_contents() {
        let dir = temp_dir("disk-zip");
        let path = dir.join("pack.zip");
        let file = vec![b'x'; MAX_FILE_BYTES as usize];
        let bytes = zip_with_method(
            &[
                ("extras/preview.png", vec![0; file.len() + 1]),
                ("shaders/noise.raw", file.clone()),
            ],
            zip::CompressionMethod::Stored,
        );
        fs::write(&path, bytes).unwrap();
        let pack = Pack::open(&path).unwrap();
        assert_eq!(pack.all_files(), ["noise.raw"]);
        assert_eq!(pack.read("noise.raw").unwrap(), file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn zip_expansion_limits_reject_large_and_dense_archives() {
        let large = vec![b'x'; MAX_FILE_BYTES as usize + 1];
        let bytes = zip_with_method(
            &[("shaders/final.fsh", large.as_slice())],
            zip::CompressionMethod::Stored,
        );
        let Err(PackError::Zip(error)) = Pack::from_zip_bytes("file.zip", bytes) else {
            panic!("an oversized expanded file was accepted");
        };
        assert!(error.contains("expands past 1 MiB"));

        let file = vec![b'x'; MAX_FILE_BYTES as usize];
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 0..=(MAX_TOTAL_BYTES / MAX_FILE_BYTES) {
            archive
                .start_file(format!("shaders/file-{i}.glsl"), options)
                .unwrap();
            archive.write_all(&file).unwrap();
        }
        let bytes = archive.finish().unwrap().into_inner();
        let Err(PackError::Zip(error)) = Pack::from_zip_bytes("total.zip", bytes) else {
            panic!("an archive over the total expansion budget was accepted");
        };
        assert!(error.contains("archive expands past 8 MiB"));

        let dense = vec![b'x'; 64 << 10];
        let bytes = zip(&[("shaders/final.fsh", dense.as_slice())]);
        let Err(PackError::Zip(error)) = Pack::from_zip_bytes("ratio.zip", bytes) else {
            panic!("an archive over the compression ratio was accepted");
        };
        assert!(error.contains("200:1 compression ratio"));
    }

    #[test]
    fn folder_packs_read_the_same_way() {
        let dir = temp_dir("folder");
        fs::create_dir_all(dir.join("shaders/lang")).unwrap();
        fs::write(
            dir.join("shaders/lang/en_us.lang"),
            "\u{feff}option.A=Alpha",
        )
        .unwrap();
        fs::write(dir.join("secret.txt"), "outside").unwrap();
        let pack = Pack::open(&dir).unwrap();
        assert_eq!(pack.read_text("lang/en_us.lang").unwrap(), "option.A=Alpha");
        assert_eq!(pack.list("lang"), ["en_us.lang"]);
        assert!(pack.read("../secret.txt").is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}
