use std::path::{Path, PathBuf};
use std::time::Duration;

use rust_i18n::t;

use super::{AdbError, Device};

/// Copying a big folder on the headset's own storage takes a while.
const PASTE_TIMEOUT: Duration = Duration::from_secs(3600);

/// Where the file manager starts; outside it only root may change anything.
pub const STORAGE_ROOT: &str = "/sdcard";
/// Bigger files are rarely edited by hand and slow to show.
const TEXT_LIMIT: u64 = 2 * 1024 * 1024;
/// Root uploads wait here, where adb's file transfer may write.
const UPLOAD_STAGING: &str = "/data/local/tmp/qsr-upload";
/// Folders the system lives in: never deleted, moved or renamed, even by root.
const GUARDED: &[&str] = &[
	STORAGE_ROOT,
	"/data/adb",
	"/data/app",
	"/data/data",
	"/data/local",
	"/data/local/tmp",
	"/data/media",
	"/data/media/0",
	"/data/misc",
	"/data/system",
	"/data/system/users",
	"/data/system/users/0",
	"/data/system_ce",
	"/data/system_de",
	"/data/user",
	"/data/user/0",
	"/data/user_de",
	"/data/user_de/0",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
	pub name: String,
	pub is_dir: bool,
	pub size: u64,
	/// Unix seconds.
	pub modified: u64,
	pub mode: String,
	/// User and group names, or ids where the headset has no name for them.
	pub owner: String,
	pub group: String,
}

/// `path` is `/sdcard` or inside it, with no `..` to climb out.
pub fn in_storage(path: &str) -> bool {
	let path = path.trim_end_matches('/');
	(path == STORAGE_ROOT || path.starts_with(&format!("{STORAGE_ROOT}/")))
		&& !path.split('/').any(|part| part == "..")
}

/// Absolute, with no `..` to climb out.
pub fn valid_path(path: &str) -> bool {
	path.starts_with('/') && !path.contains('\0') && !path.split('/').any(|part| part == "..")
}

/// May be deleted, moved or renamed: not a top-level folder and not one the
/// system lives in.
pub fn removable(path: &str) -> bool {
	let path = path.trim_end_matches('/');
	valid_path(path) && path.matches('/').count() >= 2 && !GUARDED.contains(&path)
}

/// Games keep some saves as gzipped JSON; the editor shows them unpacked.
pub fn gzipped(path: &str) -> bool {
	path.to_ascii_lowercase().ends_with(".gz")
}

/// Differs for every job, so jobs running at once don't share files.
fn job_id() -> String {
	static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
	let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
	format!("{}-{n}", std::process::id())
}

/// A local file of its own for each write: two editors may save at once.
pub(crate) fn temp_text_file(prefix: &str) -> std::path::PathBuf {
	std::env::temp_dir().join(format!("{prefix}-{}.txt", job_id()))
}

/// Makes `staging`, and drops what cancelled uploads left behind a day ago.
fn prepare_staging(staging: &str) -> String {
	format!(
		"find /data/local/tmp -maxdepth 1 -name 'qsr-upload*' -mmin +1440 -exec rm -rf {{}} + 2>/dev/null; \
		rm -rf {staging}; mkdir -p {staging}"
	)
}

/// Where `local`, one of [`temp_text_file`], waits on the headset.
pub(crate) fn staged_text_file(local: &Path) -> String {
	let name = local.file_name().unwrap_or_default().to_string_lossy();
	format!("/data/local/tmp/{name}")
}

/// The device command that prints `path` as text.
pub(crate) fn cat_text(path: &str) -> String {
	let q = shell_words::quote(path);
	if gzipped(path) {
		format!("gzip -dc {q}")
	} else {
		format!("cat {q}")
	}
}

/// What goes into the file for `text`: packed again for a gzipped one.
pub(crate) fn file_bytes(path: &str, text: &str) -> std::io::Result<Vec<u8>> {
	if !gzipped(path) {
		return Ok(text.as_bytes().to_vec());
	}
	use std::io::Write;
	let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
	encoder.write_all(text.as_bytes())?;
	encoder.finish()
}

/// A single file or folder name, not a path.
pub fn valid_name(name: &str) -> bool {
	!name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

pub fn join(dir: &str, name: &str) -> String {
	format!("{}/{name}", dir.trim_end_matches('/'))
}

/// `stat -L -c '%F/%s/%Y/%A/%U/%G/%n'` lines.
fn parse_listing(text: &str) -> Vec<RemoteEntry> {
	text.lines()
		.filter_map(|line| {
			let mut parts = line.splitn(7, '/');
			let kind = parts.next()?;
			let size = parts.next()?.parse().ok()?;
			let modified = parts.next()?.parse().ok()?;
			let mode = parts.next()?.trim().to_owned();
			let owner = parts.next()?.trim().to_owned();
			let group = parts.next()?.trim().to_owned();
			let name = parts.next()?.rsplit('/').next()?;
			if name.is_empty() {
				return None;
			}
			Some(RemoteEntry {
				name: name.to_owned(),
				is_dir: kind == "directory",
				size,
				modified,
				mode,
				owner,
				group,
			})
		})
		.collect()
}

impl Device {
	/// Folders first, then by name.
	pub async fn list_dir(&self, dir: &str) -> Result<Vec<RemoteEntry>, AdbError> {
		let quoted = shell_words::quote(dir);
		// -H: /sdcard itself is a symlink. -L: show linked folders as folders.
		let command = format!(
			"find -H {quoted} -mindepth 1 -maxdepth 1 -exec stat -L -c '%F/%s/%Y/%A/%U/%G/%n' {{}} +"
		);
		let out = self
			.shell(&self.outside_storage(dir, &command).await?)
			.await?;
		let mut entries = parse_listing(&out.stdout);
		if entries.is_empty() && !out.success() && !out.stderr.trim().is_empty() {
			return Err(AdbError::Server(out.stderr.trim().to_owned()));
		}
		entries.sort_by(|a, b| {
			b.is_dir
				.cmp(&a.is_dir)
				.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
		});
		Ok(entries)
	}

	/// Every regular file under `paths` (files or folders) paired with where
	/// it goes under `dest`, and the total size.
	pub async fn pull_plan(
		&self,
		paths: &[String],
		dest: &Path,
	) -> Result<(Vec<(String, PathBuf)>, u64), AdbError> {
		let mut plan = Vec::new();
		let mut total = 0;
		for path in paths {
			let path = path.trim_end_matches('/');
			let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
			let command = format!(
				"find -H {} -type f -exec stat -c '%s %n' {{}} +",
				shell_words::quote(path)
			);
			let out = self
				.shell(&self.outside_storage(path, &command).await?)
				.await?;
			for line in out.stdout.lines() {
				let Some((size, file)) = line.split_once(' ') else {
					continue;
				};
				let Some(relative) = file.strip_prefix(parent) else {
					continue;
				};
				let mut local = dest.to_path_buf();
				local.extend(
					relative
						.split('/')
						.filter(|p| !p.is_empty() && *p != "." && *p != ".."),
				);
				total += size.parse::<u64>().unwrap_or(0);
				plan.push((file.to_owned(), local));
			}
		}
		Ok((plan, total))
	}

	/// Outside `/sdcard` only root may look, and only to read.
	async fn outside_storage(&self, path: &str, command: &str) -> Result<String, AdbError> {
		if in_storage(path) {
			Ok(command.to_owned())
		} else if self.has_root().await {
			Ok(super::su(command))
		} else {
			Err(AdbError::Server(
				rust_i18n::t!("err.root_needed").into_owned(),
			))
		}
	}

	/// Whether a change touching `paths` runs as root: only outside `/sdcard`,
	/// and only when root works.
	async fn writes_as_root(&self, paths: &[&str]) -> Result<bool, AdbError> {
		if paths.iter().all(|p| in_storage(p)) {
			Ok(false)
		} else if self.has_root().await {
			Ok(true)
		} else {
			Err(AdbError::Server(t!("err.root_needed").into_owned()))
		}
	}

	/// A text file for the editor. Inside `/sdcard` the shell reads it, and root
	/// only when the shell may not; outside it only root can.
	pub async fn read_text(&self, path: &str) -> Result<String, AdbError> {
		if !valid_path(path) {
			return Err(AdbError::Protocol(format!("refusing to read {path}")));
		}
		let script = |path: &str| {
			let q = shell_words::quote(path);
			format!(
				"s=$(stat -L -c %s {q}) || exit 1; [ \"$s\" -le {TEXT_LIMIT} ] || exit 4; {}",
				cat_text(path)
			)
		};
		let mut out = if in_storage(path) {
			self.shell(&script(path)).await?
		} else {
			self.shell(&self.outside_storage(path, &script(path)).await?)
				.await?
		};
		if !out.success() && out.exit_code != Some(4) && in_storage(path) && self.has_root().await {
			out = self
				.shell(&super::su(&script(&super::root_path(path))))
				.await?;
		}
		match out.exit_code {
			Some(0) if out.stdout.contains('\0') => {
				Err(AdbError::Server(t!("edit.binary").into_owned()))
			}
			Some(0) => Ok(out.stdout),
			Some(4) => Err(AdbError::Server(
				t!("edit.too_big", size = crate::format_bytes(TEXT_LIMIT)).into_owned(),
			)),
			_ => Err(AdbError::Server(
				[out.stderr.trim(), out.stdout.trim()].concat(),
			)),
		}
	}

	/// Writes `text` over `path` the way an upload would, then reads it back.
	pub async fn write_text(&self, path: &str, text: &str) -> Result<(), AdbError> {
		let path = path.trim_end_matches('/');
		let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
		if !removable(path) {
			return Err(AdbError::Protocol(format!("refusing to write {path}")));
		}
		let local = temp_text_file("qsr-text");
		let bytes = file_bytes(path, text).map_err(|source| AdbError::LocalIo {
			path: local.clone(),
			source,
		})?;
		tokio::fs::write(&local, bytes)
			.await
			.map_err(|source| AdbError::LocalIo {
				path: local.clone(),
				source,
			})?;
		let mut written = self.overwrite(&local, path).await;
		if let Err(e) = &written {
			tracing::info!("couldn't overwrite {path} in place ({e}), replacing it");
			written = self.push_as_root(&local, dir, name, &|_| {}).await;
		}
		let _ = tokio::fs::remove_file(&local).await;
		written?;
		if self.read_text(path).await? != text {
			return Err(AdbError::Server(t!("edit.not_written").into_owned()));
		}
		Ok(())
	}

	/// Pours `local` into the existing file at `path`: it stays the same file,
	/// with its owner, group, mode and label. As root only when the shell may
	/// not; fails for a file that isn't there yet.
	pub(crate) async fn overwrite(&self, local: &Path, path: &str) -> Result<(), AdbError> {
		let staged = staged_text_file(local);
		self.push(local, &staged, &|_| {}).await?;
		let script = |path: &str| {
			let q = shell_words::quote(path);
			format!("[ -f {q} ] && cat {staged} > {q}")
		};
		let mut out = self.shell(&script(path)).await?;
		if !out.success() && self.has_root().await {
			out = self
				.shell(&super::su(&script(&super::root_path(path))))
				.await?;
		}
		let _ = self.shell(&format!("rm -f {staged}")).await;
		if out.success() {
			Ok(())
		} else {
			Err(AdbError::Server(
				[out.stderr.trim(), out.stdout.trim()].concat(),
			))
		}
	}

	/// Root uploads land in a staging folder first, then root copies them into
	/// place. An existing file is deleted and created again, since on Quest
	/// root may not overwrite system files; it keeps its owner, mode and label.
	pub async fn push_as_root(
		&self,
		local: &Path,
		dir: &str,
		name: &str,
		progress: super::Progress<'_>,
	) -> Result<(), AdbError> {
		if !valid_name(name) || !valid_path(dir) {
			return Err(AdbError::Protocol(format!(
				"refusing to touch {dir}/{name}"
			)));
		}
		if !self.writes_as_root(&[dir]).await? {
			return self.push(local, &join(dir, name), progress).await;
		}
		let staging = format!("{UPLOAD_STAGING}-{}", job_id());
		let staged = join(&staging, name);
		self.shell(&prepare_staging(&staging)).await?;
		let pushed = self.push(local, &staged, progress).await;
		let result = match pushed {
			Ok(()) => self.place_staged(&staged, dir, name).await,
			Err(e) => Err(e),
		};
		let _ = self.shell(&super::su(&format!("rm -rf {staging}"))).await;
		result
	}

	async fn place_staged(&self, staged: &str, dir: &str, name: &str) -> Result<(), AdbError> {
		let dir = super::root_path(dir);
		let script = format!(
			"s={s}; d={d}; t={t}; \
			if [ -d \"$s\" ]; then \
				mkdir -p \"$t\" && cp -R \"$s/.\" \"$t/\" && chown -R \"$(stat -c %u:%g \"$d\")\" \"$t\" && restorecon -R \"$t\"; \
			elif [ -e \"$t\" ]; then \
				o=$(stat -c %u:%g \"$t\") && m=$(stat -c %a \"$t\") && c=$(ls -Zd \"$t\" | cut -d ' ' -f 1) && \
				rm -f \"$t\" && cp \"$s\" \"$t\" && chown \"$o\" \"$t\" && chmod \"$m\" \"$t\" && \
				{{ chcon \"$c\" \"$t\" || restorecon \"$t\"; }}; \
			else \
				cp \"$s\" \"$t\" && chown \"$(stat -c %u:%g \"$d\")\" \"$t\" && restorecon \"$t\"; \
			fi",
			s = shell_words::quote(staged),
			d = shell_words::quote(&dir),
			t = shell_words::quote(&join(&dir, name)),
		);
		let out = self
			.shell_with_timeout(&super::su(&script), PASTE_TIMEOUT)
			.await?;
		if out.success() {
			Ok(())
		} else {
			Err(AdbError::Server(
				t!(
					"adb.command_failed",
					command = "cp",
					detail = [out.stderr.trim(), out.stdout.trim()].concat()
				)
				.into_owned(),
			))
		}
	}

	/// `command` as root, or as is inside `/sdcard`.
	fn wrap(root: bool, command: String) -> String {
		if root { super::su(&command) } else { command }
	}

	/// Root's view of `path` when running as root.
	fn view(root: bool, path: &str) -> String {
		if root {
			super::root_path(path)
		} else {
			path.to_owned()
		}
	}

	/// Root reads what adb's file transfer may not, one file at a time.
	/// Returns the files it couldn't read either.
	pub async fn pull_with_root(
		&self,
		files: &[(String, PathBuf)],
		progress: super::Progress<'_>,
	) -> Vec<String> {
		if files.is_empty() || !self.has_root().await {
			return files.iter().map(|(remote, _)| remote.clone()).collect();
		}
		let mut failed = Vec::new();
		for (remote, local) in files {
			if let Some(parent) = local.parent() {
				let _ = tokio::fs::create_dir_all(parent).await;
			}
			let command = super::su(&format!(
				"cat {}",
				shell_words::quote(&super::root_path(remote))
			));
			match self.shell_to_file(&command, local).await {
				Ok((Some(0), _)) => {
					progress(tokio::fs::metadata(local).await.map_or(0, |m| m.len()));
				}
				result => {
					tracing::warn!("root couldn't read {remote}: {result:?}");
					let _ = tokio::fs::remove_file(local).await;
					failed.push(remote.clone());
				}
			}
		}
		failed
	}

	pub async fn make_dir(&self, dir: &str, name: &str) -> Result<(), AdbError> {
		let path = checked_target(dir, name)?;
		let root = self.writes_as_root(&[dir]).await?;
		let path = shell_words::quote(&Self::view(root, &path)).into_owned();
		let command = if root {
			// A new folder belongs to whoever owns the one it is in.
			let dir = shell_words::quote(&Self::view(root, dir)).into_owned();
			format!("mkdir {path} && chown \"$(stat -c %u:%g {dir})\" {path} && restorecon {path}")
		} else {
			format!("mkdir {path}")
		};
		self.shell_ok(&Self::wrap(root, command)).await.map(drop)
	}

	/// An existing `to` is never replaced.
	pub async fn rename_in(&self, dir: &str, from: &str, to: &str) -> Result<(), AdbError> {
		let source = checked_target(dir, from)?;
		let target = checked_target(dir, to)?;
		if !removable(&source) {
			return Err(AdbError::Protocol(format!("refusing to rename {source}")));
		}
		let root = self.writes_as_root(&[dir]).await?;
		let out = self
			.shell(&Self::wrap(
				root,
				format!(
					"[ -e {target} ] && exit 3; mv {source} {target}",
					source = shell_words::quote(&Self::view(root, &source)),
					target = shell_words::quote(&Self::view(root, &target)),
				),
			))
			.await?;
		match out.exit_code {
			Some(0) => Ok(()),
			Some(3) => Err(AdbError::Server(
				t!("adb.name_taken", name = to).into_owned(),
			)),
			_ => Err(AdbError::Server(
				t!(
					"adb.command_failed",
					command = "mv",
					detail = out.stderr.trim()
				)
				.into_owned(),
			)),
		}
	}

	/// Copies or moves into `dir`. Nothing starts if a name is taken there or
	/// `dir` is inside one of `paths`.
	pub async fn paste_into(
		&self,
		paths: &[String],
		dir: &str,
		copy: bool,
	) -> Result<(), AdbError> {
		let dir = dir.trim_end_matches('/');
		let dir = if dir.is_empty() { "/" } else { dir };
		let mut involved: Vec<&str> = paths.iter().map(String::as_str).collect();
		involved.push(dir);
		let root = self.writes_as_root(&involved).await?;
		let at = |path: &str| shell_words::quote(&Self::view(root, path)).into_owned();
		let mut checks = Vec::new();
		let mut commands = Vec::new();
		for path in paths {
			let path = path.trim_end_matches('/');
			let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
			let source_ok = if copy {
				valid_path(path) && path != STORAGE_ROOT
			} else {
				removable(path)
			};
			if !source_ok || !valid_path(dir) || !valid_name(name) {
				return Err(AdbError::Protocol(format!("refusing to touch {path}")));
			}
			if dir == path || dir.starts_with(&format!("{path}/")) {
				return Err(AdbError::Server(
					t!("adb.paste_into_itself", name = name).into_owned(),
				));
			}
			// Moving within the same folder changes nothing.
			if !copy && parent == dir {
				continue;
			}
			let target = at(&join(dir, name));
			let quoted_name = shell_words::quote(name).into_owned();
			checks.push(format!(
				"[ -e {target} ] && {{ echo {quoted_name}; exit 3; }}"
			));
			let source = at(path);
			commands.push(if copy {
				format!("cp -R {source} {target}")
			} else {
				format!("mv {source} {target}")
			});
			// Root's copies would belong to root; they take the new folder's owner.
			if root {
				commands.push(format!(
					"chown -R \"$(stat -c %u:%g {dir})\" {target} && restorecon -R {target}",
					dir = at(dir)
				));
			}
		}
		if commands.is_empty() {
			return Ok(());
		}
		let script = format!("{}; {}", checks.join("; "), commands.join(" && "));
		let out = self
			.shell_with_timeout(&Self::wrap(root, script), PASTE_TIMEOUT)
			.await?;
		match out.exit_code {
			Some(0) => Ok(()),
			Some(3) => Err(AdbError::Server(
				t!("adb.name_taken", name = out.stdout.trim()).into_owned(),
			)),
			_ => Err(AdbError::Server(
				t!(
					"adb.command_failed",
					command = if copy { "cp" } else { "mv" },
					detail = out.stderr.trim()
				)
				.into_owned(),
			)),
		}
	}

	pub async fn remove_paths(&self, paths: &[String]) -> Result<(), AdbError> {
		if let Some(bad) = paths.iter().find(|p| !removable(p)) {
			return Err(AdbError::Protocol(format!("refusing to delete {bad}")));
		}
		let involved: Vec<&str> = paths.iter().map(String::as_str).collect();
		let root = self.writes_as_root(&involved).await?;
		let quoted: Vec<_> = paths
			.iter()
			.map(|p| shell_words::quote(&Self::view(root, p)).into_owned())
			.collect();
		self.shell_ok(&Self::wrap(root, format!("rm -rf {}", quoted.join(" "))))
			.await
			.map(drop)
	}
}

fn checked_target(dir: &str, name: &str) -> Result<String, AdbError> {
	if !valid_name(name) || !valid_path(dir) {
		return Err(AdbError::Protocol(format!(
			"refusing to touch {dir}/{name}"
		)));
	}
	Ok(join(dir, name))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_stat_lines() {
		let text = "directory/3452/1700000000/drwxrwx--x/root/everybody//sdcard/Oculus\n\
			regular file/1024/1700000100/-rw-rw----/u0_a123/media_rw//sdcard/a b.txt\n\
			regular empty file/0/1700000200/-rw-rw-rw-/10123/1078//sdcard/empty\n\
			garbage\n";
		assert_eq!(
			parse_listing(text),
			[
				RemoteEntry {
					name: "Oculus".into(),
					is_dir: true,
					size: 3452,
					modified: 1_700_000_000,
					mode: "drwxrwx--x".into(),
					owner: "root".into(),
					group: "everybody".into(),
				},
				RemoteEntry {
					name: "a b.txt".into(),
					is_dir: false,
					size: 1024,
					modified: 1_700_000_100,
					mode: "-rw-rw----".into(),
					owner: "u0_a123".into(),
					group: "media_rw".into(),
				},
				RemoteEntry {
					name: "empty".into(),
					is_dir: false,
					size: 0,
					modified: 1_700_000_200,
					mode: "-rw-rw-rw-".into(),
					owner: "10123".into(),
					group: "1078".into(),
				},
			]
		);
	}

	#[test]
	fn storage_bounds() {
		assert!(in_storage("/sdcard"));
		assert!(in_storage("/sdcard/Oculus/Screenshots/"));
		assert!(!in_storage("/sdcardx"));
		assert!(!in_storage("/sdcard/../system"));
		assert!(!in_storage("/data"));
	}

	#[test]
	fn guarded_paths() {
		assert!(removable("/sdcard/Oculus"));
		assert!(removable("/data/data/com.a/files/x"));
		assert!(removable("/data/system/users/0/package-restrictions.xml"));
		assert!(!removable("/sdcard"));
		assert!(!removable("/data"));
		assert!(!removable("/data/system/"));
		assert!(!removable("/data/data"));
		assert!(!removable("/data/data/../x"));
		assert!(!removable("relative/path"));
	}

	#[test]
	fn uploads_clean_only_their_own_folder() {
		assert_ne!(job_id(), job_id());
		let script = prepare_staging("/data/local/tmp/qsr-upload-1-2");
		assert!(script.ends_with(
			"rm -rf /data/local/tmp/qsr-upload-1-2; mkdir -p /data/local/tmp/qsr-upload-1-2"
		));
	}

	#[test]
	fn names() {
		assert!(valid_name("New folder"));
		assert!(!valid_name(""));
		assert!(!valid_name(".."));
		assert!(!valid_name("a/b"));
	}

	#[tokio::test]
	async fn writes_text_into_the_file_itself() {
		let fake = super::super::testing::FakeAdb::start().await;
		let device =
			super::super::AdbServer::with_port(Some("/no/adb".into()), fake.port).device("SER1");
		let path = "/sdcard/Android/data/com.a/files/s.json";
		fake.recorded
			.lock()
			.unwrap()
			.answer("stat -L -c %s", "{\"a\":2}");
		device.write_text(path, "{\"a\":2}").await.unwrap();
		let rec = fake.recorded.lock().unwrap();
		let [(staged, content)] = rec.pushed.as_slice() else {
			panic!("{:?}", rec.pushed);
		};
		assert!(staged.starts_with("/data/local/tmp/qsr-text-"), "{staged}");
		assert_eq!(content, b"{\"a\":2}");
		assert!(
			rec.shell
				.contains(&format!("[ -f {path} ] && cat {staged} > {path}"))
		);
		assert!(!rec.shell.iter().any(|c| c.starts_with("su ")));
	}

	#[tokio::test]
	async fn notices_a_write_that_didnt_take() {
		let fake = super::super::testing::FakeAdb::start().await;
		let device =
			super::super::AdbServer::with_port(Some("/no/adb".into()), fake.port).device("SER1");
		fake.recorded.lock().unwrap().answer("stat -L -c %s", "old");
		let result = device
			.write_text("/sdcard/Android/data/com.a/files/s.txt", "new")
			.await;
		assert!(result.is_err());
	}
}
