use std::{
    env::current_dir,
    fs::canonicalize,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

use crate::{
    configs::{
        CloneRepoSwitchConfig, Config, ConfigExport, SearchDirectory, SessionSortOrderConfig,
    },
    dirty_paths::DirtyUtf8Path,
    get_single_selection,
    marks::{marks_command, MarksCommand},
    picker::Preview,
    repos::RepoProvider,
    session::{create_sessions, normalize_session_name, SessionContainer},
    tmux::{is_in_tmux_session, Tmux},
    Result, TmsError,
};
use clap::{Args, Parser, Subcommand};
use clap_complete::{ArgValueCandidates, CompletionCandidate};
use error_stack::ResultExt;
use ratatui::style::Color;

#[derive(Debug, Parser)]
#[command(author, version)]
///Scan for all git folders in specified directories, select one and open it as a new tmux session
pub struct Cli {
    #[command(subcommand)]
    command: Option<CliCommand>,
}

#[derive(Debug, Subcommand)]
pub enum CliCommand {
    #[command(arg_required_else_help = true)]
    /// Configure the defaults for search paths and excluded directories
    Config(Box<ConfigCommand>),
    /// Initialize tmux with the default sessions
    Start,
    /// Display other sessions with a fuzzy finder and a preview window
    Switch,
    /// Display the current session's windows with a fuzzy finder and a preview window
    Windows,
    /// Kill the current tmux session and jump to another
    Kill,
    /// Show running tmux sessions with asterisk on the current session
    Sessions,
    #[command(arg_required_else_help = true)]
    /// Rename the active session and the working directory
    Rename(RenameCommand),
    /// Creates new worktree windows for the selected session
    Refresh(RefreshCommand),
    /// Clone repository and create a new session for it
    CloneRepo(CloneRepoCommand),
    /// Initialize empty repository
    InitRepo(InitRepoCommand),
    /// Bookmark a directory so it is available to select along with the Git repositories
    Bookmark(BookmarkCommand),
    /// Open a session
    OpenSession(OpenSessionCommand),
    /// Manage list of sessions that can be instantly accessed by their index
    Marks(MarksCommand),
}

#[derive(Debug, Args)]
#[clap(args_conflicts_with_subcommands = true)]
pub struct ConfigCommand {
    #[command(flatten)]
    args: ConfigArgs,
    #[command(subcommand)]
    subcommand: Option<ConfigSubCommand>,
}

#[derive(Debug, Subcommand)]
pub enum ConfigSubCommand {
    /// List current config including all default values
    List(ConfigSubCommandArgs),
}

#[derive(Debug, Args)]
pub struct ConfigSubCommandArgs {
    #[arg(short, long)]
    /// List only defaults without user set values
    defaults: bool,
}

#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[arg(short = 'p', long = "paths", value_name = "search paths", num_args = 1..)]
    /// The paths to search through. Shell like expansions such as '~' are supported
    search_paths: Option<Vec<String>>,
    #[arg(short = 's', long = "session", value_name = "default session")]
    /// The default session to switch to (if available) when killing another session
    default_session: Option<String>,
    #[arg(long = "excluded", value_name = "excluded dirs", num_args = 1..)]
    /// As many directory names as desired to not be searched over
    excluded_dirs: Option<Vec<String>>,
    #[arg(long = "remove", value_name = "remove dir", num_args = 1..)]
    /// As many directory names to be removed from exclusion list
    remove_dir: Option<Vec<String>>,
    #[arg(long = "full-path", value_name = "true | false")]
    /// Use the full path when displaying directories
    display_full_path: Option<bool>,
    #[arg(long, value_name = "true | false")]
    /// Also show initialized submodules
    search_submodules: Option<bool>,
    #[arg(long, value_name = "true | false")]
    /// Search submodules for submodules
    recursive_submodules: Option<bool>,
    #[arg(long, value_name = "true | false")]
    ///Only include sessions from search paths in the switcher
    switch_filter_unknown: Option<bool>,
    #[arg(long, short = 'd', value_name = "max depth", num_args = 1..)]
    /// The maximum depth to traverse when searching for repositories in search paths, length
    /// should match the number of search paths if specified (defaults to 10)
    max_depths: Option<Vec<usize>>,
    #[arg(long, value_name = "#rrggbb")]
    /// Background color of the highlighted item in the picker
    picker_highlight_color: Option<Color>,
    #[arg(long, value_name = "#rrggbb")]
    /// Text color of the highlighted item in the picker
    picker_highlight_text_color: Option<Color>,
    #[arg(long, value_name = "#rrggbb")]
    /// Color of the borders between widgets in the picker
    picker_border_color: Option<Color>,
    #[arg(long, value_name = "#rrggbb")]
    /// Color of the item count in the picker
    picker_info_color: Option<Color>,
    #[arg(long, value_name = "#rrggbb")]
    /// Color of the prompt in the picker
    picker_prompt_color: Option<Color>,
    #[arg(long, value_name = "Alphabetical | LastAttached")]
    /// Set the sort order of the sessions in the switch command
    session_sort_order: Option<SessionSortOrderConfig>,
    #[arg(long, value_name = "Always | Never | Foreground", verbatim_doc_comment)]
    /// Whether to automatically switch to the new session after the `clone-repo` command finishes
    /// `Always` will always switch tmux to the new session
    /// `Never` will always create the new session in the background
    /// When set to `Foreground`, the new session will only be opened in the background if the active
    /// tmux session has changed since starting the clone process (for long clone processes on larger repos)
    clone_repo_switch: Option<CloneRepoSwitchConfig>,
    #[arg(long, value_name = "true | false")]
    /// Enable listing of woktrees for bare repositories
    enable_list_worktrees: Option<bool>,
}

#[derive(Debug, Args)]
pub struct RenameCommand {
    /// The new session's name
    name: String,
}

#[derive(Debug, Args)]
pub struct RefreshCommand {
    /// The session's name. If not provided gets current session
    name: Option<String>,
}

#[derive(Debug, Args)]
pub struct CloneRepoCommand {
    /// Git repository to clone
    repository: String,
    #[arg(long)]
    /// Directory to create new repository in, if left empty will pick default
    /// search path or prompt if multiple are configured
    path: Option<String>,
    #[arg(long)]
    /// Name of cloned repository directory, will be picked based on remote url
    /// if left empty
    name: Option<String>,
}

#[derive(Debug, Args)]
pub struct InitRepoCommand {
    /// Name of the repository to initialize
    repository: String,
}

#[derive(Debug, Args)]
pub struct BookmarkCommand {
    #[arg(long, short)]
    /// Delete instead of add a bookmark
    delete: bool,
    /// Path to bookmark, if left empty bookmark the current directory.
    path: Option<String>,
}

#[derive(Debug, Args)]
pub struct OpenSessionCommand {
    #[arg(add = ArgValueCandidates::new(open_session_completion_candidates))]
    /// Name of the session to open.
    session: Box<str>,
}

impl Cli {
    pub fn handle_sub_commands(&self, tmux: &Tmux) -> Result<SubCommandGiven> {
        // Get the configuration from the config file
        let config = Config::new().change_context(TmsError::ConfigError)?;

        match &self.command {
            Some(CliCommand::Start) => {
                start_command(config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            Some(CliCommand::Switch) => {
                switch_command(config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            Some(CliCommand::Windows) => {
                windows_command(&config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }
            // Handle the config subcommand
            Some(CliCommand::Config(args)) => {
                config_command(args, config)?;
                Ok(SubCommandGiven::Yes)
            }

            // The kill subcommand will kill the current session and switch to another one
            Some(CliCommand::Kill) => {
                kill_subcommand(config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            // The sessions subcommand will print the sessions with an asterisk over the current
            // session
            Some(CliCommand::Sessions) => {
                sessions_subcommand(tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            // Rename the active session and the working directory
            // rename
            Some(CliCommand::Rename(args)) => {
                rename_subcommand(args, tmux)?;
                Ok(SubCommandGiven::Yes)
            }
            Some(CliCommand::Refresh(args)) => {
                refresh_command(args, &config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            Some(CliCommand::CloneRepo(args)) => {
                clone_repo_command(args, config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            Some(CliCommand::InitRepo(args)) => {
                init_repo_command(args, config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            Some(CliCommand::Bookmark(args)) => {
                bookmark_command(args, config)?;
                Ok(SubCommandGiven::Yes)
            }

            Some(CliCommand::OpenSession(args)) => {
                open_session_command(args, config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            Some(CliCommand::Marks(args)) => {
                marks_command(args, config, tmux)?;
                Ok(SubCommandGiven::Yes)
            }

            None => Ok(SubCommandGiven::No(config.into())),
        }
    }
}

fn start_command(config: Config, tmux: &Tmux) -> Result<()> {
    if let Some(sessions) = &config.sessions {
        for session in sessions {
            let session_path = session
                .path
                .as_ref()
                .map(shellexpand::full)
                .transpose()
                .change_context(TmsError::IoError)?;

            tmux.new_session(session.name.as_deref(), session_path.as_deref());

            if let Some(windows) = &session.windows {
                for window in windows {
                    let window_path = window
                        .path
                        .as_ref()
                        .map(shellexpand::full)
                        .transpose()
                        .change_context(TmsError::IoError)?;

                    tmux.new_window(window.name.as_deref(), window_path.as_deref(), None);

                    if let Some(window_command) = &window.command {
                        tmux.send_keys(window_command, None);
                    }
                }
                tmux.kill_window(":1");
            }
        }
        tmux.attach_session(None, None);
    } else {
        tmux.tmux();
    }

    Ok(())
}

fn switch_command(config: Config, tmux: &Tmux) -> Result<()> {
    let sessions = tmux
        .list_sessions("'#{?session_attached,,#{session_name}#,#{session_last_attached}}'")
        .replace('\'', "")
        .replace("\n\n", "\n");

    let mut sessions: Vec<(&str, &str)> = sessions
        .trim()
        .split('\n')
        .filter_map(|s| s.split_once(','))
        .collect();

    if let Some(SessionSortOrderConfig::LastAttached) = config.session_sort_order {
        sessions.sort_by(|a, b| b.1.cmp(a.1));
    }

    let mut sessions: Vec<String> = sessions.into_iter().map(|s| s.0.to_string()).collect();
    if let Some(true) = config.switch_filter_unknown {
        let configured = create_sessions(&config)?;

        sessions = sessions
            .into_iter()
            .filter(|session| configured.find_session(session).is_some())
            .collect::<Vec<String>>();
    }

    if let Some(target_session) =
        get_single_selection(&sessions, Some(Preview::SessionPane), &config, tmux)?
    {
        tmux.switch_client(&normalize_session_name(&target_session));
    }

    Ok(())
}

fn windows_command(config: &Config, tmux: &Tmux) -> Result<()> {
    let windows = tmux.list_windows("'#{?window_attached,,#{window_id} #{window_name}}'", None);

    let windows: Vec<String> = windows
        .replace('\'', "")
        .replace("\n\n", "\n")
        .trim()
        .split('\n')
        .map(|s| s.to_string())
        .collect();

    if let Some(target_window) =
        get_single_selection(&windows, Some(Preview::WindowPane), config, tmux)?
    {
        if let Some((windex, _)) = target_window.split_once(' ') {
            tmux.select_window(windex);
        }
    }
    Ok(())
}

fn config_command(cmd: &ConfigCommand, mut config: Config) -> Result<()> {
    match &cmd.subcommand {
        None => {}
        Some(ConfigSubCommand::List(args)) => {
            let config = if args.defaults {
                Config::default()
            } else {
                config
            };
            let config = ConfigExport::from(config);
            let toml_pretty =
                toml::to_string_pretty(&config).change_context(TmsError::ConfigError)?;
            println!("{}", toml_pretty);
            return Ok(());
        }
    };
    let args = &cmd.args;
    let max_depths = args.max_depths.clone().unwrap_or_default();
    config.search_dirs = match &args.search_paths {
        Some(paths) => Some(
            paths
                .iter()
                .zip(max_depths.into_iter().chain(std::iter::repeat(10)))
                .map(|(path, depth)| {
                    let path = if path.ends_with('/') {
                        let mut modified_path = path.clone();
                        modified_path.pop();
                        modified_path
                    } else {
                        path.clone()
                    };
                    shellexpand::full(&path)
                        .map(|val| (val.to_string(), depth))
                        .change_context(TmsError::IoError)
                })
                .collect::<Result<Vec<(String, usize)>>>()?
                .iter()
                .map(|(path, depth)| {
                    canonicalize(path)
                        .map(|val| SearchDirectory::new(val, *depth))
                        .change_context(TmsError::IoError)
                })
                .collect::<Result<Vec<SearchDirectory>>>()?,
        ),
        None => config.search_dirs,
    };

    if let Some(default_session) = args
        .default_session
        .clone()
        .map(|val| normalize_session_name(&val))
    {
        config.default_session = Some(default_session);
    }

    if let Some(display) = args.display_full_path {
        config.display_full_path = Some(display.to_owned());
    }

    if let Some(submodules) = args.search_submodules {
        config.search_submodules = Some(submodules.to_owned());
    }

    if let Some(submodules) = args.recursive_submodules {
        config.recursive_submodules = Some(submodules.to_owned());
    }

    if let Some(switch_filter_unknown) = args.switch_filter_unknown {
        config.switch_filter_unknown = Some(switch_filter_unknown.to_owned());
    }

    if let Some(enable_list_worktrees) = args.enable_list_worktrees {
        config.list_worktrees = Some(enable_list_worktrees.to_owned());
    }

    if let Some(dirs) = &args.excluded_dirs {
        let current_excluded = config.excluded_dirs;
        match current_excluded {
            Some(mut excl_dirs) => {
                excl_dirs.extend(dirs.iter().map(|str| str.to_string()));
                config.excluded_dirs = Some(excl_dirs)
            }
            None => {
                config.excluded_dirs = Some(dirs.iter().map(|str| str.to_string()).collect());
            }
        }
    }
    if let Some(dirs) = &args.remove_dir {
        let current_excluded = config.excluded_dirs;
        match current_excluded {
            Some(mut excl_dirs) => {
                dirs.iter().for_each(|dir| excl_dirs.retain(|x| x != dir));
                config.excluded_dirs = Some(excl_dirs);
            }
            None => todo!(),
        }
    }

    if let Some(color) = &args.picker_highlight_color {
        let mut picker_colors = config.picker_colors.unwrap_or_default();
        picker_colors.highlight_color = Some(*color);
        config.picker_colors = Some(picker_colors);
    }
    if let Some(color) = &args.picker_highlight_text_color {
        let mut picker_colors = config.picker_colors.unwrap_or_default();
        picker_colors.highlight_text_color = Some(*color);
        config.picker_colors = Some(picker_colors);
    }
    if let Some(color) = &args.picker_border_color {
        let mut picker_colors = config.picker_colors.unwrap_or_default();
        picker_colors.border_color = Some(*color);
        config.picker_colors = Some(picker_colors);
    }
    if let Some(color) = &args.picker_info_color {
        let mut picker_colors = config.picker_colors.unwrap_or_default();
        picker_colors.info_color = Some(*color);
        config.picker_colors = Some(picker_colors);
    }
    if let Some(color) = &args.picker_prompt_color {
        let mut picker_colors = config.picker_colors.unwrap_or_default();
        picker_colors.prompt_color = Some(*color);
        config.picker_colors = Some(picker_colors);
    }

    if let Some(order) = &args.session_sort_order {
        config.session_sort_order = Some(order.to_owned());
    }

    if let Some(switch) = &args.clone_repo_switch {
        config.clone_repo_switch = Some(switch.to_owned());
    }

    config.save().change_context(TmsError::ConfigError)?;
    println!("Configuration has been stored");
    Ok(())
}

fn kill_subcommand(config: Config, tmux: &Tmux) -> Result<()> {
    let mut current_session = tmux.display_message("'#S'");
    current_session.retain(|x| x != '\'' && x != '\n');

    let sessions = tmux
        .list_sessions("'#{?session_attached,,#{session_name}#,#{session_last_attached}}'")
        .replace('\'', "")
        .replace("\n\n", "\n");

    let mut sessions: Vec<(&str, &str)> = sessions
        .trim()
        .split('\n')
        .filter_map(|s| s.split_once(','))
        .collect();

    if let Some(SessionSortOrderConfig::LastAttached) = config.session_sort_order {
        sessions.sort_by(|a, b| b.1.cmp(a.1));
    }

    let to_session = if config.default_session.is_some()
        && sessions
            .iter()
            .any(|session| session.0 == config.default_session.as_deref().unwrap())
        && current_session != config.default_session.as_deref().unwrap()
    {
        config.default_session.as_deref()
    } else {
        sessions.first().map(|s| s.0)
    };
    if let Some(to_session) = to_session {
        tmux.switch_client(to_session);
    }
    tmux.kill_session(&current_session);

    Ok(())
}

fn sessions_subcommand(tmux: &Tmux) -> Result<()> {
    let mut current_session = tmux.display_message("'#S'");
    current_session.retain(|x| x != '\'' && x != '\n');
    let current_session_star = format!("{current_session}*");

    let sessions = tmux
        .list_sessions("#S")
        .split('\n')
        .map(String::from)
        .collect::<Vec<String>>();

    let mut new_string = String::new();

    for session in &sessions {
        if session == &current_session {
            new_string.push_str(&current_session_star);
        } else {
            new_string.push_str(session);
        }
        new_string.push(' ')
    }
    println!("{new_string}");
    std::thread::sleep(std::time::Duration::from_millis(100));
    tmux.refresh_client();

    Ok(())
}

fn rename_subcommand(args: &RenameCommand, tmux: &Tmux) -> Result<()> {
    let new_session_name = normalize_session_name(&args.name);

    // The id stays valid when the session is renamed
    let session_id = tmux.display_message("#{session_id}").trim().to_string();
    let current_session = tmux.display_message("#{session_name}").trim().to_string();
    let session_path = tmux.display_message("#{session_path}");
    let session_path = Path::new(session_path.trim_end_matches('\n'));

    if tmux.session_exists(&new_session_name) {
        return Err(TmsError::RenameError)
            .attach_printable(format!("Session {new_session_name} already exists"));
    }

    // Has to be collected before the move, while the panes still report their old paths
    let panes = tmux.list_session_panes(
        "#{pane_id},#{pane_current_command},#{pane_current_path}",
        &session_id,
    );

    let moved = if is_session_directory(session_path, &current_session) {
        Some(rename_directory(session_path, &args.name)?)
    } else {
        eprintln!(
            "Only renaming the session, its directory {} is not named after it",
            session_path.display()
        );
        None
    };

    let output = tmux.rename_session(&session_id, &new_session_name);
    if !output.status.success() {
        if let Some((old_path, new_path)) = &moved {
            std::fs::rename(new_path, old_path)
                .change_context(TmsError::RenameError)
                .attach_printable("Could not move the directory back to its old name")?;
        }
        return Err(TmsError::RenameError)
            .attach_printable(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }

    if let Some((old_path, new_path)) = &moved {
        tmux.set_session_path(&session_id, &new_path.to_string()?);

        for pane in panes.lines() {
            let mut details = pane.splitn(3, ',');
            let (Some(pane_id), Some(command), Some(cwd)) =
                (details.next(), details.next(), details.next())
            else {
                continue;
            };
            let Ok(relative_path) = Path::new(cwd).strip_prefix(old_path) else {
                continue;
            };
            if accepts_shell_input(pane_id, command) {
                // Collecting the components avoids a trailing slash for an empty relative path
                let new_cwd: PathBuf = new_path.join(relative_path).components().collect();
                let new_cwd = new_cwd.to_string()?.replace('\'', r"'\''");
                tmux.send_keys(&format!("cd '{new_cwd}'"), Some(pane_id));
            }
        }
    }

    if !is_in_tmux_session() {
        tmux.attach_session(Some(&session_id), None);
    }

    Ok(())
}

/// Whether the directory is named after the session. Sessions can be started anywhere, e.g. in the
/// home directory, and unrelated directories must not be renamed along with them.
fn is_session_directory(path: &Path, session_name: &str) -> bool {
    // Sessions with otherwise identical names are prefixed with their parent directories
    let name = session_name.rsplit('/').next().unwrap_or(session_name);
    path.file_name()
        .and_then(|dir| dir.to_str())
        .is_some_and(|dir| normalize_session_name(dir) == normalize_session_name(name))
}

/// Renames the directory within its parent and returns the old and new paths
fn rename_directory(path: &Path, new_name: &str) -> Result<(PathBuf, PathBuf)> {
    let mut components = Path::new(new_name).components();
    if !matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(name)), None) if name == new_name
    ) {
        return Err(TmsError::RenameError)
            .attach_printable(format!("{new_name:?} is not a valid directory name"));
    }

    let (Some(parent), Some(old_name)) = (path.parent(), path.file_name()) else {
        return Err(TmsError::RenameError)
            .attach_printable(format!("Can not rename {}", path.display()));
    };
    // Panes report their paths with symlinks resolved
    let parent = canonicalize(parent)
        .change_context(TmsError::RenameError)
        .attach_printable_lazy(|| format!("Could not access {}", parent.display()))?;
    let old_path = parent.join(old_name);
    let new_path = parent.join(new_name);

    if new_path.symlink_metadata().is_ok() {
        return Err(TmsError::RenameError)
            .attach_printable(format!("{} already exists", new_path.display()));
    }
    std::fs::rename(&old_path, &new_path)
        .change_context(TmsError::RenameError)
        .attach_printable_lazy(|| {
            format!(
                "Could not rename {} to {}",
                old_path.display(),
                new_path.display()
            )
        })?;

    Ok((old_path, new_path))
}

/// Whether keys sent to the pane end up in a shell prompt instead of in some other program
fn accepts_shell_input(pane_id: &str, command: &str) -> bool {
    const SHELLS: &[&str] = &["sh", "ash", "bash", "dash", "fish", "ksh", "mksh", "zsh"];

    // The pane tms was started from is back at the prompt as soon as tms exits
    SHELLS.contains(&command.trim_start_matches('-'))
        || (command == "tms" && std::env::var("TMUX_PANE").is_ok_and(|pane| pane == pane_id))
}

fn refresh_command(args: &RefreshCommand, config: &Config, tmux: &Tmux) -> Result<()> {
    let session_name = args
        .name
        .clone()
        .unwrap_or(tmux.display_message("'#S'"))
        .trim()
        .replace('\'', "");
    // For each window there should be the branch names
    let session_path = tmux
        .display_message("'#{session_path}'")
        .trim()
        .replace('\'', "");

    let existing_window_names: Vec<_> = tmux
        .list_windows("'#{window_name}'", Some(&session_name))
        .lines()
        .map(|line| line.replace('\'', ""))
        .collect();

    if let Ok(repository) = RepoProvider::open(Path::new(&session_path), config) {
        let mut num_worktree_windows = 0;
        if let Ok(worktrees) = repository.worktrees() {
            for worktree in worktrees.iter() {
                let worktree_name = worktree.name();
                if existing_window_names.contains(&worktree_name) {
                    num_worktree_windows += 1;
                    continue;
                }
                if worktree.is_prunable() {
                    // prunable worktrees can have an invalid path so skip that
                    continue;
                }
                num_worktree_windows += 1;
                tmux.new_window(
                    Some(&worktree_name),
                    Some(&worktree.path()?.to_string()?),
                    Some(&session_name),
                );
            }
        }
        //check if a window is needed for non worktree
        if !repository.is_bare() {
            let count_current_windows = tmux
                .list_windows("'#{window_name}'", Some(&session_name))
                .lines()
                .count();
            if count_current_windows <= num_worktree_windows {
                tmux.new_window(None, Some(&session_path), Some(&session_name));
            }
        }
    }

    Ok(())
}

fn pick_search_path(config: &Config, tmux: &Tmux) -> Result<Option<PathBuf>> {
    let search_dirs = config
        .search_dirs
        .as_ref()
        .ok_or(TmsError::ConfigError)
        .attach_printable("No search path configured")?
        .iter()
        .filter(|dir| dir.depth > 0)
        .map(|dir| dir.path.to_string())
        .filter_map(|path| path.ok())
        .collect::<Vec<String>>();

    let path = if search_dirs.len() > 1 {
        get_single_selection(&search_dirs, Some(Preview::Directory), config, tmux)?
    } else {
        let first = search_dirs
            .first()
            .ok_or(TmsError::ConfigError)
            .attach_printable("No search path configured")?;
        Some(first.clone())
    };

    let expanded = path
        .as_ref()
        .map(|path| shellexpand::full(path).change_context(TmsError::IoError))
        .transpose()?
        .map(|path| PathBuf::from(path.as_ref()));
    Ok(expanded)
}

fn clone_repo_command(args: &CloneRepoCommand, config: Config, tmux: &Tmux) -> Result<()> {
    let Some(mut path) = (if let Some(p) = &args.path {
        Some(
            PathBuf::from(p)
                .canonicalize()
                .change_context(TmsError::IoError)?,
        )
    } else {
        pick_search_path(&config, tmux)?
    }) else {
        return Ok(());
    };

    let repo_name = args.name.as_deref().unwrap_or_else(|| {
        let (_, name) = args
            .repository
            .trim_end_matches('/')
            .rsplit_once('/')
            .expect("Repository path contains '/'");
        name.trim_end_matches(".git")
    });
    path.push(repo_name);

    let repo = RepoProvider::open(git_clone(&args.repository, &path)?, &config)?;

    let switch = match config.clone_repo_switch.unwrap_or_default() {
        CloneRepoSwitchConfig::Always => true,
        CloneRepoSwitchConfig::Never => false,
        CloneRepoSwitchConfig::Foreground => {
            std::env::var("TMUX_PANE").map_or(true, |previous_pane| {
                let pane = tmux.display_message("#{pane_id},#{pane_current_command}");
                let mut details = pane.trim_end_matches("\n").splitn(2, ',');

                if let (Some(pane_id), Some(pane_current_command)) =
                    (details.next(), details.next())
                {
                    previous_pane == pane_id && pane_current_command == "tms"
                } else {
                    true
                }
            })
        }
    };

    let session_name = available_session_name(repo_name, &path, tmux)?;
    tmux.new_session(Some(&session_name), Some(&path.display().to_string()));
    tmux.set_up_tmux_env(&repo, &session_name)?;
    if switch {
        tmux.switch_to_session(&session_name);
    } else {
        println!("Session created as {session_name}")
    }

    Ok(())
}

/// The session name for a new repository, prefixed with the parent directory if already in use
fn available_session_name(repo_name: &str, path: &Path, tmux: &Tmux) -> Result<String> {
    let session_name = normalize_session_name(repo_name);
    if !tmux.session_exists(&session_name) {
        return Ok(session_name);
    }

    let parent = path
        .parent()
        .unwrap()
        .file_name()
        .expect("The file name doesn't end in `..`")
        .to_string()?;
    Ok(normalize_session_name(&format!("{parent}/{repo_name}")))
}

fn git_clone<'a>(repo: &str, target: &'a Path) -> Result<&'a Path> {
    std::fs::create_dir_all(target).change_context(TmsError::IoError)?;
    let mut cmd = Command::new("git")
        .current_dir(target.parent().ok_or(TmsError::IoError)?)
        .args(["clone", repo, target.to_str().ok_or(TmsError::NonUtf8Path)?])
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .change_context(TmsError::GitError)?;

    cmd.wait().change_context(TmsError::GitError)?;
    Ok(target)
}

fn init_repo_command(args: &InitRepoCommand, config: Config, tmux: &Tmux) -> Result<()> {
    let Some(mut path) = pick_search_path(&config, tmux)? else {
        return Ok(());
    };
    path.push(&args.repository);

    let repo = gix::init(&path).change_context(TmsError::GitError)?;
    let repo = RepoProvider::Git(Box::new(repo));

    let session_name = available_session_name(&args.repository, &path, tmux)?;
    tmux.new_session(Some(&session_name), Some(&path.display().to_string()));
    tmux.set_up_tmux_env(&repo, &session_name)?;
    tmux.switch_to_session(&session_name);

    Ok(())
}

fn bookmark_command(args: &BookmarkCommand, mut config: Config) -> Result<()> {
    let path = if let Some(path) = &args.path {
        path.to_owned()
    } else {
        current_dir()
            .change_context(TmsError::IoError)?
            .to_string()
            .change_context(TmsError::IoError)?
    };

    if !args.delete {
        config.add_bookmark(path);
    } else {
        config.delete_bookmark(path);
    }

    config.save().change_context(TmsError::ConfigError)?;

    Ok(())
}

fn open_session_command(args: &OpenSessionCommand, config: Config, tmux: &Tmux) -> Result<()> {
    let sessions = create_sessions(&config)?;

    if let Some(session) = sessions.find_session(&args.session) {
        session.switch_to(tmux, &config)?;
        Ok(())
    } else {
        Err(TmsError::SessionNotFound(args.session.to_string()).into())
    }
}

fn open_session_completion_candidates() -> Vec<CompletionCandidate> {
    Config::new()
        .change_context(TmsError::ConfigError)
        .and_then(|config| create_sessions(&config))
        .map(|sessions| {
            sessions
                .list()
                .iter()
                .map(CompletionCandidate::new)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

pub enum SubCommandGiven {
    Yes,
    No(Box<Config>),
}
