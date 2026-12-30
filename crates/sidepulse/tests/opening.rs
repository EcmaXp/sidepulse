use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use nix::sys::stat::Mode;
use nix::unistd::mkfifo;
use serde_json::json;
use sidepulse::menu::{MenuSettings, TerminalApp};
use sidepulse::opening::{
    Agent, AgentCommand, Desk, Installed, Launch, LiveTerminal, ProcessTable, ResumeRequest,
    Resumption, Script, TerminalOwner, claude_desktop_session, clear_old_requests, focus_agent,
    focus_title, installed_terminal, is_allowed_link, live_terminal, open_session, shell_line,
    start_for, start_in_terminal, take_request,
};
use sidepulse::settings::Settings;
use sidepulse_core::{AgentStatus, ProcessInfo};
use tempfile::TempDir;

const NASTY: [&str; 7] = [
    "a'b\"c",
    "$(touch pwned)",
    "`touch pwned`",
    "a; touch pwned",
    "end tell\" & (do shell script \"touch pwned\")",
    "a b  c",
    "한글 \\ %s",
];

fn command(folder: &Path, session: &str) -> AgentCommand {
    AgentCommand {
        agent: Agent::Claude,
        session: session.into(),
        folder: folder.into(),
    }
}

struct Requests {
    home: TempDir,
    folder: PathBuf,
}

impl Requests {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("resume");
        Self { home, folder }
    }

    fn save_at(&self, command: AgentCommand, now: SystemTime) -> Resumption {
        ResumeRequest::new(command, "A \u{1b}title", now)
            .save(&self.folder, Path::new("/bin/menu"))
            .unwrap()
    }

    fn save(&self) -> (String, PathBuf) {
        let resumption = self.save_at(command(self.home.path(), "one"), SystemTime::now());
        let id = resumption.line.last().unwrap().clone();
        let path = self.folder.join(format!("{id}.json"));
        (id, path)
    }

    fn take(&self, id: &str) -> Result<ResumeRequest, String> {
        take_request(&self.folder, id, SystemTime::now()).map_err(|error| error.to_string())
    }

    fn files(&self) -> usize {
        fs::read_dir(&self.folder).unwrap().count()
    }
}

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn a_request_works_once_and_leaves_nothing_behind() {
    let requests = Requests::new();
    let (id, path) = requests.save();
    assert_eq!(mode_of(&path), 0o600);
    assert_eq!(mode_of(&path.with_extension("command")), 0o700);
    assert_eq!(mode_of(&requests.folder), 0o700);
    let request = requests.take(&id).unwrap();
    assert_eq!(request.command, command(requests.home.path(), "one"));
    assert_eq!(requests.files(), 0);
    assert!(requests.take(&id).is_err());
}

#[test]
fn only_the_exact_form_of_an_id_names_a_request() {
    let requests = Requests::new();
    let (id, path) = requests.save();
    fs::copy(&path, requests.home.path().join(format!("{id}.json"))).unwrap();
    for wrong in [
        "",
        "one",
        &id.to_uppercase(),
        &format!("{id}\n"),
        &format!("../{id}"),
        &format!("{id}.json"),
        &id[1..],
        &id.replace('-', "0"),
        &format!("../resume/{}", &id[..25]),
    ] {
        let error = requests.take(wrong).unwrap_err();
        assert_eq!(error, "this is no request", "{wrong}");
    }
    assert!(requests.take(&id).is_ok());
}

#[test]
fn a_file_that_another_could_have_made_is_refused() {
    let change: [fn(&Path, &Path); 6] = [
        |path, _| fs::set_permissions(path, Permissions::from_mode(0o644)).unwrap(),
        |path, other| fs::hard_link(path, other).unwrap(),
        |path, other| {
            fs::rename(path, other).unwrap();
            symlink(other, path).unwrap();
        },
        |path, _| {
            fs::remove_file(path).unwrap();
            fs::create_dir(path).unwrap();
        },
        |path, _| {
            fs::remove_file(path).unwrap();
            mkfifo(path, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        },
        |path, _| {
            fs::set_permissions(path.parent().unwrap(), Permissions::from_mode(0o755)).unwrap();
        },
    ];
    for change in change {
        let requests = Requests::new();
        let (id, path) = requests.save();
        change(&path, &requests.home.path().join("other"));
        assert!(requests.take(&id).is_err());
        let error = start_for(&requests.folder, &id, OsStr::new("/bin"), SystemTime::now());
        assert!(error.is_err());
    }
}

#[test]
fn a_request_lives_for_a_minute() {
    let now = SystemTime::now();
    let minute = Duration::from_secs(60);
    let second = Duration::from_secs(1);
    for (at, is_valid) in [
        (now, true),
        (now + minute, true),
        (now + minute + second, false),
        (now - second, false),
    ] {
        let requests = Requests::new();
        let line = requests
            .save_at(command(requests.home.path(), "one"), now)
            .line;
        let taken = take_request(&requests.folder, line.last().unwrap(), at);
        assert_eq!(taken.is_ok(), is_valid);
        assert_eq!(requests.files(), 0);
    }
}

#[test]
fn requests_of_tabs_that_never_opened_are_removed() {
    let requests = Requests::new();
    requests.save();
    clear_old_requests(&requests.folder, SystemTime::now());
    assert_eq!(requests.files(), 2);
    let later = SystemTime::now() + Duration::from_secs(62);
    let other = requests.folder.join("notes.json");
    fs::write(&other, "").unwrap();
    let link = requests.home.path().join("link");
    symlink(&requests.folder, &link).unwrap();
    clear_old_requests(&link, later);
    assert_eq!(requests.files(), 3);
    clear_old_requests(&requests.folder, later);
    assert_eq!(requests.files(), 1);
    assert!(other.exists());
}

#[test]
fn a_session_starts_only_in_its_own_folder_with_a_known_program() {
    let requests = Requests::new();
    let programs = requests.home.path().join("programs");
    let project = requests.home.path().join("it's $(a) \"project\"");
    fs::create_dir(&programs).unwrap();
    fs::create_dir(&project).unwrap();
    let start = |path: &OsStr| {
        let line = requests
            .save_at(command(&project, "$(id)"), SystemTime::now())
            .line;
        start_for(
            &requests.folder,
            line.last().unwrap(),
            path,
            SystemTime::now(),
        )
    };
    let missing = start(programs.as_os_str()).unwrap_err();
    assert_eq!(missing, "claude is not on the PATH");
    fs::write(programs.join("claude"), "").unwrap();
    assert_eq!(start(programs.as_os_str()).unwrap_err(), missing);
    fs::set_permissions(programs.join("claude"), Permissions::from_mode(0o700)).unwrap();
    let started = start(programs.as_os_str()).unwrap();
    assert_eq!(started.program, programs.join("claude"));
    assert_eq!(started.arguments, ["--resume", "$(id)"]);
    assert_eq!(started.folder, project);
    assert_eq!(started.title, "SidePulse A title ($(id))");
    assert_eq!(start(OsStr::new("programs:.:")).unwrap_err(), missing);
    fs::remove_dir(&project).unwrap();
    let gone = start(programs.as_os_str()).unwrap_err();
    assert!(gone.starts_with("the folder of this session is gone: "));
    assert!(gone.ends_with(&*project.to_string_lossy()));
}

#[test]
fn an_id_that_looks_like_an_option_is_never_saved() {
    let requests = Requests::new();
    let home = requests.home.path();
    for wrong in [
        command(home, "--dangerously-skip-permissions"),
        command(home, "-c"),
        command(home, ""),
        command(home, "a\nb"),
        command(home, "a\u{1b}]0;b"),
        command(home, &"a".repeat(513)),
        command(Path::new("relative"), "one"),
        command(Path::new(""), "one"),
    ] {
        let request = ResumeRequest::new(wrong, "", SystemTime::now());
        let saved = request.save(&requests.folder, Path::new("/bin/menu"));
        assert!(saved.is_err());
    }
    assert!(!requests.folder.exists());
}

fn status(provider: &str, session: &str, folder: &str) -> AgentStatus {
    serde_json::from_value(json!({
        "provider": provider,
        "agent_id": format!("{provider}:{session}"),
        "display_name": provider,
        "event_name": "UserPromptSubmit",
        "mode": "working",
        "session_id": session,
        "cwd": folder,
        "message": session,
        "origin": "Codex CLI",
        "updated_at": "2026-12-30T10:00:00+00:00",
        "stale": false,
    }))
    .unwrap()
}

#[test]
fn session_data_stays_out_of_every_script_and_shell_line() {
    let requests = Requests::new();
    let saved = requests.save_at(command(requests.home.path(), "one"), SystemTime::now());
    let clean = saved.line.join(" ");
    let script = fs::read_to_string(&saved.script).unwrap();
    for nasty in NASTY {
        let folder = requests.home.path().join(nasty);
        let saved = requests.save_at(command(&folder, nasty), SystemTime::now());
        let without_id = |line: &[String]| line[..line.len() - 1].join(" ");
        let id = saved.line.last().unwrap();
        assert!(clean.starts_with(&without_id(&saved.line)));
        assert!(
            id.bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        );
        let text = fs::read_to_string(&saved.script).unwrap();
        assert_eq!(text.len(), script.len());
        assert!(!text.contains(nasty));
        let status = status("codex", nasty, &folder.to_string_lossy());
        for terminal in [
            TerminalApp::Terminal,
            TerminalApp::ITerm,
            TerminalApp::Ghostty,
        ] {
            for launch in focus_title(terminal, "", &status, nasty).unwrap() {
                let line = launch.command_line();
                assert_eq!(line[..2], ["/usr/bin/osascript", "-e"]);
                assert!(!line[2].contains(nasty));
                assert_eq!(line[3], "sidepulse");
            }
        }
        for terminal in [
            TerminalApp::Terminal,
            TerminalApp::ITerm,
            TerminalApp::Ghostty,
            TerminalApp::Warp,
            TerminalApp::Kitty,
            TerminalApp::WezTerm,
            TerminalApp::Alacritty,
        ] {
            let installed = |_: TerminalApp| Some("/Applications/Some.app".to_owned());
            for launch in start_in_terminal(terminal, "", &saved, &installed) {
                let line = launch.command_line();
                assert!(line.iter().all(|word| !word.contains(nasty)), "{line:?}");
            }
        }
    }
}

#[test]
fn every_terminal_gets_its_own_command_line() {
    let saved = Resumption {
        line: ["/bin/zsh", "-lc", "x y", "id"].map(str::to_owned).into(),
        script: "/r/id.command".into(),
    };
    let app = "/Applications/A.app";
    let installed = |terminal| (terminal != TerminalApp::Custom).then(|| app.to_owned());
    let lines = |terminal, custom: &str| -> Vec<Vec<String>> {
        start_in_terminal(terminal, custom, &saved, &installed)
            .iter()
            .map(Launch::command_line)
            .collect()
    };
    let in_file = ["/usr/bin/open", "-a", app, "/r/id.command"];
    let words = ["/bin/zsh", "-lc", "x y", "id"];
    let with = |app: &str, start: &[&str]| {
        let open = ["/usr/bin/open", "-n", "-a", app, "--args"];
        [&open, start, &words].concat().join("|")
    };
    let joined = |lines: Vec<Vec<String>>| -> Vec<String> {
        lines.iter().map(|line| line.join("|")).collect()
    };
    for terminal in [TerminalApp::Terminal, TerminalApp::Warp] {
        assert_eq!(lines(terminal, ""), [in_file]);
    }
    for terminal in [TerminalApp::Kitty, TerminalApp::Alacritty] {
        assert_eq!(joined(lines(terminal, "")), [with(app, &["-e"])]);
    }
    let wezterm_words: Vec<&str> = "start --new-tab --".split(' ').collect();
    let wezterm = with(app, &wezterm_words);
    assert_eq!(joined(lines(TerminalApp::WezTerm, "")), [wezterm]);
    let quoted = "/bin/zsh -lc 'x y' id";
    let iterm = lines(TerminalApp::ITerm, "");
    assert_eq!(iterm.len(), 1);
    assert_eq!(iterm[0][2], Script::ITermStart.source());
    assert_eq!(iterm[0][3..], ["sidepulse", quoted]);
    let ghostty = lines(TerminalApp::Ghostty, "");
    assert_eq!(ghostty.len(), 2);
    assert_eq!(ghostty[0][3..], ["sidepulse", quoted]);
    assert_eq!(ghostty[1].join("|"), with(app, &["-e"]));

    let home = tempfile::tempdir().unwrap();
    for (name, start) in [
        ("My Kitty.app", &["-e"][..]),
        ("WezTerm Nightly.app", &wezterm_words),
        ("Other.app", &["-e"]),
    ] {
        let custom = home.path().join(name);
        fs::create_dir(&custom).unwrap();
        let custom = custom.to_str().unwrap();
        let expected = with(custom, start);
        assert_eq!(joined(lines(TerminalApp::Custom, custom)), [expected]);
    }
    for missing in ["", "relative.app", "/none/Other.app"] {
        assert_eq!(lines(TerminalApp::Custom, missing), [in_file]);
    }
    let nothing = start_in_terminal(TerminalApp::Kitty, "", &saved, &|_| None);
    let fallback = ["/usr/bin/open", "-a", "Terminal", "/r/id.command"];
    assert_eq!(nothing[0].command_line(), fallback);
}

#[test]
fn an_open_tab_is_searched_by_id_folder_and_title() {
    let mut status = status("codex", "0123456789", "/w/demo");
    status.display_name = "Fix it".into();
    let window = "SidePulse Codex Fix it demo (01234567)";
    let find = |terminal, custom: &str| {
        let title = "Codex Fix it demo";
        focus_title(terminal, custom, &status, title)
    };
    let terms = |launch: &Launch| launch.command_line()[4..].to_vec();
    let all = ["0123456789", "/w/demo", "Codex Fix it demo", window];
    for (terminal, custom, script) in [
        (TerminalApp::Terminal, "", Script::TerminalText),
        (TerminalApp::ITerm, "", Script::ITermText),
        (TerminalApp::Custom, "/x/iTerm2.app", Script::ITermText),
        (TerminalApp::Custom, "/x/Terminal.app", Script::TerminalText),
    ] {
        let launches = find(terminal, custom).unwrap();
        assert_eq!(launches.len(), 1);
        assert_eq!(launches[0].command_line()[2], script.source());
        assert_eq!(terms(&launches[0]), all);
    }
    let ghostty = find(TerminalApp::Ghostty, "").unwrap();
    let markers = ["0123456789", "01234567", window, "Codex Fix it demo"];
    assert_eq!(terms(&ghostty[0]), markers);
    assert_eq!(terms(&ghostty[1]), ["Fix it"]);
    for terminal in [TerminalApp::Warp, TerminalApp::Kitty] {
        assert!(find(terminal, "").is_none());
    }
    assert!(find(TerminalApp::Custom, "/x/Other.app").is_none());
}

#[test]
fn a_tab_is_focused_by_its_device_in_three_terminals() {
    for (terminal, script) in [
        (TerminalApp::Terminal, Script::TerminalTty),
        (TerminalApp::ITerm, Script::ITermTty),
        (TerminalApp::Ghostty, Script::GhosttyTty),
    ] {
        let line = focus_agent(terminal, "/dev/ttys004")
            .unwrap()
            .command_line();
        assert_eq!(line[2], script.source());
        assert_eq!(line[3..], ["sidepulse", "/dev/ttys004", "ttys004"]);
    }
    assert!(focus_agent(TerminalApp::Warp, "/dev/ttys004").is_none());
}

#[test]
fn an_installed_terminal_is_also_found_in_the_home_folder() {
    let home = tempfile::tempdir().unwrap();
    let app = home.path().join("Applications/Ghostly.app");
    fs::create_dir_all(&app).unwrap();
    let found = installed_terminal(TerminalApp::Ghostty, home.path()).unwrap();
    assert!(found == app.to_string_lossy() || found.starts_with("/Applications/"));
    let system = installed_terminal(TerminalApp::Terminal, home.path()).unwrap();
    assert!(system.ends_with("/Terminal.app"));
    assert_eq!(installed_terminal(TerminalApp::Custom, home.path()), None);
}

#[test]
fn the_scripts_take_their_data_only_as_arguments() {
    for script in [
        Script::TerminalTty,
        Script::TerminalText,
        Script::ITermTty,
        Script::ITermText,
        Script::ITermStart,
        Script::GhosttyTty,
        Script::GhosttyText,
        Script::GhosttyTitle,
        Script::GhosttyStart,
    ] {
        let source = script.source();
        assert!(source.starts_with("on run arguments\n"));
        for word in ["do shell script", "run script", "System Events"] {
            assert!(!source.contains(word), "{script:?}: {word}");
        }
    }
}

#[test]
fn only_known_links_are_opened() {
    for link in [
        "codex://threads/1",
        "claude://resume?session=1",
        "vscode://anthropic.claude-code/open?session=1",
        "t3code://threads/1",
    ] {
        assert!(is_allowed_link(link), "{link}");
    }
    for link in [
        "",
        "https://example.com",
        "file:///bin/sh",
        "codex://settings",
        "vscode://other.extension/open?x=1",
        "Claude://resume",
        "claude://a b",
        "claude://a\nb",
        " claude://a",
    ] {
        assert!(!is_allowed_link(link), "{link}");
    }
}

struct OneProcess {
    comm: &'static str,
    parent: &'static str,
    owner: TerminalOwner,
}

impl ProcessTable for OneProcess {
    fn ancestry(&self, pid: u32) -> Vec<ProcessInfo> {
        let process = |pid, comm: &str, command: &str| ProcessInfo {
            pid,
            ppid: None,
            comm: comm.into(),
            command: command.into(),
        };
        vec![
            process(pid, self.comm, self.comm),
            process(1, "", self.parent),
        ]
    }

    fn terminal_owner(&self, _pid: u32) -> Option<TerminalOwner> {
        Some(self.owner.clone())
    }
}

#[test]
fn a_tab_is_only_chosen_for_the_process_of_the_session() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join("sessions")).unwrap();
    let row = json!({"pid": 77, "sessionId": "one", "startedAt": 1000});
    fs::write(home.path().join("sessions/77.json"), row.to_string()).unwrap();
    let terminal = "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal";
    let owner = |is_ours, tty: &str, started_ms| TerminalOwner {
        is_ours,
        tty: tty.into(),
        started_ms,
    };
    let find = |session: &str, comm, parent, owner| {
        let processes = OneProcess {
            comm,
            parent,
            owner,
        };
        let status = status("claude", session, "/");
        live_terminal(&status, home.path(), &home.path().join("none"), &processes)
    };
    let right = || owner(true, "/dev/ttys004", 900);
    let found = |app| {
        Some(LiveTerminal {
            app,
            tty: "/dev/ttys004".into(),
        })
    };
    assert_eq!(
        find("one", "claude", terminal, right()),
        found(Some(TerminalApp::Terminal))
    );
    let other = "/Applications/Other.app/x";
    assert_eq!(find("one", "claude", other, right()), found(None));
    let same_second = owner(true, "/dev/ttys004", 1999);
    assert_eq!(find("one", "claude", other, same_second), found(None));
    for (session, comm, owner) in [
        ("two", "claude", right()),
        ("one", "vim", right()),
        ("one", "claude", owner(false, "/dev/ttys004", 900)),
        ("one", "claude", owner(true, "/dev/ttys004", 2000)),
        ("one", "claude", owner(true, "/dev/console", 900)),
        ("one", "claude", owner(true, "/dev/ttys00\"", 900)),
    ] {
        assert_eq!(find(session, comm, terminal, owner), None);
    }
}

#[test]
fn a_junie_tab_belongs_to_the_last_session_of_its_process() {
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("junie.jsonl");
    let row = |session: &str, event: &str, pid: u32| {
        json!({
            "session_id": session,
            "hook_event_name": event,
            "sidepulse_junie_process_id": pid,
            "logged_at": "2026-12-30T10:00:00Z",
        })
        .to_string()
    };
    let start = |session, pid| row(session, "SessionStart", pid);
    let end = |session, pid| row(session, "SessionEnd", pid);
    let nobody = r#"{"sidepulse_junie_process_id": 7, "hook_event_name": "x"}"#.to_owned();
    for (rows, is_found) in [
        (vec![start("one", 7)], true),
        (vec![start("one", 7), "{broken".into(), nobody], true),
        (vec![start("one", 7), start("two", 8)], true),
        (vec![start("one", 7), start("two", 7)], false),
        (vec![start("one", 7), end("one", 7)], false),
        (vec![end("one", 7), start("one", 7)], true),
        (vec![start("one", 1)], false),
        (vec![start("two", 7)], false),
    ] {
        fs::write(&log, rows.join("\n")).unwrap();
        let processes = OneProcess {
            comm: "/opt/junie",
            parent: "/Applications/iTerm2.app/Contents/MacOS/iTerm2",
            owner: TerminalOwner {
                is_ours: true,
                tty: "/dev/ttys004".into(),
                started_ms: 1000,
            },
        };
        let status = status("junie", "one", "/");
        let found = live_terminal(&status, Path::new("/none"), &log, &processes);
        assert_eq!(found.is_some(), is_found, "{rows:?}");
        let app = found.and_then(|terminal| terminal.app);
        assert_eq!(app, is_found.then_some(TerminalApp::ITerm));
    }
}

#[test]
fn a_desktop_session_is_only_found_under_its_own_name() {
    let folder = "Library/Application Support/Claude/claude-code-sessions/account/project";
    for (name, is_found) in [
        ("local_a-1.json", true),
        ("other_a-1.json", false),
        ("local_.json", false),
        ("local_a b.json", false),
        ("local_a-1.text", false),
    ] {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(folder);
        fs::create_dir_all(&folder).unwrap();
        let id = name.split('.').next().unwrap();
        let row = json!({"sessionId": id, "cliSessionId": "one"});
        fs::write(folder.join(name), row.to_string()).unwrap();
        let found = claude_desktop_session(home.path(), "one");
        assert_eq!(found, is_found.then(|| id.to_owned()), "{name}");
        assert_eq!(claude_desktop_session(home.path(), "two"), None);
    }
}

#[test]
fn a_command_becomes_one_quoted_shell_line() {
    let words = ["/bin/it's", "resume", "$(a)"].map(str::to_owned);
    let line = shell_line(&words).unwrap();
    assert_eq!(shlex::split(&line).unwrap(), words);
    assert!(shell_line(&["a\0b".to_owned()]).is_err());
}

struct FakeDesk {
    home: TempDir,
    is_running: bool,
    opens_apps: bool,
    launches: RefCell<Vec<Launch>>,
}

impl Installed for FakeDesk {
    fn home(&self) -> PathBuf {
        self.home.path().into()
    }

    fn opens_link(&self, _link: &str) -> bool {
        false
    }

    fn has_app(&self, _bundle: &str) -> bool {
        false
    }

    fn claude_desktop_session(&self, _session: &str) -> Option<String> {
        None
    }
}

impl Desk for FakeDesk {
    fn live_terminal(&self, _status: &AgentStatus) -> Option<LiveTerminal> {
        self.is_running.then(|| LiveTerminal {
            app: None,
            tty: "/dev/ttys004".into(),
        })
    }

    fn terminal_app(&self, _terminal: TerminalApp) -> Option<String> {
        None
    }

    fn launch(&self, launch: &Launch) -> Result<bool, String> {
        self.launches.borrow_mut().push(launch.clone());
        Ok(match launch {
            Launch::FileIn { .. } => true,
            Launch::Bundle(_) => self.opens_apps,
            _ => false,
        })
    }

    fn open_link(&self, _link: &str) -> Result<(), String> {
        unreachable!()
    }

    fn save_request(&self, command: &AgentCommand, title: &str) -> Result<Resumption, String> {
        assert!(title.to_lowercase().contains(command.agent.program()));
        ResumeRequest::new(command.clone(), title, SystemTime::now())
            .save(&self.home.path().join("resume"), Path::new("/bin/menu"))
            .map_err(|error| error.to_string())
    }
}

fn default_settings() -> MenuSettings {
    let settings = Settings::parse(&json!({}), Path::new("/nowhere"));
    MenuSettings::parse(&json!({}), &settings)
}

fn desk(is_running: bool) -> FakeDesk {
    FakeDesk {
        home: tempfile::tempdir().unwrap(),
        is_running,
        opens_apps: false,
        launches: RefCell::default(),
    }
}

#[test]
fn a_session_that_lives_in_herdr_or_an_ide_starts_no_second_agent() {
    let settings = default_settings();
    let digest = "0123456789abcdef".repeat(2);
    let link = |scope: &str| format!("sidepulse://sessions?publisher=p&scope={scope}");
    let in_herdr = link(&format!("herdr-{digest}-{digest}"));
    for (event, link, may_start) in [
        ("Stop", in_herdr.clone(), false),
        ("SessionEnd", in_herdr.clone(), true),
        ("SessionClosed", in_herdr, true),
        ("Stop", link(&format!("codex-{digest}")), true),
        ("Stop", link(&format!("herdr-{digest}")), true),
    ] {
        let desk = desk(false);
        let folder = desk.home.path().to_string_lossy().into_owned();
        let mut status = status("codex", "one", &folder);
        status.event_name = event.into();
        status.session_link = Some(link);
        let result = open_session(&status, &settings, &desk);
        assert_eq!(result.is_ok(), may_start, "{result:?}");
        assert_eq!(!desk.launches.borrow().is_empty(), may_start);
    }
    let desk = desk(false);
    let mut status = status("junie", "one", "/");
    status.origin = Some("Junie JetBrains IDE".into());
    let error = open_session(&status, &settings, &desk).unwrap_err();
    assert!(error.contains("JetBrains IDE"));
    assert!(desk.launches.borrow().is_empty());
}

#[test]
fn an_app_that_does_not_open_is_an_error() {
    let mut desk = desk(false);
    let mut status = status("antigravity", "one", "/");
    status.origin = Some("Antigravity App".into());
    assert!(open_session(&status, &default_settings(), &desk).is_err());
    desk.opens_apps = true;
    assert_eq!(open_session(&status, &default_settings(), &desk), Ok(()));
    assert_eq!(desk.launches.borrow().len(), 2);
}

#[test]
fn an_error_holds_nothing_of_the_prompt() {
    let mut status = status("cursor", "one", "/");
    status.display_name = "secret prompt".into();
    status.message = Some("secret prompt".into());
    let error = open_session(&status, &default_settings(), &desk(false)).unwrap_err();
    assert_eq!(error, "No open action available for Cursor.");
}

#[test]
fn a_session_that_runs_elsewhere_is_never_started_twice() {
    let settings = default_settings();
    let running = desk(true);
    let folder = running.home.path().to_string_lossy().into_owned();
    let error = open_session(&status("claude", "one", &folder), &settings, &running);
    assert!(error.unwrap_err().contains("is running"));
    assert!(running.launches.borrow().is_empty());
    let ended = desk(false);
    let folder = ended.home.path().to_string_lossy().into_owned();
    open_session(&status("claude", "one", &folder), &settings, &ended).unwrap();
    let launches = ended.launches.borrow();
    assert!(matches!(launches.last(), Some(Launch::FileIn { app, .. }) if app == "Terminal"));
}
