//! Route Explorer opens to the running viewer in the current Windows profile.
//! A process lock elects the owner. Each request is published by atomic rename.
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

pub(super) enum Start {
    Forwarded,
    Local(Option<Owner>),
}

pub(super) struct Owner {
    _lock: File,
    directory: PathBuf,
}

pub(super) struct Inbox {
    _owner: Owner,
    requests: Receiver<(PathBuf, Vec<PathBuf>)>,
}

pub(super) fn start(paths: &[PathBuf]) -> Start {
    try_start(paths).unwrap_or(Start::Local(None))
}

fn try_start(paths: &[PathBuf]) -> io::Result<Start> {
    let Some(profile) = std::env::var_os("LOCALAPPDATA") else { return Ok(Start::Local(None)) };
    let root = PathBuf::from(profile).join("LiteCADViewer").join("sessions");
    fs::create_dir_all(&root)?;
    let lock = File::options().read(true).write(true).create(true).truncate(false).open(root.join("viewer.lock"))?;
    match lock.try_lock() {
        Ok(()) => {
            let session = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
            let directory = root.join(session.to_string());
            fs::create_dir(&directory)?;
            fs::write(root.join("owner"), session.to_string())?;
            Ok(Start::Local(Some(Owner { _lock: lock, directory })))
        }
        Err(std::fs::TryLockError::WouldBlock) if !paths.is_empty() => {
            let absolute = paths.iter().map(std::path::absolute).collect::<io::Result<Vec<_>>>()?;
            let data = serde_json::to_vec(&absolute)?;
            for _ in 0..30 {
                if let Ok(owner) = fs::read_to_string(root.join("owner"))
                    && let Ok(session) = owner.parse::<u128>()
                    && forward(&root.join(session.to_string()), &data)?
                {
                    return Ok(Start::Forwarded);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Ok(Start::Local(None))
        }
        _ => Ok(Start::Local(None)),
    }
}

fn forward(directory: &Path, data: &[u8]) -> io::Result<bool> {
    if !directory.is_dir() {
        return Ok(false);
    }
    let temp = directory.join(format!("{}.tmp", std::process::id()));
    let request = temp.with_extension("json");
    fs::write(&temp, data)?;
    fs::rename(&temp, &request)?;
    for _ in 0..80 {
        std::thread::sleep(Duration::from_millis(40));
        if !request.try_exists()? {
            return Ok(true);
        }
    }
    let _ = fs::remove_file(&request);
    Err(io::Error::new(io::ErrorKind::TimedOut, "Viewer did not acknowledge open"))
}

impl Owner {
    pub(super) fn listen(self, ctx: egui::Context) -> Inbox {
        let directory = self.directory.clone();
        let (sender, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let mut pending = std::collections::HashSet::new();
            while let Ok(entries) = fs::read_dir(&directory) {
                pending.retain(|path: &PathBuf| path.exists());
                for entry in entries.flatten() {
                    let request = entry.path();
                    if request.extension().is_none_or(|ext| ext != "json") || pending.contains(&request) {
                        continue;
                    }
                    let Ok(file) = File::open(&request) else { continue };
                    if let Ok(paths) = serde_json::from_reader::<_, Vec<PathBuf>>(file.take(1024 * 1024)) {
                        pending.insert(request.clone());
                        if sender.send((request, paths)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                }
                std::thread::sleep(Duration::from_millis(180));
            }
        });
        Inbox { _owner: self, requests }
    }
}

impl Inbox {
    pub(super) fn receive(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for (request, files) in self.requests.try_iter() {
            if fs::remove_file(request).is_ok() {
                paths.extend(files);
            }
        }
        paths
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(parent) = self.directory.parent() {
            let _ = fs::remove_file(parent.join("owner"));
        }
        let _ = fs::remove_dir(&self.directory);
    }
}
