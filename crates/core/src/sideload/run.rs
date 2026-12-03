use rust_i18n::t;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::script::Action;
use super::{InstallPlan, SideloadError, io_err};
use crate::adb::{Device, list_files};

const SHELL_TIMEOUT: Duration = Duration::from_secs(300);

pub enum Update {
	Stage(String),
	Bytes { done: u64, total: u64 },
	Warning(String),
}

pub type Reporter<'a> = &'a (dyn Fn(Update) + Send + Sync);

struct ByteCounter<'a> {
	done: AtomicU64,
	total: u64,
	report: Reporter<'a>,
}

impl ByteCounter<'_> {
	fn add(&self, n: u64) {
		let done = self.done.fetch_add(n, Ordering::Relaxed) + n;
		(self.report)(Update::Bytes {
			done,
			total: self.total,
		});
	}
}

fn file_name(path: &Path) -> String {
	path.file_name().map_or_else(
		|| path.display().to_string(),
		|n| n.to_string_lossy().into_owned(),
	)
}

pub async fn run_default(
	device: &Device,
	plan: &InstallPlan,
	streaming: bool,
	report: Reporter<'_>,
) -> Result<(), SideloadError> {
	let counter = ByteCounter {
		done: AtomicU64::new(0),
		total: plan.default_steps_bytes(),
		report,
	};
	let progress = |n| counter.add(n);
	for apk in &plan.apks {
		report(Update::Stage(
			t!("run.installing", name = file_name(&apk.path)).into_owned(),
		));
		device.install_apk(&apk.path, streaming, &progress).await?;
	}
	for obb in &plan.obbs {
		// OBB names contain the version, so old files would stay next to the new.
		device.remove_dir(&obb.remote_dir()).await?;
		report(Update::Stage(
			t!("run.copying_obb", package = obb.package).into_owned(),
		));
		device.push(&obb.path, &obb.remote_dir(), &progress).await?;
	}
	Ok(())
}

fn local_size(path: &Path) -> Result<u64, SideloadError> {
	let metadata = std::fs::metadata(path).map_err(io_err(path))?;
	if metadata.is_dir() {
		Ok(list_files(path)
			.map_err(io_err(path))?
			.iter()
			.map(|f| f.size)
			.sum())
	} else {
		Ok(metadata.len())
	}
}

/// Like `adb push`, except that a folder pushed onto a same-named folder is merged
/// into it instead of nested (`obb/com.game/com.game`), which no game expects.
async fn push_target(device: &Device, local: &Path, remote: &str) -> Result<String, SideloadError> {
	let name = file_name(local);
	let same_name = remote.rsplit('/').next() == Some(name.as_str());
	if local.is_dir() && same_name {
		return Ok(remote.to_owned());
	}
	if device.is_dir(remote).await? {
		Ok(format!("{}/{name}", remote.trim_end_matches('/')))
	} else {
		Ok(remote.to_owned())
	}
}

/// Failed installs and pushes stop the script; failed shell commands are only
/// reported, as release scripts often clean up paths that don't exist.
pub async fn run_script(
	device: &Device,
	actions: &[(usize, Action)],
	streaming: bool,
	report: Reporter<'_>,
) -> Result<(), SideloadError> {
	let mut total = 0;
	for (line, action) in actions {
		if let Action::Install { apk: path } | Action::Push { local: path, .. } = action {
			if !path.exists() {
				return Err(SideloadError::Script {
					line: *line,
					message: t!("run.missing", path = path.display()).into_owned(),
				});
			}
			total += local_size(path)?;
		}
	}
	let counter = ByteCounter {
		done: AtomicU64::new(0),
		total,
		report,
	};
	let progress = |n| counter.add(n);
	let step_count = actions.len();

	for (step, (line, action)) in actions.iter().enumerate() {
		let prefix = t!("run.step", n = step + 1, total = step_count);
		match action {
			Action::Install { apk } => {
				report(Update::Stage(
					t!("run.step_installing", step = prefix, name = file_name(apk)).into_owned(),
				));
				device.install_apk(apk, streaming, &progress).await?;
			}
			Action::Push { local, remote } => {
				report(Update::Stage(
					t!("run.step_copying", step = prefix, name = file_name(local)).into_owned(),
				));
				let target = push_target(device, local, remote).await?;
				device.push(local, &target, &progress).await?;
			}
			Action::Uninstall { package } => {
				report(Update::Stage(
					t!("run.step_uninstalling", step = prefix, package = package).into_owned(),
				));
				let command = format!("pm uninstall {}", shell_words::quote(package));
				let out = device.shell_with_timeout(&command, SHELL_TIMEOUT).await?;
				if !out.success() {
					report(Update::Warning(
						t!(
							"run.uninstall_failed",
							line = line,
							detail = out.stdout.trim()
						)
						.into_owned(),
					));
				}
			}
			Action::Shell { command } => {
				report(Update::Stage(format!("{prefix}: {command}")));
				let out = device.shell_with_timeout(command, SHELL_TIMEOUT).await?;
				if !out.success() {
					let detail = if out.stderr.trim().is_empty() {
						out.stdout.trim()
					} else {
						out.stderr.trim()
					};
					report(Update::Warning(
						t!(
							"run.command_failed",
							line = line,
							command = command,
							detail = detail
						)
						.into_owned(),
					));
				}
			}
		}
	}
	Ok(())
}
