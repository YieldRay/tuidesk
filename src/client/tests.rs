use crate::client::app::{ClientApp, neighbouring_space};
use crate::client::dock::{
    dock_divider_columns, dock_label, layout_dock_items, overflow_pill_label, space_chip_label,
};
use crate::client::geometry::{
    cascade_rects, compute_resized_rect, detect_snap_slot, tile_grid_rects, tile_master_stack_rects,
};
use crate::client::keyboard::{dispatch_menu_action, handle_key_event, handle_paste};
use crate::client::model::{
    ButtonStyle, ChromeHoverTarget, ConfirmDialog, ConfirmTarget, DockItemAction, HintAction,
    HitRegion, KeyRoute, MenuAction, MenuKind, MenuRow, NATIVE_BUTTON_STYLE, PrefixKey,
    ResizeEdges, button_columns, scrollback_badge_layout,
};
use crate::client::mouse::{chrome_hover_target, handle_mouse_event};
use crate::client::render::{
    desktop_hint_entries, layout_hint_card, render_desktop, render_dialog, render_dock,
    render_menu, render_rename_prompt, render_window,
};
use crate::client::runtime::{MessageSink, apply_confirm_target, close_needs_confirmation};
use crate::client::{ACCENT, DOCK_MENU_LABEL, TITLE_CAP_LEFT, TITLE_CAP_RIGHT};
use crate::protocol::{
    CellColor, CellSnapshot, ClientMessage, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, MouseEncoding,
    MouseMode, RectDto, SessionSnapshot, ShellInfo, SnapSlot, SpaceSnapshot, TerminalModes,
    WindowId, WindowSnapshot,
};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use std::cell::RefCell;

#[derive(Default)]
struct MockSink {
    sent: RefCell<Vec<ClientMessage>>,
}

impl MockSink {
    fn take(&self) -> Vec<ClientMessage> {
        std::mem::take(&mut *self.sent.borrow_mut())
    }
}

impl MessageSink for MockSink {
    fn send(&self, msg: &ClientMessage) -> Result<()> {
        self.sent.borrow_mut().push(msg.clone());
        Ok(())
    }
}

fn modes() -> TerminalModes {
    TerminalModes {
        cursor_row: 0,
        cursor_col: 0,
        cursor_style: crate::protocol::CursorStyle::Default,
        hide_cursor: false,
        application_cursor: false,
        application_keypad: false,
        bracketed_paste: false,
        mouse_mode: MouseMode::None,
        mouse_encoding: MouseEncoding::Sgr,
        scrollback: 0,
        scrollback_len: 0,
    }
}

fn blank_cells(rows: u16, cols: u16) -> Vec<CellSnapshot> {
    vec![
        CellSnapshot {
            text: " ".to_string(),
            fg: CellColor::Default,
            bg: CellColor::Default,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            inverse: false,
            wide_continuation: false,
        };
        rows as usize * cols as usize
    ]
}

fn sample_window(id: WindowId, rect: RectDto, z_order: u64, minimized: bool) -> WindowSnapshot {
    WindowSnapshot {
        id,
        space: 1,
        title: format!("zsh #{id}"),
        rect,
        restore_rect: None,
        snap: None,
        minimized,
        maximized: false,
        z_order,
        exited: false,
        exit_code: None,
        busy: false,
        has_alert: false,
        rows: rect.height.saturating_sub(2),
        cols: rect.width.saturating_sub(2),
        cells: Vec::new(),
        modes: modes(),
    }
}

fn sample_snapshot(windows: Vec<WindowSnapshot>) -> SessionSnapshot {
    SessionSnapshot {
        session_name: "default".to_string(),
        desktop_cols: 120,
        desktop_rows: 36,
        active_space: 1,
        spaces: vec![SpaceSnapshot {
            id: 1,
            name: "1".to_string(),
            focused_window: windows.last().map(|w| w.id),
            window_count: windows.len() as u16,
            busy_count: 0,
            alert_count: 0,
        }],
        available_shells: vec![ShellInfo {
            name: "zsh".into(),
            path: "/bin/zsh".into(),
        }],
        windows,
    }
}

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
    app.dock_items = layout_dock_items(&app.snapshot, area);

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
        .dock_items
        .iter()
        .find(|i| i.action == DockItemAction::Menu)
        .unwrap();
    assert_eq!(
        app.hit_test(menu_btn.x + 1, 35, area),
        HitRegion::DockMenuButton
    );
    let win1_pill = app
        .dock_items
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
        app.pending_rects.contains_key(&1),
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
    assert!(app.pending_rects.is_empty());
}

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

fn two_space_snapshot() -> SessionSnapshot {
    let mut first = sample_window(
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
    first.space = 1;
    let mut second = sample_window(
        2,
        RectDto {
            x: 6,
            y: 3,
            width: 30,
            height: 10,
        },
        2,
        false,
    );
    second.space = 2;
    SessionSnapshot {
        session_name: "default".to_string(),
        desktop_cols: 120,
        desktop_rows: 36,
        active_space: 1,
        spaces: vec![
            SpaceSnapshot {
                id: 1,
                name: "1".to_string(),
                focused_window: Some(1),
                window_count: 1,
                busy_count: 0,
                alert_count: 0,
            },
            SpaceSnapshot {
                id: 2,
                name: "build".to_string(),
                focused_window: Some(2),
                window_count: 1,
                busy_count: 1,
                alert_count: 0,
            },
        ],
        available_shells: vec![ShellInfo {
            name: "zsh".into(),
            path: "/bin/zsh".into(),
        }],
        windows: vec![first, second],
    }
}

#[test]
fn spaces_filter_windows_and_render_dock_chips() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(two_space_snapshot());
    app.dock_items = layout_dock_items(&app.snapshot, area);

    // Only the active space's window renders.
    let visible: Vec<WindowId> = app.visible_space_windows().iter().map(|w| w.id).collect();
    assert_eq!(visible, vec![1]);
    assert_eq!(app.focused_window().map(|w| w.id), Some(1));

    // Dock exposes a chip per space plus the new-space button.
    let chips: Vec<DockItemAction> = app.dock_items.iter().map(|item| item.action).collect();
    assert!(chips.contains(&DockItemAction::Space(1)));
    assert!(chips.contains(&DockItemAction::Space(2)));
    assert!(chips.contains(&DockItemAction::NewSpace));
    assert!(chips.contains(&DockItemAction::Window(1)));
    assert!(!chips.contains(&DockItemAction::Window(2)));

    let chip = app
        .dock_items
        .iter()
        .find(|item| item.action == DockItemAction::Space(2))
        .unwrap();
    assert_eq!(
        app.hit_test(chip.x + 1, 35, area),
        HitRegion::DockSpaceChip(2)
    );
    let plus = app
        .dock_items
        .iter()
        .find(|item| item.action == DockItemAction::NewSpace)
        .unwrap();
    assert_eq!(app.hit_test(plus.x + 1, 35, area), HitRegion::DockNewSpace);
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
    assert!(app.menu.is_none(), "opening the prompt dismisses the menu");
    let prompt = app.rename.as_ref().unwrap();
    assert_eq!(prompt.space, 2);
    assert_eq!(prompt.buffer, "build");

    app.rename = None;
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
fn button_layout_matches_the_host_platform() {
    let rect = RectDto {
        x: 2,
        y: 1,
        width: 40,
        height: 12,
    };

    // macOS: close/minimize/maximize on the left.
    assert_eq!(button_columns(rect, ButtonStyle::Mac), Some((6, 8, 4)));

    // Windows: minimize/maximize/close on the right, two columns off the border.
    let right = rect.x + rect.width - 1;
    assert_eq!(
        button_columns(rect, ButtonStyle::Windows),
        Some((right - 6, right - 4, right - 2))
    );

    // Narrow windows drop the controls rather than crowding the title.
    let narrow = RectDto { width: 11, ..rect };
    assert_eq!(button_columns(narrow, ButtonStyle::Windows), None);
    assert_eq!(button_columns(narrow, ButtonStyle::Mac), None);
}

fn render_title_row(style: ButtonStyle) -> String {
    let mut win = sample_window(
        9,
        RectDto {
            x: 0,
            y: 0,
            width: 50,
            height: 10,
        },
        1,
        false,
    );
    win.title = "~/src".to_string();
    win.rows = 8;
    win.cols = 48;
    win.cells = vec![
        crate::protocol::CellSnapshot {
            text: " ".to_string(),
            fg: crate::protocol::CellColor::Default,
            bg: crate::protocol::CellColor::Default,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            inverse: false,
            wide_continuation: false,
        };
        8 * 48
    ];
    let area = Rect::new(0, 0, 60, 14);
    let mut buffer = Buffer::empty(area);
    render_window(
        &mut buffer,
        area,
        &win,
        win.rect,
        true,
        false,
        false,
        None,
        None,
        None,
        style,
    );
    (0..50)
        .map(|x| buffer[(x, 0)].symbol().to_string())
        .collect()
}

#[test]
fn clearing_a_covered_pill_produces_diff_cells() {
    // Frame A: the lower window is on top, so its reversed pill is in the buffer.
    let area = Rect::new(0, 0, 80, 24);
    let mut frame_a = Buffer::empty(area);
    frame_a.set_string(
        35,
        11,
        "lower title body",
        Style::default().add_modifier(Modifier::REVERSED),
    );

    // Frame B: the pill is replaced by plain body cells.
    let mut frame_b = Buffer::empty(area);
    frame_b.set_string(35, 11, "lower title body", Style::default());

    let diff: Vec<(u16, u16)> = frame_b
        .diff(&frame_a)
        .iter()
        .map(|(x, y, _)| (*x, *y))
        .collect();
    assert_eq!(
        diff.len(),
        16,
        "every cleared pill cell must reach the terminal: {diff:?}"
    );
}

#[test]
fn a_higher_window_erases_the_lower_windows_title_pill() {
    let area = Rect::new(0, 0, 80, 24);
    let mut lower = sample_window(
        1,
        RectDto {
            x: 2,
            y: 2,
            width: 60,
            height: 14,
        },
        1,
        false,
    );
    lower.title = "lower".to_string();
    lower.rows = 12;
    lower.cols = 58;
    lower.cells = blank_cells(12, 58);

    let mut upper = sample_window(
        2,
        RectDto {
            x: 0,
            y: 0,
            width: 70,
            height: 18,
        },
        2,
        false,
    );
    upper.title = "upper".to_string();
    upper.rows = 16;
    upper.cols = 68;
    upper.cells = blank_cells(16, 68);

    let mut buffer = Buffer::empty(area);
    render_window(
        &mut buffer,
        area,
        &lower,
        lower.rect,
        false,
        false,
        false,
        None,
        None,
        None,
        NATIVE_BUTTON_STYLE,
    );
    render_window(
        &mut buffer,
        area,
        &upper,
        upper.rect,
        true,
        false,
        false,
        None,
        None,
        None,
        NATIVE_BUTTON_STYLE,
    );

    let row: String = (0..70)
        .map(|x| buffer[(x, lower.rect.y)].symbol().to_string())
        .collect();
    assert!(
        !row.contains("lower"),
        "the lower window's title must be covered by the window on top: {row}"
    );
}

#[test]
fn overlapping_window_leaves_no_stale_modifiers() {
    let area = Rect::new(0, 0, 110, 40);
    let mut lower = sample_window(
        1,
        RectDto {
            x: 2,
            y: 11,
            width: 76,
            height: 28,
        },
        1,
        false,
    );
    lower.title = "~/projects/demo".to_string();
    lower.rows = 26;
    lower.cols = 74;
    lower.cells = blank_cells(26, 74);

    let mut upper = sample_window(
        2,
        RectDto {
            x: 5,
            y: 1,
            width: 76,
            height: 28,
        },
        2,
        false,
    );
    upper.title = "~/projects/demo".to_string();
    upper.rows = 26;
    upper.cols = 74;
    upper.cells = blank_cells(26, 74);

    let mut buffer = Buffer::empty(area);
    render_window(
        &mut buffer,
        area,
        &lower,
        lower.rect,
        false,
        false,
        false,
        None,
        None,
        None,
        NATIVE_BUTTON_STYLE,
    );
    render_window(
        &mut buffer,
        area,
        &upper,
        upper.rect,
        true,
        false,
        false,
        None,
        None,
        None,
        NATIVE_BUTTON_STYLE,
    );
    let mut spots = Vec::new();
    for y in 0..40u16 {
        for x in 0..110u16 {
            if buffer[(x, y)].modifier.contains(Modifier::REVERSED) {
                spots.push((x, y, buffer[(x, y)].symbol().to_string()));
            }
        }
    }
    let stale: Vec<_> = spots
        .into_iter()
        .filter(|(_, y, _)| *y == lower.rect.y)
        .collect();
    assert!(
        stale.is_empty(),
        "cells over the covered title bar must be fully reset, found {stale:?}"
    );
}

#[test]
fn control_glyphs_follow_the_platform_convention() {
    let mac = render_title_row(ButtonStyle::Mac);
    assert!(
        mac.starts_with("╭ ● ● ● ─"),
        "unexpected mac top row: {mac:?}"
    );
    assert!(!mac.contains('□'));
    assert!(mac.contains(" ~/src "));

    let windows = render_title_row(ButtonStyle::Windows);
    assert!(windows.contains('─'));
    assert!(
        windows.ends_with("─ − □ ✕ ╮"),
        "unexpected windows top row: {windows:?}"
    );
    assert!(!windows.contains('●'));
    assert!(windows.contains(" ~/src "));

    // The title hugs the side away from the controls.
    assert_eq!(windows.chars().nth(2), Some(TITLE_CAP_LEFT));
    assert_eq!(mac.chars().nth(47), Some(TITLE_CAP_RIGHT));

    // Windows order is minimize, maximize, close, flush with the right side.
    let close = windows.chars().position(|c| c == '✕').unwrap();
    let max = windows.chars().position(|c| c == '□').unwrap();
    let min = windows.chars().position(|c| c == '−').unwrap();
    assert!(min < max && max < close);
    assert_eq!(close, 47, "close sits two columns inside the border at 49");
}

#[test]
fn mac_traffic_lights_dim_when_unfocused_and_reveal_all_three_glyphs_on_cluster_hover() {
    let area = Rect::new(0, 0, 50, 12);
    let rect = RectDto {
        x: 0,
        y: 0,
        width: 50,
        height: 12,
    };
    let win = sample_window(1, rect, 1, false);
    let (min_col, max_col, close_col) = button_columns(rect, ButtonStyle::Mac).unwrap();

    // Unfocused without hover: neutral dim dots in a clean gap.
    let mut unfocused = Buffer::empty(area);
    render_window(
        &mut unfocused,
        area,
        &win,
        rect,
        false,
        false,
        false,
        None,
        None,
        None,
        ButtonStyle::Mac,
    );
    assert_eq!(unfocused[(1, 0)].symbol(), " ");
    assert_eq!(unfocused[(3, 0)].symbol(), " ");
    assert_eq!(unfocused[(5, 0)].symbol(), " ");
    assert_eq!(unfocused[(7, 0)].symbol(), " ");
    for col in [close_col, min_col, max_col] {
        assert_eq!(unfocused[(col, 0)].symbol(), "●");
        assert_eq!(unfocused[(col, 0)].fg, Color::Reset);
        assert!(unfocused[(col, 0)].modifier.contains(Modifier::DIM));
    }

    // Hovering anywhere inside the cluster (even the space between dots) reveals all three
    // colored glyphs on an unfocused window, matching macOS.
    let mut cluster_hover = Buffer::empty(area);
    render_window(
        &mut cluster_hover,
        area,
        &win,
        rect,
        false,
        false,
        false,
        Some((min_col, 0)),
        None,
        None,
        ButtonStyle::Mac,
    );
    assert_eq!(cluster_hover[(close_col, 0)].symbol(), "⊗");
    assert_eq!(cluster_hover[(close_col, 0)].fg, Color::Red);
    assert_eq!(cluster_hover[(min_col, 0)].symbol(), "⊖");
    assert_eq!(cluster_hover[(min_col, 0)].fg, Color::Yellow);
    assert!(
        cluster_hover[(min_col, 0)]
            .modifier
            .contains(Modifier::BOLD)
    );
    assert_eq!(cluster_hover[(max_col, 0)].symbol(), "⊕");
    assert_eq!(cluster_hover[(max_col, 0)].fg, Color::Green);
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
    app.dock_items = layout_dock_items(&app.snapshot, area);

    app.desktop_cycle_selection(1);
    assert_eq!(app.desktop_selected, Some(1));
    app.desktop_cycle_selection(1);
    assert_eq!(app.desktop_selected, Some(2));
    app.desktop_cycle_selection(1);
    assert_eq!(app.desktop_selected, Some(1));
    app.desktop_cycle_selection(-1);
    assert_eq!(app.desktop_selected, Some(2));

    // Restoring a minimized selection is not the same as focusing it.
    assert_eq!(
        app.desktop_activate(),
        Some(ClientMessage::SetMinimized {
            id: 2,
            minimized: false
        })
    );
    app.desktop_selected = Some(1);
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

    let dialog = app.dialog.as_ref().unwrap();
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

    let dialog = app.dialog.as_ref().unwrap();
    assert_eq!(dialog.target, ConfirmTarget::QuitAll);
    assert_eq!(dialog.heading, "Quit tuidesk?");
    assert_eq!(dialog.confirm_label, "Quit Anyway");
    assert!(dialog.message.contains("2 spaces"));
    assert_eq!(dialog.selected, ConfirmDialog::CANCEL);

    // Confirming only sets the quit flags; nothing is sent to the daemon yet.
    let message = apply_confirm_target(&mut app, ConfirmTarget::QuitAll);
    assert!(message.is_none());
    assert!(app.quit_daemon);
    assert!(app.should_detach);

    // Cancelling leaves the session alone.
    let mut app = ClientApp::new(two_space_snapshot());
    app.open_quit_dialog(area);
    app.dialog = None;
    assert!(!app.quit_daemon);
    assert!(!app.should_detach);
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
        app.dialog.as_ref().map(|d| d.target),
        Some(ConfirmTarget::Window(7))
    );

    let mut app = ClientApp::new(two_space_snapshot());
    app.open_close_space_dialog(2, area);
    assert_eq!(
        app.dialog.as_ref().map(|d| d.target),
        Some(ConfirmTarget::Space(2))
    );

    let mut app = ClientApp::new(two_space_snapshot());
    app.open_quit_dialog(area);
    assert_eq!(
        app.dialog.as_ref().map(|d| d.target),
        Some(ConfirmTarget::QuitAll)
    );

    // All three share the same accepted-action mapping.
    assert_eq!(
        apply_confirm_target(&mut app, ConfirmTarget::Window(7)),
        Some(ClientMessage::CloseWindow { id: 7 })
    );
    assert_eq!(
        apply_confirm_target(&mut app, ConfirmTarget::Space(2)),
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

    let dialog = app.dialog.as_ref().unwrap();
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
    assert!(app.dialog.is_none());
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
    let menu = app.menu.as_ref().unwrap();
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
    let menu = app.menu.as_ref().unwrap();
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
    assert_eq!(app.desktop_selected, None);
    assert_eq!(app.topmost_in_active_space(), Some(1));
}

#[test]
fn desktop_selection_is_dropped_when_it_leaves_the_active_space() {
    let mut app = ClientApp::new(two_space_snapshot());
    app.desktop_selected = Some(2); // lives on space 2, space 1 active
    let snap = app.snapshot.clone();
    app.apply_snapshot(snap);
    assert_eq!(app.desktop_selected, None);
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
    let mut dialog = app.dialog.clone().unwrap();
    dialog.relayout(small);
    let mut buffer = Buffer::empty(small);
    render_dialog(&mut buffer, small, &dialog, None);

    // Even a pathologically tiny area must not panic.
    let tiny = Rect::new(0, 0, 120, 6);
    let mut d2 = app.dialog.clone().unwrap();
    d2.relayout(tiny);
    let mut buf2 = Buffer::empty(tiny);
    render_dialog(&mut buf2, tiny, &d2, None);

    // And a dialog that was never relaid out (stale coords) still cannot escape the buffer.
    let stale = app.dialog.clone().unwrap();
    let mut buf3 = Buffer::empty(small);
    render_dialog(&mut buf3, small, &stale, None);
}

#[test]
fn default_color_reverse_video_is_preserved() {
    let mut win = sample_window(
        1,
        RectDto {
            x: 0,
            y: 0,
            width: 30,
            height: 8,
        },
        1,
        false,
    );
    win.rows = 6;
    win.cols = 28;
    let mut cells = blank_cells(6, 28);
    cells[0].inverse = true;
    cells[0].text = "R".to_string();
    win.cells = cells;

    let area = Rect::new(0, 0, 40, 12);
    let mut buffer = Buffer::empty(area);
    render_window(
        &mut buffer,
        area,
        &win,
        win.rect,
        true,
        false,
        false,
        None,
        None,
        None,
        NATIVE_BUTTON_STYLE,
    );
    let cell = &buffer[(1, 1)];
    assert!(
        cell.modifier.contains(Modifier::REVERSED),
        "default-color inverse cells must render as reversed"
    );
}

#[test]
fn upper_window_border_does_not_inherit_lower_cell_attributes() {
    let area = Rect::new(0, 0, 80, 24);
    let mut lower = sample_window(
        1,
        RectDto {
            x: 2,
            y: 2,
            width: 60,
            height: 14,
        },
        1,
        false,
    );
    lower.rows = 12;
    lower.cols = 58;
    let mut cells = blank_cells(12, 58);
    for c in &mut cells {
        c.bg = crate::protocol::CellColor::Indexed(4); // blue
        c.underline = true;
    }
    lower.cells = cells;

    let mut upper = sample_window(
        2,
        RectDto {
            x: 0,
            y: 0,
            width: 70,
            height: 18,
        },
        2,
        false,
    );
    upper.rows = 16;
    upper.cols = 68;
    upper.cells = blank_cells(16, 68);

    let mut buffer = Buffer::empty(area);
    render_window(
        &mut buffer,
        area,
        &lower,
        lower.rect,
        false,
        false,
        false,
        None,
        None,
        None,
        NATIVE_BUTTON_STYLE,
    );
    render_window(
        &mut buffer,
        area,
        &upper,
        upper.rect,
        true,
        false,
        false,
        None,
        None,
        None,
        NATIVE_BUTTON_STYLE,
    );

    // Top border row of the upper window must not carry the blue bg / underline from below.
    for x in 1..69u16 {
        let cell = &buffer[(x, 0)];
        assert_eq!(cell.bg, Color::Reset, "border bg leaked at col {x}");
        assert!(
            !cell.modifier.contains(Modifier::UNDERLINED),
            "border underline leaked at col {x}"
        );
    }
}

#[test]
fn paste_is_routed_by_modal_state_not_just_window_focus() {
    let sink = MockSink::default();
    let mut app = ClientApp::new(two_space_snapshot());

    // Focused window receives paste directly.
    handle_paste(&mut app, "hello", &sink).unwrap();
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 1,
            data: b"hello".to_vec(),
        }]
    );

    // Rename prompt captures single-line paste and swallows control characters without leaking to PTY.
    app.open_rename_prompt(1);
    handle_paste(&mut app, "BUILD\n\x07", &sink).unwrap();
    assert!(sink.take().is_empty());
    let prompt = app.rename.as_ref().unwrap();
    assert_eq!(prompt.buffer, "BUILD");
    assert!(!prompt.pristine);

    // Confirmation dialog swallows paste completely.
    app.rename = None;
    app.open_quit_dialog(Rect::new(0, 0, 120, 36));
    handle_paste(&mut app, "rm -rf", &sink).unwrap();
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

    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::ALT),
        &sink,
        Size::new(120, 36),
    )
    .unwrap();
    assert!(app.menu.is_some());
    assert_eq!(app.key_route(), KeyRoute::Menu);
    assert!(sink.take().is_empty());
}

#[test]
fn rename_prompt_accepts_shifted_uppercase_characters() {
    let sink = MockSink::default();
    let mut app = ClientApp::new(two_space_snapshot());
    app.open_rename_prompt(1);
    assert!(app.rename.as_ref().unwrap().pristine);
    for ch in "BUILD".chars() {
        handle_key_event(
            &mut app,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::SHIFT),
            &sink,
            Size::new(120, 36),
        )
        .unwrap();
    }
    let prompt = app.rename.as_ref().unwrap();
    assert_eq!(prompt.buffer, "BUILD");
    assert!(!prompt.pristine);
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &sink,
        Size::new(120, 36),
    )
    .unwrap();
    assert!(app.rename.is_none());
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
    let menu = app.menu.as_ref().unwrap();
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
    let main_menu = app.menu.as_ref().unwrap();
    assert!(
        !main_menu.rows().contains(&MenuRow::Separator),
        "main menu already has headers and must not insert separator lines"
    );

    app.open_pill_menu(1, area, 10);
    let pill_menu = app.menu.as_ref().unwrap();
    assert!(
        !pill_menu.rows().contains(&MenuRow::Separator),
        "pill menu already has headers and must not insert separator lines"
    );

    app.open_space_menu(1, area, 10);
    let space_menu = app.menu.as_ref().unwrap();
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

    let menu = app.menu.as_ref().unwrap();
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
    handle_mouse_event(&mut app, scroll_down, compact, &sink).unwrap();
    let menu = app.menu.as_ref().unwrap();
    assert_eq!(menu.scroll_offset, 1);
    assert!(menu.can_scroll_up());
    assert_ne!(menu.item_at(menu.x + 2, menu.y + 1), top_before);

    // Pressing End jumps to the last actionable item (QuitAll) and scrolls it into view.
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
        &sink,
        compact_size,
    )
    .unwrap();
    let menu = app.menu.as_ref().unwrap();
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
fn wide_unicode_titles_align_title_caps_and_dock_bounds() {
    let mut win = sample_window(
        1,
        RectDto {
            x: 0,
            y: 0,
            width: 40,
            height: 10,
        },
        1,
        false,
    );
    win.title = "终端窗口".to_string(); // 4 chars, 8 display columns
    win.rows = 8;
    win.cols = 38;
    win.cells = blank_cells(8, 38);

    let area = Rect::new(0, 0, 80, 20);
    let mut buf = Buffer::empty(area);
    render_window(
        &mut buf,
        area,
        &win,
        win.rect,
        true,
        false,
        false,
        None,
        None,
        None,
        ButtonStyle::Mac,
    );

    // Title pill right cap must sit at col 37 (width 40 - 3) with no overlap or gap.
    assert_eq!(buf[(37, 0)].symbol(), TITLE_CAP_RIGHT.to_string());
    // Body is " 终端窗口 " => 1 + 8 + 1 = 10 columns, so left cap sits at 37 - 10 - 1 = 26.
    assert_eq!(buf[(26, 0)].symbol(), TITLE_CAP_LEFT.to_string());

    // Dock pill width must match terminal display width, not scalar char count.
    let snap = sample_snapshot(vec![win]);
    let dock = layout_dock_items(&snap, area);
    let win_item = dock
        .iter()
        .find(|i| i.action == DockItemAction::Window(1))
        .unwrap();
    assert_eq!(win_item.width, 10);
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
fn cached_cells_are_not_reused_when_window_dimensions_change() {
    let mut win_v1 = sample_window(
        1,
        RectDto {
            x: 0,
            y: 0,
            width: 30,
            height: 10,
        },
        1,
        false,
    );
    win_v1.rows = 8;
    win_v1.cols = 28;
    win_v1.cells = blank_cells(8, 28);
    let mut app = ClientApp::new(sample_snapshot(vec![win_v1]));

    let mut win_v2 = sample_window(
        1,
        RectDto {
            x: 0,
            y: 0,
            width: 40,
            height: 12,
        },
        1,
        false,
    );
    win_v2.rows = 10;
    win_v2.cols = 38;
    win_v2.cells = Vec::new();
    app.apply_snapshot(sample_snapshot(vec![win_v2]));
    assert!(
        app.snapshot.windows[0].cells.is_empty(),
        "stale cells with mismatched grid dimensions must not be reused"
    );
}

#[test]
fn dock_labels_show_alert_marker_when_not_busy() {
    use crate::client::dock::{dock_label, space_chip_label};

    let mut win = sample_window(
        1,
        RectDto {
            x: 0,
            y: 0,
            width: 30,
            height: 10,
        },
        1,
        false,
    );
    win.title = "zsh".to_string();
    assert_eq!(dock_label(&win, false), " zsh ");

    win.has_alert = true;
    assert_eq!(dock_label(&win, false), " • zsh ");

    // Busy indicator takes precedence over alert indicator.
    win.busy = true;
    assert_eq!(dock_label(&win, false), " ◆ zsh ");

    let mut space = SpaceSnapshot {
        id: 1,
        name: "work".to_string(),
        focused_window: None,
        window_count: 1,
        busy_count: 0,
        alert_count: 0,
    };
    assert_eq!(space_chip_label(&space), " work ");

    space.alert_count = 1;
    assert_eq!(space_chip_label(&space), " •work ");

    space.busy_count = 1;
    assert_eq!(space_chip_label(&space), " ◆work ");
}

#[test]
fn title_caps_use_standard_box_drawing_glyphs() {
    assert_eq!(TITLE_CAP_LEFT, '┤');
    assert_eq!(TITLE_CAP_RIGHT, '├');
    let row = render_title_row(ButtonStyle::Mac);
    assert!(row.contains('┤') && row.contains('├'));
    assert!(!row.contains('\u{e0b6}') && !row.contains('\u{e0b4}'));
}

#[test]
fn scrollback_badge_renders_hovers_and_clicks_to_reset() {
    let area = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(
        1,
        RectDto {
            x: 10,
            y: 4,
            width: 50,
            height: 14,
        },
        1,
        false,
    );
    win.modes.scrollback = 42;
    win.modes.scrollback_len = 800;
    win.rows = 12;
    win.cols = 48;
    win.cells = blank_cells(12, 48);

    let (label, start_x, end_x, badge_row) =
        scrollback_badge_layout(win.rect, 42, 800, area.width, area.height)
            .expect("scrollback badge should fit on bottom border");
    assert_eq!(label, " ↑ 42/800 ");
    assert_eq!(badge_row, win.rect.y + win.rect.height - 1);

    // Compact label when scrollback_len == 0.
    let (compact_label, _, _, _) = scrollback_badge_layout(win.rect, 7, 0, area.width, area.height)
        .expect("compact badge fits");
    assert_eq!(compact_label, " ↑ 7 ");

    // No badge at live bottom.
    assert!(scrollback_badge_layout(win.rect, 0, 800, area.width, area.height).is_none());

    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    let mut buf = Buffer::empty(area);
    render_desktop(&mut buf, area, &app);

    let rendered: String = (start_x..end_x)
        .map(|x| buf[(x, badge_row)].symbol().to_string())
        .collect();
    assert_eq!(rendered, " ↑ 42/800 ");
    assert_eq!(buf[(start_x, badge_row)].fg, ACCENT);
    assert!(
        buf[(start_x, badge_row)]
            .modifier
            .contains(Modifier::REVERSED)
    );

    // Hit-test and hover recognize the badge rather than bottom resize edge.
    assert_eq!(
        app.hit_test(start_x + 1, badge_row, area),
        HitRegion::WindowScrollReset(1)
    );
    assert_eq!(
        chrome_hover_target(&app, area, Some((start_x + 1, badge_row))),
        Some(ChromeHoverTarget::WindowScrollReset(1))
    );

    // Clicking the badge sends ResetScroll.
    let sink = MockSink::default();
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: start_x + 1,
        row: badge_row,
        modifiers: KeyModifiers::NONE,
    };
    handle_mouse_event(&mut app, click, area, &sink).unwrap();
    let sent = sink.take();
    assert!(
        sent.contains(&ClientMessage::ResetScroll { id: 1 }),
        "expected ResetScroll, got {sent:?}"
    );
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
    handle_mouse_event(&mut app, down, area, &sink).unwrap();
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
    handle_mouse_event(&mut app, drag1, area, &sink).unwrap();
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
    handle_mouse_event(&mut app, drag2, area, &sink).unwrap();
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
    handle_mouse_event(&mut app, up, area, &sink).unwrap();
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
    handle_mouse_event(&mut app2, down, area, &sink).unwrap();
    handle_mouse_event(&mut app2, drag1, area, &sink).unwrap();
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
    handle_mouse_event(&mut app, down, area, &sink).unwrap();
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 61,
        row: 21,
        modifiers: KeyModifiers::NONE,
    };
    handle_mouse_event(&mut app, drag, area, &sink).unwrap();

    // New outer size is 52x18 -> inner size is 50×16.
    let rect = app.effective_rect(&app.snapshot.windows[0], area);
    assert_eq!(rect.width, 52);
    assert_eq!(rect.height, 18);

    let mut buf = Buffer::empty(area);
    render_desktop(&mut buf, area, &app);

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
    dispatch_menu_action(
        &mut app,
        MenuAction::TileWindow(1, SnapSlot::Left),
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

    // Master + Stack promotes the focused window (#2) into the primary left pane.
    dispatch_menu_action(&mut app, MenuAction::TileMasterStack, area, &sink).unwrap();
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
    dispatch_menu_action(&mut app, MenuAction::TileGrid, area, &sink).unwrap();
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
    dispatch_menu_action(&mut app, MenuAction::CascadeWindows, area, &sink).unwrap();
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
    let title_menu = app.menu.as_ref().unwrap();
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
    let pill_menu = app.menu.as_ref().unwrap();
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
    let main_menu = app.menu.as_ref().unwrap();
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
fn many_spaces_overflow_into_space_picker_without_crowding_windows() {
    let mut snap = sample_snapshot(vec![sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 30,
            height: 10,
        },
        1,
        false,
    )]);
    snap.spaces = (1..=12u64)
        .map(|id| SpaceSnapshot {
            id,
            name: format!("sp{id}"),
            focused_window: (id == 10).then_some(1),
            window_count: u16::from(id == 10),
            busy_count: u16::from(id == 3),
            alert_count: u16::from(id == 5),
        })
        .collect();
    snap.active_space = 10;
    snap.windows[0].space = 10;
    snap.windows[0].title = "editor".to_string();

    let area = Rect::new(0, 0, 80, 24);
    let mut app = ClientApp::new(snap);
    app.dock_items = layout_dock_items(&app.snapshot, area);

    let shown_spaces: Vec<u64> = app
        .dock_items
        .iter()
        .filter_map(|i| match i.action {
            DockItemAction::Space(id) => Some(id),
            _ => None,
        })
        .collect();
    let space_overflow = app
        .dock_items
        .iter()
        .find_map(|i| match i.action {
            DockItemAction::SpaceOverflow(n) => Some((i.x, i.width, n)),
            _ => None,
        })
        .expect("many spaces must collapse into a space overflow pill");

    // Active space stays visible even when it sits near the end of the space list.
    assert!(
        shown_spaces.contains(&10),
        "active space 10 must remain visible in {shown_spaces:?}"
    );
    assert_eq!(shown_spaces.len() + space_overflow.2, 12);

    // The active window pill still fits because the space section width is capped.
    assert!(
        app.dock_items
            .iter()
            .any(|i| i.action == DockItemAction::Window(1)),
        "window pill must not be crowded off the dock by spaces"
    );

    // Hit-test, hover, and clicking the space overflow pill open the scrollable space picker.
    let bar_y = area.height - 1;
    assert_eq!(
        app.hit_test(space_overflow.0 + 1, bar_y, area),
        HitRegion::DockSpaceOverflow
    );
    assert_eq!(
        chrome_hover_target(&app, area, Some((space_overflow.0 + 1, bar_y))),
        Some(ChromeHoverTarget::DockSpaceOverflow)
    );

    let sink = MockSink::default();
    handle_mouse_event(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: space_overflow.0 + 1,
            row: bar_y,
            modifiers: KeyModifiers::NONE,
        },
        area,
        &sink,
    )
    .unwrap();

    let menu = app.menu.as_ref().expect("space overflow picker opened");
    assert_eq!(menu.kind, MenuKind::SpaceOverflow);
    let actions: Vec<MenuAction> = menu.items.iter().filter_map(|i| i.action.clone()).collect();
    assert_eq!(actions.len(), 12);
    assert_eq!(actions[9], MenuAction::SwitchSpace(10));
    assert!(
        menu.items
            .iter()
            .any(|i| i.label.contains("● ") && i.label.contains("sp10"))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.label.contains("◆ ") && i.label.contains("sp3"))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.label.contains("• ") && i.label.contains("sp5"))
    );
}

#[test]
fn narrow_dock_shows_overflow_pill_and_opens_window_picker() {
    let windows: Vec<WindowSnapshot> = (1..=5)
        .map(|id| {
            let mut w = sample_window(
                id,
                RectDto {
                    x: 2,
                    y: 1,
                    width: 30,
                    height: 10,
                },
                id,
                id == 4,
            );
            w.title = format!("shell-{id}");
            w.busy = id == 3;
            w
        })
        .collect();
    let mut snap = sample_snapshot(windows);
    snap.spaces[0].focused_window = Some(2);

    // Menu (8) + divider (3) + space " 1 " (3) + gap (1) + plus (3) + divider (3) = 21.
    // Each window pill " shell-N " is 9 cols + 1 gap; width 46 fits 2 pills + " +3 " (4 cols).
    let narrow = Rect::new(0, 0, 46, 20);
    let mut app = ClientApp::new(snap);
    app.dock_items = layout_dock_items(&app.snapshot, narrow);

    let shown_windows: Vec<WindowId> = app
        .dock_items
        .iter()
        .filter_map(|i| match i.action {
            DockItemAction::Window(id) => Some(id),
            _ => None,
        })
        .collect();
    let overflow = app
        .dock_items
        .iter()
        .find_map(|i| match i.action {
            DockItemAction::WindowOverflow(n) => Some((i.x, i.width, n)),
            _ => None,
        })
        .expect("overflow pill must appear when active-space windows do not all fit");

    assert!(
        !shown_windows.is_empty() && shown_windows.len() < 5,
        "expected partial window fit, got {shown_windows:?}"
    );
    assert_eq!(shown_windows.len() + overflow.2, 5);
    assert_eq!(overflow.1, overflow_pill_label(overflow.2).len() as u16);
    assert!(overflow.0 + overflow.1 < narrow.width);

    // Hit-testing and hover target recognize the overflow pill.
    let bar_y = narrow.height - 1;
    assert_eq!(
        app.hit_test(overflow.0 + 1, bar_y, narrow),
        HitRegion::DockWindowOverflow
    );
    assert_eq!(
        chrome_hover_target(&app, narrow, Some((overflow.0 + 1, bar_y))),
        Some(ChromeHoverTarget::DockWindowOverflow)
    );

    // Left-clicking the overflow pill opens the window picker listing all 5 active-space windows.
    let sink = MockSink::default();
    handle_mouse_event(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: overflow.0 + 1,
            row: bar_y,
            modifiers: KeyModifiers::NONE,
        },
        narrow,
        &sink,
    )
    .unwrap();

    let menu = app.menu.as_ref().expect("overflow picker menu opened");
    assert_eq!(menu.kind, MenuKind::WindowOverflow);
    let actions: Vec<MenuAction> = menu.items.iter().filter_map(|i| i.action.clone()).collect();
    assert_eq!(
        actions,
        vec![
            MenuAction::FocusWindow(1),
            MenuAction::FocusWindow(2),
            MenuAction::FocusWindow(3),
            MenuAction::ShowWindow(4), // minimized window restores
            MenuAction::FocusWindow(5),
        ]
    );
    // Focused, busy, and hidden indicators appear in the labels (unique titles omit #id).
    assert!(
        menu.items
            .iter()
            .any(|i| i.label.contains("● ") && i.label.contains("shell-2"))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.label.contains("◆ ") && i.label.contains("shell-3"))
    );
    assert!(
        menu.items
            .iter()
            .any(|i| i.label.contains("○ ") && i.label.contains("shell-4"))
    );

    // Clicking the minimized window entry dispatches SetMinimized { minimized: false }.
    let idx_4 = menu
        .items
        .iter()
        .position(|i| i.action == Some(MenuAction::ShowWindow(4)))
        .unwrap();
    let row_y = menu.visible_row_y(idx_4).unwrap();
    let click_x = menu.x + 2;
    handle_mouse_event(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: click_x,
            row: row_y,
            modifiers: KeyModifiers::NONE,
        },
        narrow,
        &sink,
    )
    .unwrap();
    assert!(app.menu.is_none());
    assert_eq!(
        sink.take(),
        vec![ClientMessage::SetMinimized {
            id: 4,
            minimized: false,
        }]
    );
}

#[test]
fn dock_dividers_align_between_sections_without_overlapping_hit_boxes() {
    let area = Rect::new(0, 0, 100, 24);
    let mut app = ClientApp::new(two_space_snapshot());
    app.dock_items = layout_dock_items(&app.snapshot, area);

    // Items are strictly non-overlapping and sorted left-to-right.
    for pair in app.dock_items.windows(2) {
        assert!(
            pair[0].x + pair[0].width < pair[1].x,
            "dock items overlapped or touched without gap: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }

    let dividers = dock_divider_columns(&app.dock_items);
    assert_eq!(
        dividers.len(),
        2,
        "expected menu|spaces and spaces|windows dividers"
    );

    let mut buf = Buffer::empty(area);
    render_dock(&mut buf, area, &app);
    let bar_y = area.height - 1;

    // Each divider renders `│` and is not inside any item's hit box.
    for &col in &dividers {
        assert_eq!(buf[(col, bar_y)].symbol(), "│");
        assert!(buf[(col, bar_y)].modifier.contains(Modifier::DIM));
        assert_eq!(app.hit_test(col, bar_y, area), HitRegion::DesktopBackground);
    }

    // Every rendered label matches its exact hit-box range.
    for item in &app.dock_items {
        let rendered: String = (item.x..item.x + item.width)
            .map(|x| buf[(x, bar_y)].symbol().to_string())
            .collect();
        let expected = match item.action {
            DockItemAction::Menu => DOCK_MENU_LABEL.to_string(),
            DockItemAction::Space(id) => space_chip_label(app.space_by_id(id).unwrap()),
            DockItemAction::NewSpace => " + ".to_string(),
            DockItemAction::Window(id) => dock_label(app.window(id).unwrap(), false),
            DockItemAction::SpaceOverflow(n) | DockItemAction::WindowOverflow(n) => {
                overflow_pill_label(n)
            }
        };
        assert_eq!(rendered, expected, "mismatch for {:?}", item.action);
    }

    // Default session keeps the right side of the dock clean.
    let bar_text: String = (0..area.width)
        .map(|x| buf[(x, bar_y)].symbol().to_string())
        .collect();
    assert!(
        !bar_text.contains("[default]"),
        "default session must not clutter the dock, got: {bar_text:?}"
    );

    // Named sessions display their compact [name] badge on the right when space permits.
    app.snapshot.session_name = "work".to_string();
    let mut named_buf = Buffer::empty(area);
    render_dock(&mut named_buf, area, &app);
    let named_bar: String = (0..area.width)
        .map(|x| named_buf[(x, bar_y)].symbol().to_string())
        .collect();
    assert!(
        named_bar.contains("[work]"),
        "expected [work] badge for named session, got: {named_bar:?}"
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
    app.dock_items = layout_dock_items(&app.snapshot, area);

    // Middle-click idle window pill -> closes immediately.
    let w1_x = app
        .dock_items
        .iter()
        .find(|i| i.action == DockItemAction::Window(1))
        .unwrap()
        .x;
    handle_mouse_event(
        &mut app,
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
    assert!(app.dialog.is_none());
    assert_eq!(sink.take(), vec![ClientMessage::CloseWindow { id: 1 }]);

    // Middle-click busy window pill -> opens confirmation dialog.
    let w2_x = app
        .dock_items
        .iter()
        .find(|i| i.action == DockItemAction::Window(2))
        .unwrap()
        .x;
    handle_mouse_event(
        &mut app,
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
        app.dialog.as_ref().map(|d| d.target),
        Some(ConfirmTarget::Window(2))
    );
    app.dialog = None;

    // Middle-click empty space chip -> closes immediately.
    let s2_x = app
        .dock_items
        .iter()
        .find(|i| i.action == DockItemAction::Space(2))
        .unwrap()
        .x;
    handle_mouse_event(
        &mut app,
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
    assert!(app.dialog.is_none());
    assert_eq!(sink.take(), vec![ClientMessage::CloseSpace { id: 2 }]);

    // Middle-click populated space chip -> opens confirmation dialog.
    let s1_x = app
        .dock_items
        .iter()
        .find(|i| i.action == DockItemAction::Space(1))
        .unwrap()
        .x;
    handle_mouse_event(
        &mut app,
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
        app.dialog.as_ref().map(|d| d.target),
        Some(ConfirmTarget::Space(1))
    );
    app.dialog = None;

    // Middle-click the last remaining space chip -> ignored.
    snap.spaces.retain(|s| s.id == 1);
    let mut single_space_app = ClientApp::new(snap);
    single_space_app.dock_items = layout_dock_items(&single_space_app.snapshot, area);
    let only_space_x = single_space_app
        .dock_items
        .iter()
        .find(|i| i.action == DockItemAction::Space(1))
        .unwrap()
        .x;
    handle_mouse_event(
        &mut single_space_app,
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
    assert!(single_space_app.dialog.is_none());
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
    let prompt = app.rename.as_ref().unwrap();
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
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    let prompt = app.rename.as_ref().unwrap();
    assert_eq!(prompt.buffer, "buil");
    assert!(!prompt.pristine);

    // Once not pristine, typing appends rather than clearing.
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(app.rename.as_ref().unwrap().buffer, "built");

    // Ctrl+W deletes the last word; typing a second word then pressing Ctrl+W keeps the first.
    for ch in " app".chars() {
        handle_key_event(
            &mut app,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            &sink,
            size,
        )
        .unwrap();
    }
    assert_eq!(app.rename.as_ref().unwrap().buffer, "built app");
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(app.rename.as_ref().unwrap().buffer, "built ");

    // Ctrl+U clears the entire buffer.
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(app.rename.as_ref().unwrap().buffer, "");

    // Arrow key exits pristine without erasing, so subsequent typing appends to existing name.
    app.open_rename_prompt(2);
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert!(!app.rename.as_ref().unwrap().pristine);
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(app.rename.as_ref().unwrap().buffer, "build2");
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
    app.dock_items = layout_dock_items(&app.snapshot, area);

    // Bottom-right corner of the window is at (39, 13).
    let corner = (39, 13);
    let expected_edges = ResizeEdges {
        left: false,
        right: true,
        top: false,
        bottom: true,
    };
    assert_eq!(
        chrome_hover_target(&app, area, Some(corner)),
        Some(ChromeHoverTarget::WindowResizeEdge(1, expected_edges))
    );

    // Moving onto the resize corner triggers a redraw because hover target changed.
    let sink = MockSink::default();
    let redraw = handle_mouse_event(
        &mut app,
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
    render_desktop(&mut buf, area, &app);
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
fn menus_omit_inapplicable_actions_and_click_inside_rename_keeps_it_open() {
    let area = Rect::new(0, 0, 120, 36);
    let sink = MockSink::default();

    // Empty single-space session: no Windows section, no Close space, Quit skips confirmation.
    let mut app = ClientApp::new(sample_snapshot(Vec::new()));
    app.open_main_menu(area);
    let menu = app.menu.as_ref().unwrap();
    assert!(!menu.items.iter().any(|i| matches!(
        i.action,
        Some(MenuAction::TileGrid | MenuAction::HideAllWindows | MenuAction::FocusDesktop)
    )));

    dispatch_menu_action(&mut app, MenuAction::QuitAll, area, &sink).unwrap();
    assert!(app.dialog.is_none());
    assert!(app.quit_daemon);
    assert!(app.should_detach);

    // Single-space context menu omits Close space instead of rendering a disabled item.
    app.open_space_menu(1, area, 10);
    assert!(
        !app.menu
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|i| matches!(i.action, Some(MenuAction::CloseSpace(_))))
    );

    // Clicking inside the rename box keeps it open; clicking outside dismisses it.
    app.open_rename_prompt(1);
    let (rx, ry, _, _) = crate::client::model::RenamePrompt::layout(area).unwrap();
    handle_mouse_event(
        &mut app,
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
    assert!(app.rename.is_some());

    handle_mouse_event(
        &mut app,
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
    assert!(app.rename.is_none());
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
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::SHIFT),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(sink.take(), vec![ClientMessage::SwitchSpace { id: 2 }]);

    // Two clicks far apart on empty desktop do NOT trigger double-click CreateWindow.
    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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
        app.pending_clipboard,
        vec![("c".to_string(), "d29ybGQ=".to_string())] // base64("world")
    );
    app.pending_clipboard.clear();

    // Highlighted selection renders reversed on the selected cells.
    let mut buf = Buffer::empty(area);
    render_desktop(&mut buf, area, &app);
    assert!(buf[(11, 3)].modifier.contains(Modifier::REVERSED));
    assert!(buf[(15, 3)].modifier.contains(Modifier::REVERSED));
    assert!(!buf[(10, 3)].modifier.contains(Modifier::REVERSED));

    // Typing into the focused window clears the selection.
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert!(app.selection.is_none());

    // Double-clicking "second" on row 1 (screen col 7, row 4) selects the whole word and copies it.
    for _ in 0..2 {
        handle_mouse_event(
            &mut app,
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
        app.pending_clipboard,
        vec![("c".to_string(), "c2Vjb25k".to_string())] // base64("second")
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
    app.dock_items = layout_dock_items(&app.snapshot, area);

    // Open main menu, then right-click window 1's title bar directly -> switches in one click.
    app.open_main_menu(area);
    assert_eq!(app.menu.as_ref().map(|m| m.kind), Some(MenuKind::Main));
    handle_mouse_event(
        &mut app,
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
    assert_eq!(
        app.menu.as_ref().map(|m| m.kind),
        Some(MenuKind::WindowTitle(1))
    );

    // Left-clicking the ≡ Menu dock button while a different menu is open switches directly.
    let menu_btn_x = app
        .dock_items
        .iter()
        .find(|i| i.action == DockItemAction::Menu)
        .unwrap()
        .x;
    handle_mouse_event(
        &mut app,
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
    assert_eq!(app.menu.as_ref().map(|m| m.kind), Some(MenuKind::Main));

    // Clicking ≡ Menu again toggles it closed.
    handle_mouse_event(
        &mut app,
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
    assert!(app.menu.is_none());

    // Creating a new window carries the client's working directory.
    dispatch_menu_action(&mut app, MenuAction::NewWindowDefault, area, &sink).unwrap();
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
    handle_mouse_event(
        &mut app,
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

    handle_mouse_event(
        &mut app,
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
    render_desktop(&mut buf, area, &app);
    assert_eq!(buf[(0, 0)].symbol(), "╭");
    assert_eq!(buf[(0, 0)].fg, ACCENT);
    assert_eq!(buf[(1, 0)].symbol(), "┄");
    assert_eq!(buf[(59, 0)].symbol(), "╮");
    assert_eq!(buf[(0, 1)].symbol(), "┆");

    // Releasing sends SnapWindow for the left half.
    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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

    handle_mouse_event(
        &mut app,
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

    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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

    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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
    handle_mouse_event(
        &mut app,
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

    dispatch_menu_action(&mut app, MenuAction::TileMasterStack, area, &sink).unwrap();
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
    handle_mouse_event(
        &mut app,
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

    handle_mouse_event(
        &mut app,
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
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert!(sink.take().is_empty());

    for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('q')] {
        handle_key_event(
            &mut app,
            KeyEvent::new(code, KeyModifiers::NONE),
            &sink,
            size,
        )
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
    assert!(app.prefix_enabled);
    assert!(!app.prefix_armed);

    // Prefix arming intercepts Ctrl+B in a focused window and shows `^B …` in the dock.
    let ctrl_b = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
    handle_key_event(&mut app, ctrl_b, &sink, size).unwrap();
    assert!(app.prefix_armed);
    assert!(sink.take().is_empty());

    let mut buf = Buffer::empty(area);
    app.dock_items = layout_dock_items(&app.snapshot, area);
    render_dock(&mut buf, area, &app);
    let dock_row: String = (0..area.width)
        .map(|x| buf[(x, area.height - 1)].symbol())
        .collect();
    assert!(dock_row.contains("^B …"), "dock row: {dock_row}");

    // Second Ctrl+B sends literal 0x02 to the focused window and disarms.
    handle_key_event(&mut app, ctrl_b, &sink, size).unwrap();
    assert!(!app.prefix_armed);
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 2,
            data: vec![0x02],
        }]
    );

    // Prefix + c creates a new window; Prefix + n cycles window focus; Prefix + Left snaps left.
    handle_key_event(&mut app, ctrl_b, &sink, size).unwrap();
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert!(matches!(
        sink.take().as_slice(),
        [ClientMessage::CreateWindow { .. }]
    ));

    handle_key_event(&mut app, ctrl_b, &sink, size).unwrap();
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(sink.take(), vec![ClientMessage::FocusWindow { id: 1 }]);

    handle_key_event(&mut app, ctrl_b, &sink, size).unwrap();
    handle_key_event(
        &mut app,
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
    handle_key_event(&mut app, ctrl_b, &sink, size).unwrap();
    handle_key_event(
        &mut app,
        KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT),
        &sink,
        size,
    )
    .unwrap();
    assert!(!app.prefix_enabled);
    assert!(!app.prefix_armed);

    let mut raw_buf = Buffer::empty(area);
    render_dock(&mut raw_buf, area, &app);
    let raw_dock: String = (0..area.width)
        .map(|x| raw_buf[(x, area.height - 1)].symbol())
        .collect();
    assert!(raw_dock.contains("RAW"), "raw dock: {raw_dock}");

    handle_key_event(&mut app, ctrl_b, &sink, size).unwrap();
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
    dispatch_menu_action(&mut app, MenuAction::TogglePrefixShortcuts, area, &sink).unwrap();
    assert!(app.prefix_enabled);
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
    handle_key_event(&mut app, ctrl_b, &sink, size).unwrap();
    assert!(app.menu.is_none());
    assert!(!app.prefix_armed);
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
    handle_key_event(&mut custom, ctrl_b, &sink, size).unwrap();
    assert!(!custom.prefix_armed);
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 1,
            data: vec![0x02],
        }]
    );
    let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    handle_key_event(&mut custom, ctrl_a, &sink, size).unwrap();
    assert!(custom.prefix_armed);
    handle_key_event(&mut custom, ctrl_a, &sink, size).unwrap();
    assert!(!custom.prefix_armed);
    assert_eq!(
        sink.take(),
        vec![ClientMessage::PtyInput {
            id: 1,
            data: vec![0x01],
        }]
    );

    // `Prefix ?` opens the centered shortcut reference overlay and scrolls on compact screens.
    let compact = Size::new(80, 12);
    handle_key_event(&mut custom, ctrl_a, &sink, compact).unwrap();
    handle_key_event(
        &mut custom,
        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT),
        &sink,
        compact,
    )
    .unwrap();
    let help = custom.menu.as_ref().expect("help overlay should open");
    assert_eq!(help.kind, MenuKind::Help);
    assert_eq!(help.items[0].label, "Window shortcuts (Ctrl+A)");
    assert!(help.can_scroll_down());

    handle_key_event(
        &mut custom,
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &sink,
        compact,
    )
    .unwrap();
    assert_eq!(custom.menu.as_ref().unwrap().scroll_offset, 1);

    handle_key_event(
        &mut custom,
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &sink,
        compact,
    )
    .unwrap();
    assert!(custom.menu.is_none());

    // Bare `?` on desktop and `Keyboard shortcuts…` in the session menu open the same overlay.
    custom.snapshot.spaces[0].focused_window = None;
    handle_key_event(
        &mut custom,
        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT),
        &sink,
        size,
    )
    .unwrap();
    assert_eq!(custom.menu.as_ref().map(|m| m.kind), Some(MenuKind::Help));
    custom.close_menu();

    assert!(
        custom
            .session_menu_items()
            .iter()
            .any(|i| i.action == Some(MenuAction::ShowShortcutsHelp))
    );
    dispatch_menu_action(&mut custom, MenuAction::ShowShortcutsHelp, area, &sink).unwrap();
    assert_eq!(custom.menu.as_ref().map(|m| m.kind), Some(MenuKind::Help));
}
