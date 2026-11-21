use crate::client::app::{ClientApp, neighbouring_space};
use crate::client::dock::layout_dock_items;
use crate::client::geometry::compute_resized_rect;
use crate::client::keyboard::{handle_key_event, handle_paste};
use crate::client::model::{
    ButtonStyle, ConfirmDialog, ConfirmTarget, DockItemAction, HintAction, HitRegion, KeyRoute,
    MenuAction, MenuKind, MenuRow, NATIVE_BUTTON_STYLE, ResizeEdges, button_columns,
};
use crate::client::mouse::handle_mouse_event;
use crate::client::render::{
    desktop_hint_entries, layout_hint_card, render_dialog, render_menu, render_window,
};
use crate::client::runtime::{MessageSink, apply_confirm_target, close_needs_confirmation};
use crate::client::{TITLE_CAP_LEFT, TITLE_CAP_RIGHT};
use crate::protocol::{
    CellColor, CellSnapshot, ClientMessage, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, MouseEncoding,
    MouseMode, RectDto, SessionSnapshot, ShellInfo, SpaceSnapshot, TerminalModes, WindowId,
    WindowSnapshot,
};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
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
        minimized,
        maximized: false,
        z_order,
        exited: false,
        exit_code: None,
        busy: false,
        rows: rect.height.saturating_sub(2),
        cols: rect.width.saturating_sub(2),
        cells: Vec::new(),
        modes: modes(),
    }
}

fn sample_snapshot(windows: Vec<WindowSnapshot>) -> SessionSnapshot {
    SessionSnapshot {
        desktop_cols: 120,
        desktop_rows: 36,
        active_space: 1,
        spaces: vec![SpaceSnapshot {
            id: 1,
            name: "1".to_string(),
            focused_window: windows.last().map(|w| w.id),
            window_count: windows.len() as u16,
            busy_count: 0,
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
            },
            SpaceSnapshot {
                id: 2,
                name: "build".to_string(),
                focused_window: Some(2),
                window_count: 1,
                busy_count: 1,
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
    assert!(
        !empty
            .iter()
            .any(|(_, _, action)| *action == HintAction::NextSpace)
    );

    let with_spaces = desktop_hint_entries(true, true);
    assert!(
        with_spaces
            .iter()
            .any(|(_, _, action)| *action == HintAction::NextSpace)
    );

    let hidden = desktop_hint_entries(false, false);
    assert!(hidden.iter().any(|(key, _, _)| *key == "Enter"));
    assert!(hidden.iter().any(|(key, _, _)| *key == "Delete"));
    assert!(hidden.iter().any(|(key, _, _)| *key == "q"));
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
    // Borders and the title row are not actions.
    assert_eq!(card.action_at(card.x, card.rows[0].y), None);
    assert_eq!(card.action_at(card.x + 4, card.y + 1), None);

    // Hidden windows expose selection, activation and closing too.
    let card = layout_hint_card(false, false, area).expect("hint card fits");
    let actions: Vec<HintAction> = card.rows.iter().map(|row| row.action).collect();
    assert!(actions.contains(&HintAction::SelectWindow));
    assert!(actions.contains(&HintAction::ActivateWindow));
    assert!(actions.contains(&HintAction::CloseSelected));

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
    render_window(&mut buffer, area, &win, win.rect, true, None, style);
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
        None,
        NATIVE_BUTTON_STYLE,
    );
    render_window(
        &mut buffer,
        area,
        &upper,
        upper.rect,
        true,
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
        None,
        NATIVE_BUTTON_STYLE,
    );
    render_window(
        &mut buffer,
        area,
        &upper,
        upper.rect,
        true,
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
    assert!(mac.contains('●'));
    assert!(!mac.contains('□'));
    assert!(mac.contains(" ~/src "));

    let windows = render_title_row(ButtonStyle::Windows);
    assert!(windows.contains('─'));
    assert!(windows.contains('□'));
    assert!(windows.contains('✕'));
    assert!(windows.contains('-'));
    assert!(!windows.contains('●'));
    assert!(windows.contains(" ~/src "));

    // The title hugs the side away from the controls.
    assert_eq!(windows.chars().nth(2), Some(TITLE_CAP_LEFT));
    assert_eq!(mac.chars().nth(47), Some(TITLE_CAP_RIGHT));

    // Windows order is minimize, maximize, close, flush with the right side.
    let close = windows.chars().position(|c| c == '✕').unwrap();
    let max = windows.chars().position(|c| c == '□').unwrap();
    let min = windows.chars().position(|c| c == '-').unwrap();
    assert!(min < max && max < close);
    assert_eq!(close, 47, "close sits two columns inside the border at 49");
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
    assert!(dialog.line_one.contains("2 spaces"));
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
    assert!(dialog.line_one.contains('3'));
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
        None,
        NATIVE_BUTTON_STYLE,
    );
    render_window(
        &mut buffer,
        area,
        &upper,
        upper.rect,
        true,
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
    assert!(app.rename.as_ref().unwrap().buffer.ends_with("BUILD"));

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
    for ch in "BUILD".chars() {
        handle_key_event(
            &mut app,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::SHIFT),
            &sink,
            Size::new(120, 36),
        )
        .unwrap();
    }
    assert!(app.rename.as_ref().unwrap().buffer.ends_with("BUILD"));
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
            name: "1BUILD".to_string(),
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
    // Hide (0), Maximize (1), [sep], Close (2) => 4 content rows + 2 border rows = 6.
    assert_eq!(menu.height(), 6);
    let hide_y = menu.visible_row_y(0).unwrap();
    let max_y = menu.visible_row_y(1).unwrap();
    let close_y = menu.visible_row_y(2).unwrap();
    assert_eq!(max_y, hide_y + 1);
    assert_eq!(close_y, max_y + 2, "separator occupies a dedicated row");

    let sep_y = max_y + 1;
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
    render_window(&mut buf, area, &win, win.rect, true, None, ButtonStyle::Mac);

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
