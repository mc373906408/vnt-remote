//! On-demand file materialization. Every partial download lives in a private
//! directory; publishing uses exclusive renames, never overwrites existing files.
use crate::native::FileProvider;
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use vnt_proto::pb::ClipboardOffer;
pub const PASTE_LIMIT: u64 = 1024 * 1024 * 1024;
pub struct Materialized {
    _directory: tempfile::TempDir,
    pub paths: Vec<PathBuf>,
    operation: Option<Arc<dyn crate::native::FileOperation>>,
}
impl Materialized {
    fn ready(&self) -> Result<(), String> {
        self.operation.as_ref().map_or(Ok(()), |op| op.ready())
    }
    fn complete(&mut self) {
        if let Some(operation) = self.operation.take() {
            operation.finish(true, "");
        }
    }
}
impl Drop for Materialized {
    fn drop(&mut self) {
        if let Some(operation) = self.operation.take() {
            operation.finish(false, "文件保存未完成或已取消");
        }
    }
}
pub struct CachedFiles {
    manifest: Arc<ClipboardOffer>,
    provider: Arc<dyn FileProvider>,
    ready: Mutex<Option<Arc<Materialized>>>,
}
impl CachedFiles {
    pub fn new(manifest: Arc<ClipboardOffer>, provider: Arc<dyn FileProvider>) -> Self {
        Self {
            manifest,
            provider,
            ready: Mutex::new(None),
        }
    }
    pub fn available(&self) -> bool {
        let valid = self.provider.available();
        if !valid {
            if let Ok(mut ready) = self.ready.try_lock() {
                ready.take();
            }
        }
        valid
    }
    pub fn names(&self) -> Vec<String> {
        roots(&self.manifest).into_iter().collect()
    }
    pub fn paste(&self) -> Result<Arc<Materialized>, String> {
        if !self.available() {
            return Err("剪贴板已替换或连接已断开".into());
        }
        if self.manifest.total_bytes > PASTE_LIMIT {
            return Err("此批次超过 1 GiB，请使用另存为".into());
        }
        let mut ready = self.ready.lock().unwrap();
        if let Some(files) = &*ready {
            return Ok(files.clone());
        }
        let mut files = download(&self.manifest, self.provider.as_ref(), None)?;
        files.complete();
        let files = Arc::new(files);
        *ready = Some(files.clone());
        Ok(files)
    }
}
fn roots(offer: &ClipboardOffer) -> BTreeSet<String> {
    offer
        .items
        .iter()
        .filter_map(|i| i.rel_path.split(['/', '\\']).next().map(str::to_string))
        .collect()
}
fn download(
    offer: &ClipboardOffer,
    provider: &dyn FileProvider,
    parent: Option<&Path>,
) -> Result<Materialized, String> {
    if !vnt_proto::validation::valid_clipboardoffer(offer) || offer.offer_id == 0 {
        return Err("文件清单无效".into());
    }
    if !provider.available() {
        return Err("剪贴板已替换或连接已断开".into());
    }
    let directory = match parent {
        Some(parent) => tempfile::Builder::new()
            .prefix(".vnt-clipboard-")
            .tempdir_in(parent),
        None => tempfile::Builder::new().prefix("vnt-clipboard-").tempdir(),
    }
    .map_err(|e| e.to_string())?;
    let operation = provider.begin()?;
    let result: Result<_, String> = (|| {
        operation.ready()?;
        for (index, item) in offer.items.iter().enumerate() {
            operation.ready()?;
            if !provider.available() {
                return Err("文件复制已取消或剪贴板已替换".into());
            }
            let path = directory.path().join(item.rel_path.replace('\\', "/"));
            if item.directory {
                fs::create_dir_all(&path).map_err(|e| e.to_string())?;
                continue;
            }
            fs::create_dir_all(path.parent().ok_or("目标路径无效")?).map_err(|e| e.to_string())?;
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
                .map_err(|e| e.to_string())?;
            let mut offset = 0;
            // An empty read still confirms START and validates the source identity.
            loop {
                if !provider.available() {
                    return Err("剪贴板已替换或连接已断开".into());
                }
                let length = (item.size - offset)
                    .min(vnt_proto::control::CLIPBOARD_CHUNK_BYTES as u64)
                    .max(1) as u32;
                let bytes = operation.read(index as u32, offset, length)?;
                if bytes.len() > length as usize
                    || offset + bytes.len() as u64 > item.size
                    || (bytes.is_empty() && offset < item.size)
                {
                    return Err("源文件长度与清单不符".into());
                }
                file.write_all(&bytes).map_err(|e| e.to_string())?;
                offset += bytes.len() as u64;
                if offset == item.size {
                    break;
                }
            }
            file.sync_all().map_err(|e| e.to_string())?;
            operation.close(index as u32);
        }
        if !provider.available() {
            return Err("剪贴板已替换或连接已断开".into());
        }
        Ok(roots(offer)
            .into_iter()
            .map(|n| directory.path().join(n))
            .collect())
    })();
    match result {
        Ok(paths) => Ok(Materialized {
            _directory: directory,
            paths,
            operation: Some(operation),
        }),
        Err(e) => {
            operation.finish(false, &e);
            Err(e)
        }
    }
}
pub fn save(
    offer: &ClipboardOffer,
    provider: &dyn FileProvider,
    destination: &Path,
) -> Result<Vec<PathBuf>, String> {
    let destination = destination.canonicalize().map_err(|e| e.to_string())?;
    if !destination.is_dir() {
        return Err("请选择保存文件夹".into());
    }
    let mut files = download(offer, provider, Some(&destination))?;
    let mut saved = Vec::new();
    for source in &files.paths {
        files.ready()?;
        if !provider.available() {
            return Err("剪贴板已替换；已保存的完整文件保留".into());
        }
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("文件名无效")?;
        let mut committed = false;
        for duplicate in 0..10_000 {
            let filename = if duplicate == 0 {
                name.to_string()
            } else {
                format!("{name} ({duplicate})")
            };
            let target = destination.join(filename);
            match exclusive_rename(source, &target) {
                Ok(()) => {
                    saved.push(target);
                    committed = true;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("无法保存 {}: {e}", target.display())),
            }
        }
        if !committed {
            return Err("同名文件过多，请选择其他文件夹".into());
        }
    }
    files.complete();
    Ok(saved)
}
fn exclusive_rename(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        native::FileOperation,
        source::{SourceOffer, SourceOperation},
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    struct Provider {
        source: Arc<SourceOffer>,
        valid: AtomicBool,
        starts: AtomicUsize,
        fail: bool,
    }
    impl FileProvider for Provider {
        fn available(&self) -> bool {
            self.valid.load(Ordering::Relaxed)
        }
        fn begin(&self) -> Result<Arc<dyn FileOperation>, String> {
            self.starts.fetch_add(1, Ordering::Relaxed);
            Ok(Arc::new(Operation(
                Mutex::new(SourceOperation::new(self.source.clone())),
                self.fail,
            )))
        }
    }
    struct Operation(Mutex<SourceOperation>, bool);
    impl FileOperation for Operation {
        fn read(&self, i: u32, o: u64, n: u32) -> Result<Vec<u8>, String> {
            if self.1 {
                return Err("cancelled".into());
            }
            self.0.lock().unwrap().read(i, o, n)
        }
        fn close(&self, i: u32) {
            self.0.lock().unwrap().close(i);
        }
        fn finish(&self, _: bool, _: &str) {}
    }
    #[test]
    fn delayed_cached_paste_save_collision_and_invalidation() {
        let source = tempfile::tempdir().unwrap();
        let root = source.path().join("目录");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("empty"), []).unwrap();
        fs::write(root.join("hello"), b"hello").unwrap();
        let offer = Arc::new(SourceOffer::collect(1, &[root]).unwrap());
        let manifest = Arc::new(offer.manifest.clone());
        let provider = Arc::new(Provider {
            source: offer,
            valid: AtomicBool::new(true),
            starts: AtomicUsize::new(0),
            fail: false,
        });
        let cache = CachedFiles::new(manifest.clone(), provider.clone());
        assert_eq!(provider.starts.load(Ordering::Relaxed), 0);
        let files = cache.paste().unwrap();
        let root = files.paths[0].clone();
        assert_eq!(fs::read(root.join("hello")).unwrap(), b"hello");
        assert!(root.join("empty").exists());
        assert!(Arc::ptr_eq(&files, &cache.paste().unwrap()));
        assert_eq!(provider.starts.load(Ordering::Relaxed), 1);
        let dest = tempfile::tempdir().unwrap();
        fs::write(dest.path().join("目录"), b"keep").unwrap();
        let saved = save(&manifest, provider.as_ref(), dest.path()).unwrap();
        assert_eq!(fs::read(dest.path().join("目录")).unwrap(), b"keep");
        assert_eq!(fs::read(saved[0].join("hello")).unwrap(), b"hello");
        provider.valid.store(false, Ordering::Relaxed);
        assert!(cache.paste().is_err());
        drop(files);
        drop(cache);
        assert!(!root.exists());
    }
    #[test]
    fn failed_download_removes_partial_files_and_large_offers_are_save_only() {
        let source = tempfile::tempdir().unwrap();
        let path = source.path().join("file");
        fs::write(&path, b"x").unwrap();
        let offer = Arc::new(SourceOffer::collect(1, &[path]).unwrap());
        let provider = Arc::new(Provider {
            source: offer.clone(),
            valid: AtomicBool::new(true),
            starts: AtomicUsize::new(0),
            fail: true,
        });
        let dest = tempfile::tempdir().unwrap();
        assert!(save(&offer.manifest, provider.as_ref(), dest.path()).is_err());
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
        let mut large = offer.manifest.clone();
        large.total_bytes = PASTE_LIMIT + 1;
        assert!(CachedFiles::new(Arc::new(large), provider.clone())
            .paste()
            .is_err());
        assert_eq!(provider.starts.load(Ordering::Relaxed), 1);
    }
}
