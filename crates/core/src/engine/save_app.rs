//! Copying an installed app from the headset to a folder on the computer, as
//! a release folder that installs again. Only reads from the headset.

use rust_i18n::t;
use std::path::{Path, PathBuf};

use super::EventSink;
use super::task::{TaskEntry, TaskId, TaskKind, TaskSnapshot, TaskState, Tracker};
use crate::adb::Device;

pub(super) struct SaveApp {
	pub id: TaskId,
	pub device: Device,
	pub package: String,
	pub name: String,
	pub version_code: Option<u64>,
	pub dest: PathBuf,
	pub with_saves: bool,
	pub sink: EventSink,
}

pub(super) fn spawn(job: SaveApp) -> TaskEntry {
	let tracker = Tracker::new(
		TaskSnapshot {
			id: job.id,
			kind: TaskKind::SaveApp,
			serial: Some(job.device.serial().to_owned()),
			title: job.name.clone(),
			stage: t!("task.queued").into_owned(),
			progress: None,
			detail: None,
			state: TaskState::Running,
			warnings: Vec::new(),
			output: None,
			conflict: None,
			broken_stream: None,
		},
		job.sink.clone(),
	);
	let task_tracker = tracker.clone();
	let handle = tokio::spawn(async move {
		let dir = free_dir(&job.dest, &folder_title(&job.name, job.version_code));
		let result =
			super::contribute::pull_app(&job.device, &job.package, &dir, 1, &task_tracker).await;
		if result.is_ok() && job.with_saves {
			bundle_saves(&job, &dir, &task_tracker).await;
		}
		match result {
			Ok(_) => task_tracker.finish(
				TaskState::Done,
				Some(t!("save.done").into_owned()),
				Some(dir),
			),
			Err(e) => {
				tracing::error!("saving {} failed: {e}", job.package);
				let _ = tokio::fs::remove_dir_all(&dir).await;
				task_tracker.finish(TaskState::Failed(e), None, None);
			}
		}
	});
	TaskEntry {
		abort: Some(handle.abort_handle()),
		review: None,
		tracker,
		release: None,
	}
}

/// A failed backup leaves a warning; the app itself is saved either way.
async fn bundle_saves(job: &SaveApp, dir: &Path, tracker: &Tracker) {
	tracker.stage(t!("save.saves"));
	let progress = |n| tracker.bytes(n, None);
	let result = crate::saves::back_up(
		&job.device,
		&dir.join(crate::saves::BUNDLED_DIR),
		&job.package,
		&job.name,
		job.version_code,
		&progress,
	)
	.await;
	let warning = match result {
		Ok(_) => return,
		Err(crate::saves::SaveError::NothingToBackUp(_)) => t!("save.no_saves").into_owned(),
		Err(e) => t!("save.saves_failed", error = e).into_owned(),
	};
	tracker.report(crate::sideload::run::Update::Warning(warning));
}

fn folder_title(name: &str, version_code: Option<u64>) -> String {
	let title = match version_code {
		Some(code) => format!("{name} v{code}"),
		None => name.to_owned(),
	};
	super::downloads::folder_name(&title)
}

/// `dest/title`, or `dest/title (2)` and so on when that is taken.
fn free_dir(dest: &Path, title: &str) -> PathBuf {
	let mut dir = dest.join(title);
	let mut n = 2;
	while dir.exists() {
		dir = dest.join(format!("{title} ({n})"));
		n += 1;
	}
	dir
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn picks_a_free_folder() {
		let dir = tempfile::tempdir().unwrap();
		assert_eq!(folder_title("Game: VR", Some(5)), "Game_ VR v5");
		assert_eq!(free_dir(dir.path(), "G v5"), dir.path().join("G v5"));
		std::fs::create_dir(dir.path().join("G v5")).unwrap();
		assert_eq!(free_dir(dir.path(), "G v5"), dir.path().join("G v5 (2)"));
	}
}
