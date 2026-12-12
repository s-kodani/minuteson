//! Fake worker executables for tests, the same on every operating system.
//!
//! A test calls [`install`] to copy the built `mon-test-worker` executable, unchanged,
//! under the name the product launches (`llama-completion`, `fake-worker`, ...). The copy
//! reads the steps from the file next to it ([`steps_path`]) and runs them, so a test
//! needs no shell or Python script. The executable is a separate target of this package, built by
//! `cargo build -p mon-test-worker --locked` (see docs/guides/testing.md).
//!
//! Paths and texts in the steps may contain placeholders:
//! - `{worker_file}` and `{unit_dir}`, which [`Step::WorkerFile`] sets from the arguments
//!   the product passed, as a real worker finds where to write from its absolute input path;
//! - `{arg:OPTION}` (`{json_arg:OPTION}` escaped for a JSON string), the argument after
//!   `OPTION`, or with `OPTION` ending in `=` the rest of the argument `OPTION...`;
//! - `{span_us:FIRST,END}`, the microseconds between the 16 kHz frames after the options
//!   `FIRST` and `END`, and `{request_span_us:FIRST,END}`, the same for the `args` of the JSON
//!   request;
//! - `{request:FIELD}` and `{request_arg:OPTION}`, a field of the JSON request that
//!   [`Step::ReadRequest`] or [`Step::JsonLines`] read, and the value after `OPTION` in its
//!   `args` (`{json_request_arg:OPTION}` escaped for a JSON string);
//! - `{exe_dir}`, the folder of the running fake (a resident runtime finds its data root
//!   above it);
//! - `{pid}`, `{json_cwd}` (the working directory escaped for a JSON string) and
//!   `{written_bytes}` (the size of the last [`Step::WriteFile`]).
//!
//! [`Step::Reply`] writes one JSON line; a string in it that is exactly `{request:FIELD}`,
//! `{request:FIELD+1}`, `{written_bytes}` or `{written_bytes+1}` becomes that JSON value.

mod minutes;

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
    /// Run `then` when the condition holds, else `otherwise`.
    If {
        condition: Condition,
        then: Vec<Step>,
        #[serde(default)]
        otherwise: Vec<Step>,
    },
    /// Read one JSON request line from standard input. Exit with the code when input ends.
    ReadRequest { code: i32 },
    /// Answer JSON request lines from standard input until it ends. Each request runs the
    /// steps of the first rule for its `op` (`"*"` matches any).
    JsonLines { rules: Vec<Rule> },
    /// Write one JSON line to standard output (see the placeholders above).
    Reply { json: serde_json::Value },
    /// Exit with the code unless the request's field equals `value`.
    RequireRequest {
        field: String,
        value: serde_json::Value,
        code: i32,
    },
    /// Exit with the code when the request has the field.
    RequireNoRequestField { field: String, code: i32 },
    /// Exit with the code unless the request's field is an absolute path.
    RequireAbsoluteRequestPath { field: String, code: i32 },
    /// Rename the file `from` to `to`, replacing `to`.
    Rename { from: PathBuf, to: PathBuf },
    /// Create a hard link `to` for the file `from`.
    HardLink { from: PathBuf, to: PathBuf },
    /// Read standard input until it ends.
    DrainStdin,
    /// The minutes generation model: read the llama.cpp arguments, check the prompt,
    /// schema and system prompt of the `kind` of test, and print its JSON result.
    MinutesModel { kind: String },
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

/// A test of [`Step::If`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    /// The file exists.
    Exists { path: PathBuf },
    /// The argument is present.
    ArgPresent { arg: String },
    /// The argument after `option` is `value`.
    ArgEquals { option: String, value: String },
    /// An argument contains the text.
    ArgContains { text: String },
    /// The value after `option` in the request's `args` is `value`.
    RequestArgEquals { option: String, value: String },
    /// The condition does not hold.
    Not(Box<Condition>),
    /// Every condition holds.
    All(Vec<Condition>),
}

/// The steps for the JSON requests whose `op` is `op` (`"*"` matches any).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub op: String,
    pub steps: Vec<Step>,
}

/// The extension added to the executable's file name for the file that holds its steps
/// (`llama-completion` -> `llama-completion.steps`). The executable itself is never
/// modified: rewriting a signed arm64 executable and launching it at once can make macOS
/// kill the new process with SIGKILL when many are started in parallel.
const STEPS_EXTENSION: &str = ".steps";

/// The file next to `executable` that holds its steps. A product that copies or renames
/// the executable must copy this file too; tests use [`copy_worker`].
pub fn steps_path(executable: &Path) -> PathBuf {
    let mut name = executable.as_os_str().to_os_string();
    name.push(STEPS_EXTENSION);
    PathBuf::from(name)
}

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

/// Copy the built fake worker, unchanged, to `directory/name` (with the platform's
/// executable suffix) and write the steps next to it. Returns the installed path.
pub fn install(directory: &Path, name: &str, steps: &[Step]) -> PathBuf {
    install_at(
        &directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
        steps,
    )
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

/// The bytes of every fake worker executable. They do not depend on the steps, so a test
/// that records an executable's size and SHA-256 before placing it (a resident runtime,
/// for example) uses these bytes.
pub fn executable_bytes() -> Vec<u8> {
    std::fs::read(built_worker()).expect("read the fake worker")
}

/// Copy the built fake worker, unchanged, to exactly `path`, without adding the
/// executable suffix: the product chose the name. The steps go to [`steps_path`]. Returns
/// the path.
pub fn install_at(path: &Path, steps: &[Step]) -> PathBuf {
    // The steps first, so the executable never starts without them.
    write_steps(path, steps);
    // Never write into a file that exists: a test that installs again over a worker it has
    // already launched (the fixture's, for example) would overwrite the executable in place.
    // macOS keeps the code signature it loaded for that file and kills the next launch with
    // SIGKILL (`load_code_signature: embedded signature doesn't match attached signature`).
    // A new file is a new vnode with a signature of its own.
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("remove the previous file at the fake worker's path: {error}"),
    }
    std::fs::copy(built_worker(), path).expect("copy the fake worker");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .expect("make the fake worker executable");
    }
    warm_up(path);
    path.to_path_buf()
}

/// Copy an installed worker and its steps, as a product copies or renames an executable
/// (a model package, for example) and the copy still runs the same fake.
pub fn copy_worker(from: &Path, to: &Path) {
    copy_steps(from, to);
    std::fs::copy(from, to).expect("copy the fake worker");
}

/// Copy only the steps of the installed worker `from` next to the executable `to`, which
/// a product placed without them (a model package keeps the files its manifest lists).
pub fn copy_steps(from: &Path, to: &Path) {
    std::fs::copy(steps_path(from), steps_path(to)).expect("copy the fake worker's steps");
}

/// Replace the steps of an installed worker, as a test rewrites a fake script in place.
/// Only the steps file changes; the executable stays as it was.
pub fn set_steps(executable: &Path, steps: &[Step]) {
    write_steps(executable, steps);
}

/// The steps of an installed worker, as a test reads a fake script to wrap it.
pub fn steps(executable: &Path) -> Vec<Step> {
    read_steps(executable).expect("read the fake worker's steps")
}

fn write_steps(executable: &Path, steps: &[Step]) {
    let json = serde_json::to_vec(steps).expect("serialize the steps");
    std::fs::write(steps_path(executable), json).expect("write the fake worker's steps");
}

/// The steps in the steps file of the executable at `path`.
fn read_steps(path: &Path) -> Result<Vec<Step>, String> {
    let bytes = std::fs::read(steps_path(path)).map_err(|error| error.to_string())?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

/// The values the placeholders take while the steps run.
#[derive(Default)]
struct Context {
    worker_file: Option<String>,
    unit_dir: Option<String>,
    arguments: Vec<String>,
    request: Option<serde_json::Value>,
    written: Option<usize>,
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
    fn request_text(&self, field: &str) -> String {
        match self.request.as_ref().and_then(|request| request.get(field)) {
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        }
    }
    fn request_arg(&self, option: &str) -> String {
        let args: Vec<String> = self
            .request
            .as_ref()
            .and_then(|request| request.get("args"))
            .and_then(|args| serde_json::from_value(args.clone()).ok())
            .unwrap_or_default();
        argument_after(option, &args).unwrap_or_default().to_owned()
    }
    /// Replace each `{name:VALUE}` placeholder of the given name through `resolve`.
    fn named(value: &str, name: &str, resolve: impl Fn(&str) -> String) -> String {
        let marker = format!("{{{name}:");
        let mut out = String::new();
        let mut rest = value;
        while let Some(start) = rest.find(&marker) {
            let after = &rest[start + marker.len()..];
            let Some(end) = after.find('}') else {
                break;
            };
            out.push_str(&rest[..start]);
            out.push_str(&resolve(&after[..end]));
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        out
    }
    fn text(&self, value: &str) -> String {
        let mut value = self.arguments(value);
        value = Self::named(&value, "request", |field| self.request_text(field));
        value = Self::named(&value, "json_request_arg", |option| {
            let quoted =
                serde_json::to_string(&self.request_arg(option)).expect("quote an argument");
            quoted[1..quoted.len() - 1].to_owned()
        });
        value = Self::named(&value, "request_arg", |option| self.request_arg(option));
        value = Self::named(&value, "span_us", |options| {
            let frame = |option: &str| -> i64 {
                argument_after(option, &self.arguments)
                    .and_then(|frame| frame.parse().ok())
                    .unwrap_or_default()
            };
            let (first, end) = options.split_once(',').unwrap_or((options, ""));
            ((frame(end) - frame(first)) * 1_000_000 / 16_000).to_string()
        });
        value = Self::named(&value, "request_span_us", |options| {
            let frame =
                |option: &str| -> i64 { self.request_arg(option).parse().unwrap_or_default() };
            let (first, end) = options.split_once(',').unwrap_or((options, ""));
            ((frame(end) - frame(first)) * 1_000_000 / 16_000).to_string()
        });
        value = value.replace("{pid}", &std::process::id().to_string());
        if value.contains("{exe_dir}") {
            let exe = std::env::current_exe().unwrap_or_default();
            let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
            value = value.replace("{exe_dir}", &dir.to_string_lossy());
        }
        if value.contains("{json_cwd}") {
            let cwd = std::env::current_dir().unwrap_or_default();
            let quoted = serde_json::to_string(&cwd.to_string_lossy()).expect("quote a path");
            value = value.replace("{json_cwd}", &quoted[1..quoted.len() - 1]);
        }
        if let Some(written) = self.written {
            value = value.replace("{written_bytes}", &written.to_string());
        }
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

impl Context {
    /// Substitute the placeholders in a JSON reply.
    fn reply(&self, value: &serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::String(text) => {
                if let Some(field) = text
                    .strip_prefix("{request:")
                    .and_then(|rest| rest.strip_suffix('}'))
                {
                    let (field, plus_one) = match field.strip_suffix("+1") {
                        Some(field) => (field, true),
                        None => (field, false),
                    };
                    let found = self
                        .request
                        .as_ref()
                        .and_then(|request| request.get(field))
                        .cloned()
                        .unwrap_or(Value::Null);
                    return match (plus_one, found.as_i64()) {
                        (true, Some(number)) => Value::from(number + 1),
                        _ => found,
                    };
                }
                match text.as_str() {
                    "{written_bytes}" => Value::from(self.written.unwrap_or(0)),
                    "{written_bytes+1}" => Value::from(self.written.unwrap_or(0) + 1),
                    _ => Value::String(self.text(text)),
                }
            }
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| self.reply(item)).collect())
            }
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, item)| (key.clone(), self.reply(item)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
    fn holds(&self, condition: &Condition, arguments: &[String]) -> bool {
        match condition {
            Condition::Exists { path } => self.path(path).exists(),
            Condition::ArgPresent { arg } => arguments.iter().any(|argument| argument == arg),
            Condition::ArgContains { text } => arguments
                .iter()
                .any(|argument| argument.contains(text.as_str())),
            Condition::ArgEquals { option, value } => {
                argument_after(option, arguments) == Some(value.as_str())
            }
            Condition::RequestArgEquals { option, value } => self.request_arg(option) == *value,
            Condition::Not(inner) => !self.holds(inner, arguments),
            Condition::All(all) => all.iter().all(|inner| self.holds(inner, arguments)),
        }
    }
}

/// One line of standard input, without its line break; `None` when input ends.
fn read_line() -> Option<String> {
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_owned()),
    }
}

fn argument_after<'a>(option: &str, arguments: &'a [String]) -> Option<&'a str> {
    if option.ends_with('=') {
        return arguments
            .iter()
            .find_map(|argument| argument.strip_prefix(option));
    }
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
                let text = context.text(&text);
                std::fs::write(context.path(&path), &text).expect("write a file");
                context.written = Some(text.len());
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
                    // Standard output is buffered: without the flush, a step that
                    // waits afterwards would withhold the last bytes.
                    let mut out = std::io::stdout();
                    std::io::copy(&mut zeros, &mut out).and_then(|n| out.flush().map(|()| n))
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
            Step::If {
                condition,
                then,
                otherwise,
            } => {
                let steps = if context.holds(&condition, arguments) {
                    then
                } else {
                    otherwise
                };
                if let Some(code) = run_steps(&steps, arguments, context) {
                    return Some(code);
                }
            }
            Step::ReadRequest { code } => {
                let Some(line) = read_line() else {
                    return Some(code);
                };
                context.request = Some(serde_json::from_str(&line).expect("parse a request"));
            }
            Step::JsonLines { rules } => {
                while let Some(line) = read_line() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let request: serde_json::Value =
                        serde_json::from_str(&line).expect("parse a request");
                    let op = request
                        .get("op")
                        .and_then(|op| op.as_str())
                        .unwrap_or_default()
                        .to_owned();
                    context.request = Some(request);
                    if let Some(rule) = rules.iter().find(|rule| rule.op == op || rule.op == "*") {
                        if let Some(code) = run_steps(&rule.steps, arguments, context) {
                            return Some(code);
                        }
                    }
                }
            }
            Step::Reply { json } => {
                let mut out = std::io::stdout();
                let line = serde_json::to_string(&context.reply(&json)).expect("serialize a reply");
                // The reader may have stopped; a real worker would end on the broken pipe.
                if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
                    return Some(1);
                }
            }
            Step::RequireRequest { field, value, code } => {
                let found = context
                    .request
                    .as_ref()
                    .and_then(|request| request.get(&field));
                if found != Some(&value) {
                    eprintln!("mon-test-worker: request {field} is {found:?}, not {value}");
                    return Some(code);
                }
            }
            Step::RequireNoRequestField { field, code } => {
                if context
                    .request
                    .as_ref()
                    .is_some_and(|request| request.get(&field).is_some())
                {
                    eprintln!("mon-test-worker: request has {field}");
                    return Some(code);
                }
            }
            Step::RequireAbsoluteRequestPath { field, code } => {
                if !Path::new(&context.request_text(&field)).is_absolute() {
                    eprintln!("mon-test-worker: request {field} is not absolute");
                    return Some(code);
                }
            }
            Step::Rename { from, to } => {
                std::fs::rename(context.path(&from), context.path(&to)).expect("rename a file")
            }
            Step::HardLink { from, to } => {
                std::fs::hard_link(context.path(&from), context.path(&to)).expect("hard link")
            }
            Step::DrainStdin => {
                let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            }
            Step::MinutesModel { kind } => return Some(minutes::run(&kind, arguments)),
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
