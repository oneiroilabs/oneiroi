//! The paths of files an artist picks.

use std::path::{Component, Path, PathBuf};

/// How the path of a file is kept: from `project` if it is in there, so
/// that the folder can move to another machine, and whole otherwise. With
/// forward slashes, which every system reads.
pub fn stored_path(file: &Path, project: &Path) -> String {
    match file.strip_prefix(project) {
        Ok(inside) => inside
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => {
            let path = file.to_string_lossy();
            // `\\?\` paths of Windows only work with backslashes, and
            // elsewhere a backslash is part of a name.
            let verbatim = matches!(
                file.components().next(),
                Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim()
            );
            match cfg!(windows) && !verbatim {
                true => path.replace('\\', "/"),
                false => path.into_owned(),
            }
        }
    }
}

/// Where the file kept as `stored` is, for a graph saved in `project`.
pub fn whole_path(project: &Path, stored: &str) -> String {
    match stored.is_empty() {
        true => String::new(),
        false => project.join(stored).to_string_lossy().into_owned(),
    }
}

/// How the file kept as `stored` in `from` is kept once the graph is saved in
/// `to`.
pub fn moved_path(stored: &str, from: &Path, to: &Path) -> String {
    match stored.is_empty() {
        true => String::new(),
        false => stored_path(&from.join(stored), to),
    }
}

/// The folder the file kept as `stored` is in, if there is one.
pub fn folder_of(stored: &str, project: &Path) -> Option<PathBuf> {
    if stored.is_empty() {
        return None;
    }
    let folder = project.join(stored).parent()?.to_path_buf();
    folder.is_dir().then_some(folder)
}

/// What the file kept as `stored` is called.
pub fn file_name(stored: &str) -> &str {
    Path::new(stored)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_of_the_project_is_kept_by_where_it_is_in_there() {
        let project = std::env::temp_dir().join("oneiroi project");
        let inside = project.join("textures").join("old bricks.png");
        assert_eq!(stored_path(&inside, &project), "textures/old bricks.png");
        // A folder whose name only starts the same is another one.
        let beside = std::env::temp_dir().join("oneiroi project 2").join("a.png");
        let stored = stored_path(&beside, &project);
        assert_eq!(Path::new(&stored), beside);
        assert_eq!(project.join(&stored), beside);
        assert_eq!(file_name(&stored), "a.png");
    }

    #[test]
    fn a_file_is_the_same_one_after_the_graph_moved() {
        let root = std::env::temp_dir();
        let (old, new) = (root.join("a"), root.join("a").join("deeper"));
        let inside = moved_path("deeper/x.png", &old, &new);
        assert_eq!(inside, "x.png");
        let outside = moved_path("y.png", &old, &new);
        assert_eq!(Path::new(&outside), old.join("y.png"));
        assert_eq!(moved_path(&inside, &new, &old), "deeper/x.png");
        assert_eq!(moved_path("", &old, &new), "");
    }

    #[test]
    fn the_dialog_starts_where_the_file_was_if_that_is_still_there() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            folder_of("src/files.rs", project),
            Some(project.join("src"))
        );
        // The file may be gone, its folder is what counts.
        assert_eq!(
            folder_of("src/gone.png", project),
            Some(project.join("src"))
        );
        assert_eq!(folder_of("gone/a.png", project), None);
        assert_eq!(folder_of("", project), None);
    }
}
