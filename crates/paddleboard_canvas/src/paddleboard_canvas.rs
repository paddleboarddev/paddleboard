// PaddleBoard: Canvas mode (working name) — a chat-first layout for people who
// want an agent window rather than an IDE with a chat panel.
//
// The agent panel's own zoom is what makes chat fill the window, so no new
// layout machinery is needed. Editors stay in the center panes and act as a
// drawer: opening a file or diff unzooms the chat beside it, and closing the
// last tab (or the panel's own zoom button) gives chat the window back.
//
// The logic is generic over the chat panel's type so it can be tested with the
// workspace's `TestPanel`; `paddleboard` instantiates it with `AgentPanel`.
//
// Like Placid, the layout change is per-window state on the workspace and its
// docks; settings files are never written. Only the on/off choice is
// remembered, so new windows open the way the last one was left.

use collections::HashMap;
use gpui::{
    Action, App, Context, Entity, EntityId, Global, IntoElement, Render, Subscription, Window, px,
};
use ui::{IconButton, IconName, IconSize, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::dock::{Panel, PanelEvent, PanelSizeState};
use workspace::{Event as WorkspaceEvent, Workspace};

/// Chat's share of the window while the drawer is open. Flexible panels size by
/// ratio against the center column, so 1.6 : 1 is ~62% chat; the pixel width
/// is the same share for panels with flexible sizing turned off.
const CHAT_FLEX: f32 = 1.6;
const CHAT_FRACTION: f32 = 0.62;

const ENABLED_KEY: &str = "paddleboard_canvas_enabled";

/// What the layout looked like before Canvas mode was entered, so exiting can
/// put it back.
#[derive(Clone, Copy, Debug)]
struct Snapshot {
    left_dock_open: bool,
    bottom_dock_open: bool,
    right_dock_open: bool,
    chat_dock_active_panel: Option<usize>,
    chat_size: Option<PanelSizeState>,
    chat_zoomed: bool,
    opened_threads_sidebar: bool,
}

struct ActiveCanvas {
    /// `None` until the chat panel exists. Panels load asynchronously, so a
    /// window restored in Canvas mode is marked active before there is
    /// anything to lay out.
    snapshot: Option<Snapshot>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Default)]
struct CanvasState {
    active: HashMap<EntityId, ActiveCanvas>,
}

impl Global for CanvasState {}

pub fn init(cx: &mut App) {
    cx.set_global(CanvasState::default());
}

/// Whether the given workspace is currently in Canvas mode.
pub fn is_canvas(workspace: &Entity<Workspace>, cx: &App) -> bool {
    is_active(workspace.entity_id(), cx)
}

fn is_active(workspace_id: EntityId, cx: &App) -> bool {
    cx.try_global::<CanvasState>()
        .is_some_and(|state| state.active.contains_key(&workspace_id))
}

/// Turn Canvas mode on or off for a workspace the caller is already updating,
/// which is the shape an action handler needs (see Placid's
/// `set_placid_in_workspace` for the double-borrow this avoids).
pub fn set_canvas_in_workspace<P: Panel>(
    workspace: &mut Workspace,
    enabled: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let workspace_id = cx.entity_id();
    if enabled == is_active(workspace_id, cx) {
        return;
    }

    if enabled {
        let this = cx.entity();
        let subscriptions = vec![
            cx.subscribe_in(&this, window, |workspace, _, event, window, cx| {
                handle_workspace_event::<P>(workspace, event, window, cx);
            }),
            cx.on_release(move |_, cx| forget(workspace_id, cx)),
        ];
        cx.global_mut::<CanvasState>().active.insert(
            workspace_id,
            ActiveCanvas {
                snapshot: None,
                _subscriptions: subscriptions,
            },
        );
        apply_layout::<P>(workspace, window, cx);
    } else {
        let Some(canvas) = cx.global_mut::<CanvasState>().active.remove(&workspace_id) else {
            return;
        };
        if let Some(snapshot) = canvas.snapshot {
            restore_layout::<P>(workspace, snapshot, window, cx);
        }
    }

    remember_enabled(enabled, cx);
    cx.notify();
}

/// Toggle from inside a workspace update.
pub fn toggle_in_workspace<P: Panel>(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let enabled = !is_active(cx.entity_id(), cx);
    set_canvas_in_workspace::<P>(workspace, enabled, window, cx);
}

/// Enter Canvas mode in a new window if the last window was left in it.
pub fn restore_in_workspace<P: Panel>(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let remembered = db::kvp::KeyValueStore::global(cx)
        .read_kvp(ENABLED_KEY)
        .log_err()
        .flatten()
        .is_some_and(|value| value == "1");
    if remembered {
        set_canvas_in_workspace::<P>(workspace, true, window, cx);
    }
}

fn remember_enabled(enabled: bool, cx: &mut App) {
    let kvp = db::kvp::KeyValueStore::global(cx);
    db::write_and_log(cx, move || async move {
        if enabled {
            kvp.write_kvp(ENABLED_KEY.to_string(), "1".to_string())
                .await
        } else {
            kvp.delete_kvp(ENABLED_KEY.to_string()).await
        }
    });
}

fn forget(workspace_id: EntityId, cx: &mut App) {
    if let Some(state) = cx.try_global::<CanvasState>()
        && state.active.contains_key(&workspace_id)
    {
        cx.global_mut::<CanvasState>().active.remove(&workspace_id);
    }
}

fn handle_workspace_event<P: Panel>(
    workspace: &mut Workspace,
    event: &WorkspaceEvent,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let workspace_id = cx.entity_id();
    let applied = cx
        .try_global::<CanvasState>()
        .and_then(|state| state.active.get(&workspace_id))
        .is_some_and(|canvas| canvas.snapshot.is_some());
    if !applied {
        if matches!(event, WorkspaceEvent::PanelAdded(_)) {
            apply_layout::<P>(workspace, window, cx);
        }
        return;
    }

    let Some(chat) = workspace.panel::<P>(cx) else {
        return;
    };
    match event {
        WorkspaceEvent::ItemAdded { .. } | WorkspaceEvent::ActiveItemChanged => {
            if has_center_items(workspace, cx) {
                open_drawer(workspace, &chat, window, cx);
            }
        }
        WorkspaceEvent::ItemRemoved { .. } | WorkspaceEvent::PaneRemoved => {
            if !has_center_items(workspace, cx) {
                set_zoomed(&chat, true, window, cx);
            }
        }
        // Focusing a center pane while chat is zoomed makes the workspace close
        // the zoomed panel's dock (`dismiss_zoomed_items_to_reveal`). In Canvas
        // mode that's the drawer opening, so bring chat back beside it. A zoom
        // change with the dock still open is the user's own zoom toggle, which
        // is how they open and close the drawer by hand.
        WorkspaceEvent::ZoomChanged => {
            let position = chat.read(cx).position(window, cx);
            let chat_dock_open = workspace.dock_at_position(position).read(cx).is_open();
            if !chat_dock_open && has_center_items(workspace, cx) {
                open_drawer(workspace, &chat, window, cx);
            }
        }
        _ => {}
    }
}

fn apply_layout<P: Panel>(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(chat) = workspace.panel::<P>(cx) else {
        return;
    };
    let position = chat.read(cx).position(window, cx);
    let chat_dock = workspace.dock_at_position(position).clone();

    let snapshot = Snapshot {
        left_dock_open: workspace.left_dock().read(cx).is_open(),
        bottom_dock_open: workspace.bottom_dock().read(cx).is_open(),
        right_dock_open: workspace.right_dock().read(cx).is_open(),
        chat_dock_active_panel: chat_dock.read(cx).active_panel_index(),
        chat_size: chat_dock.read(cx).stored_panel_size_state(&chat),
        chat_zoomed: chat.read(cx).is_zoomed(window, cx),
        opened_threads_sidebar: false,
    };

    for dock in workspace.all_docks() {
        if dock != &chat_dock {
            dock.update(cx, |dock, cx| dock.set_open(false, window, cx));
        }
    }
    let chat_width = window.viewport_size().width * CHAT_FRACTION;
    chat_dock.update(cx, |dock, cx| {
        if let Some(index) = dock.panel_index_for_type::<P>() {
            dock.activate_panel(index, window, cx);
        }
        dock.set_open(true, window, cx);
        dock.set_panel_size_state(
            &chat,
            PanelSizeState {
                size: Some(chat_width.max(px(320.))),
                flex: Some(CHAT_FLEX),
            },
            cx,
        );
    });
    set_zoomed(&chat, !has_center_items(workspace, cx), window, cx);

    // The threads sidebar belongs to the MultiWorkspace, which updates every
    // workspace in the window when it opens or closes, so it can't be touched
    // from inside this workspace's update.
    let workspace_id = cx.entity_id();
    if let Some(multi_workspace) = workspace
        .multi_workspace()
        .and_then(|multi_workspace| multi_workspace.upgrade())
    {
        window.defer(cx, move |_, cx| {
            let opened = multi_workspace.update(cx, |multi_workspace, cx| {
                if multi_workspace.sidebar_open() || !multi_workspace.multi_workspace_enabled(cx) {
                    return false;
                }
                multi_workspace.open_sidebar(cx);
                true
            });
            if opened
                && let Some(canvas) = cx.global_mut::<CanvasState>().active.get_mut(&workspace_id)
                && let Some(snapshot) = canvas.snapshot.as_mut()
            {
                snapshot.opened_threads_sidebar = true;
            }
        });
    }

    if let Some(canvas) = cx.global_mut::<CanvasState>().active.get_mut(&workspace_id) {
        canvas.snapshot = Some(snapshot);
    }
}

fn restore_layout<P: Panel>(
    workspace: &mut Workspace,
    snapshot: Snapshot,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if let Some(chat) = workspace.panel::<P>(cx) {
        set_zoomed(&chat, snapshot.chat_zoomed, window, cx);
        let position = chat.read(cx).position(window, cx);
        workspace.dock_at_position(position).update(cx, |dock, cx| {
            if let Some(size) = snapshot.chat_size {
                dock.set_panel_size_state(&chat, size, cx);
            }
            if let Some(index) = snapshot.chat_dock_active_panel {
                dock.activate_panel(index, window, cx);
            }
        });
    }

    workspace.left_dock().update(cx, |dock, cx| {
        dock.set_open(snapshot.left_dock_open, window, cx)
    });
    workspace.bottom_dock().update(cx, |dock, cx| {
        dock.set_open(snapshot.bottom_dock_open, window, cx)
    });
    workspace.right_dock().update(cx, |dock, cx| {
        dock.set_open(snapshot.right_dock_open, window, cx)
    });

    if snapshot.opened_threads_sidebar
        && let Some(multi_workspace) = workspace
            .multi_workspace()
            .and_then(|multi_workspace| multi_workspace.upgrade())
    {
        window.defer(cx, move |window, cx| {
            multi_workspace.update(cx, |multi_workspace, cx| {
                if multi_workspace.sidebar_open() {
                    multi_workspace.close_sidebar(window, cx);
                }
            });
        });
    }
}

fn open_drawer<P: Panel>(
    workspace: &mut Workspace,
    chat: &Entity<P>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let position = chat.read(cx).position(window, cx);
    workspace.dock_at_position(position).update(cx, |dock, cx| {
        if let Some(index) = dock.panel_index_for_type::<P>()
            && dock.active_panel_index() != Some(index)
        {
            dock.activate_panel(index, window, cx);
        }
        if !dock.is_open() {
            dock.set_open(true, window, cx);
        }
    });
    set_zoomed(chat, false, window, cx);
}

/// Zoom through the panel's own events, so the dock and the workspace's
/// `zoomed` bookkeeping stay in step exactly as they do for the zoom button.
fn set_zoomed<P: Panel>(chat: &Entity<P>, zoomed: bool, window: &Window, cx: &mut App) {
    if chat.read(cx).is_zoomed(window, cx) == zoomed {
        return;
    }
    chat.update(cx, |_, cx| {
        cx.emit(if zoomed {
            PanelEvent::ZoomIn
        } else {
            PanelEvent::ZoomOut
        });
    });
}

fn has_center_items(workspace: &Workspace, cx: &App) -> bool {
    workspace
        .panes()
        .iter()
        .any(|pane| pane.read(cx).items_len() > 0)
}

/// Status bar toggle, hideable through `paddleboard_ui.canvas_status` like its
/// siblings.
pub struct CanvasStatusItem {
    workspace: gpui::WeakEntity<Workspace>,
}

impl CanvasStatusItem {
    pub fn new(workspace: &Workspace, _cx: &mut Context<Self>) -> Self {
        Self {
            workspace: workspace.weak_handle(),
        }
    }
}

impl Render for CanvasStatusItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !paddleboard_ui::PaddleboardUiSettings::get(cx).canvas_status {
            return gpui::Empty.into_any_element();
        }

        let active = self
            .workspace
            .upgrade()
            .is_some_and(|workspace| is_canvas(&workspace, cx));

        IconButton::new("canvas-status", IconName::Chat)
            .icon_size(IconSize::Small)
            .icon_color(Color::Accent)
            .selected_icon_color(Color::Accent)
            .toggle_state(active)
            .tooltip(Tooltip::text(if active {
                "Canvas mode on — click to restore the full layout"
            } else {
                "Canvas mode: put the chat first, with files in a drawer"
            }))
            .on_click(|_, window, cx| {
                window.dispatch_action(
                    paddleboard_actions::canvas::ToggleCanvasMode.boxed_clone(),
                    cx,
                );
            })
            .into_any_element()
    }
}

impl workspace::StatusItemView for CanvasStatusItem {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn workspace::ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn hide_setting(&self, _cx: &App) -> Option<workspace::HideStatusItem> {
        Some(workspace::HideStatusItem::new(|settings| {
            settings
                .paddleboard_ui
                .get_or_insert_default()
                .canvas_status = Some(false);
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs::FakeFs;
    use gpui::{Focusable as _, TestAppContext, VisualTestContext};
    use project::Project;
    use settings::SettingsStore;
    use workspace::dock::DockPosition;
    use workspace::dock::test::TestPanel;
    use workspace::item::test::TestItem;

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            cx.set_global(db::AppDatabase::test_new());
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            init(cx);
        });
    }

    async fn workspace_with_chat(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Workspace>,
        Entity<TestPanel>,
        Entity<TestPanel>,
        &mut VisualTestContext,
    ) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let project = Project::test(fs, [], cx).await;
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
        let (chat, other) = workspace.update_in(cx, |workspace, window, cx| {
            let chat = cx.new(|cx| TestPanel::new_flexible(DockPosition::Left, 100, cx));
            let other = cx.new(|cx| TestPanel::new(DockPosition::Right, 100, cx));
            workspace.add_panel(chat.clone(), window, cx);
            workspace.add_panel(other.clone(), window, cx);
            workspace
                .right_dock()
                .update(cx, |dock, cx| dock.set_open(true, window, cx));
            (chat, other)
        });
        (workspace, chat, other, cx)
    }

    fn toggle(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        workspace.update_in(cx, |workspace, window, cx| {
            toggle_in_workspace::<TestPanel>(workspace, window, cx);
        });
        cx.run_until_parked();
    }

    fn open_item(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<TestItem> {
        let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
        let item = pane.update_in(cx, |pane, window, cx| {
            let item = cx.new(TestItem::new);
            pane.add_item(Box::new(item.clone()), true, true, None, window, cx);
            item
        });
        cx.run_until_parked();
        item
    }

    fn chat_zoomed(chat: &Entity<TestPanel>, cx: &mut VisualTestContext) -> bool {
        chat.read_with(cx, |chat, _| chat.zoomed)
    }

    #[gpui::test]
    async fn test_entering_with_no_files_fills_the_window_with_chat(cx: &mut TestAppContext) {
        let (workspace, chat, _other, cx) = workspace_with_chat(cx).await;

        toggle(&workspace, cx);

        assert!(cx.update(|_, cx| is_canvas(&workspace, cx)));
        assert!(chat_zoomed(&chat, cx));
        workspace.read_with(cx, |workspace, cx| {
            assert!(workspace.left_dock().read(cx).is_open());
            assert!(!workspace.right_dock().read(cx).is_open());
            assert!(!workspace.bottom_dock().read(cx).is_open());
        });
    }

    #[gpui::test]
    async fn test_opening_a_file_opens_the_drawer_beside_chat(cx: &mut TestAppContext) {
        let (workspace, chat, _other, cx) = workspace_with_chat(cx).await;
        toggle(&workspace, cx);

        open_item(&workspace, cx);

        assert!(!chat_zoomed(&chat, cx));
        workspace.read_with(cx, |workspace, cx| {
            assert!(workspace.left_dock().read(cx).is_open());
            let size = workspace
                .left_dock()
                .read(cx)
                .stored_panel_size_state(&chat)
                .and_then(|state| state.flex);
            assert_eq!(size, Some(CHAT_FLEX));
        });
    }

    #[gpui::test]
    async fn test_focusing_the_drawer_while_chat_is_zoomed_keeps_chat_open(
        cx: &mut TestAppContext,
    ) {
        let (workspace, chat, _other, cx) = workspace_with_chat(cx).await;
        toggle(&workspace, cx);
        open_item(&workspace, cx);

        // Close the drawer with the panel's own zoom, then focus the file, which
        // makes the workspace close the zoomed dock.
        chat.update(cx, |_, cx| cx.emit(PanelEvent::ZoomIn));
        cx.run_until_parked();
        assert!(chat_zoomed(&chat, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            let pane = workspace.active_pane().clone();
            window.focus(&pane.read(cx).focus_handle(cx), cx);
        });
        cx.run_until_parked();

        assert!(!chat_zoomed(&chat, cx));
        workspace.read_with(cx, |workspace, cx| {
            assert!(workspace.left_dock().read(cx).is_open());
        });
    }

    #[gpui::test]
    async fn test_closing_the_last_file_gives_chat_the_window_back(cx: &mut TestAppContext) {
        let (workspace, chat, _other, cx) = workspace_with_chat(cx).await;
        toggle(&workspace, cx);
        open_item(&workspace, cx);
        assert!(!chat_zoomed(&chat, cx));

        let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
        pane.update_in(cx, |pane, window, cx| {
            pane.close_all_items(&Default::default(), window, cx)
                .detach_and_log_err(cx);
        });
        cx.run_until_parked();

        assert!(chat_zoomed(&chat, cx));
    }

    #[gpui::test]
    async fn test_exiting_restores_the_previous_layout(cx: &mut TestAppContext) {
        let (workspace, chat, _other, cx) = workspace_with_chat(cx).await;
        let before = workspace.read_with(cx, |workspace, cx| {
            (
                workspace.left_dock().read(cx).is_open(),
                workspace.right_dock().read(cx).is_open(),
                workspace
                    .left_dock()
                    .read(cx)
                    .stored_panel_size_state(&chat),
            )
        });

        toggle(&workspace, cx);
        open_item(&workspace, cx);
        toggle(&workspace, cx);

        assert!(!cx.update(|_, cx| is_canvas(&workspace, cx)));
        assert!(!chat_zoomed(&chat, cx));
        let after = workspace.read_with(cx, |workspace, cx| {
            (
                workspace.left_dock().read(cx).is_open(),
                workspace.right_dock().read(cx).is_open(),
                workspace
                    .left_dock()
                    .read(cx)
                    .stored_panel_size_state(&chat),
            )
        });
        assert_eq!(before, after);
    }

    #[gpui::test]
    async fn test_entering_before_the_chat_panel_loads_applies_when_it_arrives(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let project = Project::test(fs, [], cx).await;
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

        toggle(&workspace, cx);
        let chat = workspace.update_in(cx, |workspace, window, cx| {
            let chat = cx.new(|cx| TestPanel::new_flexible(DockPosition::Left, 100, cx));
            workspace.add_panel(chat.clone(), window, cx);
            chat
        });
        cx.run_until_parked();

        assert!(chat_zoomed(&chat, cx));
        workspace.read_with(cx, |workspace, cx| {
            assert!(workspace.left_dock().read(cx).is_open());
        });
    }
}
