use std::path::{Path, PathBuf};
use std::time::Duration;

use rust_i18n::t;

use super::{AdbError, Device};

/// Copying a big folder on the headset's own storage takes a while.
const PASTE_TIMEOUT: Duration = Duration::from_secs(3600);

/// Where the file manager starts; nothing outside it can be deleted.
pub const STORAGE_ROOT: &str = "/sdcard";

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
		self.shell_ok(&format!("mkdir {}", shell_words::quote(&path)))
			.await
			.map(drop)
	}

	/// An existing `to` is never replaced.
	pub async fn rename_in(&self, dir: &str, from: &str, to: &str) -> Result<(), AdbError> {
		let source = checked_target(dir, from)?;
		let target = checked_target(dir, to)?;
		let out = self
			.shell(&format!(
				"[ -e {target} ] && exit 3; mv {source} {target}",
				source = shell_words::quote(&source),
				target = shell_words::quote(&target),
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
		let mut checks = Vec::new();
		let mut commands = Vec::new();
		for path in paths {
			let path = path.trim_end_matches('/');
			let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
			if !in_storage(path) || path == STORAGE_ROOT || !in_storage(dir) {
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
			let target = shell_words::quote(&join(dir, name)).into_owned();
			let quoted_name = shell_words::quote(name).into_owned();
			checks.push(format!(
				"[ -e {target} ] && {{ echo {quoted_name}; exit 3; }}"
			));
			let source = shell_words::quote(path);
			commands.push(if copy {
				format!("cp -R {source} {target}")
			} else {
				format!("mv {source} {target}")
			});
		}
		if commands.is_empty() {
			return Ok(());
		}
		let script = format!("{}; {}", checks.join("; "), commands.join(" && "));
		let out = self.shell_with_timeout(&script, PASTE_TIMEOUT).await?;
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
		if let Some(bad) = paths
			.iter()
			.find(|p| !in_storage(p) || p.trim_end_matches('/') == STORAGE_ROOT)
		{
			return Err(AdbError::Protocol(format!("refusing to delete {bad}")));
		}
		let quoted: Vec<_> = paths.iter().map(|p| shell_words::quote(p)).collect();
		self.shell_ok(&format!("rm -rf {}", quoted.join(" ")))
			.await
			.map(drop)
	}
}

fn checked_target(dir: &str, name: &str) -> Result<String, AdbError> {
	if !valid_name(name) || !in_storage(dir) {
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
	fn names() {
		assert!(valid_name("New folder"));
		assert!(!valid_name(""));
		assert!(!valid_name(".."));
		assert!(!valid_name("a/b"));
	}
}
