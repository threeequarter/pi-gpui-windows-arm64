//! Root view: side panels (projects and sessions, files, changes)
//! around the active chat.
//!
//! Every opened session owns its own pi process. Switching between them never
//! stops work; closing the app closes stdin of each process.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, AnyView, App, Bounds, ClickEvent, Context, Div, ElementId, Entity, FocusHandle,
    Focusable, FontWeight, KeyBinding, ModifiersChangedEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, SharedString, Stateful, StyleRefinement, Subscription, Task,
    TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowHandle, WindowOptions, actions,
    anchored, deferred, div, point, px, size,
};
use serde_json::{Value, json};

use crate::chat::{ChatEvent, ChatStatus, ChatView, DetailsExpanded};
use crate::diff::{DiffPanel, DiffPanelEvent};
use crate::dock::{DockSide, Docks, PanelKind};
use crate::file_tree::{FilesEvent, FilesPanel};
use crate::file_viewer::{FileViewer, ViewMode};
use crate::mcp;
use crate::pi::{self, Installation};
use crate::pi_updates;
use crate::platform;
use crate::plugins::{
    CommandContext, PluginEvent, PluginRegistry, PluginReply, PluginRequest, PluginSetting,
    RunPluginCommand, SettingKind,
};
use crate::project_watcher::ProjectWatcher;
use crate::sessions::{self, SessionSummary};
use crate::settings::{self, Settings, ui_px};
use crate::text_input::TextInput;
use crate::ui::AnimationTicker;
use crate::ui::prelude::*;
use crate::updater::{AutoUpdater, UpdateStatus};

actions!(
    hub,
    [
        AddWorkspace,
        NewChat,
        CloseChat,
        ToggleDetails,
        CancelRename,
        OpenSettings,
        Minimize,
        Zoom,
        ToggleFullScreen,
        ToggleLeftDock,
        ToggleRightDock,
        ToggleFiles,
        ToggleChanges,
        ReloadSessions
    ]
);

/// ⌘1…⌘9: the n-th open session tab (1-based).
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = hub, no_json)]
pub struct SelectSession {
    pub index: usize,
}

const KEY_CONTEXT: &str = "Hub";
const RENAME_CONTEXT: &str = "SessionRename";
const SETTINGS_FIELD_CONTEXT: &str = "SettingsField";
/// Height of the strip of open session tabs above the chat.
const TAB_BAR_HEIGHT: f32 = 34.;
const SESSIONS_PER_WORKSPACE: usize = 20;
/// Our own title bar replaces the native one (see `main.rs`). The traffic
/// lights are placed at (12, 11) so they sit centered in this height.
pub const TITLE_BAR_HEIGHT: f32 = 38.;
/// Room for the macOS traffic lights, as in Zed's `TRAFFIC_LIGHT_PADDING`.
pub(crate) const TRAFFIC_LIGHT_PADDING: f32 = 84.;
/// A new file viewer window; on Windows it shrinks to fit the screen.
const FILE_VIEWER_SIZE: gpui::Size<Pixels> = size(px(1100.), px(760.));

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(
            &crate::keys::binding("cmd-o"),
            AddWorkspace,
            Some(KEY_CONTEXT),
        ),
        KeyBinding::new(&crate::keys::binding("cmd-n"), NewChat, Some(KEY_CONTEXT)),
        KeyBinding::new(&crate::keys::binding("cmd-w"), CloseChat, Some(KEY_CONTEXT)),
        KeyBinding::new(
            &crate::keys::binding("cmd-shift-e"),
            ToggleDetails,
            Some(KEY_CONTEXT),
        ),
        KeyBinding::new("escape", CancelRename, Some(RENAME_CONTEXT)),
        KeyBinding::new(
            &crate::keys::binding("cmd-,"),
            OpenSettings,
            Some(KEY_CONTEXT),
        ),
        KeyBinding::new(
            &crate::keys::binding("cmd-b"),
            ToggleLeftDock,
            Some(KEY_CONTEXT),
        ),
        KeyBinding::new(
            &crate::keys::binding("cmd-r"),
            ToggleRightDock,
            Some(KEY_CONTEXT),
        ),
        KeyBinding::new(
            &crate::keys::binding("cmd-shift-r"),
            ReloadSessions,
            Some(KEY_CONTEXT),
        ),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-m", Minimize, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, Some(KEY_CONTEXT)),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([KeyBinding::new("f11", ToggleFullScreen, Some(KEY_CONTEXT))]);
    cx.bind_keys((1..=9).map(|index| {
        KeyBinding::new(
            &crate::keys::binding(&format!("cmd-{index}")),
            SelectSession { index },
            Some(KEY_CONTEXT),
        )
    }));
}

enum InstallationState {
    Checking,
    Ready(Installation),
    Failed(pi::CheckError),
}

#[derive(PartialEq, Eq)]
enum SessionsState {
    NotLoaded,
    Loading,
    Loaded,
}

/// One session line in the sidebar.
#[derive(Clone)]
struct SessionRow {
    id: ElementId,
    title: String,
    open_chat: Option<Entity<ChatView>>,
    workspace: PathBuf,
    file: Option<PathBuf>,
    /// "3h" for listed sessions.
    age: Option<String>,
    hidden: bool,
    /// Forks nest under their parent when it is listed.
    depth: usize,
}

struct SessionMenu {
    row: SessionRow,
    position: Point<Pixels>,
}

struct Renaming {
    row: SessionRow,
    input: Entity<TextInput>,
}

impl Renaming {
    fn matches(&self, row: &SessionRow) -> bool {
        match (&self.row.file, &row.file) {
            (Some(left), Some(right)) => left == right,
            _ => self.row.open_chat.is_some() && self.row.open_chat == row.open_chat,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdatePopover {
    Pi,
    Extensions,
}

/// Text fields of the open Settings page (the other controls need no state).
struct SettingsPage {
    /// Text and number fields of plugin settings, by settings.json key.
    plugin_fields: std::collections::HashMap<String, Entity<TextInput>>,
    /// The commit model dropdown is open.
    model_menu_open: bool,
}

struct OpenChat {
    view: Entity<ChatView>,
    _subscription: Subscription,
}

/// A project being dragged in the sidebar to reorder it; also its drag preview.
#[derive(Clone)]
struct DraggedWorkspace {
    path: PathBuf,
    name: SharedString,
    index: usize,
    favorite: bool,
}

impl Render for DraggedWorkspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        h_flex()
            .gap(px(6.))
            .h(ui_px(cx, 26.))
            .px(px(8.))
            .bg(colors.elevated_surface_background)
            .border_1()
            .border_color(colors.border)
            .shadow_md()
            .child(
                Icon::new(IconName::Folder)
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            .child(
                Label::new(self.name.clone())
                    .size(LabelSize::Small)
                    .weight(FontWeight::MEDIUM),
            )
    }
}

/// A session tab being dragged to reorder it; also its drag preview.
#[derive(Clone)]
struct DraggedTab {
    id: gpui::EntityId,
    title: SharedString,
    index: usize,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        h_flex()
            .h(ui_px(cx, 26.))
            .max_w(px(220.))
            .px(px(10.))
            .bg(colors.elevated_surface_background)
            .border_1()
            .border_color(colors.border)
            .shadow_md()
            .child(
                Label::new(self.title.clone())
                    .size(LabelSize::Small)
                    .truncate(),
            )
    }
}

struct WorkspaceEntry {
    path: PathBuf,
    name: SharedString,
    expanded: bool,
    /// Favorites sit in their own group above the other projects.
    favorite: bool,
    sessions: Vec<SessionSummary>,
    sessions_state: SessionsState,
    /// A listing is in flight; the previous list stays visible meanwhile.
    refreshing: bool,
    chats: Vec<OpenChat>,
    _load_task: Task<()>,
}

impl WorkspaceEntry {
    fn new(path: PathBuf, expanded: bool) -> Self {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Self {
            path,
            name: name.into(),
            expanded,
            favorite: false,
            sessions: Vec::new(),
            sessions_state: SessionsState::NotLoaded,
            refreshing: false,
            chats: Vec::new(),
            _load_task: Task::ready(()),
        }
    }

    fn has_running_chat(&self, cx: &App) -> bool {
        self.chats
            .iter()
            .any(|chat| chat.view.read(cx).is_running())
    }
}

pub struct HubView {
    workspaces: Vec<WorkspaceEntry>,
    active_chat: Option<Entity<ChatView>>,
    /// The project shown in the Files and Changes panels: a clicked project
    /// header selects it, activating a session selects the session's project.
    selected_project: Option<PathBuf>,
    installation: InstallationState,
    /// Message bar above the main area; the color picks its style.
    notice: Option<(String, Color)>,
    /// Session whose lease check is in flight; its row shows a spinner.
    opening_session: Option<PathBuf>,
    state_path: Option<PathBuf>,
    /// Workspace from the command line or an open link, and the session to
    /// open in it (a new one when absent), started once pi is verified.
    pending_open: Option<(PathBuf, Option<PathBuf>)>,
    focus_active_chat: bool,
    /// Mouse went down in the title bar; the next move starts a window drag.
    title_bar_drag_pending: bool,
    /// Hidden from the sidebar by the user (app state, pi's files untouched).
    hidden_sessions: HashSet<PathBuf>,
    /// Workspaces whose hidden sessions are shown for now.
    show_hidden: HashSet<PathBuf>,
    session_menu: Option<SessionMenu>,
    renaming: Option<Renaming>,
    /// Sessions being renamed through a short-lived pi process.
    renaming_sessions: HashSet<PathBuf>,
    /// ⌘ is held: the tabs show ⌘1…⌘9.
    command_held: bool,
    /// The Settings page replaces the main area while open.
    settings_page: Option<SettingsPage>,
    /// Models pi can use, for the commit model picker; `None` until loaded.
    commit_models: Option<Vec<pi::ModelInfo>>,
    commit_models_error: Option<String>,
    commit_models_loading: bool,
    docks: Docks,
    diff_panel: Entity<DiffPanel>,
    files_panel: Entity<FilesPanel>,
    file_viewer: Option<WindowHandle<FileViewer>>,
    /// The selected project, watched so the panels update on their own.
    project_watcher: Option<ProjectWatcher>,
    /// Focus returns to the Files panel after the viewer closes.
    focus_files: bool,
    /// Right-click menu of a side panel.
    panel_menu: Option<PanelMenu>,
    /// A dock edge is being dragged.
    resizing_dock: Option<DockSide>,
    /// Tab order set by dragging; open sessions missing here go last.
    tab_order: Vec<gpui::EntityId>,

    /// Available pi and extension updates (applied only on request).
    pi_updates: pi_updates::Updates,
    update_popover: Option<UpdatePopover>,
    update_popover_closed_at: Option<std::time::Instant>,
    /// What `pi update` is doing right now.
    pi_updating: Option<String>,
    _pi_updates_task: Task<()>,
    /// User-level MCP servers as `pi mcp list` last reported them.
    mcp_servers: Vec<mcp::Server>,
    /// Why the last MCP check gave no report.
    mcp_error: Option<String>,
    mcp_checking: bool,
    _mcp_task: Task<()>,
    focus_handle: FocusHandle,
    plugins: Entity<PluginRegistry>,
    _plugin_subscriptions: Vec<Subscription>,
    _check_task: Task<()>,
    _prompt_task: Task<()>,
    _open_task: Task<()>,
    /// Checking pi before every open session gets a fresh pi.
    reloading_sessions: bool,
    _reload_task: Task<()>,
    _save_task: Task<()>,
    animation: AnimationTicker,
}

impl HubView {
    pub fn new(
        initial_workspace: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // "theme": "system" follows the system light and dark mode.
        cx.observe_window_appearance(window, |_, window, cx| {
            settings::apply_theme_for(window.appearance(), cx)
        })
        .detach();
        // The page shows the current values; refresh fields not being edited.
        cx.observe_global::<Settings>(|this: &mut Self, cx| {
            if let Some(page) = &this.settings_page {
                let settings = Settings::get(cx).clone();
                for (key, input) in &page.plugin_fields {
                    let Some(setting) = this.plugins.read(cx).setting(key).cloned() else {
                        continue;
                    };
                    let value = setting.text(&setting.value(&settings));
                    input.update(cx, |input, cx| {
                        if input.text() != value {
                            input.set_text(value, cx);
                        }
                    });
                }
            }
            cx.notify();
        })
        .detach();
        // Installed or updated pi in a terminal? Coming back checks again.
        cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            if window.is_window_active()
                && matches!(this.installation, InstallationState::Failed(_))
            {
                this.check_installation(cx);
            }
        })
        .detach();
        let state_path = state_file_path();
        let expanded = state_path.as_deref().is_some_and(load_expand_details);
        cx.set_global(DetailsExpanded { expanded });
        let plugins = cx.new(|cx| PluginRegistry::new(KEY_CONTEXT, cx));
        let plugin_subscriptions = vec![
            cx.subscribe(&plugins, Self::on_plugin_event),
            // Plugin statuses live in the title bar.
            cx.observe(&plugins, |this, _, cx| {
                // Plugins load after the window opens; their fields may be new.
                this.ensure_plugin_fields(cx);
                cx.notify();
            }),
            // The update chip lives in the title bar; manual checks report here.
            cx.observe(&AutoUpdater::global(cx), |this, updater, cx| {
                let result = updater.update(cx, |updater, _| updater.take_manual_result());
                if let Some(result) = result {
                    let current = updater.read(cx).current_version();
                    this.notice = match result {
                        UpdateStatus::UpToDate | UpdateStatus::Idle => Some((
                            format!("Pi GPUI {current} is up to date."),
                            Color::Default,
                        )),
                        UpdateStatus::Ready(version) => Some((
                            format!("Pi GPUI {version} is ready: use \"Restart to update\" in the title bar."),
                            Color::Default,
                        )),
                        UpdateStatus::Failed(error) => {
                            Some((format!("Update failed: {error}"), Color::Warning))
                        }
                        UpdateStatus::Checking | UpdateStatus::Downloading(_) => None,
                    };
                }
                cx.notify();
            }),
        ];
        let docks = state_path.as_deref().map(load_docks).unwrap_or_default();
        let diff_panel = cx.new(DiffPanel::new);
        cx.subscribe_in(
            &diff_panel,
            window,
            |this: &mut Self, _, event: &DiffPanelEvent, window, cx| match event {
                // Staging, commits and pulls change the Files panel's git badges.
                DiffPanelEvent::RepositoryChanged => this.refresh_files(cx),
                DiffPanelEvent::OpenDiff(path, title) => this.open_file_viewer(
                    path.clone(),
                    title.clone(),
                    ViewMode::InlineDiff,
                    window,
                    cx,
                ),
            },
        )
        .detach();
        let files_panel = cx.new(FilesPanel::new);
        cx.subscribe_in(
            &files_panel,
            window,
            |this: &mut Self, _, event: &FilesEvent, window, cx| match event {
                FilesEvent::OpenPath(path, title) => {
                    this.open_file_viewer(path.clone(), title.clone(), ViewMode::File, window, cx);
                }
            },
        )
        .detach();
        // Changes made in an editor show up when coming back to the app.
        cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            if window.is_window_active() {
                this.refresh_visible_panels(cx);
            }
        })
        .detach();
        let mut this = Self {
            workspaces: Vec::new(),
            active_chat: None,
            selected_project: None,
            installation: InstallationState::Checking,
            notice: None,
            opening_session: None,
            state_path,
            pending_open: None,
            focus_active_chat: false,
            title_bar_drag_pending: false,
            hidden_sessions: HashSet::new(),
            show_hidden: HashSet::new(),
            session_menu: None,
            renaming: None,
            renaming_sessions: HashSet::new(),
            command_held: false,
            settings_page: None,
            commit_models: None,
            commit_models_error: None,
            commit_models_loading: false,
            docks,
            diff_panel,
            files_panel,
            file_viewer: None,
            project_watcher: None,
            focus_files: false,
            panel_menu: None,
            resizing_dock: None,
            tab_order: Vec::new(),

            pi_updates: pi_updates::Updates::default(),
            update_popover: None,
            update_popover_closed_at: None,
            pi_updating: None,
            _pi_updates_task: Task::ready(()),
            mcp_servers: Vec::new(),
            mcp_error: None,
            mcp_checking: false,
            _mcp_task: Task::ready(()),
            focus_handle: cx.focus_handle(),
            plugins,
            _plugin_subscriptions: plugin_subscriptions,
            _check_task: Task::ready(()),
            _prompt_task: Task::ready(()),
            _open_task: Task::ready(()),
            reloading_sessions: false,
            _reload_task: Task::ready(()),
            _save_task: Task::ready(()),
            animation: AnimationTicker::default(),
        };

        // The state file is tiny; reading it before the first frame avoids an
        // empty flash. Project folders are not touched here: they may need a
        // macOS permission prompt, which must not block startup.
        for (path, expanded, favorite) in this
            .state_path
            .as_deref()
            .map(load_state)
            .unwrap_or_default()
        {
            let mut entry = WorkspaceEntry::new(path, expanded);
            entry.favorite = favorite;
            this.workspaces.push(entry);
        }
        // Favorites first; the stable sort keeps each group's own order.
        this.workspaces.sort_by_key(|entry| !entry.favorite);
        this.hidden_sessions = this
            .state_path
            .as_deref()
            .map(load_hidden_sessions)
            .unwrap_or_default();
        if let Some(path) = initial_workspace {
            this.add_workspace(path.clone(), cx);
            this.pending_open = Some((path, None));
            this.save(cx);
        }
        let expanded: Vec<PathBuf> = this
            .workspaces
            .iter()
            .filter(|entry| entry.expanded)
            .map(|entry| entry.path.clone())
            .collect();
        for path in expanded {
            this.load_sessions(&path, cx);
        }
        this.check_installation(cx);
        let updated_from =
            AutoUpdater::global(cx).update(cx, |updater, _| updater.take_updated_from());
        if let Some(previous) = updated_from {
            this.notice = Some((
                format!(
                    "Updated to Pi GPUI {} (from {previous}).",
                    env!("CARGO_PKG_VERSION")
                ),
                Color::Default,
            ));
        }
        this
    }

    fn restart_to_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let running = self
            .workspaces
            .iter()
            .filter(|entry| entry.has_running_chat(cx))
            .count();
        let updater = AutoUpdater::global(cx);
        if running == 0 {
            updater.update(cx, |updater, cx| updater.restart_to_update(cx));
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "pi is still working. Restart anyway?",
            Some("Running work stops; the sessions themselves are saved."),
            &["Restart", "Cancel"],
            cx,
        );
        cx.spawn(async move |_, cx| {
            if answer.await.ok() == Some(0) {
                updater
                    .update(cx, |updater, cx| updater.restart_to_update(cx))
                    .ok();
            }
        })
        .detach();
    }

    fn open_chats(&self) -> Vec<Entity<ChatView>> {
        self.workspaces
            .iter()
            .flat_map(|entry| entry.chats.iter().map(|chat| chat.view.clone()))
            .collect()
    }

    /// ⌘⇧R: every open session gets a fresh pi, so updated pi, extensions,
    /// skills and settings take effect without reopening each one.
    fn reload_sessions(&mut self, _: &ReloadSessions, window: &mut Window, cx: &mut Context<Self>) {
        let chats = self.open_chats();
        if chats.is_empty() || self.reloading_sessions {
            return;
        }
        let running = chats
            .iter()
            .filter(|chat| chat.read(cx).is_running())
            .count();
        if running == 0 {
            self.restart_sessions(cx);
            return;
        }
        let question = match running {
            1 => "pi is working in a session. Reload anyway?".to_string(),
            count => format!("pi is working in {count} sessions. Reload anyway?"),
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &question,
            Some("Running work stops; the sessions themselves are saved."),
            &["Reload", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() == Some(0) {
                this.update(cx, |this, cx| this.restart_sessions(cx)).ok();
            }
        })
        .detach();
    }

    /// Checks pi again (it may have been updated), then restarts each open
    /// session with it.
    fn restart_sessions(&mut self, cx: &mut Context<Self>) {
        self.reloading_sessions = true;
        let check = cx.background_spawn(async { pi::check_installation() });
        self._reload_task = cx.spawn(async move |this, cx| {
            let result = check.await;
            this.update(cx, |this, cx| {
                this.reloading_sessions = false;
                match result {
                    Ok(installation) => {
                        eprintln!(
                            "pi-gpui: reloading open sessions with pi {}",
                            installation.version
                        );
                        let version = installation.version;
                        AutoUpdater::global(cx)
                            .update(cx, |updater, _| updater.set_pi_version(version));
                        this.installation = InstallationState::Ready(installation.clone());
                        this.sync_diff_installation(cx);
                        let chats = this.open_chats();
                        for chat in &chats {
                            chat.update(cx, |chat, cx| chat.restart(installation.clone(), cx));
                        }
                        this.notice = Some((
                            match chats.len() {
                                1 => "Reloaded 1 session.".to_string(),
                                count => format!("Reloaded {count} sessions."),
                            },
                            Color::Default,
                        ));
                        this.check_pi_updates(cx);
                        this.check_mcp(cx);
                    }
                    Err(error) => {
                        eprintln!("pi-gpui: {error}");
                        this.installation = InstallationState::Failed(error);
                        this.sync_diff_installation(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Hands the current pi to the Changes panel, which writes commit
    /// messages with it.
    fn sync_diff_installation(&mut self, cx: &mut Context<Self>) {
        let installation = match &self.installation {
            InstallationState::Ready(installation) => Some(installation.clone()),
            _ => None,
        };
        self.diff_panel
            .update(cx, |panel, cx| panel.set_installation(installation, cx));
    }

    fn toggle_details(&mut self, _: &ToggleDetails, _: &mut Window, cx: &mut Context<Self>) {
        let expanded = !cx.global::<DetailsExpanded>().expanded;
        cx.set_global(DetailsExpanded { expanded });
        self.save(cx);
        cx.notify();
    }

    fn on_plugin_event(
        &mut self,
        _: Entity<PluginRegistry>,
        event: &PluginEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            PluginEvent::Notify { message, color } => {
                self.notice = Some((message.clone(), *color));
                cx.notify();
            }
            PluginEvent::Request(request) => self.handle_plugin_request(request.clone(), cx),
            PluginEvent::ComposerInsert { .. } | PluginEvent::ComposerSetText(_) => {
                match &self.active_chat {
                    Some(chat) => chat.update(cx, |chat, cx| chat.apply_plugin_edit(event, cx)),
                    None => {
                        self.notice = Some((
                            "Open a session first: the plugin has nowhere to insert text."
                                .to_string(),
                            Color::Warning,
                        ));
                        cx.notify();
                    }
                }
            }
        }
    }

    fn run_plugin_command(
        &mut self,
        action: &RunPluginCommand,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = match &self.active_chat {
            Some(chat) => {
                let chat = chat.read(cx);
                CommandContext {
                    workspace: Some(chat.workspace().to_path_buf()),
                    session: chat.session_file().map(Path::to_path_buf),
                }
            }
            None => CommandContext::default(),
        };
        self.plugins.update(cx, |registry, cx| {
            registry.run_command(&action.command, context, cx)
        });
    }

    fn check_installation(&mut self, cx: &mut Context<Self>) {
        self.installation = InstallationState::Checking;
        let check = cx.background_spawn(async { pi::check_installation() });
        self._check_task = cx.spawn(async move |this, cx| {
            let result = check.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(installation) => {
                        eprintln!(
                            "pi-gpui: using pi {} from {}",
                            installation.version,
                            installation.executable.display()
                        );
                        let version = installation.version;
                        AutoUpdater::global(cx)
                            .update(cx, |updater, _| updater.set_pi_version(version));
                        this.installation = InstallationState::Ready(installation);
                        this.sync_diff_installation(cx);
                        this.check_pi_updates(cx);
                        this.check_mcp(cx);
                        match this.pending_open.take() {
                            Some((path, Some(session))) => this.open_session(&path, session, cx),
                            Some((path, None)) => this.start_chat(&path, None, cx),
                            None => {}
                        }
                    }
                    Err(error) => {
                        eprintln!("pi-gpui: {error}");
                        this.installation = InstallationState::Failed(error);
                        this.sync_diff_installation(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    fn entry_mut(&mut self, workspace: &Path) -> Option<&mut WorkspaceEntry> {
        self.workspaces
            .iter_mut()
            .find(|entry| entry.path == workspace)
    }

    /// Handles a `pi-gpui://open` link (see `open_url.rs`): adds the project
    /// and opens the session, or a new one when the link names none.
    pub fn open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        let request = crate::open_url::parse(url);
        let Some(workspace) = request
            .as_ref()
            .and_then(|request| dunce::canonicalize(PathBuf::from(&request.workspace)).ok())
            .filter(|path| path.is_dir())
        else {
            self.notice = Some((
                format!("Cannot open {url}: no such project folder."),
                Color::Warning,
            ));
            cx.notify();
            return;
        };
        let session = request
            .and_then(|request| request.session)
            .map(PathBuf::from)
            .filter(|path| path.is_file());
        self.add_workspace(workspace.clone(), cx);
        self.save(cx);
        if matches!(self.installation, InstallationState::Checking) {
            self.pending_open = Some((workspace, session));
            cx.notify();
            return;
        }
        match session {
            Some(session) => self.open_session(&workspace, session, cx),
            None => self.start_chat(&workspace, None, cx),
        }
    }

    fn add_workspace(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = dunce::canonicalize(&path).unwrap_or(path);
        if let Some(entry) = self.entry_mut(&path) {
            entry.expanded = true;
        } else {
            self.workspaces
                .push(WorkspaceEntry::new(path.clone(), true));
        }
        self.load_sessions(&path, cx);
    }

    fn prompt_add_workspace(&mut self, _: &AddWorkspace, _: &mut Window, cx: &mut Context<Self>) {
        // On macOS our own picker reuses one panel; gpui's builds a new one each
        // time and blocks the main thread while doing it.
        #[cfg(target_os = "macos")]
        let picker = platform::pick_folders("Add");
        #[cfg(not(target_os = "macos"))]
        let picker = {
            let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: true,
                prompt: Some("Add".into()),
            });
            async move {
                match paths.await {
                    Ok(Ok(paths)) => Ok(paths),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(_) => Ok(None),
                }
            }
        };
        self._prompt_task = cx.spawn(async move |this, cx| {
            let selection = picker.await;
            this.update(cx, |this, cx| {
                match selection {
                    Ok(Some(paths)) => {
                        for path in paths {
                            this.add_workspace(path, cx);
                        }
                        this.save(cx);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        this.notice = Some((
                            format!("Could not open the folder picker: {error}"),
                            Color::Warning,
                        ));
                    }
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn remove_workspace(&mut self, workspace: &Path, cx: &mut Context<Self>) {
        let Some(index) = self
            .workspaces
            .iter()
            .position(|entry| entry.path == workspace)
        else {
            return;
        };
        if self.workspaces[index].has_running_chat(cx) {
            self.notice = Some((
                format!(
                    "Work is still running in \"{}\". Stop it before removing the project.",
                    self.workspaces[index].name
                ),
                Color::Warning,
            ));
            cx.notify();
            return;
        }
        // Dropping the chats closes their pi processes. Session files stay untouched.
        let removed = self.workspaces.remove(index);
        for chat in &removed.chats {
            let handle = chat.view.read(cx).handle().to_string();
            self.plugins
                .update(cx, |registry, cx| registry.session_closed(&handle, cx));
        }
        if let Some(active) = &self.active_chat
            && removed.chats.iter().any(|chat| chat.view == *active)
        {
            self.active_chat = None;
        }
        if self.selected_project.as_deref() == Some(workspace) {
            self.selected_project = self
                .active_chat
                .as_ref()
                .map(|chat| chat.read(cx).workspace().to_path_buf());
            self.refresh_visible_panels(cx);
        }
        self.save(cx);
        cx.notify();
    }

    /// Moves a project to `target`'s place in the sidebar, like Zed does for
    /// dragged worktrees.
    fn move_workspace(&mut self, workspace: &Path, target: usize, cx: &mut Context<Self>) {
        let Some(from) = self
            .workspaces
            .iter()
            .position(|entry| entry.path == workspace)
        else {
            return;
        };
        let target = target.min(self.workspaces.len() - 1);
        // Favorites and the other projects are ordered separately.
        if from == target || self.workspaces[from].favorite != self.workspaces[target].favorite {
            return;
        }
        let entry = self.workspaces.remove(from);
        self.workspaces.insert(target, entry);
        self.save(cx);
        cx.notify();
    }

    /// Moves a project between the favorites and the other projects. It lands
    /// next to the separator: last among favorites, first among the rest.
    fn toggle_favorite(&mut self, workspace: &Path, cx: &mut Context<Self>) {
        let Some(from) = self
            .workspaces
            .iter()
            .position(|entry| entry.path == workspace)
        else {
            return;
        };
        let mut entry = self.workspaces.remove(from);
        entry.favorite = !entry.favorite;
        let boundary = self
            .workspaces
            .iter()
            .take_while(|entry| entry.favorite)
            .count();
        self.workspaces.insert(boundary, entry);
        self.save(cx);
        cx.notify();
    }

    /// Shows the project's files and changes without expanding its sessions.
    fn select_project(&mut self, workspace: &Path, cx: &mut Context<Self>) {
        self.selected_project = Some(workspace.to_path_buf());
        self.refresh_visible_panels(cx);
        cx.notify();
    }

    fn toggle_workspace(&mut self, workspace: &Path, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_mut(workspace) else {
            return;
        };
        entry.expanded = !entry.expanded;
        let needs_load = entry.expanded && entry.sessions_state == SessionsState::NotLoaded;
        if needs_load {
            self.load_sessions(workspace, cx);
        }
        self.selected_project = Some(workspace.to_path_buf());
        self.refresh_visible_panels(cx);
        self.save(cx);
        cx.notify();
    }

    fn load_sessions(&mut self, workspace: &Path, cx: &mut Context<Self>) {
        let path = workspace.to_path_buf();
        let listing = cx.background_spawn({
            let path = path.clone();
            async move { sessions::list_sessions(&path, SESSIONS_PER_WORKSPACE) }
        });
        let task = cx.spawn(async move |this, cx| {
            let summaries = listing.await;
            this.update(cx, |this, cx| {
                if let Some(entry) = this.entry_mut(&path) {
                    entry.sessions = summaries;
                    entry.sessions_state = SessionsState::Loaded;
                    entry.refreshing = false;
                    cx.notify();
                }
            })
            .ok();
        });
        if let Some(entry) = self.entry_mut(workspace) {
            if entry.sessions_state == SessionsState::NotLoaded {
                entry.sessions_state = SessionsState::Loading;
            }
            entry.refreshing = true;
            // Replacing the task cancels an older, possibly stale listing.
            entry._load_task = task;
        }
    }

    fn new_chat(&mut self, _: &NewChat, _: &mut Window, cx: &mut Context<Self>) {
        let workspace = self
            .active_chat
            .as_ref()
            .map(|chat| chat.read(cx).workspace().to_path_buf())
            .or_else(|| self.workspaces.first().map(|entry| entry.path.clone()));
        match workspace {
            Some(workspace) => self.start_chat(&workspace, None, cx),
            None => {
                self.notice = Some(("Add a project first.".to_string(), Color::Warning));
                cx.notify();
            }
        }
    }

    /// Activates an already open chat for `session`, otherwise starts pi on it
    /// unless pi-gui currently holds the session.
    fn open_session(&mut self, workspace: &Path, session: PathBuf, cx: &mut Context<Self>) {
        let existing = self.entry_mut(workspace).and_then(|entry| {
            entry
                .chats
                .iter()
                .find(|chat| chat.view.read(cx).session_file() == Some(session.as_path()))
                .map(|chat| chat.view.clone())
        });
        if let Some(view) = existing {
            self.activate(view, cx);
            return;
        }

        self.opening_session = Some(session.clone());
        cx.notify();
        let workspace = workspace.to_path_buf();
        let lease = cx.background_spawn({
            let session = session.clone();
            async move { sessions::foreign_lease_holder(&session) }
        });
        self._open_task = cx.spawn(async move |this, cx| {
            let holder = lease.await;
            this.update(cx, |this, cx| {
                this.opening_session = None;
                match holder {
                Some(holder) => {
                    this.notice = Some((format!(
                        "This session is open in {holder}. Close it there first: pi does not protect a session file from two writers."
                    ), Color::Warning));
                    cx.notify();
                }
                None => this.start_chat(&workspace, Some(session), cx),
                }
            })
            .ok();
        });
    }

    fn start_chat(&mut self, workspace: &Path, session: Option<PathBuf>, cx: &mut Context<Self>) {
        self.start_chat_with(workspace, session, true, cx);
    }

    /// Starts pi on a session; `activate` shows it in the main area.
    fn start_chat_with(
        &mut self,
        workspace: &Path,
        session: Option<PathBuf>,
        activate: bool,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ChatView>> {
        let installation = match &self.installation {
            InstallationState::Ready(installation) => installation.clone(),
            InstallationState::Checking => {
                self.notice = Some((
                    "pi is still being checked, try again in a moment.".to_string(),
                    Color::Warning,
                ));
                cx.notify();
                return None;
            }
            InstallationState::Failed(_) => {
                self.notice = Some((
                    "pi is not ready: see the steps in the main area.".to_string(),
                    Color::Warning,
                ));
                cx.notify();
                return None;
            }
        };
        let workspace_path = workspace.to_path_buf();
        let plugins = self.plugins.clone();
        let view = cx.new(|cx| ChatView::new(workspace_path, session, installation, plugins, cx));
        let subscription = cx.subscribe(&view, Self::on_chat_event);
        let entry = self.entry_mut(workspace)?;
        entry.expanded = true;
        entry.chats.push(OpenChat {
            view: view.clone(),
            _subscription: subscription,
        });
        self.report_session_state(&view, cx);
        if activate {
            self.activate(view.clone(), cx);
        } else {
            cx.notify();
        }
        Some(view)
    }

    /// Tells plugins that follow this session about its new summary.
    fn report_session_state(&mut self, chat: &Entity<ChatView>, cx: &mut Context<Self>) {
        let handle = chat.read(cx).handle().to_string();
        if !self.plugins.read(cx).wants_session_events(&handle) {
            return;
        }
        let info = self.session_info(chat, cx);
        self.plugins
            .update(cx, |registry, cx| registry.session_state(&handle, info, cx));
    }

    fn session_info(&self, chat: &Entity<ChatView>, cx: &App) -> Value {
        let mut info = chat.read(cx).info();
        info["active"] = json!(self.active_chat.as_ref() == Some(chat));
        info
    }

    fn chat_by_handle(&self, handle: &str, cx: &App) -> Option<Entity<ChatView>> {
        self.workspaces
            .iter()
            .flat_map(|entry| entry.chats.iter())
            .find(|chat| chat.view.read(cx).handle() == handle)
            .map(|chat| chat.view.clone())
    }

    /// `sessions.*` requests from plugins with the `sessions` permission.
    fn handle_plugin_request(&mut self, request: PluginRequest, cx: &mut Context<Self>) {
        let PluginRequest {
            reply,
            method,
            params,
        } = request;
        let plugins = self.plugins.clone();
        match method.as_str() {
            "sessions.list" => self.list_sessions_for_plugin(&params, reply, cx),
            "sessions.open" => self.open_session_for_plugin(&params, reply, cx),
            "sessions.rename" => self.rename_session_for_plugin(&params, reply, cx),
            "app.checkUpdates" => self.check_updates_for_plugin(reply, cx),
            "app.restart" => self.restart_app_for_plugin(&params, reply, cx),
            _ if method.starts_with("app.") => {
                reply.finish(&plugins, Err(format!("unknown method {method}")), cx)
            }
            _ => {
                let handle = params["session"].as_str().unwrap_or_default();
                let Some(chat) = self.chat_by_handle(handle, cx) else {
                    let error = format!("no open session \"{handle}\"; see sessions.list");
                    reply.finish(&plugins, Err(error), cx);
                    return;
                };
                match method.as_str() {
                    "sessions.get" => {
                        let info = self.session_info(&chat, cx);
                        reply.finish(&plugins, Ok(info), cx);
                    }
                    "sessions.focus" => {
                        self.activate(chat.clone(), cx);
                        let info = self.session_info(&chat, cx);
                        reply.finish(&plugins, Ok(info), cx);
                    }
                    "sessions.prompt" => {
                        chat.update(cx, |chat, cx| chat.plugin_prompt(&params, reply, cx))
                    }
                    "sessions.abort" => chat.update(cx, |chat, cx| chat.plugin_abort(reply, cx)),
                    "sessions.answer" => {
                        chat.update(cx, |chat, cx| chat.plugin_answer(&params, reply, cx))
                    }
                    "sessions.rpc" => {
                        chat.update(cx, |chat, cx| chat.plugin_rpc(&params, reply, cx))
                    }
                    "sessions.reload" => self.reload_session_for_plugin(chat, &params, reply, cx),
                    _ => reply.finish(&plugins, Err(format!("unknown method {method}")), cx),
                }
            }
        }
    }

    /// `sessions.rename`: an open session (by id or file) through its pi, a
    /// closed one through a short-lived pi, like renaming in the sidebar.
    fn rename_session_for_plugin(
        &mut self,
        params: &Value,
        reply: PluginReply,
        cx: &mut Context<Self>,
    ) {
        let plugins = self.plugins.clone();
        let name = params["name"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            reply.finish(&plugins, Err("name is empty".into()), cx);
            return;
        }
        let file = params["file"]
            .as_str()
            .filter(|file| !file.is_empty())
            .map(PathBuf::from);
        let open = match (params["session"].as_str(), &file) {
            (Some(handle), _) if !handle.is_empty() => match self.chat_by_handle(handle, cx) {
                Some(chat) => Some(chat),
                None => {
                    let error = format!("no open session \"{handle}\"; see sessions.list");
                    reply.finish(&plugins, Err(error), cx);
                    return;
                }
            },
            (_, Some(file)) => self
                .open_chats()
                .into_iter()
                .find(|chat| chat.read(cx).session_file() == Some(file.as_path())),
            _ => {
                reply.finish(&plugins, Err("give a session id or a file".into()), cx);
                return;
            }
        };
        if let Some(chat) = open {
            let command = json!({ "type": "set_session_name", "name": name });
            chat.update(cx, |chat, cx| {
                chat.plugin_rpc(&json!({ "command": command }), reply, cx)
            });
            return;
        }
        let Some(file) = file.filter(|file| file.is_file()) else {
            reply.finish(&plugins, Err("no such session file".into()), cx);
            return;
        };
        // The project whose session folder holds the file.
        let workspace = params["workspace"].as_str().map(PathBuf::from).or_else(|| {
            let folder = file.parent()?;
            self.workspaces
                .iter()
                .find(|entry| {
                    sessions::session_directories(&entry.path)
                        .iter()
                        .any(|directory| directory == folder)
                })
                .map(|entry| entry.path.clone())
        });
        let Some(workspace) = workspace else {
            reply.finish(
                &plugins,
                Err("give the session's project as workspace".into()),
                cx,
            );
            return;
        };
        let InstallationState::Ready(installation) = &self.installation else {
            reply.finish(&plugins, Err("pi is not ready yet".into()), cx);
            return;
        };
        let installation = installation.clone();
        self.renaming_sessions.insert(file.clone());
        cx.notify();
        let task = cx.background_spawn({
            let file = file.clone();
            let workspace = workspace.clone();
            async move {
                if let Some(holder) = sessions::foreign_lease_holder(&file) {
                    return Err(format!("the session is open in {holder}"));
                }
                pi::rename_session(installation, workspace, file, name).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.renaming_sessions.remove(&file);
                this.load_sessions(&workspace, cx);
                reply.finish(&this.plugins, result.map(|()| json!({})), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `sessions.reload`: a fresh pi for one session, like ⌘⇧R does for all.
    fn reload_session_for_plugin(
        &mut self,
        chat: Entity<ChatView>,
        params: &Value,
        reply: PluginReply,
        cx: &mut Context<Self>,
    ) {
        if chat.read(cx).is_running() && params["force"].as_bool() != Some(true) {
            let error = "pi is working in this session; stop it first or pass force".to_string();
            reply.finish(&self.plugins, Err(error), cx);
            return;
        }
        let check = cx.background_spawn(async { pi::check_installation() });
        cx.spawn(async move |this, cx| {
            let result = check.await;
            this.update(cx, |this, cx| {
                let installation = match result {
                    Ok(installation) => installation,
                    Err(error) => {
                        let message = error.to_string();
                        this.installation = InstallationState::Failed(error);
                        this.sync_diff_installation(cx);
                        reply.finish(&this.plugins, Err(message), cx);
                        cx.notify();
                        return;
                    }
                };
                let version = installation.version;
                AutoUpdater::global(cx).update(cx, |updater, _| updater.set_pi_version(version));
                this.installation = InstallationState::Ready(installation.clone());
                this.sync_diff_installation(cx);
                chat.update(cx, |chat, cx| chat.restart(installation, cx));
                let info = this.session_info(&chat, cx);
                reply.finish(&this.plugins, Ok(info), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `app.checkUpdates`: checks the app (and stages a newer release) and
    /// pi with its packages, then answers with both.
    fn check_updates_for_plugin(&mut self, reply: PluginReply, cx: &mut Context<Self>) {
        let installation = match &self.installation {
            InstallationState::Ready(installation) => Some(installation.clone()),
            _ => None,
        };
        let pi_version = installation
            .as_ref()
            .map(|installation| installation.version);
        let pi_check = cx.background_spawn(async move {
            installation.map(|installation| pi_updates::check(&installation))
        });
        let updater = AutoUpdater::global(cx);
        let current = updater.read(cx).current_version();
        let app_check = updater.update(cx, |updater, cx| updater.check_and_wait(cx));
        cx.spawn(async move |this, cx| {
            let pi = pi_check.await;
            let status = app_check.await.unwrap_or(UpdateStatus::Idle);
            this.update(cx, |this, cx| {
                let mut app = json!({ "version": current.to_string() });
                match status {
                    UpdateStatus::Ready(version) => {
                        app["status"] = json!("ready");
                        app["available"] = json!(version.to_string());
                    }
                    UpdateStatus::Failed(error) => {
                        app["status"] = json!("failed");
                        app["error"] = json!(error);
                    }
                    _ => app["status"] = json!("upToDate"),
                }
                let mut result = json!({ "app": app });
                if let Some(updates) = pi {
                    result["pi"] = json!({
                        "version": pi_version.map(|version| version.to_string()),
                        "available": updates.pi.map(|version| version.to_string()),
                    });
                    result["packages"] = updates
                        .packages
                        .iter()
                        .map(|package| {
                            json!({
                                "source": package.source,
                                "name": package.name,
                                "current": package.current,
                                "available": package.latest,
                            })
                        })
                        .collect();
                    this.pi_updates = updates;
                }
                reply.finish(&this.plugins, Ok(result), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `app.restart`: quits and starts the app again, applying a downloaded
    /// update. Answers first, so the plugin can report it.
    fn restart_app_for_plugin(
        &mut self,
        params: &Value,
        reply: PluginReply,
        cx: &mut Context<Self>,
    ) {
        let running = self
            .open_chats()
            .iter()
            .filter(|chat| chat.read(cx).is_running())
            .count();
        if running > 0 && params["force"].as_bool() != Some(true) {
            let error = format!(
                "pi is working in {running} session(s); running work would stop. Pass force to restart anyway"
            );
            reply.finish(&self.plugins, Err(error), cx);
            return;
        }
        let updater = AutoUpdater::global(cx);
        let update = match updater.read(cx).status() {
            UpdateStatus::Ready(version) => Some(version.to_string()),
            _ => None,
        };
        reply.finish(
            &self.plugins,
            Ok(json!({ "restarting": true, "update": update })),
            cx,
        );
        cx.spawn(async move |_, cx| {
            // Time for the answer to reach the plugin and its client.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(800))
                .await;
            updater.update(cx, |updater, cx| updater.restart(cx)).ok();
        })
        .detach();
    }

    /// Projects in the sidebar with their recent sessions, and the open ones.
    fn list_sessions_for_plugin(
        &mut self,
        params: &Value,
        reply: PluginReply,
        cx: &mut Context<Self>,
    ) {
        let limit = params["limit"].as_u64().unwrap_or(20).clamp(1, 200) as usize;
        let projects: Vec<PathBuf> = self
            .workspaces
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        let listing = cx.background_spawn(async move {
            projects
                .into_iter()
                .map(|path| {
                    let sessions = sessions::list_sessions(&path, limit);
                    (path, sessions)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let listed = listing.await;
            this.update(cx, |this, cx| {
                let open: Vec<Entity<ChatView>> = this
                    .workspaces
                    .iter()
                    .flat_map(|entry| entry.chats.iter().map(|chat| chat.view.clone()))
                    .collect();
                let projects: Vec<Value> = listed
                    .iter()
                    .map(|(path, summaries)| {
                        let name = this
                            .workspaces
                            .iter()
                            .find(|entry| entry.path == *path)
                            .map(|entry| entry.name.to_string());
                        let sessions: Vec<Value> = summaries
                            .iter()
                            .map(|summary| {
                                let handle = open
                                    .iter()
                                    .find(|chat| {
                                        chat.read(cx).session_file() == Some(summary.path.as_path())
                                    })
                                    .map(|chat| chat.read(cx).handle().to_string());
                                json!({
                                    "file": summary.path,
                                    "title": summary.title,
                                    "modified": summary
                                        .modified
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|age| age.as_millis() as u64)
                                        .unwrap_or_default(),
                                    "hidden": this.hidden_sessions.contains(&summary.path),
                                    "open": handle,
                                })
                            })
                            .collect();
                        json!({ "path": path, "name": name, "sessions": sessions })
                    })
                    .collect();
                let open: Vec<Value> = open
                    .iter()
                    .map(|chat| this.session_info(chat, cx))
                    .collect();
                let result = json!({ "projects": projects, "open": open });
                reply.finish(&this.plugins, Ok(result), cx);
            })
            .ok();
        })
        .detach();
    }

    /// Opens a session file (or a new session when `file` is absent) in a
    /// project, adding the project to the sidebar if needed.
    fn open_session_for_plugin(
        &mut self,
        params: &Value,
        reply: PluginReply,
        cx: &mut Context<Self>,
    ) {
        let plugins = self.plugins.clone();
        let focus = params["focus"].as_bool().unwrap_or(false);
        let file = params["file"]
            .as_str()
            .filter(|file| !file.is_empty())
            .map(PathBuf::from);
        if let Some(file) = &file
            && let Some(chat) = self
                .workspaces
                .iter()
                .flat_map(|entry| entry.chats.iter())
                .find(|chat| chat.view.read(cx).session_file() == Some(file.as_path()))
                .map(|chat| chat.view.clone())
        {
            if focus {
                self.activate(chat.clone(), cx);
            }
            let info = self.session_info(&chat, cx);
            reply.finish(&plugins, Ok(info), cx);
            return;
        }
        let Some(workspace) = params["workspace"]
            .as_str()
            .map(PathBuf::from)
            .and_then(|path| dunce::canonicalize(path).ok())
            .filter(|path| path.is_dir())
        else {
            reply.finish(
                &plugins,
                Err("workspace: give the path of an existing project folder".into()),
                cx,
            );
            return;
        };
        if self.entry_mut(&workspace).is_none() {
            self.add_workspace(workspace.clone(), cx);
            self.save(cx);
        }
        let Some(file) = file else {
            let result = self
                .start_chat_with(&workspace, None, focus, cx)
                .map(|chat| self.session_info(&chat, cx))
                .ok_or_else(|| "pi is not ready yet".to_string());
            reply.finish(&plugins, result, cx);
            return;
        };
        if !file.is_file() {
            let error = format!("no session file {}", file.display());
            reply.finish(&plugins, Err(error), cx);
            return;
        }
        let lease = cx.background_spawn({
            let file = file.clone();
            async move { sessions::foreign_lease_holder(&file) }
        });
        cx.spawn(async move |this, cx| {
            let holder = lease.await;
            this.update(cx, |this, cx| {
                let result = match holder {
                    Some(holder) => Err(format!("the session is open in {holder}")),
                    None => this
                        .start_chat_with(&workspace, Some(file), focus, cx)
                        .map(|chat| this.session_info(&chat, cx))
                        .ok_or_else(|| "pi is not ready yet".to_string()),
                };
                reply.finish(&plugins, result, cx);
            })
            .ok();
        })
        .detach();
    }

    fn activate(&mut self, view: Entity<ChatView>, cx: &mut Context<Self>) {
        self.settings_page = None;
        self.active_chat = Some(view.clone());
        self.focus_active_chat = true;
        self.notice = None;
        // The panels follow the session being shown, even when it is already
        // active: a project header click may have pointed them elsewhere.
        let workspace = view.read(cx).workspace().to_path_buf();
        self.select_project(&workspace, cx);
        cx.notify();
    }

    fn on_chat_event(&mut self, chat: Entity<ChatView>, event: &ChatEvent, cx: &mut Context<Self>) {
        match event {
            ChatEvent::Changed => {
                self.report_session_state(&chat, cx);
                cx.notify();
            }
            ChatEvent::NewSession => {
                let workspace = chat.read(cx).workspace().to_path_buf();
                self.start_chat(&workspace, None, cx);
            }
            // Every session reports at startup; one check answers them all.
            ChatEvent::McpAttention if !self.mcp_checking => self.check_mcp(cx),
            ChatEvent::McpAttention => {}
            ChatEvent::Settled => {
                // The run is written to disk now; refresh titles and order.
                let workspace = chat.read(cx).workspace().to_path_buf();
                self.load_sessions(&workspace, cx);
                // The agent may have changed files.
                if self.diff_panel.read(cx).workspace() == Some(workspace.as_path()) {
                    self.refresh_diff(cx);
                }
                if self.files_panel.read(cx).workspace() == Some(workspace.as_path()) {
                    self.refresh_files(cx);
                }
            }
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(state_path) = self.state_path.clone() else {
            return;
        };
        let state = json!({
            "version": 1,
            "expandDetails": cx.global::<DetailsExpanded>().expanded,
            "docks": self.docks.to_json(),
            "hiddenSessions": self.hidden_sessions.iter().collect::<Vec<_>>(),
            "workspaces": self.workspaces.iter().map(|entry| json!({
                "path": entry.path,
                "expanded": entry.expanded,
                "favorite": entry.favorite,
            })).collect::<Vec<_>>(),
        });
        let write = cx.background_spawn(async move { write_atomically(&state_path, &state) });
        self._save_task = cx.spawn(async move |this, cx| {
            if let Err(error) = write.await {
                eprintln!("pi-gpui: saving workspaces failed: {error}");
                this.update(cx, |this, cx| {
                    this.notice = Some((
                        format!("Could not save the project list: {error}"),
                        Color::Warning,
                    ));
                    cx.notify();
                })
                .ok();
            }
        });
    }

    /// Spinners in the sidebar. A running active chat already re-renders the
    /// hub (notifying a view also dirties its ancestors), so it does not count.
    fn sidebar_is_animating(&self, cx: &App) -> bool {
        matches!(self.installation, InstallationState::Checking)
            || self.pi_updating.is_some()
            || self.reloading_sessions
            || self.opening_session.is_some()
            || self.plugins.read(cx).has_busy_status()
            || self.workspaces.iter().any(|entry| {
                entry.refreshing
                    || entry.chats.iter().any(|chat| {
                        Some(&chat.view) != self.active_chat.as_ref()
                            && chat.view.read(cx).is_running()
                    })
            })
    }

    /// Projects and their sessions, in whichever dock holds them.
    fn render_sessions_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let separator = cx.theme().colors.border_variant;
        let mut workspaces = Vec::with_capacity(self.workspaces.len() + 1);
        for (index, entry) in self.workspaces.iter().enumerate() {
            if index > 0 && self.workspaces[index - 1].favorite && !entry.favorite {
                workspaces.push(
                    div()
                        .mx(px(8.))
                        .my(px(4.))
                        .h(px(1.))
                        .bg(separator)
                        .into_any_element(),
                );
            }
            workspaces.push(self.render_workspace(index, entry, cx));
        }
        v_flex()
            .size_full()
            .child(
                div()
                    .id("sidebar-scroll")
                    .when(
                        matches!(self.installation, InstallationState::Failed(_)),
                        |this| this.opacity(0.55),
                    )
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .pb(px(10.))
                    .children(workspaces),
            )
            .child(self.render_installation_status(cx))
            .into_any_element()
    }

    /// Both docks are plain sidebars, flush with the window edges.
    fn render_dock(
        &self,
        side: DockSide,
        corners: gpui::Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dock = self.docks.dock(side);
        if !dock.is_shown() {
            return None;
        }
        let active = dock.active?;
        let colors = cx.theme().colors.clone();
        let pinned = Settings::get(cx).pin_panel_sizes;
        let content = match active {
            PanelKind::Sessions => self.render_sessions_panel(cx),
            PanelKind::Files => AnyView::from(self.files_panel.clone())
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            PanelKind::Diff => AnyView::from(self.diff_panel.clone())
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
        };
        let body = v_flex()
            .size_full()
            .child(self.render_dock_header(side, cx))
            .child(v_flex().flex_1().min_h(px(0.)).child(content));
        let handle = div()
            .id(match side {
                DockSide::Left => "left-dock-resize",
                DockSide::Right => "right-dock-resize",
            })
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(5.))
            .map(|this| match side {
                DockSide::Left => this.right_0(),
                DockSide::Right => this.left_0(),
            })
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.resizing_dock = Some(side);
                    cx.stop_propagation();
                }),
            );
        Some(
            div()
                .relative()
                .flex_none()
                .w(px(dock.width))
                .h_full()
                .bg(colors.panel_background)
                .map(|this| match side {
                    DockSide::Left => this.rounded_bl(corners.bottom_left),
                    DockSide::Right => this.rounded_br(corners.bottom_right),
                })
                .border_color(colors.border_variant)
                .map(|this| match side {
                    DockSide::Left => this.border_r_1(),
                    DockSide::Right => this.border_l_1(),
                })
                .child(body)
                .when(!pinned, |this| this.child(handle))
                .into_any_element(),
        )
    }

    /// Tabs for the open sessions only, in sidebar order. Hidden while no
    /// session is open.
    fn render_tab_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = cx.theme().colors.clone();
        let tabs: Vec<AnyElement> = self
            .tab_chats()
            .into_iter()
            .enumerate()
            .map(|(index, (name, view))| self.render_tab(index + 1, &name, view, cx))
            .collect();
        if tabs.is_empty() {
            return None;
        }
        let close_all = (tabs.len() > 1).then(|| {
            div()
                .flex_none()
                .h_full()
                .px(px(4.))
                .flex()
                .items_center()
                .border_r_1()
                .border_b_1()
                .border_color(colors.border_variant)
                .child(
                    IconButton::new("close-all-tabs", IconName::CloseAll)
                        .size(ButtonSize::Compact)
                        .icon_size(IconSize::Small)
                        .tooltip(Tooltip::text("Close all sessions"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_close_all(window, cx);
                        })),
                )
        });
        Some(
            h_flex()
                .id("session-tabs")
                .flex_none()
                .w_full()
                .h(ui_px(cx, TAB_BAR_HEIGHT))
                .bg(colors.panel_background)
                .overflow_x_scroll()
                .children(close_all)
                .children(tabs)
                // Fills the rest of the strip and carries its bottom border.
                // Dropping a tab here moves it to the end.
                .child(
                    div()
                        .id("session-tabs-end")
                        .on_drop(cx.listener(|this, dragged: &DraggedTab, _, cx| {
                            this.move_tab(dragged.id, usize::MAX, cx);
                        }))
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .border_b_1()
                        .border_color(colors.border_variant),
                )
                .into_any_element(),
        )
    }

    /// Open sessions in tab order, with their project names.
    fn tab_chats(&self) -> Vec<(SharedString, Entity<ChatView>)> {
        let mut chats: Vec<_> = self
            .workspaces
            .iter()
            .flat_map(|entry| {
                entry
                    .chats
                    .iter()
                    .map(|chat| (entry.name.clone(), chat.view.clone()))
            })
            .collect();
        // Stable: sessions never dragged keep sidebar order at the end.
        chats.sort_by_key(|(_, view)| {
            self.tab_order
                .iter()
                .position(|id| *id == view.entity_id())
                .unwrap_or(usize::MAX)
        });
        chats
    }

    /// Moves a tab to `target`'s place (`usize::MAX`: the end).
    fn move_tab(&mut self, id: gpui::EntityId, target: usize, cx: &mut Context<Self>) {
        let mut order: Vec<_> = self
            .tab_chats()
            .iter()
            .map(|(_, view)| view.entity_id())
            .collect();
        let Some(from) = order.iter().position(|tab| *tab == id) else {
            return;
        };
        let target = target.min(order.len() - 1);
        if from == target {
            return;
        }
        let tab = order.remove(from);
        order.insert(target, tab);
        self.tab_order = order;
        cx.notify();
    }

    fn render_tab(
        &self,
        number: usize,
        workspace_name: &SharedString,
        view: Entity<ChatView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let is_active = self.settings_page.is_none() && self.active_chat.as_ref() == Some(&view);
        let chat = view.read(cx);
        let title = chat.title();
        let marker = match chat.status() {
            ChatStatus::Busy => Spinner::new()
                .size(IconSize::XSmall)
                .color(Color::Accent)
                .into_any_element(),
            ChatStatus::Stopped => Indicator::dot(Color::Error).into_any_element(),
            ChatStatus::Ready => Icon::new(IconName::Message)
                .size(IconSize::XSmall)
                .color(Color::Muted)
                .into_any_element(),
        };
        let id = view.entity_id();
        let group: SharedString = format!("session-tab:{id}").into();
        let tooltip = format!("{workspace_name} › {title}");
        let index = number - 1;
        let dragged = DraggedTab {
            id,
            title: title.clone().into(),
            index,
        };
        let drop_target = colors.text_accent.opacity(0.12);
        // While ⌘ is held, the shortcut takes the close button's place.
        let end = if self.command_held && number <= 9 {
            KeyHint::new(format!("⌘{number}")).into_any_element()
        } else {
            div()
                .flex_none()
                .when(!is_active, |this| {
                    this.opacity(0.)
                        .group_hover(group.clone(), |style| style.opacity(1.))
                })
                .child(
                    IconButton::new(ElementId::from(("session-tab-close", id)), IconName::Close)
                        .size(ButtonSize::Compact)
                        .icon_size(IconSize::XSmall)
                        .tooltip(Tooltip::with_optional_keys(
                            "Close session",
                            is_active.then(|| "⌘W".into()),
                        ))
                        .on_click(cx.listener({
                            let view = view.clone();
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.confirm_close(view.clone(), window, cx);
                            }
                        })),
                )
                .into_any_element()
        };
        h_flex()
            .id(ElementId::from(("session-tab", id)))
            .group(group.clone())
            .flex_none()
            .max_w(px(220.))
            .h_full()
            .pl(px(10.))
            .pr(px(4.))
            .gap(px(6.))
            .border_r_1()
            .border_color(colors.border_variant)
            .cursor_pointer()
            .map(|this| {
                if is_active {
                    this.bg(colors.editor_background)
                } else {
                    this.border_b_1()
                        .hover(|style| style.bg(colors.ghost_element_hover))
                }
            })
            .tooltip(Tooltip::text(tooltip))
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .drag_over::<DraggedTab>(move |style, dragged, _, _| {
                if dragged.index == index {
                    style
                } else {
                    style.bg(drop_target)
                }
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                this.move_tab(dragged.id, index, cx);
            }))
            .on_click(cx.listener({
                let view = view.clone();
                move |this, _, _, cx| this.activate(view.clone(), cx)
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener({
                    let view = view.clone();
                    move |this, _, window, cx| this.confirm_close(view.clone(), window, cx)
                }),
            )
            .child(div().flex_none().child(marker))
            .child(
                div().min_w(px(0.)).child(
                    Label::new(title)
                        .size(LabelSize::Small)
                        .color(if is_active {
                            Color::Default
                        } else {
                            Color::Muted
                        })
                        .truncate(),
                ),
            )
            .child(end)
            .into_any_element()
    }

    /// A dock with one panel shows its title; with several, a tab per panel.
    /// Right-click a tab or the title to move the panel.
    fn render_dock_header(&self, side: DockSide, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let dock = self.docks.dock(side);
        let active = dock.active;
        let tabbed = dock.panels.len() > 1;
        let title = if tabbed {
            h_flex()
                .gap(px(2.))
                .children(dock.panels.iter().map(|&kind| {
                    let selected = active == Some(kind);
                    let color = if selected {
                        Color::Default
                    } else {
                        Color::Muted
                    };
                    h_flex()
                        .id(ElementId::Name(format!("dock-tab:{kind:?}").into()))
                        .flex_none()
                        .h(ui_px(cx, 24.))
                        .px(px(6.))
                        .gap(px(5.))
                        .cursor_pointer()
                        .when(selected, |this| this.bg(colors.ghost_element_selected))
                        .hover(|style| style.bg(colors.ghost_element_hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.show_panel(kind, cx)))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_panel_menu(kind, event.position, cx);
                            }),
                        )
                        .child(Icon::new(kind.icon()).size(IconSize::Small).color(color))
                        .child(
                            Label::new(kind.title())
                                .size(LabelSize::Small)
                                .weight(FontWeight::MEDIUM)
                                .color(color),
                        )
                }))
                .into_any_element()
        } else {
            Label::new(active.map(PanelKind::title).unwrap_or_default())
                .size(LabelSize::Small)
                .color(Color::Muted)
                .weight(FontWeight::MEDIUM)
                .into_any_element()
        };
        let actions = (active == Some(PanelKind::Sessions)).then(|| {
            IconButton::new("add-workspace", IconName::Plus)
                .tooltip(Tooltip::with_keys("Add project", "⌘O"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.prompt_add_workspace(&AddWorkspace, window, cx)
                }))
        });
        h_flex()
            .id(match side {
                DockSide::Left => "left-dock-header",
                DockSide::Right => "right-dock-header",
            })
            .flex_none()
            .h(ui_px(cx, 40.))
            .pl(px(if tabbed { 8. } else { 12. }))
            .pr(px(8.))
            .gap(px(4.))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if let Some(kind) = active {
                        this.open_panel_menu(kind, event.position, cx);
                    }
                }),
            )
            .child(div().flex_1().min_w(px(0.)).flex().child(title))
            .children(actions)
            .into_any_element()
    }

    fn open_panel_menu(
        &mut self,
        kind: PanelKind,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.panel_menu = Some(PanelMenu { kind, position });
        cx.notify();
    }

    fn render_panel_menu(&self, menu: &PanelMenu, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let kind = menu.kind;
        let target = self.docks.side_of(kind).other();
        let item = |id: &'static str, icon: IconName, label: &'static str| {
            h_flex()
                .id(id)
                .h(ui_px(cx, 28.))
                .px(px(8.))
                .gap(px(8.))
                .cursor_pointer()
                .hover(|style| style.bg(colors.element_hover))
                .child(Icon::new(icon).size(IconSize::XSmall).color(Color::Default))
                .child(Label::new(label).size(LabelSize::Small))
        };
        let move_item = match target {
            DockSide::Left => item("menu-move-panel", IconName::PanelLeft, "Move to the left"),
            DockSide::Right => item("menu-move-panel", IconName::PanelRight, "Move to the right"),
        }
        .on_click(cx.listener(move |this, _, _, cx| {
            this.panel_menu = None;
            this.move_panel(kind, target, cx);
        }));
        let hide = item("menu-hide-panel", IconName::Close, "Hide panel").on_click(cx.listener(
            move |this, _, _, cx| {
                this.panel_menu = None;
                let side = this.docks.side_of(kind);
                this.set_dock_open(side, false, cx);
            },
        ));
        deferred(
            anchored().position(menu.position).child(
                v_flex()
                    .id("panel-menu")
                    .w(px(180.))
                    .p(px(4.))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.elevated_surface_background)
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.panel_menu = None;
                        cx.notify();
                    }))
                    .child(move_item)
                    .child(hide),
            ),
        )
        .with_priority(1)
        .into_any_element()
    }

    fn move_panel(&mut self, kind: PanelKind, to: DockSide, cx: &mut Context<Self>) {
        self.docks.move_panel(kind, to);
        self.save(cx);
        self.refresh_visible_panels(cx);
        cx.notify();
    }

    fn set_dock_open(&mut self, side: DockSide, open: bool, cx: &mut Context<Self>) {
        let dock = self.docks.dock_mut(side);
        if dock.panels.is_empty() || dock.open == open {
            return;
        }
        dock.open = open;
        if open {
            self.refresh_visible_panels(cx);
        } else {
            // The keyboard may have been inside the closed panel.
            self.focus_active_chat = true;
        }
        self.save(cx);
        cx.notify();
    }

    fn toggle_left_dock(&mut self, _: &ToggleLeftDock, _: &mut Window, cx: &mut Context<Self>) {
        let open = !self.docks.left.open;
        self.set_dock_open(DockSide::Left, open, cx);
    }

    fn toggle_right_dock(&mut self, _: &ToggleRightDock, _: &mut Window, cx: &mut Context<Self>) {
        let open = !self.docks.right.open;
        self.set_dock_open(DockSide::Right, open, cx);
    }

    /// Shows the panel, or hides its dock when the panel is already showing.
    fn toggle_panel(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        if self.docks.is_visible(kind) {
            let side = self.docks.side_of(kind);
            self.set_dock_open(side, false, cx);
        } else {
            self.show_panel(kind, cx);
        }
    }

    fn toggle_files(&mut self, _: &ToggleFiles, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel(PanelKind::Files, cx);
    }

    fn toggle_changes(&mut self, _: &ToggleChanges, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel(PanelKind::Diff, cx);
    }

    fn show_panel(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        self.docks.show(kind);
        self.save(cx);
        match kind {
            PanelKind::Files => self.refresh_files(cx),
            PanelKind::Diff => self.refresh_diff(cx),
            PanelKind::Sessions => {}
        }
        cx.notify();
    }

    /// Follows the selected project; reads the disk only while visible.
    fn refresh_files(&mut self, cx: &mut Context<Self>) {
        let workspace = self.selected_project.clone();
        let visible = self.docks.is_visible(PanelKind::Files);
        self.files_panel.update(cx, |panel, cx| {
            panel.set_workspace(workspace, cx);
            if visible {
                panel.refresh(cx);
            }
        });
    }

    /// Follows the selected project; reads git only while visible.
    fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        let workspace = self.selected_project.clone();
        let visible = self.docks.is_visible(PanelKind::Diff);
        self.diff_panel.update(cx, |panel, cx| {
            panel.set_workspace(workspace, cx);
            if visible {
                panel.refresh(cx);
            }
        });
    }

    fn refresh_visible_panels(&mut self, cx: &mut Context<Self>) {
        self.watch_selected_project(cx);
        self.refresh_files(cx);
        self.refresh_diff(cx);
    }

    /// Keeps the watcher on the selected project.
    fn watch_selected_project(&mut self, cx: &mut Context<Self>) {
        let workspace = self.selected_project.clone();
        let watched = self.project_watcher.as_ref().map(ProjectWatcher::root);
        if watched == workspace.as_deref() {
            return;
        }
        self.project_watcher = workspace.and_then(|workspace| {
            ProjectWatcher::new(
                workspace.clone(),
                |this: &mut Self, cx| this.refresh_visible_panels(cx),
                cx,
            )
            .inspect_err(|error| {
                eprintln!("pi-gpui: cannot watch {}: {error}", workspace.display());
            })
            .ok()
        });
    }

    fn render_workspace(
        &self,
        index: usize,
        entry: &WorkspaceEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = entry.path.clone();
        // Keyed by path, not position, so hover and tooltip state follow a
        // project when it is dragged to another place.
        let workspace_id =
            |kind: &str| ElementId::Name(format!("{kind}:{}", entry.path.display()).into());
        let running = entry.has_running_chat(cx);
        let status: Option<AnyElement> = if entry.refreshing {
            Some(Spinner::new().size(IconSize::XSmall).into_any_element())
        } else if running {
            Some(Indicator::dot(Color::Accent).into_any_element())
        } else {
            None
        };
        let (chevron, folder) = if entry.expanded {
            (IconName::ChevronDown, IconName::FolderOpen)
        } else {
            (IconName::ChevronRight, IconName::Folder)
        };

        let favorite = entry.favorite;
        let row_actions = h_flex()
            .gap(px(2.))
            .child(
                IconButton::new(
                    ("favorite-workspace", index),
                    if favorite {
                        IconName::StarFilled
                    } else {
                        IconName::Star
                    },
                )
                .size(ButtonSize::Compact)
                .icon_size(IconSize::XSmall)
                .tooltip(Tooltip::text(if favorite {
                    "Remove from favorites"
                } else {
                    "Add to favorites"
                }))
                .on_click(cx.listener({
                    let path = path.clone();
                    move |this, _, _, cx| this.toggle_favorite(&path, cx)
                })),
            )
            .child(
                IconButton::new(("new-chat", index), IconName::Plus)
                    .size(ButtonSize::Compact)
                    .icon_size(IconSize::XSmall)
                    .tooltip(Tooltip::with_keys("New session", "⌘N"))
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| this.start_chat(&path, None, cx)
                    })),
            )
            .child(
                IconButton::new(("remove-workspace", index), IconName::Close)
                    .size(ButtonSize::Compact)
                    .icon_size(IconSize::XSmall)
                    .disabled(running)
                    .tooltip(Tooltip::text(if running {
                        "Work is running: stop it first"
                    } else {
                        "Remove from list"
                    }))
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| this.remove_workspace(&path, cx)
                    })),
            );

        let header = ListItem::new(workspace_id("workspace"))
            .toggle_state(self.selected_project.as_deref() == Some(path.as_path()))
            .start_slot(
                h_flex()
                    .id(workspace_id("expand"))
                    .gap(px(4.))
                    .cursor_pointer()
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_workspace(&path, cx);
                        }
                    }))
                    .child(
                        Icon::new(chevron)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(Icon::new(folder).size(IconSize::Small).color(Color::Muted)),
            )
            .child(
                Label::new(entry.name.clone())
                    .size(LabelSize::Small)
                    .weight(FontWeight::MEDIUM)
                    .truncate(),
            )
            .when_some(status, |this, status| this.end_slot(status))
            .end_hover_slot(row_actions)
            .tooltip(Tooltip::text(path.display().to_string()))
            .on_click(cx.listener({
                let path = path.clone();
                move |this, _, _, cx| this.select_project(&path, cx)
            }));

        let mut rows = Vec::new();
        if entry.expanded {
            let all = self.session_rows(entry, cx);
            let hidden_count = all.iter().filter(|row| row.hidden).count();
            let show_hidden = self.show_hidden.contains(&entry.path);
            for row in all {
                if row.hidden && !show_hidden {
                    continue;
                }
                rows.push(self.render_session_row(row, cx));
            }
            if hidden_count > 0 {
                let label = if show_hidden {
                    "Hide hidden sessions".to_string()
                } else if hidden_count == 1 {
                    "1 hidden session".to_string()
                } else {
                    format!("{hidden_count} hidden sessions")
                };
                rows.push(
                    ListItem::new(("show-hidden", index))
                        .indent_level(1)
                        .start_slot(
                            div().w(px(12.)).flex().justify_center().child(
                                Icon::new(if show_hidden {
                                    IconName::Eye
                                } else {
                                    IconName::EyeOff
                                })
                                .size(IconSize::XSmall)
                                .color(Color::Placeholder),
                            ),
                        )
                        .child(
                            Label::new(label)
                                .size(LabelSize::XSmall)
                                .color(Color::Placeholder),
                        )
                        .on_click(cx.listener({
                            let path = path.clone();
                            move |this, _, _, cx| {
                                if !this.show_hidden.remove(&path) {
                                    this.show_hidden.insert(path.clone());
                                }
                                cx.notify();
                            }
                        }))
                        .into_any_element(),
                );
            }
            if rows.is_empty() {
                let placeholder = match entry.sessions_state {
                    SessionsState::Loaded => h_flex().child(
                        Label::new("No sessions yet")
                            .size(LabelSize::Small)
                            .color(Color::Placeholder),
                    ),
                    SessionsState::Loading | SessionsState::NotLoaded => h_flex()
                        .gap(px(6.))
                        .child(Spinner::new().size(IconSize::XSmall))
                        .child(LoadingLabel::new("Loading sessions…").size(LabelSize::Small)),
                };
                rows.push(
                    div()
                        .id(("sessions-placeholder", index))
                        .h(ui_px(cx, 26.))
                        .pl(px(26.))
                        .flex()
                        .items_center()
                        .child(placeholder)
                        .into_any_element(),
                );
            }
        }

        let dragged = DraggedWorkspace {
            path: path.clone(),
            name: entry.name.clone(),
            index,
            favorite,
        };
        let header = div()
            .id(workspace_id("workspace-drag"))
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .child(header);

        let drop_target = cx.theme().colors.text_accent.opacity(0.12);
        v_flex()
            .id(workspace_id("workspace-block"))
            .mb(px(2.))
            .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                if dragged.index == index || dragged.favorite != favorite {
                    style
                } else {
                    style.bg(drop_target)
                }
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedWorkspace, _, cx| {
                this.move_workspace(&dragged.path, index, cx);
            }))
            .child(header)
            .children(rows)
            .into_any_element()
    }

    /// Session rows of a workspace in sidebar order: open chats that are not
    /// in the listing yet (new sessions), then the listing. A fork nests under
    /// its parent even before pi writes the fork file to disk.
    fn session_rows(&self, entry: &WorkspaceEntry, cx: &App) -> Vec<SessionRow> {
        let mut rows = Vec::new();
        let mut pending_forks: Vec<(PathBuf, SessionRow)> = Vec::new();
        for chat in &entry.chats {
            let view = chat.view.read(cx);
            let listed = view
                .session_file()
                .is_some_and(|file| entry.sessions.iter().any(|summary| summary.path == file));
            if listed {
                continue;
            }
            let row = SessionRow {
                id: ElementId::from(("open-chat", chat.view.entity_id())),
                title: view.title(),
                open_chat: Some(chat.view.clone()),
                workspace: entry.path.clone(),
                file: view.session_file().map(Path::to_path_buf),
                age: None,
                hidden: false,
                depth: 0,
            };
            match view.fork_parent() {
                Some(parent) if entry.sessions.iter().any(|summary| summary.path == parent) => {
                    pending_forks.push((parent.to_path_buf(), row));
                }
                _ => rows.push(row),
            }
        }
        for (summary, depth) in fork_tree(&entry.sessions) {
            let open = entry
                .chats
                .iter()
                .find(|chat| chat.view.read(cx).session_file() == Some(summary.path.as_path()))
                .map(|chat| chat.view.clone());
            let title = open
                .as_ref()
                .map_or_else(|| summary.title.clone(), |view| view.read(cx).title());
            let is_active = open.is_some() && open == self.active_chat;
            rows.push(SessionRow {
                id: ElementId::Path(summary.path.as_path().into()),
                title,
                open_chat: open,
                workspace: entry.path.clone(),
                file: Some(summary.path.clone()),
                age: Some(sessions::relative_age(summary.modified)),
                // The session being worked on stays visible even if hidden.
                hidden: self.hidden_sessions.contains(&summary.path) && !is_active,
                depth,
            });
            place_forks(&mut rows, &mut pending_forks, &summary.path, depth);
        }
        rows.extend(pending_forks.into_iter().map(|(_, row)| row));
        rows
    }

    /// ⌘1…⌘9: switches to the n-th open session tab.
    fn select_session(&mut self, action: &SelectSession, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, view)) = self
            .tab_chats()
            .into_iter()
            .nth(action.index.saturating_sub(1))
        {
            self.activate(view, cx);
        }
    }

    fn render_session_row(&self, row: SessionRow, cx: &mut Context<Self>) -> AnyElement {
        let is_active = row
            .open_chat
            .as_ref()
            .is_some_and(|view| self.active_chat.as_ref() == Some(view));
        let is_running = row
            .open_chat
            .as_ref()
            .is_some_and(|view| view.read(cx).is_running());
        let is_busy = row.file.as_ref().is_some_and(|file| {
            self.opening_session.as_ref() == Some(file) || self.renaming_sessions.contains(file)
        });

        let marker = if is_running || is_busy {
            Spinner::new()
                .size(IconSize::XSmall)
                .color(if is_running {
                    Color::Accent
                } else {
                    Color::Muted
                })
                .into_any_element()
        } else if row.open_chat.is_some() {
            Indicator::dot(Color::Muted).into_any_element()
        } else {
            div().into_any_element()
        };

        let renaming = self
            .renaming
            .as_ref()
            .filter(|renaming| renaming.matches(&row))
            .map(|renaming| renaming.input.clone());

        let on_click = {
            let workspace = row.workspace.clone();
            let open_chat = row.open_chat.clone();
            let file = row.file.clone();
            cx.listener(
                move |this, _: &ClickEvent, _, cx| match (&open_chat, &file) {
                    (Some(view), _) => this.activate(view.clone(), cx),
                    (None, Some(file)) => this.open_session(&workspace, file.clone(), cx),
                    (None, None) => {}
                },
            )
        };

        let title: AnyElement =
            match renaming {
                Some(input) => div()
                    .flex_1()
                    .key_context(RENAME_CONTEXT)
                    .on_action(
                        cx.listener(|this, _: &crate::chat::Submit, _, cx| this.commit_rename(cx)),
                    )
                    .on_action(cx.listener(|this, _: &CancelRename, window, cx| {
                        this.cancel_rename(window, cx)
                    }))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.commit_rename(cx)))
                    .child(input)
                    .into_any_element(),
                None => Label::new(row.title.clone())
                    .size(LabelSize::Small)
                    .color(if is_active {
                        Color::Default
                    } else if row.hidden {
                        Color::Placeholder
                    } else {
                        Color::Muted
                    })
                    .truncate()
                    .into_any_element(),
            };

        let menu_button = IconButton::new(
            ElementId::Name(format!("session-menu:{}", row.id).into()),
            IconName::Ellipsis,
        )
        .size(ButtonSize::Compact)
        .icon_size(IconSize::XSmall)
        .tooltip(Tooltip::text("More"))
        .on_click(cx.listener({
            let row = row.clone();
            move |this, _, window, cx| {
                this.session_menu = Some(SessionMenu {
                    row: row.clone(),
                    position: window.mouse_position(),
                });
                cx.notify();
            }
        }));
        let hide_button = row.file.clone().map(|file| {
            let hidden = self.hidden_sessions.contains(&file);
            IconButton::new(
                ElementId::Name(format!("session-hide:{}", row.id).into()),
                if hidden {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                },
            )
            .size(ButtonSize::Compact)
            .icon_size(IconSize::XSmall)
            .tooltip(Tooltip::text(if hidden { "Show" } else { "Hide" }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_hidden(file.clone(), cx);
            }))
        });
        let close_button = row.open_chat.clone().map(|view| {
            IconButton::new(
                ElementId::Name(format!("session-close:{}", row.id).into()),
                IconName::Close,
            )
            .size(ButtonSize::Compact)
            .icon_size(IconSize::XSmall)
            .tooltip(Tooltip::with_optional_keys(
                "Close session",
                is_active.then(|| "⌘W".into()),
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.confirm_close(view.clone(), window, cx);
            }))
        });
        // ⌘ held: one click moves the session to the Trash, no question asked.
        let quick_delete = (self.command_held && row.file.is_some() && !is_running).then(|| {
            let row = row.clone();
            IconButton::new(
                ElementId::Name(format!("session-delete:{}", row.id).into()),
                IconName::Trash,
            )
            .size(ButtonSize::Compact)
            .icon_size(IconSize::XSmall)
            .icon_color(Color::Error)
            .tooltip(Tooltip::text("Move to Trash"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.delete_session(row.clone(), cx);
            }))
        });
        let hover_buttons = match quick_delete {
            Some(delete) => h_flex().child(delete),
            None => h_flex()
                .gap(px(2.))
                .children(hide_button)
                .child(menu_button)
                .children(close_button),
        };

        // A fork is offset by about two characters per nesting level.
        let title = if row.depth > 0 {
            div()
                .flex_1()
                .min_w(px(0.))
                .pl(LabelSize::Small.pixels(cx) * row.depth as f32)
                .child(title)
                .into_any_element()
        } else {
            title
        };
        let item = ListItem::new(row.id.clone())
            .indent_level(1)
            .toggle_state(is_active)
            .start_slot(div().w(px(12.)).flex().justify_center().child(marker))
            .child(title)
            .on_click(on_click);
        item.when_some(row.age.clone(), |item, age| {
            item.end_slot(
                Label::new(age)
                    .size(LabelSize::XSmall)
                    .color(Color::Placeholder),
            )
        })
        .end_hover_slot(hover_buttons)
        .into_any_element()
    }

    fn render_session_menu(&self, menu: &SessionMenu, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let row = menu.row.clone();
        let running = row
            .open_chat
            .as_ref()
            .is_some_and(|view| view.read(cx).is_running());
        let hidden = row
            .file
            .as_ref()
            .is_some_and(|file| self.hidden_sessions.contains(file));
        let item =
            |id: &'static str, icon: IconName, label: &'static str, color: Color, enabled: bool| {
                h_flex()
                    .id(id)
                    .h(ui_px(cx, 28.))
                    .px(px(8.))
                    .gap(px(8.))
                    .when(enabled, |this| {
                        this.cursor_pointer()
                            .hover(|style| style.bg(colors.element_hover))
                    })
                    .when(!enabled, |this| this.opacity(0.45))
                    .child(Icon::new(icon).size(IconSize::XSmall).color(color))
                    .child(Label::new(label).size(LabelSize::Small).color(color))
            };

        let rename = item(
            "menu-rename",
            IconName::Pencil,
            "Rename",
            Color::Default,
            true,
        )
        .on_click(cx.listener({
            let row = row.clone();
            move |this, _, window, cx| {
                this.session_menu = None;
                this.start_rename(row.clone(), window, cx);
            }
        }));
        let has_file = row.file.is_some();
        let hide = item(
            "menu-hide",
            if hidden {
                IconName::Eye
            } else {
                IconName::EyeOff
            },
            if hidden {
                "Show session"
            } else {
                "Hide session"
            },
            Color::Default,
            has_file,
        )
        .on_click(cx.listener({
            let file = row.file.clone();
            move |this, _, _, cx| {
                this.session_menu = None;
                if let Some(file) = &file {
                    this.toggle_hidden(file.clone(), cx);
                }
            }
        }));
        let close = row.open_chat.clone().map(|view| {
            item(
                "menu-close",
                IconName::Close,
                "Close session",
                Color::Default,
                true,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.session_menu = None;
                this.confirm_close(view.clone(), window, cx);
            }))
        });
        let delete = item(
            "menu-delete",
            IconName::Trash,
            "Delete…",
            Color::Error,
            has_file && !running,
        )
        .on_click(cx.listener({
            let row = row.clone();
            move |this, _, window, cx| {
                this.session_menu = None;
                this.confirm_delete(row.clone(), running, window, cx);
            }
        }));

        deferred(
            anchored().position(menu.position).child(
                v_flex()
                    .id("session-menu")
                    .w(px(190.))
                    .p(px(4.))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.elevated_surface_background)
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.session_menu = None;
                        cx.notify();
                    }))
                    .child(rename)
                    .child(hide)
                    .children(close)
                    .child(div().my(px(4.)).h(px(1.)).bg(colors.border_variant))
                    .child(delete),
            ),
        )
        .with_priority(1)
        .into_any_element()
    }

    fn start_rename(&mut self, row: SessionRow, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut input = TextInput::single_line("Session name", cx);
            input.set_text(row.title.clone(), cx);
            input
        });
        window.focus(&input.read(cx).focus_handle(cx));
        input.update(cx, |input, cx| input.select_all_text(cx));
        self.renaming = Some(Renaming { row, input });
        cx.notify();
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            self.focus_active_chat = true;
            window.refresh();
            cx.notify();
        }
    }

    /// Applies the name through pi: the open chat's process, or a short-lived
    /// pi process for a session that is not open.
    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        self.focus_active_chat = true;
        cx.notify();
        let name = renaming.input.read(cx).text().trim().to_string();
        let row = renaming.row;
        if name.is_empty() || name == row.title {
            return;
        }
        if let Some(view) = &row.open_chat {
            view.update(cx, |chat, _| chat.rename(&name));
            return;
        }
        let Some(file) = row.file.clone() else {
            return;
        };
        let InstallationState::Ready(installation) = &self.installation else {
            self.notice = Some((
                "pi is not ready yet; try again in a moment.".to_string(),
                Color::Warning,
            ));
            return;
        };
        let installation = installation.clone();
        self.renaming_sessions.insert(file.clone());
        let workspace = row.workspace.clone();
        let task = cx.background_spawn({
            let file = file.clone();
            let workspace = workspace.clone();
            async move {
                if let Some(holder) = sessions::foreign_lease_holder(&file) {
                    return Err(format!(
                        "This session is open in {holder}. Rename it there or close it first."
                    ));
                }
                pi::rename_session(installation, workspace, file, name).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.renaming_sessions.remove(&file);
                if let Err(error) = result {
                    this.notice = Some((
                        format!("Could not rename the session: {error}"),
                        Color::Warning,
                    ));
                }
                this.load_sessions(&workspace, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle_hidden(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        if !self.hidden_sessions.remove(&file) {
            self.hidden_sessions.insert(file);
        }
        self.save(cx);
        cx.notify();
    }

    /// ⌘W: closes the session on screen.
    fn close_active_chat(&mut self, _: &CloseChat, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.active_chat.clone() {
            self.confirm_close(view, window, cx);
        }
    }

    /// Closes every open session, asking first while pi is working in any.
    fn confirm_close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chats = self.open_chats();
        let running = chats
            .iter()
            .filter(|chat| chat.read(cx).is_running())
            .count();
        if running == 0 {
            for chat in &chats {
                self.close_chat(chat, cx);
            }
            return;
        }
        let question = match running {
            1 => "pi is working in a session. Close all anyway?".to_string(),
            count => format!("pi is working in {count} sessions. Close all anyway?"),
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &question,
            Some("Closing stops the runs. The sessions themselves are kept."),
            &["Close All", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| {
                for chat in &chats {
                    this.close_chat(chat, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Closes an open session, asking first while pi is working in it.
    fn confirm_close(
        &mut self,
        view: Entity<ChatView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !view.read(cx).is_running() {
            self.close_chat(&view, cx);
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Close \"{}\"?", sessions::one_line(&view.read(cx).title(), 60)),
            Some("pi is still working in this session. Closing it stops the run. The session itself is kept."),
            &["Close", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| this.close_chat(&view, cx)).ok();
        })
        .detach();
    }

    /// Stops the session's pi (dropping the chat closes its stdin) and keeps
    /// the session file, so it can be opened again from the sidebar.
    fn close_chat(&mut self, view: &Entity<ChatView>, cx: &mut Context<Self>) {
        let Some(index) = self
            .workspaces
            .iter()
            .position(|entry| entry.chats.iter().any(|chat| &chat.view == view))
        else {
            return;
        };
        let entry = &mut self.workspaces[index];
        let position = entry.chats.iter().position(|chat| &chat.view == view);
        entry.chats.retain(|chat| &chat.view != view);
        let workspace = entry.path.clone();
        if self.active_chat.as_ref() == Some(view) {
            // The neighbour in the same project takes its place, if any.
            let next = position.and_then(|position| {
                let chats = &self.workspaces[index].chats;
                chats
                    .get(position)
                    .or_else(|| chats.last())
                    .map(|chat| chat.view.clone())
            });
            match next {
                Some(next) => self.activate(next, cx),
                None => {
                    self.active_chat = None;
                    self.focus_active_chat = true;
                }
            }
        }
        // A session started here may have just been written; list it.
        self.load_sessions(&workspace, cx);
        cx.notify();
    }

    fn confirm_delete(
        &mut self,
        row: SessionRow,
        running: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if running || row.file.is_none() {
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Delete \"{}\"?", sessions::one_line(&row.title, 60)),
            Some("The session file moves to the Trash, so it can still be restored from there."),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| this.delete_session(row, cx))
                .ok();
        })
        .detach();
    }

    fn delete_session(&mut self, row: SessionRow, cx: &mut Context<Self>) {
        let Some(file) = row.file.clone() else {
            return;
        };
        if let Some(holder) = sessions::foreign_lease_holder(&file) {
            self.notice = Some((
                format!("This session is open in {holder}. Close it there first."),
                Color::Warning,
            ));
            cx.notify();
            return;
        }
        // Close our pi process for it first (dropping the chat closes stdin).
        if let Some(view) = &row.open_chat {
            if self.active_chat.as_ref() == Some(view) {
                self.active_chat = None;
            }
            if let Some(entry) = self.entry_mut(&row.workspace) {
                entry.chats.retain(|chat| &chat.view != view);
            }
        }
        match platform::move_to_trash(&file) {
            Ok(()) => {
                self.hidden_sessions.remove(&file);
                self.save(cx);
            }
            Err(error) => {
                self.notice = Some((
                    format!("Could not delete the session: {error}"),
                    Color::Warning,
                ));
            }
        }
        self.load_sessions(&row.workspace, cx);
        cx.notify();
    }

    fn render_installation_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        let footer = v_flex()
            .flex_none()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(colors.border_variant);
        match &self.installation {
            InstallationState::Checking => footer.child(
                h_flex()
                    .gap(px(6.))
                    .child(Spinner::new().size(IconSize::XSmall))
                    .child(LoadingLabel::new("Checking pi…").size(LabelSize::Small)),
            ),
            InstallationState::Ready(installation) => {
                let buttons = self.render_update_buttons(cx);
                footer.children(self.render_mcp_status(cx)).child(
                    h_flex()
                        .gap(px(6.))
                        .child(self.render_pi_version(installation))
                        .child(div().flex_1())
                        .children(buttons)
                        .child(self.render_session_count(cx)),
                )
            }
            InstallationState::Failed(error) => {
                let label = match error {
                    pi::CheckError::NotFound => "pi not installed",
                    pi::CheckError::VersionUnreadable { .. } => "pi did not start",
                };
                footer.child(
                    h_flex().gap(px(6.)).child(Indicator::dot(Color::Error)).child(
                        div()
                            .relative()
                            .top(px(-1.))
                            .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
                    ),
                )
            }
        }
    }

    /// Shown instead of the main area while pi cannot be used: what is wrong
    /// and the exact next step, with commands ready to copy.
    fn render_pi_setup(&self, error: &pi::CheckError, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let (icon, icon_color, title, text): (IconName, Color, String, String) = match error {
            pi::CheckError::NotFound => (
                IconName::Terminal,
                Color::Muted,
                "Install pi to get started".to_string(),
                "Pi GPUI is a window for the pi coding agent. Install pi once; your models, extensions and sessions are shared with the terminal.".to_string(),
            ),
            pi::CheckError::VersionUnreadable { .. } => (
                IconName::Warning,
                Color::Error,
                "Could not start pi".to_string(),
                "pi was found, but `pi --version` did not answer.".to_string(),
            ),
        };

        let command = |id: &'static str, label: &'static str, command: String| {
            let copy = command.clone();
            v_flex()
                .gap(px(6.))
                .child(
                    Label::new(label)
                        .size(LabelSize::XSmall)
                        .color(Color::Placeholder),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .pl(px(12.))
                        .pr(px(6.))
                        .py(px(6.))
                        .border_1()
                        .border_color(colors.border_variant)
                        .bg(colors.code_block_background)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .font_family(
                                    crate::settings::Settings::get(cx)
                                        .buffer_font_family
                                        .clone(),
                                )
                                .text_size(px(12.5))
                                .text_color(colors.text)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(command),
                        )
                        .child(Button::new(id, "Copy").style(ButtonStyle::Filled).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()))
                            },
                        )),
                )
                .into_any_element()
        };
        let hint = |text: String| {
            Label::new(text)
                .size(LabelSize::Small)
                .color(Color::Placeholder)
                .into_any_element()
        };
        let check_again = Button::new("setup-check-again", "Check again")
            .icon(IconName::Refresh)
            .style(ButtonStyle::Tinted(TintColor::Accent))
            .on_click(cx.listener(|this, _, _, cx| this.check_installation(cx)));
        let auto_check = h_flex()
            .gap(px(6.))
            .child(
                Icon::new(IconName::Refresh)
                    .size(IconSize::XSmall)
                    .color(Color::Placeholder),
            )
            .child(hint(
                "Also checks again when you return to the app".to_string(),
            ));

        let mut body: Vec<AnyElement> = Vec::new();
        let mut actions = h_flex().gap(px(12.)).mt(px(8.));
        let details: Option<String>;
        match error {
            pi::CheckError::NotFound => {
                body.push(command(
                    "copy-installer",
                    "Installer",
                    "curl -fsSL https://pi.dev/install.sh | sh".to_string(),
                ));
                body.push(command(
                    "copy-npm",
                    "Or with npm (Node.js 22.19+)",
                    "npm install -g --ignore-scripts @earendil-works/pi-coding-agent".to_string(),
                ));
                actions = actions.child(check_again).child(
                    Button::new("setup-docs", "pi documentation")
                        .on_click(|_, _, cx| cx.open_url("https://pi.dev")),
                );
                details = Some(
                    "Installed somewhere unusual? Set PI_EXECUTABLE to its path and reopen the app."
                        .to_string(),
                );
            }
            pi::CheckError::VersionUnreadable {
                executable,
                details: error,
            } => {
                body.push(command("copy-error", "Error", error.clone()));
                body.push(hint(
                    "pi needs Node.js 22.19 or newer on the same PATH.".to_string(),
                ));
                actions = actions.child(check_again);
                details = Some(format!("Found {}", executable.display()));
            }
        }

        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .child(
                v_flex()
                    .w(px(520.))
                    .gap(px(14.))
                    .child(
                        div()
                            .size(px(44.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(colors.border_variant)
                            .bg(colors.elevated_surface_background)
                            .child(Icon::new(icon).size(IconSize::Medium).color(icon_color)),
                    )
                    .child(
                        v_flex()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(20.) * Settings::get(cx).ui_scale())
                                    .line_height((px(28.) * Settings::get(cx).ui_scale()).round())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(Label::new(text).color(Color::Muted)),
                    )
                    .children(body)
                    .child(actions)
                    .child(auto_check)
                    .when_some(details, |this, details| {
                        this.child(
                            div()
                                .pt(px(12.))
                                .border_t_1()
                                .border_color(colors.border_variant)
                                .child(hint(details)),
                        )
                    }),
            )
            .into_any_element()
    }

    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_page.is_some() {
            self.close_settings(cx);
            return;
        }
        self.settings_page = Some(SettingsPage {
            plugin_fields: Default::default(),
            model_menu_open: false,
        });
        self.ensure_plugin_fields(cx);
        self.load_commit_models(cx);
        window.focus(&self.focus_handle);
        cx.notify();
    }

    /// Fetches the model list once for the commit model picker; later opens
    /// reuse it. A failed load can be retried from the picker.
    fn load_commit_models(&mut self, cx: &mut Context<Self>) {
        if self.commit_models.is_some() || self.commit_models_loading {
            return;
        }
        let InstallationState::Ready(installation) = &self.installation else {
            return;
        };
        let installation = installation.clone();
        self.commit_models_loading = true;
        self.commit_models_error = None;
        cx.spawn(async move |this, cx| {
            let result = pi::available_models(installation).await;
            this.update(cx, |this, cx| {
                this.commit_models_loading = false;
                match result {
                    Ok(models) => this.commit_models = Some(models),
                    Err(error) => this.commit_models_error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A text field for every text or number plugin setting on the page.
    fn ensure_plugin_fields(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &self.settings_page else {
            return;
        };
        let settings = Settings::get(cx).clone();
        let missing: Vec<PluginSetting> = self
            .plugins
            .read(cx)
            .settings_sections()
            .into_iter()
            .flat_map(|(_, settings)| settings)
            .filter(|setting| {
                matches!(
                    setting.kind,
                    SettingKind::Text { .. } | SettingKind::Number { .. }
                ) && !page.plugin_fields.contains_key(&setting.full_key())
            })
            .collect();
        let mut fields = Vec::new();
        for setting in missing {
            let value = setting.text(&setting.value(&settings));
            let input = cx.new(|cx| {
                let placeholder = match &setting.kind {
                    SettingKind::Text { placeholder, .. } => placeholder.clone(),
                    _ => SharedString::default(),
                };
                let mut input = TextInput::single_line(placeholder, cx);
                input.set_text(value, cx);
                if matches!(setting.kind, SettingKind::Text { secret: true, .. }) {
                    input.set_masked(true, cx);
                }
                input
            });
            fields.push((setting.full_key(), input));
        }
        if let Some(page) = &mut self.settings_page {
            page.plugin_fields.extend(fields);
        }
    }

    /// Saves a plugin text or number field when it is confirmed or loses
    /// focus; a value that does not fit goes back to the saved one.
    fn commit_plugin_field(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(input) = self
            .settings_page
            .as_ref()
            .and_then(|page| page.plugin_fields.get(key))
            .cloned()
        else {
            return;
        };
        let Some(setting) = self.plugins.read(cx).setting(key).cloned() else {
            return;
        };
        let current = setting.value(Settings::get(cx));
        let text = input.read(cx).text().to_string();
        match setting.parse_text(&text) {
            Some(value) if value != current => settings::set(cx, key, value),
            Some(_) => {}
            None => {
                let saved = setting.text(&current);
                input.update(cx, |input, cx| input.set_text(saved, cx));
                self.notice = Some((
                    format!("\"{text}\" does not fit {}.", setting.title),
                    Color::Warning,
                ));
                cx.notify();
            }
        }
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_page.take().is_some() {
            self.focus_active_chat = true;
            cx.notify();
        }
    }

    /// Zed-style settings: each row explains a setting and changes it in
    /// place; the JSON file stays the source of truth.
    fn render_settings_page(&self, page: &SettingsPage, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let current = Settings::get(cx).clone();
        let file = cx.global::<settings::SettingsFile>();
        let error = file.error.clone();

        let row = |title: SharedString, description: SharedString, control: AnyElement| {
            h_flex()
                .gap(px(24.))
                .py(px(12.))
                .border_b_1()
                .border_color(colors.border_variant)
                .child(
                    v_flex()
                        .flex_1()
                        // A wide control (many themes) must not squeeze the
                        // text into a column of single letters.
                        .min_w(px(160.))
                        .gap(px(2.))
                        .child(Label::new(title))
                        .child(
                            Label::new(description)
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                )
                .child(div().min_w(px(0.)).child(control))
                .into_any_element()
        };
        let group = |title: SharedString| {
            div().pt(px(24.)).pb(px(4.)).child(
                Label::new(title)
                    .size(LabelSize::Small)
                    .color(Color::Placeholder)
                    .weight(FontWeight::MEDIUM),
            )
        };

        let theme_options = [
            (settings::THEME_SYSTEM, "System"),
            (settings::THEME_LIGHT, "Ayu Light"),
            (settings::THEME_DARK, "Ayu Dark"),
        ];
        // A segmented control, as in Zed's settings.
        let theme_control = h_flex()
            .p(px(2.))
            .gap(px(2.))
            .border_1()
            .border_color(colors.border_variant)
            .bg(colors.element_background)
            .children(theme_options.into_iter().map(|(value, label)| {
                let selected = current.theme == value;
                div()
                    .id(ElementId::Name(format!("theme-{value}").into()))
                    .h(ui_px(cx, 24.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .border_1()
                    .cursor_pointer()
                    .when(selected, |this| {
                        this.bg(colors.elevated_surface_background)
                            .border_color(colors.border)
                    })
                    .when(!selected, |this| {
                        this.border_color(gpui::transparent_black())
                            .hover(|style| style.bg(colors.ghost_element_hover))
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        settings::set(cx, "theme", json!(value));
                    }))
                    .child(Label::new(label).size(LabelSize::Small).color(if selected {
                        Color::Default
                    } else {
                        Color::Muted
                    }))
            }))
            .into_any_element();

        let user_themes = cx.global::<settings::UserThemes>();
        let theme_problems: Vec<String> = user_themes
            .theme_error
            .iter()
            .cloned()
            .chain(
                user_themes
                    .errors
                    .iter()
                    .map(|error| format!("Theme not loaded: {error}")),
            )
            .collect();
        let theme_banner = (!theme_problems.is_empty()).then(|| {
            v_flex()
                .mt(px(8.))
                .gap(px(4.))
                .px(px(12.))
                .py(px(8.))
                .bg(colors.warning_background)
                .children(theme_problems.into_iter().map(|problem| {
                    h_flex()
                        .gap(px(8.))
                        .child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::XSmall)
                                .color(Color::Warning),
                        )
                        .child(Label::new(problem).size(LabelSize::Small))
                }))
        });

        let stepper = |key: &'static str, value: f32, range: (f32, f32), cx: &mut Context<Self>| {
            let step = |delta: f32| {
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                    let next = (value + delta).clamp(range.0, range.1);
                    settings::set(cx, key, json!(next as u64));
                }
            };
            let _ = cx;
            h_flex()
                .gap(px(4.))
                .child(
                    IconButton::new(
                        ElementId::Name(format!("{key}-down").into()),
                        IconName::Dash,
                    )
                    .tooltip(Tooltip::text("Smaller"))
                    .on_click(step(-1.)),
                )
                .child(
                    div()
                        .w(px(44.))
                        .flex()
                        .justify_center()
                        .child(Label::new(format!("{} px", value as u64))),
                )
                .child(
                    IconButton::new(ElementId::Name(format!("{key}-up").into()), IconName::Plus)
                        .tooltip(Tooltip::text("Larger"))
                        .on_click(step(1.)),
                )
                .into_any_element()
        };

        // Each plugin with settings gets its own group after the app's own.
        let mut plugin_rows: Vec<AnyElement> = Vec::new();
        for (name, settings) in self.plugins.read(cx).settings_sections() {
            plugin_rows.push(group(name).into_any_element());
            for setting in settings {
                let control = self.render_plugin_setting(page, &setting, &current, cx);
                plugin_rows.push(row(
                    setting.title.clone(),
                    setting.description.clone().unwrap_or_default(),
                    control,
                ));
            }
        }

        let error_banner = error.map(|error| {
            h_flex()
                .mt(px(16.))
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .bg(colors.error_background)
                .child(Icon::new(IconName::Warning).size(IconSize::XSmall).color(Color::Error))
                .child(
                    Label::new(format!(
                        "settings.json could not be read, the previous settings stay in effect: {error}"
                    ))
                    .size(LabelSize::Small),
                )
        });

        div()
            .id("settings-page")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(720.))
                    .px(px(32.))
                    .py(px(28.))
                    .children(error_banner)
                    .child(group("Appearance".into()))
                    .child(row(
                        "Theme".into(),
                        "System follows the system light or dark mode and switches between the two Ayu themes.".into(),
                        theme_control,
                    ))
                    .children(theme_banner)
                    .child(group("Fonts".into()))
                    .child(row(
                        "Interface size".into(),
                        "Text size of the title bar, sidebar, panels and tool cards.".into(),
                        stepper(
                            "ui_font_size",
                            current.ui_font_size,
                            settings::UI_FONT_SIZE_RANGE,
                            cx,
                        ),
                    ))
                    .child(row(
                        "Message size".into(),
                        "Text size of your messages and the agent's answers.".into(),
                        stepper("agent_font_size", current.agent_font_size, (8., 32.), cx),
                    ))
                    .child(row(
                        "Code size".into(),
                        "Text size of code blocks and tool output.".into(),
                        stepper("buffer_font_size", current.buffer_font_size, (8., 32.), cx),
                    ))
                    .child(group("Commit message".into()))
                    .child(row(
                        "Model".into(),
                        "The model that writes commit messages in the Changes panel. Pi default uses pi's own model.".into(),
                        self.render_commit_model_control(&current, cx),
                    ))
                    .child(group("Panels".into()))
                    .child(row(
                        "Pin panel sizes".into(),
                        "Keep the left and right panels at their current width. They can still be opened and closed.".into(),
                        Checkbox::new(
                            "pin-panel-sizes",
                            if current.pin_panel_sizes {
                                ToggleState::Selected
                            } else {
                                ToggleState::Unselected
                            },
                        )
                        .on_click(cx.listener(|_, _, _, cx| {
                            let on = Settings::get(cx).pin_panel_sizes;
                            settings::set(cx, "pin_panel_sizes", json!(!on));
                        }))
                        .into_any_element(),
                    ))
                    .children(plugin_rows),
            )
            .into_any_element()
    }

    /// The commit model picker: a button showing the current choice and a
    /// dropdown of pi's models grouped by provider, plus pi's own default.
    fn render_commit_model_control(
        &self,
        current: &Settings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let open = self
            .settings_page
            .as_ref()
            .is_some_and(|page| page.model_menu_open);
        let label = current
            .commit_message_model
            .clone()
            .unwrap_or_else(|| "Pi default".into());
        let button = h_flex()
            .id("commit-model-button")
            .h(ui_px(cx, 28.))
            .w(px(280.))
            .px(px(10.))
            .gap(px(8.))
            .border_1()
            .border_color(colors.border)
            .bg(colors.element_background)
            .cursor_pointer()
            .hover(|style| style.bg(colors.ghost_element_hover))
            .on_click(cx.listener(|this, _, _, cx| {
                let was_open = this
                    .settings_page
                    .as_ref()
                    .is_some_and(|page| page.model_menu_open);
                if let Some(page) = &mut this.settings_page {
                    page.model_menu_open = !was_open;
                }
                if !was_open {
                    this.load_commit_models(cx);
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(Label::new(label).size(LabelSize::Small).truncate()),
            )
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            );
        let menu = open.then(|| self.render_commit_model_menu(current, cx));
        div()
            .relative()
            .flex_none()
            .child(button)
            .when_some(menu, |this, menu| {
                this.child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            anchored()
                                .anchor(gpui::Corner::BottomLeft)
                                .snap_to_window_with_margin(px(8.))
                                .child(div().pt(px(4.)).child(menu)),
                        )
                        .with_priority(1),
                    ),
                )
            })
            .into_any_element()
    }

    /// The dropdown list: pi's default, then every model under its provider.
    fn render_commit_model_menu(&self, current: &Settings, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let selected = current.commit_message_model.clone();
        let mut rows: Vec<AnyElement> =
            vec![self.commit_model_row("Pi default".into(), None, selected.is_none(), cx)];
        match &self.commit_models {
            Some(models) => {
                let mut provider: Option<&SharedString> = None;
                for model in models {
                    if provider != Some(&model.provider) {
                        provider = Some(&model.provider);
                        rows.push(
                            div()
                                .px(px(10.))
                                .pt(px(8.))
                                .pb(px(2.))
                                .child(
                                    Label::new(model.provider.to_uppercase())
                                        .size(LabelSize::XSmall)
                                        .color(Color::Placeholder)
                                        .weight(FontWeight::MEDIUM),
                                )
                                .into_any_element(),
                        );
                    }
                    let value = format!("{}/{}", model.provider, model.id);
                    let is_selected =
                        selected.as_ref().map(|model| model.as_str()) == Some(value.as_str());
                    rows.push(self.commit_model_row(
                        model.id.clone(),
                        Some(value),
                        is_selected,
                        cx,
                    ));
                }
            }
            None => {
                let text = match &self.commit_models_error {
                    Some(error) => format!("Could not list models: {error}"),
                    None => "Loading models…".to_string(),
                };
                rows.push(
                    div()
                        .px(px(10.))
                        .py(px(8.))
                        .child(Label::new(text).size(LabelSize::Small).color(Color::Muted))
                        .into_any_element(),
                );
                if self.commit_models_error.is_some() {
                    rows.push(
                        div()
                            .px(px(8.))
                            .pb(px(4.))
                            .child(Button::new("retry-commit-models", "Retry").on_click(
                                cx.listener(|this, _, _, cx| this.load_commit_models(cx)),
                            ))
                            .into_any_element(),
                    );
                }
            }
        }
        v_flex()
            .id("commit-model-menu")
            .w(px(280.))
            .max_h(px(320.))
            .overflow_y_scroll()
            .p(px(4.))
            .border_1()
            .border_color(colors.border)
            .bg(colors.elevated_surface_background)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if let Some(page) = &mut this.settings_page {
                    page.model_menu_open = false;
                }
                cx.notify();
            }))
            .children(rows)
            .into_any_element()
    }

    /// One selectable line of the commit model dropdown; `None` is pi's default.
    fn commit_model_row(
        &self,
        label: SharedString,
        value: Option<String>,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let id = ElementId::Name(
            format!("commit-model:{}", value.as_deref().unwrap_or("default")).into(),
        );
        h_flex()
            .id(id)
            .h(ui_px(cx, 28.))
            .px(px(8.))
            .gap(px(8.))
            .cursor_pointer()
            .hover(|style| style.bg(colors.element_hover))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(Label::new(label).size(LabelSize::Small).truncate()),
            )
            .when(selected, |this| {
                this.child(
                    Icon::new(IconName::Check)
                        .size(IconSize::XSmall)
                        .color(Color::Accent),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                settings::set(
                    cx,
                    "commit_message_model",
                    json!(value.clone().unwrap_or_default()),
                );
                if let Some(page) = &mut this.settings_page {
                    page.model_menu_open = false;
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// The control of one plugin setting: a switch, choices, or a field.
    fn render_plugin_setting(
        &self,
        page: &SettingsPage,
        setting: &PluginSetting,
        current: &Settings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let key = setting.full_key();
        let value = setting.value(current);
        match &setting.kind {
            SettingKind::Boolean => {
                let on = value.as_bool().unwrap_or(false);
                div()
                    .id(ElementId::Name(format!("plugin-setting:{key}").into()))
                    .w(px(34.))
                    .h(px(20.))
                    .p(px(2.))
                    .flex()
                    .items_center()
                    .when(on, |this| this.justify_end())
                    .border_1()
                    .cursor_pointer()
                    .map(|this| {
                        if on {
                            this.bg(colors.text_accent).border_color(colors.text_accent)
                        } else {
                            this.bg(colors.element_background)
                                .border_color(colors.border)
                        }
                    })
                    .child(div().size(px(14.)).rounded_full().bg(if on {
                        colors.editor_background
                    } else {
                        colors.icon_muted
                    }))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        settings::set(cx, &key, json!(!on));
                    }))
                    .into_any_element()
            }
            SettingKind::Select(options) => h_flex()
                .p(px(2.))
                .gap(px(2.))
                .border_1()
                .border_color(colors.border_variant)
                .bg(colors.element_background)
                .children(options.iter().enumerate().map(|(index, (option, label))| {
                    let selected = *option == value;
                    let key = key.clone();
                    let option = option.clone();
                    div()
                        .id(ElementId::Name(
                            format!("plugin-setting:{key}:{index}").into(),
                        ))
                        .h(ui_px(cx, 24.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .border_1()
                        .cursor_pointer()
                        .when(selected, |this| {
                            this.bg(colors.elevated_surface_background)
                                .border_color(colors.border)
                        })
                        .when(!selected, |this| {
                            this.border_color(gpui::transparent_black())
                                .hover(|style| style.bg(colors.ghost_element_hover))
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            settings::set(cx, &key, option.clone());
                        }))
                        .child(Label::new(label.clone()).size(LabelSize::Small).color(
                            if selected {
                                Color::Default
                            } else {
                                Color::Muted
                            },
                        ))
                }))
                .into_any_element(),
            SettingKind::Text { .. } | SettingKind::Number { .. } => {
                let Some(input) = page.plugin_fields.get(&key) else {
                    return div().into_any_element();
                };
                let width = if matches!(setting.kind, SettingKind::Number { .. }) {
                    px(100.)
                } else {
                    px(220.)
                };
                let submit_key = key.clone();
                div()
                    .w(width)
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.editor_background)
                    .key_context(SETTINGS_FIELD_CONTEXT)
                    .on_action(cx.listener(move |this, _: &crate::chat::Submit, _, cx| {
                        this.commit_plugin_field(&submit_key, cx)
                    }))
                    .on_mouse_down_out(
                        cx.listener(move |this, _, _, cx| this.commit_plugin_field(&key, cx)),
                    )
                    .child(input.clone())
                    .into_any_element()
            }
        }
    }

    /// Looks for pi and package updates in the background.
    fn check_pi_updates(&mut self, cx: &mut Context<Self>) {
        let InstallationState::Ready(installation) = &self.installation else {
            return;
        };
        let installation = installation.clone();
        let check = cx.background_spawn(async move { pi_updates::check(&installation) });
        self._pi_updates_task = cx.spawn(async move |this, cx| {
            let updates = check.await;
            this.update(cx, |this, cx| {
                this.pi_updates = updates;
                cx.notify();
            })
            .ok();
        });
    }

    fn check_mcp(&mut self, cx: &mut Context<Self>) {
        let InstallationState::Ready(installation) = &self.installation else {
            return;
        };
        let installation = installation.clone();
        self.mcp_checking = true;
        let check = cx.background_spawn(async move { mcp::list(&installation) });
        self._mcp_task = cx.spawn(async move |this, cx| {
            let result = check.await;
            this.update(cx, |this, cx| {
                this.mcp_checking = false;
                match result {
                    Ok(servers) => {
                        this.mcp_servers = servers;
                        this.mcp_error = None;
                    }
                    Err(error) => {
                        eprintln!("pi-gpui: pi mcp list: {error}");
                        this.mcp_error = Some(error);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Reconnects `server` in every open session, then checks it again.
    fn reconnect_mcp(&mut self, server: &str, cx: &mut Context<Self>) {
        for chat in self.open_chats() {
            chat.update(cx, |chat, _| chat.reconnect_mcp(server));
        }
        self.check_mcp(cx);
    }

    fn toggle_update_popover(&mut self, popover: UpdatePopover, cx: &mut Context<Self>) {
        if self.update_popover == Some(popover) {
            self.update_popover = None;
        } else if self
            .update_popover_closed_at
            .is_none_or(|closed| closed.elapsed() > std::time::Duration::from_millis(250))
        {
            self.update_popover = Some(popover);
        }
        cx.notify();
    }

    fn close_update_popover(&mut self, cx: &mut Context<Self>) {
        if self.update_popover.take().is_some() {
            self.update_popover_closed_at = Some(std::time::Instant::now());
            cx.notify();
        }
    }

    /// Runs `pi update <args>` and reports back. Open sessions keep the pi
    /// and extensions they started with until they are reopened.
    fn run_pi_update(&mut self, label: String, args: Vec<String>, cx: &mut Context<Self>) {
        let InstallationState::Ready(installation) = &self.installation else {
            return;
        };
        if self.pi_updating.is_some() {
            return;
        }
        self.update_popover = None;
        self.pi_updating = Some(label.clone());
        let installation = installation.clone();
        let updates_pi = args.is_empty();
        let target = args.clone();
        let job = cx.background_spawn(async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            pi_updates::run(&installation, &args)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                this.pi_updating = None;
                let open_sessions = this.workspaces.iter().any(|entry| !entry.chats.is_empty());
                let reopen = if open_sessions {
                    crate::keys::in_text(
                        " Open sessions keep the previous version until you reload them (⌘⇧R).",
                    )
                } else {
                    String::new()
                };
                if result.is_ok() {
                    // Drop what was just updated right away; the re-check
                    // below takes a few seconds (npm, `pi list`).
                    match target.as_slice() {
                        [] => this.pi_updates.pi = None,
                        [flag] if flag == "--extensions" => this.pi_updates.packages.clear(),
                        sources => this
                            .pi_updates
                            .packages
                            .retain(|package| !sources.contains(&package.source)),
                    }
                }
                this.notice = Some(match result {
                    Ok(_) => (format!("{label}: done.{reopen}"), Color::Default),
                    Err(error) => (format!("{label} failed: {error}"), Color::Warning),
                });
                if updates_pi {
                    // Read the new version and refresh update offers.
                    this.check_installation(cx);
                } else {
                    this.check_pi_updates(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_pi_version(&self, installation: &Installation) -> AnyElement {
        h_flex()
            .id("pi-version")
            .gap(px(6.))
            .child(Indicator::dot(Color::Success))
            .child(
                div().relative().top(px(-1.)).child(
                    Label::new(format!("pi {}", installation.version))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                ),
            )
            .into_any_element()
    }

    /// One line per MCP server, above the pi line.
    fn render_mcp_status(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(error) = &self.mcp_error {
            return vec![
                h_flex()
                    .id("mcp-error")
                    .gap(px(6.))
                    .child(Indicator::dot(Color::Warning))
                    .child(
                        Label::new("MCP status unavailable")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .tooltip(Tooltip::text(error.clone()))
                    .into_any_element(),
            ];
        }
        self.mcp_servers
            .iter()
            .enumerate()
            .map(|(index, server)| {
                let color = match server.state {
                    mcp::State::Connected => Color::Success,
                    mcp::State::NeedsAuth => Color::Warning,
                    mcp::State::Failed | mcp::State::Other => Color::Error,
                    mcp::State::Disabled => Color::Placeholder,
                };
                let name = server.name.clone();
                h_flex()
                    .id(("mcp-server", index))
                    .gap(px(6.))
                    .child(Indicator::dot(color))
                    .child(
                        // A pixel up: at this size Segoe UI sets lowercase text
                        // below the line box's middle, under the dot and icons.
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .relative()
                            .top(px(-1.))
                            .gap(px(6.))
                            .child(
                                Label::new(server.name.clone())
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .truncate(),
                            )
                            .when(
                                !matches!(server.state, mcp::State::Connected | mcp::State::Failed),
                                |this| {
                                    this.child(
                                        Label::new(server.summary())
                                            .size(LabelSize::Small)
                                            .color(Color::Placeholder),
                                    )
                                },
                            ),
                    )
                    .when_some(server.error.clone(), |this, error| {
                        this.tooltip(Tooltip::text(error))
                    })
                    .when(server.state != mcp::State::Disabled, |this| {
                        this.child(
                            IconButton::new(("mcp-reconnect", index), IconName::Refresh)
                                .size(ButtonSize::Compact)
                                .icon_size(IconSize::XSmall)
                                .loading(self.mcp_checking)
                                .tooltip(Tooltip::text(format!("Reconnect {name}")))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.reconnect_mcp(&name, cx)
                                    }),
                                ),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }

    /// How many pi processes the open sessions run, and a restart for all.
    fn render_session_count(&self, cx: &mut Context<Self>) -> AnyElement {
        let chats = self.open_chats();
        let live = chats
            .iter()
            .filter(|chat| chat.read(cx).status() != ChatStatus::Stopped)
            .count();
        let label = match live {
            1 => "1 session".to_string(),
            count => format!("{count} sessions"),
        };
        h_flex()
            .gap(px(2.))
            .child(
                div()
                    .relative()
                    .top(px(-1.))
                    .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
            )
            .when(!chats.is_empty(), |this| {
                this.child(
                    IconButton::new("restart-pi-processes", IconName::Refresh)
                        .size(ButtonSize::Compact)
                        .icon_size(IconSize::XSmall)
                        .loading(self.reloading_sessions)
                        .tooltip(Tooltip::with_keys("Restart all pi processes", "⌘⇧R"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reload_sessions(&ReloadSessions, window, cx)
                        })),
                )
            })
            .into_any_element()
    }

    /// Buttons next to the pi version: a pi update and package updates.
    fn render_update_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut buttons = Vec::new();
        if let Some(label) = &self.pi_updating {
            buttons.push(
                h_flex()
                    .gap(px(4.))
                    .child(Spinner::new().size(IconSize::XSmall))
                    .child(LoadingLabel::new(label.clone()).size(LabelSize::XSmall))
                    .into_any_element(),
            );
            return buttons;
        }
        let colors = cx.theme().colors.clone();
        let chip = |id: &'static str,
                    text: String,
                    accent: bool,
                    popover: UpdatePopover,
                    cx: &mut Context<Self>| {
            let open = self.update_popover == Some(popover);
            h_flex()
                .id(id)
                .h(ui_px(cx, 20.))
                .px(px(6.))
                .gap(px(3.))
                .border_1()
                .border_color(if accent {
                    colors.text_accent.opacity(0.35)
                } else {
                    colors.border_variant
                })
                .when(open, |this| this.bg(colors.ghost_element_selected))
                .hover(|style| style.bg(colors.ghost_element_hover))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(
                    cx.listener(move |this, _, _, cx| this.toggle_update_popover(popover, cx)),
                )
                .child(
                    Icon::new(IconName::ArrowUp)
                        .size(IconSize::XSmall)
                        .color(if accent { Color::Accent } else { Color::Muted }),
                )
                .child(Label::new(text).size(LabelSize::XSmall).color(if accent {
                    Color::Accent
                } else {
                    Color::Muted
                }))
        };
        if let Some(version) = self.pi_updates.pi {
            let accent = pi::within_update_range(version);
            let element = chip(
                "pi-update",
                format!("pi {version}"),
                accent,
                UpdatePopover::Pi,
                cx,
            );
            buttons.push(self.with_update_popover(element, UpdatePopover::Pi, cx));
        }
        let count = self.pi_updates.packages.len();
        if count > 0 {
            let text = if count == 1 {
                "1 extension".to_string()
            } else {
                format!("{count} extensions")
            };
            let element = chip(
                "extension-updates",
                text,
                true,
                UpdatePopover::Extensions,
                cx,
            );
            buttons.push(self.with_update_popover(element, UpdatePopover::Extensions, cx));
        }
        buttons
    }

    fn with_update_popover(
        &self,
        button: gpui::Stateful<gpui::Div>,
        popover: UpdatePopover,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = (self.update_popover == Some(popover)).then(|| match popover {
            UpdatePopover::Pi => self.render_pi_update_popover(cx),
            UpdatePopover::Extensions => self.render_extension_popover(cx),
        });
        div()
            .relative()
            .flex_none()
            .child(button)
            .when_some(content, |this, content| {
                this.child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            anchored()
                                .anchor(gpui::Corner::BottomLeft)
                                .snap_to_window_with_margin(px(8.))
                                .child(div().pb(px(6.)).child(content)),
                        )
                        .with_priority(1),
                    ),
                )
            })
            .into_any_element()
    }

    fn update_popover_frame(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let colors = cx.theme().colors.clone();
        v_flex()
            .id("update-popover")
            .w(px(320.))
            .p(px(12.))
            .gap(px(10.))
            .border_1()
            .border_color(colors.border)
            .bg(colors.elevated_surface_background)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_update_popover(cx)))
    }

    fn render_pi_update_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(latest) = self.pi_updates.pi else {
            return div().into_any_element();
        };
        let current = match &self.installation {
            InstallationState::Ready(installation) => installation.version.to_string(),
            _ => "?".to_string(),
        };
        let allowed = pi::within_update_range(latest);
        self.update_popover_frame(cx)
            .child(
                Label::new("pi update")
                    .size(LabelSize::Small)
                    .color(Color::Placeholder),
            )
            .child(Label::new(format!("{current} → {latest}")).weight(FontWeight::MEDIUM))
            .when(!allowed, |this| {
                this.child(
                    Label::new(format!(
                        "pi {latest} is outside this app's update range. Check for an app update first."
                    ))
                    .size(LabelSize::Small)
                    .color(Color::Error),
                )
            })
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new("run-pi-update", "Update pi")
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .disabled(!allowed)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_pi_update(
                                    format!("Updating pi to {latest}"),
                                    Vec::new(),
                                    cx,
                                )
                            })),
                    )
                    .when(!allowed, |this| {
                        this.child(
                            Button::new("pi-update-app", "Check for app updates").on_click(
                                |_, _, cx| {
                                    AutoUpdater::global(cx)
                                        .update(cx, |updater, cx| updater.check(true, cx))
                                },
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_extension_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let packages = self.pi_updates.packages.clone();
        let rows: Vec<AnyElement> = packages
            .iter()
            .enumerate()
            .map(|(index, package)| {
                let source = package.source.clone();
                let label = format!("Updating {}", package.name);
                h_flex()
                    .gap(px(8.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .child(Label::new(package.name.clone()).size(LabelSize::Small))
                            .child(
                                Label::new(format!("{} → {}", package.current, package.latest))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            ),
                    )
                    .child(
                        Button::new(
                            ElementId::Name(format!("update-extension-{index}").into()),
                            "Update",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_pi_update(label.clone(), vec![source.clone()], cx)
                        })),
                    )
                    .into_any_element()
            })
            .collect();
        let count = packages.len();
        self.update_popover_frame(cx)
            .child(
                Label::new("Extension updates")
                    .size(LabelSize::Small)
                    .color(Color::Placeholder),
            )
            .children(rows)
            .when(count > 1, |this| {
                this.child(
                    h_flex().child(
                        Button::new("update-all-extensions", format!("Update all {count}"))
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_pi_update(
                                    format!("Updating {count} extensions"),
                                    vec!["--extensions".to_string()],
                                    cx,
                                )
                            })),
                    ),
                )
            })
            .into_any_element()
    }

    /// Folder icon and project name, the title bar's first breadcrumb.
    fn project_crumb(workspace: &Path, cx: &App) -> Stateful<Div> {
        let workspace_name = workspace
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| workspace.display().to_string());
        // As tall as the dock toggle beside it, so both snap to the
        // same pixel rows and their icons line up.
        h_flex()
            .id("title-breadcrumb")
            .h(ui_px(cx, 22.))
            .gap(px(6.))
            .min_w(px(0.))
            .tooltip(Tooltip::text(sessions::display_path(workspace)))
            .child(
                Icon::new(IconName::Folder)
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            // Labels and the chevron sit a pixel down: Segoe UI and SF
            // set capitals above the line box's middle, and the 12 px
            // chevron rounds a pixel high. Measured at 125% scale.
            .child(
                div().flex_none().relative().top(px(1.)).child(
                    Label::new(workspace_name)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                ),
            )
    }

    fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        let is_active = window.is_window_active();
        let text_color = if is_active {
            Color::Default
        } else {
            Color::Muted
        };

        let breadcrumb = match &self.active_chat {
            Some(chat) => {
                let chat = chat.read(cx);
                Self::project_crumb(chat.workspace(), cx)
                    .child(
                        div().relative().top(px(1.)).child(
                            Icon::new(IconName::ChevronRight)
                                .size(IconSize::XSmall)
                                .color(Color::Placeholder),
                        ),
                    )
                    .child(
                        div().min_w(px(0.)).relative().top(px(1.)).child(
                            Label::new(chat.title())
                                .size(LabelSize::Small)
                                .weight(FontWeight::MEDIUM)
                                .color(text_color)
                                .truncate(),
                        ),
                    )
                    .into_any_element()
            }
            None => match &self.selected_project {
                Some(workspace) => Self::project_crumb(workspace, cx).into_any_element(),
                None => Label::new("Pi GPUI")
                    .size(LabelSize::Small)
                    .color(Color::Placeholder)
                    .into_any_element(),
            },
        };
        let breadcrumb = if self.settings_page.is_some() {
            Label::new("Settings")
                .size(LabelSize::Small)
                .weight(FontWeight::MEDIUM)
                .color(text_color)
                .into_any_element()
        } else {
            breadcrumb
        };

        let plugin_statuses: Vec<AnyElement> = self
            .plugins
            .read(cx)
            .statuses()
            .iter()
            .map(|status| {
                let indicator = if status.busy {
                    Spinner::new()
                        .size(IconSize::XSmall)
                        .color(status.color)
                        .into_any_element()
                } else {
                    Indicator::dot(status.color).into_any_element()
                };
                let label = if status.busy {
                    LoadingLabel::new(status.text.clone())
                        .size(LabelSize::Small)
                        .color(status.color)
                        .into_any_element()
                } else {
                    Label::new(status.text.clone())
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .into_any_element()
                };
                h_flex()
                    .flex_none()
                    .gap(px(6.))
                    .child(indicator)
                    .child(label)
                    .into_any_element()
            })
            .collect();

        let corners = crate::window_frame::content_corners(window);
        h_flex()
            .id("title-bar")
            .flex_none()
            .w_full()
            .h(px(TITLE_BAR_HEIGHT))
            .rounded_tl(corners.top_left)
            .rounded_tr(corners.top_right)
            .bg(if is_active {
                colors.title_bar_background
            } else {
                colors.title_bar_inactive_background
            })
            .border_b_1()
            .border_color(colors.border_variant)
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _| {
                    this.title_bar_drag_pending = event.click_count == 1;
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.title_bar_drag_pending = false),
            )
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, window, _| {
                if std::mem::take(&mut this.title_bar_drag_pending) {
                    platform::start_window_drag(window);
                }
            }))
            // Double-click follows the user's macOS setting (zoom or minimize);
            // on Linux it maximizes, and a right click opens the window menu.
            // On Windows the drag area is the native caption, which opens the
            // window menu; double-click is handled in the breadcrumb drag area.
            .on_click(|event, window, _| {
                if event.click_count() >= 2 && !cfg!(windows) {
                    if cfg!(target_os = "macos") {
                        window.titlebar_double_click();
                    } else {
                        platform::toggle_maximized(window);
                    }
                }
            })
            .when(!cfg!(any(target_os = "macos", windows)), |this| {
                this.on_mouse_down(MouseButton::Right, |event, window, _| {
                    window.show_window_menu(event.position)
                })
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    // The breadcrumb starts right after the traffic lights,
                    // which are hidden in full screen (and absent on Linux).
                    .pl(px(
                        if window.is_fullscreen() || !cfg!(target_os = "macos") {
                            12.
                        } else {
                            TRAFFIC_LIGHT_PADDING
                        },
                    ))
                    .pr(px(10.))
                    .gap(px(12.))
                    .children(self.render_dock_toggle(DockSide::Left, cx))
                    .child({
                        let drag_area = div().flex_1().min_w(px(0.)).flex().child(breadcrumb);
                        if cfg!(windows) {
                            // gpui consumes the native caption double click, so
                            // toggle on the second press. Scoped to the breadcrumb
                            // area: the title-bar buttons are its siblings, and a
                            // double click on them must not maximize the window.
                            drag_area.on_mouse_down(MouseButton::Left, |event, window, cx| {
                                if event.click_count == 2 {
                                    platform::toggle_maximized(window);
                                    cx.stop_propagation();
                                }
                            })
                        } else {
                            drag_area
                        }
                    })
                    .children(plugin_statuses)
                    .children(self.render_update_chip(cx))
                    .child({
                        let expanded = cx.global::<DetailsExpanded>().expanded;
                        IconButton::new(
                            "toggle-details",
                            if expanded {
                                IconName::Eye
                            } else {
                                IconName::EyeOff
                            },
                        )
                        .tooltip(Tooltip::with_keys(
                            if expanded {
                                "Collapse step details"
                            } else {
                                "Expand step details"
                            },
                            "⌘⇧E",
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_details(&ToggleDetails, window, cx)
                        }))
                    })
                    .children(self.render_dock_toggle(DockSide::Right, cx))
                    .when(!cfg!(target_os = "macos"), |this| {
                        this.child(
                            IconButton::new("open-settings", IconName::Settings)
                                .toggle_state(self.settings_page.is_some())
                                .tooltip(Tooltip::with_keys("Settings", "⌘,"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.settings_page.is_some() {
                                        this.close_settings(cx);
                                    } else {
                                        this.open_settings(&OpenSettings, window, cx);
                                    }
                                })),
                        )
                    })
                    .children(render_window_controls(window, |window, cx| {
                        crate::window_state::save_now(window, cx);
                        window.remove_window();
                    })),
            )
    }

    /// Title bar button for a dock, hidden while the dock holds no panels.
    fn render_dock_toggle(&self, side: DockSide, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dock = self.docks.dock(side);
        if dock.panels.is_empty() {
            return None;
        }
        let (id, icon, title, keys) = match side {
            DockSide::Left => ("toggle-left-dock", IconName::PanelLeft, "Left panel", "⌘B"),
            DockSide::Right => (
                "toggle-right-dock",
                IconName::PanelRight,
                "Right panel",
                "⌘R",
            ),
        };
        Some(
            IconButton::new(id, icon)
                .toggle_state(dock.open)
                .tooltip(Tooltip::with_keys(title, keys))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let open = !this.docks.dock(side).open;
                    this.set_dock_open(side, open, cx);
                }))
                .into_any_element(),
        )
    }

    /// Zed-style: quiet while downloading, a button once the update is ready.
    fn render_update_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match AutoUpdater::global(cx).read(cx).status().clone() {
            UpdateStatus::Downloading(version) => Some(
                h_flex()
                    .flex_none()
                    .gap(px(6.))
                    .child(Spinner::new().size(IconSize::XSmall).color(Color::Muted))
                    .child(
                        Label::new(format!("Downloading {version}"))
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                    .into_any_element(),
            ),
            UpdateStatus::Ready(version) => Some(
                Button::new("restart-to-update", "Restart to update")
                    .icon(IconName::Refresh)
                    .style(ButtonStyle::Tinted(TintColor::Accent))
                    .tooltip(Tooltip::text(format!("Pi GPUI {version} is downloaded")))
                    .on_click(cx.listener(|this, _, window, cx| this.restart_to_update(window, cx)))
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    fn render_placeholder(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let no_workspaces = self.workspaces.is_empty();
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(
                Icon::new(if no_workspaces {
                    IconName::Folder
                } else {
                    IconName::Message
                })
                .size(IconSize::Large)
                .color(Color::Placeholder),
            )
            .child(
                Label::new(if no_workspaces {
                    "Add a project folder to get started"
                } else {
                    "Pick a session on the left or start a new one"
                })
                .color(Color::Muted),
            )
            .child(if no_workspaces {
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new("placeholder-add-workspace", "Add project")
                            .icon(IconName::Plus)
                            .style(ButtonStyle::Filled)
                            .size(ButtonSize::Medium)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.prompt_add_workspace(&AddWorkspace, window, cx)
                            })),
                    )
                    .child(KeyHint::new("⌘O"))
            } else {
                h_flex()
                    .gap(px(6.))
                    .child(
                        Label::new("New session")
                            .size(LabelSize::Small)
                            .color(Color::Placeholder),
                    )
                    .child(KeyHint::new("⌘N"))
            })
    }
}

impl Focusable for HubView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl HubView {
    /// Opens the file in the viewer window, reusing the open one. A new
    /// window opens at the default size, centered on the hub's display.
    fn open_file_viewer(
        &mut self,
        path: PathBuf,
        title: String,
        mode: ViewMode,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(viewer) = self.file_viewer {
            let reused = viewer.update(cx, |viewer, window, cx| {
                viewer.open(path.clone(), title.clone(), mode, cx);
                window.set_window_title(&title);
                window.activate_window();
            });
            if reused.is_ok() {
                return;
            }
            self.file_viewer = None;
        }
        // gpui creates the window on `display_id` and replaces the given
        // bounds with that display's defaults when their center lies on
        // another display, so both name the hub's display.
        let display_id = window.display(cx).map(|display| display.id());
        let bounds = WindowBounds::Windowed(Bounds::centered(display_id, FILE_VIEWER_SIZE, cx));
        let options = WindowOptions {
            window_bounds: Some(bounds),
            display_id,
            // Draw our own title bar, as in the hub window.
            titlebar: Some(TitlebarOptions {
                title: Some(title.clone().into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(11.))),
            }),
            window_decorations: (!cfg!(target_os = "macos"))
                .then_some(gpui::WindowDecorations::Client),
            app_id: Some("pi-gpui".into()),
            window_min_size: Some(size(px(360.), px(160.))),
            ..Default::default()
        };
        let viewer = match cx.open_window(options, |_, cx| {
            cx.new(|cx| FileViewer::new(path, title, mode, cx))
        }) {
            Ok(viewer) => viewer,
            Err(error) => {
                eprintln!("pi-gpui: could not open the file viewer: {error:#}");
                return;
            }
        };
        #[cfg(windows)]
        if let (Some(anchor), Ok(Some(native))) = (
            platform::native_window(window),
            viewer.update(cx, |_, window, _| platform::native_window(window)),
        ) {
            // Off the current update: moving the window re-enters gpui.
            cx.spawn(async move |_, _| {
                platform::center_on_monitor_of(native, anchor, FILE_VIEWER_SIZE)
            })
            .detach();
        }
        // Closing the window releases its root view, however it was closed.
        if let Ok(entity) = viewer.entity(cx) {
            cx.observe_release(&entity, |this, _, cx| {
                this.file_viewer = None;
                this.focus_files = true;
                cx.notify();
            })
            .detach();
        }
        self.file_viewer = Some(viewer);
    }
}

impl Render for HubView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let corners = crate::window_frame::content_corners(window);
        let ui_scale = Settings::get(cx).ui_scale();
        if std::mem::take(&mut self.focus_active_chat) {
            match &self.active_chat {
                Some(chat) => window.focus(&chat.read(cx).composer_focus_handle(cx)),
                // Keep hub shortcuts (⌘N, ⌘1…) working without a chat.
                None => window.focus(&self.focus_handle),
            }
        }
        if std::mem::take(&mut self.focus_files) {
            window.focus(&self.files_panel.read(cx).focus_handle());
        }

        let colors = cx.theme().colors.clone();
        self.animation.set_active(self.sidebar_is_animating(cx), cx);

        let notice = self.notice.clone().map(|(message, color)| {
            let (icon, background, border) = match color {
                Color::Error => (IconName::Warning, colors.error_background, colors.error),
                Color::Warning => (IconName::Warning, colors.warning_background, colors.warning),
                _ => (IconName::Info, colors.info_background, colors.info),
            };
            h_flex()
                .flex_none()
                .gap(px(8.))
                .px(px(12.))
                .py(px(6.))
                .bg(background)
                .border_b_1()
                .border_color(border.opacity(0.3))
                .child(Icon::new(icon).size(IconSize::XSmall).color(color))
                .child(
                    div()
                        .flex_1()
                        .child(Label::new(message).size(LabelSize::Small)),
                )
                .child(
                    IconButton::new("dismiss-notice", IconName::Close)
                        .icon_size(IconSize::XSmall)
                        .tooltip(Tooltip::text("Dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                )
        });

        // Cached: sidebar ticks and hub updates reuse the chat's last frame
        // unless the chat itself was notified.
        let main = if let Some(page) = &self.settings_page {
            self.render_settings_page(page, cx)
        } else {
            match &self.active_chat {
                Some(chat) => div()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        AnyView::from(chat.clone()).cached(StyleRefinement::default().size_full()),
                    )
                    .into_any_element(),
                None => match &self.installation {
                    InstallationState::Failed(error) => self.render_pi_setup(error, cx),
                    _ => self.render_placeholder(cx).into_any_element(),
                },
            }
        };

        let content = v_flex()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::prompt_add_workspace))
            .on_action(cx.listener(Self::new_chat))
            .on_action(cx.listener(Self::close_active_chat))
            .on_action(cx.listener(Self::run_plugin_command))
            .on_action(cx.listener(Self::toggle_details))
            .on_action(cx.listener(Self::select_session))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::toggle_left_dock))
            .on_action(cx.listener(Self::toggle_right_dock))
            .on_action(cx.listener(Self::toggle_files))
            .on_action(cx.listener(Self::toggle_changes))
            .on_action(cx.listener(Self::reload_sessions))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                let Some(side) = this.resizing_dock else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    this.resizing_dock = None;
                    this.save(cx);
                    return;
                }
                let x = f32::from(event.position.x);
                let width = match side {
                    DockSide::Left => x,
                    DockSide::Right => f32::from(window.viewport_size().width) - x,
                };
                this.docks.dock_mut(side).width = width.clamp(side.min_width(), side.max_width());
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resizing_dock.take().is_some() {
                        this.save(cx);
                    }
                }),
            )
            .on_action(|_: &Minimize, window, _| window.minimize_window())
            .on_action(|_: &Zoom, window, _| platform::toggle_maximized(window))
            .on_action(|_: &ToggleFullScreen, window, _| window.toggle_fullscreen())
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                // ⌘ on macOS, Ctrl elsewhere, and nothing else held.
                let modifiers = &event.modifiers;
                let other = if cfg!(target_os = "macos") {
                    modifiers.control
                } else {
                    modifiers.platform
                };
                let held = modifiers.secondary() && !modifiers.shift && !modifiers.alt && !other;
                if held != this.command_held {
                    this.command_held = held;
                    cx.notify();
                }
            }))
            .size_full()
            .font_family(crate::settings::Settings::get(cx).ui_font_family.clone())
            .bg(colors.editor_background)
            .rounded_tl(corners.top_left)
            .rounded_tr(corners.top_right)
            .rounded_bl(corners.bottom_left)
            .rounded_br(corners.bottom_right)
            .text_color(colors.text)
            .text_size(px(14.) * ui_scale)
            .line_height((px(21.) * ui_scale).round())
            .child(self.render_title_bar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .children(self.render_dock(DockSide::Left, corners, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .children(self.render_tab_bar(cx))
                            .children(notice)
                            .child(main),
                    )
                    .children(self.render_dock(DockSide::Right, corners, cx)),
            )
            .children(
                self.session_menu
                    .as_ref()
                    .map(|menu| self.render_session_menu(menu, cx)),
            )
            .children(
                self.panel_menu
                    .as_ref()
                    .map(|menu| self.render_panel_menu(menu, cx)),
            );
        crate::window_frame::decorate(content, window, cx)
    }
}

/// Minimize, maximize and close, when the app draws its own frame (Linux
/// without server-side decorations, and Windows, where the custom title bar
/// replaces the system one). The window manager draws them otherwise.
/// `on_close` runs instead of the default close, so the hub can save its
/// window state first.
pub(crate) fn render_window_controls(
    window: &Window,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    let draws_own_frame = matches!(
        window.window_decorations(),
        gpui::Decorations::Client { .. }
    );
    if !draws_own_frame && !cfg!(windows) {
        return None;
    }
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    Some(
        h_flex()
            .flex_none()
            .gap(px(4.))
            .ml(px(4.))
            .when(controls.minimize, |this| {
                this.child(
                    IconButton::new("window-minimize", IconName::Dash)
                        .tooltip(Tooltip::text("Minimize"))
                        .on_click(|_, window, _| window.minimize_window()),
                )
            })
            .when(controls.maximize, |this| {
                this.child(
                    IconButton::new(
                        "window-maximize",
                        if maximized {
                            IconName::Restore
                        } else {
                            IconName::Maximize
                        },
                    )
                    .tooltip(Tooltip::text(if maximized {
                        "Restore"
                    } else {
                        "Maximize"
                    }))
                    .on_click(|_, window, _| platform::toggle_maximized(window)),
                )
            })
            .child(
                IconButton::new("window-close", IconName::Close)
                    .tooltip(Tooltip::text("Close"))
                    .on_click(move |_, window, cx| on_close(window, cx)),
            )
            .into_any_element(),
    )
}

struct PanelMenu {
    kind: PanelKind,
    position: Point<Pixels>,
}

/// Inserts forks whose file is not on disk yet right under their parent row,
/// at one deeper level, so a fresh fork reads as a fork immediately.
fn place_forks(
    rows: &mut Vec<SessionRow>,
    pending: &mut Vec<(PathBuf, SessionRow)>,
    parent: &Path,
    depth: usize,
) {
    let mut index = 0;
    while index < pending.len() {
        if pending[index].0 != parent {
            index += 1;
            continue;
        }
        let (_, mut row) = pending.remove(index);
        row.depth = depth + 1;
        let path = row.file.clone();
        rows.push(row);
        if let Some(path) = path {
            place_forks(rows, pending, &path, depth + 1);
        }
    }
}

/// The listing (newest first) with every fork right under the session it was
/// forked from, and its nesting depth. A tree sits where its newest session
/// would; a fork whose parent is not listed stays at the top level.
fn fork_tree(sessions: &[SessionSummary]) -> Vec<(&SessionSummary, usize)> {
    let parents: Vec<Option<usize>> = sessions
        .iter()
        .enumerate()
        .map(|(index, summary)| {
            let parent = summary.parent.as_deref()?;
            sessions
                .iter()
                .position(|other| other.path == parent)
                .filter(|&position| position != index)
        })
        .collect();
    let mut placed = vec![false; sessions.len()];
    let mut ordered = Vec::with_capacity(sessions.len());
    for start in 0..sessions.len() {
        if placed[start] {
            continue;
        }
        // The step limit guards against a parent cycle.
        let mut root = start;
        for _ in 0..sessions.len() {
            match parents[root] {
                Some(parent) => root = parent,
                None => break,
            }
        }
        let mut stack = vec![(root, 0)];
        while let Some((index, depth)) = stack.pop() {
            if std::mem::replace(&mut placed[index], true) {
                continue;
            }
            ordered.push((&sessions[index], depth));
            // Reversed, so the newest fork comes out first.
            for child in (0..sessions.len()).rev() {
                if parents[child] == Some(index) && !placed[child] {
                    stack.push((child, depth + 1));
                }
            }
        }
    }
    ordered
}

fn load_docks(path: &Path) -> Docks {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .map(|state| Docks::from_json(&state["docks"]))
        .unwrap_or_default()
}

/// `state.json` in the app data directory. App data lives apart from pi's own
/// files, as the principles require.
fn state_file_path() -> Option<PathBuf> {
    Some(sessions::app_data_directory()?.join("state.json"))
}

/// Projects as `(path, expanded, favorite)`, in saved order.
fn load_state(path: &Path) -> Vec<(PathBuf, bool, bool)> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let state: Value = match serde_json::from_slice(&bytes) {
        Ok(state) => state,
        Err(error) => {
            eprintln!("pi-gpui: ignoring unreadable {}: {error}", path.display());
            return Vec::new();
        }
    };
    state["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|workspace| {
            let path = PathBuf::from(workspace["path"].as_str()?);
            Some((
                path,
                workspace["expanded"].as_bool().unwrap_or(true),
                workspace["favorite"].as_bool().unwrap_or(false),
            ))
        })
        .collect()
}

fn load_hidden_sessions(path: &Path) -> HashSet<PathBuf> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|state| {
            state["hiddenSessions"].as_array().map(|paths| {
                paths
                    .iter()
                    .filter_map(|path| path.as_str().map(PathBuf::from))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// Step details start collapsed unless the user expanded them last time.
fn load_expand_details(path: &Path) -> bool {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|state| state["expandDetails"].as_bool())
        .unwrap_or(false)
}

pub(crate) fn write_atomically(path: &Path, value: &Value) -> Result<(), String> {
    let directory = path.parent().ok_or("no parent folder")?;
    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    let contents = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    fs::write(&temporary, contents).map_err(|error| error.to_string())?;
    fs::rename(&temporary, path).map_err(|error| error.to_string())
}

pub(crate) use crate::platform::open_in_editor;
