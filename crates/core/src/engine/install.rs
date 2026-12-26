use rust_i18n::t;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use tokio::sync::{Mutex, oneshot};

use super::task::{
	BrokenStream, SignatureConflict, TaskEntry, TaskKind, TaskSnapshot, TaskState, TempDir,
	Tracker, blocking_with_cancel,
};
use super::{Event, EventSink};
use crate::adb::Device;
use crate::sideload::run;
use crate::sideload::script::{self, ScriptAnalysis};
use crate::sideload::{InstallPlan, SideloadError, Source, extract_zip, io_err};

pub use super::task::TaskId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDecision {
	RunAll,
	SafeOnly,
	Cancel,
}

/// One installation at a time per headset: parallel package installs and
/// pushes to the same device only slow each other down.
#[derive(Default, Clone)]
pub(super) struct DeviceLocks(Arc<StdMutex<HashMap<String, Arc<Mutex<()>>>>>);

impl DeviceLocks {
	fn get(&self, serial: &str) -> Arc<Mutex<()>> {
		let mut map = self.0.lock().expect("device locks poisoned");
		map.entry(serial.to_owned()).or_default().clone()
	}
}

#[derive(Clone)]
pub(super) struct InstallContext {
	pub id: TaskId,
	pub device: Device,
	/// Scratch space for unpacking ZIPs.
	pub work_dir: PathBuf,
	pub locks: DeviceLocks,
	pub sink: EventSink,
	/// Name the task after the APK's label; downloads keep the catalog name.
	pub title_from_files: bool,
	/// `None` skips that: turned off, or the caller backed them up already.
	pub backups: Option<PathBuf>,
	pub streaming: bool,
}

fn file_title(path: &Path) -> String {
	path.file_name().map_or_else(
		|| path.display().to_string(),
		|n| n.to_string_lossy().into_owned(),
	)
}

pub(super) fn spawn(ctx: InstallContext, source: PathBuf, remove_source: bool) -> TaskEntry {
	let (review_tx, review_rx) = oneshot::channel();
	let tracker = Tracker::new(
		TaskSnapshot {
			id: ctx.id,
			kind: TaskKind::Install,
			serial: Some(ctx.device.serial().to_owned()),
			title: file_title(&source),
			stage: t!("task.queued").into_owned(),
			progress: None,
			detail: None,
			state: TaskState::Running,
			warnings: Vec::new(),
			output: None,
			conflict: None,
			broken_stream: None,
		},
		ctx.sink.clone(),
	);
	let task_tracker = tracker.clone();
	let handle = tokio::spawn(async move {
		let result = install_from(&ctx, &source, &task_tracker, review_rx).await;
		if result.is_ok() && remove_source {
			remove_release(&source, &task_tracker).await;
		}
		if result.is_err() && remove_source {
			task_tracker.update(|s| s.keep_removing_source(), true);
		}
		finish_install(&ctx, &task_tracker, result);
	});
	TaskEntry {
		abort: Some(handle.abort_handle()),
		review: Some(review_tx),
		tracker,
		release: None,
	}
}

pub(super) async fn remove_release(source: &Path, tracker: &Tracker) {
	let dir = source.to_path_buf();
	let removed = tokio::task::spawn_blocking(move || {
		if dir.is_dir() {
			std::fs::remove_dir_all(&dir)
		} else {
			std::fs::remove_file(&dir)
		}
	})
	.await;
	let error = match removed {
		Ok(Ok(())) => return,
		Ok(Err(e)) => e.to_string(),
		Err(e) => e.to_string(),
	};
	tracker.report(run::Update::Warning(
		t!("dl.remove_failed", error = error).into_owned(),
	));
}

pub(super) fn finish_install(
	ctx: &InstallContext,
	tracker: &Tracker,
	result: Result<(), SideloadError>,
) {
	match result {
		Ok(()) => {
			tracker.finish(
				TaskState::Done,
				Some(t!("task.installed").into_owned()),
				None,
			);
			super::devices::spawn_fetch_info(ctx.device.clone(), ctx.sink.clone());
		}
		Err(SideloadError::Cancelled) => tracker.finish(
			TaskState::Cancelled,
			Some(t!("task.cancelled").into_owned()),
			None,
		),
		Err(e) => {
			tracing::error!("install failed: {e}");
			tracker.finish(TaskState::Failed(e.to_string()), None, None);
		}
	}
}

pub(super) async fn blocking<T: Send + 'static>(
	f: impl FnOnce() -> Result<T, SideloadError> + Send + 'static,
) -> Result<T, SideloadError> {
	tokio::task::spawn_blocking(f)
		.await
		.map_err(|e| SideloadError::Io {
			path: PathBuf::new(),
			source: std::io::Error::other(e.to_string()),
		})?
}

/// Asks for an install.txt review through `review` when the script needs one.
pub(super) async fn install_from(
	ctx: &InstallContext,
	source: &Path,
	tracker: &Arc<Tracker>,
	review: oneshot::Receiver<ReviewDecision>,
) -> Result<(), SideloadError> {
	tracker.stage(t!("inst.reading"));
	let source_path = source.to_path_buf();
	let source = {
		let path = source.to_path_buf();
		blocking(move || Source::classify(&path)).await?
	};

	let mut _temp = None;
	let plan = match source {
		Source::Apk(path) => {
			blocking(move || InstallPlan::from_apk(&path)?.with_script_beside(&path)).await?
		}
		Source::Folder(path) => blocking(move || InstallPlan::from_folder(&path)).await?,
		Source::Zip(path) => {
			tracker.stage(t!("inst.extracting"));
			let dest = ctx.work_dir.join(format!("task-{}", ctx.id));
			_temp = Some(TempDir(dest.clone()));
			blocking(move || {
				extract_zip(&path, &dest)?;
				InstallPlan::from_folder(&dest)
			})
			.await?
		}
	};
	if ctx.title_from_files {
		let title = plan.title.clone();
		tracker.update(|s| s.title = title, true);
	}

	let actions = match &plan.script {
		None => None,
		Some(script_path) => {
			let analysis = read_script(script_path, &plan).await?;
			let allow_suspicious = if analysis.needs_review() {
				tracker.update(
					|s| {
						s.state = TaskState::AwaitingReview;
						s.stage = t!("inst.review").into_owned();
					},
					true,
				);
				ctx.sink.emit(Event::ScriptReview {
					task: ctx.id,
					title: plan.title.clone(),
					analysis: analysis.clone(),
				});
				let decision = review.await.unwrap_or(ReviewDecision::Cancel);
				tracker.update(|s| s.state = TaskState::Running, true);
				match decision {
					ReviewDecision::RunAll => true,
					ReviewDecision::SafeOnly => false,
					ReviewDecision::Cancel => return Err(SideloadError::Cancelled),
				}
			} else {
				false
			};
			Some(analysis.actions(allow_suspicious))
		}
	};

	if plan.script.is_some() {
		unpack_side_archives(&plan.root, tracker).await?;
	}

	let lock = ctx.locks.get(ctx.device.serial());
	let _guard = match lock.try_lock() {
		Ok(guard) => guard,
		Err(_) => {
			tracker.stage(t!("inst.waiting"));
			lock.lock().await
		}
	};

	if let Some(root) = &ctx.backups {
		if let Some(package) = plan.package() {
			back_up_before_update(ctx, tracker, root, package, &plan.title).await;
		}
		if let Some(actions) = &actions {
			let actions = actions.clone();
			let mut touched =
				blocking(move || Ok(script::touched_saves(actions.iter().map(|(_, a)| a)))).await?;
			touched.retain(|p| Some(p.as_str()) != plan.package());
			back_up_touched(ctx, tracker, root, &touched).await?;
		}
	}

	// Checked before the install, which would make every game look installed.
	let bundled = match plan.package() {
		Some(package) => {
			let (root, package) = (plan.root.clone(), package.to_owned());
			blocking(move || Ok(bundled_saves(&root, &package))).await?
		}
		None => None,
	};
	let fresh = match (&bundled, plan.package()) {
		(Some(_), Some(package)) => ctx.device.apk_path(package).await.is_err(),
		_ => false,
	};

	let report = |u| tracker.report(u);
	let result = match actions {
		Some(actions) => run::run_script(&ctx.device, &actions, ctx.streaming, &report).await,
		None => run::run_default(&ctx.device, &plan, ctx.streaming, &report).await,
	};
	match result {
		Err(SideloadError::Adb(crate::adb::AdbError::InstallFailed(message)))
			if message.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") =>
		{
			let package = plan.package().unwrap_or_default().to_owned();
			let conflict = SignatureConflict {
				package: package.clone(),
				source: source_path,
				streaming: ctx.streaming,
				remove_after: false,
			};
			tracker.update(|s| s.conflict = Some(conflict), true);
			Err(SideloadError::Adb(crate::adb::AdbError::InstallFailed(
				t!("inst.signature", package = package).into_owned(),
			)))
		}
		Err(e @ SideloadError::Adb(crate::adb::AdbError::StreamBroken(_))) => {
			let broken = BrokenStream {
				source: source_path,
				remove_after: false,
			};
			tracker.update(|s| s.broken_stream = Some(broken), true);
			Err(e)
		}
		Ok(()) => {
			if let (Some(backup), Some(package)) = (bundled, plan.package()) {
				use_bundled_saves(ctx, tracker, backup, package, fresh).await;
			}
			Ok(())
		}
		other => other,
	}
}

/// The newest backup of `package` in the folder's `saves`, from "move whole".
fn bundled_saves(root: &Path, package: &str) -> Option<crate::saves::Backup> {
	crate::saves::list(&root.join(crate::saves::BUNDLED_DIR))
		.into_iter()
		.filter(|b| b.meta.package == package)
		.max_by_key(|b| b.meta.created)
}

/// A game that was already on the headset keeps its own progress; the saves
/// that came along go to the backups instead, to restore by hand.
async fn use_bundled_saves(
	ctx: &InstallContext,
	tracker: &Tracker,
	backup: crate::saves::Backup,
	package: &str,
	fresh: bool,
) {
	if fresh {
		tracker.stage(t!("inst.restoring_saves"));
		let progress = |n| tracker.bytes(n, Some(backup.meta.bytes));
		if let Err(e) = crate::saves::restore(&ctx.device, &backup, package, &progress).await {
			tracker.report(run::Update::Warning(
				t!("inst.saves_not_restored", error = e).into_owned(),
			));
		}
		return;
	}
	let Some(root) = &ctx.backups else {
		tracker.report(run::Update::Warning(t!("inst.saves_skipped").into_owned()));
		return;
	};
	let target = root
		.join(&backup.meta.package)
		.join(backup.meta.created.to_string());
	let from = backup.dir.clone();
	let copy_to = target.clone();
	let copied = blocking(move || {
		if !copy_to.exists() {
			copy_dir(&from, &copy_to).map_err(|source| SideloadError::Io {
				path: copy_to.clone(),
				source,
			})?;
		}
		Ok(())
	})
	.await;
	match copied {
		Ok(()) => {
			ctx.sink.emit(Event::BackupsChanged);
			tracker.report(run::Update::Warning(
				t!("inst.saves_to_backups").into_owned(),
			));
		}
		Err(e) => tracker.report(run::Update::Warning(
			t!("inst.saves_not_restored", error = e).into_owned(),
		)),
	}
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
	std::fs::create_dir_all(to)?;
	for entry in std::fs::read_dir(from)? {
		let entry = entry?;
		let target = to.join(entry.file_name());
		if entry.file_type()?.is_dir() {
			copy_dir(&entry.path(), &target)?;
		} else {
			std::fs::copy(entry.path(), &target)?;
		}
	}
	Ok(())
}

/// A failed backup only leaves a warning.
async fn back_up_before_update(
	ctx: &InstallContext,
	tracker: &Tracker,
	root: &Path,
	package: &str,
	title: &str,
) {
	let installed = match ctx.device.third_party_packages().await {
		Ok(packages) => packages.into_iter().find(|p| p.name == package),
		Err(_) => None,
	};
	let Some(installed) = installed else {
		return;
	};
	tracker.stage(t!("inst.backing_up"));
	let progress = |n| tracker.bytes(n, None);
	match crate::saves::back_up(
		&ctx.device,
		root,
		package,
		title,
		installed.version_code,
		&progress,
	)
	.await
	{
		Ok(_) => ctx.sink.emit(Event::BackupsChanged),
		Err(crate::saves::SaveError::NothingToBackUp(_)) => {}
		Err(e) => tracker.report(run::Update::Warning(
			t!("inst.backup_failed", error = e).into_owned(),
		)),
	}
}

/// Saves of other games the script changes. A patch can replace them whole, so
/// unlike an update it doesn't run without the backup.
async fn back_up_touched(
	ctx: &InstallContext,
	tracker: &Tracker,
	root: &Path,
	packages: &[String],
) -> Result<(), SideloadError> {
	if packages.is_empty() {
		return Ok(());
	}
	let installed = ctx.device.third_party_packages().await?;
	for app in installed.iter().filter(|p| packages.contains(&p.name)) {
		tracker.stage(t!("inst.backing_up"));
		let progress = |n| tracker.bytes(n, None);
		match crate::saves::back_up(
			&ctx.device,
			root,
			&app.name,
			&app.name,
			app.version_code,
			&progress,
		)
		.await
		{
			Ok(_) => ctx.sink.emit(Event::BackupsChanged),
			Err(crate::saves::SaveError::NothingToBackUp(_)) => {}
			Err(e) => {
				return Err(SideloadError::Backup {
					package: app.name.clone(),
					message: e.to_string(),
				});
			}
		}
	}
	Ok(())
}

/// Unpacks a `_data.7z` next to install.txt in folders installed by hand; mirror
/// downloads are unpacked already. The archives stay.
async fn unpack_side_archives(root: &Path, tracker: &Arc<Tracker>) -> Result<(), SideloadError> {
	let root = root.to_path_buf();
	let archives = {
		let root = root.clone();
		blocking(move || {
			let entries = std::fs::read_dir(&root).map_err(io_err(&root))?;
			Ok(entries
				.filter_map(|e| e.ok())
				.map(|e| e.path())
				.filter(|p| {
					p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("7z"))
				})
				.collect::<Vec<_>>())
		})
		.await?
	};
	for archive in archives {
		let name = archive
			.file_name()
			.unwrap_or_default()
			.to_string_lossy()
			.into_owned();
		tracker.stage(t!("inst.unpacking", name = name));
		let (volume, root, tracker) = (archive.clone(), root.clone(), tracker.clone());
		let result = blocking_with_cancel(move |cancel| {
			let progress = |done: u64, total: u64| tracker.bytes(done, Some(total));
			crate::archive::extract_7z(&[volume], &root, None, &progress, cancel)
		})
		.await
		.map_err(|e| SideloadError::Zip {
			path: archive.clone(),
			message: e.to_string(),
		})?;
		result.map_err(|e| SideloadError::Zip {
			path: archive.clone(),
			message: match e {
				crate::archive::ArchiveError::WrongPassword => {
					t!("inst.data_password").into_owned()
				}
				other => other.to_string(),
			},
		})?;
	}
	Ok(())
}

async fn read_script(path: &Path, plan: &InstallPlan) -> Result<ScriptAnalysis, SideloadError> {
	let bytes = tokio::fs::read(path).await.map_err(io_err(path))?;
	let text = String::from_utf8_lossy(&bytes);
	Ok(script::analyze(&text, &plan.root, plan.package()))
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, Instant};

	use super::*;
	use crate::adb::testing::FakeAdb;
	use crate::engine::{Command, Engine};
	use crate::paths::AppPaths;
	use crate::settings::Settings;

	fn wait_for<T>(engine: &Engine, mut pick: impl FnMut(Event) -> Option<T>) -> T {
		let deadline = Instant::now() + Duration::from_secs(10);
		loop {
			assert!(Instant::now() < deadline, "expected event did not arrive");
			if let Some(found) = engine.poll_events().find_map(&mut pick) {
				return found;
			}
			std::thread::sleep(Duration::from_millis(10));
		}
	}

	fn finished_state(engine: &Engine, id: TaskId) -> TaskState {
		wait_for(engine, |e| match e {
			Event::TaskUpdated(s) if s.id == id && s.state.is_finished() => Some(s.state),
			_ => None,
		})
	}

	struct Setup {
		_dir: tempfile::TempDir,
		release: PathBuf,
		fake: FakeAdb,
		engine: Engine,
		_rt: tokio::runtime::Runtime,
	}

	fn setup(script: &str) -> Setup {
		let rt = tokio::runtime::Runtime::new().unwrap();
		let fake = rt.block_on(FakeAdb::start());
		let dir = tempfile::tempdir().unwrap();
		let release = dir.path().join("Game");
		std::fs::create_dir_all(release.join("com.example.game")).unwrap();
		std::fs::write(release.join("com.example.game/main.obb"), b"obb data").unwrap();
		std::fs::write(release.join("install.txt"), script).unwrap();

		let paths = AppPaths::under(dir.path().join("app"));
		let engine = Engine::start_with_adb_port(
			paths.clone(),
			Settings::defaults_for(&paths),
			Arc::new(|| {}),
			fake.port,
		)
		.unwrap();
		Setup {
			_dir: dir,
			release,
			fake,
			engine,
			_rt: rt,
		}
	}

	const SCRIPT: &str = "adb push com.example.game /sdcard/Android/obb/\n\
		adb shell settings put global x 1\n\
		adb reboot\n";

	#[test]
	fn review_safe_only_skips_suspicious_lines() {
		let s = setup(SCRIPT);
		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.clone(),
			streaming: true,
		});
		let (id, analysis) = wait_for(&s.engine, |e| match e {
			Event::ScriptReview { task, analysis, .. } => Some((task, analysis)),
			_ => None,
		});
		assert_eq!(analysis.package.as_deref(), Some("com.example.game"));
		s.engine.send(Command::ReviewScript {
			task: id,
			decision: ReviewDecision::SafeOnly,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Done);

		let rec = s.fake.recorded.lock().unwrap();
		assert_eq!(
			rec.pushed,
			[(
				"/sdcard/Android/obb/com.example.game/main.obb".to_owned(),
				b"obb data".to_vec()
			)]
		);
		assert!(
			!rec.shell.iter().any(|c| c.contains("settings")),
			"{:?}",
			rec.shell
		);
	}

	#[test]
	fn review_run_all_runs_suspicious_but_not_blocked() {
		let s = setup(SCRIPT);
		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.clone(),
			streaming: true,
		});
		let id = wait_for(&s.engine, |e| match e {
			Event::ScriptReview { task, .. } => Some(task),
			_ => None,
		});
		s.engine.send(Command::ReviewScript {
			task: id,
			decision: ReviewDecision::RunAll,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Done);
		let rec = s.fake.recorded.lock().unwrap();
		assert!(rec.shell.iter().any(|c| c == "settings put global x 1"));
		assert!(!rec.shell.iter().any(|c| c.contains("reboot")));
	}

	#[test]
	fn push_targets_follow_adb_rules() {
		let s = setup(
			"adb push com.example.game/main.obb /sdcard/Android/obb/com.example.game/main.obb\n\
			adb push com.example.game /sdcard/Android/obb/com.example.game\n\
			adb push com.example.game/main.obb /sdcard/Android/data/com.example.game/files/x.obb\n",
		);
		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.clone(),
			streaming: true,
		});
		let id = wait_for(&s.engine, |e| match e {
			Event::TaskUpdated(t) => Some(t.id),
			_ => None,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Done);
		let rec = s.fake.recorded.lock().unwrap();
		let paths: Vec<_> = rec.pushed.iter().map(|(p, _)| p.as_str()).collect();
		assert_eq!(
			paths,
			[
				"/sdcard/Android/obb/com.example.game/main.obb",
				"/sdcard/Android/obb/com.example.game/main.obb",
				"/sdcard/Android/data/com.example.game/files/x.obb",
			]
		);
	}

	#[test]
	fn broken_stream_can_be_retried_without_streaming() {
		let s = setup("adb install game.pkg\n");
		// Not named .apk, so planning doesn't try to parse it as one.
		std::fs::write(s.release.join("game.pkg"), b"apk bytes here").unwrap();
		s.fake.recorded.lock().unwrap().break_streams = true;
		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.clone(),
			streaming: true,
		});
		let failed = wait_for(&s.engine, |e| match e {
			Event::TaskUpdated(t) if t.state.is_finished() => Some(t),
			_ => None,
		});
		assert!(matches!(failed.state, TaskState::Failed(_)), "{failed:?}");
		let broken = failed.broken_stream.expect("broken stream is reported");
		assert_eq!(broken.source, s.release);

		s.engine.send(Command::RetryWithoutStreaming {
			serial: "SER1".into(),
			source: broken.source,
			remove_source: false,
		});
		let id = wait_for(&s.engine, |e| match e {
			Event::TaskUpdated(t) if t.id != failed.id => Some(t.id),
			_ => None,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Done);
		let rec = s.fake.recorded.lock().unwrap();
		assert_eq!(rec.installs, [b"apk bytes here".len()]);
		let install = rec
			.shell
			.iter()
			.find(|c| c.starts_with("pm install -r -g /data/local/tmp/"))
			.expect("installed from the copy");
		let copy = install.trim_start_matches("pm install -r -g ");
		assert!(
			rec.shell.contains(&format!("rm -f {copy}")),
			"{:?}",
			rec.shell
		);
		assert!(s.release.is_dir(), "the user's folder stays");
	}

	#[test]
	fn patch_with_an_empty_apk_backs_up_the_saves_it_replaces() {
		const SAVE: &str = "/sdcard/Android/data/com.other.game/files/PlayerData.dat";
		let s = setup("adb push android /sdcard/\n");
		std::fs::remove_dir_all(s.release.join("com.example.game")).unwrap();
		std::fs::write(s.release.join("com.other.game.apk"), b"").unwrap();
		let files = s.release.join("android/data/com.other.game/files");
		std::fs::create_dir_all(&files).unwrap();
		std::fs::write(files.join("PlayerData.dat"), b"clean").unwrap();
		{
			let mut rec = s.fake.recorded.lock().unwrap();
			rec.installed = vec![("com.other.game".into(), 7)];
			rec.device_files = vec![(SAVE.into(), b"progress".to_vec())];
			rec.run_as_refused = true;
		}

		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.clone(),
			streaming: true,
		});
		let id = wait_for(&s.engine, |e| match e {
			Event::ScriptReview { task, .. } => Some(task),
			_ => None,
		});
		s.engine.send(Command::ReviewScript {
			task: id,
			decision: ReviewDecision::RunAll,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Done);

		let root = AppPaths::under(s._dir.path().join("app")).backups_dir();
		let backups = crate::saves::list(&root);
		assert_eq!(backups.len(), 1);
		assert_eq!(backups[0].meta.package, "com.other.game");
		assert_eq!(backups[0].meta.bytes, b"progress".len() as u64);
		assert_eq!(
			s.fake.recorded.lock().unwrap().pushed,
			[(
				"/sdcard/android/data/com.other.game/files/PlayerData.dat".to_owned(),
				b"clean".to_vec()
			)]
		);
	}

	#[test]
	fn old_obb_is_removed_before_the_new_one() {
		let s = setup("");
		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.join("com.example.game"),
			streaming: true,
		});
		let id = wait_for(&s.engine, |e| match e {
			Event::TaskUpdated(t) => Some(t.id),
			_ => None,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Done);
		let rec = s.fake.recorded.lock().unwrap();
		let position = |start: &str| rec.shell.iter().position(|c| c.starts_with(start));
		let removed = position("rm -rf /sdcard/Android/obb/com.example.game");
		let moved = position("mkdir -p /sdcard/Android/obb ");
		assert!(removed.is_some() && removed < moved, "{:?}", rec.shell);
	}

	#[test]
	fn cancel_during_review_runs_nothing() {
		let s = setup(SCRIPT);
		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.clone(),
			streaming: true,
		});
		let id = wait_for(&s.engine, |e| match e {
			Event::ScriptReview { task, .. } => Some(task),
			_ => None,
		});
		s.engine.send(Command::ReviewScript {
			task: id,
			decision: ReviewDecision::Cancel,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Cancelled);
		assert!(s.fake.recorded.lock().unwrap().pushed.is_empty());
	}

	#[test]
	fn safe_script_runs_without_review() {
		let s = setup("adb push com.example.game /sdcard/Android/obb/\n");
		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.clone(),
			streaming: true,
		});
		let id = wait_for(&s.engine, |e| match e {
			Event::ScriptReview { .. } => panic!("safe script must not ask for review"),
			Event::TaskUpdated(t) => Some(t.id),
			_ => None,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Done);
		assert_eq!(s.fake.recorded.lock().unwrap().pushed.len(), 1);
	}

	#[test]
	fn side_archive_is_unpacked_before_the_script() {
		let s = setup("adb push extra.bin /sdcard/Android/data/com.example.game/files/extra.bin\n");
		let packed = s.release.parent().unwrap().join("packed");
		std::fs::create_dir_all(&packed).unwrap();
		std::fs::write(packed.join("extra.bin"), b"payload").unwrap();
		sevenz_rust2::compress_to_path(&packed, s.release.join("_data.7z")).unwrap();

		s.engine.send(Command::Install {
			serial: "SER1".into(),
			path: s.release.clone(),
			streaming: true,
		});
		let id = wait_for(&s.engine, |e| match e {
			Event::TaskUpdated(t) => Some(t.id),
			_ => None,
		});
		assert_eq!(finished_state(&s.engine, id), TaskState::Done);
		let rec = s.fake.recorded.lock().unwrap();
		assert_eq!(
			rec.pushed,
			[(
				"/sdcard/Android/data/com.example.game/files/extra.bin".to_owned(),
				b"payload".to_vec()
			)]
		);
		assert!(
			s.release.join("_data.7z").is_file(),
			"the user's archive stays"
		);
	}
}
