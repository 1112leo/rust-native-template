//! Compatible settings storage. No background I/O, no secrets in diagnostics.
use serde_json::{Map, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Default)]
pub struct Settings {
    fields: Map<String, Value>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl Settings {
    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() as u64 > MAX_SETTINGS_BYTES {
            return Err(invalid("settings exceed size limit"));
        }
        match serde_json::from_slice(bytes).map_err(|_| invalid("invalid settings JSON"))? {
            Value::Object(fields) => Ok(Self { fields }),
            _ => Err(invalid("settings must be an object")),
        }
    }

    /// Missing settings are normal. Malformed or inaccessible files are errors,
    /// not permission to replace the user's existing configuration.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::symlink_metadata(path) {
            Ok(meta) if !meta.file_type().is_file() => return Err(invalid("settings must be a regular file")),
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        }
        let mut bytes = Vec::new();
        File::open(path)?.take(MAX_SETTINGS_BYTES + 1).read_to_end(&mut bytes)?;
        Self::from_bytes(&bytes)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.get(key)
    }

    pub fn set(&mut self, key: impl Into<String>, value: Value) {
        self.fields.insert(key.into(), value);
    }

    /// Preserve unknown keys. Write in the same directory, flush before rename,
    /// and clean temporary files on error. This is not a power-loss guarantee.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| invalid("settings require a parent directory"))?;
        match fs::symlink_metadata(path) {
            Ok(meta) if !meta.file_type().is_file() => return Err(invalid("settings must be a regular file")),
            Ok(_) => {
                // Refuse to overwrite damaged settings, and avoid unchanged writes.
                if Self::load(path)?.fields == self.fields { return Ok(()); }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let (mut file, mut temp) = create_temp(parent)?;
        // Stream through a bounded buffer rather than allocating a full JSON copy.
        let write_result = (|| -> io::Result<()> {
            let mut writer = BoundedWriter {
                inner: BufWriter::new(&mut file),
                remaining: MAX_SETTINGS_BYTES,
            };
            serde_json::to_writer(&mut writer, &self.fields).map_err(|error| {
                io::Error::new(error.io_error_kind().unwrap_or(io::ErrorKind::InvalidData), error)
            })?;
            writer.flush()?;
            drop(writer);
            file.sync_all()
        })();
        // Close before cleanup or rename, including on Windows error paths.
        drop(file);
        write_result?;
        fs::rename(&temp.0, path)?;
        temp.0.clear();
        Ok(())
    }
}

struct BoundedWriter<W> {
    inner: W,
    remaining: u64,
}

impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(invalid("settings exceed size limit"));
        }
        let written = self.inner.write(bytes)?;
        self.remaining -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct TempPath(PathBuf);
impl Drop for TempPath {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn create_temp(parent: &Path) -> io::Result<(File, TempPath)> {
    for _ in 0..64 {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".native-app-settings-{}-{n}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => return Ok((file, TempPath(path))),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not reserve settings temporary file"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_preserves_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = Settings::from_bytes(br#"{"extra":{"n":4}}"#).unwrap();
        settings.set("enabled", Value::Bool(true));
        settings.save(&path).unwrap();
        settings.set("enabled", Value::Bool(false));
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.get("extra").unwrap()["n"], 4);
        assert_eq!(loaded.get("enabled"), Some(&Value::Bool(false)));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    #[test]
    fn oversized_serialization_keeps_valid_file_and_removes_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = Settings::default();
        settings.set("enabled", Value::Bool(true));
        settings.save(&path).unwrap();
        let original = fs::read(&path).unwrap();
        settings.set("large", Value::String("x".repeat(MAX_SETTINGS_BYTES as usize)));
        assert!(settings.save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        let missing = dir.path().join("new.json");
        assert!(settings.save(&missing).is_err());
        assert!(!missing.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn invalid_and_oversize_preserve_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, b"invalid").unwrap();
        assert!(Settings::load(&path).is_err());
        let mut settings = Settings::default();
        settings.set("large", Value::String("x".repeat(MAX_SETTINGS_BYTES as usize)));
        assert!(settings.save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"invalid");
        assert!(Settings::default().save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"invalid");
    }
}
