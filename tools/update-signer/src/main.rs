//! Release-only tool. Keep the existing Base64-encoded Minisign key and signature files.
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign::{PublicKey, SecretKey, SecretKeyBox};
use std::{env, error::Error, fs, io::BufReader, path::PathBuf, time::SystemTime};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let path = PathBuf::from(args.next().ok_or("missing update payload")?);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid filename")?;
    let version = env::var("RELEASE_TAG")?;
    let version = version.strip_prefix('v').ok_or("invalid release tag")?;
    if !["windows-x64-setup.exe", "macos-arm64.app.tar.gz"]
        .iter()
        .any(|suffix| name == format!("vnt-remote-{version}-{suffix}"))
    {
        return Err("unexpected update artifact".into());
    }
    let public = PublicKey::from_base64(include_str!("../../../desktop/updater.pub").trim())?;
    let encoded = env::var("VNT_SIGNING_PRIVATE_KEY")?;
    let boxed = String::from_utf8(STANDARD.decode(encoded.trim())?)?;
    let secret = SecretKey::from_box(
        SecretKeyBox::from_string(&boxed)?,
        Some(env::var("VNT_SIGNING_PRIVATE_KEY_PASSWORD")?),
    )?;
    let timestamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs();
    let comment = format!("timestamp:{timestamp}\tfile:{name}\tversion:{version}");
    let data = BufReader::new(fs::File::open(&path)?);
    let signature = minisign::sign(Some(&public), &secret, data, Some(&comment), None)?;
    let mut output = path.into_os_string();
    output.push(".sig");
    fs::write(output, STANDARD.encode(signature.to_string()))?;
    Ok(())
}
