use super::{
    MockSink, buffer_row, buffer_rows, click_mouse, dock_item, draw_desktop, draw_dock, move_mouse,
    press_key, sample_snapshot, sample_window, two_space_snapshot,
};
use crate::client::app::ClientApp;
use crate::client::model::{DockItemAction, Tooltip};
use crate::client::render::render_tooltip;
use crate::protocol::{ClientMessage, RectDto, SpaceSnapshot};
use crossterm::event::MouseButton;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::time::Duration;

fn hover_and_reveal_tooltip(
    app: &mut ClientApp,
    col: u16,
    row: u16,
    area: Rect,
    sink: &MockSink,
) -> Tooltip {
    move_mouse(app, col, row, area, sink);
    let deadline = app.hover_tooltip_deadline().expect("dwell pending");
    assert!(app.refresh_hover_tooltip(area, deadline));
    app.render_view(area).tooltip.expect("tooltip")
}

#[test]
fn hovering_a_clipped_dock_title_reveals_it_after_a_dwell() {
    let area = Rect::new(0, 0, 120, 36);
    let title = "a very long project shell title that will not fit".to_string();
    let mut win = sample_window(1, RectDto::new(2, 1, 40, 12), 1, false);
    win.title = title.clone();
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.prepare_render(area);
    let item = dock_item(&app, DockItemAction::Window(1));

    let sink = MockSink::default();
    move_mouse(&mut app, item.x + 1, area.height - 1, area, &sink);

    let deadline = app.hover_tooltip_deadline().expect("dwell pending");
    assert!(!app.refresh_hover_tooltip(
        area,
        deadline.checked_sub(Duration::from_millis(1)).unwrap()
    ));
    assert!(app.refresh_hover_tooltip(area, deadline));

    let view = app.render_view(area);
    let tooltip = view.tooltip.as_ref().expect("tooltip");
    assert_eq!(tooltip.text, title);
    assert_eq!(tooltip.anchor.y, area.height - 1);

    let mut buf = Buffer::empty(area);
    draw_desktop(&mut buf, area, &app);
    let rendered = buffer_rows(&buf, Rect::new(0, 0, area.width, area.height - 1)).join(" ");
    assert!(rendered.contains(&title));
}

#[test]
fn tooltips_stay_hidden_when_the_dock_label_fits() {
    let area = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(1, RectDto::new(2, 1, 40, 12), 1, false);
    win.title = "zsh".to_string();
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.prepare_render(area);
    let item = dock_item(&app, DockItemAction::Window(1));

    let sink = MockSink::default();
    move_mouse(&mut app, item.x + 1, area.height - 1, area, &sink);

    assert!(app.hover_tooltip_deadline().is_none());
    assert!(app.render_view(area).tooltip.is_none());
}

#[test]
fn icon_only_dock_buttons_reveal_their_labels() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(two_space_snapshot());
    app.prepare_render(area);
    let sink = MockSink::default();
    let bar_y = area.height - 1;

    // The menu button renders as the hamburger glyph alone.
    let menu = dock_item(&app, DockItemAction::Menu);
    assert_eq!(menu.width, 3);
    let mut buf = Buffer::empty(area);
    draw_dock(&mut buf, area, &app);
    assert_eq!(buffer_row(&buf, menu.x, menu.x + menu.width, bar_y), " ≡ ");

    for (action, expected) in [
        (DockItemAction::Menu, "Menu"),
        (DockItemAction::NewSpace, "New space"),
    ] {
        let item = dock_item(&app, action);
        let tooltip = hover_and_reveal_tooltip(&mut app, item.x + 1, bar_y, area, &sink);
        assert_eq!(tooltip.text, expected);
        assert_eq!(tooltip.anchor.x, item.x);
    }
}

#[test]
fn clicking_an_icon_button_dismisses_its_tooltip() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(two_space_snapshot());
    app.prepare_render(area);
    let plus = dock_item(&app, DockItemAction::NewSpace);
    let sink = MockSink::default();
    let bar_y = area.height - 1;

    let _ = hover_and_reveal_tooltip(&mut app, plus.x + 1, bar_y, area, &sink);
    click_mouse(&mut app, MouseButton::Left, plus.x + 1, bar_y, area, &sink);

    assert!(app.render_view(area).tooltip.is_none());
    assert!(app.hover_tooltip_deadline().is_none());
    assert!(
        sink.take()
            .iter()
            .any(|msg| matches!(msg, ClientMessage::CreateSpace { .. }))
    );
}

#[test]
fn a_layout_shift_under_the_pointer_drops_the_tooltip() {
    let area = Rect::new(0, 0, 120, 36);
    let mut app = ClientApp::new(two_space_snapshot());
    app.prepare_render(area);
    let plus = dock_item(&app, DockItemAction::NewSpace);
    let sink = MockSink::default();
    let bar_y = area.height - 1;

    let _ = hover_and_reveal_tooltip(&mut app, plus.x + 1, bar_y, area, &sink);

    // A new space chip lands under the stationary pointer and pushes `+` to the right.
    let mut shifted = app.snapshot.clone();
    shifted.spaces.push(SpaceSnapshot {
        id: 3,
        name: "another space".to_string(),
        focused_window: None,
        window_count: 0,
        busy_count: 0,
        alert_count: 0,
    });
    app.apply_snapshot(shifted);

    let view = app.prepare_render(area);
    assert!(
        view.tooltip.is_none(),
        "stale tooltips must not follow the button"
    );
    assert!(app.hover_tooltip_deadline().is_none());

    // Moving onto the relocated button arms a fresh tooltip.
    let plus = dock_item(&app, DockItemAction::NewSpace);
    move_mouse(&mut app, plus.x + 1, bar_y, area, &sink);
    assert!(app.hover_tooltip_deadline().is_some());
}

#[test]
fn window_overflow_button_reveals_how_many_windows_it_hides() {
    let area = Rect::new(0, 0, 46, 20);
    let windows: Vec<_> = (1..=5)
        .map(|id| {
            let mut win = sample_window(id, RectDto::new(2, 1, 30, 10), id, id == 4);
            win.title = format!("shell-{id}");
            win
        })
        .collect();
    let mut app = ClientApp::new(sample_snapshot(windows));
    app.prepare_render(area);
    let (item, count) = app
        .dock_items()
        .iter()
        .find_map(|item| match item.action {
            DockItemAction::WindowOverflow(count) => Some((*item, count)),
            _ => None,
        })
        .expect("window overflow pill");

    let sink = MockSink::default();
    let tooltip = hover_and_reveal_tooltip(&mut app, item.x + 1, area.height - 1, area, &sink);
    assert_eq!(tooltip.text, format!("{count} more windows"));
    assert_eq!(tooltip.anchor.x, item.x);
}

#[test]
fn space_overflow_button_reveals_how_many_spaces_it_hides() {
    let area = Rect::new(0, 0, 34, 20);
    let mut snapshot = sample_snapshot(Vec::new());
    snapshot.spaces = (1..=8)
        .map(|id| SpaceSnapshot {
            id,
            name: format!("space-{id}"),
            focused_window: None,
            window_count: 0,
            busy_count: 0,
            alert_count: 0,
        })
        .collect();
    snapshot.active_space = 1;
    let mut app = ClientApp::new(snapshot);
    app.prepare_render(area);
    let (item, count) = app
        .dock_items()
        .iter()
        .find_map(|item| match item.action {
            DockItemAction::SpaceOverflow(count) => Some((*item, count)),
            _ => None,
        })
        .expect("space overflow pill");

    let sink = MockSink::default();
    let tooltip = hover_and_reveal_tooltip(&mut app, item.x + 1, area.height - 1, area, &sink);
    assert_eq!(tooltip.text, format!("{count} more spaces"));
    assert_eq!(tooltip.anchor.x, item.x);
}

#[test]
fn hovering_a_clipped_window_title_reveals_it() {
    let area = Rect::new(0, 0, 120, 36);
    let title = "a very long project shell title that will not fit in the title bar".to_string();
    let mut win = sample_window(1, RectDto::new(2, 1, 40, 12), 1, false);
    win.title = title.clone();
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.prepare_render(area);
    let sink = MockSink::default();
    let tooltip = hover_and_reveal_tooltip(&mut app, 30, 1, area, &sink);
    assert_eq!(tooltip.text, title);
    assert_eq!(tooltip.anchor.y, 1);

    // The window sits against the top edge, so the tooltip falls back below the title bar.
    let mut buf = Buffer::empty(area);
    draw_desktop(&mut buf, area, &app);
    let title_row = (0..area.height)
        .find(|&row| buffer_row(&buf, 0, area.width, row).contains(&title))
        .expect("rendered tooltip");
    assert_eq!(title_row, 3);
}

#[test]
fn tooltip_rendering_wraps_and_stays_above_the_dock() {
    let area = Rect::new(0, 0, 40, 12);
    let tooltip = Tooltip {
        text: "a long tooltip title that needs more than one row".to_string(),
        anchor: Rect::new(38, 6, 2, 1),
    };
    let mut buf = Buffer::empty(area);
    render_tooltip(&mut buf, area, &tooltip);

    let rendered = buffer_rows(&buf, Rect::new(0, 0, area.width, area.height - 1)).join(" ");
    assert!(rendered.contains("a long tooltip title"));
    assert!(rendered.contains("that needs more than"));
    assert!(rendered.contains("one row"));
    assert!(
        (0..area.width).all(|x| buf[(x, area.height - 1)].symbol() == " "),
        "the dock row stays untouched"
    );
}

#[test]
fn tooltips_prefer_the_area_above_the_anchor() {
    let area = Rect::new(0, 0, 40, 20);
    let tooltip = Tooltip {
        text: "full title".to_string(),
        anchor: Rect::new(2, 10, 10, 1),
    };
    let mut buf = Buffer::empty(area);
    render_tooltip(&mut buf, area, &tooltip);
    let top = (0..area.height)
        .find(|&row| (0..area.width).any(|x| buf[(x, row)].symbol() == "╭"))
        .expect("tooltip box");
    assert_eq!(top, 7);

    let anchored_at_top = Tooltip {
        text: "full title".to_string(),
        anchor: Rect::new(2, 1, 10, 1),
    };
    let mut buf = Buffer::empty(area);
    render_tooltip(&mut buf, area, &anchored_at_top);
    let top = (0..area.height)
        .find(|&row| (0..area.width).any(|x| buf[(x, row)].symbol() == "╭"))
        .expect("tooltip box");
    assert_eq!(top, 2);
}

#[test]
fn keyboard_input_and_modals_cancel_or_dismiss_tooltips() {
    use crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::layout::Size;

    let area = Rect::new(0, 0, 120, 36);
    let size = Size::new(area.width, area.height);
    let mut app = ClientApp::new(two_space_snapshot());
    app.prepare_render(area);
    let plus = dock_item(&app, DockItemAction::NewSpace);
    let sink = MockSink::default();

    // Hover to show a tooltip, then type a key -> tooltip is immediately dismissed.
    let _ = hover_and_reveal_tooltip(&mut app, plus.x + 1, area.height - 1, area, &sink);
    let changed = press_key(
        &mut app,
        KeyCode::Char('a'),
        KeyModifiers::NONE,
        size,
        &sink,
    );
    assert!(changed);
    assert!(app.render_view(area).tooltip.is_none());

    // Arm a dwell, open a menu before it fires -> refresh_hover_tooltip must not arm behind modal.
    move_mouse(&mut app, plus.x + 1, area.height - 1, area, &sink);
    let deadline = app.hover_tooltip_deadline().expect("dwell pending");
    app.open_main_menu(area);
    assert!(!app.refresh_hover_tooltip(area, deadline));
    app.close_menu();
    assert!(app.render_view(area).tooltip.is_none());
}
