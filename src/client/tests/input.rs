use super::{
    MockSink, buffer_row, click_mouse, dock_item, draw_dock, press_key, sample_snapshot,
    sample_window, two_space_snapshot,
};
use crate::client::app::{ClientApp, neighbouring_space};
use crate::client::dock::layout_dock_items;
use crate::client::model::{
    ConfirmTarget, DockItemAction, HintAction, HitRegion, KeyRoute, MenuAction, MenuKind,
    PrefixKey, desktop_hint_entries, layout_hint_card,
};
use crate::protocol::{ClientMessage, RectDto, SessionSnapshot, SnapSlot, SpaceSnapshot};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton};
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};

#[test]
fn focused_window_owns_every_key() {
    let win = sample_window(1, RectDto::new(2, 1, 40, 12), 1, false);
    let mut snap = sample_snapshot(vec![win]);
    snap.spaces[0].focused_window = Some(1);
    let app = ClientApp::new(snap);
    assert_eq!(app.key_route(), KeyRoute::Window);

    // Blurring the window hands the keyboard to the desktop.
    let mut snap = sample_snapshot(vec![sample_window(1, RectDto::new(2, 1, 40, 12), 1, false)]);
    snap.spaces[0].focused_window = None;
    let app = ClientApp::new(snap);
    assert_eq!(app.key_route(), KeyRoute::Desktop);

    // Modal states take precedence over both.
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(
        1,
        RectDto::new(2, 1, 40, 12),
        1,
        false,
    )]));
    app.open_main_menu(Rect::new(0, 0, 120, 36));
    assert_eq!(app.key_route(), KeyRoute::Menu);
    app.close_menu();
    app.open_confirm_dialog(1, Rect::new(0, 0, 120, 36));
    assert_eq!(app.key_route(), KeyRoute::Dialog);
}

#[test]
fn space_cycling_wraps_and_rename_is_modal() {
    let snapshot = two_space_snapshot();
    let next = neighbouring_space(&snapshot, 1).unwrap();
    assert_eq!(next, 2);
    let back = neighbouring_space(&snapshot, 1).and_then(|_| {
        let mut shifted = snapshot.clone();
        shifted.active_space = 2;
        neighbouring_space(&shifted, 1)
    });
    assert_eq!(back, Some(1));

    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(snapshot);
    app.open_main_menu(area);
    assert_eq!(app.key_route(), KeyRoute::Menu);

    app.open_rename_prompt(2);
    assert_eq!(app.key_route(), KeyRoute::Rename);
    assert!(
        app.menu().is_none(),
        "opening the prompt dismisses the menu"
    );
    let prompt = app.rename().unwrap();
    assert_eq!(prompt.space, 2);
    assert_eq!(prompt.buffer, "build");

    app.close_rename();
    assert_eq!(app.key_route(), KeyRoute::Window);
}

#[test]
fn desktop_hint_lists_only_the_shortcuts_that_work() {
    let empty = desktop_hint_entries(true, false);
    assert!(empty.iter().any(|(key, _, _)| *key == "n"));
    assert!(empty.iter().any(|(key, _, _)| *key == "m"));
    assert!(!empty.iter().any(|(key, _, _)| *key == "Enter"));
    assert!(!empty.iter().any(|(key, _, _)| *key == "Delete"));

    // Minimized windows without selection omit Delete so clicking cannot silently close a window.
    let hidden_unselected = desktop_hint_entries(false, false);
    assert!(hidden_unselected.iter().any(|(key, _, _)| *key == "Enter"));
    assert!(!hidden_unselected.iter().any(|(key, _, _)| *key == "Delete"));
    assert!(hidden_unselected.iter().any(|(key, _, _)| *key == "q"));

    // Selecting a minimized window exposes Delete.
    let hidden_selected = desktop_hint_entries(false, true);
    assert!(hidden_selected.iter().any(|(key, _, _)| *key == "Delete"));
}

#[test]
fn hint_card_rows_are_clickable_targets() {
    let area = Rect::new(0, 0, 120, 36);

    // Empty desktop: only creation, menu and detach rows are offered.
    let card = layout_hint_card(true, false, area).expect("hint card fits");
    assert_eq!(
        card.action_at(card.x + 4, card.rows[0].y),
        Some(HintAction::NewWindow)
    );
    assert_eq!(
        card.action_at(card.x + 4, card.rows[1].y),
        Some(HintAction::OpenMenu)
    );
    assert_eq!(
        card.action_at(card.x + 4, card.rows[2].y),
        Some(HintAction::Detach)
    );
    // Borders are not actions.
    assert_eq!(card.action_at(card.x, card.rows[0].y), None);
    assert_eq!(card.action_at(card.x + 4, card.y), None);

    // Hidden windows expose selection and activation; CloseSelected appears once selected.
    let card = layout_hint_card(false, false, area).expect("hint card fits");
    let actions: Vec<HintAction> = card.rows.iter().map(|row| row.action).collect();
    assert!(actions.contains(&HintAction::SelectWindow));
    assert!(actions.contains(&HintAction::ActivateWindow));
    assert!(!actions.contains(&HintAction::CloseSelected));

    let card_selected = layout_hint_card(false, true, area).expect("hint card fits");
    let selected_actions: Vec<HintAction> = card_selected.rows.iter().map(|r| r.action).collect();
    assert!(selected_actions.contains(&HintAction::CloseSelected));

    // The client hit test routes clicks on the card to the desktop hint region.
    let mut win = sample_window(1, RectDto::new(2, 1, 40, 12), 1, true);
    win.minimized = true;
    let snap = sample_snapshot(vec![win]);
    let app = ClientApp::new(snap);
    let card = app.hint_card(area).expect("hint card for hidden windows");
    assert_eq!(
        app.hit_test(card.x + 4, card.rows[0].y, area),
        HitRegion::DesktopHint(card.rows[0].action)
    );
}

#[test]
fn desktop_navigation_cycles_windows_and_activates_selection() {
    let area = Rect::new(0, 0, 120, 36);
    let win1 = sample_window(1, RectDto::new(2, 1, 30, 10), 1, false);
    let win2 = sample_window(2, RectDto::new(30, 4, 30, 10), 2, true);
    let mut snap = sample_snapshot(vec![win1, win2]);
    snap.spaces[0].focused_window = None;
    let mut app = ClientApp::new(snap);
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    app.desktop_cycle_selection(1);
    assert_eq!(app.desktop_selected(), Some(1));
    app.desktop_cycle_selection(1);
    assert_eq!(app.desktop_selected(), Some(2));
    app.desktop_cycle_selection(1);
    assert_eq!(app.desktop_selected(), Some(1));
    app.desktop_cycle_selection(-1);
    assert_eq!(app.desktop_selected(), Some(2));

    // Restoring a minimized selection is not the same as focusing it.
    assert_eq!(
        app.desktop_activate(),
        Some(ClientMessage::SetMinimized {
            id: 2,
            minimized: false
        })
    );
    app.set_desktop_selected(Some(1));
    assert_eq!(
        app.desktop_activate(),
        Some(ClientMessage::FocusWindow { id: 1 })
    );
}

#[test]
fn topmost_window_is_scoped_to_the_active_space() {
    let snapshot = two_space_snapshot();
    let app = ClientApp::new(snapshot);
    // Window 2 (higher z_order) lives on space 2, but space 1 is active.
    assert_eq!(app.topmost_in_active_space(), Some(1));
    assert_ne!(app.topmost_in_active_space(), Some(2));

    let mut moved = two_space_snapshot();
    moved.active_space = 2;
    let app = ClientApp::new(moved);
    assert_eq!(app.topmost_in_active_space(), Some(2));
}

#[test]
fn close_selected_never_targets_another_space() {
    // Active space 1, all windows minimized, no selection: the hint card must not fall back to
    // the globally topmost window (which lives on space 2).
    let mut snapshot = two_space_snapshot();
    snapshot.spaces[0].focused_window = None;
    for win in &mut snapshot.windows {
        win.minimized = true;
    }
    let app = ClientApp::new(snapshot);
    assert_eq!(app.desktop_selected(), None);
    assert_eq!(app.topmost_in_active_space(), Some(1));
}

#[test]
fn desktop_selection_is_dropped_when_it_leaves_the_active_space() {
    let mut app = ClientApp::new(two_space_snapshot());
    app.set_desktop_selected(Some(2)); // lives on space 2, space 1 active
    let snap = app.snapshot.clone();
    app.apply_snapshot(snap);
    assert_eq!(app.desktop_selected(), None);
}

#[test]
fn paste_is_routed_by_modal_state_not_just_window_focus() {
    let sink = MockSink::default();
    let mut app = ClientApp::new(two_space_snapshot());

    // Focused window receives paste directly.
    app.handle_paste("hello", &sink).unwrap();
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 1,
            data: b"hello".to_vec(),
        }]
    );

    // Rename prompt captures single-line paste and swallows control characters without leaking to PTY.
    app.open_rename_prompt(1);
    app.handle_paste("BUILD\n\x07", &sink).unwrap();
    assert!(sink.take().is_empty());
    let prompt = app.rename().unwrap();
    assert_eq!(prompt.buffer, "BUILD");
    assert!(!prompt.pristine);

    // Confirmation dialog swallows paste completely.
    app.close_rename();
    app.open_quit_dialog(Rect::new(0, 0, 120, 36));
    app.handle_paste("rm -rf", &sink).unwrap();
    assert!(sink.take().is_empty());
}

#[test]
fn alt_space_opens_the_menu_on_desktop_route() {
    let sink = MockSink::default();
    let mut app = ClientApp::new({
        let mut s = sample_snapshot(vec![sample_window(1, RectDto::new(2, 1, 40, 12), 1, false)]);
        s.spaces[0].focused_window = None;
        s
    });
    assert_eq!(app.key_route(), KeyRoute::Desktop);

    app.handle_key_event(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::ALT),
        &sink,
        Size::new(120, 36),
    )
    .unwrap();
    assert!(app.menu().is_some());
    assert_eq!(app.key_route(), KeyRoute::Menu);
    assert!(sink.take().is_empty());
}

#[test]
fn middle_click_closes_dock_windows_and_spaces_safely() {
    let area = Rect::new(0, 0, 120, 36);
    let bar_y = area.height - 1;
    let sink = MockSink::default();

    let mut idle_win = sample_window(1, RectDto::new(2, 1, 30, 10), 1, false);
    idle_win.busy = false;
    let mut busy_win = sample_window(2, RectDto::new(10, 3, 30, 10), 2, false);
    busy_win.busy = true;

    let mut snap = SessionSnapshot {
        session_name: "default".to_string(),
        desktop_cols: 120,
        desktop_rows: 36,
        active_space: 1,
        spaces: vec![
            SpaceSnapshot {
                id: 1,
                name: "1".to_string(),
                focused_window: Some(2),
                window_count: 2,
                busy_count: 1,
                alert_count: 0,
            },
            SpaceSnapshot {
                id: 2,
                name: "empty".to_string(),
                focused_window: None,
                window_count: 0,
                busy_count: 0,
                alert_count: 0,
            },
        ],
        available_shells: Vec::new(),
        windows: vec![idle_win, busy_win],
    };

    let mut app = ClientApp::new(snap.clone());
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    // Middle-click idle window pill -> closes immediately.
    let w1_x = dock_item(&app, DockItemAction::Window(1)).x;
    click_mouse(&mut app, MouseButton::Middle, w1_x + 1, bar_y, area, &sink);
    assert!(app.dialog().is_none());
    assert_eq!(sink.take(), vec![ClientMessage::CloseWindow { id: 1 }]);

    // Middle-click busy window pill -> opens confirmation dialog.
    let w2_x = dock_item(&app, DockItemAction::Window(2)).x;
    click_mouse(&mut app, MouseButton::Middle, w2_x + 1, bar_y, area, &sink);
    assert!(sink.take().is_empty());
    assert_eq!(
        app.dialog().map(|d| d.target),
        Some(ConfirmTarget::Window(2))
    );
    app.close_dialog();

    // Middle-click empty space chip -> closes immediately.
    let s2_x = dock_item(&app, DockItemAction::Space(2)).x;
    click_mouse(&mut app, MouseButton::Middle, s2_x + 1, bar_y, area, &sink);
    assert!(app.dialog().is_none());
    assert_eq!(sink.take(), vec![ClientMessage::CloseSpace { id: 2 }]);

    // Middle-click populated space chip -> opens confirmation dialog.
    let s1_x = dock_item(&app, DockItemAction::Space(1)).x;
    click_mouse(&mut app, MouseButton::Middle, s1_x + 1, bar_y, area, &sink);
    assert!(sink.take().is_empty());
    assert_eq!(
        app.dialog().map(|d| d.target),
        Some(ConfirmTarget::Space(1))
    );
    app.close_dialog();

    // Middle-click the last remaining space chip -> ignored.
    snap.spaces.retain(|s| s.id == 1);
    let mut single_space_app = ClientApp::new(snap);
    single_space_app.set_dock_items(layout_dock_items(&single_space_app.snapshot, area));
    let only_space_x = dock_item(&single_space_app, DockItemAction::Space(1)).x;
    click_mouse(
        &mut single_space_app,
        MouseButton::Middle,
        only_space_x + 1,
        bar_y,
        area,
        &sink,
    );
    assert!(single_space_app.dialog().is_none());
    assert!(sink.take().is_empty());
}

#[test]
fn desktop_shortcuts_work_with_shift_and_distant_clicks_do_not_double_click() {
    let area = Rect::new(0, 0, 120, 36);
    let size = Size::new(area.width, area.height);
    let sink = MockSink::default();
    let mut snap = two_space_snapshot();
    snap.spaces[0].focused_window = None;
    let mut app = ClientApp::new(snap);

    // Shift+'2' (e.g. AZERTY) switches to space 2 on desktop route.
    press_key(
        &mut app,
        KeyCode::Char('2'),
        KeyModifiers::SHIFT,
        size,
        &sink,
    );
    assert_eq!(sink.take(), vec![ClientMessage::SwitchSpace { id: 2 }]);

    // Two clicks far apart on empty desktop do NOT trigger double-click CreateWindow.
    click_mouse(&mut app, MouseButton::Left, 60, 20, area, &sink);
    click_mouse(&mut app, MouseButton::Left, 90, 20, area, &sink);
    assert!(sink.take().is_empty());

    // Two clicks at the same spot spawn a window.
    click_mouse(&mut app, MouseButton::Left, 90, 20, area, &sink);
    assert!(
        sink.take()
            .iter()
            .any(|m| matches!(m, ClientMessage::CreateWindow { .. }))
    );
}

#[test]
fn exited_focused_window_dismisses_on_enter_esc_or_q() {
    let sink = MockSink::default();
    let size = Size::new(100, 30);
    let mut win = sample_window(1, RectDto::new(2, 1, 50, 15), 1, false);
    win.exited = true;
    win.exit_code = Some(1);
    let mut app = ClientApp::new(sample_snapshot(vec![win]));

    // Ordinary keys are ignored on a dead PTY; Enter/Esc/q dismiss the window.
    press_key(
        &mut app,
        KeyCode::Char('a'),
        KeyModifiers::NONE,
        size,
        &sink,
    );
    assert!(sink.take().is_empty());

    for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('q')] {
        press_key(&mut app, code, KeyModifiers::NONE, size, &sink);
        assert_eq!(sink.take(), vec![ClientMessage::CloseWindow { id: 1 }]);
    }
}

#[test]
fn window_prefix_chords_toggle_double_tap_and_desktop_separation() {
    let sink = MockSink::default();
    let area = Rect::new(0, 0, 120, 36);
    let size = Size::new(120, 36);
    let win1 = sample_window(1, RectDto::new(2, 1, 50, 18), 1, false);
    let win2 = sample_window(2, RectDto::new(56, 1, 50, 18), 2, false);
    let mut app = ClientApp::new(sample_snapshot(vec![win1, win2]));
    assert!(app.prefix_enabled());
    assert!(!app.prefix_armed());

    // Prefix arming intercepts Ctrl+B in a focused window and shows `^B …` in the dock.
    let ctrl_b = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    assert!(app.prefix_armed());
    assert!(sink.take().is_empty());

    let mut buf = Buffer::empty(area);
    app.set_dock_items(layout_dock_items(&app.snapshot, area));
    draw_dock(&mut buf, area, &app);
    let dock_row = buffer_row(&buf, 0, area.width, area.height - 1);
    assert!(dock_row.contains("^B …"), "dock row: {dock_row}");

    // Second Ctrl+B sends literal 0x02 to the focused window and disarms.
    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    assert!(!app.prefix_armed());
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 2,
            data: vec![0x02],
        }]
    );

    // Prefix + c creates a new window; Prefix + n cycles window focus; Prefix + Left snaps left.
    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    press_key(
        &mut app,
        KeyCode::Char('c'),
        KeyModifiers::NONE,
        size,
        &sink,
    );
    assert!(matches!(
        sink.take().as_slice(),
        [ClientMessage::CreateWindow { .. }]
    ));

    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    press_key(
        &mut app,
        KeyCode::Char('n'),
        KeyModifiers::NONE,
        size,
        &sink,
    );
    assert_eq!(sink.take(), vec![ClientMessage::FocusWindow { id: 1 }]);

    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    press_key(&mut app, KeyCode::Left, KeyModifiers::NONE, size, &sink);
    assert_eq!(
        sink.take(),
        vec![ClientMessage::SnapWindow {
            id: 2,
            slot: SnapSlot::Left,
            desktop_cols: 120,
            desktop_rows: 36,
        }]
    );

    // Prefix + P toggles passthrough (raw) mode; Ctrl+B then passes straight to the PTY.
    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    press_key(
        &mut app,
        KeyCode::Char('P'),
        KeyModifiers::SHIFT,
        size,
        &sink,
    );
    assert!(!app.prefix_enabled());
    assert!(!app.prefix_armed());

    let mut raw_buf = Buffer::empty(area);
    draw_dock(&mut raw_buf, area, &app);
    let raw_dock = buffer_row(&raw_buf, 0, area.width, area.height - 1);
    assert!(raw_dock.contains("RAW"), "raw dock: {raw_dock}");

    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 2,
            data: vec![0x02],
        }]
    );

    // Main menu exposes the toggle and re-enables prefix shortcuts.
    app.open_main_menu(area);
    let items = app.session_menu_items();
    assert!(items.iter().any(
        |i| i.action_ref() == Some(&MenuAction::TogglePrefixShortcuts)
            && i.label.contains("Off (raw)")
    ));
    app.dispatch_menu_action(MenuAction::TogglePrefixShortcuts, area, &sink)
        .unwrap();
    assert!(app.prefix_enabled());
    let enabled_items = app.session_menu_items();
    assert!(enabled_items.iter().any(|i| i.action_ref()
        == Some(&MenuAction::TogglePrefixShortcuts)
        && i.label.contains("Window shortcuts: Ctrl+B")));

    // Desktop route no longer intercepts Ctrl+B (bare shortcuts already work on desktop).
    app.snapshot.spaces[0].focused_window = None;
    assert_eq!(app.key_route(), KeyRoute::Desktop);
    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    assert!(app.menu().is_none());
    assert!(!app.prefix_armed());
    assert!(sink.take().is_empty());

    // Custom --prefix (e.g. Ctrl+A) works identically and leaves Ctrl+B untouched.
    let mut custom = ClientApp::with_options(
        sample_snapshot(vec![sample_window(1, RectDto::new(2, 1, 50, 18), 1, false)]),
        None,
        Some("ctrl-a".parse::<PrefixKey>().unwrap()),
    );
    custom.handle_key_event(ctrl_b, &sink, size).unwrap();
    assert!(!custom.prefix_armed());
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 1,
            data: vec![0x02],
        }]
    );
    let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    custom.handle_key_event(ctrl_a, &sink, size).unwrap();
    assert!(custom.prefix_armed());
    custom.handle_key_event(ctrl_a, &sink, size).unwrap();
    assert!(!custom.prefix_armed());
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 1,
            data: vec![0x01],
        }]
    );

    // `Prefix ?` opens the centered shortcut reference overlay and scrolls on compact screens.
    let compact = Size::new(80, 12);
    custom.handle_key_event(ctrl_a, &sink, compact).unwrap();
    press_key(
        &mut custom,
        KeyCode::Char('?'),
        KeyModifiers::SHIFT,
        compact,
        &sink,
    );
    let help = custom.menu().expect("help overlay should open");
    assert_eq!(help.kind, MenuKind::Help);
    assert_eq!(help.items[0].label, "Window shortcuts (Ctrl+A)");
    assert!(help.can_scroll_down());

    press_key(
        &mut custom,
        KeyCode::Down,
        KeyModifiers::NONE,
        compact,
        &sink,
    );
    assert_eq!(custom.menu().unwrap().scroll_offset, 1);

    press_key(
        &mut custom,
        KeyCode::Esc,
        KeyModifiers::NONE,
        compact,
        &sink,
    );
    assert!(custom.menu().is_none());

    // Bare `?` on desktop and `Keyboard shortcuts…` in the session menu open the same overlay.
    custom.snapshot.spaces[0].focused_window = None;
    press_key(
        &mut custom,
        KeyCode::Char('?'),
        KeyModifiers::SHIFT,
        size,
        &sink,
    );
    assert_eq!(custom.menu().map(|m| m.kind), Some(MenuKind::Help));
    custom.close_menu();

    assert!(
        custom
            .session_menu_items()
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::ShowShortcutsHelp))
    );
    custom
        .dispatch_menu_action(MenuAction::ShowShortcutsHelp, area, &sink)
        .unwrap();
    assert_eq!(custom.menu().map(|m| m.kind), Some(MenuKind::Help));
}
