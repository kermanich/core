//! Programs that end with the test that started them, also when somebody kills the test and nothing is dropped.
use std::process::Command;

/// Linux ends the program when the thread that started it is gone. So start it from the thread of the test itself.
/// Elsewhere only `Drop` ends it.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn ends_with_us(c: &mut Command) -> &mut Command {
    use std::os::unix::process::CommandExt;
    let parent = std::process::id();
    // SAFETY: between fork and exec only two system calls, and no memory is asked for.
    unsafe {
        c.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // It may have died before the line above.
            if libc::getppid() as u32 != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        })
    }
}
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn ends_with_us(c: &mut Command) -> &mut Command {
    c
}
