//! Editing a game's own text files on the headset: settings in
//! `shared_prefs`, JSON and config files. Binary saves are left alone.

use std::path::PathBuf;

use rust_i18n::t;
use sha2::{Digest, Sha256};

use crate::adb::{AdbError, Device};
use crate::saves::Access;

/// Bigger files are rarely edited by hand and slow to show.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const TEXT_EXTENSIONS: &[&str] = &[
	"xml",
	"json",
	"txt",
	"ini",
	"cfg",
	"conf",
	"config",
	"yaml",
	"yml",
	"csv",
	"properties",
	"lua",
	// Often JSON or text inside; binary ones are refused when opened.
	"dat",
	"sav",
	"save",
];
/// Rebuilt by the app or the system, not worth editing.
const SKIPPED: &[&str] = &[
	"/cache/",
	"/code_cache/",
	"/app_webview/",
	"/no_backup/",
	"/il2cpp/",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFile {
	pub path: String,
	pub size: u64,
}

impl SaveFile {
	/// The part after the app's folder, for the list.
	pub fn short(&self, package: &str) -> &str {
		[
			format!("/sdcard/Android/data/{package}/"),
			format!("/data/data/{package}/"),
		]
		.iter()
		.find_map(|root| self.path.strip_prefix(root.as_str()))
		.unwrap_or(&self.path)
	}

	/// In the app's own folder, which needs root or `run-as`.
	pub fn private(&self) -> bool {
		self.path.starts_with("/data/data/")
	}
}

/// A file opened for editing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
	pub text: String,
	/// What it held before the first edit from this app, if it was edited.
	pub original: Option<String>,
}

/// Text files as they were before the first edit from this app, kept on the
/// PC by headset and path so the edit can be undone later.
pub struct Originals(PathBuf);

impl Originals {
	pub fn new(dir: PathBuf) -> Self {
		Self(dir)
	}

	async fn file(&self, device: &Device, path: &str) -> PathBuf {
		// Wi-Fi and USB serials differ, the hardware one doesn't.
		let headset = device
			.getprop("ro.serialno")
			.await
			.ok()
			.filter(|s| !s.is_empty())
			.unwrap_or_else(|| device.serial().to_owned());
		let headset: String = headset
			.chars()
			.map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
			.collect();
		let hash: String = Sha256::digest(path.as_bytes())
			.iter()
			.map(|b| format!("{b:02x}"))
			.collect();
		self.0.join(headset).join(hash)
	}

	pub async fn get(&self, device: &Device, path: &str) -> Option<String> {
		tokio::fs::read_to_string(self.file(device, path).await)
			.await
			.ok()
	}

	/// Keeps `current` unless an older copy is kept already.
	pub async fn keep(&self, device: &Device, path: &str, current: &str) {
		let file = self.file(device, path).await;
		if tokio::fs::try_exists(&file).await.unwrap_or(false) {
			return;
		}
		let result = async {
			if let Some(dir) = file.parent() {
				tokio::fs::create_dir_all(dir).await?;
			}
			tokio::fs::write(&file, current).await
		}
		.await;
		if let Err(e) = result {
			tracing::warn!("couldn't keep the original of {path}: {e}");
		}
	}

	/// Drops the copy once the file holds it again.
	pub async fn written(&self, device: &Device, path: &str, text: &str) {
		let file = self.file(device, path).await;
		if tokio::fs::read_to_string(&file)
			.await
			.is_ok_and(|kept| kept == text)
		{
			let _ = tokio::fs::remove_file(&file).await;
		}
	}
}

/// The app whose data folder holds `path`: it may write its own copy over the
/// file when it quits.
pub fn owner(path: &str) -> Option<&str> {
	[
		"/data/data/",
		"/data/user/0/",
		"/sdcard/Android/data/",
		"/storage/emulated/0/Android/data/",
	]
	.iter()
	.find_map(|root| path.strip_prefix(root))
	.and_then(|rest| rest.split_once('/'))
	.map(|(package, _)| package)
	.filter(|p| !p.is_empty())
}

/// Root, `run-as` for a debuggable app, or nothing.
async fn private_access(device: &Device, package: &str) -> Access {
	if device.has_root().await {
		return Access::Root;
	}
	let probe = format!("run-as {} true", shell_words::quote(package));
	match device.shell(&probe).await {
		Ok(out) if out.success() => Access::RunAs,
		_ => Access::None,
	}
}

pub async fn list(device: &Device, package: &str) -> Result<Vec<SaveFile>, AdbError> {
	let find = |dir: &str| {
		format!(
			"find {} -type f -size -{}k -exec stat -c '%s %n' {{}} + 2>/dev/null",
			shell_words::quote(dir),
			MAX_BYTES / 1024
		)
	};
	let mut files = parse(
		&device
			.shell(&find(&format!("/sdcard/Android/data/{package}")))
			.await?
			.stdout,
	);
	if let Some(command) = private_access(device, package).await.wrap(
		device,
		package,
		&find(&format!("/data/data/{package}")),
	) {
		files.extend(parse(&device.shell(&command).await?.stdout));
	}
	files.sort_by(|a, b| (!a.private(), &a.path).cmp(&(!b.private(), &b.path)));
	Ok(files)
}

fn parse(text: &str) -> Vec<SaveFile> {
	text.lines()
		.filter_map(|line| {
			let (size, path) = line.split_once(' ')?;
			let inner = path.strip_suffix(".gz").unwrap_or(path);
			let extension = inner.rsplit_once('.')?.1.to_ascii_lowercase();
			let wanted = TEXT_EXTENSIONS.contains(&extension.as_str())
				&& !SKIPPED.iter().any(|s| path.contains(s));
			let size = size.parse().ok()?;
			wanted.then(|| SaveFile {
				path: path.to_owned(),
				size,
			})
		})
		.collect()
}

fn checked(package: &str, path: &str) -> Result<(), AdbError> {
	let inside = [
		format!("/sdcard/Android/data/{package}/"),
		format!("/data/data/{package}/"),
	]
	.iter()
	.any(|root| path.starts_with(root.as_str()));
	if !inside || path.split('/').any(|p| p == "..") {
		return Err(AdbError::Protocol(format!("refusing to touch {path}")));
	}
	Ok(())
}

async fn read_raw(device: &Device, package: &str, path: &str) -> Result<String, AdbError> {
	checked(package, path)?;
	let cat = crate::adb::browse::cat_text(path);
	let command = if path.starts_with("/data/data/") {
		private_access(device, package)
			.await
			.wrap(device, package, &cat)
			.ok_or_else(|| AdbError::Server(t!("edit.no_access").into_owned()))?
	} else {
		cat
	};
	let out = device.shell(&command).await?;
	if !out.success() {
		return Err(AdbError::Server(out.stderr.trim().to_owned()));
	}
	Ok(out.stdout)
}

pub async fn read(device: &Device, package: &str, path: &str) -> Result<String, AdbError> {
	let text = read_raw(device, package, path).await?;
	if text.contains('\0') {
		return Err(AdbError::Server(t!("edit.binary").into_owned()));
	}
	Ok(text)
}

/// Stops the game first: it would write its own copy over ours when it quits.
pub async fn write(device: &Device, package: &str, path: &str, text: &str) -> Result<(), AdbError> {
	checked(package, path)?;
	let _ = device.force_stop(package).await;
	let local = crate::adb::browse::temp_text_file("qsr-edit");
	let staged = crate::adb::browse::staged_text_file(&local);
	let bytes = crate::adb::browse::file_bytes(path, text).map_err(|source| AdbError::LocalIo {
		path: local.clone(),
		source,
	})?;
	tokio::fs::write(&local, bytes)
		.await
		.map_err(|source| AdbError::LocalIo {
			path: local.clone(),
			source,
		})?;
	let result = async {
		// The game's own file, written into in place: it keeps its owner.
		if !path.starts_with("/data/data/") {
			return match device.overwrite(&local, path).await {
				Ok(()) => Ok(()),
				Err(_) => device.push(&local, path, &|_| {}).await,
			};
		}
		device.push(&local, &staged, &|_| {}).await?;
		let f = shell_words::quote(path);
		let command = match private_access(device, package).await {
			// `cat >` keeps the owner, mode and label; a file that refuses to be
			// opened for writing is made again with them.
			Access::Root => device.su(&format!(
				"f={f}; o=$(stat -c %u:%g \"$f\") && m=$(stat -c %a \"$f\") && \
				c=$(ls -Zd \"$f\" | cut -d ' ' -f 1) && \
				{{ cat {staged} > \"$f\" || {{ rm -f \"$f\" && cp {staged} \"$f\"; }}; }} && \
				chown \"$o\" \"$f\" && chmod \"$m\" \"$f\" && {{ chcon \"$c\" \"$f\" || restorecon \"$f\"; }}"
			)),
			Access::RunAs => format!(
				"cat {staged} | run-as {} sh -c {}",
				shell_words::quote(package),
				shell_words::quote(&format!("cat > {f}"))
			),
			Access::None => return Err(AdbError::Server(t!("edit.no_access").into_owned())),
		};
		let out = device.shell(&command).await?;
		if out.success() {
			Ok(())
		} else {
			Err(AdbError::Server(
				[out.stderr.trim(), out.stdout.trim()].concat(),
			))
		}
	}
	.await;
	let _ = tokio::fs::remove_file(&local).await;
	let _ = device.shell(&format!("rm -f {staged}")).await;
	result?;
	if read_raw(device, package, path).await? != text {
		return Err(AdbError::Server(t!("edit.not_written").into_owned()));
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn lists_text_files_only() {
		let text = "120 /data/data/com.a/shared_prefs/com.a.v2.playerprefs.xml\n\
			10 /data/data/com.a/cache/x.json\n\
			99 /sdcard/Android/data/com.a/files/il2cpp/x.dat\n\
			5 /sdcard/Android/data/com.a/files/settings.json\n\
			7 /sdcard/Android/data/com.a/files/SaveData/Flags.json.gz\n\
			9 /sdcard/Android/data/com.a/files/x.bin.gz\n";
		let files = parse(text);
		assert_eq!(files.len(), 3);
		assert_eq!(files[2].short("com.a"), "files/SaveData/Flags.json.gz");
		assert_eq!(files[1].short("com.a"), "files/settings.json");
		assert_eq!(
			files[0].short("com.a"),
			"shared_prefs/com.a.v2.playerprefs.xml"
		);
		assert!(checked("com.a", "/data/data/com.a/files/x.json").is_ok());
		assert!(checked("com.a", "/data/data/com.b/files/x.json").is_err());
		assert!(checked("com.a", "/data/data/com.a/../com.b/x").is_err());
		assert_eq!(
			owner("/sdcard/Android/data/com.a/files/x.json"),
			Some("com.a")
		);
		assert_eq!(owner("/data/data/com.a/shared_prefs/p.xml"), Some("com.a"));
		assert_eq!(owner("/sdcard/Download/x.json"), None);
		assert_eq!(owner("/data/data/com.a"), None);
	}

	#[tokio::test]
	async fn stops_the_game_and_writes_in_place() {
		let fake = crate::adb::testing::FakeAdb::start().await;
		let device =
			crate::adb::AdbServer::with_port(Some("/no/adb".into()), fake.port).device("SER1");
		let path = "/sdcard/Android/data/com.a/files/settings.json";
		fake.recorded
			.lock()
			.unwrap()
			.answer(&format!("cat {path}"), "{}");
		write(&device, "com.a", path, "{}").await.unwrap();
		{
			let rec = fake.recorded.lock().unwrap();
			assert_eq!(rec.shell[0], "am force-stop com.a");
			assert!(rec.shell.iter().any(|c| c.ends_with(&format!("> {path}"))));
		}
		assert!(
			write(&device, "com.a", "/sdcard/Android/data/com.b/x.json", "")
				.await
				.is_err()
		);
	}

	#[tokio::test]
	async fn keeps_the_first_original_until_it_is_back() {
		let fake = crate::adb::testing::FakeAdb::start().await;
		let device =
			crate::adb::AdbServer::with_port(Some("/no/adb".into()), fake.port).device("SER1");
		fake.recorded
			.lock()
			.unwrap()
			.answer("getprop ro.serialno", "HW1\n");
		let dir = tempfile::tempdir().unwrap();
		let originals = Originals::new(dir.path().to_path_buf());
		let path = "/sdcard/a.json";
		assert_eq!(originals.get(&device, path).await, None);
		originals.keep(&device, path, "first").await;
		originals.keep(&device, path, "second").await;
		assert_eq!(originals.get(&device, path).await.as_deref(), Some("first"));
		assert!(dir.path().join("HW1").is_dir());
		originals.written(&device, path, "edited").await;
		assert!(originals.get(&device, path).await.is_some());
		originals.written(&device, path, "first").await;
		assert_eq!(originals.get(&device, path).await, None);
	}
}
