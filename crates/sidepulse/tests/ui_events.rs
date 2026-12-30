use std::fs;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use sidepulse::events::{EventServer, UiCommand, request_ui};

const LIMIT: Duration = Duration::from_secs(5);

fn ask(socket: &Path, message: &[u8]) -> String {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.write_all(message).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

#[test]
fn a_running_menu_bar_gets_each_command_once() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("state/events.sock");
    let sockets = [folder.path().join("none.sock"), socket.clone()];
    assert!(!request_ui(&sockets, UiCommand::OpenMenu));
    let (sender, commands) = mpsc::channel();
    let server = EventServer::start(&socket, move |command| sender.send(command).unwrap());
    let server = server.unwrap();
    for command in [UiCommand::OpenMenu, UiCommand::OpenSettings] {
        assert!(request_ui(&sockets, command));
        assert_eq!(commands.recv_timeout(LIMIT), Ok(command));
    }
    for message in ["", "{}", "[1]", r#"{"command": "quit"}"#] {
        assert_eq!(ask(&socket, message.as_bytes()), "");
    }
    let command = r#"{"command": "open-menu"}"#;
    let largest = command.to_owned() + &" ".repeat(1024 * 1024 - command.len());
    assert_eq!(ask(&socket, largest.as_bytes()), "ok");
    assert_eq!(commands.recv_timeout(LIMIT), Ok(UiCommand::OpenMenu));
    assert_eq!(ask(&socket, format!("{largest} ").as_bytes()), "");
    assert!(commands.try_recv().is_err());
    drop(server);
    assert!(!socket.exists());
}

#[test]
fn an_old_menu_bar_leaves_the_socket_of_the_new_one() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("events.sock");
    let old = EventServer::start(&socket, |_| {}).unwrap();
    let new = EventServer::start(&socket, |_| {}).unwrap();
    drop(old);
    assert!(request_ui(
        std::slice::from_ref(&socket),
        UiCommand::OpenMenu
    ));
    drop(new);
    assert!(!fs::exists(&socket).unwrap());
}
