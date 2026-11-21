use super::{MockSink, draw_dock, sample_snapshot, sample_window, two_space_snapshot};
use crate::client::app::{ClientApp, close_needs_confirmation, neighbouring_space};
use crate::client::dock::layout_dock_items;
use crate::client::model::{
    ConfirmDialog, ConfirmTarget, DockItemAction, HintAction, HitRegion, KeyRoute, MenuAction,
    MenuKind, MenuRow, PrefixKey, desktop_hint_entries, layout_hint_card,
};
use crate::client::render::{render_dialog, render_menu, render_rename_prompt};
use crate::protocol::{ClientMessage, RectDto, SessionSnapshot, SnapSlot, SpaceSnapshot};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::Modifier;

#[test]
fn focused_window_owns_every_key() {
    let win = sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    let mut snap = sample_snapshot(vec![win]);
    snap.spaces[0].focused_window = Some(1);
    let app = ClientApp::new(snap);
    assert_eq!(app.key_route(), KeyRoute::Window);

    // Blurring the window hands the keyboard to the desktop.
    let mut snap = sample_snapshot(vec![sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        },
        1,
        false,
    )]);
    snap.spaces[0].focused_window = None;
    let app = ClientApp::new(snap);
    assert_eq!(app.key_route(), KeyRoute::Desktop);

    // Modal states take precedence over both.
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        },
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
    let mut win = sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        },
        1,
        true,
    );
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
fn close_asks_for_confirmation_only_while_a_process_runs() {
    let mut win = sample_window(
        3,
        RectDto {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    assert!(!close_needs_confirmation(&win));

    win.busy = true;
    assert!(close_needs_confirmation(&win));

    win.exited = true;
    assert!(!close_needs_confirmation(&win));

    // An idle shell never prompts.
    win.busy = false;
    win.exited = false;
    assert!(!close_needs_confirmation(&win));
}

#[test]
fn desktop_navigation_cycles_windows_and_activates_selection() {
    let area = Rect::new(0, 0, 120, 36);
    let win1 = sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 30,
            height: 10,
        },
        1,
        false,
    );
    let win2 = sample_window(
        2,
        RectDto {
            x: 30,
            y: 4,
            width: 30,
            height: 10,
        },
        2,
        true,
    );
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
fn confirm_dialog_is_modal_and_reports_its_actions() {
    let area = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(
        5,
        RectDto {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    win.busy = true;
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.open_confirm_dialog(5, area);

    let dialog = app.dialog().unwrap();
    assert_eq!(dialog.target, ConfirmTarget::Window(5));
    assert_eq!(dialog.selected, ConfirmDialog::CANCEL);
    assert!(dialog.contains(dialog.x + 2, dialog.y + 2));

    let cancel_row = dialog.item_row(ConfirmDialog::CANCEL);
    let close_row = dialog.item_row(ConfirmDialog::CONFIRM);
    assert_eq!(
        dialog.action_at(dialog.x + 2, cancel_row),
        Some(ConfirmDialog::CANCEL)
    );
    assert_eq!(
        dialog.action_at(dialog.x + 2, close_row),
        Some(ConfirmDialog::CONFIRM)
    );
    assert_eq!(dialog.action_at(0, 0), None);
}

#[test]
fn quitting_the_session_asks_first() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(two_space_snapshot());
    app.open_quit_dialog(area);

    let dialog = app.dialog().unwrap();
    assert_eq!(dialog.target, ConfirmTarget::QuitAll);
    assert_eq!(dialog.heading, "Quit tuidesk?");
    assert_eq!(dialog.confirm_label, "Quit Anyway");
    assert!(dialog.message.contains("2 spaces"));
    assert_eq!(dialog.selected, ConfirmDialog::CANCEL);

    // Confirming only sets the quit flags; nothing is sent to the daemon yet.
    let message = app.apply_confirm_target(ConfirmTarget::QuitAll);
    assert!(message.is_none());
    assert!(app.should_quit_daemon());
    assert!(app.should_detach());

    // Cancelling leaves the session alone.
    let mut app = ClientApp::new(two_space_snapshot());
    app.open_quit_dialog(area);
    app.close_dialog();
    assert!(!app.should_quit_daemon());
    assert!(!app.should_detach());
}

#[test]
fn every_destructive_action_routes_through_a_dialog() {
    let area = Rect::new(0, 0, 120, 36);
    let mut busy = sample_window(
        7,
        RectDto {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    busy.busy = true;
    let mut app = ClientApp::new(sample_snapshot(vec![busy]));
    app.open_confirm_dialog(7, area);
    assert_eq!(
        app.dialog().map(|d| d.target),
        Some(ConfirmTarget::Window(7))
    );

    let mut app = ClientApp::new(two_space_snapshot());
    app.open_close_space_dialog(2, area);
    assert_eq!(
        app.dialog().map(|d| d.target),
        Some(ConfirmTarget::Space(2))
    );

    let mut app = ClientApp::new(two_space_snapshot());
    app.open_quit_dialog(area);
    assert_eq!(app.dialog().map(|d| d.target), Some(ConfirmTarget::QuitAll));

    // All three share the same accepted-action mapping.
    assert_eq!(
        app.apply_confirm_target(ConfirmTarget::Window(7)),
        Some(ClientMessage::CloseWindow { id: 7 })
    );
    assert_eq!(
        app.apply_confirm_target(ConfirmTarget::Space(2)),
        Some(ClientMessage::CloseSpace { id: 2 })
    );
}

#[test]
fn closing_a_non_empty_space_asks_first() {
    let area = Rect::new(0, 0, 120, 36);
    let mut snapshot = two_space_snapshot();
    snapshot.active_space = 2;
    snapshot.spaces[1].window_count = 3;
    let mut app = ClientApp::new(snapshot);
    app.open_close_space_dialog(2, area);

    let dialog = app.dialog().unwrap();
    assert_eq!(dialog.target, ConfirmTarget::Space(2));
    assert!(dialog.heading.contains("build"));
    assert!(dialog.message.contains('3'));
    assert_eq!(dialog.selected, ConfirmDialog::CANCEL);
    assert_eq!(
        dialog.action_at(dialog.x + 2, dialog.item_row(ConfirmDialog::CONFIRM)),
        Some(ConfirmDialog::CONFIRM)
    );

    // The dialog disappears once the space is gone.
    let mut after = two_space_snapshot();
    after.spaces.retain(|space| space.id != 2);
    after.windows.retain(|win| win.space != 2);
    after.active_space = 1;
    app.apply_snapshot(after);
    assert!(app.dialog().is_none());
}

#[test]
fn main_menu_lists_discovered_shells() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(
        1,
        RectDto {
            x: 4,
            y: 2,
            width: 40,
            height: 12,
        },
        1,
        false,
    )]));
    app.open_main_menu(area);
    let menu = app.menu().unwrap();
    assert!(
        menu.items
            .iter()
            .any(|i| i.action == Some(MenuAction::NewWindowWithShell("/bin/zsh".into())))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.action == Some(MenuAction::Detach))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.action == Some(MenuAction::QuitAll))
    );
}

#[test]
fn pill_menu_actions_target_the_window() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(
        7,
        RectDto {
            x: 4,
            y: 2,
            width: 40,
            height: 12,
        },
        1,
        false,
    )]));
    app.open_pill_menu(7, area, 12);
    let menu = app.menu().unwrap();
    assert_eq!(menu.kind, MenuKind::WindowPill(7));
    assert!(
        menu.items
            .iter()
            .any(|i| i.action == Some(MenuAction::HideWindow(7)))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.action == Some(MenuAction::CloseWindow(7)))
    );
}

// -- Regression tests for the audited defects ------------------------------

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
fn confirm_dialog_survives_a_shrunken_terminal() {
    let large = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(
        5,
        RectDto {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    win.busy = true;
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.open_confirm_dialog(5, large);

    // Shrink 120x36 -> 120x17 (repro for the y+4 out-of-bounds panic).
    let small = Rect::new(0, 0, 120, 17);
    let mut dialog = app.dialog().cloned().unwrap();
    dialog.relayout(small);
    let mut buffer = Buffer::empty(small);
    render_dialog(&mut buffer, small, &dialog, None);

    // Even a pathologically tiny area must not panic.
    let tiny = Rect::new(0, 0, 120, 6);
    let mut d2 = app.dialog().cloned().unwrap();
    d2.relayout(tiny);
    let mut buf2 = Buffer::empty(tiny);
    render_dialog(&mut buf2, tiny, &d2, None);

    // And a dialog that was never relaid out (stale coords) still cannot escape the buffer.
    let stale = app.dialog().cloned().unwrap();
    let mut buf3 = Buffer::empty(small);
    render_dialog(&mut buf3, small, &stale, None);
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
        let mut s = sample_snapshot(vec![sample_window(
            1,
            RectDto {
                x: 2,
                y: 1,
                width: 40,
                height: 12,
            },
            1,
            false,
        )]);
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
fn rename_prompt_accepts_shifted_uppercase_characters() {
    let sink = MockSink::default();
    let mut app = ClientApp::new(two_space_snapshot());
    app.open_rename_prompt(1);
    assert!(app.rename().unwrap().pristine);
    for ch in "BUILD".chars() {
        app.handle_key_event(
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::SHIFT),
            &sink,
            Size::new(120, 36),
        )
        .unwrap();
    }
    let prompt = app.rename().unwrap();
    assert_eq!(prompt.buffer, "BUILD");
    assert!(!prompt.pristine);
    app.handle_key_event(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &sink,
        Size::new(120, 36),
    )
    .unwrap();
    assert!(app.rename().is_none());
    assert_eq!(
        sink.take(),
        vec![ClientMessage::RenameSpace {
            id: 1,
            name: "BUILD".to_string(),
        }]
    );
}

#[test]
fn menu_separators_occupy_their_own_rows_and_align_with_hit_testing() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(
        1,
        RectDto {
            x: 4,
            y: 2,
            width: 40,
            height: 12,
        },
        1,
        false,
    )]));
    app.open_title_menu(1, area, (10, 2));
    let menu = app.menu().unwrap();
    // Title menu has no headers, so the separator before Close gets its own row:
    // Hide (0), Maximize (1), Tile left (2), Tile right (3), Tile top (4), Tile bottom (5),
    // [sep], Close (6) => 8 content rows + 2 border rows = 10.
    assert_eq!(menu.height(), 10);
    let hide_y = menu.visible_row_y(0).unwrap();
    let max_y = menu.visible_row_y(1).unwrap();
    let tile_left_y = menu.visible_row_y(2).unwrap();
    let tile_right_y = menu.visible_row_y(3).unwrap();
    let tile_top_y = menu.visible_row_y(4).unwrap();
    let tile_bottom_y = menu.visible_row_y(5).unwrap();
    let close_y = menu.visible_row_y(6).unwrap();
    assert_eq!(max_y, hide_y + 1);
    assert_eq!(tile_left_y, max_y + 1);
    assert_eq!(tile_right_y, tile_left_y + 1);
    assert_eq!(tile_top_y, tile_right_y + 1);
    assert_eq!(tile_bottom_y, tile_top_y + 1);
    assert_eq!(
        close_y,
        tile_bottom_y + 2,
        "separator occupies a dedicated row"
    );

    let sep_y = tile_bottom_y + 1;
    assert_eq!(menu.item_at(menu.x + 2, sep_y), None);
    assert_eq!(menu.action_at(menu.x + 2, sep_y), None);
    assert_eq!(
        menu.action_at(menu.x + 2, close_y),
        Some(MenuAction::CloseWindow(1))
    );

    let mut buf = Buffer::empty(area);
    render_menu(&mut buf, area, menu, None);
    // Separator line renders cleanly without overwriting adjacent labels.
    assert_eq!(buf[(menu.x + 2, sep_y)].symbol(), "─");
    let close_row: String = (menu.x + 1..menu.x + menu.width - 1)
        .map(|x| buf[(x, close_y)].symbol().to_string())
        .collect();
    assert!(close_row.contains("Close"), "got: {close_row:?}");
    let max_row: String = (menu.x + 1..menu.x + menu.width - 1)
        .map(|x| buf[(x, max_y)].symbol().to_string())
        .collect();
    assert!(max_row.contains("Maximize"), "got: {max_row:?}");
}

#[test]
fn menus_with_headers_omit_separators() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(two_space_snapshot());

    app.open_main_menu(area);
    let main_menu = app.menu().unwrap();
    assert!(
        !main_menu.rows().contains(&MenuRow::Separator),
        "main menu already has headers and must not insert separator lines"
    );

    app.open_pill_menu(1, area, 10);
    let pill_menu = app.menu().unwrap();
    assert!(
        !pill_menu.rows().contains(&MenuRow::Separator),
        "pill menu already has headers and must not insert separator lines"
    );

    app.open_space_menu(1, area, 10);
    let space_menu = app.menu().unwrap();
    assert!(
        !space_menu.rows().contains(&MenuRow::Separator),
        "space menu already has headers and must not insert separator lines"
    );
}

#[test]
fn compact_screen_menu_scrolls_with_keyboard_and_mouse_wheel() {
    let compact = Rect::new(0, 0, 80, 10); // 9 desktop rows -> max 7 visible menu body rows
    let compact_size = Size::new(compact.width, compact.height);
    let sink = MockSink::default();
    let mut app = ClientApp::new(two_space_snapshot());
    app.open_main_menu(compact);

    let menu = app.menu().unwrap();
    assert_eq!(menu.height(), 9);
    assert_eq!(menu.scroll_offset, 0);
    assert!(!menu.can_scroll_up());
    assert!(menu.can_scroll_down());

    // Top render shows down indicator and no up indicator.
    let mut buf = Buffer::empty(compact);
    render_menu(&mut buf, compact, menu, None);
    let ind_x = menu.x + menu.width - 3;
    assert_ne!(buf[(ind_x, menu.y)].symbol(), "▲");
    assert_eq!(buf[(ind_x, menu.y + menu.height() - 1)].symbol(), "▼");

    // Mouse wheel down scrolls the viewport and shifts hit-testing accordingly.
    let top_before = menu.item_at(menu.x + 2, menu.y + 1);
    let scroll_down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: menu.x + 2,
        row: menu.y + 2,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse_event(scroll_down, compact, &sink).unwrap();
    let menu = app.menu().unwrap();
    assert_eq!(menu.scroll_offset, 1);
    assert!(menu.can_scroll_up());
    assert_ne!(menu.item_at(menu.x + 2, menu.y + 1), top_before);

    // Pressing End jumps to the last actionable item (QuitAll) and scrolls it into view.
    app.handle_key_event(
        KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
        &sink,
        compact_size,
    )
    .unwrap();
    let menu = app.menu().unwrap();
    let last_idx = menu.selected.expect("last item selected");
    assert_eq!(menu.items[last_idx].action, Some(MenuAction::QuitAll));
    assert!(
        menu.visible_row_y(last_idx).is_some(),
        "selected last item must be visible inside the scrolled viewport"
    );
    assert!(!menu.can_scroll_down());

    // Rendered scrolled view includes the Quit item and the up scroll indicator.
    let mut scrolled_buf = Buffer::empty(compact);
    render_menu(&mut scrolled_buf, compact, menu, None);
    let quit_y = menu.visible_row_y(last_idx).unwrap();
    let quit_row: String = (menu.x + 1..menu.x + menu.width - 1)
        .map(|x| scrolled_buf[(x, quit_y)].symbol().to_string())
        .collect();
    assert!(quit_row.contains("Quit"), "got: {quit_row:?}");
    assert_eq!(scrolled_buf[(ind_x, menu.y)].symbol(), "▲");
    assert_ne!(
        scrolled_buf[(ind_x, menu.y + menu.height() - 1)].symbol(),
        "▼"
    );
}

#[test]
fn title_menu_has_move_to_space_and_tiling_parity_and_session_menu_lists_all_spaces() {
    let area = Rect::new(0, 0, 120, 36);
    let mut snap = two_space_snapshot();
    // Add a second visible window on space 1 so TileGrid/CascadeWindows are offered.
    let mut extra = sample_window(
        99,
        RectDto {
            x: 10,
            y: 4,
            width: 30,
            height: 10,
        },
        3,
        false,
    );
    extra.space = 1;
    snap.windows.push(extra);
    snap.spaces[0].window_count = 2;
    // Add 6 more spaces so total spaces = 8 (7 other spaces, exceeding the old cap of 5).
    for id in 3..=8u64 {
        snap.spaces.push(SpaceSnapshot {
            id,
            name: format!("sp{id}"),
            focused_window: None,
            window_count: 0,
            busy_count: 0,
            alert_count: 0,
        });
    }

    let mut app = ClientApp::new(snap);

    // Title menu includes Move to space entries, Tile left/right, and separators (headerless).
    app.open_title_menu(1, area, (10, 2));
    let title_menu = app.menu().unwrap();
    assert_eq!(title_menu.kind, MenuKind::WindowTitle(1));
    assert!(
        title_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::TileWindow(1, SnapSlot::Left)))
    );
    assert!(
        title_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::TileWindow(1, SnapSlot::Right)))
    );
    assert!(
        title_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::TileWindow(1, SnapSlot::Top)))
    );
    assert!(
        title_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::TileWindow(1, SnapSlot::Bottom)))
    );
    for space_id in 2..=8u64 {
        assert!(
            title_menu
                .items
                .iter()
                .any(|i| i.action == Some(MenuAction::MoveWindowToSpace(1, space_id))),
            "title menu missing MoveWindowToSpace for space {space_id}"
        );
    }

    // Pill menu also includes Tile left/right/top/bottom and all Move to space entries, with no separators.
    app.open_pill_menu(1, area, 12);
    let pill_menu = app.menu().unwrap();
    assert!(!pill_menu.rows().contains(&MenuRow::Separator));
    assert!(
        pill_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::TileWindow(1, SnapSlot::Left)))
    );
    assert!(
        pill_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::TileWindow(1, SnapSlot::Right)))
    );
    for space_id in 2..=8u64 {
        assert!(
            pill_menu
                .items
                .iter()
                .any(|i| i.action == Some(MenuAction::MoveWindowToSpace(1, space_id)))
        );
    }

    // Main/session menu keeps master+stack, grid & cascade actions and omits per-window Move to space entries
    // (window-specific moves live on the window title-bar and dock-pill context menus).
    app.open_main_menu(area);
    let main_menu = app.menu().unwrap();
    assert!(!main_menu.rows().contains(&MenuRow::Separator));
    assert!(
        main_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::TileMasterStack))
    );
    assert!(
        main_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::TileGrid))
    );
    assert!(
        main_menu
            .items
            .iter()
            .any(|i| i.action == Some(MenuAction::CascadeWindows))
    );
    assert!(
        !main_menu
            .items
            .iter()
            .any(|i| matches!(i.action, Some(MenuAction::MoveWindowToSpace(_, _)))),
        "bottom-left menu must not duplicate Move window to <space> entries"
    );
}

#[test]
fn middle_click_closes_dock_windows_and_spaces_safely() {
    let area = Rect::new(0, 0, 120, 36);
    let bar_y = area.height - 1;
    let sink = MockSink::default();

    let mut idle_win = sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 30,
            height: 10,
        },
        1,
        false,
    );
    idle_win.busy = false;
    let mut busy_win = sample_window(
        2,
        RectDto {
            x: 10,
            y: 3,
            width: 30,
            height: 10,
        },
        2,
        false,
    );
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
    let w1_x = app
        .dock_items()
        .iter()
        .find(|i| i.action == DockItemAction::Window(1))
        .unwrap()
        .x;
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Middle),
            column: w1_x + 1,
            row: bar_y,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(app.dialog().is_none());
    assert_eq!(sink.take(), vec![ClientMessage::CloseWindow { id: 1 }]);

    // Middle-click busy window pill -> opens confirmation dialog.
    let w2_x = app
        .dock_items()
        .iter()
        .find(|i| i.action == DockItemAction::Window(2))
        .unwrap()
        .x;
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Middle),
            column: w2_x + 1,
            row: bar_y,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(sink.take().is_empty());
    assert_eq!(
        app.dialog().map(|d| d.target),
        Some(ConfirmTarget::Window(2))
    );
    app.close_dialog();

    // Middle-click empty space chip -> closes immediately.
    let s2_x = app
        .dock_items()
        .iter()
        .find(|i| i.action == DockItemAction::Space(2))
        .unwrap()
        .x;
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Middle),
            column: s2_x + 1,
            row: bar_y,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(app.dialog().is_none());
    assert_eq!(sink.take(), vec![ClientMessage::CloseSpace { id: 2 }]);

    // Middle-click populated space chip -> opens confirmation dialog.
    let s1_x = app
        .dock_items()
        .iter()
        .find(|i| i.action == DockItemAction::Space(1))
        .unwrap()
        .x;
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Middle),
            column: s1_x + 1,
            row: bar_y,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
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
    let only_space_x = single_space_app
        .dock_items()
        .iter()
        .find(|i| i.action == DockItemAction::Space(1))
        .unwrap()
        .x;
    single_space_app
        .handle_mouse_event(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Middle),
                column: only_space_x + 1,
                row: bar_y,
                modifiers: KeyModifiers::NONE,
            },
            area,
            &sink,
        )
        .unwrap();
    assert!(single_space_app.dialog().is_none());
    assert!(sink.take().is_empty());
}

#[test]
fn rename_prompt_pristine_highlight_and_editing_shortcuts() {
    let sink = MockSink::default();
    let size = Size::new(120, 36);
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(two_space_snapshot());

    // Opening rename prompt starts pristine and renders the initial buffer reversed.
    app.open_rename_prompt(2);
    let prompt = app.rename().unwrap();
    assert_eq!(prompt.buffer, "build");
    assert!(prompt.pristine);

    let mut buf = Buffer::empty(area);
    render_rename_prompt(&mut buf, area, prompt);
    let width = 44u16;
    let x = (area.width - width) / 2;
    let y = (area.height - 1 - 5) / 2;
    assert_eq!(buf[(x + 4, y + 2)].symbol(), "b");
    assert!(
        buf[(x + 4, y + 2)].modifier.contains(Modifier::REVERSED),
        "pristine rename buffer must render reversed"
    );

    // Backspace exits pristine and removes the last character instead of clearing the whole name.
    app.handle_key_event(
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    let prompt = app.rename().unwrap();
    assert_eq!(prompt.buffer, "buil");
    assert!(!prompt.pristine);

    // Once not pristine, typing appends rather than clearing.
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(app.rename().unwrap().buffer, "built");

    // Ctrl+W deletes the last word; typing a second word then pressing Ctrl+W keeps the first.
    for ch in " app".chars() {
        app.handle_key_event(
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            &sink,
            size,
        )
        .unwrap();
    }
    assert_eq!(app.rename().unwrap().buffer, "built app");
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(app.rename().unwrap().buffer, "built ");

    // Ctrl+U clears the entire buffer.
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(app.rename().unwrap().buffer, "");

    // Arrow key exits pristine without erasing, so subsequent typing appends to existing name.
    app.open_rename_prompt(2);
    app.handle_key_event(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert!(!app.rename().unwrap().pristine);
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(app.rename().unwrap().buffer, "build2");
}

#[test]
fn menus_omit_inapplicable_actions_and_click_inside_rename_keeps_it_open() {
    let area = Rect::new(0, 0, 120, 36);
    let sink = MockSink::default();

    // Empty single-space session: no Windows section, no Close space, Quit skips confirmation.
    let mut app = ClientApp::new(sample_snapshot(Vec::new()));
    app.open_main_menu(area);
    let menu = app.menu().unwrap();
    assert!(!menu.items.iter().any(|i| matches!(
        i.action,
        Some(MenuAction::TileGrid | MenuAction::HideAllWindows | MenuAction::FocusDesktop)
    )));

    app.dispatch_menu_action(MenuAction::QuitAll, area, &sink)
        .unwrap();
    assert!(app.dialog().is_none());
    assert!(app.should_quit_daemon());
    assert!(app.should_detach());

    // Single-space context menu omits Close space instead of rendering a disabled item.
    app.open_space_menu(1, area, 10);
    assert!(
        !app.menu()
            .unwrap()
            .items
            .iter()
            .any(|i| matches!(i.action, Some(MenuAction::CloseSpace(_))))
    );

    // Clicking inside the rename box keeps it open; clicking outside dismisses it.
    app.open_rename_prompt(1);
    let (rx, ry, _, _) = crate::client::model::RenamePrompt::layout(area).unwrap();
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rx + 2,
            row: ry + 2,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(app.rename().is_some());

    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(app.rename().is_none());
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
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::SHIFT),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(sink.take(), vec![ClientMessage::SwitchSpace { id: 2 }]);

    // Two clicks far apart on empty desktop do NOT trigger double-click CreateWindow.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 60,
            row: 20,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 90,
            row: 20,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(sink.take().is_empty());

    // Two clicks at the same spot spawn a window.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 90,
            row: 20,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(
        sink.take()
            .iter()
            .any(|m| matches!(m, ClientMessage::CreateWindow { .. }))
    );
}

#[test]
fn open_menu_switches_immediately_on_right_click_and_propagates_client_cwd() {
    let area = Rect::new(0, 0, 120, 36);
    let sink = MockSink::default();
    let rect = RectDto {
        x: 10,
        y: 2,
        width: 40,
        height: 12,
    };
    let mut app = ClientApp::with_cwd(
        sample_snapshot(vec![sample_window(1, rect, 1, false)]),
        Some("/tmp/demo-cwd".to_string()),
    );
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    // Open main menu, then right-click window 1's title bar directly -> switches in one click.
    app.open_main_menu(area);
    assert_eq!(app.menu().map(|m| m.kind), Some(MenuKind::Main));
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: 25,
            row: 2,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert_eq!(app.menu().map(|m| m.kind), Some(MenuKind::WindowTitle(1)));

    // Left-clicking the ≡ Menu dock button while a different menu is open switches directly.
    let menu_btn_x = app
        .dock_items()
        .iter()
        .find(|i| i.action == DockItemAction::Menu)
        .unwrap()
        .x;
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: menu_btn_x + 1,
            row: area.height - 1,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert_eq!(app.menu().map(|m| m.kind), Some(MenuKind::Main));

    // Clicking ≡ Menu again toggles it closed.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: menu_btn_x + 1,
            row: area.height - 1,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(app.menu().is_none());

    // Creating a new window carries the client's working directory.
    app.dispatch_menu_action(MenuAction::NewWindowDefault, area, &sink)
        .unwrap();
    assert_eq!(
        sink.take(),
        vec![ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: Some("/tmp/demo-cwd".to_string()),
        }]
    );
}

#[test]
fn exited_focused_window_dismisses_on_enter_esc_or_q() {
    let sink = MockSink::default();
    let size = Size::new(100, 30);
    let mut win = sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 50,
            height: 15,
        },
        1,
        false,
    );
    win.exited = true;
    win.exit_code = Some(1);
    let mut app = ClientApp::new(sample_snapshot(vec![win]));

    // Ordinary keys are ignored on a dead PTY; Enter/Esc/q dismiss the window.
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert!(sink.take().is_empty());

    for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('q')] {
        app.handle_key_event(KeyEvent::new(code, KeyModifiers::NONE), &sink, size)
            .unwrap();
        assert_eq!(sink.take(), vec![ClientMessage::CloseWindow { id: 1 }]);
    }
}

#[test]
fn window_prefix_chords_toggle_double_tap_and_desktop_separation() {
    let sink = MockSink::default();
    let area = Rect::new(0, 0, 120, 36);
    let size = Size::new(120, 36);
    let win1 = sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 50,
            height: 18,
        },
        1,
        false,
    );
    let win2 = sample_window(
        2,
        RectDto {
            x: 56,
            y: 1,
            width: 50,
            height: 18,
        },
        2,
        false,
    );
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
    let dock_row: String = (0..area.width)
        .map(|x| buf[(x, area.height - 1)].symbol())
        .collect();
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
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert!(matches!(
        sink.take().as_slice(),
        [ClientMessage::CreateWindow { .. }]
    ));

    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(sink.take(), vec![ClientMessage::FocusWindow { id: 1 }]);

    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    app.handle_key_event(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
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
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT),
        &sink,
        size,
    )
    .unwrap();
    assert!(!app.prefix_enabled());
    assert!(!app.prefix_armed());

    let mut raw_buf = Buffer::empty(area);
    draw_dock(&mut raw_buf, area, &app);
    let raw_dock: String = (0..area.width)
        .map(|x| raw_buf[(x, area.height - 1)].symbol())
        .collect();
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
    assert!(
        items
            .iter()
            .any(|i| i.action == Some(MenuAction::TogglePrefixShortcuts)
                && i.label.contains("Off (raw)"))
    );
    app.dispatch_menu_action(MenuAction::TogglePrefixShortcuts, area, &sink)
        .unwrap();
    assert!(app.prefix_enabled());
    let enabled_items = app.session_menu_items();
    assert!(
        enabled_items
            .iter()
            .any(|i| i.action == Some(MenuAction::TogglePrefixShortcuts)
                && i.label.contains("Window shortcuts: Ctrl+B"))
    );

    // Desktop route no longer intercepts Ctrl+B (bare shortcuts already work on desktop).
    app.snapshot.spaces[0].focused_window = None;
    assert_eq!(app.key_route(), KeyRoute::Desktop);
    app.handle_key_event(ctrl_b, &sink, size).unwrap();
    assert!(app.menu().is_none());
    assert!(!app.prefix_armed());
    assert!(sink.take().is_empty());

    // Custom --prefix (e.g. Ctrl+A) works identically and leaves Ctrl+B untouched.
    let mut custom = ClientApp::with_options(
        sample_snapshot(vec![sample_window(
            1,
            RectDto {
                x: 2,
                y: 1,
                width: 50,
                height: 18,
            },
            1,
            false,
        )]),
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
    custom
        .handle_key_event(
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT),
            &sink,
            compact,
        )
        .unwrap();
    let help = custom.menu().expect("help overlay should open");
    assert_eq!(help.kind, MenuKind::Help);
    assert_eq!(help.items[0].label, "Window shortcuts (Ctrl+A)");
    assert!(help.can_scroll_down());

    custom
        .handle_key_event(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &sink,
            compact,
        )
        .unwrap();
    assert_eq!(custom.menu().unwrap().scroll_offset, 1);

    custom
        .handle_key_event(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &sink,
            compact,
        )
        .unwrap();
    assert!(custom.menu().is_none());

    // Bare `?` on desktop and `Keyboard shortcuts…` in the session menu open the same overlay.
    custom.snapshot.spaces[0].focused_window = None;
    custom
        .handle_key_event(
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT),
            &sink,
            size,
        )
        .unwrap();
    assert_eq!(custom.menu().map(|m| m.kind), Some(MenuKind::Help));
    custom.close_menu();

    assert!(
        custom
            .session_menu_items()
            .iter()
            .any(|i| i.action == Some(MenuAction::ShowShortcutsHelp))
    );
    custom
        .dispatch_menu_action(MenuAction::ShowShortcutsHelp, area, &sink)
        .unwrap();
    assert_eq!(custom.menu().map(|m| m.kind), Some(MenuKind::Help));
}
