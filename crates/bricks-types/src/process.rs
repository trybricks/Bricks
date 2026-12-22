//! Cross-platform subprocess helpers for GUI and background execution.
//!
//! On Windows, processes built with `#![windows_subsystem = "windows"]` have no
//! console attached. Spawning child CLI tools without `CREATE_NO_WINDOW` forces
//! Windows to allocate a visible console/Terminal window for every spawn, which
//! flashes on screen and steals window focus (triggering focus-refresh loops).

/// Windows process creation flag (`CREATE_NO_WINDOW`) that runs a child without
/// allocating or attaching a console window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows process creation flag (`CREATE_NEW_PROCESS_GROUP`).
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Windows creation flags for detached background jobs: own process group and
/// no console window (`CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`).
pub const DETACHED_NO_WINDOW: u32 = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;

/// Extension trait configuring spawned subprocesses so background commands do
/// not create visible console windows on Windows. No-op on other platforms.
pub trait NoWindowExt {
    /// Suppresses creating a console window on Windows. No-op elsewhere.
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindowExt for std::process::Command {
    #[inline]
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

impl NoWindowExt for tokio::process::Command {
    #[inline]
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

/// Marks every open file descriptor above stderr (`fd >= 3`) as `FD_CLOEXEC`.
///
/// Intended to run inside `std::process::Command::pre_exec` or
/// `tokio::process::Command::pre_exec` so child processes do not inherit stray
/// descriptors from the host process. Descriptors are flagged rather than
/// closed so Rust's internal exec error pipe (which already carries
/// `FD_CLOEXEC`) keeps working until `execve` completes.
///
/// # Safety / async-signal-safety
///
/// Performs only `getrlimit(2)` and `fcntl(2)` with zero heap allocations, no
/// locks, and no panic paths, making it safe to call between `fork` and `exec`.
#[cfg(unix)]
pub fn mark_extra_fds_cloexec() {
    const MAX_FD_SCAN: libc::c_int = 65_536;
    const FALLBACK_FD_SCAN: libc::c_int = 4_096;

    let mut lim = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `lim` is a valid, initialized `libc::rlimit` pointer.
    let limit: libc::c_int =
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } == 0 && lim.rlim_cur > 3 {
            lim.rlim_cur.min(MAX_FD_SCAN as libc::rlim_t) as libc::c_int
        } else {
            FALLBACK_FD_SCAN
        };

    for fd in 3..limit {
        // SAFETY: `fcntl` with `F_GETFD`/`F_SETFD` is async-signal-safe and
        // returns `-1` (`EBADF`) for closed descriptors.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags >= 0 && (flags & libc::FD_CLOEXEC) == 0 {
            let _ = unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_flags_match_win32_constants() {
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
        assert_eq!(CREATE_NEW_PROCESS_GROUP, 0x0000_0200);
        assert_eq!(DETACHED_NO_WINDOW, 0x0800_0200);
    }

    #[test]
    fn no_window_chains_on_std_and_tokio_commands() {
        let mut std_cmd = std::process::Command::new("echo");
        std_cmd.arg("ok").no_window();

        let mut tokio_cmd = tokio::process::Command::new("echo");
        tokio_cmd.arg("ok").no_window();
    }

    #[cfg(unix)]
    #[test]
    fn mark_extra_fds_cloexec_prevents_inheritance_in_child() {
        use std::os::unix::process::CommandExt;

        let mut fds = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read_end = fds[0];
        let write_end = fds[1];

        // Duplicate to a high fd so it does not collide with any fd `sh` opens internally.
        let inherited_fd = unsafe { libc::fcntl(read_end, libc::F_DUPFD, 100) };
        assert!(inherited_fd >= 100);
        unsafe { libc::close(read_end) };

        // Explicitly clear FD_CLOEXEC so the descriptor would normally leak across exec.
        let flags = unsafe { libc::fcntl(inherited_fd, libc::F_GETFD) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(inherited_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
            0
        );

        let payload = b"secret";
        let written = unsafe {
            libc::write(
                write_end,
                payload.as_ptr().cast::<libc::c_void>(),
                payload.len(),
            )
        };
        assert_eq!(written, payload.len() as isize);
        unsafe { libc::close(write_end) };

        // Spawn a child with `mark_extra_fds_cloexec` in `pre_exec`; reading from
        // `inherited_fd` must fail because it was closed on exec.
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", &format!("cat <&{inherited_fd}")])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        // SAFETY: `mark_extra_fds_cloexec` is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                mark_extra_fds_cloexec();
                Ok(())
            });
        }
        let output = cmd.output().expect("spawn child");
        unsafe { libc::close(inherited_fd) };

        assert!(
            !output.status.success(),
            "expected child to fail reading cloexec fd {inherited_fd}, got stdout={:?}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            output.stdout.is_empty(),
            "child leaked pipe contents: {:?}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}
