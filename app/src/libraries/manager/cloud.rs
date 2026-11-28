//! The Open from Cloud pane of the Library Manager. It lists the cloud
//! libraries in the folders of Google Drive and Dropbox on this computer, or
//! in a folder the user picks, and opens the chosen one as a new library on
//! this computer: the user names it and chooses where it goes, the new
//! library is filled from the cloud folder with its progress shown here
//! (`host::create_from_cloud`), and it is then opened. Its original files
//! are downloaded afterwards, in the background. Listing reads only the
//! `library.json` of each library in the cloud folders.
use super::{Manager, Pane};
use crate::i18n::en;
use crate::libraries::host;
use crate::theme::Text as _;
use crate::{theme, ui};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::sync::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How often the progress of a library that is being opened is read.
const POLL: Duration = Duration::from_millis(250);

/// A cloud library that the pane lists: the name of its cloud app, the
/// folder of the cloud app, and the library.
#[derive(Clone)]
pub(super) struct Found {
    provider: &'static str,
    folder: PathBuf,
    library: picto_library::CloudLibrary,
}

/// The library that is being opened from the cloud: the progress read from
/// it last, and the task that reads it.
struct Opening {
    progress: Option<picto_library::SyncProgress>,
    _poll: Task<()>,
}

/// The state of the Open from Cloud pane.
#[derive(Default)]
pub(super) struct CloudPane {
    found: Vec<Found>,
    reading: bool,
    chosen: Option<usize>,
    opening: Option<Opening>,
}

/// The cloud libraries in the folders `folders`, each a cloud app's name
/// and its folder.
fn list(folders: Vec<(&'static str, PathBuf)>) -> Vec<Found> {
    folders
        .into_iter()
        .flat_map(|(provider, folder)| {
            picto_library::cloud_libraries(&folder)
                .into_iter()
                .map(move |library| Found { provider, folder: folder.clone(), library })
        })
        .collect()
}

impl Manager {
    /// Shows the Open from Cloud pane and lists the cloud libraries in the
    /// folders of the cloud apps on this computer.
    pub(super) fn show_cloud(&mut self, cx: &mut Context<Self>) {
        self.pane = Pane::Cloud;
        self.error = None;
        self.message = None;
        if self.cloud.opening.is_some() {
            cx.notify();
            return;
        }
        self.cloud.reading = true;
        self.cloud.found.clear();
        self.cloud.chosen = None;
        cx.notify();
        let folders = picto_core::cloud_sync::cloud_folders()
            .into_iter()
            .map(|folder| (crate::cloud::provider_name(&folder.provider), PathBuf::from(folder.path)))
            .collect::<Vec<_>>();
        self.read_cloud(folders, cx);
    }

    /// Lists the cloud libraries in `folders`, on a background thread, and
    /// adds them to the pane.
    fn read_cloud(&mut self, folders: Vec<(&'static str, PathBuf)>, cx: &mut Context<Self>) {
        let listing = cx.background_executor().spawn(async move { list(folders) });
        cx.spawn(async move |this, cx| {
            let found = listing.await;
            let _ = this.update(cx, |this, cx| {
                this.cloud.reading = false;
                for library in found {
                    if !this.cloud.found.iter().any(|other| other.library.library_id == library.library.library_id) {
                        this.cloud.found.push(library);
                    }
                }
                if this.cloud.chosen.is_none() && !this.cloud.found.is_empty() {
                    this.choose_cloud(0, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for a folder with the system's folder dialog and lists the cloud
    /// libraries in it.
    fn look_in_folder(&mut self, cx: &mut Context<Self>) {
        let chosen = crate::prompt::folder(en("Choose the folder of Google Drive or Dropbox"), cx);
        cx.spawn(async move |this, cx| {
            let Ok(Some(folder)) = chosen.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.cloud.reading = true;
                cx.notify();
                this.read_cloud(vec![(crate::i18n::t("Folder"), folder)], cx);
            });
        })
        .detach();
    }

    /// Chooses the listed library at `index`, and puts its name into the
    /// name field.
    fn choose_cloud(&mut self, index: usize, cx: &mut Context<Self>) {
        self.cloud.chosen = Some(index);
        if let Some(found) = self.cloud.found.get(index) {
            let name = found.library.name.clone();
            self.cloud_name.update(cx, |field, cx| field.set_text(name, cx));
        }
        cx.notify();
    }

    /// Does Choose Location… of the pane: the user chooses the folder that
    /// the new library goes into, and the chosen cloud library is opened
    /// there.
    fn open_cloud(&mut self, cx: &mut Context<Self>) {
        let Some(found) = self.cloud.chosen.and_then(|index| self.cloud.found.get(index)).cloned() else {
            return;
        };
        let name = self.cloud_name.read(cx).value();
        if name.trim().is_empty() {
            self.error = Some(en("Library name cannot be empty").to_owned());
            cx.notify();
            return;
        }
        self.error = None;
        let chosen = crate::prompt::folder(crate::i18n::t("Choose where to store the library"), cx);
        cx.spawn(async move |this, cx| {
            let Ok(Some(parent)) = chosen.await else { return };
            let _ = this.update(cx, |this, cx| match super::super::new_library_path(&name, &parent) {
                Ok(path) => this.start_opening(path, found, cx),
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Creates the library at `path` and fills it with the cloud library
    /// `found`, showing its progress until it is opened.
    fn start_opening(&mut self, path: PathBuf, found: Found, cx: &mut Context<Self>) {
        let library = Arc::new(Mutex::new(None));
        let poll = cx.spawn({
            let library = library.clone();
            async move |this, cx| {
                loop {
                    cx.background_executor().timer(POLL).await;
                    let opened = library.lock().ok().and_then(|opened| opened.clone());
                    let progress = opened
                        .and_then(|opened: Arc<picto_library::Library>| opened.sync_status().ok())
                        .and_then(|status| status.progress);
                    let Ok(()) = this.update(cx, |this, cx| {
                        if let Some(opening) = &mut this.cloud.opening
                            && opening.progress != progress
                        {
                            opening.progress = progress;
                            cx.notify();
                        }
                    }) else {
                        return;
                    };
                }
            }
        });
        self.cloud.opening = Some(Opening { progress: None, _poll: poll });
        cx.notify();
        let this = cx.entity().downgrade();
        let name = path.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        cx.defer(move |cx| {
            host::create_from_cloud(
                path,
                found.folder,
                found.library.library_id,
                move |opened| {
                    if let Ok(mut slot) = library.lock() {
                        *slot = Some(opened);
                    }
                },
                move |result, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.cloud.opening = None;
                        match result {
                            Ok(()) => {
                                this.message = Some(format!("{} \"{name}\".", en("Opened from the cloud:")));
                                this.pane = Pane::Library;
                            }
                            Err(error) => this.error = Some(error),
                        }
                        cx.notify();
                    });
                },
                cx,
            )
        });
    }

    pub(super) fn cloud_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme::theme(cx);
        let field = self.cloud_name.focus_handle(cx);
        let opening = self.cloud.opening.as_ref();
        let mut list = div()
            .id("cloud-libraries")
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(theme::RADIUS_LG))
            .border_1()
            .border_color(theme.border_secondary())
            .bg(theme.control_surface())
            .overflow_hidden();
        if self.cloud.found.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(10.))
                    .text(theme::TEXT_SM)
                    .text_color(theme.text_tertiary())
                    .child(if self.cloud.reading {
                        en("Looking for cloud libraries…")
                    } else {
                        en("No cloud libraries were found in Google Drive or Dropbox on this computer.")
                    }),
            );
        }
        for (index, found) in self.cloud.found.iter().enumerate() {
            let selected = self.cloud.chosen == Some(index);
            list = list.child(
                div()
                    .id(("cloud-library", index))
                    .role(Role::Button)
                    .aria_label(found.library.name.clone())
                    .aria_selected(selected)
                    .h(px(36.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(index > 0, |row| row.border_t_1().border_color(theme.border_secondary()))
                    .when(selected, |row| row.bg(theme.surface_active()))
                    .when(!selected && opening.is_none(), |row| {
                        row.cursor_pointer().hover(move |style| style.bg(theme.surface_hover()))
                    })
                    .when(opening.is_none(), |row| {
                        row.on_click(cx.listener(move |this, _, _, cx| this.choose_cloud(index, cx)))
                    })
                    .child(ui::icon("menu-cloud", 14., theme.text_secondary()))
                    .child(div().flex_1().min_w_0().truncate().child(found.library.name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text(theme::TEXT_CAPTION)
                            .text_color(theme.text_tertiary())
                            .child(found.provider),
                    ),
            );
        }
        let progress = opening.map(|opening| {
            let (share, text) = match &opening.progress {
                Some(progress) => (
                    crate::cloud::share(progress),
                    crate::cloud::step_text(progress),
                ),
                None => (None, en("Creating the library").to_owned()),
            };
            let bar = ui::progress_bar().height(4.).radius(6.).track(theme.contrast(10.)).fill_color(theme.primary());
            let bar = match share {
                Some(share) => bar.filled("cloud-open-fill", share),
                None => bar.sweep(ui::progress_bar::Sweep {
                    segment: 0.3,
                    period: crate::motion::TASK_PROGRESS_SWEEP,
                    travel: 4.5,
                }),
            };
            div()
                .mt(px(4.))
                .w(px(360.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().id("cloud-open-progress").w_full().child(bar))
                .child(div().text(theme::TEXT_SM).text_color(theme.text_secondary()).child(text))
        });
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(ui::icon("menu-cloud", 18., theme.text()))
                    .child(div().text(theme::TEXT_XL).font_weight(FontWeight::BOLD).child(en("Open from the cloud"))),
            )
            .child(
                div()
                    .w_full()
                    .text(theme::TEXT_MD)
                    .text_color(theme.text_secondary())
                    .child(en("Open a library that another computer syncs through Google Drive or Dropbox. Picto copies it to this computer and downloads its original files in the background.")),
            )
            .child(list)
            .child(
                div().child(
                    ui::action_button::action_button("cloud-look", ui::action_button::Look::Standard)
                        .label(en("Look in Another Folder…"))
                        .disabled(opening.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.look_in_folder(cx))),
                ),
            )
            .child(
                div()
                    .mt(px(6.))
                    .text(theme::TEXT_SM)
                    .text_color(theme.text_secondary())
                    .child(en("Name on this computer")),
            )
            .child(
                div()
                    .w(px(360.))
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(theme::RADIUS_MD))
                    .border_1()
                    .border_color(theme.border_secondary())
                    .bg(theme.control_surface())
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| window.focus(&field, cx))
                    .child(self.cloud_name.clone()),
            )
            .child(
                div().mt(px(4.)).child(
                    ui::action_button::action_button("cloud-open", ui::action_button::Look::Primary)
                        .label(if opening.is_some() { en("Opening…") } else { crate::i18n::t("Choose Location…") })
                        .disabled(opening.is_some() || self.busy || self.cloud.chosen.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.open_cloud(cx))),
                ),
            )
            .children(progress)
            .into_any_element()
    }
}
