//! What the editor keeps about files between its runs: which ones were open
//! last, and a copy of what is not saved yet, for when it does not get to ask.
//!
//! Every editor which runs has a copy of its own, and holds a lock next to it
//! for as long as it runs. A copy whose lock nobody holds was left behind.

use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    thread::JoinHandle,
    time::{Duration, SystemTime},
};

use oneiroi_graph::Library;

/// How many files are remembered.
const RECENT: usize = 10;

/// Where the editor keeps them, for each user, or `ONEIROI_STATE` if it is set.
pub fn state_folder() -> Option<PathBuf> {
    use std::env::var_os;
    if let Some(folder) = var_os("ONEIROI_STATE") {
        return Some(folder.into());
    }
    let home = |inside| var_os("HOME").map(|home| PathBuf::from(home).join(inside));
    let base = if cfg!(target_os = "windows") {
        var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home("Library/Application Support")
    } else {
        var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| home(".local/state"))
    };
    base.map(|base| base.join("oneiroi"))
}

/// The files which were open last, the latest first.
#[derive(Debug, Default)]
pub struct Recent {
    /// Where they are kept, nowhere without.
    list: Option<PathBuf>,
    files: Vec<PathBuf>,
}

impl Recent {
    pub fn read(folder: Option<&Path>) -> Self {
        let list = folder.map(|folder| folder.join("recent.json"));
        let mut recent = Self {
            list,
            files: Vec::new(),
        };
        recent.refresh();
        recent
    }

    fn refresh(&mut self) {
        let Some(list) = &self.list else {
            return;
        };
        let read = fs::read(list).ok();
        if let Some(files) = read.and_then(|json| serde_json::from_slice(&json).ok()) {
            self.files = files;
        }
    }

    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    /// `file` was opened or saved.
    pub fn add(&mut self, file: &Path) {
        // Another editor may have added some.
        self.refresh();
        self.files.retain(|known| known != file);
        self.files.insert(0, file.into());
        self.files.truncate(RECENT);
        self.write();
    }

    /// `file` can not be opened anymore.
    pub fn remove(&mut self, file: &Path) {
        self.refresh();
        self.files.retain(|known| known != file);
        self.write();
    }

    /// Nothing depends on it, so an error only means that it is not remembered.
    fn write(&self) {
        let Some(list) = &self.list else {
            return;
        };
        let written = write_whole(list, &serde_json::json!(self.files));
        if let Err(error) = written {
            eprintln!("oneiroi: {}: {error}", list.display());
        }
    }
}

/// Writes next to `path` first, so that there is never half of a file.
fn write_whole(path: &Path, json: &serde_json::Value) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let beside = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&beside, json.to_string())?;
    fs::rename(&beside, path)
}

/// The copy of what this editor has not saved yet.
#[derive(Debug)]
pub struct Recovery {
    copy: PathBuf,
    /// Held for as long as the editor runs.
    lock: Option<File>,
    writing: Option<JoinHandle<()>>,
}

impl Recovery {
    pub fn start(folder: &Path) -> io::Result<Self> {
        let folder = folder.join("recovery");
        fs::create_dir_all(&folder)?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let copy = folder.join(format!("{}-{}.json", now.as_nanos(), std::process::id()));
        let lock = File::create(copy.with_extension("lock"))?;
        lock.try_lock()?;
        Ok(Self {
            copy,
            lock: Some(lock),
            writing: None,
        })
    }

    /// Writes a copy of `library`, which belongs into `file`, on another thread.
    pub fn write(&mut self, file: Option<&Path>, folder: &Path, library: Library) {
        self.wait();
        let (copy, file, folder) = (
            self.copy.clone(),
            file.map(Path::to_path_buf),
            folder.to_path_buf(),
        );
        self.writing = Some(std::thread::spawn(move || {
            let json = serde_json::json!({ "file": file, "folder": folder, "library": library });
            if let Err(error) = write_whole(&copy, &json) {
                eprintln!("oneiroi: {}: {error}", copy.display());
            }
        }));
    }

    /// Waits until the copy is written.
    pub fn wait(&mut self) {
        if let Some(writing) = self.writing.take() {
            let _ = writing.join();
        }
    }

    /// Everything is saved: there is nothing to recover.
    pub fn clear(&mut self) {
        self.wait();
        let _ = fs::remove_file(&self.copy);
    }
}

impl Drop for Recovery {
    /// Leaves a copy which was not [cleared](Recovery::clear) for the next run.
    fn drop(&mut self) {
        self.wait();
        drop(self.lock.take());
        if !self.copy.exists() {
            let _ = fs::remove_file(self.copy.with_extension("lock"));
        }
    }
}

/// A copy an editor left behind.
#[derive(Debug)]
pub struct Lost {
    copy: PathBuf,
    /// Held while it is asked about, so that no other editor does too.
    lock: Option<File>,
    /// The file it was to be saved in, if it had one.
    pub file: Option<PathBuf>,
    /// The folder its images are named from.
    pub folder: PathBuf,
    pub library: Library,
    /// How long ago it was written.
    pub age: Duration,
}

impl Lost {
    /// All of them, the latest first.
    pub fn find(folder: &Path) -> Vec<Self> {
        let entries = fs::read_dir(folder.join("recovery")).into_iter().flatten();
        let mut lost: Vec<Self> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ending| ending == "lock"))
            .filter_map(|lock| Self::read(&lock))
            .collect();
        lost.sort_by_key(|lost| lost.age);
        lost
    }

    fn read(lock_path: &Path) -> Option<Self> {
        let lock = File::open(lock_path).ok()?;
        // Its editor still runs.
        lock.try_lock().ok()?;
        let copy = lock_path.with_extension("json");
        if !copy.exists() {
            let _ = fs::remove_file(lock_path);
            return None;
        }
        let written = fs::metadata(&copy).and_then(|data| data.modified()).ok()?;
        let read = fs::read(&copy).ok()?;
        let mut json: serde_json::Value = serde_json::from_slice(&read).ok()?;
        let library = Library::from_json(&json.get("library")?.to_string()).ok()?;
        Some(Self {
            copy,
            lock: Some(lock),
            file: serde_json::from_value(json["file"].take()).ok()?,
            folder: serde_json::from_value(json["folder"].take()).ok()?,
            library,
            age: written.elapsed().unwrap_or_default(),
        })
    }

    /// Deletes the copy: it is recovered, or not wanted.
    pub fn forget(mut self) {
        let _ = fs::remove_file(&self.copy);
        drop(self.lock.take());
        let _ = fs::remove_file(self.copy.with_extension("lock"));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use oneiroi_graph::Graph;

    use super::*;

    /// A folder of its own for a test, empty.
    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("oneiroi-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    fn library(name: &str) -> Library {
        let mut library = Library::new();
        library.insert(Graph::new(name));
        library
    }

    #[test]
    fn only_a_copy_whose_editor_is_gone_is_lost() {
        let state = folder("lost");
        let mut recovery = Recovery::start(&state).unwrap();
        let file = state.join("a.json");
        recovery.write(Some(&file), &state, library("first"));
        recovery.write(Some(&file), &state, library("second"));
        assert!(Lost::find(&state).is_empty(), "it still runs");

        // It ends without having saved.
        drop(recovery);
        let found = Lost::find(&state);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file.as_deref(), Some(&*file));
        assert_eq!(found[0].folder, state);
        assert_eq!(found[0].library, library("second"));
        assert!(Lost::find(&state).is_empty(), "somebody asks already");
        // Not decided: it is found the next time.
        drop(found);
        for lost in Lost::find(&state) {
            lost.forget();
        }
        assert!(Lost::find(&state).is_empty());
        assert_eq!(fs::read_dir(state.join("recovery")).unwrap().count(), 0);
    }

    #[test]
    fn nothing_is_lost_once_it_was_saved() {
        let state = folder("saved");
        let mut recovery = Recovery::start(&state).unwrap();
        recovery.write(None, &state, library("a"));
        // Also if the copy is still being written.
        recovery.clear();
        drop(recovery);
        assert!(Lost::find(&state).is_empty());
        assert_eq!(fs::read_dir(state.join("recovery")).unwrap().count(), 0);
    }

    #[test]
    fn the_files_opened_last_are_remembered_across_editors() {
        let state = folder("recent");
        let mut one = Recent::read(Some(&state));
        let mut other = Recent::read(Some(&state));
        one.add(Path::new("a.json"));
        other.add(Path::new("b.json"));
        one.add(Path::new("a.json"));
        let files = Recent::read(Some(&state)).files().to_vec();
        assert_eq!(files, [Path::new("a.json"), Path::new("b.json")]);
        for file in 0..2 * RECENT {
            one.add(Path::new(&format!("{file}.json")));
        }
        assert_eq!(one.files().len(), RECENT);
        one.remove(Path::new("19.json"));
        let files = Recent::read(Some(&state)).files().to_vec();
        assert_eq!(files[0], Path::new("18.json"));
        let _ = fs::remove_dir_all(state);
    }
}
