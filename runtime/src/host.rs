//! Host environment and child processes for the VM target
//! (v1.0.0 stdlib completion), backing `std::env` and
//! `std::process` through the `__nexa_env_*` /
//! `__nexa_process_*` intrinsics.
//!
//! The native target implements the same contract in the C
//! runtime (`runtime/native/nexa_runtime.c`). On `wasm32`
//! (browser) there is no host environment or process table:
//! operations fail with clear "not available in the browser"
//! errors, and `os`/`arch` report `wasm`/`wasm32`.
//!
//! Security: child processes are executed directly from an argv
//! array — there is no shell anywhere in this module — so shell
//! metacharacters inside an argument are inert data. A program
//! that wants a shell must ask for one explicitly
//! (`run(&["sh", "-c", script])`) and own that decision.

/// The operating system this program is running on, as a stable
/// lowercase name: `linux`, `macos`, `windows`, `android`, `ios`,
/// `wasm`, or `unknown`.
#[must_use]
pub fn os_name() -> &'static str {
    if cfg!(target_arch = "wasm32") {
        "wasm"
    } else {
        std::env::consts::OS
    }
}

/// The CPU architecture this program is running on: `x86_64`,
/// `aarch64`, `wasm32`, ... (Rust's `std::env::consts::ARCH`
/// spelling; the C runtime reports the same names).
#[must_use]
pub fn arch_name() -> &'static str {
    std::env::consts::ARCH
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::process::{Child, Command, Stdio};

    /// Read an environment variable.
    ///
    /// # Errors
    /// `Err` when the variable is unset or not valid UTF-8; the
    /// message names the variable so logs stay useful.
    pub fn env_get(name: &str) -> Result<String, String> {
        std::env::var(name).map_err(|_| format!("environment variable `{name}` is not set"))
    }

    /// Set an environment variable for this process (and children
    /// spawned afterwards). An empty name or a name containing
    /// `=` is ignored, matching `setenv` failure being silent in
    /// the C runtime.
    pub fn env_set(name: &str, value: &str) {
        if !name.is_empty() && !name.contains('=') {
            std::env::set_var(name, value);
        }
    }

    /// Remove an environment variable from this process.
    pub fn env_remove(name: &str) {
        if !name.is_empty() && !name.contains('=') {
            std::env::remove_var(name);
        }
    }

    /// Current working directory as text.
    ///
    /// # Errors
    /// Returns the OS message when the directory cannot be read
    /// (for example it was deleted under the process).
    pub fn cwd() -> Result<String, String> {
        std::env::current_dir()
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|error| error.to_string())
    }

    /// Change the current working directory.
    ///
    /// # Errors
    /// Returns the OS message when `path` is not an enterable
    /// directory.
    pub fn set_cwd(path: &str) -> Result<(), String> {
        std::env::set_current_dir(path).map_err(|error| error.to_string())
    }

    /// The user's home directory (`$HOME`, or `%USERPROFILE%` on
    /// Windows).
    ///
    /// # Errors
    /// `Err` when neither variable is set.
    pub fn home_dir() -> Result<String, String> {
        for name in ["HOME", "USERPROFILE"] {
            if let Ok(value) = std::env::var(name) {
                if !value.is_empty() {
                    return Ok(value);
                }
            }
        }
        Err("home directory is not known (HOME/USERPROFILE unset)".to_owned())
    }

    /// A spawned child whose output pipes are being drained by
    /// reader threads, so a child that fills a pipe buffer before
    /// `wait` is called cannot deadlock against its parent.
    pub struct ChildProcess {
        child: Child,
        stdout: Option<std::thread::JoinHandle<Vec<u8>>>,
        stderr: Option<std::thread::JoinHandle<Vec<u8>>>,
    }

    fn drain<R: std::io::Read + Send + 'static>(
        pipe: Option<R>,
    ) -> Option<std::thread::JoinHandle<Vec<u8>>> {
        pipe.map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buffer = Vec::new();
                let _ = pipe.read_to_end(&mut buffer);
                buffer
            })
        })
    }

    /// Spawn `argv` directly (no shell), capturing stdout/stderr;
    /// stdin is closed (the child reads EOF).
    ///
    /// # Errors
    /// `Err` for an empty argv or when the program cannot be
    /// started (not found, not executable, ...).
    pub fn spawn(argv: &[String]) -> Result<ChildProcess, String> {
        let Some((program, rest)) = argv.split_first() else {
            return Err("cannot run an empty command (argv is empty)".to_owned());
        };
        let mut child = Command::new(program)
            .args(rest)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot run `{program}`: {error}"))?;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        Ok(ChildProcess {
            child,
            stdout,
            stderr,
        })
    }

    impl ChildProcess {
        /// Wait for exit; returns the intrinsic encoding
        /// `[exit_code, stdout, stderr]` (code as decimal text,
        /// -1 when killed by a signal; output lossy UTF-8).
        ///
        /// # Errors
        /// `Err` only when waiting itself fails at the OS level.
        pub fn wait(mut self) -> Result<Vec<String>, String> {
            let status = self
                .child
                .wait()
                .map_err(|error| format!("cannot wait for child: {error}"))?;
            let stdout = self
                .stdout
                .take()
                .and_then(|handle| handle.join().ok())
                .unwrap_or_default();
            let stderr = self
                .stderr
                .take()
                .and_then(|handle| handle.join().ok())
                .unwrap_or_default();
            Ok(vec![
                status.code().unwrap_or(-1).to_string(),
                String::from_utf8_lossy(&stdout).into_owned(),
                String::from_utf8_lossy(&stderr).into_owned(),
            ])
        }

        /// Kill the child (`SIGKILL` / `TerminateProcess`). The child
        /// must still be waited on to collect its exit code (-1
        /// for a signal death on POSIX, 1 on Windows).
        pub fn kill(&mut self) -> bool {
            self.child.kill().is_ok()
        }
    }

    /// Spawn and wait in one call; same encoding as
    /// [`ChildProcess::wait`].
    ///
    /// # Errors
    /// See [`spawn`].
    pub fn run(argv: &[String]) -> Result<Vec<String>, String> {
        spawn(argv)?.wait()
    }
}

/// Browser stubs: no host environment, no processes.
#[cfg(target_arch = "wasm32")]
mod imp {
    const BROWSER_ENV: &str = "environment is not available in the browser";
    const BROWSER_PROCESS: &str = "processes are not available in the browser";

    /// # Errors
    /// Always fails in the browser.
    pub fn env_get(_name: &str) -> Result<String, String> {
        Err(BROWSER_ENV.to_owned())
    }

    /// No-op in the browser (there is no environment to change);
    /// `env_get` still reports every variable as unset.
    pub fn env_set(_name: &str, _value: &str) {}

    /// No-op in the browser.
    pub fn env_remove(_name: &str) {}

    /// # Errors
    /// Always fails in the browser.
    pub fn cwd() -> Result<String, String> {
        Err(BROWSER_ENV.to_owned())
    }

    /// # Errors
    /// Always fails in the browser.
    pub fn set_cwd(_path: &str) -> Result<(), String> {
        Err(BROWSER_ENV.to_owned())
    }

    /// # Errors
    /// Always fails in the browser.
    pub fn home_dir() -> Result<String, String> {
        Err(BROWSER_ENV.to_owned())
    }

    pub struct ChildProcess {
        _private: (),
    }

    /// # Errors
    /// Always fails in the browser.
    pub fn spawn(_argv: &[String]) -> Result<ChildProcess, String> {
        Err(BROWSER_PROCESS.to_owned())
    }

    impl ChildProcess {
        /// # Errors
        /// Always fails in the browser.
        pub fn wait(self) -> Result<Vec<String>, String> {
            Err(BROWSER_PROCESS.to_owned())
        }

        /// Always false in the browser (no child can exist).
        pub fn kill(&mut self) -> bool {
            false
        }
    }

    /// # Errors
    /// Always fails in the browser.
    pub fn run(_argv: &[String]) -> Result<Vec<String>, String> {
        Err(BROWSER_PROCESS.to_owned())
    }
}

pub use imp::{cwd, env_get, env_remove, env_set, home_dir, run, set_cwd, spawn, ChildProcess};

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn env_round_trip_and_os_arch() {
        // Unique name: tests run in parallel in one process.
        let name = "NEXA_HOST_TEST_VAR_7F3A";
        env_remove(name);
        assert!(env_get(name).is_err());
        env_set(name, "hello");
        assert_eq!(env_get(name).expect("set"), "hello");
        env_remove(name);
        assert!(env_get(name).is_err());
        assert_ne!(os_name(), "");
        assert_ne!(arch_name(), "");
        assert!(cwd().is_ok());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn process_run_captures_and_reports_exit_code() {
        // `echo` exists on every supported host (POSIX coreutils /
        // a Windows shell builtin is NOT an executable, so gate).
        #[cfg(unix)]
        {
            let out = run(&argv(&["echo", "hello; rm -rf /"])).expect("echo runs");
            assert_eq!(out[0], "0");
            // No shell: the metacharacters are literal argument text.
            assert_eq!(out[1], "hello; rm -rf /\n");
            assert_eq!(out[2], "");
            let out = run(&argv(&["false"])).expect("false runs");
            assert_ne!(out[0], "0");
            let mut child = spawn(&argv(&["sleep", "30"])).expect("sleep spawns");
            assert!(child.kill());
            let out = child.wait().expect("wait after kill");
            assert_eq!(out[0], "-1", "killed by signal");
        }
        assert!(run(&argv(&[])).is_err());
        assert!(run(&argv(&["nexa-no-such-program-7f3a"])).is_err());
    }
}
