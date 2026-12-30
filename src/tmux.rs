use std::{env, os::unix::process::CommandExt, path::Path, process};

use error_stack::ResultExt;

use crate::repos::RepoProvider;
use crate::{
    configs::Config,
    dirty_paths::DirtyUtf8Path,
    error::{Result, TmsError},
};

#[derive(Clone)]
pub struct Tmux {
    socket_name: String,
}

impl Default for Tmux {
    fn default() -> Self {
        let socket_name = env::var("TMS_TMUX_SOCKET")
            .ok()
            .unwrap_or(String::from("default"));

        Self { socket_name }
    }
}

impl Tmux {
    // Private utility functions

    fn execute_tmux_command(&self, args: &[&str]) -> process::Output {
        process::Command::new("tmux")
            .args(["-L", &self.socket_name])
            .args(args)
            .stdin(process::Stdio::inherit())
            .output()
            .unwrap_or_else(|_| panic!("Failed to execute the tmux command `{args:?}`"))
    }

    fn replace_with_tmux_command(&self, args: &[&str]) -> std::io::Error {
        process::Command::new("tmux")
            .args(["-L", &self.socket_name])
            .args(args)
            .stdin(process::Stdio::inherit())
            .exec()
    }

    fn stdout_to_string(output: process::Output) -> String {
        String::from_utf8(output.stdout)
            .expect("The output of a `tmux` command should always be valid utf-8")
    }

    // Wrapper around various tmux commands

    pub fn tmux(&self) -> process::Output {
        self.execute_tmux_command(&[])
    }

    // sessions

    pub fn new_session(&self, name: Option<&str>, path: Option<&str>) -> process::Output {
        let mut args = vec!["new-session", "-d"];

        if let Some(name) = name {
            args.extend(["-s", name]);
        };

        if let Some(path) = path {
            args.extend(["-c", path]);
        }

        self.execute_tmux_command(&args)
    }

    pub fn list_sessions(&self, format: &str) -> String {
        let output = self.execute_tmux_command(&["list-sessions", "-F", format]);
        Tmux::stdout_to_string(output)
    }

    /// Sessions nobody is looking at, as `(name, last_attached)` pairs, most recent first when the
    /// caller sorts on the second field.
    ///
    /// `#{session_attached}` counts every client, control-mode ones included. A tool that keeps a
    /// `tmux -C attach-session` open per session — tmux-agents' daemon does, because tmux's
    /// `%output` and `refresh-client -B` subscriptions are session-scoped — therefore makes every
    /// session look attached, and a picker filtered on that comes up empty. Only a client someone
    /// is actually looking at should hide a session, so the attached set comes from `list-clients`
    /// with the control-mode ones dropped.
    pub fn unattached_sessions(&self) -> Vec<(String, String)> {
        let watched: Vec<String> = self
            .list_clients("'#{?client_control_mode,,#{client_session}}'")
            .lines()
            .map(|line| line.trim().trim_matches('\'').to_string())
            .filter(|session| !session.is_empty())
            .collect();

        self.list_sessions("'#{session_name},#{session_last_attached}'")
            .lines()
            .filter_map(|line| line.trim().trim_matches('\'').split_once(','))
            .filter(|(name, _)| !watched.iter().any(|w| w == name))
            .map(|(name, last_attached)| (name.to_string(), last_attached.to_string()))
            .collect()
    }

    pub fn list_clients(&self, format: &str) -> String {
        let output = self.execute_tmux_command(&["list-clients", "-F", format]);
        Tmux::stdout_to_string(output)
    }

    /// The session the invoking client is in.
    ///
    /// `display-message` is the only way to ask this: it is client-scoped, so it answers for the
    /// client that ran `tms`. The previous `list-sessions -f '#{session_attached}'` was
    /// server-scoped and returned EVERY session with a client on it — one line per attached
    /// session, not the current one. With a single client that read the same most of the time,
    /// which is why it went unnoticed; with a second client attached anywhere (a person's, or a
    /// control-mode monitor's) it returns several sessions.
    pub fn current_session(&self, format: &str) -> String {
        self.display_message(format)
    }

    pub fn kill_session(&self, session: &str) -> process::Output {
        self.execute_tmux_command(&["kill-session", "-t", session])
    }

    pub fn rename_session(&self, session: &str, new_name: &str) -> process::Output {
        self.execute_tmux_command(&["rename-session", "-t", session, new_name])
    }

    /// Changes the directory new windows of the session are opened in
    pub fn set_session_path(&self, session: &str, path: &str) {
        // `attach-session -c` is the only way to change the path of an existing session. The path is
        // set before tmux tries to attach, which is expected to fail as there is no terminal.
        // With `TMUX` set tmux would refuse to nest sessions before changing the path.
        let _ = process::Command::new("tmux")
            .args(["-L", &self.socket_name])
            .args(["attach-session", "-t", session, "-c", path])
            .env_remove("TMUX")
            .stdin(process::Stdio::null())
            .output();
    }

    pub fn attach_session(&self, session_name: Option<&str>, path: Option<&str>) -> std::io::Error {
        let mut args = vec!["attach-session"];

        if let Some(name) = session_name {
            args.extend(["-t", name]);
        };

        if let Some(path) = path {
            args.extend(["-c", path]);
        }

        self.replace_with_tmux_command(&args)
    }

    pub fn switch_to_session(&self, repo_short_name: &str) {
        if !is_in_tmux_session() {
            self.attach_session(Some(repo_short_name), None);
        } else {
            let result = self.switch_client(repo_short_name);
            if !result.status.success() {
                self.attach_session(Some(repo_short_name), None);
            }
        }
    }

    pub fn session_exists(&self, repo_short_name: &str) -> bool {
        // Get the tmux sessions
        let sessions = self.list_sessions("'#S'");

        // If the session already exists switch to it, else create the new session and then switch
        sessions.lines().any(|line| {
            let mut cleaned_line = line.to_owned();
            // tmux will return the output with extra ' and \n characters
            cleaned_line.retain(|char| char != '\'' && char != '\n');

            cleaned_line == repo_short_name
        })
    }

    pub fn run_session_create_script(
        &self,
        path: &Path,
        session_name: &str,
        config: &Config,
    ) -> Result<()> {
        let command_path = match &config.session_configs {
            Some(sessions) => match sessions.get(session_name) {
                Some(session) => match &session.create_script {
                    Some(create_script) => create_script.to_owned(),
                    None => path.join(".tms-create"),
                },
                None => path.join(".tms-create"),
            },
            None => path.join(".tms-create"),
        };

        self.run_session_script(&command_path, session_name)
    }

    fn run_session_script(&self, command_path: &Path, session_name: &str) -> Result<()> {
        if command_path.exists() {
            self.send_keys(
                &command_path.to_string()?,
                Some(&format!("{}:{{start}}.{{top}}", session_name)),
            );
        }

        Ok(())
    }

    // windows

    pub fn new_window(
        &self,
        name: Option<&str>,
        path: Option<&str>,
        session: Option<&str>,
    ) -> process::Output {
        let mut args = vec!["new-window"];

        if let Some(name) = name {
            args.extend(["-n", name]);
        };

        if let Some(path) = path {
            args.extend(["-c", path]);
        }

        if let Some(session) = session {
            args.extend(["-t", session])
        }

        self.execute_tmux_command(&args)
    }

    pub fn kill_window(&self, window: &str) -> process::Output {
        self.execute_tmux_command(&["kill-window", "-t", window])
    }

    pub fn list_windows(&self, format: &str, session: Option<&str>) -> String {
        let mut args = vec!["list-windows", "-F", format];

        if let Some(session) = session {
            args.extend(["-t", session]);
        }

        let output = self.execute_tmux_command(&args);
        Tmux::stdout_to_string(output)
    }

    pub fn select_window(&self, window: &str) -> process::Output {
        self.execute_tmux_command(&["select-window", "-t", window])
    }

    // panes

    pub fn list_session_panes(&self, format: &str, session: &str) -> String {
        let output = self.execute_tmux_command(&["list-panes", "-s", "-t", session, "-F", format]);
        Tmux::stdout_to_string(output)
    }

    // miscellaneous

    pub fn send_keys(&self, command: &str, pane: Option<&str>) -> process::Output {
        let mut args = vec!["send-keys"];

        if let Some(pane) = pane {
            args.extend(["-t", pane]);
        }

        args.extend([command, "Enter"]);

        self.execute_tmux_command(&args)
    }

    pub fn switch_client(&self, session_name: &str) -> process::Output {
        let output = self.execute_tmux_command(&["switch-client", "-t", session_name]);
        if !output.status.success() {
            self.execute_tmux_command(&["attach-session", "-t", session_name])
        } else {
            output
        }
    }

    pub fn display_message(&self, format: &str) -> String {
        let output = self.execute_tmux_command(&["display-message", "-p", format]);
        Tmux::stdout_to_string(output)
    }

    pub fn refresh_client(&self) -> process::Output {
        self.execute_tmux_command(&["refresh-client", "-S"])
    }

    pub fn capture_pane(&self, target_pane: &str) -> process::Output {
        self.execute_tmux_command(&["capture-pane", "-ep", "-t", target_pane])
    }

    pub fn move_window(&self, source_window: &str, target_window: &str) -> process::Output {
        self.execute_tmux_command(&["move-window", "-s", source_window, "-t", target_window])
    }

    pub fn set_up_tmux_env(&self, repo: &RepoProvider, repo_name: &str) -> Result<()> {
        if repo.is_worktree() {
            return Ok(());
        }
        let worktrees = repo.worktrees().change_context(TmsError::GitError)?;
        let worktrees = worktrees
            .iter()
            // check only for non prunable worktrees
            .filter(|worktree| !worktree.is_prunable())
            .collect::<Vec<_>>();
        let mut windows = Vec::new();
        if worktrees.is_empty() {
            if !repo.is_bare() {
                return Ok(());
            }
            if let Some((name, path)) = repo.add_worktree(repo.path())? {
                windows.push((name, path));
            }
        }

        // Moves the inital window to index 0 so it doesn't clash with tmux configs which use
        // index 1 as the start
        if repo.is_bare() {
            self.move_window(&format!("{repo_name}:^"), &format!("{repo_name}:0"));
        }

        // Puts the main or master branch as the first window
        for tree in worktrees {
            let window_name = tree.name();
            let path = tree.path()?;
            if window_name == "main" || window_name == "master" {
                windows.insert(0, (window_name, path));
            } else {
                windows.push((window_name, path));
            }
        }

        // Creates the windows making sure master/main is first
        for (window_name, path) in windows {
            let path_to_tree = path.to_string()?;

            self.new_window(Some(&window_name), Some(&path_to_tree), Some(repo_name));
        }

        // Kill that first initial window
        if repo.is_bare() {
            self.kill_window(&format!("{repo_name}:^"));
        }
        Ok(())
    }
}

pub(crate) fn is_in_tmux_session() -> bool {
    std::env::var("TERM_PROGRAM").is_ok_and(|program| program == "tmux")
}
