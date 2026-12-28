mod common;

use common::TestServer;
use pretty_assertions::assert_eq;
use std::{
    fs,
    thread::sleep,
    time::{Duration, Instant},
};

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

    server.tms(&["rename", "web"]).success();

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

    server.tms(&["rename", "new"]).success();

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

    server.tms(&["rename", "it's two.nvim"]).success();
    assert_eq!(server.sessions(), "it's two_nvim");
    assert!(server.root().join("it's two.nvim").is_dir());

    server.tms(&["rename", "three"]).success();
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

    server.tms(&["rename", "other"]).success();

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

    server.tms(&["rename", "web"]).success();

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
            .tms(&["rename", name])
            .failure()
            .stderr(predicates::str::contains(reason));
        assert!(root.is_dir(), "{name}");
        assert_eq!(server.sessions(), "api", "{name}");
    }
}
