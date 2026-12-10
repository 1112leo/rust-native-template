//! Observe the original resident's actual process exit before replacing files.
//! No PID is signaled or killed: shutdown is requested via the private pipe.
use std::{io, time::Duration};

const EXIT_LIMIT: Duration = Duration::from_secs(20);
const ACK_LIMIT: Duration = Duration::from_secs(10);
const CONTINUE: &[u8] = b"NATIVE CONTINUE 1\n";

fn await_acknowledgement(mut input: impl io::Read + Send + 'static, limit: Duration) -> io::Result<()> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    // The one-shot installer exits on timeout, closing the inherited pipe.
    // A stalled foreground app cannot hold the recovery gate indefinitely.
    std::thread::Builder::new().name("native-app-handoff-ack".into()).spawn(move || {
        let mut line = [0u8; CONTINUE.len()];
        let result = input.read_exact(&mut line).and_then(|()| {
            if line != CONTINUE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid update acknowledgement"));
            }
            Ok(())
        });
        let _ = send.send(result);
    })?;
    receive.recv_timeout(limit).map_err(|error| match error {
        std::sync::mpsc::RecvTimeoutError::Timeout =>
            io::Error::new(io::ErrorKind::TimedOut, "resident acknowledgement timeout"),
        std::sync::mpsc::RecvTimeoutError::Disconnected => io::Error::other("acknowledgement reader stopped"),
    })?
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{ffi::{c_void, OsString}, os::windows::ffi::OsStringExt, path::PathBuf};
    type Handle = *mut c_void;
    const SYNCHRONIZE: u32 = 0x00100000;
    const QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
        fn CloseHandle(handle: Handle) -> i32;
        fn QueryFullProcessImageNameW(handle: Handle, flags: u32, path: *mut u16, length: *mut u32) -> i32;
    }
    pub struct Watch(Handle);
    impl Watch {
        pub fn open(pid: u32) -> io::Result<Self> {
            let handle = unsafe { OpenProcess(SYNCHRONIZE | QUERY_LIMITED_INFORMATION, 0, pid) };
            if handle.is_null() { Err(io::Error::last_os_error()) } else { Ok(Self(handle)) }
        }
        pub fn executable(&self) -> io::Result<PathBuf> {
            let mut path = vec![0u16; 32768];
            let mut len = path.len() as u32;
            if unsafe { QueryFullProcessImageNameW(self.0, 0, path.as_mut_ptr(), &mut len) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(PathBuf::from(OsString::from_wide(&path[..len as usize])))
        }
        pub fn wait(&self, timeout: Duration) -> io::Result<()> {
            let millis = timeout.as_millis().min((u32::MAX - 1) as u128) as u32;
            match unsafe { WaitForSingleObject(self.0, millis) } {
                0 => Ok(()),
                258 => Err(io::Error::new(io::ErrorKind::TimedOut, "resident exit timeout")),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
    impl Drop for Watch {
        fn drop(&mut self) { unsafe { CloseHandle(self.0); } }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::{os::fd::{AsRawFd, FromRawFd, OwnedFd}, ptr};
    pub struct Watch(OwnedFd);
    impl Watch {
        pub fn open(pid: u32) -> io::Result<Self> {
            let fd = unsafe { libc::kqueue() };
            if fd < 0 { return Err(io::Error::last_os_error()); }
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            // Register before requesting shutdown, so even a very fast exit is observed.
            let event = libc::kevent {
                ident: pid as libc::uintptr_t, filter: libc::EVFILT_PROC,
                flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_ONESHOT,
                fflags: libc::NOTE_EXIT, data: 0, udata: ptr::null_mut(),
            };
            if unsafe { libc::kevent(fd.as_raw_fd(), &event, 1, ptr::null_mut(), 0, ptr::null()) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(fd))
        }
        pub fn wait(&self, timeout: Duration) -> io::Result<()> {
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            let time = libc::timespec {
                tv_sec: timeout.as_secs() as libc::time_t,
                tv_nsec: timeout.subsec_nanos() as _,
            };
            let n = unsafe { libc::kevent(self.0.as_raw_fd(), ptr::null(), 0, &mut event, 1, &time) };
            if n < 0 { return Err(io::Error::last_os_error()); }
            if n == 0 { return Err(io::Error::new(io::ErrorKind::TimedOut, "resident exit timeout")); }
            if event.flags & libc::EV_ERROR != 0 || event.fflags & libc::NOTE_EXIT == 0 {
                return Err(io::Error::other("unexpected process event"));
            }
            Ok(())
        }
    }
}

/// Must be created by the trusted updater while its original parent is alive.
/// The supplied PID comes from the original resident's private child launch.
/// Windows holds the process object, not a later PID lookup; macOS additionally
/// verifies the actual parent PID and registers a NOTE_EXIT event before stop.
pub struct ParentExit(platform::Watch);
impl ParentExit {
    pub fn open(pid: u32) -> io::Result<Self> {
        if pid == 0 || pid == std::process::id() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid resident PID"));
        }
        #[cfg(target_os = "macos")]
        if unsafe { libc::getppid() } as u32 != pid {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not the original parent"));
        }
        Ok(Self(platform::Watch::open(pid)?))
    }

    #[cfg(windows)]
    pub(crate) fn verify_executable(&self, expected: &std::path::Path) -> io::Result<()> {
        if self.0.executable()?.canonicalize()? == expected { Ok(()) } else {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "update parent executable does not match"))
        }
    }

    /// Only call while holding the exclusive startup gate, after verification.
    /// The parent must acknowledge before it exits. A broken pipe, invalid
    /// acknowledgement, or exit timeout aborts installation rather than
    /// allowing a close/cancel race to strand a worker.
    pub fn request(self, output: impl io::Write, acknowledgement: impl io::Read + Send + 'static) -> io::Result<()> {
        native_app_lifecycle::stop_ipc::write_stop(output)?;
        await_acknowledgement(acknowledgement, ACK_LIMIT)?;
        self.0.wait(EXIT_LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn stalls_time_out_and_wrong_acknowledgements_fail_closed() {
        struct Blocked(std::sync::mpsc::Receiver<()>);
        impl io::Read for Blocked {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                let _ = self.0.recv();
                Ok(0)
            }
        }
        let (release, receiver) = std::sync::mpsc::channel();
        let error = await_acknowledgement(Blocked(receiver), Duration::from_millis(20)).unwrap_err();
        drop(release);
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let error = await_acknowledgement(&b"NATIVE DECLINED 1\n"[..], ACK_LIMIT).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    #[ignore = "subprocess fixture"]
    fn exit_fixture() {
        native_app_lifecycle::stop_ipc::read_stop(io::stdin().lock()).unwrap();
    }

    #[test]
    fn request_waits_for_real_exit() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "parent_ipc::tests::exit_fixture"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let watch = platform::Watch::open(child.id()).unwrap();
        assert_eq!(watch.wait(Duration::from_millis(20)).unwrap_err().kind(), io::ErrorKind::TimedOut);
        let result = ParentExit(watch).request(child.stdin.take().unwrap(), &b"NATIVE CONTINUE 1\n"[..]);
        if result.is_err() { let _ = child.kill(); }
        let status = child.wait().unwrap();
        result.unwrap();
        assert!(status.success());
    }
}
