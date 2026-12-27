//! The times of every case of [`check`](crate::check) on one device, kept
//! in git: its history shows how they changed over many pull requests, also
//! where each was too little to be noticed.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::run::Run;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
    pub device: String,
    /// By the command of the case.
    pub cases: BTreeMap<String, Kept>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub commit: String,
    /// From the start of the first pass to the end of the last, in µs.
    pub frame: f64,
    /// How long each pass took, in µs. Without those which most frames do not have: they
    /// would look like a part of `frame`.
    pub passes: BTreeMap<String, f64>,
}

impl Kept {
    /// The medians of `run`, or `None` if it has no timestamps.
    pub fn of(run: &Run) -> Option<Self> {
        // More digits would change with every run.
        let round = |us: f64| (us * 10.0).round() / 10.0;
        let length = |label: &String| Some((label.clone(), round(run.length(label)?)));
        Some(Self {
            commit: run.commit.clone(),
            frame: round(run.whole()?),
            passes: (run.labels().iter())
                .filter(|label| run.times.iter().any(|times| times.is_usual(label)))
                .filter_map(length)
                .collect(),
        })
    }
}

impl History {
    /// The one of `device` in `directory`, empty if there is none yet.
    pub fn load(directory: &Path, device: &str) -> Result<Self, String> {
        let path = Self::path(directory, device);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                device: device.into(),
                cases: BTreeMap::new(),
            }),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }

    /// Writes it to `directory`, and says where.
    pub fn save(&self, directory: &Path) -> Result<PathBuf, String> {
        let path = Self::path(directory, &self.device);
        let text = serde_json::to_string_pretty(self).expect("plain data") + "\n";
        std::fs::create_dir_all(directory)
            .and_then(|()| std::fs::write(&path, text))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(path)
    }

    fn path(directory: &Path, device: &str) -> PathBuf {
        directory.join(format!("{}.json", file_name(device)))
    }
}

/// `name` in lower case, with a `-` for whatever is no letter or digit.
pub fn file_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').into()
}
