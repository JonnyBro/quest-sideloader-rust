use super::*;
use crate::save_edit::{Opened, Originals};

/// Runs a short headset command and reports it in the status bar.
pub(super) fn quick(
	sink: &EventSink,
	done: String,
	fut: impl std::future::Future<Output = std::result::Result<(), crate::adb::AdbError>>
	+ Send
	+ 'static,
) {
	let sink = sink.clone();
	tokio::spawn(async move {
		match fut.await {
			Ok(()) => sink.emit(Event::Notice(done)),
			Err(e) => sink.emit(Event::Error(e.to_string())),
		}
	});
}

/// The restart goes first: the pop-up shows only the first line.
fn restart_note(done: String) -> String {
	format!("{}\n{done}", t!("eng.restart_to_apply"))
}

async fn send_headset_details(device: &crate::adb::Device, sink: &EventSink) {
	let (details, usage) = tokio::join!(device.details(), device.app_usage());
	let details = match (details, usage) {
		(Ok(d), Ok(u)) => Ok((d, u)),
		(Err(e), _) | (_, Err(e)) => Err(e.to_string()),
	};
	sink.emit(Event::HeadsetDetails {
		serial: device.serial().to_owned(),
		details,
	});
}

pub(super) async fn run(
	paths: AppPaths,
	settings: Settings,
	adb_port: u16,
	mut commands: mpsc::UnboundedReceiver<Command>,
	sink: EventSink,
) {
	tracing::info!("engine started");
	crate::proxy::apply(&settings.proxy);
	crate::adb::allow_root(settings.use_root);
	let adb = AdbServer::with_port(settings.adb_path.clone(), adb_port);
	let offline = offline::OfflineApps::load(paths.offline_apps_file());
	let rooted = root_watch::RootedHeadsets::load(paths.rooted_headsets_file());
	let tracker = devices::spawn_tracker(
		adb.clone(),
		sink.clone(),
		devices::Stores {
			offline: offline.clone(),
			rooted: rooted.clone(),
		},
	);
	let mut library = library::Library::new(
		settings.rclone_path.clone(),
		paths.catalog_dir(),
		crate::mirror_key::MirrorKeys::official(Some(paths.mirror_key_file())),
		sink.clone(),
	);
	library.set_bandwidth_limit(
		settings.download_limit.bytes_per_sec(),
		settings.max_concurrent_downloads,
	);
	library.activate(settings.active_mirror().cloned());
	let (slot_tx, mut slot_rx) = mpsc::unbounded_channel();
	let (tool_tx, mut tool_rx) = mpsc::unbounded_channel::<Tool>();
	let labels = crate::app_label::LabelCache::load(
		paths.app_labels_file(),
		paths.cache_dir().join("labels"),
	);
	let info_dir = paths.game_info_dir();
	tokio::task::spawn_blocking(move || crate::catalog::prune_game_info(&info_dir));
	let mut state = State {
		paths,
		settings,
		sink,
		adb_port,
		adb,
		tracker,
		tasks: HashMap::new(),
		edited: Default::default(),
		offline,
		rooted,
		next_task: 0,
		device_locks: install::DeviceLocks::default(),
		library,
		queue: downloads::Queue::new(slot_tx),
		upload_lock: Arc::default(),
		labels: Arc::new(tokio::sync::Mutex::new(labels)),
		tool_installed: tool_tx,
		shells: HashMap::new(),
		game_info: None,
	};

	loop {
		let command = tokio::select! {
			command = commands.recv() => match command {
				Some(command) => command,
				None => break,
			},
			Some(id) = slot_rx.recv() => {
				state.queue.slot_freed(id);
				state.start_downloads();
				continue;
			}
			Some(tool) = tool_rx.recv() => {
				let mut settings = state.settings.clone();
				match &tool {
					Tool::Adb(path) => settings.adb_path = Some(path.clone()),
					Tool::Rclone(path) => settings.rclone_path = Some(path.clone()),
				}
				state.save_settings(settings).await;
				if matches!(tool, Tool::Rclone(_)) {
					// Syncs only if the catalog is missing or stale.
					state.library.activate(state.settings.active_mirror().cloned());
				}
				continue;
			}
		};
		match command {
			Command::SaveSettings(settings) => state.save_settings(settings).await,
			Command::InstallAdb => state.install_tool(Tool::Adb(PathBuf::new())),
			Command::InstallRclone => state.install_tool(Tool::Rclone(PathBuf::new())),
			Command::Shell {
				id,
				serial,
				command,
			} => {
				state.shells.retain(|_, shell| !shell.is_finished());
				let device = state.adb.device(serial);
				let shell = console::spawn(id, device, command, state.sink.clone());
				state.shells.insert(id, shell);
			}
			Command::Inspect { id, path } => {
				let sink = state.sink.clone();
				let keys = crate::rename::KeyStore::new(state.paths.signing_dir());
				tokio::task::spawn_blocking(move || {
					let result = crate::rename::inspect(&path, &keys)
						.map(Box::new)
						.map_err(|e| e.to_string());
					sink.emit(Event::Inspection { id, result });
				});
			}
			Command::AnalyzeRename { id, path } => {
				let sink = state.sink.clone();
				tokio::task::spawn_blocking(move || {
					let result = crate::rename::analyze(&path).map_err(|e| e.to_string());
					sink.emit(Event::RenameAnalysis { id, result });
				});
			}
			Command::BuildCopy {
				id: copy_id,
				source,
				new_package,
				loader,
				debuggable,
				key_name,
				title,
			} => {
				let id = state.new_task_id();
				let request = crate::rename::BuildRequest {
					source,
					new_package: new_package.clone(),
					loader,
					debuggable,
					key_name,
					dest_dir: state.settings.downloads_dir.clone(),
				};
				let keys = crate::rename::KeyStore::new(state.paths.signing_dir());
				let title = t!("ren.task_title", name = title, package = new_package).into_owned();
				state.sink.emit(Event::CopyStarted {
					id: copy_id,
					task: id,
				});
				let entry = rename::spawn(id, request, keys, title, state.sink.clone());
				state.tasks.insert(id, entry);
			}
			Command::StopShell(id) => {
				if let Some(shell) = state.shells.remove(&id) {
					shell.abort();
					state.sink.emit(Event::Shell {
						id,
						output: ShellEvent::Failed(t!("eng.shell_stopped").into_owned()),
					});
				}
			}
			Command::RefreshDevice(serial) => {
				devices::spawn_fetch_info(state.adb.device(serial), state.sink.clone());
			}
			Command::DiscoverWireless => {
				let (adb, sink) = (state.adb.clone(), state.sink.clone());
				tokio::spawn(async move {
					let result = adb.mdns_services().await.map_err(|e| e.to_string());
					sink.emit(Event::MdnsServices(result));
				});
			}
			Command::ConnectWireless(address) => {
				devices::spawn_connect(state.adb.clone(), address, false, state.sink.clone());
			}
			Command::Reconnect(address) => {
				devices::spawn_connect(state.adb.clone(), address, true, state.sink.clone());
			}
			Command::DisconnectWireless(address) => {
				devices::spawn_disconnect(state.adb.clone(), address, state.sink.clone());
			}
			Command::Install {
				serial,
				path,
				streaming,
			} => state.start_install(serial, path, streaming, false),
			Command::RetryWithoutStreaming {
				serial,
				source,
				remove_source,
			} => state.start_install(serial, source, false, remove_source),
			Command::ReviewScript { task, decision } => state.review(task, decision),
			Command::CancelTask(task) => state.cancel(task),
			Command::Download {
				game,
				serial,
				streaming,
			} => state.enqueue_download(game, serial, streaming),
			Command::GameInfo(package) => state.fetch_game_info(package),
			Command::MoveDownload { task, delta } => state.queue.move_by(task, delta),
			Command::FindLeftovers(serial) => {
				let (device, sink) = (state.adb.device(serial.clone()), state.sink.clone());
				tokio::spawn(async move {
					let result = device.leftovers().await.map_err(|e| e.to_string());
					sink.emit(Event::Leftovers { serial, result });
				});
			}
			Command::RemoveLeftovers { serial, packages } => {
				let (device, sink) = (state.adb.device(serial.clone()), state.sink.clone());
				tokio::spawn(async move {
					if let Err(e) = device.remove_leftovers(&packages).await {
						sink.emit(Event::Error(e.to_string()));
					} else {
						sink.emit(Event::Notice(
							t!("eng.leftovers_removed", n = packages.len()).into_owned(),
						));
					}
					let result = device.leftovers().await.map_err(|e| e.to_string());
					sink.emit(Event::Leftovers { serial, result });
				});
			}
			Command::ClearCaches(serial) => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				tokio::spawn(async move {
					match device.clear_caches().await {
						Ok(freed) => sink.emit(Event::Notice(
							t!("eng.caches_cleared", size = crate::format_bytes(freed))
								.into_owned(),
						)),
						Err(e) => sink.emit(Event::Error(e.to_string())),
					}
					send_headset_details(&device, &sink).await;
				});
			}
			Command::RefreshHeadset(serial) => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				tokio::spawn(async move { send_headset_details(&device, &sink).await });
			}
			Command::ReadAppLabels(serial) => {
				let (device, sink) = (state.adb.device(serial.clone()), state.sink.clone());
				let labels = state.labels.clone();
				tokio::spawn(async move {
					let packages = match device.third_party_packages().await {
						Ok(packages) => packages,
						Err(e) => return tracing::debug!("no app list for labels: {e}"),
					};
					let labels = labels.lock().await.labels(&device, &packages).await;
					sink.emit(Event::AppLabels { serial, labels });
				});
			}
			Command::LaunchApp { serial, package } => {
				let device = state.adb.device(serial);
				quick(
					&state.sink,
					t!("eng.started", package = package).into_owned(),
					async move { device.launch(&package).await },
				);
			}
			Command::StopApp { serial, package } => {
				let device = state.adb.device(serial);
				quick(
					&state.sink,
					t!("eng.stopped", package = package).into_owned(),
					async move { device.force_stop(&package).await },
				);
			}
			Command::Uninstall {
				serial,
				app,
				back_up,
				remove_obb,
			} => {
				let id = state.new_task_id();
				let entry = headset::spawn_uninstall(
					id,
					state.adb.device(serial),
					state.paths.backups_dir(),
					app.into(),
					headset::UninstallOptions {
						back_up,
						remove_obb,
					},
					state.sink.clone(),
				);
				state.tasks.insert(id, entry);
			}
			Command::ListDir { serial, path } => {
				files::spawn_list(state.adb.device(serial), path, state.sink.clone());
			}
			Command::PullFiles {
				serial,
				paths,
				dest,
			} => {
				let id = state.new_task_id();
				let entry = files::spawn_pull(
					id,
					state.adb.device(serial),
					paths,
					dest,
					state.sink.clone(),
				);
				state.tasks.insert(id, entry);
			}
			Command::SaveDiagnostics { serial, dest } => {
				let id = state.new_task_id();
				let entry = files::spawn_diagnostics(
					id,
					state.adb.device(serial),
					dest,
					state.sink.clone(),
				);
				state.tasks.insert(id, entry);
			}
			Command::PushFiles { serial, local, dir } => {
				let id = state.new_task_id();
				let entry =
					files::spawn_push(id, state.adb.device(serial), local, dir, state.sink.clone());
				state.tasks.insert(id, entry);
			}
			Command::MakeDir { serial, dir, name } => {
				files::spawn_make_dir(state.adb.device(serial), dir, name, state.sink.clone());
			}
			Command::RenameFile {
				serial,
				dir,
				from,
				to,
			} => {
				files::spawn_rename(state.adb.device(serial), dir, from, to, state.sink.clone());
			}
			Command::PasteFiles {
				serial,
				paths,
				dir,
				copy,
			} => {
				let id = state.new_task_id();
				let entry = files::spawn_paste(
					id,
					state.adb.device(serial),
					paths,
					dir,
					copy,
					state.sink.clone(),
				);
				state.tasks.insert(id, entry);
			}
			Command::DeleteFiles { serial, paths, dir } => {
				files::spawn_delete(state.adb.device(serial), paths, dir, state.sink.clone());
			}
			Command::BackUpSaves { serial, app } => {
				let id = state.new_task_id();
				let entry = headset::spawn_backup(
					id,
					state.adb.device(serial),
					state.paths.backups_dir(),
					app.into(),
					state.sink.clone(),
				);
				state.tasks.insert(id, entry);
			}
			Command::BackUpAll { serial, apps } => {
				let id = state.new_task_id();
				let entry = headset::spawn_backup_all(
					id,
					state.adb.device(serial),
					state.paths.backups_dir(),
					apps.into_iter().map(Into::into).collect(),
					state.sink.clone(),
				);
				state.tasks.insert(id, entry);
			}
			Command::RestoreBackup {
				serial,
				backup,
				package,
			} => {
				let id = state.new_task_id();
				let entry = headset::spawn_restore(
					id,
					state.adb.device(serial),
					backup,
					package,
					state.sink.clone(),
				);
				state.tasks.insert(id, entry);
			}
			Command::InstallFirmware { serial, path } => {
				let id = state.new_task_id();
				let entry =
					headset::spawn_firmware(id, state.adb.device(serial), path, state.sink.clone());
				state.tasks.insert(id, entry);
			}
			Command::DeleteBackup(backup) => {
				let sink = state.sink.clone();
				tokio::task::spawn_blocking(move || match crate::saves::delete(&backup) {
					Ok(()) => sink.emit(Event::BackupsChanged),
					Err(e) => sink.emit(Event::Error(e.to_string())),
				});
			}
			Command::CheckAppUpdate => {
				let sink = state.sink.clone();
				tokio::spawn(async move {
					match crate::app_update::check().await {
						Ok(Some(release)) => {
							tracing::info!("version {} is out: {}", release.version, release.url);
							sink.emit(Event::AppUpdate(release));
						}
						Ok(None) => tracing::debug!("the app is up to date"),
						Err(e) => tracing::warn!("couldn't check for a new version: {e}"),
					}
				});
			}
			Command::DownloadAppUpdate(release) => state.download_app_update(release),
			Command::ListBackups => {
				let (root, sink) = (state.paths.backups_dir(), state.sink.clone());
				tokio::task::spawn_blocking(move || {
					sink.emit(Event::Backups(crate::saves::list(&root)))
				});
			}
			Command::ListDownloads => {
				let (root, sink) = (state.settings.downloads_dir.clone(), state.sink.clone());
				tokio::task::spawn_blocking(move || {
					sink.emit(Event::Downloads(crate::downloaded::list(&root)))
				});
			}
			Command::DeleteDownload { name, incomplete } => {
				let (root, sink) = (state.settings.downloads_dir.clone(), state.sink.clone());
				tokio::task::spawn_blocking(move || {
					if let Err(e) = crate::downloaded::delete(&root, &name, incomplete) {
						sink.emit(Event::Error(
							t!("eng.delete_failed", name = name, error = e).into_owned(),
						));
					}
					sink.emit(Event::Downloads(crate::downloaded::list(&root)));
				});
			}
			Command::ReinstallKeepingSaves {
				serial,
				app,
				source,
				remove_source,
				streaming,
			} => {
				let id = state.new_task_id();
				let ctx = install::InstallContext {
					id,
					device: state.adb.device(serial),
					work_dir: state.paths.cache_dir().join("sideload"),
					locks: state.device_locks.clone(),
					sink: state.sink.clone(),
					title_from_files: false,
					backups: None,
					streaming,
				};
				let entry = headset::spawn_reinstall(
					ctx,
					state.paths.backups_dir(),
					app.into(),
					source,
					remove_source,
					state.sink.clone(),
				);
				state.tasks.insert(id, entry);
			}
			Command::Reboot { serial, mode } => {
				let device = state.adb.device(serial);
				quick(&state.sink, t!("eng.restarting").into_owned(), async move {
					device.reboot(mode).await
				});
			}
			Command::EnableWireless(serial) => {
				let (server, sink) = (state.adb.clone(), state.sink.clone());
				tokio::spawn(async move {
					let device = server.device(serial);
					let result = async {
						let ip = device.wifi_ip().await?.ok_or_else(|| {
							crate::adb::AdbError::Server(t!("eng.no_wifi").into_owned())
						})?;
						device.enable_tcpip(5555).await?;
						// adbd restarts in TCP mode before it accepts connections.
						tokio::time::sleep(std::time::Duration::from_secs(3)).await;
						server.connect_wireless(&format!("{ip}:5555")).await
					}
					.await;
					match result {
						Ok(message) => sink.emit(Event::Notice(message)),
						Err(e) => sink.emit(Event::Error(
							t!("eng.wireless_failed", error = e).into_owned(),
						)),
					}
				});
			}
			Command::SetMtp { serial, enabled } => {
				let device = state.adb.device(serial);
				let done = if enabled {
					t!("eng.mtp_on")
				} else {
					t!("eng.mtp_off")
				};
				quick(&state.sink, done.into_owned(), async move {
					device.set_mtp(enabled).await
				});
			}
			Command::SetAppSafety { serial, enabled } => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				tokio::spawn(async move {
					match device.set_app_safety(enabled).await {
						Ok((checks, restart)) => {
							let list = checks
								.iter()
								.map(|c| format!("{} = {}", c.name, c.value))
								.collect::<Vec<_>>()
								.join(", ");
							// With root the app itself is switched from the next boot, which is
							// what counts; flags some firmware won't let anyone change are only listed.
							if restart || checks.iter().all(|c| c.applied) {
								let mut done = if enabled {
									t!("eng.app_safety_on", checks = list)
								} else {
									t!("eng.app_safety_off", checks = list)
								}
								.into_owned();
								if restart {
									done = restart_note(done);
								}
								sink.emit(Event::Notice(done));
							} else {
								sink.emit(Event::Error(
									t!("eng.app_safety_partly", checks = list).into_owned(),
								));
							}
						}
						Err(e) => sink.emit(Event::Error(
							t!("eng.app_safety_failed", error = e).into_owned(),
						)),
					}
				});
			}
			Command::MirrorScreen { serial, eye } => {
				let (adb, sink) = (state.adb.clone(), state.sink.clone());
				tokio::spawn(async move {
					let title = format!("Quest Sideloader: {serial}");
					if let Err(e) = crate::scrcpy::run(&adb, &serial, &title, eye).await {
						sink.emit(Event::Error(
							t!("eng.scrcpy_failed", error = e).into_owned(),
						));
					}
				});
			}
			Command::Screenshot(serial) => {
				let (device, sink, dir) = (
					state.adb.device(serial.clone()),
					state.sink.clone(),
					state.paths.screenshots_dir(),
				);
				tokio::spawn(async move {
					let result = async {
						let png = device.screenshot().await.map_err(|e| e.to_string())?;
						let stamp = std::time::SystemTime::now()
							.duration_since(std::time::UNIX_EPOCH)
							.map_or(0, |d| d.as_secs());
						tokio::fs::create_dir_all(&dir)
							.await
							.map_err(|e| e.to_string())?;
						let path = dir.join(format!("quest-{stamp}.png"));
						tokio::fs::write(&path, png)
							.await
							.map_err(|e| e.to_string())?;
						Ok::<_, String>(path)
					}
					.await;
					match result {
						Ok(path) => sink.emit(Event::Notice(
							t!("eng.screenshot_saved", path = path.display()).into_owned(),
						)),
						Err(e) => sink.emit(Event::Error(
							t!("eng.screenshot_failed", error = e).into_owned(),
						)),
					}
				});
			}
			Command::SetTweak {
				serial,
				tweak,
				value,
			} => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				let property = tweak.properties().join(", ");
				let done = if value.is_empty() {
					t!("eng.tweak_reset", property = property).into_owned()
				} else {
					t!("eng.tweak_set", property = property, value = value).into_owned()
				};
				quick(&state.sink, done, async move {
					device.set_tweak(tweak, &value).await?;
					send_headset_details(&device, &sink).await;
					Ok(())
				});
			}
			Command::SetBlocked {
				serial,
				what,
				blocked,
			} => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				tokio::spawn(async move {
					let package = what.package();
					match device.set_blocked(what, blocked).await {
						Ok(restart) => {
							let mut done = if blocked {
								t!("eng.app_blocked", package = package)
							} else {
								t!("eng.app_unblocked", package = package)
							}
							.into_owned();
							if restart {
								done = restart_note(done);
							}
							sink.emit(Event::Notice(done));
						}
						Err(e) => sink.emit(Event::Error(
							t!("eng.block_failed", package = package, error = e).into_owned(),
						)),
					}
					send_headset_details(&device, &sink).await;
					// The list of disabled apps changed too.
					devices::spawn_fetch_info(device, sink);
				});
			}
			Command::SetProximity { serial, enabled } => {
				let device = state.adb.device(serial);
				let done = if enabled {
					t!("eng.proximity_on")
				} else {
					t!("eng.proximity_off")
				};
				quick(&state.sink, done.into_owned(), async move {
					device.set_proximity(enabled).await
				});
			}
			Command::SetOffline {
				serial,
				packages,
				offline,
			} => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				let store = state.offline.clone();
				tokio::spawn(async move {
					let mut done = Vec::new();
					for package in packages {
						match device.set_offline(&package, offline).await {
							Ok(()) => {
								offline::remember(&device, &store, &package, offline).await;
								done.push(package);
							}
							Err(e) => sink.emit(Event::Error(
								t!("eng.offline_failed", package = package, error = e).into_owned(),
							)),
						}
					}
					let note = match (done.as_slice(), offline) {
						([], _) => None,
						([package], true) => Some(t!("eng.offline_on", package = package)),
						([package], false) => Some(t!("eng.offline_off", package = package)),
						(_, true) => Some(t!(
							"eng.offline_on_many",
							n = done.len(),
							apps = done.join(", ")
						)),
						(_, false) => Some(t!(
							"eng.offline_off_many",
							n = done.len(),
							apps = done.join(", ")
						)),
					};
					if let Some(note) = note {
						sink.emit(Event::Notice(note.into_owned()));
					}
					devices::spawn_fetch_info(device, sink);
				});
			}
			Command::ListSaveFiles { serial, package } => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				tokio::spawn(async move {
					let result = crate::save_edit::list(&device, &package)
						.await
						.map_err(|e| e.to_string());
					sink.emit(Event::SaveFiles {
						serial: device.serial().to_owned(),
						package,
						result,
					});
				});
			}
			Command::ReadTextFile { serial, path } => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				let originals = Originals::new(state.paths.edit_originals_dir());
				tokio::spawn(async move {
					let result = match device.read_text(&path).await {
						Ok(text) => Ok(Opened {
							text,
							original: originals.get(&device, &path).await,
						}),
						Err(e) => Err(e.to_string()),
					};
					sink.emit(Event::TextFile {
						serial: device.serial().to_owned(),
						path,
						result,
					});
				});
			}
			Command::WriteTextFile { serial, path, text } => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				let originals = Originals::new(state.paths.edit_originals_dir());
				tokio::spawn(async move {
					if let Some(package) = crate::save_edit::owner(&path) {
						let _ = device.force_stop(package).await;
					}
					if let Ok(current) = device.read_text(&path).await {
						originals.keep(&device, &path, &current).await;
					}
					let result = device.write_text(&path, &text).await;
					if result.is_ok() {
						originals.written(&device, &path, &text).await;
					}
					match &result {
						Ok(()) => sink.emit(Event::Notice(t!("edit.saved").into_owned())),
						Err(e) => sink.emit(Event::Error(e.to_string())),
					}
					sink.emit(Event::TextFileWritten {
						serial: device.serial().to_owned(),
						path,
						ok: result.is_ok(),
					});
				});
			}
			Command::ReadSaveFile {
				serial,
				package,
				path,
			} => {
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				let originals = Originals::new(state.paths.edit_originals_dir());
				tokio::spawn(async move {
					let result = match crate::save_edit::read(&device, &package, &path).await {
						Ok(text) => Ok(Opened {
							text,
							original: originals.get(&device, &path).await,
						}),
						Err(e) => Err(e.to_string()),
					};
					sink.emit(Event::TextFile {
						serial: device.serial().to_owned(),
						path,
						result,
					});
				});
			}
			Command::WriteSaveFile {
				serial,
				app,
				path,
				text,
			} => {
				let edited = state.edited.clone();
				let key = (serial.clone(), app.package.clone());
				let backed_up = edited.lock().expect("edited lock poisoned").contains(&key);
				let back_up = (!backed_up).then(|| state.paths.backups_dir());
				let (device, sink) = (state.adb.device(serial), state.sink.clone());
				let originals = Originals::new(state.paths.edit_originals_dir());
				tokio::spawn(async move {
					let result = async {
						if let Some(root) = back_up {
							match crate::saves::back_up(
								&device,
								&root,
								&app.package,
								&app.name,
								app.version_code,
								&|_| {},
							)
							.await
							{
								Ok(_) => sink.emit(Event::BackupsChanged),
								Err(crate::saves::SaveError::NothingToBackUp(_)) => {}
								Err(e) => {
									return Err(t!("edit.backup_failed", error = e).into_owned());
								}
							}
							edited.lock().expect("edited lock poisoned").insert(key);
						}
						if let Ok(current) =
							crate::save_edit::read(&device, &app.package, &path).await
						{
							originals.keep(&device, &path, &current).await;
						}
						crate::save_edit::write(&device, &app.package, &path, &text)
							.await
							.map_err(|e| e.to_string())
					}
					.await;
					if result.is_ok() {
						originals.written(&device, &path, &text).await;
					}
					match &result {
						Ok(()) => sink.emit(Event::Notice(t!("edit.saved").into_owned())),
						Err(e) => sink.emit(Event::Error(e.clone())),
					}
					sink.emit(Event::TextFileWritten {
						serial: device.serial().to_owned(),
						path,
						ok: result.is_ok(),
					});
				});
			}
			Command::IgnoreContribution(package) => {
				let mut settings = state.settings.clone();
				if !settings.contribute_ignored.contains(&package) {
					settings.contribute_ignored.push(package);
					state.save_settings(settings).await;
				}
			}
			Command::HoldUpdates { package, hold } => {
				let mut settings = state.settings.clone();
				if Settings::set_listed(&mut settings.update_ignored, &package, hold) {
					state.save_settings(settings).await;
				}
			}
			Command::SetFavorite { package, on } => {
				let mut settings = state.settings.clone();
				if Settings::set_listed(&mut settings.favorite_games, &package, on) {
					state.save_settings(settings).await;
				}
			}
			Command::SetHidden { package, on } => {
				let mut settings = state.settings.clone();
				if Settings::set_listed(&mut settings.hidden_games, &package, on) {
					state.save_settings(settings).await;
				}
			}
			Command::Contribute {
				serial,
				package,
				name,
			} => state.start_contribution(serial, package, name),
			Command::SaveApp {
				serial,
				app,
				dest,
				with_saves,
			} => {
				let id = state.new_task_id();
				let entry = save_app::spawn(save_app::SaveApp {
					id,
					device: state.adb.device(serial),
					package: app.package,
					name: app.name,
					version_code: app.version_code,
					dest,
					with_saves,
					sink: state.sink.clone(),
				});
				state.tasks.insert(id, entry);
			}
			Command::SyncCatalog => {
				let mirror = state.settings.active_mirror().cloned();
				state.library.sync(mirror);
			}
		}
	}
	state.tracker.abort();
	state.library.abort();
	state.queue.abort_all();
	for abort in state.tasks.values().filter_map(|t| t.abort.as_ref()) {
		abort.abort();
	}
	tracing::info!("engine stopped");
}
