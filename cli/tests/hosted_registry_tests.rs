//! Hosted NPMX registry end-to-end test: spawn the real registry
//! server (`examples/registry_server/main.nx`, written in NEXA on
//! `std::web`) under `nexac run`, then drive the real `nexac`
//! binary through publish (token auth, duplicate refusal, force),
//! search, install into a temp project (vendored, transitive
//! dependency rewritten), a hand-written registry dependency
//! resolved through the hosted registry, and finally an offline
//! run from `vendor/` after the server stops. Nothing is mocked.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const TOKEN: &str = "test-registry-token";

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nexa-hosted-registry-{label}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, contents).expect("write file");
}

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

/// Run nexac in `dir` with an isolated cache and no inherited
/// registry configuration; `token` sets `NEXA_REGISTRY_TOKEN`.
fn nexac(dir: &Path, cache: &Path, token: Option<&str>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nexac"));
    command
        .args(args)
        .current_dir(dir)
        .env("NEXA_CACHE_DIR", cache)
        .env_remove("NEXA_INDEX")
        .env_remove("NEXA_REGISTRY")
        .env_remove("NEXA_REGISTRY_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(token) = token {
        command.env("NEXA_REGISTRY_TOKEN", token);
    }
    let output = command.output().expect("run nexac");
    Output {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

struct Server {
    child: Child,
    url: String,
}

impl Server {
    fn start(root: &Path) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe");
        let port = listener.local_addr().expect("probe addr").port();
        drop(listener);
        let data = root.join("registry-data");
        std::fs::create_dir_all(&data).expect("create data dir");
        let main_nx = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../examples/registry_server/main.nx")
            .canonicalize()
            .expect("registry server example exists");
        let log = std::fs::File::create(root.join("server.log")).expect("server log");
        let log_err = log.try_clone().expect("server log clone");
        let child = Command::new(env!("CARGO_BIN_EXE_nexac"))
            .arg("run")
            .arg(&main_nx)
            .arg("--")
            .arg(port.to_string())
            .arg(&data)
            .env("NPMX_REGISTRY_TOKEN", TOKEN)
            .env("NEXA_VM_MAX_INSTRUCTIONS", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err))
            .spawn()
            .expect("spawn registry server");
        let server = Server {
            child,
            url: format!("http://127.0.0.1:{port}"),
        };
        // The VM compiles std::web first; allow generous startup.
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            if Server::healthy(port) {
                return server;
            }
            assert!(
                Instant::now() < deadline,
                "registry server did not become healthy; log:\n{}",
                std::fs::read_to_string(root.join("server.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn healthy(port: u16) -> bool {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        if stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .is_err()
        {
            return false;
        }
        let mut response = String::new();
        stream.read_to_string(&mut response).is_ok() && response.contains("\"status\":\"ok\"")
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn write_package(root: &Path, name: &str, version: &str, dependencies: &str, lib: &str) -> PathBuf {
    let dir = root.join(name);
    write(
        &dir.join("nexa.toml"),
        &format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"1\"\n{dependencies}"
        ),
    );
    write(&dir.join("src/lib.nx"), lib);
    dir
}

#[test]
#[allow(clippy::too_many_lines)] // one linear end-to-end scenario
fn hosted_registry_publish_search_install_run() {
    let root = temp_dir("e2e");
    let cache = root.join("cache");
    let mathlib = write_package(
        &root,
        "mathlib",
        "1.2.0",
        "",
        "module mathlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    return a + b;\n}\n",
    );
    let wrapper = write_package(
        &root,
        "wrapper",
        "1.0.0",
        "\n[dependencies]\nmathlib = \"^1.2\"\n",
        "module wrapper;\n\nuse mathlib::add;\n\npub fn answer() -> i64 {\n    return add(20, 22);\n}\n",
    );
    let app = root.join("app");
    write(
        &app.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n",
    );
    write(
        &app.join("src/main.nx"),
        "module main;\n\nuse wrapper::answer;\n\nfn main() -> i32 {\n    print(answer());\n    return 0;\n}\n",
    );

    let mut server = Server::start(&root);
    let url = server.url.clone();

    // Publish needs the token: none and wrong both fail.
    let out = nexac(
        &root,
        &cache,
        None,
        &[
            "publish",
            "--registry",
            &url,
            mathlib.to_str().expect("utf8"),
        ],
    );
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("NEXA_REGISTRY_TOKEN"), "{}", out.stderr);
    let out = nexac(
        &root,
        &cache,
        Some("wrong-token"),
        &[
            "publish",
            "--registry",
            &url,
            mathlib.to_str().expect("utf8"),
        ],
    );
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("401"), "{}", out.stderr);

    // Publish mathlib + wrapper with the right token.
    for package in [&mathlib, &wrapper] {
        let out = nexac(
            &root,
            &cache,
            Some(TOKEN),
            &[
                "publish",
                "--registry",
                &url,
                package.to_str().expect("utf8"),
            ],
        );
        assert_eq!(out.code, 0, "stderr: {}", out.stderr);
        assert!(out.stdout.contains("published"), "{}", out.stdout);
        assert!(out.stdout.contains("checksum: sha256:"), "{}", out.stdout);
    }
    // Duplicate version is refused; --force replaces it.
    let out = nexac(
        &root,
        &cache,
        Some(TOKEN),
        &[
            "publish",
            "--registry",
            &url,
            mathlib.to_str().expect("utf8"),
        ],
    );
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("409"), "{}", out.stderr);
    let out = nexac(
        &root,
        &cache,
        Some(TOKEN),
        &[
            "publish",
            "--registry",
            &url,
            "--force",
            mathlib.to_str().expect("utf8"),
        ],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("republished"), "{}", out.stdout);

    // Search is public and shows versions + dependencies.
    let out = nexac(&root, &cache, None, &["search", "--registry", &url]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("mathlib"), "{}", out.stdout);
    assert!(out.stdout.contains("1.2.0 (latest)"), "{}", out.stdout);
    assert!(out.stdout.contains("wrapper"), "{}", out.stdout);
    assert!(
        out.stdout.contains("depends on mathlib ^1.2"),
        "{}",
        out.stdout
    );
    let out = nexac(&root, &cache, None, &["search", "nope", "--registry", &url]);
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);

    // Install wrapper: solver pulls mathlib too, both vendored,
    // wrapper's registry dependency rewritten to the sibling path.
    let out = nexac(
        &app,
        &cache,
        None,
        &["install", "wrapper@^1", "--registry", &url],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("installed wrapper 1.0.0"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("installed (dependency) mathlib 1.2.0"),
        "{}",
        out.stdout
    );
    assert!(app.join("vendor/wrapper/src/lib.nx").is_file());
    assert!(app.join("vendor/mathlib/src/lib.nx").is_file());
    let vendored_manifest =
        std::fs::read_to_string(app.join("vendor/wrapper/nexa.toml")).expect("vendored manifest");
    assert!(
        vendored_manifest.contains("mathlib = { path = \"../mathlib\""),
        "{vendored_manifest}"
    );
    let manifest = std::fs::read_to_string(app.join("nexa.toml")).expect("app manifest");
    assert!(
        manifest.contains("wrapper = { path = \"vendor/wrapper\", version = \"^1\" }"),
        "{manifest}"
    );
    assert!(
        manifest.contains(&format!("[registry]\nurl = \"{url}\"")),
        "{manifest}"
    );
    let lock = std::fs::read_to_string(app.join("nexa.lock")).expect("lockfile");
    assert!(lock.contains("name = \"wrapper\""), "{lock}");
    assert!(lock.contains("name = \"mathlib\""), "{lock}");
    assert!(lock.contains("checksum = \"sha256:"), "{lock}");

    // Installing a package that is not listed fails cleanly.
    let out = nexac(
        &app,
        &cache,
        None,
        &["install", "ghost", "--registry", &url],
    );
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("NX0905"), "{}", out.stderr);

    // Hand-written registry dependency + [registry] url resolves
    // through the hosted registry into the cache.
    let app2 = root.join("app2");
    write(
        &app2.join("nexa.toml"),
        &format!(
            "[package]\nname = \"app2\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
             [registry]\nurl = \"{url}\"\n\n[dependencies]\nmathlib = \"^1.2\"\n"
        ),
    );
    write(
        &app2.join("src/main.nx"),
        "module main;\n\nuse mathlib::add;\n\nfn main() -> i32 {\n    print(add(20, 22));\n    return 0;\n}\n",
    );
    let out = nexac(&app2, &cache, None, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "42\n");
    let lock2 = std::fs::read_to_string(app2.join("nexa.lock")).expect("app2 lockfile");
    assert!(
        lock2.contains(&format!("source = \"registry+{url}#mathlib@1.2.0\"")),
        "{lock2}"
    );

    // The vendored app keeps working with the registry down.
    server.stop();
    let out = nexac(&app, &cache, None, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "42\n");
}
