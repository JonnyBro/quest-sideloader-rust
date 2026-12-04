//! Whether a newer release of the app is out on GitHub, and updating to it:
//! with the installer on Windows, by swapping files on Linux and macOS.

use rust_i18n::t;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

const RELEASES_API: &str =
	"https://api.github.com/repos/JonnyBro/quest-sideloader-rust/releases?per_page=30";
const BINARY: &str = "quest-sideloader";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRelease {
	/// Without the leading `v`, like `2.1.0`.
	pub version: String,
	pub url: String,
	/// Markdown with the changes of every release newer than this copy, newest
	/// first. Empty when none of them describes any.
	pub notes: String,
	/// Only when this copy can update itself and the release has a package for it.
	pub package: Option<UpdatePackage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
	/// The Inno Setup installer, for copies it installed.
	Installer,
	/// `tar.gz` with the binary, swapped in place.
	LinuxArchive,
	/// `zip` with the app bundle, swapped in place.
	MacArchive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePackage {
	pub kind: PackageKind,
	pub name: String,
	pub url: String,
	pub size: u64,
	/// Lowercase hex.
	pub sha256: String,
}

/// What to do once the package is downloaded and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadyUpdate {
	RunInstaller(PathBuf),
	/// The new version is already in place; this starts it.
	Restart(PathBuf),
}

#[derive(Deserialize)]
struct Release {
	tag_name: String,
	html_url: String,
	body: Option<String>,
	#[serde(default)]
	prerelease: bool,
	#[serde(default)]
	assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
	name: String,
	browser_download_url: String,
	size: u64,
	/// `sha256:<hex>`; older releases have none.
	digest: Option<String>,
}

/// `None` also when the repository has no releases yet.
pub async fn check() -> Result<Option<AppRelease>, String> {
	let client = crate::platform_tools::http_client()?;
	let response = client
		.get(RELEASES_API)
		.header("Accept", "application/vnd.github+json")
		.send()
		.await
		.map_err(|e| e.to_string())?;
	if response.status() == reqwest::StatusCode::NOT_FOUND {
		return Ok(None);
	}
	let text = response
		.error_for_status()
		.map_err(|e| e.to_string())?
		.text()
		.await
		.map_err(|e| e.to_string())?;
	let releases: Vec<Release> = serde_json::from_str(&text).map_err(|e| e.to_string())?;
	let releases = newer_releases(releases, env!("CARGO_PKG_VERSION"));
	let Some(latest) = releases.first() else {
		return Ok(None);
	};
	let package = self_update_kind().and_then(|kind| find_package(&latest.assets, kind));
	Ok(Some(AppRelease {
		version: latest.tag_name.trim_start_matches('v').to_owned(),
		url: latest.html_url.clone(),
		notes: releases
			.iter()
			.filter_map(release_notes)
			.collect::<Vec<_>>()
			.join("\n\n"),
		package,
	}))
}

/// Newest first, without prereleases.
fn newer_releases(mut releases: Vec<Release>, current: &str) -> Vec<Release> {
	releases.retain(|r| !r.prerelease && is_newer(&r.tag_name, current));
	releases.sort_by_key(|r| std::cmp::Reverse(parse_version(&r.tag_name)));
	releases
}

/// The release description without its download table and commit links, see
/// `cliff.toml`. `None` when only headings are left.
fn release_notes(release: &Release) -> Option<String> {
	let mut lines = Vec::new();
	let mut in_downloads = false;
	for line in release.body.as_deref()?.trim().lines() {
		if line.starts_with('#') {
			in_downloads = line.trim_start_matches('#').trim() == "Download";
		}
		if !in_downloads {
			lines.push(without_commit_link(line));
		}
	}
	if lines
		.iter()
		.all(|l| l.trim().is_empty() || l.starts_with('#'))
	{
		return None;
	}
	if !lines[0].starts_with("## ") {
		let version = release.tag_name.trim_start_matches('v');
		return Some(format!("## {version}\n\n{}", lines.join("\n")));
	}
	Some(lines.join("\n"))
}

/// `- Text ([1a2b3c4](https://github.com/.../commit/...))` as `- Text`.
fn without_commit_link(line: &str) -> &str {
	match line.rfind(" ([") {
		Some(at) if line[at..].contains("/commit/") && line.trim_end().ends_with("))") => {
			&line[..at]
		}
		_ => line,
	}
}

/// Without a checksum nothing is installed; the user gets the page instead.
fn find_package(assets: &[Asset], kind: PackageKind) -> Option<UpdatePackage> {
	let (platform, suffix) = match kind {
		PackageKind::Installer => ("windows-x86_64", "-setup.exe"),
		PackageKind::LinuxArchive => ("linux-x86_64", ".tar.gz"),
		PackageKind::MacArchive => ("macos-universal", ".zip"),
	};
	let asset = assets
		.iter()
		.find(|a| a.name.contains(platform) && a.name.ends_with(suffix))?;
	let sha256 = asset.digest.as_deref()?.strip_prefix("sha256:")?;
	Some(UpdatePackage {
		kind,
		name: asset.name.clone(),
		url: asset.browser_download_url.clone(),
		size: asset.size,
		sha256: sha256.to_ascii_lowercase(),
	})
}

/// How this copy can update itself, if it can. A copy in a folder the user
/// can't write to most likely came from a package manager, which updates it instead.
fn self_update_kind() -> Option<PackageKind> {
	let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
	if cfg!(windows) {
		// Inno Setup leaves its uninstaller next to the exe it installed.
		return exe
			.parent()?
			.join("unins000.exe")
			.is_file()
			.then_some(PackageKind::Installer);
	}
	if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
		return writable(exe.parent()?).then_some(PackageKind::LinuxArchive);
	}
	if cfg!(target_os = "macos") {
		return writable(mac_bundle(&exe)?.parent()?).then_some(PackageKind::MacArchive);
	}
	None
}

/// `.../Quest Sideloader.app` from `.../Quest Sideloader.app/Contents/MacOS/quest-sideloader`.
fn mac_bundle(exe: &Path) -> Option<&Path> {
	let bundle = exe.ancestors().nth(3)?;
	(bundle.extension()? == "app").then_some(bundle)
}

fn writable(dir: &Path) -> bool {
	let probe = dir.join(".quest-sideloader-write-test");
	let ok = std::fs::write(&probe, b"").is_ok();
	let _ = std::fs::remove_file(&probe);
	ok
}

/// Downloads the package into `dir`, checks its size and SHA-256, and for
/// archives swaps the new version in.
pub async fn download(
	package: &UpdatePackage,
	dir: &Path,
	progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
) -> Result<ReadyUpdate, String> {
	// Removes packages left by earlier updates.
	let _ = tokio::fs::remove_dir_all(dir).await;
	tokio::fs::create_dir_all(dir)
		.await
		.map_err(|e| e.to_string())?;
	let file = dir.join(&package.name);
	crate::platform_tools::download(&package.url, &file, progress).await?;
	let bytes = tokio::fs::read(&file).await.map_err(|e| e.to_string())?;
	let actual: String = Sha256::digest(&bytes)
		.iter()
		.map(|b| format!("{b:02x}"))
		.collect();
	if bytes.len() as u64 != package.size || actual != package.sha256 {
		let _ = tokio::fs::remove_file(&file).await;
		return Err(t!("upd.bad_sum", file = package.name).into_owned());
	}
	match package.kind {
		PackageKind::Installer => Ok(ReadyUpdate::RunInstaller(file)),
		PackageKind::LinuxArchive => {
			let exe = std::env::current_exe()
				.and_then(|e| e.canonicalize())
				.map_err(|e| e.to_string())?;
			tokio::task::spawn_blocking(move || {
				let result = replace_binary(&bytes, &exe).map(|()| ReadyUpdate::Restart(exe));
				let _ = std::fs::remove_file(&file);
				result
			})
			.await
			.map_err(|e| e.to_string())?
		}
		PackageKind::MacArchive => {
			let exe = std::env::current_exe()
				.and_then(|e| e.canonicalize())
				.map_err(|e| e.to_string())?;
			let bundle = mac_bundle(&exe)
				.ok_or_else(|| t!("upd.no_bundle").into_owned())?
				.to_path_buf();
			tokio::task::spawn_blocking(move || {
				let result = replace_bundle(&file, &bundle).map(|()| ReadyUpdate::Restart(exe));
				let _ = std::fs::remove_file(&file);
				result
			})
			.await
			.map_err(|e| e.to_string())?
		}
	}
}

/// The binary from the release `tar.gz`, written next to `exe` and renamed
/// over it. The running process keeps the old file until it exits.
fn replace_binary(archive: &[u8], exe: &Path) -> Result<(), String> {
	let binary = binary_from_tar_gz(archive)?;
	let dir = exe.parent().ok_or("no folder")?;
	let staged = dir.join(format!(".{BINARY}.new"));
	std::fs::write(&staged, binary).map_err(|e| e.to_string())?;
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt;
		std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
			.map_err(|e| e.to_string())?;
	}
	std::fs::rename(&staged, exe).map_err(|e| {
		let _ = std::fs::remove_file(&staged);
		e.to_string()
	})
}

fn binary_from_tar_gz(archive: &[u8]) -> Result<Vec<u8>, String> {
	let unreadable = |e: &dyn std::fmt::Display| t!("err.corrupt", error = e).into_owned();
	let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
	for entry in tar.entries().map_err(|e| unreadable(&e))? {
		let mut entry = entry.map_err(|e| unreadable(&e))?;
		let path = entry.path().map_err(|e| unreadable(&e))?;
		if entry.header().entry_type().is_file() && path.file_name() == Some(BINARY.as_ref()) {
			let mut binary = Vec::new();
			entry.read_to_end(&mut binary).map_err(|e| unreadable(&e))?;
			return Ok(binary);
		}
	}
	Err(t!("upd.no_binary").into_owned())
}

/// Unpacks the release zip next to `bundle` and swaps the bundles. The whole
/// bundle goes, since its ad-hoc signature covers every file in it.
fn replace_bundle(archive: &Path, bundle: &Path) -> Result<(), String> {
	let parent = bundle.parent().ok_or("no folder")?;
	let staging = parent.join(".quest-sideloader-update");
	crate::platform_tools::extract(archive, &staging)?;
	let result = (|| {
		let new = find_bundle(&staging).ok_or_else(|| t!("upd.no_bundle").into_owned())?;
		make_executable(&new.join("Contents").join("MacOS"));
		let old = parent.join(".quest-sideloader-old.app");
		let _ = std::fs::remove_dir_all(&old);
		std::fs::rename(bundle, &old).map_err(|e| e.to_string())?;
		if let Err(e) = std::fs::rename(&new, bundle) {
			let _ = std::fs::rename(&old, bundle);
			return Err(e.to_string());
		}
		let _ = std::fs::remove_dir_all(&old);
		Ok(())
	})();
	let _ = std::fs::remove_dir_all(&staging);
	result
}

/// In case the zip lost the executable bits.
fn make_executable(dir: &Path) {
	#[cfg(unix)]
	for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
		use std::os::unix::fs::PermissionsExt;
		let _ = std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(0o755));
	}
	#[cfg(not(unix))]
	let _ = dir;
}

/// The zip holds `<release folder>/Quest Sideloader.app`.
fn find_bundle(dir: &Path) -> Option<PathBuf> {
	let has_app = |p: &Path| p.extension().is_some_and(|e| e == "app") && p.is_dir();
	for entry in std::fs::read_dir(dir).ok()?.flatten() {
		let path = entry.path();
		if has_app(&path) {
			return Some(path);
		}
		let inner = path
			.is_dir()
			.then(|| std::fs::read_dir(&path).ok())
			.flatten();
		if let Some(found) = inner
			.into_iter()
			.flatten()
			.flatten()
			.map(|e| e.path())
			.find(|p| has_app(p))
		{
			return Some(found);
		}
	}
	None
}

/// `v2.1.0`, `2.1` or `2.1.0-beta` as numbers; anything after `-` is ignored.
fn parse_version(text: &str) -> Option<[u64; 3]> {
	let core = text
		.trim()
		.trim_start_matches('v')
		.split(['-', '+'])
		.next()?;
	let mut parts = [0u64; 3];
	for (slot, part) in parts.iter_mut().zip(core.split('.')) {
		*slot = part.parse().ok()?;
	}
	Some(parts)
}

fn is_newer(tag: &str, current: &str) -> bool {
	match (parse_version(tag), parse_version(current)) {
		(Some(tag), Some(current)) => tag > current,
		_ => false,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn compares_versions() {
		assert!(is_newer("v2.1.0", "2.0.0"));
		assert!(is_newer("v2.0.1", "2.0.0"));
		assert!(is_newer("3", "2.9.9"));
		assert!(!is_newer("v2.0.0", "2.0.0"));
		assert!(!is_newer("v1.9.0", "2.0.0"));
		assert!(!is_newer("v2.0.0-beta", "2.0.0"));
		assert!(!is_newer("nightly", "2.0.0"));
		assert_eq!(parse_version("v2.1"), Some([2, 1, 0]));
	}

	fn release(tag: &str, body: &str) -> Release {
		Release {
			tag_name: tag.to_owned(),
			html_url: String::new(),
			body: Some(body.to_owned()),
			prerelease: false,
			assets: Vec::new(),
		}
	}

	#[test]
	fn keeps_newer_releases_newest_first() {
		let mut beta = release("v3.0.0", "");
		beta.prerelease = true;
		let releases = vec![
			release("v2.0.9", ""),
			beta,
			release("v2.0.10", ""),
			release("v2.0.0", ""),
			release("nightly", ""),
		];
		let tags: Vec<String> = newer_releases(releases, "2.0.0")
			.into_iter()
			.map(|r| r.tag_name)
			.collect();
		assert_eq!(tags, ["v2.0.10", "v2.0.9"]);
	}

	#[test]
	fn notes_drop_downloads_and_commit_links() {
		let body = "## 2.1.0 (2026-12-03)\r\n\r\n### Download\r\n\r\n| OS | Download |\r\n\r\n\
			### Features\r\n\r\n- **ui:** New list (grid too) \
			([965722b](https://github.com/a/b/commit/965722b))\r\n- See ([docs](https://a.b))\r\n";
		assert_eq!(
			release_notes(&release("v2.1.0", body)).unwrap(),
			"## 2.1.0 (2026-12-03)\n\n### Features\n\n- **ui:** New list (grid too)\n\
			- See ([docs](https://a.b))"
		);
		assert_eq!(
			release_notes(&release("v2.1.0", "Small fixes")).unwrap(),
			"## 2.1.0\n\nSmall fixes"
		);
		assert!(release_notes(&release("v2.1.0", "## 2.1.0 (2026-12-03)")).is_none());
		assert!(release_notes(&release("v2.1.0", "")).is_none());
	}

	#[test]
	fn picks_the_windows_installer_with_a_checksum() {
		let asset = |name: &str, digest: Option<&str>| Asset {
			name: name.to_owned(),
			browser_download_url: format!("https://example.invalid/{name}"),
			size: 10,
			digest: digest.map(str::to_owned),
		};
		let assets = [
			asset(
				"quest-sideloader-v2.0.0-windows-x86_64.zip",
				Some("sha256:AA"),
			),
			asset(
				"quest-sideloader-v2.0.0-windows-x86_64-setup.exe",
				Some("sha256:BB"),
			),
		];
		let setup = find_package(&assets, PackageKind::Installer).unwrap();
		assert_eq!(
			setup.name,
			"quest-sideloader-v2.0.0-windows-x86_64-setup.exe"
		);
		assert_eq!(setup.sha256, "bb");
		assert!(find_package(&assets, PackageKind::LinuxArchive).is_none());
		let unsigned = [asset(
			"quest-sideloader-v2.0.0-windows-x86_64-setup.exe",
			None,
		)];
		assert!(find_package(&unsigned, PackageKind::Installer).is_none());
	}

	#[test]
	fn takes_the_binary_out_of_the_linux_archive() {
		let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
			Vec::new(),
			flate2::Compression::fast(),
		));
		for (name, data) in [
			(
				"quest-sideloader-v2.0.0-linux-x86_64/README.md",
				&b"readme"[..],
			),
			(
				"quest-sideloader-v2.0.0-linux-x86_64/quest-sideloader",
				&b"new binary"[..],
			),
		] {
			let mut header = tar::Header::new_gnu();
			header.set_size(data.len() as u64);
			header.set_mode(0o755);
			header.set_cksum();
			tar.append_data(&mut header, name, data).unwrap();
		}
		let archive = tar.into_inner().unwrap().finish().unwrap();
		assert_eq!(binary_from_tar_gz(&archive).unwrap(), b"new binary");

		let dir = tempfile::tempdir().unwrap();
		let exe = dir.path().join("quest-sideloader");
		std::fs::write(&exe, b"old").unwrap();
		replace_binary(&archive, &exe).unwrap();
		assert_eq!(std::fs::read(&exe).unwrap(), b"new binary");
		assert!(!dir.path().join(".quest-sideloader.new").exists());
	}

	#[test]
	fn finds_the_bundle_one_folder_down() {
		let dir = tempfile::tempdir().unwrap();
		let app = dir.path().join("release").join("Quest Sideloader.app");
		std::fs::create_dir_all(app.join("Contents")).unwrap();
		assert_eq!(find_bundle(dir.path()), Some(app));
	}
}
