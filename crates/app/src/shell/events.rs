use super::*;

impl Shell {
	pub(super) fn drain_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let events: Vec<Event> = self.engine.poll_events().collect();
		for event in events {
			self.handle_event(event, window, cx);
		}
		cx.notify();
	}

	pub(super) fn handle_event(
		&mut self,
		event: Event,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		match event {
			Event::SettingsSaved(settings) => {
				crate::apply_language(settings.language);
				crate::apply_theme(&settings, window, cx);
				let for_view = settings.clone();
				let announce = self
					.settings_view
					.update(cx, |s, cx| s.on_saved(for_view, window, cx));
				let folder = settings.downloads_dir.clone();
				let for_rename = folder.clone();
				self.downloads.update(cx, |d, cx| d.set_folder(folder, cx));
				self.rename
					.update(cx, |r, cx| r.set_downloads_dir(for_rename, cx));
				self.settings = settings;
				self.sync_catalog_settings(cx);
				window.refresh();
				if announce {
					self.notify(Notification::info(t!("app.settings_saved")), window, cx);
				}
			}
			Event::SettingsSaveFailed(text) => {
				self.settings_view.update(cx, |s, cx| s.save_failed(cx));
				tracing::warn!("{text}");
				self.notify(Notification::error(brief(&text)), window, cx)
			}
			Event::AdbStatus(status) => {
				match &status {
					AdbStatus::Missing(_) if !self.adb_prompted => {
						self.adb_prompted = true;
						tools::open_adb(self.engine.clone(), window, cx);
					}
					AdbStatus::Running { .. } if std::mem::take(&mut self.reconnect) => {
						if let Some(address) = &self.last_wireless {
							self.engine.send(Command::Reconnect(address.clone()));
						}
					}
					_ => {}
				}
				self.adb = Some(status);
				self.update_installed(cx);
			}
			Event::RcloneMissing => tools::open_rclone(self.engine.clone(), window, cx),
			Event::ScriptReview {
				task,
				title,
				analysis,
			} => {
				self.reviews.push_back(PendingReview {
					task,
					title,
					analysis,
				});
				self.show_next_review(window, cx);
			}
			Event::DevicesChanged(devices) => {
				// mDNS serials (`adb-...`) can't be connected to by address.
				if let Some(device) = devices.iter().find(|d| {
					d.state == DeviceState::Online
						&& d.serial.contains(':')
						&& !d.serial.starts_with("adb-")
				}) {
					self.last_wireless = Some(device.serial.clone());
				}
				self.devices = devices;
				let online = |serial: &str| {
					self.devices
						.iter()
						.any(|d| d.serial == serial && d.state == DeviceState::Online)
				};
				if !self.selected.as_deref().is_some_and(online) {
					// The same headset over its other connection first, then any;
					// USB before Wi-Fi.
					let same = self
						.selected
						.as_deref()
						.map(|s| headset_id(&self.infos, s).to_owned());
					let mut candidates: Vec<&DeviceEntry> = self
						.devices
						.iter()
						.filter(|d| d.state == DeviceState::Online)
						.collect();
					candidates.sort_by_key(|d| d.is_wireless());
					let next = candidates
						.iter()
						.find(|d| same.as_deref() == Some(headset_id(&self.infos, &d.serial)))
						.or_else(|| candidates.first())
						.map(|d| d.serial.clone());
					self.select(next, cx);
				}
				self.update_installed(cx);
			}
			Event::DeviceInfo { serial, info } => match info {
				Ok(info) => {
					self.engine.send(Command::ReadAppLabels(serial.clone()));
					if self.selected.as_deref() == Some(serial.as_str()) {
						let info = info.clone();
						self.headset
							.update(cx, |h, cx| h.set_info(&serial, Some(info), cx));
					}
					self.infos.insert(serial, info);
					self.update_installed(cx);
				}
				Err(e) => {
					tracing::warn!("{e}");
					self.notify(Notification::error(brief(&e)), window, cx)
				}
			},
			Event::MdnsServices(result) => {
				let connected = self.device_serials();
				if let Some(dialog) = self.wifi.as_ref().and_then(WeakEntity::upgrade) {
					dialog.update(cx, |d, cx| d.set_found(result, connected, cx));
				} else {
					self.wifi = None;
				}
			}
			Event::DirListing {
				serial,
				path,
				result,
			} => {
				self.headset
					.update(cx, |h, cx| h.set_listing(&serial, &path, result, cx));
			}
			Event::SaveFiles {
				serial,
				package,
				result,
			} => {
				self.headset
					.update(cx, |h, cx| h.set_save_files(&serial, &package, result, cx));
			}
			Event::TextFile {
				serial,
				path,
				result,
			} => {
				self.headset.update(cx, |h, cx| {
					h.set_save_text(&serial, &path, result, window, cx)
				});
			}
			Event::TextFileWritten { serial, path, ok } => {
				self.headset
					.update(cx, |h, cx| h.save_written(&serial, &path, ok, cx));
			}
			Event::Leftovers { serial, result } => {
				// Removing folders frees space; the status bar and Device page show it.
				self.engine.send(Command::RefreshDevice(serial.clone()));
				self.headset
					.update(cx, |h, cx| h.set_leftovers(&serial, result, cx));
			}
			Event::AppLabels { labels, .. } => {
				self.headset.update(cx, |h, cx| h.add_labels(labels, cx));
			}
			Event::HeadsetDetails { serial, details } => {
				if let Ok((d, _)) = &details {
					self.details.insert(serial.clone(), d.clone());
				}
				self.headset
					.update(cx, |h, cx| h.set_details(&serial, details, cx));
			}
			Event::CatalogLoaded(catalog) => {
				let for_headset = catalog.clone();
				self.headset
					.update(cx, |h, cx| h.set_catalog(for_headset, cx));
				let names = catalog.as_deref().map(game_names).unwrap_or_default();
				self.settings_view
					.update(cx, |s, cx| s.set_game_names(names, cx));
				let for_downloads = catalog.clone();
				self.downloads
					.update(cx, |d, cx| d.set_catalog(for_downloads, cx));
				self.catalog.update(cx, |c, cx| c.set_catalog(catalog, cx));
			}
			Event::MirrorHealth(health) => {
				self.catalog.update(cx, |c, cx| c.set_health(health, cx));
			}
			Event::GameInfo { package, info } => {
				self.catalog
					.update(cx, |c, cx| c.set_game_info(package, info, cx));
			}
			Event::CatalogStatus(status) => {
				self.catalog.update(cx, |c, cx| c.set_status(status, cx));
			}
			Event::Backups(backups) => {
				self.headset.update(cx, |h, cx| h.set_backups(backups, cx));
			}
			Event::BackupsChanged => self.engine.send(Command::ListBackups),
			Event::AppUpdate(release) => {
				self.app_update = Some(release);
				cx.notify();
			}
			Event::AppUpdateReady(ready) => {
				self.update_ready = Some(ready);
				self.run_update(window, cx);
				cx.notify();
			}
			Event::RenameAnalysis { id, result } => {
				self.rename
					.update(cx, |r, cx| r.on_analysis(id, result, window, cx));
			}
			Event::CopyStarted { id, task } => {
				self.rename
					.update(cx, |r, cx| r.on_copy_started(id, task, cx));
			}
			Event::Inspection { id, result } => {
				self.inspector
					.update(cx, |i, cx| i.on_result(id, result, cx));
			}
			Event::Shell { id, output } => {
				self.console.update(cx, |c, cx| c.on_output(id, output, cx));
			}
			Event::Downloads(releases) => {
				self.downloads
					.update(cx, |d, cx| d.set_releases(releases, cx));
			}
			Event::TaskUpdated(task) => self.on_task(task, window, cx),
			Event::Notice(text) => self.notify(Notification::info(brief(&text)), window, cx),
			Event::Error(text) => self.notify(Notification::error(brief(&text)), window, cx),
		}
	}

	pub(super) fn on_task(
		&mut self,
		task: TaskSnapshot,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let known = self.tasks.iter().find(|t| t.id == task.id);
		let is_new = known.is_none();
		let was_finished = known.is_some_and(|t| t.state.is_finished());
		if is_new && task.kind == TaskKind::Download && !task.state.is_finished() {
			self.notify_queued(&task, window, cx);
		}
		let finished = task.state.is_finished() && !was_finished;
		if finished {
			self.forget_review(task.id, window, cx);
			self.notify_finished(&task, window);
			if let (TaskState::Failed(_), Some(broken), Some(serial)) =
				(&task.state, &task.broken_stream, &task.serial)
			{
				crate::dialogs::stream::open(
					self.engine.clone(),
					serial.clone(),
					task.title.clone(),
					broken.clone(),
					window,
					cx,
				);
			}
		}
		let for_downloads = task.clone();
		self.downloads
			.update(cx, |d, cx| d.on_task(for_downloads, cx));
		let for_panel = task.clone();
		self.tasks_view.update(cx, |t, cx| t.on_task(for_panel, cx));
		if task.kind == TaskKind::Firmware {
			let for_devices = task.clone();
			self.devices_view
				.update(cx, |d, cx| d.on_firmware_task(for_devices, cx));
		}
		if task.kind == TaskKind::Rename {
			let for_rename = task.clone();
			self.rename.update(cx, |r, cx| r.on_task(for_rename, cx));
		}
		if finished && (task.state == TaskState::Done || task.kind == TaskKind::Download) {
			// Downloads add release folders, or leave a part behind when they
			// stop; installs may remove folders.
			self.downloads.update(cx, |d, cx| d.invalidate(cx));
			if let Some(serial) = &task.serial {
				// Installs and uninstalls change the app list.
				self.engine.send(Command::RefreshDevice(serial.clone()));
				self.engine.send(Command::RefreshHeadset(serial.clone()));
			}
			if task.kind == TaskKind::Rename {
				self.reload_copies(cx);
				self.settings_view.update(cx, |s, cx| s.keys_changed(cx));
			}
		}
		if finished && task.kind == TaskKind::AppUpdate {
			self.update_downloading = false;
			cx.notify();
		}
		match self.tasks.iter_mut().find(|t| t.id == task.id) {
			Some(slot) => *slot = task,
			None => self.tasks.push(task),
		}
		self.update_title(window);
	}

	/// Copies are the packages with a key, so this follows the key folder.
	pub(super) fn reload_copies(&mut self, cx: &mut Context<Self>) {
		self.copies = KeyStore::new(self.paths.signing_dir())
			.packages()
			.into_iter()
			.collect();
		let copies = self.copies.clone();
		self.headset
			.update(cx, |h, cx| h.set_copies_and_notify(copies, cx));
		self.sync_catalog_settings(cx);
	}

	pub(super) fn notify_finished(&self, task: &TaskSnapshot, window: &Window) {
		if !self.settings.notifications || window.is_window_active() {
			return;
		}
		match &task.state {
			TaskState::Done => crate::notify::send(task.title.clone(), task.stage.clone()),
			TaskState::Failed(e) => crate::notify::send(
				t!("app.task_failed", title = task.title).into_owned(),
				e.chars().take(200).collect(),
			),
			_ => {}
		}
	}

	/// The running task's progress goes in front of the title, for the taskbar.
	pub(super) fn update_title(&mut self, window: &mut Window) {
		let base = crate::base_title(self.paths.portable_root().is_some());
		let title = match self.active_tasks().next() {
			Some(task) => match task.progress {
				Some(p) => format!("{:.0}% {} - {base}", p * 100., task.title),
				None => format!("{} - {base}", task.title),
			},
			None => base.to_owned(),
		};
		if title != self.title {
			window.set_window_title(&title);
			self.title = title;
		}
	}

	pub(super) fn show_next_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.review_open.is_some() {
			return;
		}
		let Some(next) = self.reviews.pop_front() else {
			return;
		};
		self.review_open = Some(next.task);
		let shell = cx.entity().downgrade();
		review::open(
			self.engine.clone(),
			next,
			move |window, cx| {
				let _ = shell.update(cx, |this, cx| {
					this.review_open = None;
					// The next one waits until this dialog is gone.
					cx.defer_in(window, |this, window, cx| this.show_next_review(window, cx));
				});
			},
			window,
			cx,
		);
	}

	/// The task was cancelled or failed elsewhere; its question is moot.
	pub(super) fn forget_review(
		&mut self,
		task: TaskId,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		self.reviews.retain(|r| r.task != task);
		if self.review_open == Some(task) {
			self.review_open = None;
			window.close_dialog(cx);
			self.show_next_review(window, cx);
		}
	}

	pub(super) fn show_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(release) = self.app_update.clone() else {
			return;
		};
		let shell = cx.entity().downgrade();
		let to_download = release.clone();
		crate::dialogs::app_update::open(
			release,
			move |_, cx| {
				let _ = shell.update(cx, |this, cx| {
					this.update_downloading = true;
					this.engine
						.send(Command::DownloadAppUpdate(to_download.clone()));
					cx.notify();
				});
			},
			window,
			cx,
		);
	}

	/// Closing the app stops running tasks, so the user confirms first.
	pub(super) fn run_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(ready) = self.update_ready.clone() else {
			return;
		};
		let running = self.active_tasks().count();
		if running == 0 {
			self.finish_update(&ready, window, cx);
			return;
		}
		let version = self
			.app_update
			.as_ref()
			.map(|r| r.version.clone())
			.unwrap_or_default();
		let shell = cx.entity().downgrade();
		window.open_alert_dialog(cx, move |alert, _, _| {
			let (shell, ready) = (shell.clone(), ready.clone());
			let alert = match &ready {
				ReadyUpdate::RunInstaller(_) => alert
					.title(t!("upd.busy_title").into_owned())
					.description(t!("upd.busy_text", n = running).into_owned())
					.ok_text(t!("upd.busy_ok").into_owned())
					.cancel_text(t!("common.cancel").into_owned()),
				ReadyUpdate::Restart(_) => alert
					.title(t!("upd.restart_title").into_owned())
					.description(
						t!("upd.restart_text", version = version, n = running).into_owned(),
					)
					.ok_text(t!("upd.restart_ok").into_owned())
					.cancel_text(t!("upd.restart_later").into_owned()),
			};
			alert.confirm().on_ok(move |_, window, cx| {
				let _ = shell.update(cx, |this, cx| this.finish_update(&ready, window, cx));
				true
			})
		});
	}

	fn finish_update(&mut self, ready: &ReadyUpdate, window: &mut Window, cx: &mut Context<Self>) {
		let (program, started) = match ready {
			ReadyUpdate::RunInstaller(setup) => (
				setup,
				std::process::Command::new(setup)
					.args([
						"/SILENT",
						"/SUPPRESSMSGBOXES",
						"/NORESTART",
						"/CLOSEAPPLICATIONS",
						"/relaunch=1",
					])
					.spawn(),
			),
			// The pause lets this copy exit before the new one reads the settings.
			ReadyUpdate::Restart(exe) => (
				exe,
				std::process::Command::new("sh")
					.args(["-c", "sleep 1; exec \"$0\""])
					.arg(exe)
					.spawn(),
			),
		};
		match started {
			Ok(_) => cx.quit(),
			Err(e) => {
				tracing::error!("couldn't start {}: {e}", program.display());
				let text = t!("upd.run_failed", error = e).into_owned();
				self.notify(Notification::error(text), window, cx);
			}
		}
	}
}

/// The first line, cut short; the engine already wrote the whole text to the log.
fn brief(text: &str) -> String {
	const MAX: usize = 180;
	let line = text
		.lines()
		.map(str::trim)
		.find(|l| !l.is_empty())
		.unwrap_or_default();
	let multiline = text.trim().lines().nth(1).is_some();
	if line.chars().count() <= MAX && !multiline {
		return line.to_owned();
	}
	let short: String = line.chars().take(MAX).collect();
	t!("app.see_log", text = short.trim_end()).into_owned()
}
