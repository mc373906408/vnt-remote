use anyhow::{ensure, Context};
use std::{
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use vnt_host::logging;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

pub fn init(data: &Path) -> anyhow::Result<()> {
    // Portable and installed editions use the same per-user desktop logs.
    #[cfg(windows)]
    if crate::config::INSTALLED
        || matches!(
            vnt_host::windows::management::service_executable(),
            Ok(Some(_))
        )
    {
        return logging::init_file(&data.join("logs/vnt-remote.log"));
    }
    logging::init(data)
}

pub async fn export(destination: PathBuf) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let data = dirs::data_dir()
            .context("用户数据目录不可用")?
            .join(crate::APP_ID);
        let mut sources = Vec::with_capacity(2);
        sources.push(("desktop", data.join("logs")));
        #[cfg(windows)]
        if crate::config::INSTALLED {
            sources.push((
                "service",
                vnt_host::windows::store::directory()?.join("logs"),
            ));
        }
        archive(&destination, &sources)
    })
    .await
    .map_err(|e| e.to_string())?
    .map(|path| format!("日志已导出到 {}", path.display()))
    .map_err(|e| format!("导出日志失败，{e:#}"))
}

fn archive(destination: &Path, sources: &[(&str, PathBuf)]) -> anyhow::Result<PathBuf> {
    let mut temp = tempfile::NamedTempFile::new_in(destination)?;
    let mut zip = ZipWriter::new(BufWriter::new(temp.as_file_mut()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut total = 0;
    for (group, directory) in sources {
        for (name, mut file) in logging::snapshot(directory)? {
            total += file.limit();
            ensure!(total <= logging::TOTAL_BYTES, "待导出的日志超过总量限制");
            zip.start_file(format!("{group}/{name}"), options)?;
            let expected = file.limit();
            ensure!(
                io::copy(&mut file, &mut zip)? == expected,
                "日志在导出时被截断，请重试"
            );
        }
    }
    ensure!(total != 0, "暂无可导出的日志");
    zip.finish()?.flush()?;
    temp.as_file().sync_all()?;
    let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let path = destination.join(format!("vnt-remote-logs-{time}.zip"));
    temp.persist_noclobber(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Read, time::Duration};

    #[test]
    fn export_reads_only_retained_application_logs_and_preserves_both_sources() {
        let dir = tempfile::tempdir().unwrap();
        let desktop = dir.path().join("desktop");
        let service = dir.path().join("service");
        fs::create_dir(&desktop).unwrap();
        fs::create_dir(&service).unwrap();
        fs::write(desktop.join("vnt-remote.log"), "热点 共 12 次\n").unwrap();
        fs::write(desktop.join("config.json"), "unrelated").unwrap();
        fs::write(desktop.join("vnt-remote.log.zip"), "unrelated").unwrap();
        fs::write(service.join("vnt-remote.log"), "service").unwrap();
        fs::write(service.join("vnt-installer.log.1"), "installer").unwrap();
        let old = fs::File::create(service.join("vnt-installer.log.2")).unwrap();
        (&old).write_all(b"expired").unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(4 * 86400))
            .unwrap();
        drop(old);
        let sources = [("desktop", desktop), ("service", service)];
        let dest = archive(dir.path(), &sources).unwrap();
        let mut zip = zip::ZipArchive::new(fs::File::open(dest).unwrap()).unwrap();
        assert_eq!(zip.len(), 3);
        for (name, expected) in [
            ("desktop/vnt-remote.log", "热点 共 12 次\n"),
            ("service/vnt-remote.log", "service"),
            ("service/vnt-installer.log.1", "installer"),
        ] {
            let mut text = String::new();
            zip.by_name(name)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn failed_export_does_not_leave_an_archive() {
        let dir = tempfile::tempdir().unwrap();
        assert!(archive(dir.path(), &[]).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
