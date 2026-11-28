//! The Cloud section of the Settings window, for the open library. While
//! sync is off, it offers the folders of Google Drive and Dropbox on this
//! computer, or a folder the user picks, and Turn On Sync. While sync is
//! being turned on, it shows how far that has got; the core does the work
//! on a thread of its own, so the window can be closed meanwhile. While sync
//! is on, it shows the folder, the state, the last sync, whether changes
//! wait to be sent and how many originals are left to download, with Pause
//! or Resume and Turn Off…. Every button takes effect at once, through the
//! core's `sync.*` commands; none waits for Save & Close.
use crate::i18n::{en, t};
use crate::settings::pieces::{block, card, row, separator, title, value};
use crate::settings::window::SettingsWindow;
use crate::theme;
use crate::ui::{self, action_button::Look};
use gpui::*;
use std::time::Duration;

/// How often the state is read while the section is shown.
const POLL: Duration = Duration::from_secs(1);

/// The values of the folder select: one for each folder that `sync.folders`
/// found, in its order, and `OTHER` for a folder the user picks.
const SLOTS: [&str; 8] = ["0", "1", "2", "3", "4", "5", "6", "7"];
const OTHER: &str = "other";

/// The answer of `sync.status` (`CloudSyncStatus` in the core): the state
/// of sync, and the number and size of the originals left to download.
#[derive(Clone, Debug, PartialEq)]
struct Status {
    sync: picto_library::SyncStatus,
    originals_left: u64,
    originals_bytes: u64,
}

impl Status {
    /// Reads the answer of `sync.status`. Returns `None` when it cannot be
    /// read.
    fn read(value: serde_json::Value) -> Option<Self> {
        let originals_left = value["originals_left"].as_u64().unwrap_or(0);
        let originals_bytes = value["originals_bytes"].as_u64().unwrap_or(0);
        let sync = serde_json::from_value(value).ok()?;
        Some(Self { sync, originals_left, originals_bytes })
    }
}

/// A folder of a cloud app that `sync.folders` found.
#[derive(Clone, Debug, PartialEq)]
struct Folder {
    provider: String,
    path: String,
}

/// Reads the answer of `sync.folders`.
fn read_folders(value: &serde_json::Value) -> Vec<Folder> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|folder| {
            Some(Folder {
                provider: folder["provider"].as_str()?.to_owned(),
                path: folder["path"].as_str()?.to_owned(),
            })
        })
        .collect()
}

/// The state of the Cloud section: the state of sync that was read last,
/// the folders on this computer, the folder chosen for Turn On Sync,
/// whether a command is under way, the error of the last command, the task
/// that reads the state again, and the question before Turn Off.
#[derive(Default)]
pub struct CloudState {
    status: Option<Status>,
    folders: Vec<Folder>,
    chosen: Option<String>,
    busy: bool,
    error: Option<String>,
    poll: Option<Task<()>>,
    asking: ui::modal::Host<()>,
}

/// A time in milliseconds since 1970 as a date and a time in the local time
/// zone, or "Never".
fn when(ms: Option<i64>) -> String {
    ms.and_then(chrono::DateTime::from_timestamp_millis)
        .map(|time| crate::i18n::format::medium_date_time(time.with_timezone(&chrono::Local).naive_local()))
        .unwrap_or_else(|| t("Never").to_owned())
}

impl SettingsWindow {
    /// Starts reading the state of sync, and the folders of the cloud apps
    /// on this computer, every second while the Cloud section is shown.
    pub(in crate::settings) fn watch_cloud(&mut self, cx: &mut Context<Self>) {
        if self.cloud.poll.is_some() {
            return;
        }
        let session = self.model.read(cx).session.clone();
        let folders = session.read(cx).dispatch("sync.folders", serde_json::json!({}));
        self.cloud.poll = Some(cx.spawn(async move |this, cx| {
            if let Ok(Ok(found)) = folders.await {
                let found = read_folders(&found);
                let _ = this.update(cx, |this, cx| {
                    if this.cloud.chosen.is_none() {
                        this.cloud.chosen = found.first().map(|folder| folder.path.clone());
                    }
                    this.cloud.folders = found;
                    cx.notify();
                });
            }
            loop {
                let Ok(answer) = this.update(cx, |this, cx| {
                    (this.shown() == "cloud").then(|| {
                        let session = this.model.read(cx).session.clone();
                        session.read(cx).dispatch("sync.status", serde_json::json!({}))
                    })
                }) else {
                    return;
                };
                // While another section is shown, nothing is read.
                if let Some(answer) = answer {
                    let status = answer.await.ok().and_then(Result::ok).and_then(Status::read);
                    let _ = this.update(cx, |this, cx| {
                        if status.is_some() && this.cloud.status != status {
                            this.cloud.status = status;
                            cx.notify();
                        }
                    });
                }
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    /// Sends the sync command `command` and takes the state it answers
    /// with. While it runs, the buttons are disabled. A failure is shown in
    /// the section.
    fn cloud_command(&mut self, command: &'static str, args: serde_json::Value, cx: &mut Context<Self>) {
        if self.cloud.busy {
            return;
        }
        self.cloud.busy = true;
        self.cloud.error = None;
        cx.notify();
        let answer = self.model.read(cx).session.read(cx).dispatch(command, args);
        cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or_else(|_| Err(crate::application::STOPPED.to_owned()));
            let _ = this.update(cx, |this, cx| {
                this.cloud.busy = false;
                match result {
                    Ok(value) => {
                        if let Some(status) = Status::read(value) {
                            this.cloud.status = Some(status);
                        }
                    }
                    Err(error) => this.cloud.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for a folder with the system's folder dialog, and chooses it for
    /// Turn On Sync.
    fn pick_cloud_folder(&mut self, cx: &mut Context<Self>) {
        let chosen = crate::prompt::folder(en("Choose the folder to sync through"), cx);
        cx.spawn(async move |this, cx| {
            let Ok(Some(folder)) = chosen.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.cloud.chosen = Some(folder.to_string_lossy().into_owned());
                cx.notify();
            });
        })
        .detach();
    }

    /// Returns the question before Turn Off, or `None` when it is not asked.
    pub(in crate::settings) fn turn_off_question(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.cloud.asking.layer(window, cx)?;
        let (presence, focus) = (dialog.presence, dialog.focus.clone());
        let close = cx.listener(|this: &mut Self, _: &(), _, cx| this.cloud.asking.dismiss(cx));
        let cancel = cx.listener(|this: &mut Self, _: &(), _, cx| {
            this.cloud.asking.close(cx);
        });
        let accept = cx.listener(|this: &mut Self, _: &(), _, cx| {
            this.cloud.asking.dismiss(cx);
            this.cloud_command("sync.turn_off", serde_json::json!({}), cx);
        });
        Some(
            ui::confirm::confirm(
                "cloud-turn-off",
                en("Turn Off Sync"),
                en("Turn off sync for this library?\n\nThis computer stops syncing it. The library on this computer stays as it is, and the cloud copy stays in the cloud folder, where other computers keep syncing it."),
                en("Turn Off"),
                presence,
            )
            .focus(&focus)
            .on_close(move |window, cx| close(&(), window, cx))
            .on_cancel(move |window, cx| cancel(&(), window, cx))
            .on_confirm(move |window, cx| accept(&(), window, cx))
            .into_any_element(),
        )
    }

    pub(super) fn cloud_sync(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = theme::theme(cx);
        let state = &self.cloud;
        let Some(status) = state.status.clone() else {
            return vec![block().child(card(theme).child(title(theme, "Cloud Sync")).child(row(theme, t("State"), value(theme, en("Reading…"))))).into_any_element()];
        };
        let busy = state.busy;
        let mut sync = card(theme).child(title(theme, "Cloud Sync"));
        // The folder is shown by the name of its cloud app, with its path
        // below, which is cut short at its end when it does not fit.
        let folder_row = |path: &str| {
            let provider = state
                .folders
                .iter()
                .find(|folder| folder.path == path)
                .map_or(en("Other folder"), |folder| crate::cloud::provider_name(&folder.provider));
            div()
                .flex()
                .flex_col()
                .child(row(theme, en("Cloud folder"), value(theme, provider)))
                .child(
                    ui::form::help_text(theme, path.to_owned())
                        .id("cloud-path")
                        .mt(px(4.))
                        .line_height(px(20.))
                        .truncate(),
                )
        };
        let sync_state = &status.sync;
        if let Some(progress) = &sync_state.progress {
            // Turning sync on, or opening from the cloud, is under way.
            let share = crate::cloud::share(progress);
            let mut bar = ui::progress_bar().height(4.).radius(6.).track(theme.contrast(10.)).fill_color(theme.primary());
            bar = match share {
                Some(share) => bar.filled("cloud-progress-fill", share),
                None => bar.sweep(ui::progress_bar::Sweep { segment: 0.3, period: crate::motion::TASK_PROGRESS_SWEEP, travel: 4.5 }),
            };
            sync = sync
                .children(sync_state.folder.as_deref().map(folder_row))
                .children(sync_state.folder.is_some().then(|| separator(theme)))
                .child(row(theme, t("State"), value(theme, en("Turning on…"))))
                .child(separator(theme))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(div().id("cloud-progress").w_full().child(bar))
                        .child(ui::form::help_text(theme, crate::cloud::step_text(progress))),
                )
                .child(crate::settings::pieces::hint(
                    theme,
                    en("This runs in the background. Picto can be used, and this window closed, while it runs."),
                ));
        } else if sync_state.on && sync_state.folder.is_some() {
            let folder = sync_state.folder.clone().unwrap_or_default();
            let state_text = if sync_state.paused {
                t("Paused").to_owned()
            } else if sync_state.error.is_some() {
                en("Not syncing").to_owned()
            } else {
                en("On").to_owned()
            };
            let originals = if status.originals_left == 0 {
                t("None").to_owned()
            } else {
                format!(
                    "{} · {}",
                    crate::i18n::format::grouped(status.originals_left),
                    crate::text::size_to_terabytes(status.originals_bytes)
                )
            };
            let paused = sync_state.paused;
            sync = sync
                .child(folder_row(&folder))
                .child(separator(theme))
                .child(row(theme, t("State"), value(theme, state_text)))
                .children(sync_state.error.clone().map(|error| {
                    ui::form::help_text(theme, error)
                        .id("cloud-error")
                        .mt(px(4.))
                        .line_height(px(20.))
                        .text_color(theme.negative())
                }))
                .child(separator(theme))
                .child(row(theme, en("Last sync"), value(theme, when(sync_state.last_sync_ms))))
                .child(separator(theme))
                .child(row(
                    theme,
                    en("Changes to send"),
                    value(theme, if sync_state.unsent { en("Waiting") } else { t("None") }),
                ))
                .child(separator(theme))
                .child(row(theme, en("Originals to download"), value(theme, originals)))
                .child(separator(theme))
                .child(
                    // The row of buttons has no space of its own above it.
                    // The 12px below the separator is the space between the
                    // two.
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            ui::action_button("cloud-pause", Look::Settings)
                                .label(if paused { t("Resume") } else { t("Pause") })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cloud_command("sync.pause", serde_json::json!({ "paused": !paused }), cx)
                                })),
                        )
                        .child(
                            ui::action_button("cloud-turn-off", Look::Settings)
                                .label(en("Turn Off…"))
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cloud.asking.open((), ui::menu::Return::Opener, cx);
                                })),
                        ),
                );
        } else {
            // Sync is off: the folder to sync through, and Turn On Sync.
            let mut choices = state
                .folders
                .iter()
                .zip(SLOTS)
                .map(|(folder, slot)| {
                    let label = if state.folders.iter().filter(|other| other.provider == folder.provider).count() > 1 {
                        format!("{} ({})", crate::cloud::provider_name(&folder.provider), folder.path)
                    } else {
                        crate::cloud::provider_name(&folder.provider).to_owned()
                    };
                    ui::select::Choice { value: slot, label: label.into(), icon: None }
                })
                .collect::<Vec<_>>();
            let picked = state.chosen.clone();
            let listed = picked.as_ref().and_then(|path| state.folders.iter().position(|folder| &folder.path == path));
            if picked.is_some() && listed.is_none() {
                choices.push(ui::select::Choice { value: OTHER, label: en("Other folder").into(), icon: None });
            }
            choices.push(ui::select::Choice { value: "pick", label: en("Choose Folder…").into(), icon: None });
            let selected = match (listed, &picked) {
                (Some(index), _) => SLOTS[index],
                (None, Some(_)) => OTHER,
                (None, None) => "",
            };
            let this = cx.entity().downgrade();
            let folders = state.folders.clone();
            sync = sync
                .child(row(
                    theme,
                    en("Cloud folder"),
                    ui::select("cloud-folder", selected, choices)
                        .width(220.)
                        .name(en("Cloud folder"))
                        .on_change(move |value, _, cx| {
                            let folders = folders.clone();
                            let _ = this.update(cx, |this, cx| {
                                if value == "pick" {
                                    this.pick_cloud_folder(cx);
                                } else if let Some(index) = SLOTS.iter().position(|slot| *slot == value) {
                                    this.cloud.chosen = folders.get(index).map(|folder| folder.path.clone());
                                    cx.notify();
                                }
                            });
                        }),
                ))
                .children(picked.clone().map(|path| {
                    ui::form::help_text(theme, path).id("cloud-path").mt(px(4.)).line_height(px(20.)).truncate()
                }))
                .child(separator(theme))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            ui::action_button("cloud-turn-on", Look::Settings)
                                .label(en("Turn On Sync"))
                                .disabled(busy || picked.is_none())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(folder) = this.cloud.chosen.clone() {
                                        this.cloud_command("sync.turn_on", serde_json::json!({ "folder": folder }), cx)
                                    }
                                })),
                        ),
                )
                .child(crate::settings::pieces::hint(
                    theme,
                    en("Picto keeps this library in a picto folder inside the cloud folder, with its original files. The Google Drive or Dropbox app copies it to your other computers, where the Library Manager can open it."),
                ));
            if let Some(error) = &sync_state.error {
                sync = sync.child(
                    ui::form::help_text(theme, error.clone())
                        .id("cloud-error")
                        .mt(px(8.))
                        .line_height(px(20.))
                        .text_color(theme.negative()),
                );
            }
        }
        if let Some(error) = &state.error {
            sync = sync.child(
                ui::form::help_text(theme, error.clone())
                    .id("cloud-command-error")
                    .mt(px(8.))
                    .line_height(px(20.))
                    .text_color(theme.negative()),
            );
        }
        vec![block().child(sync).into_any_element()]
    }
}
