//! Imports files into the library. Files and folders that the user drops
//! on the window, chooses in the system's dialogs or pastes are sent to the
//! application's import queue (the command `imports.enqueue`). Each import
//! is a foreground task. This module shows the task in a dialog with its
//! progress and its Pause and Stop buttons, and in the task bar when the
//! user minimizes the dialog. A merge of another library, which the Library
//! Manager starts, is a foreground task too and is shown in the same way.
//!
//! The window has one `Imports` view. The shell draws it over everything
//! else, and other code reaches it through [`get`].
pub mod drop;
pub mod plan;
pub mod task;
mod view;

use crate::session::Session;
use crate::ui;
use gpui::*;
use plan::{Batch, Destination, Dropped, Params};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use task::{Failure, Presentation, StopChoice, Task};

/// How often the task list is read again while a task is working.
const WORKING_POLL: Duration = Duration::from_millis(1000);
/// How long the view waits after a change to `tasks` before it reads the
/// task list, so that several changes in a short time cause one read.
const REFRESH_COALESCE: Duration = Duration::from_millis(150);
/// The name of the action that an import task blocks, as it is written in
/// a task's `blocks` list.
const IMPORT: &str = "import";

/// A dialog that asks a question before an import starts.
enum Dialog {
    /// The folder dialog, which asks how a folder is imported.
    Folder(FolderDialog),
    /// The "Import as Collection?" question, which is asked for several
    /// files when the multi-file import setting is `ask`.
    Collection { paths: Vec<PathBuf>, params: Params },
}

struct FolderDialog {
    path: PathBuf,
    destination: Destination,
    preserve_structure: bool,
    include_subfolders: bool,
    include_folders_without_media: bool,
    watch: bool,
    /// What the command `imports.folder.analyze` reported about the depth of
    /// the folder.
    analysis: Analysis,
    /// The number of analyses that were asked for. An answer is ignored when
    /// another analysis was asked for after it.
    generation: u64,
}

enum Analysis {
    /// No analysis was asked for, because the folder structure is not
    /// preserved.
    None,
    Checking,
    Done(serde_json::Value),
    Failed,
}

/// The state of the task dialog that is not part of the task itself.
#[derive(Default)]
struct TaskView {
    task: Option<i64>,
    /// Present while the dialog asks what a stopped import does with the
    /// items it added. The value is `true` when the import was running before
    /// the question; it is then resumed if the user chooses to keep importing.
    stopping: Option<bool>,
    choice: Option<StopChoice>,
    show_failures: bool,
    failures: Option<Vec<Failure>>,
    /// The time at which the dialog appeared, from which its fade-in is
    /// timed.
    shown: Option<Instant>,
    /// True once the dialog has taken the keyboard focus.
    focused: bool,
}

pub struct Imports {
    session: Entity<Session>,
    tasks: Vec<Task>,
    presentation: Presentation,
    /// Present while the task list is being read. The value is `true` when
    /// the list must be read again after that read.
    reading: Option<bool>,
    coalesce: Option<gpui::Task<()>>,
    poll: Option<gpui::Task<()>>,
    view: TaskView,
    dialog: ui::modal::Host<Dialog>,
    /// Has the keyboard focus while the task dialog shows, so that the
    /// window's shortcuts do not run and Escape reaches the dialog.
    focus: FocusHandle,
    /// The element that gets the keyboard focus when a dialog closes.
    back: FocusHandle,
    /// The widths of the left and right rails. The task bar is drawn between
    /// the rails.
    pub(crate) rails: (f32, f32),
    _subscriptions: Vec<Subscription>,
}

struct ImportsGlobal(WeakEntity<Imports>);

impl Global for ImportsGlobal {}

/// Binds Mod+Shift+I to Import Folder. This key is not in the shortcut
/// registry, so it is bound here.
pub fn bind(cx: &mut App) {
    let context = crate::keymap::Scope::App.predicate();
    crate::keymap::bind_written(
        "Mod+Shift+I",
        Box::new(crate::keymap::ImportFolder),
        context.as_deref(),
        cx,
    );
}

/// Returns the window's `Imports` view, for the views that start an import.
pub fn get(cx: &App) -> Option<Entity<Imports>> {
    cx.try_global::<ImportsGlobal>()?.0.upgrade()
}

/// Returns the reason why an import cannot start now, for the tooltip of a
/// disabled menu row. Returns `None` when an import can start.
pub fn blocked(cx: &App) -> Option<String> {
    let imports = get(cx)?;
    task::gate(&imports.read(cx).tasks, IMPORT).map(|(_, reason)| reason)
}

impl Imports {
    pub fn new(session: Entity<Session>, back: FocusHandle, cx: &mut Context<Self>) -> Self {
        cx.set_global(ImportsGlobal(cx.entity().downgrade()));
        let subscriptions = vec![cx.subscribe(
            &session,
            |this, _, event: &crate::application::Event, cx| {
                if let crate::application::Event::Changed(changed) = event
                    && crate::application::touches(changed, "tasks")
                {
                    this.refresh_soon(cx);
                }
                // The task bar shows how many originals are left to
                // download.
                if let crate::application::Event::Originals(_) = event {
                    cx.notify();
                }
            },
        )];
        let mut imports = Self {
            session,
            tasks: Vec::new(),
            presentation: Presentation::default(),
            reading: None,
            coalesce: None,
            poll: None,
            view: TaskView::default(),
            dialog: ui::modal::Host::default(),
            focus: cx.focus_handle(),
            back,
            rails: (0., 0.),
            _subscriptions: subscriptions,
        };
        // Read the task list now, so that a task that was open when the app
        // last closed is shown.
        imports.refresh(cx);
        // The files that a drop promises are written into `drops` in the
        // session's scratch folder.
        let promised = imports.session.read(cx).scratch().join("drops");
        gpui::set_promised_files_directory(promised);
        imports
    }

    // The functions below start an import.

    /// Imports files or folders that were dropped on the window.
    pub fn drop_paths(
        &mut self,
        paths: Vec<PathBuf>,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match plan::classify(paths, |path| {
            std::fs::metadata(path).ok().map(|meta| meta.is_dir())
        }) {
            Dropped::Nothing => {}
            Dropped::PackMixed => {
                self.report(
                    crate::i18n::t("Could not import Picto Pack"),
                    crate::i18n::t("Drop one Picto Pack at a time without other files."),
                    cx,
                );
            }
            Dropped::Pack(path) => {
                // Read what the pack holds and show it in the pack dialog.
                if self.allow(cx)
                    && let Some(exports) = crate::export::get(cx)
                {
                    exports.update(cx, |exports, cx| exports.open_pack(path, cx));
                }
            }
            Dropped::Folder(path) => {
                if self.allow(cx) {
                    self.open_folder_dialog(path, destination, window, cx);
                }
            }
            Dropped::Files(paths) => self.request(paths, Params::to(destination), window, cx),
        }
    }

    /// Handles a drop that carried more than files on disk, which is what a
    /// web browser drags. `data` is what the platform read from the drop. The
    /// in-memory images of the drop are written to the session's scratch
    /// folder and imported separately from the drop's files. They are deleted
    /// once imported, and the web addresses of the drop are recorded as their
    /// sources. A drop that holds no file at all is refused.
    pub fn drop_with_data(
        &mut self,
        paths: Vec<PathBuf>,
        data: Option<gpui::ExternalDropData>,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(promised) = data.as_ref().and_then(|data| data.promised.clone()) {
            self.drop_promised(promised, data, destination, window, cx);
            return;
        }
        if data.as_ref().is_none_or(|data| data.files.is_empty()) && !paths.is_empty() {
            self.drop_paths(paths, destination, window, cx);
            return;
        }
        // Ask whether an import may start before anything is written, so that
        // no file is left behind when the import is refused.
        if (!paths.is_empty() || data.as_ref().is_some_and(|data| !data.files.is_empty()))
            && !self.allow(cx)
        {
            return;
        }
        let directory = self.session.read(cx).scratch().join("drops");
        match drop::stage(paths, data.as_ref(), &directory) {
            drop::Staged::Refused(message) => {
                self.report(
                    crate::i18n::t("Could not import dropped media"),
                    &message,
                    cx,
                );
            }
            drop::Staged::Paths(paths) => self.drop_paths(paths, destination, window, cx),
            drop::Staged::Browser {
                paths,
                staged,
                sources,
            } => {
                // A Picto Pack that is dropped together with anything else is
                // refused.
                if paths.iter().any(|path| plan::is_pack(path)) {
                    for path in &staged {
                        let _ = std::fs::remove_file(path);
                    }
                    self.report(
                        crate::i18n::t("Could not import Picto Pack"),
                        crate::i18n::t("Drop one Picto Pack at a time without other files."),
                        cx,
                    );
                    return;
                }
                if !paths.is_empty() {
                    self.request(paths, Params::to(destination), window, cx);
                }
                if !staged.is_empty() {
                    let params = Params {
                        delete_after_ingest: true,
                        source_urls: sources,
                        ..Params::to(destination)
                    };
                    self.request(staged, params, window, cx);
                }
            }
        }
    }

    /// Handles a drop of files that their source promised to write (macOS's
    /// file promises, which Photos, Mail, Safari and Messages use). Once the
    /// source has written the files into the drop's own folder, the files
    /// that were written completely are imported as dropped files are. Each
    /// is deleted once imported, and the folder is deleted with the last of
    /// them. A file that failed is removed and not imported. When no file
    /// arrives, the in-memory images of the drop are imported instead if it
    /// carried any; otherwise the drop is refused and the reason is shown.
    fn drop_promised(
        &mut self,
        promised: gpui::PromisedFiles,
        data: Option<gpui::ExternalDropData>,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let allowed = self.allow(cx);
        let folder = promised.folder.clone();
        let arrival = promised.arrival();
        let count = promised.count;
        cx.spawn_in(window, async move |this, cx| {
            let reports = match arrival {
                Some(arrival) => {
                    drop::await_promised(arrival, count, cx.background_executor()).await
                }
                None => Vec::new(),
            };
            let settled = cx
                .background_spawn({
                    let folder = folder.clone();
                    async move {
                        if allowed {
                            drop::settle_promised(&folder, reports, count)
                        } else {
                            drop::discard_promised(&folder);
                            Ok(Vec::new())
                        }
                    }
                })
                .await;
            if !allowed {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| match settled {
                // Another import started while the files were arriving, so the
                // files are discarded.
                Ok(_) if !this.allow(cx) => drop::discard_promised(&folder),
                Ok(arrived) => {
                    let params = Params {
                        delete_after_ingest: true,
                        source_urls: data.as_ref().map(drop::source_urls).unwrap_or_default(),
                        ..Params::to(destination)
                    };
                    this.request(arrived, params, window, cx);
                }
                Err(error) => {
                    let images = data.filter(|data| !data.files.is_empty()).map(|data| {
                        gpui::ExternalDropData {
                            promised: None,
                            ..data
                        }
                    });
                    if images.is_some() {
                        this.drop_with_data(Vec::new(), images, destination, window, cx);
                    } else {
                        this.report(crate::i18n::t("Could not import dropped media"), &error, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Opens the system's file chooser and imports the chosen files as a drop
    /// of them would be imported.
    pub fn choose_files(
        &mut self,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.allow(cx) {
            return;
        }
        // TODO: limit the chooser to the media types. GPUI's path prompt takes
        // no file types.
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(crate::i18n::t("Import files").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.request(paths, Params::to(destination), window, cx)
            });
        })
        .detach();
    }

    /// Opens the system's folder chooser and then the folder dialog for the
    /// chosen folder.
    pub fn choose_folder(
        &mut self,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.allow(cx) {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::t("Import folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_folder_dialog(path, destination, window, cx)
            });
        })
        .detach();
    }

    /// Imports what the clipboard holds: copied files, or a copied picture.
    /// A picture is written to a temporary file, which the import deletes
    /// once it has read it.
    pub fn paste(&mut self, destination: Destination, window: &mut Window, cx: &mut Context<Self>) {
        if !self.allow(cx) {
            return;
        }
        let pasted = clipboard_import(cx);
        let (paths, temporary) = match pasted {
            Some(Pasted::Paths(paths)) => (paths, false),
            Some(Pasted::Picture(image)) => match write_picture(&image) {
                Ok(path) => (vec![path], true),
                Err(error) => {
                    self.report(
                        crate::i18n::t("Could not paste import"),
                        &error.to_string(),
                        cx,
                    );
                    return;
                }
            },
            None => {
                self.report(
                    crate::i18n::t("Could not paste import"),
                    "The clipboard does not contain importable files or an image.",
                    cx,
                );
                return;
            }
        };
        let params = Params {
            delete_after_ingest: temporary,
            ..Params::to(destination)
        };
        if paths.len() > 1 {
            self.request(paths, params, window, cx);
        } else {
            self.enqueue(paths, params, cx);
        }
    }

    /// Returns whether an import may start. While an import task is open
    /// another cannot start: the open task is brought to the task dialog and a
    /// notification gives the reason.
    pub(crate) fn allow(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((blocking, _)) = task::gate(&self.tasks, IMPORT) else {
            return true;
        };
        let (id, title) = (blocking.task_id, blocking.title.clone());
        self.show(id, cx);
        self.report(
            crate::i18n::t("An import is already running"),
            &crate::tf!(
                "Let “{value0}” finish or stop it before starting another.",
                title
            ),
            cx,
        );
        false
    }

    /// Imports one batch of files. For several files the multi-file import
    /// setting decides whether they are grouped into a collection; when the
    /// setting is `ask`, the "Import as Collection?" question is shown.
    fn request(
        &mut self,
        paths: Vec<PathBuf>,
        params: Params,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.allow(cx) {
            return;
        }
        let behavior = crate::settings::current(cx).multi_file_import_behavior;
        match plan::batch(paths.len(), params.clone(), behavior) {
            Batch::Now(params) => self.enqueue(paths, params, cx),
            Batch::Ask => {
                self.dialog.open(
                    Dialog::Collection { paths, params },
                    ui::menu::Return::To(self.back.clone()),
                    cx,
                );
            }
        }
    }

    /// Starts the import. Its task is shown in the task dialog.
    fn enqueue(&mut self, paths: Vec<PathBuf>, params: Params, cx: &mut Context<Self>) {
        self.enqueue_as(crate::i18n::t("Could not import media"), paths, params, cx);
    }

    /// Does what [`Imports::enqueue`] does, with `failure` as the title of the
    /// notification when the import cannot start. The folder dialog passes
    /// "Could not import folder".
    fn enqueue_as(
        &mut self,
        failure: &'static str,
        paths: Vec<PathBuf>,
        params: Params,
        cx: &mut Context<Self>,
    ) {
        let args = params.enqueue(&paths);
        let answer = self.session.read(cx).dispatch("imports.enqueue", args);
        let folder = params.destination.folder;
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(started)) => {
                    if let Some(id) = started["task_id"].as_i64() {
                        this.show(id, cx);
                    }
                    if let Some(folder) = folder {
                        this.session
                            .update(cx, |session, _| session.record_folder_use(folder));
                    }
                    this.refresh(cx);
                }
                Ok(Err(error)) => this.report(failure, &error, cx),
                Err(_) => {}
            });
        })
        .detach();
    }

    /// Shows an error as a notification.
    fn report(&self, title: &str, message: &str, cx: &mut App) {
        crate::ui::notify::error(title.to_owned(), message.to_owned(), cx);
    }

    // The functions below serve the folder dialog.

    fn open_folder_dialog(
        &mut self,
        path: PathBuf,
        destination: Destination,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dialog.open(
            Dialog::Folder(FolderDialog {
                path,
                destination,
                preserve_structure: true,
                include_subfolders: true,
                include_folders_without_media: false,
                watch: false,
                analysis: Analysis::None,
                generation: 0,
            }),
            ui::menu::Return::To(self.back.clone()),
            cx,
        );
        self.analyze(cx);
    }

    /// Asks the application how deep the folder is. This runs when the folder
    /// dialog opens and whenever "Preserve folder structure" or "Include
    /// subfolders" changes.
    fn analyze(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Folder(folder)) = self.dialog.content_mut() else {
            return;
        };
        folder.generation += 1;
        if !folder.preserve_structure {
            folder.analysis = Analysis::None;
            cx.notify();
            return;
        }
        folder.analysis = Analysis::Checking;
        let generation = folder.generation;
        let args = serde_json::json!({
            "path": folder.path.to_string_lossy(),
            "destination_folder_id": folder.destination.folder.map(|folder| folder.0),
            "include_subfolders": folder.include_subfolders,
            "include_source_root": true,
        });
        let answer = self
            .session
            .read(cx)
            .dispatch("imports.folder.analyze", args);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Dialog::Folder(folder)) = this.dialog.content_mut()
                    && folder.generation == generation
                {
                    folder.analysis = match result {
                        Ok(Ok(analysis)) => Analysis::Done(analysis),
                        _ => Analysis::Failed,
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Flips a switch of the folder dialog. Turning on "Watch this folder"
    /// also turns on "Preserve folder structure", which watching needs.
    fn toggle_folder_option(&mut self, option: FolderOption, cx: &mut Context<Self>) {
        let Some(Dialog::Folder(folder)) = self.dialog.content_mut() else {
            return;
        };
        let reanalyze = match option {
            FolderOption::Preserve => {
                folder.preserve_structure = !folder.preserve_structure;
                true
            }
            FolderOption::Subfolders => {
                folder.include_subfolders = !folder.include_subfolders;
                true
            }
            FolderOption::WithoutMedia => {
                folder.include_folders_without_media = !folder.include_folders_without_media;
                false
            }
            FolderOption::Watch => {
                folder.watch = !folder.watch;
                if folder.watch && !folder.preserve_structure {
                    folder.preserve_structure = true;
                    true
                } else {
                    false
                }
            }
        };
        if reanalyze {
            self.analyze(cx);
        }
        cx.notify();
    }

    /// Starts the import of the folder, for the folder dialog's Import button.
    fn import_folder(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Folder(folder)) = self.dialog.content() else {
            return;
        };
        let params = Params {
            preserve_structure: folder.preserve_structure,
            include_subfolders: Some(folder.include_subfolders),
            include_folders_without_media: folder.include_folders_without_media,
            watch_source_folder: folder.watch,
            ..Params::to(folder.destination)
        };
        let path = folder.path.clone();
        self.dialog.dismiss(cx);
        if self.allow(cx) {
            self.enqueue_as(
                crate::i18n::t("Could not import folder"),
                vec![path],
                params,
                cx,
            );
        }
    }

    /// Answers the "Import as Collection?" question. Yes (`group` is true)
    /// imports the files as one collection, and No imports them as separate
    /// items.
    fn answer_collection(&mut self, group: bool, cx: &mut Context<Self>) {
        let Some(Dialog::Collection { paths, params }) = self.dialog.content() else {
            return;
        };
        let (paths, params) = (
            paths.clone(),
            Params {
                group_files: Some(group),
                ..params.clone()
            },
        );
        self.dialog.dismiss(cx);
        if self.allow(cx) {
            self.enqueue(paths, params, cx);
        }
    }

    // The functions below read and control tasks.

    /// Brings a task to the task dialog.
    fn show(&mut self, task: i64, cx: &mut Context<Self>) {
        self.presentation.show(task);
        cx.notify();
    }

    /// Brings a task that another view started to the task dialog, and reads
    /// the task list so that the dialog has the task. The Library Manager
    /// calls this for a merge. The dialog then shows the merge also when it
    /// has already finished.
    pub(crate) fn show_task(&mut self, task: i64, cx: &mut Context<Self>) {
        self.show(task, cx);
        self.refresh(cx);
    }

    /// Reads the task list after [`REFRESH_COALESCE`], unless such a read is
    /// already waiting.
    fn refresh_soon(&mut self, cx: &mut Context<Self>) {
        if self.coalesce.is_some() {
            return;
        }
        self.coalesce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH_COALESCE).await;
            let _ = this.update(cx, |this, cx| {
                this.coalesce = None;
                this.refresh(cx);
            });
        }));
    }

    /// Reads the task list with the command `tasks.list`. While a task is
    /// working, [`Imports::apply`] starts the next read a second later.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.reading {
            *again = true;
            return;
        }
        self.reading = Some(false);
        let answer = self
            .session
            .read(cx)
            .dispatch("tasks.list", serde_json::json!({}));
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                let again = this.reading.take() == Some(true);
                match result {
                    Ok(Ok(list)) => this.apply(list, cx),
                    Ok(Err(error)) => eprintln!("picto: task refresh failed: {error}"),
                    Err(_) => {}
                }
                if again {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Takes a task list that a read or a task control answered with.
    fn apply(&mut self, list: serde_json::Value, cx: &mut Context<Self>) {
        let Some(tasks) = Task::read_list(&list) else {
            eprintln!("picto: unreadable task list: {list}");
            return;
        };
        self.presentation.apply(&tasks);
        if tasks != self.tasks {
            self.tasks = tasks;
            cx.notify();
        }
        // The question about stopping is closed once the task is over.
        if let Some(task) = self.focused()
            && !task.open()
        {
            self.view.stopping = None;
        }
        self.poll = if self.tasks.iter().any(Task::working) {
            Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WORKING_POLL).await;
                let _ = this.update(cx, |this, cx| this.refresh(cx));
            }))
        } else {
            None
        };
    }

    fn focused(&self) -> Option<&Task> {
        let id = self.presentation.focused?;
        self.tasks.iter().find(|task| task.task_id == id)
    }

    /// Sends a task control (`tasks.pause`, `tasks.resume`, `tasks.stop` or
    /// `tasks.dismiss`) and takes the task list that it answers with.
    fn control(
        &mut self,
        command: &'static str,
        args: serde_json::Value,
        failure: &'static str,
        cx: &mut Context<Self>,
    ) {
        let answer = self.session.read(cx).dispatch(command, args);
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(list)) => this.apply(list, cx),
                Ok(Err(error)) => this.report(failure, &error, cx),
                Err(_) => {}
            });
        })
        .detach();
    }

    fn pause(&mut self, task: i64, cx: &mut Context<Self>) {
        self.control(
            "tasks.pause",
            serde_json::json!({ "task_id": task }),
            crate::i18n::t("Could not pause the import"),
            cx,
        );
    }

    fn resume(&mut self, task: i64, cx: &mut Context<Self>) {
        self.control(
            "tasks.resume",
            serde_json::json!({ "task_id": task }),
            crate::i18n::t("Could not resume the import"),
            cx,
        );
    }

    fn dismiss(&mut self, task: i64, cx: &mut Context<Self>) {
        self.control(
            "tasks.dismiss",
            serde_json::json!({ "task_id": task }),
            crate::i18n::t("Could not close the task"),
            cx,
        );
    }

    /// Moves the task from the task dialog to the task bar. The task keeps
    /// running.
    fn minimize(&mut self, task: i64, cx: &mut Context<Self>) {
        self.presentation.minimize(task);
        cx.notify();
    }

    /// Asks what a stopped import does with the items it has added, for Close
    /// and "Stop…" on an open task. A running import is paused while the
    /// question shows.
    fn ask_to_stop(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.focused() else {
            return;
        };
        if task.phase() == task::Phase::Removing {
            return;
        }
        let (id, running) = (task.task_id, task.state == "running");
        // The first choice is chosen. For an import that is "Keep what was
        // imported", and for a merge it is the only choice, to remove what
        // the merge added.
        let first = task.stop_choices().first().map(|(choice, _, _)| *choice);
        self.view.stopping = Some(running);
        self.view.choice = first;
        if running {
            self.pause(id, cx);
        }
        cx.notify();
    }

    /// Returns from the question to the progress, for "Keep importing". The
    /// import is resumed if it was running before the question.
    fn keep_importing(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.presentation.focused else {
            return;
        };
        if self.view.stopping.take() == Some(true) {
            self.resume(id, cx);
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.presentation.focused else {
            return;
        };
        let undo = self.view.choice == Some(StopChoice::Remove);
        self.view.stopping = None;
        self.control(
            "tasks.stop",
            serde_json::json!({ "task_id": id, "undo": undo }),
            crate::i18n::t("Could not stop the import"),
            cx,
        );
        cx.notify();
    }

    /// Shows or hides the list of failed files. The failures are read from
    /// the application the first time they are shown.
    fn toggle_failures(&mut self, cx: &mut Context<Self>) {
        self.view.show_failures = !self.view.show_failures;
        cx.notify();
        let Some(id) = self.presentation.focused else {
            return;
        };
        if !self.view.show_failures || self.view.failures.is_some() {
            return;
        }
        let answer = self
            .session
            .read(cx)
            .dispatch("tasks.failures", serde_json::json!({ "task_id": id }));
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.view.task == Some(id) {
                    this.view.failures = Some(match result {
                        Ok(Ok(list)) => Failure::read_list(&list),
                        _ => Vec::new(),
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[derive(Clone, Copy)]
enum FolderOption {
    Preserve,
    Subfolders,
    WithoutMedia,
    Watch,
}

/// What the clipboard holds that can be imported.
enum Pasted {
    Paths(Vec<PathBuf>),
    Picture(Image),
}

/// Returns the files on the clipboard: copied files, and paths copied as
/// text that exist. When there are none, returns a copied picture.
fn clipboard_import(cx: &App) -> Option<Pasted> {
    let item = cx.read_from_clipboard()?;
    let mut paths = Vec::new();
    let mut picture = None;
    for entry in item.entries() {
        match entry {
            ClipboardEntry::ExternalPaths(external) => {
                paths.extend(external.paths().iter().cloned())
            }
            ClipboardEntry::String(text) => paths.extend(
                text.text()
                    .lines()
                    .filter_map(|line| path_from_text(line.trim())),
            ),
            ClipboardEntry::Image(image) => picture = picture.or(Some(image.clone())),
        }
    }
    let mut seen = std::collections::HashSet::new();
    paths.retain(|path| path.exists() && seen.insert(path.clone()));
    if !paths.is_empty() {
        return Some(Pasted::Paths(paths));
    }
    picture.map(Pasted::Picture)
}

/// Returns the absolute path or the path of the `file:` address on a line
/// of copied text, if the line holds one.
fn path_from_text(line: &str) -> Option<PathBuf> {
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let path = match line.strip_prefix("file://") {
        Some(rest) => {
            let decoded = percent_decode(rest);
            // In `file:///C:/…` on Windows, the slash before the drive letter
            // belongs to the address and not to the path.
            let local = decoded
                .strip_prefix('/')
                .filter(|rest| cfg!(windows) && rest.as_bytes().get(1) == Some(&b':'))
                .unwrap_or(&decoded);
            PathBuf::from(local)
        }
        None => PathBuf::from(line),
    };
    path.is_absolute().then_some(path)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = text
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Returns whether the clipboard holds something that Paste Import can
/// import.
pub fn has_clipboard_import(cx: &App) -> bool {
    clipboard_import(cx).is_some()
}

/// Writes a copied picture, in its own format, into
/// `picto-clipboard-imports` in the system's temporary folder, and returns
/// the file's path.
fn write_picture(image: &Image) -> std::io::Result<PathBuf> {
    let directory = std::env::temp_dir().join("picto-clipboard-imports");
    std::fs::create_dir_all(&directory)?;
    let extension = match image.format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        _ => "png",
    };
    let path = directory.join(format!("{}-{}.{extension}", crate::now_ms(), image.id));
    std::fs::write(&path, &image.bytes)?;
    Ok(path)
}

/// Returns the name of the folder at `path`, which the folder dialog shows.
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folder".into())
}

#[cfg(test)]
mod tests {
    use super::path_from_text;
    use std::path::PathBuf;

    #[test]
    fn copied_text_counts_only_absolute_paths_and_file_addresses() {
        // What an absolute path looks like differs by platform.
        let (plain, address) = if cfg!(windows) {
            (r"C:\a\b c.png", "file:///C:/a/b%20c.png")
        } else {
            ("/a/b c.png", "file:///a/b%20c.png")
        };
        assert_eq!(path_from_text(plain), Some(PathBuf::from(plain)));
        assert!(path_from_text(address).is_some_and(|path| path.is_absolute()));
        assert_eq!(path_from_text("relative.png"), None);
        assert_eq!(path_from_text("# comment"), None);
        assert_eq!(path_from_text(""), None);
    }
}
