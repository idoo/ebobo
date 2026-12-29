//! Transfers use the library's existing confirmation box, with Cancel selected.
//! Keep removable-drive I/O off the render thread, but never exit midway through a commit.

use super::*;
use crate::app::progress::{file_name, Outcome, Transfer};
use std::io;
use std::thread::{self, JoinHandle};

pub(super) struct Job {
    worker: Option<JoinHandle<io::Result<Outcome>>>,
    import: bool,
    file: String,
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Ui {
    pub(crate) fn transferring(&self) -> bool {
        self.transfer.is_some()
    }

    pub(crate) fn start_transfer(&mut self, request: Transfer, root: PathBuf) {
        let import = request.import;
        let file = file_name(request.key.system, request.key.crc32);
        match thread::Builder::new().name("progress".into()).spawn(move || request.run(&root)) {
            Ok(worker) => self.transfer = Some(Job { worker: Some(worker), import, file }),
            Err(_) => self.error(self.t(S::ProgressFailed)),
        }
    }

    pub(super) fn poll_transfer(&mut self) {
        if !self.transfer.as_ref().and_then(|job| job.worker.as_ref()).is_some_and(JoinHandle::is_finished) {
            return;
        }
        let mut job = self.transfer.take().unwrap();
        let result = job.worker.take().unwrap().join().unwrap_or_else(|_| Err(io::Error::other("transfer interrupted")));
        match result {
            Ok(Outcome::Conflict { action, local, external }) => self.ask_transfer(action, local, external),
            Ok(Outcome::Missing) => self.error(&format!("{} {}", self.t(S::ProgressMissing), job.file)),
            Ok(Outcome::Empty) => self.toast(self.t(S::ProgressEmpty)),
            Ok(Outcome::Unchanged) => self.toast(self.t(S::ProgressSame)),
            Ok(Outcome::Saved(backup)) => {
                let title = self.t(if job.import { S::ProgressImported } else { S::ProgressExported });
                if let Some(path) = backup {
                    let mut lines = vec![self.t(S::ProgressBackup).to_string()];
                    let shown = trunc_left(&crate::config::tilde(&path), 27 * 6);
                    let mut chars = shown.chars();
                    while !chars.as_str().is_empty() {
                        lines.push(chars.by_ref().take(27).collect());
                    }
                    self.modal = Some(Modal { title: title.into(), lines, confirm: None, sel: 0 });
                } else {
                    self.toast(title);
                    if !job.import {
                        self.toast_secs(&job.file, 5.0);
                    }
                }
            }
            Err(err) => self.error(self.t(if err.kind() == io::ErrorKind::InvalidData { S::ProgressInvalid } else { S::ProgressFailed })),
        }
    }

    pub(super) fn ask_transfer(&mut self, request: Transfer, local: u64, external: u64) {
        let title = if request.import { S::ProgressReplaceLocal } else { S::ProgressReplaceFile };
        let stamp = |label: S, time: u64| {
            let (y, m, d) = cards::date(time);
            let (hour, min, sec) = (time / 3600 % 24, time / 60 % 60, time % 60);
            format!("{:<5} {y:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}Z", self.t(label))
        };
        let lines = vec![
            file_name(request.key.system, request.key.crc32),
            String::new(),
            stamp(S::ProgressLocal, local),
            stamp(S::ProgressArchive, external),
            String::new(),
            self.t(S::ProgressWillBackup).to_string(),
        ];
        self.ask(title, lines, Confirm { action: UiAction::TransferProgress(request), yes: S::ProgressReplace, no: S::Cancel });
    }
}
