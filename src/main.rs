#![cfg_attr(not(test), windows_subsystem = "windows")]
#![deny(unsafe_code)]

mod cli;
mod gui;
mod json;
mod logo;
mod planner;
mod probe;
mod queue;
mod runner;
mod win_proc;

#[cfg(windows)]
#[allow(unsafe_code)]
fn attach_parent_console_if_cli() {
    if std::env::args_os().len() > 1 {
        unsafe extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
        }
        const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
        // Safety: standard Win32 call attaching to parent terminal when CLI arguments are passed.
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    #[cfg(windows)]
    attach_parent_console_if_cli();

    let code = cli::run();
    if code != 0 {
        std::process::exit(code);
    }
}
