//! Packaged companion lifecycle and auth checks using the real `3yiddish` binary.
use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};
use three_yiddish_client::companion::{Companion, SESSION_ENV};

#[tokio::test]
async fn staged_companion_serves_authenticated_status_and_exits_on_eof() {
    let root = std::env::temp_dir().join(format!("3y-companion-{}", uuid::Uuid::new_v4()));
    let bin_dir = root.join("bin");
    let home = root.join("home");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&home).unwrap();

    let staged = bin_dir.join(format!("3yiddish-cli{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_3yiddish"), &staged).unwrap();

    // Reject relative path, missing path, and self-executable.
    assert!(Companion::new(PathBuf::from("3yiddish-cli"), None).is_err());
    assert!(Companion::new(bin_dir.join("missing"), None).is_err());
    assert!(Companion::new(std::env::current_exe().unwrap(), None).is_err());

    let helper = Companion::new(staged.clone(), Some(home.clone())).unwrap();
    let version = helper.command().arg("--version").output().unwrap();
    assert!(version.status.success());
    let ver_str = String::from_utf8(version.stdout).unwrap();
    assert!(
        ver_str.contains(env!("CARGO_PKG_VERSION")),
        "unexpected version: {ver_str}"
    );
    let model_status = helper.command().args(["model", "status"]).output().unwrap();
    assert!(model_status.status.success());

    // Managed companion starts on a private loopback port and answers authenticated status.
    let managed = helper.start().unwrap();
    let status = managed.service.status().await.unwrap();
    assert_eq!(status["name"], "3Yiddish");
    assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
    drop(managed);

    // Direct `serve --managed` rejects missing/wrong bearer token and exits when stdin closes.
    let token = "synthetic-managed-session-token-0123456789abcdef";
    let mut child = Command::new(&staged)
        .args(["serve", "--managed"])
        .current_dir(&home)
        .env("HOME", &home)
        .env("THREE_YIDDISH_HOME", &home)
        .env(SESSION_ENV, token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port: u16 = line
        .trim()
        .strip_prefix("3YIDDISH_READY ")
        .expect("missing 3YIDDISH_READY")
        .parse()
        .unwrap();
    let url = format!("http://127.0.0.1:{port}/v1/status");
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    assert_eq!(http.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(
        http.get(&url)
            .bearer_auth("wrong-token")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let ok = http.get(&url).bearer_auth(token).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    let body: serde_json::Value = ok.json().await.unwrap();
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));

    drop(child.stdin.take());
    let exited = tokio::task::spawn_blocking(move || {
        for _ in 0..100 {
            if let Ok(Some(st)) = child.try_wait() {
                return Some(st);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
        None
    })
    .await
    .unwrap();
    assert!(exited.is_some(), "managed companion did not exit on EOF");
    let _ = fs::remove_dir_all(root);
}
