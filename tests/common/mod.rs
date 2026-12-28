// Not every test binary uses all of the helpers
#![allow(dead_code)]

use assert_cmd::{assert::Assert, Command};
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
pub struct TestServer {
    dir: TempDir,
}

impl TestServer {
    pub fn new() -> Self {
        Self {
            dir: tempdir().unwrap(),
        }
    }

    pub fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    pub fn config_file(&self) -> PathBuf {
        self.root().join("config.toml")
    }

    pub fn create_dir(&self, path: &str) -> PathBuf {
        let path = self.root().join(path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    pub fn tmux(&self, args: &[&str]) -> String {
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

    pub fn new_session(&self, name: &str, path: &Path, command: &str) {
        let path = path.to_str().unwrap();
        self.tmux(&["new-session", "-d", "-s", name, "-c", path, command]);
    }

    pub fn tms(&self, args: &[&str]) -> Assert {
        Command::cargo_bin("tms")
            .unwrap()
            .args(args)
            .env("TMUX_TMPDIR", self.dir.path())
            .env("HOME", self.dir.path())
            .env("TMS_TMUX_SOCKET", SOCKET)
            .env("TMS_CONFIG_FILE", self.config_file())
            // Keeps tms from trying to attach to the session
            .env("TERM_PROGRAM", "tmux")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .assert()
    }

    pub fn sessions(&self) -> String {
        self.tmux(&["list-sessions", "-F", "#{session_name}"])
    }

    pub fn wait_for(&self, target: &str, format: &str, expected: &str) {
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

    pub fn wait_for_path(&self, target: &str, path: &Path) {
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
