//! Libraries in files.

use std::{
    fmt,
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{FormatError, Library};

/// Why a file could not be saved or loaded.
#[derive(Debug)]
pub struct FileError {
    pub path: PathBuf,
    pub kind: FileErrorKind,
}

#[derive(Debug)]
pub enum FileErrorKind {
    Io(io::Error),
    Format(FormatError),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.path.display())?;
        match &self.kind {
            FileErrorKind::Io(error) => write!(f, "{error}"),
            FileErrorKind::Format(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for FileError {}

impl Library {
    /// Reads the library saved at `path`, also a single graph, see
    /// [`Library::from_json`].
    pub fn load(path: impl AsRef<Path>) -> Result<Self, FileError> {
        let path = path.as_ref();
        let error = |kind| FileError {
            path: path.into(),
            kind,
        };
        let json = std::fs::read_to_string(path).map_err(|e| error(FileErrorKind::Io(e)))?;
        Self::from_json(&json).map_err(|e| error(FileErrorKind::Format(e)))
    }

    /// Saves the library at `path`. A file which is there already is
    /// replaced at once by the whole new one: whatever goes wrong before
    /// that, it stays as it was, and nobody ever reads half of a file.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), FileError> {
        let path = path.as_ref();
        replace(path, self.to_json().as_bytes()).map_err(|error| FileError {
            path: path.into(),
            kind: FileErrorKind::Io(error),
        })
    }
}

/// Writes next to `path` first, since only there a file can be renamed to it.
fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not the path of a file"))?
        .to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(name);
    let written = File::create(&temporary)
        .and_then(|mut file| {
            file.write_all(content)?;
            // On the disk before the name is, or a loss of power could leave
            // an empty file under it.
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, path));
    match &written {
        // Whoever watches the file may only have seen another one renamed,
        // which Bevy ignores. This is a change of the file itself.
        Ok(()) => {
            let _ = File::options()
                .write(true)
                .open(path)
                .and_then(|file| file.set_modified(SystemTime::now()));
        }
        Err(_) => {
            let _ = std::fs::remove_file(&temporary);
        }
    }
    written
}
