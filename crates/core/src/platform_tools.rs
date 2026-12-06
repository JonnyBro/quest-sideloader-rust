//! Android SDK Platform-Tools (adb) downloaded from Google into the data folder.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rust_i18n::t;
use sha1::{Digest, Sha1};
use tokio::io::AsyncWriteExt;

pub const INFO_URL: &str = "https://developer.android.com/tools/releases/platform-tools";
pub const TERMS_URL: &str = "https://developer.android.com/studio/terms";
/// Meta's USB driver, which Windows needs to see the headset.
pub const QUEST_DRIVER_URL: &str =
	"https://developers.meta.com/horizon/downloads/package/oculus-adb-drivers/";

const REPOSITORY: &str = "https://dl.google.com/android/repository/";
/// The SDK repository manifest `sdkmanager` reads; it lists each archive's
/// size and SHA-1, the only checksum Google publishes for them.
const MANIFEST: &str = "repository2-3.xml";

pub fn supported() -> bool {
	host_os().is_some()
}

/// Google only publishes x86-64 builds for Linux and Windows; the macOS one is universal.
fn host_os() -> Option<&'static str> {
	match (std::env::consts::OS, std::env::consts::ARCH) {
		("windows", "x86_64" | "aarch64") => Some("windows"),
		("linux", "x86_64") => Some("linux"),
		("macos", _) => Some("macosx"),
		_ => None,
	}
}

#[derive(Debug, PartialEq, Eq)]
struct Archive {
	file: String,
	size: u64,
	sha1: String,
}

/// The platform-tools archive for `host`. An archive without `host-os` is
/// for every system.
fn find_archive(manifest: &str, host: &str) -> Option<Archive> {
	let start = manifest.find(r#"<remotePackage path="platform-tools">"#)?;
	let package = &manifest[start..];
	let package = &package[..package.find("</remotePackage>")?];
	package.split("<archive>").skip(1).find_map(|archive| {
		let archive = &archive[..archive.find("</archive>")?];
		if between(archive, "<host-os>", "</host-os>").is_some_and(|os| os != host) {
			return None;
		}
		let file = between(archive, "<url>", "</url>")?;
		let plain = !file.is_empty()
			&& !file.starts_with('.')
			&& file
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
		let sha1 =
			between(archive, r#"<checksum type="sha1">"#, "</checksum>")?.to_ascii_lowercase();
		(plain && sha1.len() == 40).then_some(Archive {
			file,
			size: between(archive, "<size>", "</size>")?.parse().ok()?,
			sha1,
		})
	})
}

fn between(text: &str, open: &str, close: &str) -> Option<String> {
	let start = text.find(open)? + open.len();
	let len = text[start..].find(close)?;
	Some(text[start..start + len].trim().to_owned())
}

fn check_archive(path: &Path, expected: &Archive) -> Result<(), String> {
	let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
	let sha1: String = Sha1::digest(&bytes)
		.iter()
		.map(|b| format!("{b:02x}"))
		.collect();
	if bytes.len() as u64 == expected.size && sha1 == expected.sha1 {
		Ok(())
	} else {
		Err(t!("pt.bad_sum", file = expected.file).into_owned())
	}
}

pub fn adb_path(dir: &Path) -> PathBuf {
	dir.join(if cfg!(windows) { "adb.exe" } else { "adb" })
}

/// Replaces what was in `dir`; returns the adb path.
pub async fn install(
	dir: &Path,
	progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
) -> Result<PathBuf, String> {
	let host = host_os().ok_or_else(|| t!("pt.unsupported").into_owned())?;
	let manifest = fetch_text(&format!("{REPOSITORY}{MANIFEST}")).await?;
	let expected = find_archive(&manifest, host).ok_or_else(|| t!("pt.not_listed").into_owned())?;
	let parent = dir.parent().unwrap_or(dir).to_path_buf();
	tokio::fs::create_dir_all(&parent)
		.await
		.map_err(|e| e.to_string())?;
	let archive = parent.join("platform-tools.zip.part");
	download(
		&format!("{REPOSITORY}{}", expected.file),
		&archive,
		progress,
	)
	.await?;
	let checked = {
		let archive = archive.clone();
		tokio::task::spawn_blocking(move || check_archive(&archive, &expected))
			.await
			.map_err(|e| e.to_string())?
	};
	if let Err(e) = checked {
		let _ = tokio::fs::remove_file(&archive).await;
		return Err(e);
	}

	let staging = parent.join("platform-tools.new");
	let (zip, out) = (archive.clone(), staging.clone());
	tokio::task::spawn_blocking(move || extract(&zip, &out))
		.await
		.map_err(|e| e.to_string())??;
	let _ = tokio::fs::remove_file(&archive).await;

	// The archive holds a single `platform-tools/` folder.
	let unpacked = staging.join("platform-tools");
	if !adb_path(&unpacked).is_file() {
		let _ = tokio::fs::remove_dir_all(&staging).await;
		return Err(t!("pt.no_adb").into_owned());
	}
	if dir.exists() {
		tokio::fs::remove_dir_all(dir)
			.await
			.map_err(|e| e.to_string())?;
	}
	tokio::fs::rename(&unpacked, dir)
		.await
		.map_err(|e| e.to_string())?;
	let _ = tokio::fs::remove_dir_all(&staging).await;
	tracing::info!("platform-tools installed to {}", dir.display());
	Ok(adb_path(dir))
}

pub(crate) fn http_client() -> Result<reqwest::Client, String> {
	crate::proxy::client_builder()?
		.user_agent(concat!("quest-sideloader-rust/", env!("CARGO_PKG_VERSION")))
		.connect_timeout(Duration::from_secs(20))
		.read_timeout(Duration::from_secs(60))
		.build()
		.map_err(|e| e.to_string())
}

async fn fetch_text(url: &str) -> Result<String, String> {
	let response = http_client()?
		.get(url)
		.send()
		.await
		.map_err(|e| t!("err.cat_http", error = e).into_owned())?;
	if !response.status().is_success() {
		return Err(t!(
			"err.cat_status",
			status = response.status().as_u16(),
			url = url
		)
		.into_owned());
	}
	response
		.text()
		.await
		.map_err(|e| t!("err.cat_http", error = e).into_owned())
}

pub(crate) async fn download(
	url: &str,
	dest: &Path,
	progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
) -> Result<(), String> {
	let client = http_client()?;
	let mut response = client
		.get(url)
		.send()
		.await
		.map_err(|e| t!("err.cat_http", error = e).into_owned())?;
	if !response.status().is_success() {
		return Err(t!(
			"err.cat_status",
			status = response.status().as_u16(),
			url = url
		)
		.into_owned());
	}
	let total = response.content_length();
	let mut file = tokio::fs::File::create(dest)
		.await
		.map_err(|e| e.to_string())?;
	let mut done = 0;
	progress(done, total);
	while let Some(chunk) = response
		.chunk()
		.await
		.map_err(|e| t!("err.cat_http", error = e).into_owned())?
	{
		file.write_all(&chunk).await.map_err(|e| e.to_string())?;
		done += chunk.len() as u64;
		progress(done, total);
	}
	file.flush().await.map_err(|e| e.to_string())
}

pub(crate) fn extract(archive: &Path, out: &Path) -> Result<(), String> {
	let _ = std::fs::remove_dir_all(out);
	let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
	let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))
		.map_err(|e| t!("err.corrupt", error = e).into_owned())?;
	for i in 0..zip.len() {
		let mut entry = zip
			.by_index(i)
			.map_err(|e| t!("err.corrupt", error = e).into_owned())?;
		let Some(relative) = entry.enclosed_name() else {
			return Err(t!("err.unsafe_path", entry = format!("{:?}", entry.name())).into_owned());
		};
		let path = out.join(relative);
		if entry.is_dir() {
			std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
			continue;
		}
		if let Some(parent) = path.parent() {
			std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
		}
		let mut bytes = Vec::new();
		entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
		std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
		#[cfg(unix)]
		if let Some(mode) = entry.unix_mode() {
			use std::os::unix::fs::PermissionsExt;
			std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & 0o777))
				.map_err(|e| e.to_string())?;
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	const MANIFEST_PART: &str = r#"
  <remotePackage path="platform-tools">
    <archives>
      <archive>
        <complete>
          <size>9571024</size>
          <checksum type="sha1">E1579B288A7AE4E9BC28DEDEC6A154D78B3C04ED</checksum>
          <url>platform-tools_r37.0.3-linux.zip</url>
        </complete>
        <host-os>linux</host-os>
      </archive>
      <archive>
        <complete>
          <size>8188601</size>
          <checksum type="sha1">7fea85bc18d0480bc81d3603952d666f49496e5a</checksum>
          <url>../evil.zip</url>
        </complete>
        <host-os>windows</host-os>
      </archive>
    </archives>
  </remotePackage>
  <remotePackage path="emulator">
    <archives><archive><complete><size>1</size>
      <checksum type="sha1">0000000000000000000000000000000000000000</checksum>
      <url>emulator-darwin.zip</url></complete><host-os>macosx</host-os></archive></archives>
  </remotePackage>"#;

	#[test]
	fn finds_the_archive_in_the_manifest() {
		assert_eq!(
			find_archive(MANIFEST_PART, "linux"),
			Some(Archive {
				file: "platform-tools_r37.0.3-linux.zip".into(),
				size: 9_571_024,
				sha1: "e1579b288a7ae4e9bc28dedec6a154d78b3c04ed".into(),
			})
		);
		assert_eq!(
			find_archive(MANIFEST_PART, "windows"),
			None,
			"paths are refused"
		);
		assert_eq!(
			find_archive(MANIFEST_PART, "macosx"),
			None,
			"other packages don't count"
		);
	}

	#[test]
	fn checks_size_and_sha1() {
		let dir = tempfile::tempdir().unwrap();
		let file = dir.path().join("pt.zip");
		std::fs::write(&file, b"abc").unwrap();
		let mut expected = Archive {
			file: "pt.zip".into(),
			size: 3,
			sha1: "a9993e364706816aba3e25717850c26c9cd0d89d".into(),
		};
		assert!(check_archive(&file, &expected).is_ok());
		expected.size = 4;
		assert!(check_archive(&file, &expected).is_err());
		expected.size = 3;
		expected.sha1 = "0".repeat(40);
		assert!(check_archive(&file, &expected).is_err());
	}

	#[test]
	fn extracts_platform_tools_layout() {
		let dir = tempfile::tempdir().unwrap();
		let archive = dir.path().join("pt.zip");
		{
			let file = std::fs::File::create(&archive).unwrap();
			let mut zip = zip::ZipWriter::new(file);
			let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
			zip.add_directory("platform-tools/", options).unwrap();
			zip.start_file(
				format!(
					"platform-tools/{}",
					if cfg!(windows) { "adb.exe" } else { "adb" }
				),
				options,
			)
			.unwrap();
			std::io::Write::write_all(&mut zip, b"binary").unwrap();
			zip.finish().unwrap();
		}
		let out = dir.path().join("out");
		extract(&archive, &out).unwrap();
		let adb = adb_path(&out.join("platform-tools"));
		assert_eq!(std::fs::read(&adb).unwrap(), b"binary");
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			assert_eq!(
				std::fs::metadata(&adb).unwrap().permissions().mode() & 0o111,
				0o111
			);
		}
	}
}
