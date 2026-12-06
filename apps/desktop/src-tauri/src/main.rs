#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args_os().len() == 2
        && std::env::args_os()
            .nth(1)
            .is_some_and(|arg| arg == "--internal-adb-worker")
    {
        if let Err(error) = rkdevtool_adb::worker_main() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    rkdevtool_lib::run()
}
