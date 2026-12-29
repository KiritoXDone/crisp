//! One bounded exchange for an external translation pack or Linux curl.
#![cfg_attr(not(windows), forbid(unsafe_code))]

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

use std::{
    io::{self, Read, Write},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(crate) fn exchange(
    cmd: &mut Command,
    input: Vec<u8>,
    limit: usize,
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    let start = Instant::now();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    let (mut child, job) = windows::spawn(cmd)?;
    #[cfg(not(windows))]
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    // Both pipes can fill independently. The deadline also covers a child
    // that never reads stdin, or closes stdout and then refuses to exit.
    let mut reaped = false;
    let result = (|| {
        let writer = thread::Builder::new().spawn(move || stdin.write_all(&input))?;
        let reader = thread::Builder::new().spawn(move || {
            let mut data = Vec::new();
            stdout.take(limit as u64 + 1).read_to_end(&mut data)?;
            if data.len() > limit {
                return Err(io::Error::other("translation response too large"));
            }
            Ok(data)
        })?;
        while !reader.is_finished() {
            pause(start, timeout)?;
        }
        let bytes = reader.join().map_err(|_| io::ErrorKind::BrokenPipe)??;
        while !writer.is_finished() {
            pause(start, timeout)?;
        }
        writer.join().map_err(|_| io::ErrorKind::BrokenPipe)??;
        loop {
            if let Some(status) = child.try_wait()? {
                reaped = true;
                return if status.success() {
                    Ok(bytes)
                } else {
                    Err(io::Error::other("translation helper failed"))
                };
            }
            pause(start, timeout)?;
        }
    })();
    // Close the sole job handle even on a successful parent exit. This
    // releases any inherited pipe ends held by surviving descendants.
    #[cfg(windows)]
    drop(job);
    if !reaped {
        #[cfg(unix)]
        if let Some(group) = rustix::process::Pid::from_raw(child.id() as i32) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn pause(start: Instant, timeout: Duration) -> io::Result<()> {
    let remaining = timeout
        .checked_sub(start.elapsed())
        .ok_or(io::ErrorKind::TimedOut)?;
    thread::sleep(remaining.min(Duration::from_millis(5)));
    Ok(())
}
