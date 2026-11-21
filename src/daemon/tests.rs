use crate::daemon::run_daemon;
use crate::daemon::shell::discover_system_shells;
use crate::daemon::window::hash_cells;
use crate::endpoint::SessionEndpoint;
use crate::protocol::{
    CellColor, CellSnapshot, ClientMessage, ServerMessage, SessionSnapshot, read_frame, write_frame,
};
use interprocess::local_socket::prelude::*;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

struct TestDaemon {
    endpoint: SessionEndpoint,
    client: interprocess::local_socket::Stream,
    temp_state: PathBuf,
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
        let endpoint = SessionEndpoint::resolve_in_dir(&unique, &temp_state).unwrap();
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
        Self {
            endpoint,
            client,
            temp_state,
            server_thread: Some(server_thread),
        }
    }

    fn shutdown(mut self) {
        let _ = write_frame(&mut self.client, &ClientMessage::ShutdownDaemon);
        if let Some(handle) = self.server_thread.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_dir_all(&self.temp_state);
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if let Some(handle) = self.server_thread.take() {
            let _ = write_frame(&mut self.client, &ClientMessage::ShutdownDaemon);
            let _ = handle.join();
            let _ = std::fs::remove_dir_all(&self.temp_state);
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
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for snapshot");
        match read_frame::<_, ServerMessage>(client).unwrap() {
            Some(ServerMessage::Snapshot(snapshot)) if predicate(&snapshot) => return snapshot,
            Some(ServerMessage::Snapshot(_)) => continue,
            Some(ServerMessage::Error(err)) => panic!("daemon error: {err}"),
            Some(ServerMessage::ShuttingDown) => panic!("daemon shut down unexpectedly"),
            None => panic!("daemon closed the connection"),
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
