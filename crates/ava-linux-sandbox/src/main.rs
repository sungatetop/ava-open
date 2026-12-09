//! ava Linux 沙箱边车入口。

#[cfg(target_os = "linux")]
mod bwrap;
#[cfg(target_os = "linux")]
mod cli;
#[cfg(target_os = "linux")]
mod landlock;
#[cfg(target_os = "linux")]
mod policy;
#[cfg(target_os = "linux")]
mod seccomp;

#[cfg(target_os = "linux")]
fn main() {
    let cmd = cli::LinuxSandboxCommand::parse();
    match policy::run(cmd) {
        Ok(()) => {}
        Err(err) => {
            eprintln!("ava-linux-sandbox: {err}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    panic!("ava-linux-sandbox is only supported on Linux");
}
