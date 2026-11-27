use super::{
    MockSink, buffer_rows, click_mouse, press_key, sample_snapshot, sample_window,
    two_space_snapshot,
};
use crate::client::app::{ClientApp, close_needs_confirmation};
use crate::client::model::{ConfirmDialog, ConfirmTarget, RenamePrompt};
use crate::client::render::{render_dialog, render_rename_prompt};
use crate::protocol::{ClientMessage, RectDto};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton};
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::Modifier;

#[test]
fn close_asks_for_confirmation_only_while_a_process_runs() {
    let mut win = sample_window(3, RectDto::new(2, 1, 40, 12), 1, false);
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
fn confirm_dialog_is_modal_and_reports_its_actions() {
    let area = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(5, RectDto::new(2, 1, 40, 12), 1, false);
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
fn confirm_dialog_wraps_long_messages_instead_of_truncating() {
    let area = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(5, RectDto::new(2, 1, 40, 12), 1, false);
    win.busy = true;
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.open_confirm_dialog(5, area);

    let dialog = app.dialog().unwrap();
    let message_rows = dialog.message_rows();
    assert!(message_rows > 1);
    assert_eq!(usize::from(dialog.height), usize::from(message_rows) + 7);
    assert_eq!(dialog.message_area().height, message_rows);

    // Buttons follow the wrapped message and stay inside the grown box.
    let cancel_row = dialog.item_row(ConfirmDialog::CANCEL);
    let confirm_row = dialog.item_row(ConfirmDialog::CONFIRM);
    assert_eq!(cancel_row, dialog.y + dialog.height - 3);
    assert_eq!(confirm_row, dialog.y + dialog.height - 2);
    assert_eq!(
        dialog.action_at(dialog.x + 2, cancel_row),
        Some(ConfirmDialog::CANCEL)
    );
    assert_eq!(
        dialog.action_at(dialog.x + 2, confirm_row),
        Some(ConfirmDialog::CONFIRM)
    );

    // Every wrapped line renders in full, without an ellipsis.
    let mut buf = Buffer::empty(area);
    render_dialog(&mut buf, area, dialog, None);
    let rendered = buffer_rows(&buf, dialog.message_area());
    assert_eq!(
        rendered,
        vec!["Closing will terminate its running", "process."]
    );
    assert!(!rendered.iter().any(|line| line.contains('…')));
}

#[test]
fn confirm_dialog_heading_wraps_long_window_titles() {
    let area = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(5, RectDto::new(2, 1, 40, 12), 1, false);
    win.title = "a very long project shell title that will not fit in the heading".to_string();
    win.busy = true;
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.open_confirm_dialog(5, area);

    let dialog = app.dialog().unwrap();
    assert!(dialog.heading_rows() > 1);
    assert_eq!(
        usize::from(dialog.height),
        usize::from(dialog.heading_rows() + dialog.message_rows()) + 6
    );

    let mut buf = Buffer::empty(area);
    render_dialog(&mut buf, area, dialog, None);
    let rendered = buffer_rows(&buf, dialog.heading_area());
    assert_eq!(rendered.join(" "), dialog.heading);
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
    let mut busy = sample_window(7, RectDto::new(2, 1, 40, 12), 1, false);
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
fn confirm_dialog_survives_a_shrunken_terminal() {
    let large = Rect::new(0, 0, 120, 36);
    let mut win = sample_window(5, RectDto::new(2, 1, 40, 12), 1, false);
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
    press_key(
        &mut app,
        KeyCode::Backspace,
        KeyModifiers::NONE,
        size,
        &sink,
    );
    let prompt = app.rename().unwrap();
    assert_eq!(prompt.buffer, "buil");
    assert!(!prompt.pristine);

    // Once not pristine, typing appends rather than clearing.
    press_key(
        &mut app,
        KeyCode::Char('t'),
        KeyModifiers::NONE,
        size,
        &sink,
    );
    assert_eq!(app.rename().unwrap().buffer, "built");

    // Ctrl+W deletes the last word; typing a second word then pressing Ctrl+W keeps the first.
    for ch in " app".chars() {
        press_key(&mut app, KeyCode::Char(ch), KeyModifiers::NONE, size, &sink);
    }
    assert_eq!(app.rename().unwrap().buffer, "built app");
    press_key(
        &mut app,
        KeyCode::Char('w'),
        KeyModifiers::CONTROL,
        size,
        &sink,
    );
    assert_eq!(app.rename().unwrap().buffer, "built ");

    // Ctrl+U clears the entire buffer.
    press_key(
        &mut app,
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
        size,
        &sink,
    );
    assert_eq!(app.rename().unwrap().buffer, "");

    // Arrow key exits pristine without erasing, so subsequent typing appends to existing name.
    app.open_rename_prompt(2);
    press_key(&mut app, KeyCode::Right, KeyModifiers::NONE, size, &sink);
    assert!(!app.rename().unwrap().pristine);
    press_key(
        &mut app,
        KeyCode::Char('2'),
        KeyModifiers::NONE,
        size,
        &sink,
    );
    assert_eq!(app.rename().unwrap().buffer, "build2");

    // Clicking inside the rename box keeps it open; clicking outside dismisses it.
    let (rx, ry, _, _) = RenamePrompt::layout(area).unwrap();
    click_mouse(&mut app, MouseButton::Left, rx + 2, ry + 2, area, &sink);
    assert!(app.rename().is_some());

    click_mouse(&mut app, MouseButton::Left, 0, 0, area, &sink);
    assert!(app.rename().is_none());
}

#[test]
fn clipped_confirm_dialog_keeps_buttons_visible_and_ignores_ctrl_y() {
    let sink = MockSink::default();
    let short_area = Rect::new(0, 0, 40, 10);
    let mut win = sample_window(5, RectDto::new(2, 1, 30, 8), 1, false);
    win.title = "a very long project shell title that wraps across several rows inside a compact confirmation dialog".to_string();
    win.busy = true;
    let mut app = ClientApp::new(sample_snapshot(vec![win]));
    app.open_confirm_dialog(5, short_area);

    // Ctrl+Y must not accidentally confirm a destructive dialog.
    app.handle_key_event(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        &sink,
        Size::new(short_area.width, short_area.height),
    )
    .unwrap();
    assert!(app.dialog().is_some());
    assert!(sink.take().is_empty());

    let dialog = app.dialog().unwrap();
    let cancel_row = dialog.item_row(ConfirmDialog::CANCEL);
    let confirm_row = dialog.item_row(ConfirmDialog::CONFIRM);
    let bottom = dialog.y + dialog.height;
    assert!(cancel_row > dialog.y && cancel_row < bottom - 1);
    assert!(confirm_row > dialog.y && confirm_row < bottom - 1);
    assert_eq!(
        dialog.action_at(dialog.x + 2, confirm_row),
        Some(ConfirmDialog::CONFIRM)
    );
    // Border clicks must not activate actions.
    assert_eq!(dialog.action_at(dialog.x, confirm_row), None);
    assert_eq!(
        dialog.action_at(dialog.x + dialog.width - 1, confirm_row),
        None
    );

    let mut buf = Buffer::empty(short_area);
    render_dialog(
        &mut buf,
        short_area,
        dialog,
        Some((dialog.x + 2, confirm_row)),
    );
    assert_eq!(buf[(dialog.x, bottom - 1)].symbol(), "╰");
    assert_eq!(buf[(dialog.x + dialog.width - 1, bottom - 1)].symbol(), "╯");
    // Only the selected button (Cancel) renders reversed — no dual highlight with stale hover.
    assert!(
        buf[(dialog.x + 2, cancel_row)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        !buf[(dialog.x + 2, confirm_row)]
            .modifier
            .contains(Modifier::REVERSED)
    );
}
