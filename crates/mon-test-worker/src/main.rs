//! The fake worker executable. See the library for the steps it runs.

fn main() {
    let executable = std::env::current_exe().expect("the worker has a path");
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().map(String::as_str) == Some(mon_test_worker::WARM_UP) {
        return;
    }
    std::process::exit(mon_test_worker::run(&executable, &arguments));
}
