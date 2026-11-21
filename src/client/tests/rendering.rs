use super::{
    MockSink, blank_cells, draw_desktop, draw_dock, sample_snapshot, sample_window,
    two_space_snapshot,
};
use crate::client::app::ClientApp;
use crate::client::dock::{
    dock_divider_columns, dock_label, layout_dock_items, overflow_pill_label, space_chip_label,
};
use crate::client::model::{
    ButtonStyle, ChromeHoverTarget, DockItemAction, HitRegion, MenuAction, MenuKind,
    NATIVE_BUTTON_STYLE, button_columns, scrollback_badge_layout,
};
use crate::client::render::render_window;
use crate::client::{ACCENT, DOCK_MENU_LABEL, TITLE_CAP_LEFT, TITLE_CAP_RIGHT};
use crate::protocol::{ClientMessage, RectDto, SpaceSnapshot, WindowId, WindowSnapshot};
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

#[test]
fn spaces_filter_windows_and_render_dock_chips() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(two_space_snapshot());
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    // Only the active space's window renders.
    let visible: Vec<WindowId> = app.visible_space_windows().iter().map(|w| w.id).collect();
    assert_eq!(visible, vec![1]);
    assert_eq!(app.focused_window().map(|w| w.id), Some(1));

    // Dock exposes a chip per space plus the new-space button.
    let chips: Vec<DockItemAction> = app.dock_items().iter().map(|item| item.action).collect();
    assert!(chips.contains(&DockItemAction::Space(1)));
    assert!(chips.contains(&DockItemAction::Space(2)));
    assert!(chips.contains(&DockItemAction::NewSpace));
    assert!(chips.contains(&DockItemAction::Window(1)));
    assert!(!chips.contains(&DockItemAction::Window(2)));

    let chip = app
        .dock_items()
        .iter()
        .find(|item| item.action == DockItemAction::Space(2))
        .unwrap();
    assert_eq!(
        app.hit_test(chip.x + 1, 35, area),
        HitRegion::DockSpaceChip(2)
    );
    let plus = app
        .dock_items()
        .iter()
        .find(|item| item.action == DockItemAction::NewSpace)
        .unwrap();
    assert_eq!(app.hit_test(plus.x + 1, 35, area), HitRegion::DockNewSpace);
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
    draw_desktop(&mut buf, area, &app);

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
        app.chrome_hover_target(area, Some((start_x + 1, badge_row))),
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
    app.handle_mouse_event(click, area, &sink).unwrap();
    let sent = sink.take();
    assert!(
        sent.contains(&ClientMessage::ResetScroll { id: 1 }),
        "expected ResetScroll, got {sent:?}"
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
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    let shown_spaces: Vec<u64> = app
        .dock_items()
        .iter()
        .filter_map(|i| match i.action {
            DockItemAction::Space(id) => Some(id),
            _ => None,
        })
        .collect();
    let space_overflow = app
        .dock_items()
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
        app.dock_items()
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
        app.chrome_hover_target(area, Some((space_overflow.0 + 1, bar_y))),
        Some(ChromeHoverTarget::DockSpaceOverflow)
    );

    let sink = MockSink::default();
    app.handle_mouse_event(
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

    let menu = app.menu().expect("space overflow picker opened");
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
    app.set_dock_items(layout_dock_items(&app.snapshot, narrow));

    let shown_windows: Vec<WindowId> = app
        .dock_items()
        .iter()
        .filter_map(|i| match i.action {
            DockItemAction::Window(id) => Some(id),
            _ => None,
        })
        .collect();
    let overflow = app
        .dock_items()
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
        app.chrome_hover_target(narrow, Some((overflow.0 + 1, bar_y))),
        Some(ChromeHoverTarget::DockWindowOverflow)
    );

    // Left-clicking the overflow pill opens the window picker listing all 5 active-space windows.
    let sink = MockSink::default();
    app.handle_mouse_event(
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

    let menu = app.menu().expect("overflow picker menu opened");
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
    app.handle_mouse_event(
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
    assert!(app.menu().is_none());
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
    app.set_dock_items(layout_dock_items(&app.snapshot, area));

    // Items are strictly non-overlapping and sorted left-to-right.
    for pair in app.dock_items().windows(2) {
        assert!(
            pair[0].x + pair[0].width < pair[1].x,
            "dock items overlapped or touched without gap: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }

    let dividers = dock_divider_columns(app.dock_items());
    assert_eq!(
        dividers.len(),
        2,
        "expected menu|spaces and spaces|windows dividers"
    );

    let mut buf = Buffer::empty(area);
    draw_dock(&mut buf, area, &app);
    let bar_y = area.height - 1;

    // Each divider renders `│` and is not inside any item's hit box.
    for &col in &dividers {
        assert_eq!(buf[(col, bar_y)].symbol(), "│");
        assert!(buf[(col, bar_y)].modifier.contains(Modifier::DIM));
        assert_eq!(app.hit_test(col, bar_y, area), HitRegion::DesktopBackground);
    }

    // Every rendered label matches its exact hit-box range.
    for item in app.dock_items() {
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
    draw_dock(&mut named_buf, area, &app);
    let named_bar: String = (0..area.width)
        .map(|x| named_buf[(x, bar_y)].symbol().to_string())
        .collect();
    assert!(
        named_bar.contains("[work]"),
        "expected [work] badge for named session, got: {named_bar:?}"
    );
}
