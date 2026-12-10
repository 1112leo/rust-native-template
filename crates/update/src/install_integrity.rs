//! Fingerprint the exact install and backup trees inside the local user trust boundary.
use sha2::{Digest, Sha256};
use std::{fs, io::{self, Read}, path::Path};

pub(crate) type Fingerprint = [u8; 32];

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 8192;
const MAX_DEPTH: usize = 64;

struct Tree {
    hash: Sha256,
    bytes_left: u64,
    entries_left: usize,
}

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "unsafe update tree") }

impl Tree {
    fn walk(&mut self, path: &Path, depth: usize) -> io::Result<()> {
        self.entries_left = self.entries_left.checked_sub(1).ok_or_else(invalid)?;
        if depth > MAX_DEPTH { return Err(invalid()); }
        let metadata = fs::symlink_metadata(path)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 { return Err(invalid()); }
        }
        if metadata.is_dir() {
            self.hash.update(b"D");
            let entries = fs::read_dir(path)?.take(self.entries_left + 1).collect::<io::Result<Vec<_>>>()?;
            if entries.len() > self.entries_left { return Err(invalid()); }
            let mut children: Vec<_> = entries.into_iter().map(|entry| (entry.file_name(), entry.path())).collect();
            children.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            self.hash.update((children.len() as u64).to_le_bytes());
            for (name, path) in children {
                let name = name.as_encoded_bytes();
                self.hash.update((name.len() as u64).to_le_bytes());
                self.hash.update(name);
                self.walk(&path, depth + 1)?;
            }
        } else if metadata.is_file() {
            self.hash.update(b"F");
            self.hash.update(metadata.len().to_le_bytes());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                self.hash.update((metadata.permissions().mode() & 0o111).to_le_bytes());
            }
            self.bytes_left = self.bytes_left.checked_sub(metadata.len()).ok_or_else(invalid)?;
            let mut reader = fs::File::open(path)?.take(metadata.len() + 1);
            let mut actual = 0;
            let mut part = [0; 16 * 1024];
            loop {
                let count = reader.read(&mut part)?;
                if count == 0 { break; }
                actual += count as u64;
                self.hash.update(&part[..count]);
            }
            if actual != metadata.len() { return Err(invalid()); }
        } else {
            return Err(invalid());
        }
        Ok(())
    }
}

pub(crate) fn fingerprint(path: &Path) -> io::Result<Fingerprint> {
    let mut tree = Tree { hash: Sha256::new(), bytes_left: MAX_BYTES, entries_left: MAX_ENTRIES };
    tree.hash.update(b"Native install tree v1\0");
    tree.walk(path, 0)?;
    Ok(tree.hash.finalize().into())
}

pub(crate) fn verify(path: &Path, expected: &Fingerprint) -> io::Result<()> {
    if &fingerprint(path)? == expected { Ok(()) } else { Err(invalid()) }
}
