//! Backups of game saves: an app's `Android/data` folder copied to the
//! computer, one folder per backup under `<data dir>/backups/<package>/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::adb::{AdbError, Device, LocalFile, Progress};

const META_FILE: &str = "backup.json";
/// A saved app folder can carry a backup of its saves here, in the same layout
/// as the backups folder.
pub const BUNDLED_DIR: &str = "saves";
const DATA_DIR: &str = "data";
/// The app's `/data/data` contents, when it allowed `run-as`.
const PRIVATE_DIR: &str = "data_private";

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
	#[error("{path}: {source}")]
	Io {
		path: PathBuf,
		#[source]
		source: std::io::Error,
	},
	#[error("{}", rust_i18n::t!("err.no_saves", app = .0))]
	NothingToBackUp(String),
	/// The app has files, but none of them could be read.
	#[error("{}", rust_i18n::t!("err.saves_unreadable", file = .0))]
	Unreadable(String),
	#[error("{}", rust_i18n::t!("err.headset_full"))]
	HeadsetFull,
	#[error("{}", rust_i18n::t!("err.not_installed", app = .0))]
	NotInstalled(String),
	#[error("{}", rust_i18n::t!("err.private_restore", error = .0))]
	PrivateRestore(String),
	#[error("{}", rust_i18n::t!("err.restore_incomplete", count = .count, file = .first))]
	Incomplete { count: usize, first: String },
	#[error(transparent)]
	Adb(#[from] AdbError),
}

fn io_err(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> SaveError {
	let path = path.into();
	move |source| SaveError::Io { path, source }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupMeta {
	pub package: String,
	pub name: String,
	pub version_code: Option<u64>,
	/// Unix seconds.
	pub created: u64,
	pub files: u64,
	pub bytes: u64,
	#[serde(default)]
	pub private_files: u64,
	/// Files the headset wouldn't let us read, so they aren't in the backup.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub skipped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
	pub dir: PathBuf,
	pub meta: BackupMeta,
}

fn device_data_dir(package: &str) -> String {
	format!("/sdcard/Android/data/{package}")
}

pub fn list(root: &Path) -> Vec<Backup> {
	let mut backups = Vec::new();
	let Ok(packages) = std::fs::read_dir(root) else {
		return backups;
	};
	for package in packages.filter_map(|e| e.ok()) {
		let Ok(entries) = std::fs::read_dir(package.path()) else {
			continue;
		};
		for entry in entries.filter_map(|e| e.ok()) {
			let dir = entry.path();
			let Ok(text) = std::fs::read(dir.join(META_FILE)) else {
				continue;
			};
			if let Ok(meta) = serde_json::from_slice::<BackupMeta>(&text) {
				backups.push(Backup { dir, meta });
			}
		}
	}
	backups.sort_by_key(|b| std::cmp::Reverse(b.meta.created));
	backups
}

pub fn delete(backup: &Backup) -> Result<(), SaveError> {
	std::fs::remove_dir_all(&backup.dir).map_err(io_err(&backup.dir))
}

/// Folders apps rebuild on their own; not worth backing up.
const SKIPPED_TOP_DIRS: [&str; 2] = ["cache", "code_cache"];
/// The same, anywhere in the tree, any case: GPU and shader caches. Unreal's
/// shader cache is also only readable by the app itself.
const SKIPPED_DIRS: [&str; 6] = [
	"VulkanProgramBinaryCache",
	"ProgramBinaryCache",
	"GPUCache",
	"shader_cache",
	"DawnCache",
	"DawnWebGPUCache",
];
/// Lowercase file names: Meta platform SDK marker and Vulkan pipeline cache.
const SKIPPED_FILES: [&str; 2] = ["cachefile.txt", "vulkan_pso_cache.bin"];
/// Unity unpacks its IL2CPP metadata here from the APK. A copy from another
/// build of the game, restored over a newer one, can keep it from starting.
const SKIPPED_SUBDIRS: [&str; 1] = ["files/il2cpp"];

fn is_rebuilt(relative: &str) -> bool {
	let (dirs, name) = relative.rsplit_once('/').unwrap_or(("", relative));
	if SKIPPED_FILES.contains(&name.to_ascii_lowercase().as_str()) {
		return true;
	}
	if dirs.is_empty() {
		return false;
	}
	dirs.split('/')
		.next()
		.is_some_and(|top| SKIPPED_TOP_DIRS.contains(&top))
		|| dirs
			.split('/')
			.any(|d| SKIPPED_DIRS.iter().any(|s| d.eq_ignore_ascii_case(s)))
		|| SKIPPED_SUBDIRS
			.iter()
			.any(|sub| dirs == *sub || dirs.starts_with(&format!("{sub}/")))
}

/// Scratch folders on the headset for moving private data through `run-as`.
/// One per package: several backups run at once, and each deletes its own.
fn backup_tmp(package: &str) -> String {
	format!("/sdcard/backup_tmp-{package}")
}

fn restore_tmp(package: &str) -> String {
	format!("/sdcard/restore_tmp-{package}")
}

/// The exit code can't tell: `tar` also fails on links, which shared storage
/// doesn't take.
fn ran_out_of_space(stderr: &str) -> bool {
	stderr.contains("No space left")
}

fn relative_files(files: &[(String, u64)], remote_root: &str) -> Vec<(String, String, u64)> {
	files
		.iter()
		.filter_map(|(remote, size)| {
			let relative = remote.strip_prefix(&format!("{remote_root}/"))?;
			if relative
				.split('/')
				.any(|part| part.is_empty() || part == "..")
				|| is_rebuilt(relative)
			{
				return None;
			}
			Some((remote.clone(), relative.to_owned(), *size))
		})
		.collect()
}

/// How files only the app may read can be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
	None,
	/// The app is debuggable.
	RunAs,
	/// `su` on a rooted headset; works for any app.
	Root,
}

impl Access {
	/// `command` run as the app or as root, or `None` without access.
	pub(crate) fn wrap(self, device: &Device, package: &str, command: &str) -> Option<String> {
		match self {
			Self::None => None,
			Self::RunAs => Some(format!("run-as {} {command}", shell_words::quote(package))),
			Self::Root => Some(device.su(command)),
		}
	}
}

/// Without root, only debuggable apps allow `run-as`; for the rest this
/// finds nothing.
async fn stage_private_data(
	device: &Device,
	package: &str,
) -> Result<(Vec<(String, String, u64)>, Access), SaveError> {
	let q = |s: &str| shell_words::quote(s).into_owned();
	let tmp = backup_tmp(package);
	let src = q(&format!("/data/data/{package}"));
	let access = if device.has_root().await {
		Access::Root
	} else {
		Access::RunAs
	};
	let read = access
		.wrap(device, package, &format!("tar -cf - -C {src} ."))
		.expect("root or run-as");
	let out = device
		.shell(&format!(
			"rm -rf {tmp}; mkdir -p {tmp}; {read} | tar -xf - -C {tmp}",
			tmp = q(&tmp),
		))
		.await?;
	if access == Access::RunAs && out.stderr.contains("run-as:") {
		tracing::debug!(%package, stderr = %out.stderr.trim(), "no private data (run-as refused)");
		return Ok((Vec::new(), Access::None));
	}
	if ran_out_of_space(&out.stderr) {
		return Err(SaveError::HeadsetFull);
	}
	let files = device.list_files(&tmp).await?;
	Ok((relative_files(&files, &tmp), access))
}

/// A skipped file that is probably the game's save, so the user is told
/// plainly that the backup doesn't have it.
pub fn looks_like_save(path: &str) -> bool {
	// Inside the app's folder, so the package name doesn't get a say.
	let inside = path
		.split_once("/files/")
		.map_or(path, |(_, rest)| rest)
		.to_ascii_lowercase();
	inside.contains("save") || inside.ends_with(".sav")
}

/// Writes only a scratch folder on the headset and removes it afterwards.
pub async fn back_up(
	device: &Device,
	root: &Path,
	package: &str,
	name: &str,
	version_code: Option<u64>,
	progress: Progress<'_>,
) -> Result<Backup, SaveError> {
	let shared_root = device_data_dir(package);
	let shared = relative_files(&device.list_files(&shared_root).await?, &shared_root);
	let private = stage_private_data(device, package).await;
	let cleanup = async {
		let tmp = backup_tmp(package);
		let _ = device
			.shell(&format!("rm -rf {}", shell_words::quote(&tmp)))
			.await;
	};
	let (private, access) = match private {
		Ok(private) => private,
		Err(e) => {
			cleanup.await;
			return Err(e);
		}
	};
	if shared.is_empty() && private.is_empty() {
		cleanup.await;
		return Err(SaveError::NothingToBackUp(package.to_owned()));
	}

	let mut created = SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map_or(0, |d| d.as_secs());
	let package_dir = root.join(package);
	// Backups are named by the second; two in the same second would collide.
	while package_dir.join(created.to_string()).exists() {
		created += 1;
	}
	let staging = package_dir.join(format!(".{created}.partial"));
	let _ = tokio::fs::remove_dir_all(&staging).await;

	let pulls: Vec<(String, std::path::PathBuf)> = shared
		.iter()
		.map(|(remote, relative, _)| (remote.clone(), staging.join(DATA_DIR).join(relative)))
		.chain(private.iter().map(|(remote, relative, _)| {
			(remote.clone(), staging.join(PRIVATE_DIR).join(relative))
		}))
		.collect();
	let pulled = device.pull_readable(&pulls, progress).await;
	cleanup.await;
	let mut skipped = pulled?;
	// Files only the app may read: root, or an app that allows `run-as`, can
	// read them for us, streamed straight to the computer.
	if access != Access::None && !skipped.is_empty() {
		let mut still = Vec::new();
		for remote in skipped {
			let Some((_, local)) = pulls.iter().find(|(r, _)| *r == remote) else {
				continue;
			};
			let path = if access == Access::Root {
				crate::adb::root_path(&remote)
			} else {
				remote.clone()
			};
			let command = access
				.wrap(
					device,
					package,
					&format!("cat {}", shell_words::quote(&path)),
				)
				.expect("root or run-as");
			match device.shell_to_file(&command, local).await {
				Ok((Some(0), _)) => {
					let size = tokio::fs::metadata(local).await.map_or(0, |m| m.len());
					progress(size);
				}
				result => {
					tracing::warn!("{access:?} couldn't read {remote} either: {result:?}");
					let _ = tokio::fs::remove_file(local).await;
					still.push(remote);
				}
			}
		}
		skipped = still;
	}
	let kept = |remote: &String| !skipped.contains(remote);
	if pulls.len() == skipped.len() {
		let _ = tokio::fs::remove_dir_all(&staging).await;
		let file = skipped
			.iter()
			.find(|p| looks_like_save(p))
			.unwrap_or(&skipped[0]);
		return Err(SaveError::Unreadable(file.clone()));
	}

	let meta = BackupMeta {
		package: package.to_owned(),
		name: name.to_owned(),
		version_code,
		created,
		files: (pulls.len() - skipped.len()) as u64,
		bytes: shared
			.iter()
			.chain(&private)
			.filter(|(remote, _, _)| kept(remote))
			.map(|(_, _, size)| size)
			.sum(),
		private_files: private.iter().filter(|(remote, _, _)| kept(remote)).count() as u64,
		skipped: skipped.clone(),
	};
	let json = serde_json::to_vec_pretty(&meta).expect("backup metadata serializes");
	let meta_path = staging.join(META_FILE);
	tokio::fs::write(&meta_path, json)
		.await
		.map_err(io_err(&meta_path))?;
	let dir = package_dir.join(created.to_string());
	tokio::fs::rename(&staging, &dir)
		.await
		.map_err(io_err(&dir))?;
	Ok(Backup { dir, meta })
}

/// `package` may be another app, such as a renamed copy. It must be installed
/// first, or Android gives the restored folders the wrong owner.
pub async fn restore(
	device: &Device,
	backup: &Backup,
	package: &str,
	progress: Progress<'_>,
) -> Result<(), SaveError> {
	if device.apk_path(package).await.is_err() {
		return Err(SaveError::NotInstalled(package.to_owned()));
	}
	// A running game can write its old save over ours when it quits.
	if let Err(e) = device.force_stop(package).await {
		tracing::debug!(%package, "couldn't stop the app before restoring: {e}");
	}
	let old = backup.meta.package.as_str();
	let shared = backup.dir.join(DATA_DIR);
	if shared.is_dir() {
		let staged = Staged::new(&shared, old, package)?;
		let dest = device_data_dir(package);
		device.push(staged.path(), &dest, progress).await?;
		let files = crate::adb::list_files(staged.path()).map_err(io_err(staged.path()))?;
		check_pushed(device, &dest, &files).await?;
		apply_fixups(device, [old, package], &dest, &files).await;
	}
	let private = backup.dir.join(PRIVATE_DIR);
	if private.is_dir() {
		let staged = Staged::new(&private, old, package)?;
		let private = staged.path();
		let q = |s: &str| shell_words::quote(s).into_owned();
		let tmp = restore_tmp(package);
		let _ = device.shell(&format!("rm -rf {}", q(&tmp))).await;
		let root = device.has_root().await;
		let pushed = device.push(private, &tmp, progress).await;
		let dest = format!("/data/data/{package}");
		let write = if root {
			// Root's tar keeps the owners from the archive (shell's), so those files
			// get the app's owner and SELinux label back. Only shell's and root's:
			// `lib` is a link owned by system, and -h keeps chown off its target.
			device.su(&format!(
				"d={dest}; u=$(stat -c %u \"$d\") && tar -xf - -C \"$d\" && find \"$d\" \\( -user 2000 -o -user 0 \\) -exec chown -h \"$u:$u\" {{}} + && restorecon -R \"$d\"",
				dest = q(&dest),
			))
		} else {
			format!("run-as {} tar -xf - -C {}", q(package), q(&dest))
		};
		let result = match pushed {
			Ok(()) => device
				.shell(&format!("tar -cf - -C {} . | {write}", q(&tmp)))
				.await
				.map_err(SaveError::from),
			Err(e) => Err(e.into()),
		};
		let _ = device.shell(&format!("rm -rf {}", q(&tmp))).await;
		let out = result?;
		if ran_out_of_space(&out.stderr) {
			return Err(SaveError::HeadsetFull);
		}
		if out.stderr.contains("run-as:") || (root && !out.success()) {
			return Err(SaveError::PrivateRestore(out.stderr.trim().to_owned()));
		}
	}
	Ok(())
}

async fn check_pushed(device: &Device, dest: &str, files: &[LocalFile]) -> Result<(), SaveError> {
	let on_device: HashMap<String, u64> = device.list_files(dest).await?.into_iter().collect();
	let missing: Vec<&str> = files
		.iter()
		.filter(|f| on_device.get(&format!("{dest}/{}", f.relative)) != Some(&f.size))
		.map(|f| f.relative.as_str())
		.collect();
	match missing.first() {
		None => Ok(()),
		Some(first) => Err(SaveError::Incomplete {
			count: missing.len(),
			first: (*first).to_owned(),
		}),
	}
}

/// Games that need more than their folder copied back.
enum Fixup {
	/// The save is `<dir>/<random>/<file>`, and a reinstalled game makes a new
	/// random folder, so the restored file goes into every folder there.
	ProfileFolders {
		dir: &'static str,
		file: &'static str,
	},
}

const FIXUPS: &[(&str, Fixup)] = &[(
	"com.MightyCoconut.WalkaboutMiniGolf",
	Fixup::ProfileFolders {
		dir: "files/Profiles/Oculus",
		file: "Profile_Default.data",
	},
)];

/// `(from, to)` relative to the app's folder.
fn profile_copies(
	restored: &[LocalFile],
	folders: &[String],
	dir: &str,
	file: &str,
) -> Vec<(String, String)> {
	let Some((source, from)) = restored.iter().find_map(|f| {
		let folder = f.relative.strip_prefix(&format!("{dir}/"))?;
		let folder = folder.strip_suffix(&format!("/{file}"))?;
		(!folder.contains('/')).then(|| (folder, f.relative.clone()))
	}) else {
		return Vec::new();
	};
	folders
		.iter()
		.filter(|folder| folder.as_str() != source)
		.map(|folder| (from.clone(), format!("{dir}/{folder}/{file}")))
		.collect()
}

/// Best effort: a failure here is logged and the restore still counts.
async fn apply_fixups(device: &Device, packages: [&str; 2], dest: &str, restored: &[LocalFile]) {
	let q = |s: &str| shell_words::quote(s).into_owned();
	for (package, fixup) in FIXUPS {
		if !packages.contains(package) {
			continue;
		}
		match fixup {
			Fixup::ProfileFolders { dir, file } => {
				let folders: Vec<String> = match device.list_dir(&format!("{dest}/{dir}")).await {
					Ok(entries) => entries
						.into_iter()
						.filter(|e| e.is_dir)
						.map(|e| e.name)
						.collect(),
					Err(e) => {
						tracing::warn!(%package, "no profile folders to copy the save into: {e}");
						continue;
					}
				};
				for (from, to) in profile_copies(restored, &folders, dir, file) {
					let (from, to) = (format!("{dest}/{from}"), format!("{dest}/{to}"));
					match device
						.shell(&format!("cp -f {} {}", q(&from), q(&to)))
						.await
					{
						Ok(out) if out.success() => {
							// A file cp creates belongs to shell, so the game can't open it otherwise.
							let _ = device
								.shell(&format!("chmod o+rw {} 2>/dev/null", q(&to)))
								.await;
							tracing::info!(%package, %to, "save copied into the profile folder");
						}
						Ok(out) => {
							tracing::warn!(%package, %to, "couldn't copy the save: {}", out.stderr.trim());
						}
						Err(e) => tracing::warn!(%package, %to, "couldn't copy the save: {e}"),
					}
				}
			}
		}
	}
}

/// Names that carry the package (Unity's `shared_prefs/<package>.v2.playerprefs.xml`)
/// get the new one in a temporary folder of links, without old caches.
struct Staged {
	original: PathBuf,
	temp: Option<PathBuf>,
}

impl Staged {
	fn new(dir: &Path, old: &str, new: &str) -> Result<Self, SaveError> {
		let unchanged = Self {
			original: dir.to_path_buf(),
			temp: None,
		};
		let files = crate::adb::list_files(dir).map_err(io_err(dir))?;
		let mut changed = false;
		let renamed: Vec<(PathBuf, String)> = files
			.into_iter()
			.filter_map(|f| {
				if is_rebuilt(&f.relative) {
					changed = true;
					return None;
				}
				let relative = (old != new)
					.then(|| crate::rename::rename_value(&f.relative, old, new))
					.flatten();
				match relative {
					Some(relative) => {
						changed = true;
						Some((f.path, relative))
					}
					None => Some((f.path, f.relative)),
				}
			})
			.collect();
		if !changed {
			return Ok(unchanged);
		}
		let stamp = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.map_or(0, |d| d.as_nanos());
		let temp = std::env::temp_dir().join(format!(
			"quest-sideloader-restore-{}-{stamp}",
			std::process::id()
		));
		let staged = Self {
			original: dir.to_path_buf(),
			temp: Some(temp.clone()),
		};
		for (path, relative) in renamed {
			let dest = temp.join(&relative);
			if let Some(parent) = dest.parent() {
				std::fs::create_dir_all(parent).map_err(io_err(parent))?;
			}
			if std::fs::hard_link(&path, &dest).is_err() {
				std::fs::copy(&path, &dest).map_err(io_err(&dest))?;
			}
		}
		Ok(staged)
	}

	fn path(&self) -> &Path {
		self.temp.as_deref().unwrap_or(&self.original)
	}
}

impl Drop for Staged {
	fn drop(&mut self) {
		if let Some(temp) = &self.temp {
			let _ = std::fs::remove_dir_all(temp);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::adb::AdbServer;

	#[test]
	fn rebuilt_folders() {
		assert!(is_rebuilt("cache/a.bin"));
		assert!(is_rebuilt("files/il2cpp/Metadata/global-metadata.dat"));
		assert!(is_rebuilt("files/il2cpp/unity.ver"));
		assert!(is_rebuilt("files/x/VulkanProgramBinaryCache/pso.bin"));
		assert!(is_rebuilt("files/UnityCache/gpucache/data_0"));
		assert!(is_rebuilt("files/vulkan_pso_cache.bin"));
		assert!(is_rebuilt("CacheFile.txt"));
		assert!(!is_rebuilt("cache"));
		assert!(!is_rebuilt("files/il2cpp.sav"));
		assert!(!is_rebuilt("files/SaveData/il2cpp/slot1.sav"));
		assert!(!is_rebuilt("files/SaveData/slot1.sav"));
	}

	#[test]
	fn restore_leaves_out_caches_from_old_backups() {
		let dir = tempfile::tempdir().unwrap();
		let data = dir.path().join("data");
		std::fs::create_dir_all(data.join("files/il2cpp/Metadata")).unwrap();
		std::fs::create_dir_all(data.join("files/SaveData")).unwrap();
		std::fs::write(
			data.join("files/il2cpp/Metadata/global-metadata.dat"),
			b"old",
		)
		.unwrap();
		std::fs::write(data.join("files/SaveData/slot1.sav"), b"save").unwrap();

		let staged = Staged::new(&data, "com.a.b", "com.a.b").unwrap();
		assert_ne!(staged.path(), data);
		assert_eq!(
			std::fs::read(staged.path().join("files/SaveData/slot1.sav")).unwrap(),
			b"save"
		);
		assert!(!staged.path().join("files/il2cpp").exists());

		std::fs::remove_dir_all(data.join("files/il2cpp")).unwrap();
		let plain = Staged::new(&data, "com.a.b", "com.a.b").unwrap();
		assert_eq!(plain.path(), data);
	}

	#[test]
	fn profile_folder_copies() {
		let file = |relative: &str| LocalFile {
			path: PathBuf::new(),
			relative: relative.into(),
			size: 1,
		};
		let restored = [
			file("files/settings.json"),
			file("files/Profiles/Oculus/111/Profile_Default.data"),
		];
		let folders = ["111".to_owned(), "222".to_owned()];
		assert_eq!(
			profile_copies(
				&restored,
				&folders,
				"files/Profiles/Oculus",
				"Profile_Default.data"
			),
			[(
				"files/Profiles/Oculus/111/Profile_Default.data".to_owned(),
				"files/Profiles/Oculus/222/Profile_Default.data".to_owned()
			)]
		);
		assert!(
			profile_copies(
				&restored[..1],
				&folders,
				"files/Profiles/Oculus",
				"Profile_Default.data"
			)
			.is_empty()
		);
	}

	fn write_backup(root: &Path, package: &str, created: u64) {
		let dir = root.join(package).join(created.to_string());
		std::fs::create_dir_all(dir.join(DATA_DIR)).unwrap();
		let meta = BackupMeta {
			package: package.into(),
			name: package.into(),
			version_code: Some(1),
			created,
			files: 1,
			bytes: 3,
			private_files: 0,
			skipped: Vec::new(),
		};
		std::fs::write(dir.join(META_FILE), serde_json::to_vec(&meta).unwrap()).unwrap();
	}

	#[test]
	fn lists_newest_first_and_skips_partial() {
		let dir = tempfile::tempdir().unwrap();
		write_backup(dir.path(), "com.a.b", 100);
		write_backup(dir.path(), "com.a.b", 300);
		write_backup(dir.path(), "com.c.d", 200);
		std::fs::create_dir_all(dir.path().join("com.a.b/.400.partial")).unwrap();
		let created: Vec<_> = list(dir.path()).iter().map(|b| b.meta.created).collect();
		assert_eq!(created, [300, 200, 100]);
		delete(&list(dir.path())[0]).unwrap();
		assert_eq!(list(dir.path()).len(), 2);
		assert!(list(&dir.path().join("missing")).is_empty());
	}

	#[tokio::test(flavor = "multi_thread")]
	async fn backs_up_and_restores_through_adb() {
		let fake = crate::adb::testing::FakeAdb::start().await;
		fake.recorded.lock().unwrap().device_files = vec![
			(
				"/sdcard/Android/data/com.a.b/files/save.dat".into(),
				b"save".to_vec(),
			),
			(
				"/sdcard/Android/data/com.a.b/cache/junk.bin".into(),
				b"junk".to_vec(),
			),
			// Where `run-as ... tar` would have copied the private data.
			(
				"/sdcard/backup_tmp-com.a.b/shared_prefs/prefs.xml".into(),
				b"<x/>".to_vec(),
			),
			(
				"/sdcard/backup_tmp-com.a.b/shared_prefs/com.a.b.v2.playerprefs.xml".into(),
				b"<prefs/>".to_vec(),
			),
			(
				"/sdcard/backup_tmp-com.a.b/code_cache/x.dex".into(),
				b"dex".to_vec(),
			),
		];
		let device = AdbServer::with_port(Some("/no/adb".into()), fake.port).device("SER1");
		let dir = tempfile::tempdir().unwrap();

		let backup = back_up(&device, dir.path(), "com.a.b", "Game", Some(5), &|_| {})
			.await
			.unwrap();
		assert_eq!((backup.meta.files, backup.meta.private_files), (3, 2));
		assert_eq!(
			std::fs::read(backup.dir.join("data/files/save.dat")).unwrap(),
			b"save"
		);
		assert_eq!(
			std::fs::read(backup.dir.join("data_private/shared_prefs/prefs.xml")).unwrap(),
			b"<x/>"
		);
		assert!(
			!backup.dir.join("data/cache").exists(),
			"caches are skipped"
		);
		assert!(!backup.dir.join("data_private/code_cache").exists());
		assert_eq!(list(dir.path()), std::slice::from_ref(&backup));
		{
			let rec = fake.recorded.lock().unwrap();
			assert!(
				rec.shell
					.iter()
					.any(|c| c.contains("run-as com.a.b tar -cf -"))
			);
			assert_eq!(
				rec.shell.last().unwrap(),
				"rm -rf /sdcard/backup_tmp-com.a.b",
				"scratch folder removed"
			);
		}

		restore(&device, &backup, "com.a.b", &|_| {}).await.unwrap();
		{
			let rec = fake.recorded.lock().unwrap();
			let mut pushed: Vec<_> = rec.pushed.iter().map(|(p, _)| p.clone()).collect();
			pushed.sort();
			assert_eq!(
				pushed,
				[
					"/sdcard/Android/data/com.a.b/files/save.dat",
					"/sdcard/restore_tmp-com.a.b/shared_prefs/com.a.b.v2.playerprefs.xml",
					"/sdcard/restore_tmp-com.a.b/shared_prefs/prefs.xml"
				]
			);
			assert!(
				rec.shell
					.iter()
					.any(|c| c.contains("| run-as com.a.b tar -xf - -C /data/data/com.a.b"))
			);
			assert_eq!(
				rec.shell.last().unwrap(),
				"rm -rf /sdcard/restore_tmp-com.a.b"
			);
		}

		fake.recorded.lock().unwrap().pushed.clear();
		restore(&device, &backup, "com.a.b.copy", &|_| {})
			.await
			.unwrap();
		{
			let rec = fake.recorded.lock().unwrap();
			let mut pushed: Vec<_> = rec.pushed.iter().map(|(p, _)| p.clone()).collect();
			pushed.sort();
			assert_eq!(
				pushed,
				[
					"/sdcard/Android/data/com.a.b.copy/files/save.dat",
					"/sdcard/restore_tmp-com.a.b.copy/shared_prefs/com.a.b.copy.v2.playerprefs.xml",
					"/sdcard/restore_tmp-com.a.b.copy/shared_prefs/prefs.xml"
				]
			);
			assert!(
				rec.shell
					.iter()
					.any(|c| c
						.contains("| run-as com.a.b.copy tar -xf - -C /data/data/com.a.b.copy"))
			);
		}

		// Files only the app may read are left out, the rest is still saved;
		// Unreal's shader cache isn't even tried.
		{
			let mut rec = fake.recorded.lock().unwrap();
			rec.device_files.push((
				"/sdcard/Android/data/com.a.b/files/locked.bin".into(),
				b"x".to_vec(),
			));
			rec.device_files.push((
				"/sdcard/Android/data/com.a.b/files/VulkanProgramBinaryCache/pso.bin".into(),
				b"x".to_vec(),
			));
			rec.device_files.push((
				"/sdcard/Android/data/com.a.b/files/il2cpp/Metadata/global-metadata.dat".into(),
				b"x".to_vec(),
			));
			rec.unreadable = vec!["/sdcard/Android/data/com.a.b/files/locked.bin".into()];
		}
		// With run-as the app reads its own locked file for us.
		let full = back_up(&device, dir.path(), "com.a.b", "Game", Some(5), &|_| {})
			.await
			.unwrap();
		assert!(full.meta.skipped.is_empty());
		assert_eq!(
			std::fs::read(full.dir.join("data/files/locked.bin")).unwrap(),
			b"x"
		);
		assert!(
			!full
				.dir
				.join("data/files/VulkanProgramBinaryCache")
				.exists()
		);
		assert!(!full.dir.join("data/files/il2cpp").exists());

		fake.recorded.lock().unwrap().run_as_refused = true;
		let partial = back_up(&device, dir.path(), "com.a.b", "Game", Some(5), &|_| {})
			.await
			.unwrap();
		assert_eq!(
			partial.meta.skipped,
			["/sdcard/Android/data/com.a.b/files/locked.bin"]
		);
		assert!(partial.dir.join("data/files/save.dat").exists());
		assert!(!partial.dir.join("data/files/locked.bin").exists());

		{
			let mut rec = fake.recorded.lock().unwrap();
			rec.device_files
				.retain(|(path, _)| path.ends_with("/locked.bin"));
		}
		let err = back_up(&device, dir.path(), "com.a.b", "Game", Some(5), &|_| {})
			.await
			.unwrap_err();
		assert!(matches!(err, SaveError::Unreadable(_)), "{err:?}");

		{
			let mut rec = fake.recorded.lock().unwrap();
			rec.run_as_refused = false;
			rec.headset_full = true;
		}
		let err = back_up(&device, dir.path(), "com.a.b", "Game", Some(5), &|_| {})
			.await
			.unwrap_err();
		assert!(matches!(err, SaveError::HeadsetFull), "{err:?}");
		let err = restore(&device, &backup, "com.a.b", &|_| {})
			.await
			.unwrap_err();
		assert!(matches!(err, SaveError::HeadsetFull), "{err:?}");

		fake.recorded.lock().unwrap().headset_full = false;
		fake.recorded.lock().unwrap().device_files.clear();
		let err = back_up(&device, dir.path(), "com.empty.x", "Empty", None, &|_| {})
			.await
			.unwrap_err();
		assert!(matches!(err, SaveError::NothingToBackUp(_)));
	}
}
