//! Whether a newer release of the app is out on GitHub, and fetching its
//! Windows installer for copies that were installed with it.

use rust_i18n::t;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const LATEST_RELEASE_API: &str =
	"https://api.github.com/repos/JonnyBro/quest-sideloader-rust/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRelease {
	/// Without the leading `v`, like `2.1.0`.
	pub version: String,
	pub url: String,
	/// Only when this copy came from the installer and the release has one.
	pub setup: Option<SetupAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupAsset {
	pub name: String,
	pub url: String,
	pub size: u64,
	/// Lowercase hex.
	pub sha256: String,
}

#[derive(Deserialize)]
struct LatestRelease {
	tag_name: String,
	html_url: String,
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
		.get(LATEST_RELEASE_API)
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
	let latest: LatestRelease = serde_json::from_str(&text).map_err(|e| e.to_string())?;
	if !is_newer(&latest.tag_name, env!("CARGO_PKG_VERSION")) {
		return Ok(None);
	}
	let setup = installed_by_setup()
		.then(|| setup_asset(&latest.assets))
		.flatten();
	Ok(Some(AppRelease {
		version: latest.tag_name.trim_start_matches('v').to_owned(),
		url: latest.html_url,
		setup,
	}))
}

/// Without a checksum the installer isn't run; the user gets the page instead.
fn setup_asset(assets: &[Asset]) -> Option<SetupAsset> {
	let asset = assets
		.iter()
		.find(|a| a.name.contains("windows-x86_64") && a.name.ends_with("-setup.exe"))?;
	let sha256 = asset.digest.as_deref()?.strip_prefix("sha256:")?;
	Some(SetupAsset {
		name: asset.name.clone(),
		url: asset.browser_download_url.clone(),
		size: asset.size,
		sha256: sha256.to_ascii_lowercase(),
	})
}

/// Inno Setup leaves its uninstaller next to the exe it installed.
pub fn installed_by_setup() -> bool {
	cfg!(windows)
		&& std::env::current_exe()
			.ok()
			.and_then(|exe| Some(exe.parent()?.join("unins000.exe")))
			.is_some_and(|uninstaller| uninstaller.is_file())
}

/// Downloads the installer into `dir` and checks its size and SHA-256.
pub async fn download_setup(
	asset: &SetupAsset,
	dir: &Path,
	progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
) -> Result<PathBuf, String> {
	// Removes installers left by earlier updates.
	let _ = tokio::fs::remove_dir_all(dir).await;
	tokio::fs::create_dir_all(dir)
		.await
		.map_err(|e| e.to_string())?;
	let file = dir.join(&asset.name);
	crate::platform_tools::download(&asset.url, &file, progress).await?;
	let bytes = tokio::fs::read(&file).await.map_err(|e| e.to_string())?;
	let actual: String = Sha256::digest(&bytes)
		.iter()
		.map(|b| format!("{b:02x}"))
		.collect();
	if bytes.len() as u64 != asset.size || actual != asset.sha256 {
		let _ = tokio::fs::remove_file(&file).await;
		return Err(t!("upd.bad_sum", file = asset.name).into_owned());
	}
	Ok(file)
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
		let setup = setup_asset(&assets).unwrap();
		assert_eq!(
			setup.name,
			"quest-sideloader-v2.0.0-windows-x86_64-setup.exe"
		);
		assert_eq!(setup.sha256, "bb");
		let unsigned = [asset(
			"quest-sideloader-v2.0.0-windows-x86_64-setup.exe",
			None,
		)];
		assert!(setup_asset(&unsigned).is_none());
	}
}
