use super::{
    MockSink, buffer_row, click_mouse, dock_item, press_key, sample_snapshot, sample_window,
    send_mouse, two_space_snapshot,
};
use crate::client::app::ClientApp;
use crate::client::dock::layout_dock_items;
use crate::client::model::{DockItemAction, MenuAction, MenuKind, MenuRow};
use crate::client::render::render_menu;
use crate::protocol::{ClientMessage, RectDto, SnapSlot, SpaceSnapshot};
use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};

#[test]
fn menus_size_to_full_space_names() {
    let area = Rect::new(0, 0, 120, 36);
    let mut snapshot = two_space_snapshot();
    snapshot.spaces[1].name = "a very long build environment".to_string();
    let mut app = ClientApp::new(snapshot);
    app.open_space_menu(2, area, 40);

    let menu = app.menu().unwrap();
    assert_eq!(menu.items[0].label, "a very long build environment");
    let expected = u16::try_from(menu.items[0].label.len()).unwrap() + 4;
    assert!(menu.width >= expected);
}

#[test]
fn main_menu_lists_discovered_shells() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(
        1,
        RectDto::new(4, 2, 40, 12),
        1,
        false,
    )]));
    app.open_main_menu(area);
    let menu = app.menu().unwrap();
    assert!(
        menu.items
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::NewWindowWithShell("/bin/zsh".into())))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::Detach))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::QuitAll))
    );
}

#[test]
fn pill_menu_actions_target_the_window() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(
        7,
        RectDto::new(4, 2, 40, 12),
        1,
        false,
    )]));
    app.open_pill_menu(7, area, 12);
    let menu = app.menu().unwrap();
    assert_eq!(menu.kind, MenuKind::WindowPill(7));
    assert!(
        menu.items
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::HideWindow(7)))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::CloseWindow(7)))
    );
}

#[test]
fn menu_separators_occupy_their_own_rows_and_align_with_hit_testing() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(
        1,
        RectDto::new(4, 2, 40, 12),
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
    let close_row = buffer_row(&buf, menu.x + 1, menu.x + menu.width - 1, close_y);
    assert!(close_row.contains("Close"), "got: {close_row:?}");
    let max_row = buffer_row(&buf, menu.x + 1, menu.x + menu.width - 1, max_y);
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
    let (mx, my) = (menu.x, menu.y);
    let top_before = menu.item_at(mx + 2, my + 1);
    send_mouse(
        &mut app,
        MouseEventKind::ScrollDown,
        mx + 2,
        my + 2,
        compact,
        &sink,
    );
    let menu = app.menu().unwrap();
    assert_eq!(menu.scroll_offset, 1);
    assert!(menu.can_scroll_up());
    assert_ne!(menu.item_at(menu.x + 2, menu.y + 1), top_before);

    // Pressing End jumps to the last actionable item (QuitAll) and scrolls it into view.
    press_key(
        &mut app,
        KeyCode::End,
        KeyModifiers::NONE,
        compact_size,
        &sink,
    );
    let menu = app.menu().unwrap();
    let last_idx = menu.selected.expect("last item selected");
    assert_eq!(
        menu.items[last_idx].action_ref(),
        Some(&MenuAction::QuitAll)
    );
    assert!(
        menu.visible_row_y(last_idx).is_some(),
        "selected last item must be visible inside the scrolled viewport"
    );
    assert!(!menu.can_scroll_down());

    // Rendered scrolled view includes the Quit item and the up scroll indicator.
    let mut scrolled_buf = Buffer::empty(compact);
    render_menu(&mut scrolled_buf, compact, menu, None);
    let quit_y = menu.visible_row_y(last_idx).unwrap();
    let quit_row = buffer_row(&scrolled_buf, menu.x + 1, menu.x + menu.width - 1, quit_y);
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
    let mut extra = sample_window(99, RectDto::new(10, 4, 30, 10), 3, false);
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
    for slot in [
        SnapSlot::Left,
        SnapSlot::Right,
        SnapSlot::Top,
        SnapSlot::Bottom,
    ] {
        assert!(
            title_menu
                .items
                .iter()
                .any(|i| i.action_ref() == Some(&MenuAction::TileWindow(1, slot)))
        );
    }
    for space_id in 2..=8u64 {
        assert!(
            title_menu
                .items
                .iter()
                .any(|i| i.action_ref() == Some(&MenuAction::MoveWindowToSpace(1, space_id))),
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
            .any(|i| i.action_ref() == Some(&MenuAction::TileWindow(1, SnapSlot::Left)))
    );
    assert!(
        pill_menu
            .items
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::TileWindow(1, SnapSlot::Right)))
    );
    for space_id in 2..=8u64 {
        assert!(
            pill_menu
                .items
                .iter()
                .any(|i| i.action_ref() == Some(&MenuAction::MoveWindowToSpace(1, space_id)))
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
            .any(|i| i.action_ref() == Some(&MenuAction::TileMasterStack))
    );
    assert!(
        main_menu
            .items
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::TileGrid))
    );
    assert!(
        main_menu
            .items
            .iter()
            .any(|i| i.action_ref() == Some(&MenuAction::CascadeWindows))
    );
    assert!(
        !main_menu
            .items
            .iter()
            .any(|i| matches!(i.action_ref(), Some(MenuAction::MoveWindowToSpace(_, _)))),
        "bottom-left menu must not duplicate Move window to <space> entries"
    );
}

#[test]
fn menus_omit_inapplicable_actions() {
    let area = Rect::new(0, 0, 120, 36);
    let sink = MockSink::default();

    // Empty single-space session: no Windows section, no Close space, Quit skips confirmation.
    let mut app = ClientApp::new(sample_snapshot(Vec::new()));
    app.open_main_menu(area);
    let menu = app.menu().unwrap();
    assert!(!menu.items.iter().any(|i| matches!(
        i.action_ref(),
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
            .any(|i| matches!(i.action_ref(), Some(MenuAction::CloseSpace(_))))
    );
}

#[test]
fn open_menu_switches_immediately_on_right_click_and_propagates_client_cwd() {
    let area = Rect::new(0, 0, 120, 36);
    let sink = MockSink::default();
    let rect = RectDto::new(10, 2, 40, 12);
    let mut app = ClientApp::with_cwd(
        sample_snapshot(vec![sample_window(1, rect, 1, false)]),
        Some("/tmp/demo-cwd".to_string()),
    );
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    // Open main menu, then right-click window 1's title bar directly -> switches in one click.
    app.open_main_menu(area);
    assert_eq!(app.menu().map(|m| m.kind), Some(MenuKind::Main));
    click_mouse(&mut app, MouseButton::Right, 25, 2, area, &sink);
    assert_eq!(app.menu().map(|m| m.kind), Some(MenuKind::WindowTitle(1)));

    // Left-clicking the ≡ Menu dock button while a different menu is open switches directly.
    let menu_btn_x = dock_item(&app, DockItemAction::Menu).x;
    click_mouse(
        &mut app,
        MouseButton::Left,
        menu_btn_x + 1,
        area.height - 1,
        area,
        &sink,
    );
    assert_eq!(app.menu().map(|m| m.kind), Some(MenuKind::Main));

    // Clicking ≡ Menu again toggles it closed.
    click_mouse(
        &mut app,
        MouseButton::Left,
        menu_btn_x + 1,
        area.height - 1,
        area,
        &sink,
    );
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
fn narrow_menu_truncates_inside_right_border_and_avoids_dual_highlight() {
    use ratatui::style::Modifier;

    let narrow = Rect::new(0, 0, 24, 20);
    let mut snap = two_space_snapshot();
    snap.spaces[1].name = "a-very-long-space-name-that-exceeds-narrow-menu".to_string();
    let mut app = ClientApp::new(snap);
    app.open_space_menu(2, narrow, 1);

    // Select item 1 via keyboard while pretending mouse rests on item 2.
    app.move_menu_selection(1);
    let menu = app.menu().unwrap();
    let sel_idx = menu.selected.expect("selected item");
    let sel_y = menu.visible_row_y(sel_idx).unwrap();
    let other_y = menu.visible_row_y(sel_idx + 1).unwrap();

    let mut buf = Buffer::empty(narrow);
    render_menu(&mut buf, narrow, menu, Some((menu.x + 2, other_y)));
    let right_border = menu.x + menu.width - 1;
    for row in menu.y + 1..menu.y + menu.height() - 1 {
        assert_eq!(
            buf[(right_border, row)].symbol(),
            "│",
            "menu text must not overwrite right border at row {row}"
        );
    }
    assert!(
        buf[(menu.x + 2, sel_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        !buf[(menu.x + 2, other_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    // Border columns must not register as clickable menu items.
    assert_eq!(menu.item_at(menu.x, sel_y), None);
    assert_eq!(menu.item_at(right_border, sel_y), None);
}
