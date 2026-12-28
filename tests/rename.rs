use assert_cmd::{assert::Assert, Command};
use pretty_assertions::assert_eq;
use std::{
    fs,
    path::{Path, PathBuf},
    process,
    thread::sleep,
    time::{Duration, Instant},
};
use tempfile::{tempdir, TempDir};

const SOCKET: &str = "tms-test";

/// A tmux server with its socket in a temporary directory, isolated from any other server
struct TestServer {
    dir: TempDir,
}

impl TestServer {
    fn new() -> Self {
        Self {
            dir: tempdir().unwrap(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn create_dir(&self, path: &str) -> PathBuf {
        let path = self.root().join(path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn tmux(&self, args: &[&str]) -> String {
        let output = process::Command::new("tmux")
            .args(["-L", SOCKET, "-f", "/dev/null"])
            .args(args)
            .env("TMUX_TMPDIR", self.dir.path())
            .env("HOME", self.dir.path())
            .env("SHELL", "/bin/sh")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .output()
            .unwrap();
        assert!(output.status.success(), "tmux {args:?} failed: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn new_session(&self, name: &str, path: &Path, command: &str) {
        let path = path.to_str().unwrap();
        self.tmux(&["new-session", "-d", "-s", name, "-c", path, command]);
    }

    fn rename(&self, name: &str) -> Assert {
        Command::cargo_bin("tms")
            .unwrap()
            .args(["rename", name])
            .env("TMUX_TMPDIR", self.dir.path())
            .env("TMS_TMUX_SOCKET", SOCKET)
            .env("TMS_CONFIG_FILE", self.dir.path().join("config.toml"))
            // Keeps tms from trying to attach to the session
            .env("TERM_PROGRAM", "tmux")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .assert()
    }

    fn sessions(&self) -> String {
        self.tmux(&["list-sessions", "-F", "#{session_name}"])
    }

    fn wait_for(&self, target: &str, format: &str, expected: &str) {
        let start = Instant::now();
        loop {
            let actual = self.tmux(&["display-message", "-p", "-t", target, format]);
            if actual == expected {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{format} of {target} is {actual:?}, expected {expected:?}"
            );
            sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_path(&self, target: &str, path: &Path) {
        self.wait_for(target, "#{pane_current_path}", path.to_str().unwrap());
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = process::Command::new("tmux")
            .args(["-L", SOCKET, "kill-server"])
            .env("TMUX_TMPDIR", self.dir.path())
            .output();
    }
}

#[test]
fn renames_session_root_when_pane_is_in_subdirectory() {
    let server = TestServer::new();
    let root = server.create_dir("api");
    let sub_dir = server.create_dir("api/src");
    server.new_session("api", &root, "sh");
    // A second pane in the same window, in a subdirectory
    server.tmux(&[
        "split-window",
        "-t",
        "api:",
        "-c",
        sub_dir.to_str().unwrap(),
        "sh",
    ]);
    server.wait_for_path("api:.{top}", &root);
    server.wait_for_path("api:.{bottom}", &sub_dir);

    server.rename("web").success();

    let new_root = server.root().join("web");
    assert!(!root.exists());
    assert!(new_root.join("src").is_dir());
    assert_eq!(server.sessions(), "web");
    server.wait_for("web:", "#{session_path}", new_root.to_str().unwrap());
    // Checks what the shell considers its directory, the process follows the move by itself
    for (pane, path) in [("top", new_root.clone()), ("bottom", new_root.join("src"))] {
        let pane = format!("web:.{{{pane}}}");
        let out = server.root().join("pwd");
        let command = format!("pwd > {0}.tmp; mv {0}.tmp {0}", out.display());
        server.tmux(&["send-keys", "-t", &pane, &command, "Enter"]);
        let start = Instant::now();
        while !out.exists() && start.elapsed() < Duration::from_secs(10) {
            sleep(Duration::from_millis(20));
        }
        assert_eq!(
            fs::read_to_string(&out).unwrap().trim(),
            path.to_str().unwrap()
        );
        fs::remove_file(&out).unwrap();
    }
}

#[test]
fn only_renames_last_component_when_name_repeats_in_path() {
    let server = TestServer::new();
    let root = server.create_dir("app/app");
    server.new_session("app", &root, "sh");

    server.rename("new").success();

    assert!(server.root().join("app/new").is_dir());
    assert!(!root.exists());
    assert!(!server.root().join("new").exists());
    assert_eq!(server.sessions(), "new");
}

#[test]
fn can_be_renamed_repeatedly_and_with_special_characters() {
    let server = TestServer::new();
    let root = server.create_dir("one");
    server.new_session("one", &root, "sh");
    server.wait_for_path("one:", &root);

    server.rename("it's two.nvim").success();
    assert_eq!(server.sessions(), "it's two_nvim");
    assert!(server.root().join("it's two.nvim").is_dir());

    server.rename("three").success();
    assert_eq!(server.sessions(), "three");
    assert!(server.root().join("three").is_dir());
    assert!(!server.root().join("it's two.nvim").exists());
}

#[test]
fn leaves_unrelated_directory_alone() {
    let server = TestServer::new();
    // The session name is part of the path, but the directory isn't named after it
    let root = server.create_dir("main/home");
    server.new_session("main", &root, "sh");

    server.rename("other").success();

    assert!(root.is_dir());
    assert_eq!(server.sessions(), "other");
}

#[test]
fn does_not_type_into_running_programs() {
    let server = TestServer::new();
    let root = server.create_dir("api");
    server.new_session("api", &root, "cat");
    server.wait_for("api:", "#{pane_current_command}", "cat");
    server.wait_for_path("api:", &root);

    server.rename("web").success();

    sleep(Duration::from_millis(200));
    assert_eq!(server.tmux(&["capture-pane", "-p", "-t", "web:"]), "");
}

#[test]
fn changes_nothing_when_rename_is_not_possible() {
    let server = TestServer::new();
    let root = server.create_dir("api");
    server.create_dir("taken");
    server.new_session("api", &root, "sh");

    for (name, reason) in [
        ("taken", "already exists"),
        ("api", "Session api already exists"),
        ("nested/name", "not a valid directory name"),
        ("..", "not a valid directory name"),
    ] {
        server
            .rename(name)
            .failure()
            .stderr(predicates::str::contains(reason));
        assert!(root.is_dir(), "{name}");
        assert_eq!(server.sessions(), "api", "{name}");
    }
}
