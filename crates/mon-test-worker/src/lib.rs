//! Fake worker executables for tests, the same on every operating system.
//!
//! A test calls [`install`] to copy the built `mon-test-worker` executable under
//! the name the product launches (`llama-completion`, `fake-worker`, ...). The
//! copy reads the steps stored next to it and runs them, so a test needs no shell
//! or Python script. The executable is a separate target of this package, built by
//! `cargo build -p mon-test-worker --locked` (see docs/guides/testing.md).
//!
//! Paths and texts in the steps may contain `{worker_file}` and `{unit_dir}`, which
//! [`Step::WorkerFile`] sets from the arguments the product passed, as a real worker
//! finds where to write from its absolute input path.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One thing the fake worker does. The steps run in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Find the worker's input file: the argument after `option`, or with `option` set to
    /// `"wave"` the first `.wav` argument. It must be absolute, else the worker exits
    /// with code 2. Sets `{worker_file}` and `{unit_dir}` (its directory).
    WorkerFile { option: String },
    /// Append the arguments to a file, one argument per line.
    RecordArgs { path: PathBuf },
    /// Write the process id to a file.
    WritePid { path: PathBuf },
    /// Write the parent's process id to a file (Unix only; the guardian of an owned engine).
    WriteParentPid { path: PathBuf },
    /// Write the text to standard output.
    Stdout { text: String },
    /// Write the text to standard error.
    Stderr { text: String },
    /// Write the text to a file, replacing it.
    WriteFile { path: PathBuf, text: String },
    /// Append the text to a file.
    AppendFile { path: PathBuf, text: String },
    /// Write every environment variable to standard output as `NAME=value` lines.
    PrintEnvironment,
    /// Write every environment variable to a file as `NAME=value` lines.
    WriteEnvironment { path: PathBuf },
    /// Exit with the code unless the working directory is `path`.
    RequireCwd { path: PathBuf, code: i32 },
    /// Exit with the code unless the arguments are exactly `args`.
    RequireArgs { args: Vec<String>, code: i32 },
    /// Exit with the code unless standard input is closed or empty.
    RequireEmptyStdin { code: i32 },
    /// Copy standard input to standard output until it ends.
    CopyStdin,
    /// Write `count` zero bytes to standard output, or to standard error.
    Zeros { count: u64, stderr: bool },
    /// Write the text to standard output forever.
    Flood { text: String },
    /// Wait until the file exists.
    WaitForFile { path: PathBuf },
    /// Wait for the milliseconds.
    SleepMs { millis: u64 },
    /// Exit with the code when the file exists.
    ExitIfExists { path: PathBuf, code: i32 },
    /// Exit with the code unless the file exists.
    ExitUnlessExists { path: PathBuf, code: i32 },
    /// Run the steps when the argument after `option` is `value`.
    IfArg {
        option: String,
        value: String,
        steps: Vec<Step>,
    },
    /// Exit with the code unless the argument after `option` is `value`.
    RequireArg {
        option: String,
        value: String,
        code: i32,
    },
    /// Run the steps `times` times, or forever without `times`.
    Repeat {
        times: Option<u32>,
        steps: Vec<Step>,
    },
    /// Exit with the code.
    Exit { code: i32 },
    /// Never return. A test ends the process with `Child::kill`.
    Hang,
}

/// The marker after the steps that `install` appends to the copied executable. The
/// steps travel with the file, so a product that copies or renames the executable
/// (a model package, for example) still runs the same fake.
const MAGIC: &[u8; 16] = b"MON-TEST-STEPS-1";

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

/// Copy the fake worker to `directory/name` (with the platform's executable suffix) and
/// append the steps to the copy. Returns the installed path.
pub fn install(directory: &Path, name: &str, steps: &[Step]) -> PathBuf {
    let destination = directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    set_steps_from(&built_worker(), &destination, steps);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o700))
            .expect("make the fake worker executable");
    }
    warm_up(&destination);
    destination
}

/// The argument with which the worker exits at once without running its steps.
pub const WARM_UP: &str = "--mon-test-worker-warm-up";

/// Launch the copy once. The first launch of a new executable can wait for the
/// operating system's scan (Windows Defender, for example); a test that measures the
/// product's latency must not count it.
fn warm_up(executable: &Path) {
    let status = std::process::Command::new(executable)
        .arg(WARM_UP)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("launch the fake worker");
    assert!(status.success(), "the fake worker did not start: {status}");
}

/// Replace the steps of an installed worker, as a test rewrites a fake script in place.
pub fn set_steps(executable: &Path, steps: &[Step]) {
    set_steps_from(&built_worker(), executable, steps);
    warm_up(executable);
}

fn set_steps_from(source: &Path, destination: &Path, steps: &[Step]) {
    let mut bytes = std::fs::read(source).expect("read the fake worker");
    let json = serde_json::to_vec(steps).expect("serialize the steps");
    bytes.extend_from_slice(&json);
    bytes.extend_from_slice(&(json.len() as u64).to_le_bytes());
    bytes.extend_from_slice(MAGIC);
    std::fs::write(destination, bytes).expect("write the fake worker");
}

/// The steps appended to the executable at `path`.
fn read_steps(path: &Path) -> Result<Vec<Step>, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let tail = bytes
        .len()
        .checked_sub(MAGIC.len() + 8)
        .filter(|&tail| &bytes[tail + 8..] == MAGIC)
        .ok_or("no steps are appended")?;
    let length = u64::from_le_bytes(bytes[tail..tail + 8].try_into().unwrap()) as usize;
    let start = tail.checked_sub(length).ok_or("the steps are truncated")?;
    serde_json::from_slice(&bytes[start..tail]).map_err(|error| error.to_string())
}

/// The values the placeholders take while the steps run.
#[derive(Default)]
struct Context {
    worker_file: Option<String>,
    unit_dir: Option<String>,
    arguments: Vec<String>,
}

impl Context {
    /// Replace `{arg:OPTION}` with the argument after `OPTION`, and `{json_arg:OPTION}` with
    /// the same argument escaped for a JSON string.
    fn arguments(&self, value: &str) -> String {
        let mut out = String::new();
        let mut rest = value;
        loop {
            // The earliest placeholder; other braces (JSON text) stay as they are.
            let found = [("{arg:", false), ("{json_arg:", true)]
                .into_iter()
                .filter_map(|(marker, json)| rest.find(marker).map(|at| (at, marker, json)))
                .min_by_key(|(at, _, _)| *at);
            let Some((start, marker, json)) = found else {
                break;
            };
            let after = &rest[start + marker.len()..];
            let Some(end) = after.find('}') else {
                break;
            };
            out.push_str(&rest[..start]);
            let value = argument_after(&after[..end], &self.arguments).unwrap_or_default();
            if json {
                let quoted = serde_json::to_string(value).expect("quote an argument");
                out.push_str(&quoted[1..quoted.len() - 1]);
            } else {
                out.push_str(value);
            }
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        out
    }
    fn text(&self, value: &str) -> String {
        let mut value = self.arguments(value);
        if let Some(file) = &self.worker_file {
            value = value.replace("{worker_file}", file);
        }
        if let Some(dir) = &self.unit_dir {
            value = value.replace("{unit_dir}", dir);
        }
        value
    }
    /// A path from a step. `/` becomes the platform separator and `..` removes the previous
    /// component, because Windows resolves neither after the extended-length `\\?\` prefix
    /// that a product may pass.
    fn path(&self, value: &Path) -> PathBuf {
        let text = self
            .text(&value.to_string_lossy())
            .replace('/', std::path::MAIN_SEPARATOR_STR);
        let mut path = PathBuf::new();
        for component in Path::new(&text).components() {
            match component {
                std::path::Component::ParentDir => {
                    path.pop();
                }
                std::path::Component::CurDir => {}
                other => path.push(other),
            }
        }
        path
    }
}

fn argument_after<'a>(option: &str, arguments: &'a [String]) -> Option<&'a str> {
    arguments
        .iter()
        .position(|argument| argument == option)
        .and_then(|index| arguments.get(index + 1))
        .map(String::as_str)
}

fn worker_file(option: &str, arguments: &[String]) -> Option<PathBuf> {
    let found = if option == "wave" {
        arguments.iter().find(|argument| argument.ends_with(".wav"))
    } else {
        arguments
            .iter()
            .position(|argument| argument == option)
            .and_then(|index| arguments.get(index + 1))
    }?;
    let path = PathBuf::from(found);
    path.is_absolute().then_some(path)
}

/// Run the steps of the worker at `executable` with the given arguments. Called by the
/// binary; returns the exit code when a step ends the process.
pub fn run(executable: &Path, arguments: &[String]) -> i32 {
    let steps = match read_steps(executable) {
        Ok(steps) => steps,
        Err(error) => {
            eprintln!(
                "mon-test-worker: no steps in {}: {error}",
                executable.display()
            );
            return 99;
        }
    };
    let mut context = Context {
        arguments: arguments.to_vec(),
        ..Context::default()
    };
    run_steps(&steps, arguments, &mut context).unwrap_or(0)
}

/// Run the steps; `Some(code)` when a step ends the process.
fn run_steps(steps: &[Step], arguments: &[String], context: &mut Context) -> Option<i32> {
    use std::io::{Read, Write};
    let environment = || {
        let mut lines = String::new();
        for (name, value) in std::env::vars_os() {
            lines.push_str(&format!(
                "{}={}\n",
                name.to_string_lossy(),
                value.to_string_lossy()
            ));
        }
        lines
    };
    for step in steps {
        match step.clone() {
            Step::WorkerFile { option } => {
                let Some(file) = worker_file(&option, arguments) else {
                    return Some(2);
                };
                let Some(dir) = file.parent().filter(|dir| dir.parent().is_some()) else {
                    return Some(2);
                };
                context.unit_dir = Some(dir.to_string_lossy().into_owned());
                context.worker_file = Some(file.to_string_lossy().into_owned());
            }
            Step::RecordArgs { path } => {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(context.path(&path))
                    .expect("open the argument record");
                for argument in arguments {
                    writeln!(file, "{argument}").expect("record an argument");
                }
            }
            Step::WritePid { path } => {
                std::fs::write(context.path(&path), std::process::id().to_string())
                    .expect("write the pid")
            }
            Step::WriteParentPid { path } => {
                #[cfg(unix)]
                std::fs::write(
                    context.path(&path),
                    std::os::unix::process::parent_id().to_string(),
                )
                .expect("write the parent pid");
                #[cfg(not(unix))]
                panic!(
                    "the parent process id {} is used on Unix only",
                    path.display()
                );
            }
            Step::Stdout { text } => {
                let mut out = std::io::stdout();
                out.write_all(context.text(&text).as_bytes())
                    .expect("write standard output");
                out.flush().expect("flush standard output");
            }
            Step::Stderr { text } => {
                let mut err = std::io::stderr();
                err.write_all(context.text(&text).as_bytes())
                    .expect("write standard error");
                err.flush().expect("flush standard error");
            }
            Step::WriteFile { path, text } => {
                std::fs::write(context.path(&path), context.text(&text)).expect("write a file")
            }
            Step::AppendFile { path, text } => {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(context.path(&path))
                    .and_then(|mut file| file.write_all(context.text(&text).as_bytes()))
                    .expect("append to a file");
            }
            Step::PrintEnvironment => {
                let mut out = std::io::stdout();
                out.write_all(environment().as_bytes())
                    .expect("write standard output");
                out.flush().expect("flush standard output");
            }
            Step::WriteEnvironment { path } => {
                std::fs::write(context.path(&path), environment()).expect("write the environment")
            }
            Step::RequireCwd { path, code } => {
                let here = std::env::current_dir().and_then(std::fs::canonicalize);
                if here.ok() != std::fs::canonicalize(context.path(&path)).ok() {
                    return Some(code);
                }
            }
            Step::RequireArgs { args, code } => {
                if arguments != args.as_slice() {
                    return Some(code);
                }
            }
            Step::RequireEmptyStdin { code } => {
                let mut byte = [0u8; 1];
                if std::io::stdin().read(&mut byte).is_ok_and(|read| read > 0) {
                    return Some(code);
                }
            }
            Step::CopyStdin => {
                std::io::copy(&mut std::io::stdin(), &mut std::io::stdout())
                    .expect("copy standard input");
            }
            Step::Zeros { count, stderr } => {
                let mut zeros = std::io::repeat(0).take(count);
                // A reader may close the stream after its limit; that ends this step.
                let _ = if stderr {
                    std::io::copy(&mut zeros, &mut std::io::stderr())
                } else {
                    std::io::copy(&mut zeros, &mut std::io::stdout())
                };
            }
            Step::Flood { text } => {
                let text = context.text(&text);
                let mut out = std::io::stdout();
                while out.write_all(text.as_bytes()).is_ok() {}
                return Some(1);
            }
            Step::WaitForFile { path } => {
                let path = context.path(&path);
                while !path.exists() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            Step::SleepMs { millis } => {
                std::thread::sleep(std::time::Duration::from_millis(millis))
            }
            Step::ExitIfExists { path, code } => {
                if context.path(&path).exists() {
                    return Some(code);
                }
            }
            Step::ExitUnlessExists { path, code } => {
                if !context.path(&path).exists() {
                    return Some(code);
                }
            }
            Step::IfArg {
                option,
                value,
                steps,
            } => {
                if argument_after(&option, arguments) == Some(value.as_str()) {
                    if let Some(code) = run_steps(&steps, arguments, context) {
                        return Some(code);
                    }
                }
            }
            Step::RequireArg {
                option,
                value,
                code,
            } => {
                if argument_after(&option, arguments) != Some(value.as_str()) {
                    return Some(code);
                }
            }
            Step::Repeat { times, steps } => {
                let mut done = 0;
                while times.is_none_or(|times| done < times) {
                    if let Some(code) = run_steps(&steps, arguments, context) {
                        return Some(code);
                    }
                    done += 1;
                }
            }
            Step::Exit { code } => return Some(code),
            Step::Hang => loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            },
        }
    }
    None
}

#[cfg(test)]
mod tests;
