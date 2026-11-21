use super::{MockSink, blank_cells, draw_desktop, sample_snapshot, sample_window};
use crate::client::ACCENT;
use crate::client::app::ClientApp;
use crate::client::dock::layout_dock_items;
use crate::client::geometry::{
    cascade_rects, compute_resized_rect, detect_snap_slot, tile_grid_rects, tile_master_stack_rects,
};
use crate::client::model::{
    ButtonStyle, ChromeHoverTarget, DockItemAction, HitRegion, MenuAction, ResizeEdges,
    button_columns,
};
use crate::protocol::{
    ClientMessage, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, MouseMode, RectDto, ShellInfo, SnapSlot,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::{Color, Modifier};

#[test]
fn hit_test_traffic_lights_and_z_order() {
    let win1 = sample_window(
        1,
        RectDto {
            x: 5,
            y: 2,
            width: 40,
            height: 15,
        },
        1,
        false,
    );
    let win2 = sample_window(
        2,
        RectDto {
            x: 10,
            y: 4,
            width: 40,
            height: 15,
        },
        2,
        false,
    );
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(sample_snapshot(vec![win1, win2]));
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    // Traffic lights and the title share the top border row.
    assert_eq!(app.hit_test(12, 4, area), HitRegion::WindowClose(2));
    assert_eq!(app.hit_test(14, 4, area), HitRegion::WindowMinimize(2));
    assert_eq!(app.hit_test(16, 4, area), HitRegion::WindowMaximize(2));
    assert_eq!(app.hit_test(22, 4, area), HitRegion::WindowTitleBar(2));

    // Left border is a resize handle; content starts one row below the border.
    assert_eq!(
        app.hit_test(10, 7, area),
        HitRegion::WindowResizeEdge {
            id: 2,
            edges: ResizeEdges {
                left: true,
                right: false,
                top: false,
                bottom: false,
            }
        }
    );
    assert_eq!(
        app.hit_test(15, 7, area),
        HitRegion::WindowClient {
            id: 2,
            local_col: 4,
            local_row: 2
        }
    );

    assert_eq!(
        app.hit_test(49, 18, area),
        HitRegion::WindowResizeEdge {
            id: 2,
            edges: ResizeEdges {
                left: false,
                right: true,
                top: false,
                bottom: true,
            }
        }
    );

    let menu_btn = app
        .dock_items()
        .iter()
        .find(|i| i.action == DockItemAction::Menu)
        .unwrap();
    assert_eq!(
        app.hit_test(menu_btn.x + 1, 35, area),
        HitRegion::DockMenuButton
    );
    let win1_pill = app
        .dock_items()
        .iter()
        .find(|i| i.action == DockItemAction::Window(1))
        .unwrap();
    assert_eq!(
        app.hit_test(win1_pill.x + 1, 35, area),
        HitRegion::DockWindowItem(1)
    );
}

#[test]
fn resize_respects_minimum_dimensions_and_dock() {
    let orig = RectDto {
        x: 10,
        y: 5,
        width: 30,
        height: 12,
    };
    let shrunk = compute_resized_rect(
        orig,
        -50,
        -50,
        ResizeEdges {
            left: false,
            right: true,
            top: false,
            bottom: true,
        },
        100,
        30,
    );
    assert_eq!(shrunk.width, MIN_WINDOW_WIDTH);
    assert_eq!(shrunk.height, MIN_WINDOW_HEIGHT);

    let expanded = compute_resized_rect(
        orig,
        200,
        200,
        ResizeEdges {
            left: false,
            right: true,
            top: false,
            bottom: true,
        },
        100,
        30,
    );
    assert_eq!(expanded.x + expanded.width, 100);
    assert_eq!(expanded.y + expanded.height, 29); // 30 - DOCK_HEIGHT(1)
}

#[test]
fn stale_snapshot_does_not_revert_dragged_window() {
    let win = sample_window(
        1,
        RectDto {
            x: 4,
            y: 2,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    let mut app = ClientApp::new(sample_snapshot(vec![win]));

    let new_rect = RectDto {
        x: 30,
        y: 10,
        width: 40,
        height: 12,
    };
    app.set_local_rect(1, new_rect);

    // A broadcast that was already in flight still carries the old rectangle.
    let stale = sample_window(
        1,
        RectDto {
            x: 4,
            y: 2,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    app.apply_snapshot(sample_snapshot(vec![stale]));
    assert_eq!(app.snapshot.windows[0].rect, new_rect);
    // Protection must survive the *first* stale snapshot too (not be cleared by its own patch).
    assert!(
        app.has_pending_rect(1),
        "pending geometry must remain protected after a stale frame"
    );

    // A second stale snapshot still cannot revert the drag.
    let stale_again = sample_window(
        1,
        RectDto {
            x: 4,
            y: 2,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    app.apply_snapshot(sample_snapshot(vec![stale_again]));
    assert_eq!(app.snapshot.windows[0].rect, new_rect);

    // The daemon echo of the requested geometry clears the pending entry.
    let confirmed = sample_window(1, new_rect, 1, false);
    app.apply_snapshot(sample_snapshot(vec![confirmed]));
    assert_eq!(app.snapshot.windows[0].rect, new_rect);
    assert!(!app.has_pending_rects());
}

#[test]
fn windows_style_hit_testing_targets_the_right_side() {
    let win = sample_window(
        4,
        RectDto {
            x: 10,
            y: 2,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    let area = Rect::new(0, 0, 120, 36);
    let app = ClientApp::new(sample_snapshot(vec![win]));
    let (min_col, max_col, close_col) = button_columns(
        RectDto {
            x: 10,
            y: 2,
            width: 40,
            height: 12,
        },
        ButtonStyle::Windows,
    )
    .unwrap();

    assert_eq!(
        app.hit_test_with_style(close_col, 2, area, ButtonStyle::Windows),
        HitRegion::WindowClose(4)
    );
    assert_eq!(
        app.hit_test_with_style(min_col, 2, area, ButtonStyle::Windows),
        HitRegion::WindowMinimize(4)
    );
    assert_eq!(
        app.hit_test_with_style(max_col, 2, area, ButtonStyle::Windows),
        HitRegion::WindowMaximize(4)
    );

    // The left edge is plain title bar under the Windows convention.
    assert_eq!(
        app.hit_test_with_style(12, 2, area, ButtonStyle::Windows),
        HitRegion::WindowTitleBar(4)
    );

    // Under the Mac convention those same right-hand columns are title bar.
    assert_eq!(
        app.hit_test_with_style(close_col, 2, area, ButtonStyle::Mac),
        HitRegion::WindowTitleBar(4)
    );
    assert_eq!(
        app.hit_test_with_style(12, 2, area, ButtonStyle::Mac),
        HitRegion::WindowClose(4)
    );
}

#[test]
fn resize_clamp_handles_tiny_desktop_without_panicking() {
    let orig = RectDto {
        x: 5,
        y: 3,
        width: 30,
        height: 12,
    };
    let resized = compute_resized_rect(
        orig,
        -10,
        -10,
        ResizeEdges {
            left: true,
            right: false,
            top: true,
            bottom: false,
        },
        15,
        4,
    );
    assert_eq!(resized.width, MIN_WINDOW_WIDTH);
    assert_eq!(resized.height, MIN_WINDOW_HEIGHT);
}

#[test]
fn dragging_maximized_window_unmaximizes_and_anchors_under_cursor() {
    let area = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(
        1,
        RectDto {
            x: 0,
            y: 0,
            width: 120,
            height: 35,
        },
        1,
        false,
    );
    win.maximized = true;
    win.restore_rect = Some(RectDto {
        x: 10,
        y: 4,
        width: 60,
        height: 18,
    });

    let sink = MockSink::default();
    let mut app = ClientApp::new(sample_snapshot(vec![win]));

    // Press on title bar without moving does not unmaximize yet.
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 50,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse_event(down, area, &sink).unwrap();
    assert_eq!(
        app.effective_rect(&app.snapshot.windows[0], area).width,
        120
    );

    // First drag motion restores to restore_rect's dimensions anchored under the cursor.
    let drag1 = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 55,
        row: 3,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse_event(drag1, area, &sink).unwrap();
    let r = app.effective_rect(&app.snapshot.windows[0], area);
    assert_eq!(r.width, 60);
    assert_eq!(r.height, 18);
    assert_eq!(r.x, 55 - 30); // centered horizontally under cursor x=55
    assert_eq!(r.y, 3);

    // Continuing the drag moves relative to that restored anchor.
    let drag2 = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 65,
        row: 6,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse_event(drag2, area, &sink).unwrap();
    let r2 = app.effective_rect(&app.snapshot.windows[0], area);
    assert_eq!(r2.x, 35);
    assert_eq!(r2.y, 6);
    assert_eq!(r2.width, 60);
    assert_eq!(r2.height, 18);

    // Releasing sends MoveResizeWindow with the restored dragged geometry.
    let _ = sink.take();
    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 65,
        row: 6,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse_event(up, area, &sink).unwrap();
    assert_eq!(
        sink.take(),
        vec![ClientMessage::MoveResizeWindow { id: 1, rect: r2 }]
    );

    // Fallback when restore_rect is None uses at least an 80×24 inner pane (82×26 outer)
    // when the desktop fits it.
    let mut win_no_restore = sample_window(
        2,
        RectDto {
            x: 0,
            y: 0,
            width: 120,
            height: 35,
        },
        1,
        false,
    );
    win_no_restore.maximized = true;
    win_no_restore.restore_rect = None;
    let mut app2 = ClientApp::new(sample_snapshot(vec![win_no_restore]));
    app2.handle_mouse_event(down, area, &sink).unwrap();
    app2.handle_mouse_event(drag1, area, &sink).unwrap();
    let fallback = app2.effective_rect(&app2.snapshot.windows[0], area);
    assert_eq!(fallback.width, 82); // 80 inner cols + 2 border cols
    assert_eq!(fallback.height, 26); // 24 inner rows + 2 border rows
}

#[test]
fn resize_drag_highlights_border_and_renders_dimensions_overlay() {
    let area = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(
        1,
        RectDto {
            x: 10,
            y: 4,
            width: 42,
            height: 14,
        },
        1,
        false,
    );
    win.rows = 12;
    win.cols = 40;
    win.cells = blank_cells(12, 40);

    let sink = MockSink::default();
    let mut app = ClientApp::new(sample_snapshot(vec![win]));

    // Start resizing from bottom-right corner (x=51, y=17).
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 51,
        row: 17,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse_event(down, area, &sink).unwrap();
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 61,
        row: 21,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse_event(drag, area, &sink).unwrap();

    // New outer size is 52x18 -> inner size is 50×16.
    let rect = app.effective_rect(&app.snapshot.windows[0], area);
    assert_eq!(rect.width, 52);
    assert_eq!(rect.height, 18);

    let mut buf = Buffer::empty(area);
    draw_desktop(&mut buf, area, &app);

    // Border is highlighted in ACCENT while resizing.
    assert_eq!(buf[(rect.x, rect.y)].fg, ACCENT);
    assert_eq!(buf[(rect.x + rect.width - 1, rect.y)].fg, ACCENT);

    // Centered dimensions badge reads " 50×16 ".
    let center_y = rect.y + 1 + (rect.height - 2) / 2;
    let center_row: String = (rect.x + 1..rect.x + rect.width - 1)
        .map(|x| buf[(x, center_y)].symbol().to_string())
        .collect();
    assert!(
        center_row.contains(" 50×16 "),
        "expected centered dimensions badge in {center_row:?}"
    );
}

#[test]
fn tiling_half_grid_and_cascade_geometry() {
    // Halves and quarters on 120x36 (usable rows = 35).
    let left = SnapSlot::Left.rect(120, 36);
    let right = SnapSlot::Right.rect(120, 36);
    let top = SnapSlot::Top.rect(120, 36);
    let bottom = SnapSlot::Bottom.rect(120, 36);
    assert_eq!(
        left,
        RectDto {
            x: 0,
            y: 0,
            width: 60,
            height: 35
        }
    );
    assert_eq!(
        right,
        RectDto {
            x: 60,
            y: 0,
            width: 60,
            height: 35
        }
    );
    assert_eq!(top.y, 0);
    assert_eq!(bottom.y, top.height);
    assert_eq!(top.height + bottom.height, 35);

    // Master + Stack puts the primary pane on the left (~58%) and stacks others on the right.
    let ms3 = tile_master_stack_rects(3, 120, 36);
    assert_eq!(ms3.len(), 3);
    assert_eq!(ms3[0].x, 0);
    assert_eq!(ms3[0].height, 35);
    assert!(ms3[0].width > ms3[1].width);
    assert_eq!(ms3[1].x, ms3[0].width);
    assert_eq!(ms3[2].x, ms3[0].width);
    assert_eq!(ms3[1].height + ms3[2].height, 35);

    // Aspect-aware grid for 0, 1, 2, 3, 4 windows.
    assert!(tile_grid_rects(0, 120, 36).is_empty());
    let g1 = tile_grid_rects(1, 120, 36);
    assert_eq!(
        g1,
        vec![RectDto {
            x: 0,
            y: 0,
            width: 120,
            height: 35
        }]
    );
    let g2 = tile_grid_rects(2, 120, 36);
    assert_eq!(g2.len(), 2);
    assert_eq!(g2[0].x, 0);
    assert_eq!(g2[1].x, g2[0].width);
    assert_eq!(g2[0].width + g2[1].width, 120);

    // Very wide screen (180x36) puts 3 windows in 3 columns rather than 2+1 strips.
    let g3_wide = tile_grid_rects(3, 180, 36);
    assert_eq!(g3_wide.len(), 3);
    assert_eq!(g3_wide[0].height, 35);
    assert_eq!(g3_wide[0].width + g3_wide[1].width + g3_wide[2].width, 180);

    // Narrow tall screen (60x45) stacks 3 windows vertically instead of squeezing 20-col slivers.
    let g3_tall = tile_grid_rects(3, 60, 45);
    assert_eq!(g3_tall.len(), 3);
    assert_eq!(g3_tall[0].width, 60);
    assert_eq!(
        g3_tall[0].height + g3_tall[1].height + g3_tall[2].height,
        44
    );

    let g4 = tile_grid_rects(4, 120, 36);
    assert_eq!(g4.len(), 4);
    assert_eq!(g4[0].x + g4[0].width, g4[1].x);
    assert_eq!(g4[0].y + g4[0].height, g4[2].y);

    // Cascade produces stepped positions within desktop bounds.
    let casc = cascade_rects(3, 120, 36);
    assert_eq!(casc.len(), 3);
    assert!(casc[0].x < casc[1].x && casc[1].x < casc[2].x);
    assert!(casc[0].y < casc[1].y && casc[1].y < casc[2].y);
    for rect in casc {
        assert!(rect.x + rect.width <= 120);
        assert!(rect.y + rect.height <= 35);
    }
}

#[test]
fn tiling_and_cascade_menu_actions_dispatch_move_resize() {
    let area = Rect::new(0, 0, 120, 36);
    let w1 = sample_window(
        1,
        RectDto {
            x: 2,
            y: 2,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    let w2 = sample_window(
        2,
        RectDto {
            x: 10,
            y: 4,
            width: 40,
            height: 12,
        },
        2,
        false,
    );
    let w3_min = sample_window(
        3,
        RectDto {
            x: 20,
            y: 6,
            width: 40,
            height: 12,
        },
        3,
        true,
    );

    let sink = MockSink::default();
    let mut app = ClientApp::new(sample_snapshot(vec![w1, w2, w3_min]));
    // Focused window is #2 (from sample_snapshot default). Wait: sample_snapshot uses windows.last() -> #3 (minimized), so set focused = Some(2).
    app.snapshot.spaces[0].focused_window = Some(2);

    // Tile single window left -> sends SnapWindow (which handles unminimize, focus, and resize reflow).
    app.dispatch_menu_action(MenuAction::TileWindow(1, SnapSlot::Left), area, &sink)
        .unwrap();
    assert_eq!(
        sink.take(),
        vec![ClientMessage::SnapWindow {
            id: 1,
            slot: SnapSlot::Left,
            desktop_cols: 120,
            desktop_rows: 36,
        }]
    );

    // Master + Stack promotes the focused window (#2) into the primary left pane.
    app.dispatch_menu_action(MenuAction::TileMasterStack, area, &sink)
        .unwrap();
    let expected_ms = tile_master_stack_rects(2, 120, 36);
    assert_eq!(
        sink.take(),
        vec![
            ClientMessage::MoveResizeWindow {
                id: 2,
                rect: expected_ms[0],
            },
            ClientMessage::MoveResizeWindow {
                id: 1,
                rect: expected_ms[1],
            },
        ]
    );

    // Grid tiling only affects visible (non-minimized) windows on the active space, ordered spatially.
    app.dispatch_menu_action(MenuAction::TileGrid, area, &sink)
        .unwrap();
    let expected_grid = tile_grid_rects(2, 120, 36);
    assert_eq!(
        sink.take(),
        vec![
            ClientMessage::MoveResizeWindow {
                id: 2,
                rect: expected_grid[0],
            },
            ClientMessage::MoveResizeWindow {
                id: 1,
                rect: expected_grid[1],
            },
        ]
    );

    // Cascade windows sends MoveResizeWindow for each visible window.
    app.dispatch_menu_action(MenuAction::CascadeWindows, area, &sink)
        .unwrap();
    let expected_cascade = cascade_rects(2, 120, 36);
    assert_eq!(
        sink.take(),
        vec![
            ClientMessage::MoveResizeWindow {
                id: 2,
                rect: expected_cascade[0],
            },
            ClientMessage::MoveResizeWindow {
                id: 1,
                rect: expected_cascade[1],
            },
        ]
    );
}

#[test]
fn hovering_resize_edge_tracks_target_and_highlights_border() {
    let area = Rect::new(0, 0, 80, 24);
    let win = sample_window(
        1,
        RectDto {
            x: 10,
            y: 4,
            width: 30,
            height: 10,
        },
        1,
        false,
    );
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    // Bottom-right corner of the window is at (39, 13).
    let corner = (39, 13);
    let expected_edges = ResizeEdges {
        left: false,
        right: true,
        top: false,
        bottom: true,
    };
    assert_eq!(
        app.chrome_hover_target(area, Some(corner)),
        Some(ChromeHoverTarget::WindowResizeEdge(1, expected_edges))
    );

    // Moving onto the resize corner triggers a redraw because hover target changed.
    let sink = MockSink::default();
    let redraw = app
        .handle_mouse_event(
            MouseEvent {
                kind: MouseEventKind::Moved,
                column: corner.0,
                row: corner.1,
                modifiers: KeyModifiers::NONE,
            },
            area,
            &sink,
        )
        .unwrap();
    assert!(redraw);

    let mut buf = Buffer::empty(area);
    draw_desktop(&mut buf, area, &app);
    assert_eq!(buf[corner].fg, ACCENT);
    assert_eq!(buf[(39, 8)].fg, ACCENT, "right edge highlighted");
    assert_eq!(buf[(20, 13)].fg, ACCENT, "bottom edge highlighted");
    assert_eq!(
        buf[(10, 8)].fg,
        Color::Reset,
        "left edge stays unhighlighted"
    );
}

#[test]
fn pane_selection_drag_and_double_click_copy_to_clipboard_and_highlight() {
    let area = Rect::new(0, 0, 120, 36);
    let size = Size::new(area.width, area.height);
    let sink = MockSink::default();

    let rect = RectDto {
        x: 4,
        y: 2,
        width: 30,
        height: 10,
    };
    let mut win = sample_window(1, rect, 1, false);
    win.cells = blank_cells(win.rows, win.cols);
    let line0 = "hello world  ";
    for (i, ch) in line0.chars().enumerate() {
        win.cells[i].text = ch.to_string();
    }
    let cols = win.cols as usize;
    let line1 = "second line";
    for (i, ch) in line1.chars().enumerate() {
        win.cells[cols + i].text = ch.to_string();
    }

    let mut snap = sample_snapshot(vec![win]);
    snap.available_shells = vec![ShellInfo {
        name: "zsh".to_string(),
        path: "/bin/zsh".to_string(),
    }];
    let mut app = ClientApp::with_cwd(snap, Some("/tmp/project".to_string()));

    // Drag across "world" on row 0 (inner cols 6..=10 -> screen cols 11..=15, screen row 3).
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 11,
            row: 3,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 15,
            row: 3,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 15,
            row: 3,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();

    assert_eq!(
        app.pending_clipboard(),
        vec![("c".to_string(), "d29ybGQ=".to_string())] // base64("world")
    );
    app.clear_pending_clipboard();

    // Highlighted selection renders reversed on the selected cells.
    let mut buf = Buffer::empty(area);
    draw_desktop(&mut buf, area, &app);
    assert!(buf[(11, 3)].modifier.contains(Modifier::REVERSED));
    assert!(buf[(15, 3)].modifier.contains(Modifier::REVERSED));
    assert!(!buf[(10, 3)].modifier.contains(Modifier::REVERSED));

    // Typing into the focused window clears the selection.
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert!(app.selection().is_none());

    // Double-clicking "second" on row 1 (screen col 7, row 4) selects the whole word and copies it.
    for _ in 0..2 {
        app.handle_mouse_event(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 7,
                row: 4,
                modifiers: KeyModifiers::NONE,
            },
            area,
            &sink,
        )
        .unwrap();
    }
    assert_eq!(
        app.pending_clipboard(),
        vec![("c".to_string(), "c2Vjb25k".to_string())] // base64("second")
    );
}

#[test]
fn drag_to_edge_snap_previews_commits_and_unsnaps_on_drag() {
    let area = Rect::new(0, 0, 120, 36);
    let sink = MockSink::default();
    let orig = RectDto {
        x: 20,
        y: 6,
        width: 50,
        height: 16,
    };
    let mut app = ClientApp::new(sample_snapshot(vec![sample_window(1, orig, 1, false)]));

    // Snap zone detection covers left/right halves and corners, while leaving y=0 free
    // so windows can be placed flush against the top edge without maximizing.
    assert_eq!(detect_snap_slot(0, 15, 120, 36), Some(SnapSlot::Left));
    assert_eq!(detect_snap_slot(119, 15, 120, 36), Some(SnapSlot::Right));
    assert_eq!(detect_snap_slot(60, 0, 120, 36), None);
    assert_eq!(detect_snap_slot(2, 0, 120, 36), None);
    assert_eq!(detect_snap_slot(0, 0, 120, 36), Some(SnapSlot::TopLeft));
    assert_eq!(
        detect_snap_slot(119, 34, 120, 36),
        Some(SnapSlot::BottomRight)
    );
    assert_eq!(detect_snap_slot(40, 15, 120, 36), None);

    // Press title bar, drag to left edge -> preview outline renders at left half.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 35,
            row: 6,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    sink.take();

    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 0,
            row: 15,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert_eq!(app.active_snap_preview(area), Some(SnapSlot::Left));

    let mut buf = Buffer::empty(area);
    draw_desktop(&mut buf, area, &app);
    assert_eq!(buf[(0, 0)].symbol(), "╭");
    assert_eq!(buf[(0, 0)].fg, ACCENT);
    assert_eq!(buf[(1, 0)].symbol(), "┄");
    assert_eq!(buf[(59, 0)].symbol(), "╮");
    assert_eq!(buf[(0, 1)].symbol(), "┆");

    // Releasing sends SnapWindow for the left half.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 0,
            row: 15,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert_eq!(
        sink.take(),
        vec![ClientMessage::SnapWindow {
            id: 1,
            slot: SnapSlot::Left,
            desktop_cols: 120,
            desktop_rows: 36,
        }]
    );

    // Simulate daemon snapshot confirming snapped state with saved restore_rect.
    app.snapshot.windows[0].rect = SnapSlot::Left.rect(120, 36);
    app.snapshot.windows[0].snap = Some(SnapSlot::Left);
    app.snapshot.windows[0].restore_rect = Some(orig);

    // Dragging the snapped window away from the edge restores its original floating dimensions.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 25,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    sink.take();

    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 45,
            row: 8,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert_eq!(app.snapshot.windows[0].rect.width, orig.width);
    assert_eq!(app.snapshot.windows[0].rect.height, orig.height);

    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 45,
            row: 8,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    let msgs = sink.take();
    assert_eq!(msgs.len(), 1);
    match msgs[0] {
        ClientMessage::MoveResizeWindow { id, rect } => {
            assert_eq!(id, 1);
            assert_eq!(rect.width, orig.width);
            assert_eq!(rect.height, orig.height);
        }
        ref other => panic!("expected MoveResizeWindow, got {other:?}"),
    }
}

#[test]
fn linked_shared_border_resize_adjusts_adjacent_tiled_windows_together() {
    let area = Rect::new(0, 0, 120, 36);
    let sink = MockSink::default();
    let left_rect = SnapSlot::Left.rect(120, 36);
    let right_rect = SnapSlot::Right.rect(120, 36);
    let mut app = ClientApp::new(sample_snapshot(vec![
        sample_window(1, left_rect, 1, false),
        sample_window(2, right_rect, 2, false),
    ]));

    // Grab the shared vertical border on window 1's right edge (x = 59) and drag right by +10.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 59,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    sink.take();

    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 69,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();

    assert_eq!(app.window(1).unwrap().rect.width, 70);
    assert_eq!(app.window(2).unwrap().rect.x, 70);
    assert_eq!(app.window(2).unwrap().rect.width, 50);

    // Dragging too far right clamps at neighbor's MIN_WINDOW_WIDTH so neither overlaps nor shrinks below minimum.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 118,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert_eq!(app.window(1).unwrap().rect.width, 120 - MIN_WINDOW_WIDTH);
    assert_eq!(app.window(2).unwrap().rect.x, 120 - MIN_WINDOW_WIDTH);
    assert_eq!(app.window(2).unwrap().rect.width, MIN_WINDOW_WIDTH);

    sink.take();
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 69,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    let msgs = sink.take();
    assert!(msgs.contains(&ClientMessage::MoveResizeWindow {
        id: 1,
        rect: RectDto {
            x: 0,
            y: 0,
            width: 70,
            height: 35,
        },
    }));
    assert!(msgs.contains(&ClientMessage::MoveResizeWindow {
        id: 2,
        rect: RectDto {
            x: 70,
            y: 0,
            width: 50,
            height: 35,
        },
    }));
}

#[test]
fn tile_layouts_sync_stale_desktop_size_and_unfocused_hover_does_not_leak_mouse_motion() {
    let area = Rect::new(0, 0, 103, 60);
    let sink = MockSink::default();
    let mut w1 = sample_window(
        1,
        RectDto {
            x: 0,
            y: 0,
            width: 59,
            height: 59,
        },
        2,
        false,
    );
    let mut w2 = sample_window(
        2,
        RectDto {
            x: 59,
            y: 0,
            width: 44,
            height: 59,
        },
        1,
        false,
    );
    w1.modes.mouse_mode = MouseMode::AnyMotion;
    w2.modes.mouse_mode = MouseMode::AnyMotion;
    let mut snap = sample_snapshot(vec![w1, w2]);
    // Simulate a stale daemon desktop size narrower than the live terminal area (e.g. 99 vs 103).
    snap.desktop_cols = 99;
    snap.desktop_rows = 60;
    snap.spaces[0].focused_window = Some(1);
    let mut app = ClientApp::new(snap);

    app.dispatch_menu_action(MenuAction::TileMasterStack, area, &sink)
        .unwrap();
    let msgs = sink.take();
    assert_eq!(
        msgs[0],
        ClientMessage::DesktopResize {
            desktop_cols: 103,
            desktop_rows: 60,
        },
        "must sync daemon desktop bounds before sending layout MoveResizeWindow rects"
    );

    // Hovering inside unfocused window #2 must not stream DECSET 1003 mouse motion to it,
    // while hovering inside focused window #1 does.
    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: 70,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(
        sink.take().is_empty(),
        "passive hover over unfocused pane must not forward SGR motion bytes"
    );

    app.handle_mouse_event(
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: 10,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();
    assert!(matches!(
        sink.take().as_slice(),
        [ClientMessage::PtyInput { id: 1, .. }]
    ));
}
