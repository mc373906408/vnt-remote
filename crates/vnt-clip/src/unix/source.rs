//! Immutable file metadata and no-follow source handles for Unix clipboard offers.
use std::{
    collections::HashMap,
    fs::{File, Metadata},
    io::{Read, Seek, SeekFrom},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use vnt_proto::pb::{ClipboardOffer, NativeFileItem};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    length: u64,
    modified: i64,
    nanos: i64,
}
fn identity(meta: &Metadata) -> Identity {
    Identity {
        device: meta.dev(),
        inode: meta.ino(),
        length: meta.len(),
        modified: meta.mtime(),
        nanos: meta.mtime_nsec(),
    }
}
fn filetime(seconds: i64, nanos: i64) -> u64 {
    ((seconds as i128 + 11_644_473_600) * 10_000_000 + nanos as i128 / 100)
        .clamp(0, u64::MAX as i128) as u64
}
// Open every component relative to a directory handle. No symlink in any
// ancestor may redirect a delayed clipboard read outside the captured tree.
fn open_nofollow(path: &Path) -> Result<File, String> {
    let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
    let mut parent = File::open("/").map_err(|e| e.to_string())?;
    let components: Vec<_> = absolute.components().collect();
    for (index, component) in components.iter().enumerate() {
        match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(name) => {
                let name = std::ffi::CString::new(name.as_bytes()).map_err(|e| e.to_string())?;
                let flags = libc::O_RDONLY
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK
                    | if index + 1 < components.len() {
                        libc::O_DIRECTORY
                    } else {
                        0
                    };
                let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
                if fd < 0 {
                    return Err(format!(
                        "无法读取 {}: {}",
                        path.display(),
                        std::io::Error::last_os_error()
                    ));
                }
                parent = unsafe { File::from_raw_fd(fd) };
            }
            _ => return Err("来源路径包含上级目录".into()),
        }
    }
    Ok(parent)
}
#[derive(Debug)]
struct Entry {
    path: PathBuf,
    identity: Identity,
}
#[derive(Debug)]
pub struct SourceOffer {
    pub manifest: ClipboardOffer,
    entries: Vec<Entry>,
}
impl SourceOffer {
    pub fn collect(id: u32, roots: &[PathBuf]) -> Result<Self, String> {
        Self::collect_checked(id, roots, &|| true)
    }
    pub fn collect_checked(
        id: u32,
        roots: &[PathBuf],
        current: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        let mut out = Self {
            manifest: ClipboardOffer {
                offer_id: id,
                ..Default::default()
            },
            entries: Vec::new(),
        };
        for root in roots {
            let name = root
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("文件名不是有效的 Unicode")?;
            if std::fs::symlink_metadata(root)
                .map_err(|e| e.to_string())?
                .file_type()
                .is_symlink()
            {
                return Err("不支持符号链接".into());
            }
            let resolved = root.canonicalize().map_err(|e| e.to_string())?;
            out.visit(&resolved, name.into(), current)?;
        }
        if !vnt_proto::validation::valid_clipboardoffer(&out.manifest) {
            return Err("文件清单超限、路径冲突或名称不受 Windows 支持".into());
        }
        Ok(out)
    }
    fn visit(
        &mut self,
        path: &Path,
        name: String,
        current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        if !current() {
            return Err("剪贴板清单已替换".into());
        }
        if self.entries.len() >= vnt_proto::validation::MAX_CLIPBOARD_ITEMS
            || name.encode_utf16().count() >= 260
        {
            return Err("文件数量或相对路径超过上限".into());
        }
        let file = open_nofollow(path)?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() && !meta.is_dir() {
            return Err("不支持链接或特殊文件".into());
        }
        let directory = meta.is_dir();
        let size = if directory { 0 } else { meta.len() };
        self.manifest.total_bytes = self
            .manifest
            .total_bytes
            .checked_add(size)
            .ok_or("文件大小溢出")?;
        self.entries.push(Entry {
            path: path.into(),
            identity: identity(&meta),
        });
        self.manifest.items.push(NativeFileItem {
            rel_path: name.clone(),
            size,
            directory,
            attributes: if directory { 0x10 } else { 0x80 },
            creation_time: filetime(meta.ctime(), meta.ctime_nsec()),
            write_time: filetime(meta.mtime(), meta.mtime_nsec()),
        });
        if directory {
            let mut children = std::fs::read_dir(path)
                .map_err(|e| e.to_string())?
                .map(|r| r.map(|e| e.path()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            children.sort();
            for child in children {
                let component = child
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("文件名不是有效的 Unicode")?;
                self.visit(&child, format!("{name}/{component}"), current)?;
            }
            // Directory replacement while enumerating invalidates the whole offer.
            if identity(&open_nofollow(path)?.metadata().map_err(|e| e.to_string())?)
                != identity(&meta)
            {
                return Err("目录在枚举时变化，请重新复制".into());
            }
        }
        Ok(())
    }
    fn open(&self, index: u32) -> Result<File, String> {
        let entry = self.entries.get(index as usize).ok_or("文件索引无效")?;
        if self.manifest.items[index as usize].directory {
            return Err("目录没有数据流".into());
        }
        let file = open_nofollow(&entry.path)?;
        self.check(index, &file)?;
        Ok(file)
    }
    fn check(&self, index: u32, file: &File) -> Result<(), String> {
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || identity(&meta) != self.entries[index as usize].identity {
            return Err("源文件已变化，请重新复制".into());
        }
        Ok(())
    }
}
pub struct SourceOperation {
    pub offer: Arc<SourceOffer>,
    files: HashMap<u32, File>,
}
impl SourceOperation {
    pub fn new(offer: Arc<SourceOffer>) -> Self {
        Self {
            offer,
            files: HashMap::new(),
        }
    }
    pub fn read(&mut self, index: u32, offset: u64, length: u32) -> Result<Vec<u8>, String> {
        if length == 0 || length as usize > vnt_proto::control::CLIPBOARD_CHUNK_BYTES {
            return Err("读取长度无效".into());
        }
        let item = self
            .offer
            .manifest
            .items
            .get(index as usize)
            .ok_or("文件索引无效")?;
        if item.directory || offset > item.size {
            return Err("读取目标或偏移无效".into());
        }
        let count = (length as u64).min(item.size - offset) as usize;
        if !self.files.contains_key(&index) {
            self.files.insert(index, self.offer.open(index)?);
        }
        let file = self.files.get_mut(&index).unwrap();
        self.offer.check(index, file)?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        let mut bytes = vec![0; count];
        file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        self.offer.check(index, file)?;
        Ok(bytes)
    }
    pub fn close(&mut self, index: u32) {
        self.files.remove(&index);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_unicode_empty_and_changed_sources() {
        let tmp = tempfile::tempdir().unwrap();
        // macOS /var is a system symlink; resolve the test-owned parent only.
        let root = tmp.path().canonicalize().unwrap().join("目录");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("empty"), []).unwrap();
        let path = root.join("文件.txt");
        std::fs::write(&path, b"abcdef").unwrap();
        let offer = Arc::new(SourceOffer::collect(1, std::slice::from_ref(&root)).unwrap());
        assert_eq!(offer.manifest.items.len(), 3);
        assert_eq!(offer.manifest.total_bytes, 6);
        let index = offer
            .manifest
            .items
            .iter()
            .position(|f| f.rel_path.ends_with("文件.txt"))
            .unwrap() as u32;
        let mut op = SourceOperation::new(offer);
        assert_eq!(op.read(index, 2, 2).unwrap(), b"cd");
        assert!(op.read(index, 9, 2).is_err());
        std::fs::write(&path, b"changed").unwrap();
        assert!(op.read(index, 0, 2).is_err());
        assert!(SourceOffer::collect_checked(1, &[root], &|| false).is_err());
    }
    #[test]
    fn delayed_read_rejects_replaced_files_and_symlink_ancestors() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let path = dir.join("file");
        std::fs::write(&path, b"abc").unwrap();
        let offer = Arc::new(SourceOffer::collect(1, std::slice::from_ref(&path)).unwrap());
        std::fs::rename(&path, dir.join("old")).unwrap();
        std::fs::write(&path, b"abc").unwrap();
        assert!(SourceOperation::new(offer).read(0, 0, 3).is_err());
        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(SourceOffer::collect(1, &[link]).is_err());
        let folder = dir.join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("f"), b"abc").unwrap();
        let offer = Arc::new(SourceOffer::collect(1, &[folder.join("f")]).unwrap());
        std::fs::rename(&folder, dir.join("moved")).unwrap();
        std::os::unix::fs::symlink(dir.join("moved"), &folder).unwrap();
        assert!(SourceOperation::new(offer).read(0, 0, 3).is_err());
    }
}
