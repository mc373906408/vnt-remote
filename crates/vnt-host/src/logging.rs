//! Desktop, service and installer share one retention policy and stable current names.
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const TOTAL_BYTES: u64 = 100 * 1024 * 1024;
const FILE_BYTES: u64 = 2 * 1024 * 1024;
const RETENTION: Duration = Duration::from_secs(3 * 24 * 3600);
const HOUR: Duration = Duration::from_secs(3600);
const NAMES: [&str; 2] = ["vnt-remote.log", "vnt-installer.log"];
pub(crate) const LOCK: &str = ".vnt-logs.lock";

pub fn init(data_directory: &Path) -> anyhow::Result<()> {
    install(&data_directory.join("logs/vnt-remote.log"), TOTAL_BYTES)
}

/// The Windows service and installer share a protected directory. Its other
/// half is reserved for the interactive desktop, which cannot prune that tree.
pub fn init_file(path: &Path) -> anyhow::Result<()> {
    install(path, TOTAL_BYTES / 2)
}

fn install(path: &Path, limit: u64) -> anyhow::Result<()> {
    let writer = RollingFile::open(path, limit)?;
    let directory = writer.directory.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_line_number(true)
        .with_writer(Mutex::new(writer))
        .try_init()
        .map_err(|error| anyhow::anyhow!("初始化日志失败: {error}"))?;
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "应用启动");
    // A host can stay idle with no events for several days.
    if !path.ends_with("vnt-installer.log") {
        std::thread::Builder::new()
            .name("log-cleanup".into())
            .spawn(move || loop {
                std::thread::sleep(HOUR);
                if let Ok(_guard) = directory_lock(&directory) {
                    let _ = prune(&directory, limit, SystemTime::now());
                }
            })?;
    }
    Ok(())
}

pub(crate) fn managed_name(name: &str) -> bool {
    NAMES.iter().any(|base| {
        name == *base
            || name
                .strip_prefix(base)
                .and_then(|s| s.strip_prefix('.'))
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
    })
}

fn check_path(path: &Path) -> io::Result<()> {
    let metadata = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("日志路径不能是重解析点"));
        }
    }
    if metadata.is_symlink() {
        return Err(io::Error::other("日志路径不能是链接"));
    }
    Ok(())
}

pub(crate) fn directory_lock(directory: &Path) -> io::Result<File> {
    let path = directory.join(LOCK);
    check_path(&path)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    lock.lock()?;
    Ok(lock)
}

struct Entry {
    path: PathBuf,
    modified: SystemTime,
    bytes: u64,
    active: bool,
}

fn entries(directory: &Path) -> io::Result<Vec<Entry>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|s| managed_name(s)) else {
            continue;
        };
        let metadata = entry.metadata()?;
        if !metadata.is_file() || check_path(&entry.path()).is_err() {
            continue;
        }
        files.push(Entry {
            path: entry.path(),
            modified: metadata.modified()?,
            bytes: metadata.len(),
            active: NAMES.contains(&name),
        });
    }
    files.sort_by(|a, b| a.modified.cmp(&b.modified).then(a.path.cmp(&b.path)));
    Ok(files)
}

fn expired(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified).unwrap_or_default() >= RETENTION
}

// Reserve the rest of every live segment up front. Appending ordinary records
// then needs no directory scan, even when service and installer run together.
fn prune(directory: &Path, limit: u64, now: SystemTime) -> io::Result<()> {
    let mut used = 0u64;
    let mut archives = Vec::new();
    for entry in entries(directory)? {
        if expired(entry.modified, now) {
            fs::remove_file(entry.path)?;
        } else if entry.active {
            used = used.saturating_add(FILE_BYTES.max(entry.bytes));
        } else {
            used = used.saturating_add(entry.bytes);
            archives.push(entry);
        }
    }
    for entry in archives {
        if used <= limit {
            break;
        }
        fs::remove_file(entry.path)?;
        used -= entry.bytes;
    }
    Ok(())
}

/// Pin handles and lengths under the rotation lock. ZIP compression happens
/// after releasing it, so slow export destinations cannot stall the host.
pub fn snapshot(directory: &Path) -> io::Result<Vec<(String, io::Take<File>)>> {
    check_path(directory)?;
    if !directory.try_exists()? {
        return Ok(Vec::new());
    }
    let lock_path = directory.join(LOCK);
    check_path(&lock_path)?;
    let _guard = match File::open(lock_path) {
        Ok(lock) => {
            lock.lock_shared()?;
            Some(lock)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let now = SystemTime::now();
    let mut files = Vec::new();
    for entry in entries(directory)? {
        if entry.bytes == 0 || expired(entry.modified, now) {
            continue;
        }
        let name = entry
            .path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        files.push((name, File::open(entry.path)?.take(entry.bytes)));
    }
    Ok(files)
}

// Space for " 共 4294967295 次". A repeat only overwrites this slot, even if
// another busy call site has appended lines since the first occurrence.
const COUNT_WIDTH: usize = 19;
const RECENT_LINES: usize = 128;
struct Line {
    key: Vec<u8>,
    offset: u64,
    count: u32,
}

struct RollingFile {
    directory: PathBuf,
    path: PathBuf,
    limit: u64,
    length: u64,
    recent: VecDeque<Line>,
}

fn hour(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / HOUR.as_secs()
}

fn event_key(record: &[u8]) -> &[u8] {
    // fmt emits an RFC 3339 UTC timestamp followed by level, target, source
    // line, message and fields. Only the timestamp can be ignored.
    if record.get(10) == Some(&b'T') {
        if let Some(end) = record.windows(2).take(40).position(|bytes| bytes == b"Z ") {
            return &record[end + 2..];
        }
    }
    record
}

impl RollingFile {
    fn open(path: &Path, limit: u64) -> io::Result<Self> {
        let directory = path
            .parent()
            .ok_or_else(|| io::Error::other("日志目录无效"))?;
        if !path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| NAMES.contains(&name))
        {
            return Err(io::Error::other("日志文件名无效"));
        }
        check_path(directory)?;
        fs::create_dir_all(directory)?;
        let _guard = directory_lock(directory)?;
        check_path(path)?;
        prune(directory, limit, SystemTime::now())?;
        Ok(Self {
            directory: directory.to_owned(),
            path: path.to_owned(),
            limit,
            length: 0,
            recent: VecDeque::new(),
        })
    }

    fn current(&self) -> io::Result<File> {
        check_path(&self.path)?;
        OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&self.path)
    }

    fn archive(&mut self) -> io::Result<()> {
        let name = self.path.file_name().unwrap().to_string_lossy();
        let mut number = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros();
        loop {
            let archive = self.directory.join(format!("{name}.{number}"));
            if !archive.try_exists()? {
                fs::rename(&self.path, archive)?;
                break;
            }
            number += 1;
        }
        self.length = 0;
        self.recent.clear();
        Ok(())
    }

    fn repeat(&mut self, file: &mut File, key: &[u8]) -> io::Result<bool> {
        let Some(i) = self.recent.iter().position(|line| line.key == key) else {
            return Ok(false);
        };
        let mut line = self.recent.remove(i).unwrap();
        // Another desktop can rotate the file and write exactly the same byte
        // count. Verify the row before modifying an offset in a reopened file.
        file.seek(SeekFrom::Start(line.offset - key.len() as u64))?;
        file.read_exact(&mut line.key)?;
        if line.key != key {
            self.recent.clear();
            return Ok(false);
        }
        line.count = line.count.saturating_add(1);
        let count = format!(" 共 {} 次", line.count);
        file.write_all(count.as_bytes())?;
        self.recent.push_front(line);
        Ok(true)
    }
}

impl Write for RollingFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let _guard = directory_lock(&self.directory)?;
        let mut file = self.current()?;
        let metadata = file.metadata()?;
        let now = SystemTime::now();
        let mut length = metadata.len();
        if length != self.length {
            self.recent.clear();
        }
        let record = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let key = event_key(record);
        let counted = bytes.ends_with(b"\n") && bytes.len() <= FILE_BYTES as usize - COUNT_WIDTH;
        let new_hour = hour(metadata.modified()?) != hour(now);
        if counted && !new_hour && self.repeat(&mut file, key)? {
            return Ok(bytes.len());
        }
        let size = bytes.len().min(FILE_BYTES as usize);
        let required = size as u64 + if counted { COUNT_WIDTH as u64 } else { 0 };
        if new_hour || length.saturating_add(required) > FILE_BYTES {
            drop(file);
            self.archive()?;
            file = self.current()?;
            length = 0;
        }
        if length == 0 {
            prune(&self.directory, self.limit, now)?;
        }
        file.seek(SeekFrom::End(0))?;
        if counted {
            file.write_all(record)?;
            file.write_all(&[b' '; COUNT_WIDTH])?;
            file.write_all(b"\n")?;
            self.recent.truncate(RECENT_LINES - 1);
            self.recent.push_front(Line {
                key: key.to_vec(),
                offset: length + record.len() as u64,
                count: 1,
            });
        } else {
            file.write_all(&bytes[..size])?;
        }
        self.length = length + required;
        Ok(size)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aged(path: &Path, size: u64, age: Duration) {
        let file = File::create(path).unwrap();
        file.set_len(size).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    #[test]
    fn named_logs_rotate_without_modifying_other_process_logs() {
        let dir = tempfile::tempdir().unwrap();
        let service = dir.path().join("vnt-remote.log");
        let installer = dir.path().join("vnt-installer.log");
        fs::write(&service, b"service log").unwrap();
        let mut writer = RollingFile::open(&installer, TOTAL_BYTES).unwrap();
        writer.write_all(&vec![b'x'; FILE_BYTES as usize]).unwrap();
        writer.write_all(b"installer log").unwrap();
        writer.flush().unwrap();
        assert_eq!(fs::read(service).unwrap(), b"service log");
        assert_eq!(fs::read(installer).unwrap(), b"installer log");
        let files = entries(dir.path()).unwrap();
        assert_eq!(files.len(), 3);
        assert!(files.iter().any(|f| !f.active && f.bytes == FILE_BYTES));
    }

    #[test]
    fn tracing_formats_events_and_rotation_stays_bounded_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vnt-remote.log");
        for _ in 0..2 {
            let writer = RollingFile::open(&path, 3 * FILE_BYTES).unwrap();
            let subscriber = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(Mutex::new(writer))
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                let message = "测试日志".repeat(1000);
                for i in 0..800 {
                    tracing::info!(iteration = i, "{message}");
                }
                tracing::warn!("最终日志");
            });
            let files = entries(dir.path()).unwrap();
            assert_eq!(files.len(), 3);
            for entry in files {
                assert!(entry.bytes <= FILE_BYTES);
                assert!(fs::read_to_string(entry.path).unwrap().contains("INFO"));
            }
            assert!(fs::read_to_string(&path).unwrap().contains("最终日志"));
        }
    }

    #[test]
    fn interleaved_hot_events_update_their_own_line_and_keep_distinct_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vnt-remote.log");
        let writer = RollingFile::open(&path, TOTAL_BYTES).unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_line_number(true)
            .with_writer(Mutex::new(writer))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            for i in 0..205 {
                tracing::warn!(session_id = i % 2, "热点");
                tracing::info!("另一处");
            }
            tracing::warn!("结束");
        });
        let log = fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = log.lines().map(str::trim_end).collect();
        assert_eq!(lines.len(), 4);
        assert!(
            lines[0].ends_with("热点 session_id=0 共 103 次"),
            "{}",
            lines[0]
        );
        assert!(lines[1].ends_with("另一处 共 205 次"));
        assert!(lines[2].ends_with("热点 session_id=1 共 102 次"));
        assert!(lines[3].ends_with("结束"));
    }

    #[test]
    fn replaced_file_of_equal_size_cannot_receive_an_old_counter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vnt-remote.log");
        let mut first = RollingFile::open(&path, TOTAL_BYTES).unwrap();
        first.write_all(b"original\n").unwrap();
        let mut second = RollingFile::open(&path, TOTAL_BYTES).unwrap();
        fs::remove_file(&path).unwrap();
        second.write_all(b"replaced\n").unwrap();
        first.write_all(b"original\n").unwrap();
        let data = fs::read_to_string(&path).unwrap();
        assert_eq!(
            data.lines().map(str::trim_end).collect::<Vec<_>>(),
            ["replaced", "original"]
        );
    }

    #[test]
    fn expiry_and_oldest_first_budget_cover_both_names_and_legacy_backups() {
        assert_eq!(TOTAL_BYTES, 104_857_600);
        assert_eq!(RETENTION.as_secs(), 259_200);
        let dir = tempfile::tempdir().unwrap();
        let path = |s: &str| dir.path().join(s);
        aged(&path("vnt-remote.log"), 17, RETENTION);
        aged(&path("vnt-installer.log.1"), 9, RETENTION + HOUR);
        aged(&path("vnt-installer.log.2"), FILE_BYTES, 63 * HOUR);
        aged(
            &path("vnt-remote.log.1"),
            TOTAL_BYTES - FILE_BYTES,
            30 * HOUR,
        );
        aged(&path("notes.log"), 42, RETENTION + HOUR);
        aged(&path("vnt-remote.log.bak"), 10, RETENTION + HOUR);
        let mut writer = RollingFile::open(&path("vnt-remote.log"), TOTAL_BYTES).unwrap();
        writer.write_all(b"new\n").unwrap();
        assert!(!path("vnt-installer.log.1").exists());
        assert!(!path("vnt-installer.log.2").exists());
        assert!(path("vnt-remote.log.1").exists());
        assert!(path("notes.log").exists() && path("vnt-remote.log.bak").exists());
        let files = entries(dir.path()).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().map(|f| f.bytes).sum::<u64>() <= TOTAL_BYTES);
    }

    #[test]
    fn rollover_resets_counters_and_export_is_bounded_to_open_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vnt-remote.log");
        let mut writer = RollingFile::open(&path, TOTAL_BYTES).unwrap();
        writer.write_all(b"warn\n").unwrap();
        writer.write_all(b"warn\n").unwrap();
        let (_, mut reader) = snapshot(dir.path()).unwrap().pop().unwrap();
        writer.write_all(b"later\n").unwrap();
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text.trim(), "warn 共 2 次");
        drop(reader);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - HOUR)
            .unwrap();
        writer.write_all(b"warn\n").unwrap();
        assert_eq!(fs::read_to_string(path).unwrap().trim(), "warn");
        assert_eq!(entries(dir.path()).unwrap().len(), 2);
    }
}
