mod common;

use common::TestServer;
use pretty_assertions::assert_eq;
use std::{fs, process::Command};

/// A server with a search path at `search` and an unrelated session, so that the server is running
fn create_server(clone_repo_switch: &str) -> TestServer {
    let server = TestServer::new();
    let search_path = server.create_dir("search");
    fs::write(
        server.config_file(),
        format!(
            "clone_repo_switch = \"{clone_repo_switch}\"\n\
            [[search_dirs]]\npath = \"{}\"\ndepth = 2\n",
            search_path.display()
        ),
    )
    .unwrap();
    server.new_session("unrelated", &server.root(), "sh");
    server
}

fn create_origin(server: &TestServer) -> String {
    let origin = server.create_dir("origin/foo-bar.nvim");
    let status = Command::new("git")
        .args(["init", "--quiet"])
        .arg(&origin)
        .status()
        .unwrap();
    assert!(status.success());
    origin.to_str().unwrap().to_string()
}

#[test]
fn init_repo_normalizes_session_name() {
    let server = create_server("Never");

    // Switching always fails as there is no client, but the session has to be found
    server
        .tms(&["init-repo", "foo-bar.nvim"])
        .stderr(predicates::str::contains("can't find").count(0));

    assert!(server.root().join("search/foo-bar.nvim/.git").is_dir());
    assert_eq!(server.sessions(), "foo-bar_nvim\nunrelated");
}

#[test]
fn clone_repo_normalizes_session_name() {
    let server = create_server("Never");
    let origin = create_origin(&server);

    server.tms(&["clone-repo", &origin]).success();

    assert!(server.root().join("search/foo-bar.nvim/.git").is_dir());
    assert_eq!(server.sessions(), "foo-bar_nvim\nunrelated");
}

#[test]
fn clone_repo_switches_to_normalized_session_name() {
    let server = create_server("Always");
    let origin = create_origin(&server);

    server
        .tms(&["clone-repo", &origin])
        .stderr(predicates::str::contains("can't find").count(0));

    assert_eq!(server.sessions(), "foo-bar_nvim\nunrelated");
}

#[test]
fn prefixes_parent_directory_when_normalized_name_is_in_use() {
    let server = create_server("Never");
    let origin = create_origin(&server);
    let parent = server.create_dir("my.plugins");
    server.new_session("foo-bar_nvim", &server.root(), "sh");

    server
        .tms(&["clone-repo", &origin, "--path", parent.to_str().unwrap()])
        .success();

    assert_eq!(
        server.sessions(),
        "foo-bar_nvim\nmy_plugins/foo-bar_nvim\nunrelated"
    );
}
