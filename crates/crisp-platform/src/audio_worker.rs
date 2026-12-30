//! Own each interval on a dedicated thread. Device creation and teardown
//! stay on that thread, and recording time only starts after it is ready.
#[cfg(crisp_has_pulse)]
use crate::linux::audio::run;
#[cfg(windows)]
use crate::windows::audio::run;
use std::{
    fs::File,
    io,
    sync::mpsc,
    thread::{self, JoinHandle},
};

#[cfg(all(target_os = "linux", not(crisp_has_pulse)))]
fn run(_: File, _: u64, _: mpsc::SyncSender<()>, _: mpsc::Receiver<()>) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub struct SystemAudioCapture {
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl SystemAudioCapture {
    pub fn start(_display: u64, output: &File, first_frame: u64) -> io::Result<Self> {
        if first_frame > i64::MAX as u64 / 4 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let output = output.try_clone()?;
        let (stop, commands) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("system-audio".into())
            .spawn(move || run(output, first_frame, ready, commands))?;
        let mut capture = Self {
            stop,
            thread: Some(thread),
        };
        if started.recv().is_err() {
            capture.shutdown()?;
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(capture)
    }

    pub fn check(&self) -> io::Result<()> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(io::Error::other("system audio capture interrupted"));
        }
        Ok(())
    }

    fn shutdown(&mut self) -> io::Result<()> {
        if let Some(thread) = self.thread.take() {
            let _ = self.stop.send(());
            thread
                .join()
                .map_err(|_| io::Error::other("system audio worker failed"))??;
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.shutdown()
    }
}

impl Drop for SystemAudioCapture {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
