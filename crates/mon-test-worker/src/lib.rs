//! Fake worker executables for tests, the same on every operating system.
//!
//! A test calls [`install`] to copy the built `mon-test-worker` executable under
//! the name the product launches (`llama-completion`, `fake-worker`, ...). The
//! copy reads the steps stored next to it and runs them, so a test needs no shell
//! or Python script. The executable is a separate target of this package, built by
//! `cargo build -p mon-test-worker --locked` (see docs/guides/testing.md).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One thing the fake worker does. The steps run in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Append the arguments to a file, one argument per line.
    RecordArgs { path: PathBuf },
    /// Write the process id to a file.
    WritePid { path: PathBuf },
    /// Write the text to standard output.
    Stdout { text: String },
    /// Write the text to standard error.
    Stderr { text: String },
    /// Write every environment variable to standard output as `NAME=value` lines.
    PrintEnvironment,
    /// Exit with the code unless the working directory is `path`.
    RequireCwd { path: PathBuf, code: i32 },
    /// Exit with the code unless standard input is closed or empty.
    RequireEmptyStdin { code: i32 },
    /// Copy standard input to standard output until it ends.
    CopyStdin,
    /// Wait for the milliseconds.
    SleepMs { millis: u64 },
    /// Exit with the code when the file exists.
    ExitIfExists { path: PathBuf, code: i32 },
    /// Exit with the code.
    Exit { code: i32 },
    /// Never return. A test ends the process with `Child::kill`.
    Hang,
}

/// The file name next to an installed worker that holds its steps.
pub const STEPS_SUFFIX: &str = ".steps.json";

const BUILD_COMMAND: &str = "cargo build -p mon-test-worker --locked";

/// The executable that `cargo build -p mon-test-worker` produced. Cargo places it in the
/// profile directory (`target/<profile>`), above the directory of the running test
/// executable. The directories between differ between Cargo layouts (`deps` or
/// `build/<package>/<hash>/out`), so every directory above is tried.
pub fn built_worker() -> PathBuf {
    let test = std::env::current_exe().expect("the test executable has a path");
    let name = format!("mon-test-worker{}", std::env::consts::EXE_SUFFIX);
    for directory in test.ancestors().skip(1).take(8) {
        let candidate = directory.join(&name);
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("mon-test-worker is not built; run `{BUILD_COMMAND}` and run the tests again");
}

/// The path of the steps file of the worker at `executable`.
pub fn steps_path(executable: &Path) -> PathBuf {
    let mut name = executable.as_os_str().to_os_string();
    name.push(STEPS_SUFFIX);
    PathBuf::from(name)
}

/// Copy the fake worker to `directory/name` (with the platform's executable suffix) and
/// store the steps next to it. Returns the installed path.
pub fn install(directory: &Path, name: &str, steps: &[Step]) -> PathBuf {
    let destination = directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(built_worker(), &destination).expect("copy the fake worker");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o700))
            .expect("make the fake worker executable");
    }
    std::fs::write(
        steps_path(&destination),
        serde_json::to_vec(steps).expect("serialize the steps"),
    )
    .expect("write the steps");
    destination
}

/// Run the steps of the worker at `executable` with the given arguments. Called by the
/// binary; returns the exit code when a step ends the process.
pub fn run(executable: &Path, arguments: &[String]) -> i32 {
    use std::io::{Read, Write};
    let steps: Vec<Step> = match std::fs::read(steps_path(executable))
        .map_err(|error| error.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|error| error.to_string()))
    {
        Ok(steps) => steps,
        Err(error) => {
            eprintln!(
                "mon-test-worker: no steps next to {}: {error}",
                executable.display()
            );
            return 99;
        }
    };
    for step in steps {
        match step {
            Step::RecordArgs { path } => {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .expect("open the argument record");
                for argument in arguments {
                    writeln!(file, "{argument}").expect("record an argument");
                }
            }
            Step::WritePid { path } => {
                std::fs::write(path, std::process::id().to_string()).expect("write the pid")
            }
            Step::Stdout { text } => {
                let mut out = std::io::stdout();
                out.write_all(text.as_bytes())
                    .expect("write standard output");
                out.flush().expect("flush standard output");
            }
            Step::Stderr { text } => {
                let mut err = std::io::stderr();
                err.write_all(text.as_bytes())
                    .expect("write standard error");
                err.flush().expect("flush standard error");
            }
            Step::PrintEnvironment => {
                let mut out = std::io::stdout();
                for (name, value) in std::env::vars_os() {
                    let mut line = name;
                    line.push("=");
                    line.push(value);
                    line.push(
                        "
",
                    );
                    out.write_all(line.to_string_lossy().as_bytes())
                        .expect("write standard output");
                }
                out.flush().expect("flush standard output");
            }
            Step::RequireCwd { path, code } => {
                let here = std::env::current_dir().and_then(std::fs::canonicalize);
                if here.ok() != std::fs::canonicalize(path).ok() {
                    return code;
                }
            }
            Step::RequireEmptyStdin { code } => {
                let mut byte = [0u8; 1];
                if std::io::stdin().read(&mut byte).is_ok_and(|read| read > 0) {
                    return code;
                }
            }
            Step::CopyStdin => {
                std::io::copy(&mut std::io::stdin(), &mut std::io::stdout())
                    .expect("copy standard input");
            }
            Step::SleepMs { millis } => {
                std::thread::sleep(std::time::Duration::from_millis(millis))
            }
            Step::ExitIfExists { path, code } => {
                if path.exists() {
                    return code;
                }
            }
            Step::Exit { code } => return code,
            Step::Hang => loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            },
        }
    }
    0
}

#[cfg(test)]
mod tests;
