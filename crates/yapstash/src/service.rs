use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd},
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixListener, UnixStream},
        unix::process::CommandExt,
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const IDLE: Duration = Duration::from_secs(60);

fn address() -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(format!("yapstash-scheduler-v1-{}", unsafe {
        libc::geteuid()
    }))
}

fn same_user(stream: &UnixStream) -> bool {
    let mut peer = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            peer.as_mut_ptr().cast(),
            &mut len,
        ) == 0
            && len as usize == size_of::<libc::ucred>()
            && peer.assume_init().uid == libc::geteuid()
    }
}

mod capacity;
use capacity::Capacity;

// A launcher may have passed extra copies of its output pipes. Mark them close-on-exec
// so the scheduler keeps only its listener on stdin and the two null streams.
fn isolate_scheduler(command: &mut Command) -> io::Result<()> {
    let limit = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    if limit < 0 {
        return Err(io::Error::last_os_error());
    }
    let limit = i32::try_from(limit).unwrap_or(i32::MAX);
    // Only async-signal-safe operations are allowed between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) == 0
            {
                return Ok(());
            }
            // Older kernels and some sandboxes lack close_range or its CLOEXEC flag.
            for fd in 3..limit {
                if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() != Some(libc::EBADF) {
                        return Err(err);
                    }
                }
            }
            Ok(())
        });
    }
    Ok(())
}

pub struct Budget {
    pub threads: usize,
    _scheduler_connection: UnixStream,
}

impl Budget {
    pub fn acquire() -> io::Result<Self> {
        let addr = address()?;
        for _ in 0..4 {
            let mut stream = match UnixStream::connect_addr(&addr) {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                    // Bind before spawning. The kernel elects one starter and queues racing clients.
                    let listener = match UnixListener::bind_addr(&addr) {
                        Ok(l) => l,
                        Err(e) if e.kind() == io::ErrorKind::AddrInUse => continue,
                        Err(e) => return Err(e),
                    };
                    let mut scheduler = Command::new("/proc/self/exe");
                    isolate_scheduler(&mut scheduler)?;
                    scheduler
                        .arg("--worker-scheduler")
                        .stdin(Stdio::from(std::os::fd::OwnedFd::from(listener)))
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .current_dir("/")
                        .env_clear()
                        .spawn()?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if !same_user(&stream) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let mut grant = [0];
            match stream.read_exact(&mut grant) {
                Ok(()) if grant[0] != 0 => {
                    return Ok(Self {
                        threads: Capacity::current().workers.min(usize::from(grant[0])),
                        _scheduler_connection: stream,
                    });
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    continue
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        Err(io::ErrorKind::ConnectionRefused.into())
    }
}

pub fn serve() -> io::Result<()> {
    let listener = UnixListener::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    if listener.local_addr()?.as_abstract_name() != address()?.as_abstract_name() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    unsafe {
        libc::setsid();
    }
    listener.set_nonblocking(true)?;
    let mut active: Vec<(UnixStream, usize)> = vec![];
    let mut waiting: Option<UnixStream> = None;
    let mut last = Instant::now();
    loop {
        let watch = |fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut fds: Vec<_> = active.iter().map(|(s, _)| watch(s.as_raw_fd())).collect();
        let timeout = if let Some(stream) = &waiting {
            fds.push(watch(stream.as_raw_fd()));
            1000
        } else {
            fds.push(watch(listener.as_raw_fd()));
            if active.is_empty() {
                IDLE.saturating_sub(last.elapsed()).as_millis() as i32
            } else {
                -1
            }
        };
        match unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) } {
            -1 => {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            0 if waiting.is_none() => return Ok(()),
            _ => {}
        }
        last = Instant::now();
        let ready = fds[active.len()].revents != 0;
        for i in (0..active.len()).rev() {
            if fds[i].revents != 0 {
                active.swap_remove(i);
            }
        }
        if ready {
            if waiting.take().is_some() {
                continue;
            }
            match listener.accept() {
                Ok((stream, _)) if same_user(&stream) => waiting = Some(stream),
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
        if let Some(mut stream) = waiting.take() {
            let charged = active.iter().map(|(_, n)| n).sum();
            let Some(grant) = Capacity::current().grant(active.len(), charged) else {
                waiting = Some(stream);
                continue;
            };
            if stream.write_all(&[grant]).is_ok() {
                active.push((stream, usize::from(grant)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scheduler_does_not_keep_its_launchers_output_open() -> io::Result<()> {
        let (mut reader, writer) = UnixStream::pair()?;
        assert_ne!(
            unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFD, 0) },
            -1
        );
        let mut scheduler = Command::new("sleep");
        isolate_scheduler(&mut scheduler)?;
        let mut scheduler = scheduler.arg("30").spawn()?;
        drop(writer);
        reader.set_read_timeout(Some(Duration::from_secs(5)))?;
        let read = reader.read(&mut [0]);
        let running = scheduler.try_wait()?.is_none();
        scheduler.kill()?;
        scheduler.wait()?;
        assert_eq!(read?, 0);
        assert!(running);
        Ok(())
    }
}
