//! The file of the document: new, open and save, what is asked before unsaved work
//! is gone, and the copy which is kept of it.

use std::{
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};

use iced::advanced::Widget as _;
use iced::{
    Center, Element, Fill, Subscription, Task, Theme,
    futures::{Stream, channel::mpsc},
    widget::{center, column, container, opaque},
    window,
};
use oneiroi_editor::{
    document::Document,
    files,
    recovery::{Lost, Recent, Recovery, state_folder},
    style,
};
use oneiroi_graph::Library;

use crate::{Editor, Message};

/// How long after an edit the copy of unsaved work is written.
const COPY_AFTER: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub enum File {
    New,
    /// The graphs the editor starts with.
    Examples,
    /// Opens the dialog of the system to pick a file to open.
    Browse,
    Open(PathBuf),
    /// What was picked to open, if anything was.
    Picked(Option<PathBuf>),
    Save,
    /// Opens the dialog of the system to pick where to save.
    SaveAs,
    /// Where to save, if anything was picked.
    SaveIn(Option<PathBuf>),
    /// A window is about to close.
    Closing(window::Id),
    /// What to do with unsaved work was answered.
    Answered(Answer),
    /// What to do with what another run left behind was answered.
    Found(Found),
    /// The copy of unsaved work is due.
    Copy,
}

#[derive(Debug, Clone, Copy)]
pub enum Answer {
    Save,
    Discard,
    Cancel,
}

#[derive(Debug, Clone, Copy)]
pub enum Found {
    Recover,
    Discard,
    Later,
}

/// What replaces the document, once nothing of it is lost.
#[derive(Debug, Clone, PartialEq)]
enum Next {
    New,
    Examples,
    Browse,
    Open(PathBuf),
    Quit,
}

/// An entry of the menu of files.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    New,
    Open,
    SaveAs,
    Examples,
    Recent(PathBuf),
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::New => write!(f, "New"),
            Self::Open => write!(f, "Open…"),
            Self::SaveAs => write!(f, "Save as…"),
            Self::Examples => write!(f, "Examples"),
            Self::Recent(file) => {
                write!(f, "{}", name_of(file))?;
                // Files called the same are told apart by their folder.
                match file.parent().and_then(Path::file_name) {
                    Some(folder) => write!(f, " ({})", folder.to_string_lossy()),
                    None => Ok(()),
                }
            }
        }
    }
}

impl Entry {
    pub fn message(self) -> Message {
        Message::File(match self {
            Self::New => File::New,
            Self::Open => File::Browse,
            Self::SaveAs => File::SaveAs,
            Self::Examples => File::Examples,
            Self::Recent(file) => File::Open(file),
        })
    }
}

fn name_of(file: &Path) -> String {
    let name = file.file_name().unwrap_or(file.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The file of the document and what is kept beside it.
pub struct Saving {
    /// Where the document is saved, nowhere yet for a new one.
    file: Option<PathBuf>,
    /// The folder the editor runs in, which paths are kept from as long as there
    /// is no file.
    start: PathBuf,
    recent: Recent,
    recovery: Option<Recovery>,
    /// The [edits](oneiroi_document::Document::edits) the copy has, if there is
    /// a copy.
    copied: Option<u64>,
    /// What waits for an answer about unsaved work.
    next: Option<Next>,
    /// What other runs left behind, asked about one after the other.
    lost: Vec<Lost>,
}

impl Saving {
    /// Remembers files and copies in `state`, or not at all without.
    pub fn new(state: Option<&Path>) -> Self {
        let recovery = state.and_then(|state| {
            Recovery::start(state)
                .inspect_err(|error| eprintln!("oneiroi: no copies of unsaved work: {error}"))
                .ok()
        });
        Self {
            file: None,
            start: std::env::current_dir().unwrap_or_default(),
            recent: Recent::read(state),
            recovery,
            copied: None,
            next: None,
            lost: state.map(Lost::find).unwrap_or_default(),
        }
    }

    /// For an artist who starts the editor. A run which measures itself neither
    /// asks nor leaves anything behind.
    pub fn of_the_user(measured: bool) -> Self {
        let state = state_folder().filter(|_| !measured && !cfg!(test));
        Self::new(state.as_deref())
    }

    /// The folder paths are kept from.
    pub fn folder(&self) -> &Path {
        let folder = self.file.as_deref().and_then(Path::parent);
        folder.unwrap_or(&self.start)
    }

    /// Whether something has to be answered before anything else.
    pub fn is_asking(&self) -> bool {
        self.next.is_some() || !self.lost.is_empty()
    }

    fn name(&self) -> String {
        let file = self.file.as_deref();
        file.map_or_else(|| "untitled".into(), name_of)
    }

    pub fn entries(&self) -> Vec<Entry> {
        let fixed = [Entry::New, Entry::Open, Entry::SaveAs, Entry::Examples];
        let recent = self.recent.files().iter().cloned().map(Entry::Recent);
        fixed.into_iter().chain(recent).collect()
    }
}

/// Says every now and then that a copy is due, for as long as somebody listens.
fn copies() -> impl Stream<Item = ()> {
    let (sender, receiver) = mpsc::unbounded();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(COPY_AFTER);
            if sender.unbounded_send(()).is_err() {
                return;
            }
        }
    });
    receiver
}

impl Editor {
    /// What the document is called, with a mark while it is not saved.
    pub fn file_name(&self) -> String {
        let mark = if self.document.is_changed() { "*" } else { "" };
        format!("{}{mark}", self.saving.name())
    }

    pub fn saving_events(&self) -> Subscription<Message> {
        let closing = window::close_requests().map(|window| Message::File(File::Closing(window)));
        match self.copy_is_due() {
            true => Subscription::batch([
                closing,
                Subscription::run(copies).map(|()| Message::File(File::Copy)),
            ]),
            false => closing,
        }
    }

    /// Whether the copy is not what it should be: of the last edit while that
    /// is not saved, and none otherwise.
    fn copy_is_due(&self) -> bool {
        let wanted = self.document.is_changed().then(|| self.document.edits());
        self.saving.recovery.is_some() && self.saving.copied != wanted
    }

    pub fn file(&mut self, message: File) -> Task<Message> {
        match message {
            File::New => self.replace(Next::New),
            File::Examples => self.replace(Next::Examples),
            File::Browse => self.replace(Next::Browse),
            File::Open(file) => self.replace(Next::Open(file)),
            File::Picked(file) => match file {
                Some(file) => self.go_on(Next::Open(file)),
                None => Task::none(),
            },
            File::Save => match self.saving.file.clone() {
                Some(file) => self.save_in(&file),
                None => self.pick_where_to_save(),
            },
            File::SaveAs => self.pick_where_to_save(),
            File::SaveIn(None) => Task::none(),
            File::SaveIn(Some(mut file)) => {
                // Not every dialog adds it.
                if file.extension().is_none() {
                    file.set_extension("json");
                }
                self.save_in(&file)
            }
            File::Closing(window) if window == self.main => self.replace(Next::Quit),
            File::Closing(_) => Task::none(),
            File::Answered(Answer::Save) => self.file(File::Save),
            File::Answered(Answer::Discard) => match self.saving.next.take() {
                Some(next) => self.go_on(next),
                None => Task::none(),
            },
            File::Answered(Answer::Cancel) => {
                self.saving.next = None;
                Task::none()
            }
            File::Found(found) => {
                self.found(found);
                Task::none()
            }
            File::Copy => {
                self.copy();
                Task::none()
            }
        }
    }

    /// Does `next`, but asks first if that loses anything.
    fn replace(&mut self, next: Next) -> Task<Message> {
        if self.document.is_changed() {
            self.saving.next = Some(next);
            return Task::none();
        }
        self.go_on(next)
    }

    /// Does `next`, whatever becomes of the document.
    fn go_on(&mut self, next: Next) -> Task<Message> {
        match next {
            Next::New => self.show(Document::with_library(blank(), ""), None),
            Next::Examples => self.show(Document::example(), None),
            Next::Browse => {
                return self
                    .pick(
                        crate::PaneKind::Graph,
                        "Graphs",
                        &["json"],
                        None,
                        |dialog| dialog.pick_file(),
                    )
                    .map(|file| Message::File(File::Picked(file)));
            }
            Next::Open(file) => self.open_file(&file),
            Next::Quit => {
                self.clear_copy();
                return iced::exit();
            }
        }
        Task::none()
    }

    /// Opens `file`. The document stays if that can not be read.
    pub fn open_file(&mut self, file: &Path) {
        match Document::load(file) {
            Ok(document) => {
                self.saving.recent.add(file);
                self.show(document, Some(file.into()));
            }
            Err(error) => {
                self.saving.recent.remove(file);
                self.note = Some(format!("could not open {error}"));
            }
        }
    }

    /// Edits `document`, which is saved in `file`, from now on.
    fn show(&mut self, document: Document, file: Option<PathBuf>) {
        self.document = document;
        self.saving.file = file;
        self.document.read_from(self.saving.folder());
        self.note = None;
        self.typing.clear();
        self.panel = Default::default();
        self.reset_tabs();
        self.switched();
        self.clear_copy();
    }

    fn pick_where_to_save(&self) -> Task<Message> {
        let name = match &self.saving.file {
            Some(file) => name_of(file),
            None => format!("{}.json", self.document.current()),
        };
        self.pick(
            crate::PaneKind::Graph,
            "Graphs",
            &["json"],
            None,
            |dialog| dialog.set_file_name(name).save_file(),
        )
        .map(|file| Message::File(File::SaveIn(file)))
    }

    /// Saves the document in `file`, and does what waited for that.
    fn save_in(&mut self, file: &Path) -> Task<Message> {
        // Images are kept from the folder of the file, which may be another one.
        let from = self.saving.folder().to_path_buf();
        let to = file.parent().unwrap_or(&from).to_path_buf();
        let moves = from != to;
        let moved = |path: &str| files::moved_path(path, &from, &to);
        let saved = match moves {
            true => {
                let mut library: Library = self.document.library().clone();
                library.rename_files(moved);
                library.save(file)
            }
            false => self.document.save(file),
        };
        if let Err(error) = saved {
            self.note = Some(format!("could not save {error}"));
            self.saving.next = None;
            return Task::none();
        }
        if moves {
            self.document.read_from(&to);
            self.document.rename_files(moved);
        }
        self.document.mark_saved();
        self.saving.file = Some(file.into());
        self.saving.recent.add(file);
        self.note = Some(format!("saved to {}", name_of(file)));
        self.clear_copy();
        match self.saving.next.take() {
            Some(next) => self.go_on(next),
            None => Task::none(),
        }
    }

    /// Makes the copy what it should be.
    fn copy(&mut self) {
        if !self.document.is_changed() {
            return self.clear_copy();
        }
        let folder = self.saving.folder().to_path_buf();
        if let Some(recovery) = &mut self.saving.recovery {
            let library = self.document.library().clone();
            recovery.write(self.saving.file.as_deref(), &folder, library);
            self.saving.copied = Some(self.document.edits());
        }
    }

    fn clear_copy(&mut self) {
        if let Some(recovery) = &mut self.saving.recovery {
            recovery.clear();
        }
        self.saving.copied = None;
    }

    /// Answers what becomes of the first copy another run left behind.
    fn found(&mut self, found: Found) {
        if self.saving.lost.is_empty() {
            return;
        }
        let lost = self.saving.lost.remove(0);
        match found {
            Found::Recover => {
                // The others are asked about the next time: only one is edited.
                self.saving.lost.clear();
                let mut library = lost.library.clone();
                if lost.file.is_none() {
                    let to = self.saving.start.clone();
                    library.rename_files(|path| files::moved_path(path, &lost.folder, &to));
                }
                self.show(Document::with_library(library, ""), lost.file.clone());
                self.document.mark_unsaved();
                // Never without a copy.
                self.copy();
                if let Some(recovery) = &mut self.saving.recovery {
                    recovery.wait();
                }
                lost.forget();
            }
            Found::Discard => lost.forget(),
            // Its lock is let go, so the next run finds it.
            Found::Later => drop(lost),
        }
    }

    /// What has to be answered before anything else, over the whole window.
    pub fn question(&self) -> Option<Element<'_, Message>> {
        let (title, text, answers) = if let Some(lost) = self.saving.lost.first() {
            let whose = match &lost.file {
                Some(file) => format!("changes in {} which were not saved", name_of(file)),
                None => "work which was never saved in a file".into(),
            };
            (
                "Recover unsaved work?",
                format!(
                    "The editor closed with {whose}. There is a copy from {}.",
                    ago(lost.age)
                ),
                [
                    ("Recover", File::Found(Found::Recover)),
                    ("Delete the copy", File::Found(Found::Discard)),
                    ("Ask again later", File::Found(Found::Later)),
                ],
            )
        } else if self.saving.next.is_some() {
            (
                "Save your work?",
                format!("{} has changes which are not saved.", self.saving.name()),
                [
                    ("Save", File::Answered(Answer::Save)),
                    ("Don't save", File::Answered(Answer::Discard)),
                    ("Cancel", File::Answered(Answer::Cancel)),
                ],
            )
        } else {
            return None;
        };
        let answers =
            answers.map(|(label, message)| style::action(label, Message::File(message))._boxed());
        let asked = column![
            style::title(title),
            style::body(text),
            style::line(answers).align_y(Center)
        ]
        .spacing(style::WIDE);
        let over = center(style::floating(container(asked).padding(style::WIDE)).width(420))
            .width(Fill)
            .height(Fill)
            .style(|theme: &Theme| {
                container::background(theme.palette().background.base.color.scale_alpha(0.6))
            });
        Some(opaque(over)._boxed())
    }
}

/// What a new file has: a single graph, with an input and an output to link to.
fn blank() -> Library {
    let mut document = Document::default();
    document.new_graph();
    let mut library = Library::new();
    library.insert(document.graph().clone());
    library
}

fn ago(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    match minutes {
        0 => "less than a minute ago".into(),
        1 => "a minute ago".into(),
        2..60 => format!("{minutes} minutes ago"),
        60..120 => "an hour ago".into(),
        120..2880 => format!("{} hours ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    use oneiroi_graph::NodeId;

    use super::*;

    /// An empty folder of its own for a test.
    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("oneiroi-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// An editor which remembers in `state`.
    fn editor(state: &Path) -> Editor {
        let (mut editor, _) = Editor::new();
        editor.saving = Saving::new(Some(state));
        editor
    }

    fn send(editor: &mut Editor, message: File) {
        let _ = editor.update(Message::File(message));
    }

    /// Changes the document with an edit an artist makes.
    fn edit(editor: &mut Editor) {
        let node = editor.document.graph().nodes().next().unwrap().0;
        let _ = editor.update(Message::Pressed);
        let _ = editor.update(Message::Moved(
            iced::Vector::new(1.0, 0.0),
            vec![node.raw()],
        ));
    }

    #[test]
    fn work_is_marked_until_it_is_saved_or_taken_back() {
        let folder = folder("mark");
        let mut editor = editor(&folder);
        assert_eq!(editor.file_name(), "untitled");
        edit(&mut editor);
        assert_eq!(editor.file_name(), "untitled*");
        // The dialog of the system asks where to save, and adds no ending.
        send(&mut editor, File::SaveIn(Some(folder.join("a"))));
        assert_eq!(editor.file_name(), "a.json");
        assert!(folder.join("a.json").exists());

        edit(&mut editor);
        assert_eq!(editor.file_name(), "a.json*");
        let _ = editor.update(Message::Undo);
        assert_eq!(editor.file_name(), "a.json");
        let _ = editor.update(Message::Redo);
        send(&mut editor, File::Save);
        let saved = Library::load(folder.join("a.json")).unwrap();
        assert_eq!(saved, *editor.document.library());
        assert_eq!(editor.saving.recent.files(), [folder.join("a.json")]);
    }

    #[test]
    fn nothing_replaces_unsaved_work_unasked() {
        let folder = folder("ask");
        let mut editor = editor(&folder);
        let file = folder.join("a.json");
        send(&mut editor, File::SaveIn(Some(file.clone())));
        send(&mut editor, File::New);
        assert!(!editor.saving.is_asking(), "all of it is saved");
        assert_eq!(editor.document.graphs(), ["graph"]);

        edit(&mut editor);
        let work = editor.document.library().clone();
        let closing = File::Closing(editor.main);
        for replaces in [File::New, File::Examples, File::Open(file.clone()), closing] {
            send(&mut editor, replaces.clone());
            assert!(editor.saving.is_asking(), "{replaces:?}");
            // Nothing is edited behind the question.
            let _ = editor.update(Message::Undo);
            assert_eq!(*editor.document.library(), work, "{replaces:?}");
            send(&mut editor, File::Answered(Answer::Cancel));
            assert!(!editor.saving.is_asking() && editor.document.is_changed());
        }

        // Saved first, then it goes on.
        send(&mut editor, File::Open(file.clone()));
        send(&mut editor, File::Answered(Answer::Save));
        // The dialog was closed without picking anything: still asked.
        send(&mut editor, File::SaveIn(None));
        assert!(editor.saving.is_asking());
        send(&mut editor, File::SaveIn(Some(folder.join("work.json"))));
        assert_eq!(Library::load(folder.join("work.json")).unwrap(), work);
        assert_eq!(editor.file_name(), "a.json");

        // Not saved, and the file has none of it.
        edit(&mut editor);
        send(&mut editor, File::Open(folder.join("work.json")));
        send(&mut editor, File::Answered(Answer::Discard));
        assert_eq!(*editor.document.library(), work);
        assert_ne!(Library::load(&file).unwrap(), work);
    }

    #[test]
    fn work_stays_when_saving_or_opening_goes_wrong() {
        let folder = folder("wrong");
        let mut editor = editor(&folder);
        edit(&mut editor);
        let work = editor.document.library().clone();
        // Closing waits for the file, which can not be written.
        let closing = File::Closing(editor.main);
        send(&mut editor, closing);
        send(
            &mut editor,
            File::SaveIn(Some(folder.join("gone").join("a.json"))),
        );
        assert!(editor.document.is_changed() && !editor.saving.is_asking());
        assert_eq!(editor.file_name(), "untitled*");
        assert!(editor.note.as_ref().unwrap().contains("could not save"));

        std::fs::write(folder.join("broken.json"), "{").unwrap();
        for file in ["broken.json", "missing.json"] {
            send(&mut editor, File::Open(folder.join(file)));
            send(&mut editor, File::Answered(Answer::Discard));
            assert!(editor.note.as_ref().unwrap().contains(file));
            assert_eq!(*editor.document.library(), work);
            assert!(editor.document.is_changed());
        }
    }

    #[test]
    fn images_are_still_found_after_saving_somewhere_else() {
        let folder = folder("images");
        let (one, other) = (folder.join("one"), folder.join("other"));
        for folder in [&one, &other] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let mut editor = editor(&folder);
        send(&mut editor, File::SaveIn(Some(one.join("a.json"))));
        let image = editor.document.add_node("material.texture", [0.0, 0.0]);
        let path =
            |editor: &Editor, image: NodeId| editor.document.input_text(image, "image").unwrap().0;
        let graph = editor.document.current().to_string();
        let picked = Some(one.join("bricks.png"));
        let _ = editor.update(Message::ImagePicked(
            graph,
            image.raw(),
            "image".into(),
            picked,
        ));
        assert_eq!(path(&editor, image), "bricks.png");

        send(&mut editor, File::SaveIn(Some(other.join("a.json"))));
        let from_other = path(&editor, image);
        assert_eq!(other.join(&from_other), one.join("bricks.png"));
        assert_eq!(editor.document.session().lock().unwrap().folder, other);
        // The first file is as it was, and one opened there reads from there.
        send(&mut editor, File::Open(one.join("a.json")));
        assert_eq!(editor.document.session().lock().unwrap().folder, one);
    }

    #[test]
    fn work_of_an_editor_which_ended_is_recovered() {
        let folder = folder("recover");
        let file = folder.join("a.json");
        let mut first = editor(&folder);
        send(&mut first, File::SaveIn(Some(file.clone())));
        assert!(!first.copy_is_due());
        edit(&mut first);
        assert!(first.copy_is_due());
        send(&mut first, File::Copy);
        assert!(!first.copy_is_due(), "until the next edit");
        // Still the same drag, which is no new step to take back.
        let node = first.document.graph().nodes().next().unwrap().0.raw();
        let _ = first.update(Message::Moved(iced::Vector::new(1.0, 0.0), vec![node]));
        assert!(first.copy_is_due());
        send(&mut first, File::Copy);
        let work = first.document.library().clone();
        drop(first);

        let mut next = editor(&folder);
        assert!(next.saving.is_asking() && next.question().is_some());
        send(&mut next, File::Found(Found::Recover));
        assert_eq!(*next.document.library(), work);
        // It is not in its file yet, only in a copy of the new editor.
        assert_eq!(next.file_name(), "a.json*");
        assert_ne!(Library::load(&file).unwrap(), work);
        drop(next);
        let mut last = editor(&folder);
        send(&mut last, File::Found(Found::Recover));
        send(&mut last, File::Save);
        assert_eq!(Library::load(&file).unwrap(), work);
        drop(last);
        assert!(!editor(&folder).saving.is_asking());
    }

    #[test]
    fn a_copy_goes_once_nothing_is_unsaved() {
        let folder = folder("copy");
        let mut one = editor(&folder);
        edit(&mut one);
        send(&mut one, File::Copy);
        let _ = one.update(Message::Undo);
        assert!(one.copy_is_due(), "it has an edit which was taken back");
        send(&mut one, File::Copy);
        assert!(!one.copy_is_due());
        drop(one);
        assert!(!editor(&folder).saving.is_asking());
    }
}
