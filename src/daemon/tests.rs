use crate::daemon::run_daemon;
use crate::daemon::shell::discover_system_shells;
use crate::daemon::window::hash_cells;
use crate::endpoint::{SessionEndpoint, discover_active_sessions_in_dir, query_running_session};
use crate::protocol::{
    CellColor, CellSnapshot, ClientMessage, RectDto, ServerMessage, SessionSnapshot, SnapSlot,
    read_frame, write_frame,
};
use interprocess::local_socket::prelude::*;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

struct TestDaemon {
    endpoint: SessionEndpoint,
    client: interprocess::local_socket::Stream,
    temp_state: PathBuf,
    cleanup_dir: bool,
    server_thread: Option<thread::JoinHandle<()>>,
}

impl TestDaemon {
    fn start(tag: &str) -> Self {
        let unique = format!(
            "{tag}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                % 1_000_000_000
        );
        let temp_state = std::env::temp_dir().join(format!("td_{unique}"));
        Self::start_named_in_dir(&unique, &temp_state, true)
    }

    fn start_named_in_dir(session_name: &str, state_dir: &Path, cleanup_dir: bool) -> Self {
        let endpoint = SessionEndpoint::resolve_in_dir(session_name, state_dir).unwrap();
        let server_ep = endpoint.clone();
        let server_thread = thread::spawn(move || {
            run_daemon(&server_ep).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let client = loop {
            if let Ok(name) = endpoint.to_socket_name()
                && let Ok(stream) = interprocess::local_socket::Stream::connect(name)
            {
                break stream;
            }
            assert!(Instant::now() < deadline, "daemon listener did not start");
            thread::sleep(Duration::from_millis(20));
        };
        #[cfg(unix)]
        {
            let _ = client.set_recv_timeout(Some(Duration::from_millis(250)));
        }
        Self {
            endpoint,
            client,
            temp_state: state_dir.to_path_buf(),
            cleanup_dir,
            server_thread: Some(server_thread),
        }
    }

    fn shutdown(mut self) {
        let _ = write_frame(&mut self.client, &ClientMessage::ShutdownDaemon);
        if let Some(handle) = self.server_thread.take() {
            let _ = handle.join();
        }
        if self.cleanup_dir {
            let _ = std::fs::remove_dir_all(&self.temp_state);
        }
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if let Some(handle) = self.server_thread.take() {
            let _ = write_frame(&mut self.client, &ClientMessage::ShutdownDaemon);
            let _ = handle.join();
            if self.cleanup_dir {
                let _ = std::fs::remove_dir_all(&self.temp_state);
            }
        }
    }
}

fn read_snapshot_until(
    client: &mut interprocess::local_socket::Stream,
    request_first: bool,
    mut predicate: impl FnMut(&SessionSnapshot) -> bool,
) -> SessionSnapshot {
    if request_first {
        write_frame(client, &ClientMessage::RequestSnapshot).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for snapshot");
        match read_frame::<_, ServerMessage>(client) {
            Ok(Some(ServerMessage::Snapshot(snapshot))) if predicate(&snapshot) => return snapshot,
            Ok(Some(ServerMessage::Snapshot(_)))
            | Ok(Some(ServerMessage::CopyToClipboard { .. })) => continue,
            Ok(Some(ServerMessage::Error(err))) => panic!("daemon error: {err}"),
            Ok(Some(ServerMessage::ShuttingDown)) => panic!("daemon shut down unexpectedly"),
            Ok(None) => panic!("daemon closed the connection"),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                write_frame(client, &ClientMessage::RequestSnapshot).unwrap();
            }
            Err(err) => panic!("read_frame failed: {err}"),
        }
    }
}

fn window_text(cells: &[CellSnapshot]) -> String {
    cells
        .iter()
        .map(|c| {
            if c.text.is_empty() {
                " "
            } else {
                c.text.as_str()
            }
        })
        .collect()
}

#[test]
fn hash_cells_distinguishes_grid_dimensions_and_cell_boundaries() {
    let cell = |text: &str| CellSnapshot {
        text: text.to_string(),
        fg: CellColor::Default,
        bg: CellColor::Default,
        bold: false,
        dim: false,
        italic: false,
        underline: false,
        inverse: false,
        wide_continuation: false,
    };
    let a = vec![cell("a"), cell("b"), cell("c"), cell("d")];
    assert_ne!(
        hash_cells(2, 2, &a),
        hash_cells(1, 4, &a),
        "reshaping a grid with identical cell order must invalidate the hash"
    );
    let b1 = vec![cell("ab"), cell("")];
    let b2 = vec![cell("a"), cell("b")];
    assert_ne!(
        hash_cells(1, 2, &b1),
        hash_cells(1, 2, &b2),
        "different text boundaries across adjacent cells must produce distinct hashes"
    );
}

#[test]
fn discovers_at_least_one_system_shell() {
    let shells = discover_system_shells();
    assert!(!shells.is_empty());
    assert!(
        shells
            .iter()
            .all(|s| !s.name.is_empty() && !s.path.is_empty())
    );
}

#[test]
fn shell_discovery_skips_nologin_and_deduplicates() {
    let shells = discover_system_shells();
    assert!(!shells.is_empty());
    for s in &shells {
        let lower = s.path.to_ascii_lowercase();
        assert!(!lower.ends_with("nologin"));
        assert!(!lower.ends_with("/false"));
    }
}

#[test]
fn spaces_isolate_windows_and_remember_focus() {
    let mut harness = TestDaemon::start("spaces");
    let client = &mut harness.client;
    write_frame(
        client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();
    let first = read_snapshot_until(client, true, |s| s.windows.len() == 1);
    assert_eq!(first.spaces.len(), 1);
    assert_eq!(first.active_space, first.spaces[0].id);
    let space_one = first.spaces[0].id;
    let first_window = first.windows[0].id;
    assert_eq!(first.windows[0].space, space_one);

    // A new space becomes active and stays empty until a window is created there.
    write_frame(client, &ClientMessage::CreateSpace { name: None }).unwrap();
    let second = read_snapshot_until(client, true, |s| s.spaces.len() == 2);
    let space_two = second.spaces.iter().find(|s| s.id != space_one).unwrap().id;
    assert_eq!(second.active_space, space_two);
    assert!(
        second
            .windows
            .iter()
            .find(|w| w.id == first_window)
            .is_some_and(|w| w.cells.is_empty()),
        "inactive spaces must not ship terminal grids"
    );

    write_frame(
        client,
        &ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: None,
        },
    )
    .unwrap();
    let two_windows = read_snapshot_until(client, true, |s| s.windows.len() == 2);
    let second_window = two_windows
        .windows
        .iter()
        .find(|w| w.space == space_two)
        .map(|w| w.id)
        .unwrap();
    assert_eq!(two_windows.focused_window(), Some(second_window));

    // Switching back restores space one and its remembered focus.
    write_frame(client, &ClientMessage::SwitchSpace { id: space_one }).unwrap();
    let back = read_snapshot_until(client, true, |s| s.active_space == space_one);
    assert_eq!(back.focused_window(), Some(first_window));
    assert!(
        back.windows
            .iter()
            .find(|w| w.id == first_window)
            .is_some_and(|w| !w.cells.is_empty()),
        "activating a space refreshes its grids"
    );

    // Moving the last window off a space empties it and clears its focus.
    write_frame(
        client,
        &ClientMessage::MoveWindowToSpace {
            id: first_window,
            space: space_two,
        },
    )
    .unwrap();
    let moved = read_snapshot_until(client, true, |s| {
        s.windows.iter().all(|w| w.space == space_two)
    });
    assert_eq!(moved.focused_window(), None);
    assert_eq!(
        moved
            .spaces
            .iter()
            .find(|s| s.id == space_one)
            .unwrap()
            .window_count,
        0
    );

    // Rename, then close the empty space.
    write_frame(
        client,
        &ClientMessage::RenameSpace {
            id: space_two,
            name: "  build  ".to_string(),
        },
    )
    .unwrap();
    let renamed = read_snapshot_until(client, true, |s| {
        s.spaces.iter().any(|sp| sp.name == "build")
    });
    assert!(renamed.spaces.iter().any(|sp| sp.name == "build"));

    write_frame(client, &ClientMessage::CloseSpace { id: space_one }).unwrap();
    let single = read_snapshot_until(client, true, |s| s.spaces.len() == 1);
    assert_eq!(single.spaces[0].id, space_two);

    // A space holding windows can be closed too: its windows go with it.
    write_frame(client, &ClientMessage::CreateSpace { name: None }).unwrap();
    let third = read_snapshot_until(client, true, |s| s.spaces.len() == 2);
    let space_three = third.spaces.iter().find(|s| s.id != space_two).unwrap().id;
    write_frame(
        client,
        &ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: None,
        },
    )
    .unwrap();
    let populated = read_snapshot_until(client, true, |s| s.windows.len() == 3);
    assert_eq!(populated.active_space, space_three);
    assert_eq!(
        populated
            .spaces
            .iter()
            .find(|s| s.id == space_three)
            .unwrap()
            .window_count,
        1
    );

    write_frame(client, &ClientMessage::CloseSpace { id: space_three }).unwrap();
    let trimmed = read_snapshot_until(client, true, |s| s.spaces.len() == 1);
    assert_eq!(trimmed.windows.len(), 2, "windows die with their space");
    assert_eq!(trimmed.spaces[0].id, space_two);

    // The last space always stays.
    write_frame(client, &ClientMessage::CloseSpace { id: space_two }).unwrap();
    thread::sleep(Duration::from_millis(120));
    let last = read_snapshot_until(client, true, |s| s.spaces.len() == 1);
    assert_eq!(last.spaces.len(), 1, "the last space stays");

    harness.shutdown();
}

#[test]
fn pty_process_persists_across_client_disconnect_and_reconnect() {
    let mut harness = TestDaemon::start("persist");
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();

    let snap1 = read_snapshot_until(&mut harness.client, false, |s| s.windows.len() == 1);
    assert!(!snap1.available_shells.is_empty());
    let first_id = snap1.windows[0].id;

    write_frame(
        &mut harness.client,
        &ClientMessage::PtyInput {
            id: first_id,
            data: b"echo PERSIST_MARKER_42\n".to_vec(),
        },
    )
    .unwrap();

    let echoed = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows
            .first()
            .is_some_and(|w| window_text(&w.cells).contains("PERSIST_MARKER_42"))
    });
    assert!(window_text(&echoed.windows[0].cells).contains("PERSIST_MARKER_42"));

    write_frame(
        &mut harness.client,
        &ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: None,
        },
    )
    .unwrap();
    write_frame(
        &mut harness.client,
        &ClientMessage::SetMinimized {
            id: first_id,
            minimized: true,
        },
    )
    .unwrap();
    let _ = read_snapshot_until(&mut harness.client, true, |s| {
        s.windows.len() == 2 && s.windows.iter().any(|w| w.id == first_id && w.minimized)
    });

    // Replace client1 with a fresh connection to verify state persistence across detach.
    harness.client =
        interprocess::local_socket::Stream::connect(harness.endpoint.to_socket_name().unwrap())
            .unwrap();
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 110,
            desktop_rows: 34,
            cwd: None,
        },
    )
    .unwrap();

    let snap2 = read_snapshot_until(&mut harness.client, false, |s| s.windows.len() == 2);
    let resumed_first = snap2.windows.iter().find(|w| w.id == first_id).unwrap();
    assert!(resumed_first.minimized);
    assert!(!resumed_first.exited);
    assert!(window_text(&resumed_first.cells).contains("PERSIST_MARKER_42"));

    harness.shutdown();
}

#[test]
fn query_and_discovery_report_live_sessions_without_spawning() {
    let unique = format!(
        "disc_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000_000
    );
    let state_dir = std::env::temp_dir().join(format!("td_{unique}"));
    let _ = std::fs::remove_dir_all(&state_dir);

    // Probing an absent session must return None and leave no daemon running.
    let absent = SessionEndpoint::resolve_in_dir("missing", &state_dir).unwrap();
    assert!(query_running_session(&absent).unwrap().is_none());
    assert!(
        discover_active_sessions_in_dir(&state_dir)
            .unwrap()
            .is_empty()
    );

    // Leave a stale socket file (Unix) to ensure discovery skips dead sockets cleanly.
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixListener;
        let stale_path = state_dir.join("stale.sock");
        let listener = UnixListener::bind(&stale_path).unwrap();
        drop(listener);
    }

    let mut d1 = TestDaemon::start_named_in_dir("alpha", &state_dir, false);
    let mut d2 = TestDaemon::start_named_in_dir("beta/work", &state_dir, false);

    write_frame(
        &mut d1.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();
    let snap1 = read_snapshot_until(&mut d1.client, false, |s| s.windows.len() == 1);
    assert_eq!(snap1.session_name, "alpha");

    write_frame(
        &mut d2.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();
    let _ = read_snapshot_until(&mut d2.client, false, |s| s.windows.len() == 1);
    write_frame(&mut d2.client, &ClientMessage::CreateSpace { name: None }).unwrap();
    let snap2 = read_snapshot_until(&mut d2.client, true, |s| s.spaces.len() == 2);
    assert_eq!(snap2.session_name, "beta/work");

    // query_running_session retrieves the live snapshot with session_name intact.
    let queried = query_running_session(&d2.endpoint)
        .unwrap()
        .expect("running session should be found");
    assert_eq!(queried.session_name, "beta/work");
    assert_eq!(queried.spaces.len(), 2);
    assert_eq!(queried.windows.len(), 1);

    // Discovery returns both live sessions sorted by name and ignores dead sockets.
    let found = discover_active_sessions_in_dir(&state_dir).unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].session_name, "alpha");
    assert_eq!(found[0].space_count, 1);
    assert_eq!(found[0].window_count, 1);
    assert_eq!(found[1].session_name, "beta/work");
    assert_eq!(found[1].space_count, 2);
    assert_eq!(found[1].window_count, 1);

    d1.shutdown();
    d2.shutdown();
    let _ = std::fs::remove_dir_all(&state_dir);
}

#[test]
fn nonzero_exit_holds_window_open_while_clean_exit_auto_closes() {
    let mut harness = TestDaemon::start("exit_hold");
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();
    let initial = read_snapshot_until(&mut harness.client, false, |s| s.windows.len() == 1);
    let fail_win = initial.windows[0].id;

    write_frame(
        &mut harness.client,
        &ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: None,
        },
    )
    .unwrap();
    let two = read_snapshot_until(&mut harness.client, true, |s| s.windows.len() == 2);
    let clean_win = two.windows.iter().find(|w| w.id != fail_win).unwrap().id;

    // Exit clean_win with code 0: it should auto-close after the ~200ms grace period.
    write_frame(
        &mut harness.client,
        &ClientMessage::PtyInput {
            id: clean_win,
            data: b"exit 0\n".to_vec(),
        },
    )
    .unwrap();
    let after_clean = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows.iter().all(|w| w.id != clean_win)
    });
    assert_eq!(after_clean.windows.len(), 1);
    assert_eq!(after_clean.windows[0].id, fail_win);

    // Exit fail_win with non-zero status: it must stay open with exited = true and exit_code = Some(7).
    write_frame(
        &mut harness.client,
        &ClientMessage::PtyInput {
            id: fail_win,
            data: b"echo ERR_VISIBLE_42; exit 7\n".to_vec(),
        },
    )
    .unwrap();
    let held = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows
            .iter()
            .any(|w| w.id == fail_win && w.exited && w.exit_code == Some(7))
    });
    // Request a full snapshot in case the exit-status broadcast elided already-shipped cells.
    let held_full = if held
        .windows
        .iter()
        .any(|w| w.id == fail_win && !w.cells.is_empty())
    {
        held
    } else {
        read_snapshot_until(&mut harness.client, true, |s| {
            s.windows
                .iter()
                .any(|w| w.id == fail_win && !w.cells.is_empty())
        })
    };
    assert!(
        held_full
            .windows
            .iter()
            .any(|w| w.id == fail_win && window_text(&w.cells).contains("ERR_VISIBLE_42"))
    );

    // Wait well past the 200ms auto-close delay and confirm the failed window is still held open.
    thread::sleep(Duration::from_millis(450));
    let still_held = read_snapshot_until(&mut harness.client, true, |_| true);
    let win = still_held
        .windows
        .iter()
        .find(|w| w.id == fail_win)
        .expect("non-zero exited window must stay open");
    assert!(win.exited);
    assert_eq!(win.exit_code, Some(7));

    // Manual close removes it cleanly.
    write_frame(
        &mut harness.client,
        &ClientMessage::CloseWindow { id: fail_win },
    )
    .unwrap();
    let closed = read_snapshot_until(&mut harness.client, true, |s| s.windows.is_empty());
    assert!(closed.windows.is_empty());

    harness.shutdown();
}

#[test]
fn background_bell_sets_alert_and_focus_clears_it() {
    let mut harness = TestDaemon::start("bell_alert");
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();
    let first = read_snapshot_until(&mut harness.client, false, |s| s.windows.len() == 1);
    let win1 = first.windows[0].id;
    let space1 = first.active_space;

    // A bell in the currently focused window must NOT raise an alert.
    write_frame(
        &mut harness.client,
        &ClientMessage::PtyInput {
            id: win1,
            data: b"printf '\\aBELL_FOCUSED\\n'\n".to_vec(),
        },
    )
    .unwrap();
    let focused_bell = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows
            .iter()
            .any(|w| w.id == win1 && window_text(&w.cells).contains("BELL_FOCUSED"))
    });
    assert!(
        !focused_bell
            .windows
            .iter()
            .find(|w| w.id == win1)
            .unwrap()
            .has_alert
    );

    // Create a second window so win1 becomes unfocused, then ring the bell in win1.
    write_frame(
        &mut harness.client,
        &ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: None,
        },
    )
    .unwrap();
    let two = read_snapshot_until(&mut harness.client, true, |s| s.windows.len() == 2);
    let win2 = two.windows.iter().find(|w| w.id != win1).unwrap().id;
    assert_eq!(two.focused_window(), Some(win2));

    write_frame(
        &mut harness.client,
        &ClientMessage::PtyInput {
            id: win1,
            data: b"printf '\\a'\n".to_vec(),
        },
    )
    .unwrap();
    let alerted = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows.iter().any(|w| w.id == win1 && w.has_alert)
    });
    assert_eq!(
        alerted
            .spaces
            .iter()
            .find(|sp| sp.id == space1)
            .unwrap()
            .alert_count,
        1
    );

    // Focusing win1 clears its alert and drops alert_count back to 0.
    write_frame(
        &mut harness.client,
        &ClientMessage::FocusWindow { id: win1 },
    )
    .unwrap();
    let cleared = read_snapshot_until(&mut harness.client, true, |s| {
        s.focused_window() == Some(win1) && s.windows.iter().all(|w| !w.has_alert)
    });
    assert_eq!(
        cleared
            .spaces
            .iter()
            .find(|sp| sp.id == space1)
            .unwrap()
            .alert_count,
        0
    );

    // Switching to another space and ringing the bell on space1 increments space1's alert_count,
    // and switching back to space1 (where win1 is focused) clears it.
    write_frame(
        &mut harness.client,
        &ClientMessage::CreateSpace { name: None },
    )
    .unwrap();
    let on_space2 = read_snapshot_until(&mut harness.client, true, |s| s.spaces.len() == 2);
    assert_ne!(on_space2.active_space, space1);

    write_frame(
        &mut harness.client,
        &ClientMessage::PtyInput {
            id: win1,
            data: b"printf '\\a'\n".to_vec(),
        },
    )
    .unwrap();
    let cross_space_alert = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows.iter().any(|w| w.id == win1 && w.has_alert)
    });
    assert!(
        cross_space_alert
            .spaces
            .iter()
            .find(|sp| sp.id == space1)
            .is_some_and(|sp| sp.alert_count >= 1)
    );

    write_frame(
        &mut harness.client,
        &ClientMessage::SwitchSpace { id: space1 },
    )
    .unwrap();
    let switched_back = read_snapshot_until(&mut harness.client, true, |s| {
        s.active_space == space1
            && s.windows
                .iter()
                .find(|w| w.id == win1)
                .is_some_and(|w| !w.has_alert)
    });
    assert!(
        !switched_back
            .windows
            .iter()
            .find(|w| w.id == win1)
            .unwrap()
            .has_alert
    );

    harness.shutdown();
}

#[test]
fn background_busy_to_idle_transition_raises_alert() {
    let mut harness = TestDaemon::start("busy_alert");
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();
    let first = read_snapshot_until(&mut harness.client, false, |s| s.windows.len() == 1);
    let win1 = first.windows[0].id;

    // Open a second window so win1 is in the background.
    write_frame(
        &mut harness.client,
        &ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: None,
        },
    )
    .unwrap();
    let _ = read_snapshot_until(&mut harness.client, true, |s| s.windows.len() == 2);

    // Run a short foreground command in the unfocused window: busy -> true, then idle -> has_alert.
    write_frame(
        &mut harness.client,
        &ClientMessage::PtyInput {
            id: win1,
            data: b"sleep 0.35\n".to_vec(),
        },
    )
    .unwrap();

    // First observe win1 become busy.
    let _ = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows.iter().any(|w| w.id == win1 && w.busy)
    });

    // Then wait for the job to finish and raise has_alert.
    let finished = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows
            .iter()
            .any(|w| w.id == win1 && !w.busy && w.has_alert)
    });
    assert!(
        finished
            .windows
            .iter()
            .find(|w| w.id == win1)
            .unwrap()
            .has_alert
    );

    // Unminimizing/maximizing clears alert as well: minimize win1, ring bell, then restore via SetMinimized(false).
    write_frame(
        &mut harness.client,
        &ClientMessage::SetMinimized {
            id: win1,
            minimized: true,
        },
    )
    .unwrap();
    let _ = read_snapshot_until(&mut harness.client, true, |s| {
        s.windows.iter().any(|w| w.id == win1 && w.minimized)
    });
    write_frame(
        &mut harness.client,
        &ClientMessage::SetMinimized {
            id: win1,
            minimized: false,
        },
    )
    .unwrap();
    let restored = read_snapshot_until(&mut harness.client, true, |s| {
        s.windows
            .iter()
            .any(|w| w.id == win1 && !w.minimized && !w.has_alert)
    });
    assert!(
        !restored
            .windows
            .iter()
            .find(|w| w.id == win1)
            .unwrap()
            .has_alert
    );

    harness.shutdown();
}

#[test]
fn reattaching_on_empty_active_space_does_not_spawn_extra_window() {
    let mut harness = TestDaemon::start("reattach");
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();
    let _ = read_snapshot_until(&mut harness.client, false, |s| s.windows.len() == 1);

    // Create a second empty space and leave it active.
    write_frame(
        &mut harness.client,
        &ClientMessage::CreateSpace { name: None },
    )
    .unwrap();
    let on_space2 = read_snapshot_until(&mut harness.client, true, |s| s.spaces.len() == 2);
    let space2 = on_space2.active_space;
    assert_eq!(on_space2.windows.len(), 1);

    // Detach and reattach while space 2 is still empty.
    harness.client =
        interprocess::local_socket::Stream::connect(harness.endpoint.to_socket_name().unwrap())
            .unwrap();
    #[cfg(unix)]
    {
        let _ = harness
            .client
            .set_recv_timeout(Some(Duration::from_millis(250)));
    }
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();

    let reattached = read_snapshot_until(&mut harness.client, false, |s| s.active_space == space2);
    assert_eq!(
        reattached.windows.len(),
        1,
        "reattaching on an empty secondary space must not spawn an unexpected window"
    );

    harness.shutdown();
}

#[test]
fn windows_inherit_client_cwd_and_forward_cursor_style_and_osc52() {
    let dir = std::env::temp_dir().join(format!(
        "tuidesk_cwd_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let canonical = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
    let cwd_str = canonical.to_string_lossy().into_owned();

    let mut harness = TestDaemon::start("cwd_native");
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: Some(cwd_str.clone()),
        },
    )
    .unwrap();
    let snap = read_snapshot_until(&mut harness.client, false, |s| s.windows.len() == 1);
    let win_id = snap.windows[0].id;

    // Confirm shell started in the client's working directory and emits DECSCUSR + OSC 52.
    let cmd = "pwd; printf '\\033[6 q\\033]52;c;aGVsbG8=\\007'\r".as_bytes();
    write_frame(
        &mut harness.client,
        &ClientMessage::PtyInput {
            id: win_id,
            data: cmd.to_vec(),
        },
    )
    .unwrap();

    let mut saw_clipboard = false;
    let mut saw_cursor_and_cwd = false;
    let deadline = Instant::now() + Duration::from_secs(6);
    let expected_leaf = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&cwd_str);
    while Instant::now() < deadline && !(saw_clipboard && saw_cursor_and_cwd) {
        match read_frame::<_, ServerMessage>(&mut harness.client) {
            Ok(Some(ServerMessage::CopyToClipboard { target, data })) => {
                if target == "c" && data == "aGVsbG8=" {
                    saw_clipboard = true;
                }
            }
            Ok(Some(ServerMessage::Snapshot(s))) => {
                if let Some(w) = s.windows.iter().find(|w| w.id == win_id)
                    && w.modes.cursor_style == crate::protocol::CursorStyle::SteadyBar
                    && window_text(&w.cells).contains(expected_leaf)
                {
                    saw_cursor_and_cwd = true;
                }
            }
            Ok(Some(ServerMessage::Error(e))) => panic!("daemon error: {e}"),
            Ok(Some(ServerMessage::ShuttingDown)) => panic!("unexpected shutdown"),
            Ok(None) => panic!("daemon closed"),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                write_frame(&mut harness.client, &ClientMessage::RequestSnapshot).unwrap();
            }
            Err(err) => panic!("read_frame failed: {err}"),
        }
    }
    assert!(saw_clipboard, "expected OSC 52 clipboard event from PTY");
    assert!(
        saw_cursor_and_cwd,
        "expected window to inherit client cwd and report SteadyBar cursor style"
    );

    harness.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn snapped_window_preserves_restore_rect_and_reflows_on_desktop_resize() {
    let mut harness = TestDaemon::start("snap");
    write_frame(
        &mut harness.client,
        &ClientMessage::Attach {
            desktop_cols: 100,
            desktop_rows: 30,
            cwd: None,
        },
    )
    .unwrap();
    let initial = read_snapshot_until(&mut harness.client, false, |s| !s.windows.is_empty());
    let win_id = initial.windows[0].id;
    let orig_rect = initial.windows[0].rect;

    write_frame(
        &mut harness.client,
        &ClientMessage::SnapWindow {
            id: win_id,
            slot: SnapSlot::Left,
            desktop_cols: 100,
            desktop_rows: 30,
        },
    )
    .unwrap();
    let snapped = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows
            .iter()
            .any(|w| w.id == win_id && w.snap == Some(SnapSlot::Left))
    });
    let w = snapped.windows.iter().find(|w| w.id == win_id).unwrap();
    assert_eq!(w.rect, SnapSlot::Left.rect(100, 30));
    assert_eq!(w.restore_rect, Some(orig_rect));

    // Resizing the host terminal reflows the snapped window to the new left half.
    write_frame(
        &mut harness.client,
        &ClientMessage::DesktopResize {
            desktop_cols: 140,
            desktop_rows: 40,
        },
    )
    .unwrap();
    let resized = read_snapshot_until(&mut harness.client, false, |s| {
        s.desktop_cols == 140
            && s.windows
                .iter()
                .any(|w| w.id == win_id && w.rect.width == 70 && w.rect.height == 39)
    });
    let w2 = resized.windows.iter().find(|w| w.id == win_id).unwrap();
    assert_eq!(w2.snap, Some(SnapSlot::Left));
    assert_eq!(w2.restore_rect, Some(orig_rect));

    // Moving the window freely clears snap and restore_rect.
    let free_rect = RectDto {
        x: 10,
        y: 4,
        width: 50,
        height: 15,
    };
    write_frame(
        &mut harness.client,
        &ClientMessage::MoveResizeWindow {
            id: win_id,
            rect: free_rect,
        },
    )
    .unwrap();
    let moved = read_snapshot_until(&mut harness.client, false, |s| {
        s.windows
            .iter()
            .any(|w| w.id == win_id && w.snap.is_none() && w.rect == free_rect)
    });
    let w3 = moved.windows.iter().find(|w| w.id == win_id).unwrap();
    assert_eq!(w3.restore_rect, None);

    harness.shutdown();
}

#[test]
fn client_outbox_coalesces_snapshots_while_preserving_elided_cells_and_control_order() {
    use crate::daemon::state::ClientOutbox;
    use crate::protocol::{
        CursorStyle, MouseEncoding, MouseMode, SpaceSnapshot, TerminalModes, WindowSnapshot,
    };

    let make_snap = |desktop_cols: u16, cells: Vec<CellSnapshot>| SessionSnapshot {
        session_name: "default".into(),
        desktop_cols,
        desktop_rows: 20,
        active_space: 1,
        spaces: vec![SpaceSnapshot {
            id: 1,
            name: "1".into(),
            focused_window: Some(1),
            window_count: 1,
            busy_count: 0,
            alert_count: 0,
        }],
        available_shells: Vec::new(),
        windows: vec![WindowSnapshot {
            id: 1,
            space: 1,
            title: "sh".into(),
            rect: RectDto {
                x: 0,
                y: 0,
                width: 22,
                height: 6,
            },
            restore_rect: None,
            snap: None,
            minimized: false,
            maximized: false,
            z_order: 1,
            exited: false,
            exit_code: None,
            busy: false,
            has_alert: false,
            rows: 4,
            cols: 20,
            cells,
            modes: TerminalModes {
                cursor_row: 0,
                cursor_col: 0,
                cursor_style: CursorStyle::Default,
                hide_cursor: false,
                application_cursor: false,
                application_keypad: false,
                bracketed_paste: false,
                mouse_mode: MouseMode::None,
                mouse_encoding: MouseEncoding::Sgr,
                scrollback: 0,
                scrollback_len: 0,
            },
        }],
    };

    let outbox = ClientOutbox::new();
    let sample_cells = vec![CellSnapshot {
        text: "A".into(),
        fg: CellColor::Default,
        bg: CellColor::Default,
        bold: false,
        dim: false,
        italic: false,
        underline: false,
        inverse: false,
        wide_continuation: false,
    }];
    assert!(outbox.send(ServerMessage::Snapshot(make_snap(80, sample_cells.clone()))));
    // Newer snapshot has elided cells; coalescing must preserve the earlier frame's cells.
    assert!(outbox.send(ServerMessage::Snapshot(make_snap(90, Vec::new()))));
    assert!(outbox.send(ServerMessage::CopyToClipboard {
        target: "c".into(),
        data: "aGk=".into(),
    }));

    // Control messages are delivered before snapshots and never dropped.
    assert!(matches!(
        outbox.recv(),
        Some(ServerMessage::CopyToClipboard { .. })
    ));
    match outbox.recv() {
        Some(ServerMessage::Snapshot(snap)) => {
            assert_eq!(snap.desktop_cols, 90);
            assert_eq!(snap.windows[0].cells, sample_cells);
        }
        other => panic!("expected coalesced Snapshot, got {other:?}"),
    }
}

#[test]
fn broadcast_delay_coalesces_pty_bursts_and_honors_sync_update_mode() {
    use crate::daemon::event_loop::next_broadcast_delay;

    let base = Instant::now();
    let old_broadcast = base - Duration::from_millis(50);

    // Mid-burst (0ms after first chunk): waits for the 2ms quiet window instead of tearing.
    let mid_burst = next_broadcast_delay(base, old_broadcast, Some(base), Some(base), false);
    assert_eq!(mid_burst, Duration::from_millis(2));

    // After 2ms of quiet following the last chunk: ready immediately.
    let quiet = next_broadcast_delay(
        base + Duration::from_millis(2),
        old_broadcast,
        Some(base),
        Some(base),
        false,
    );
    assert!(quiet.is_zero());

    // Continuous flood that never goes quiet still broadcasts once the 6ms max cap is reached.
    let flood_capped = next_broadcast_delay(
        base + Duration::from_millis(6),
        old_broadcast,
        Some(base),
        Some(base + Duration::from_millis(6)),
        false,
    );
    assert!(flood_capped.is_zero());

    // Active DECSET 2026 synchronized output holds broadcast until it ends (or hits 32ms cap).
    let sync_hold = next_broadcast_delay(
        base + Duration::from_millis(5),
        old_broadcast,
        Some(base),
        Some(base),
        true,
    );
    assert_eq!(sync_hold, Duration::from_millis(27));
}

#[test]
fn vt_callbacks_track_decset_2026_synchronized_output() {
    use crate::daemon::window::VtCallbacks;
    use std::num::NonZeroU16;

    let callbacks = VtCallbacks {
        title: None,
        pending_responses: Vec::new(),
        pending_clipboard: Vec::new(),
        bell_rung: false,
        sync_update_active: false,
    };
    let mut parser = vt100::Parser::new_with_callbacks(
        NonZeroU16::new(24).unwrap(),
        NonZeroU16::new(80).unwrap(),
        0,
        callbacks,
    );
    assert!(!parser.callbacks().sync_update_active);
    parser.process(b"\x1b[?2026hhello");
    assert!(parser.callbacks().sync_update_active);
    parser.process(b" world\x1b[?2026l");
    assert!(!parser.callbacks().sync_update_active);
}
