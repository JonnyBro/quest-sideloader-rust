use super::*;

impl HeadsetView {
	/// Installed apps a backup can go into: renamed copies first, then by name.
	pub(super) fn restore_targets(&self) -> Vec<(bool, String, String)> {
		let mut targets: Vec<(bool, String, String)> = self
			.info
			.iter()
			.flat_map(|i| i.packages.iter())
			.filter(|p| !is_system(&p.name))
			.map(|p| {
				let name = self
					.names
					.get(&p.name)
					.cloned()
					.unwrap_or_else(|| p.name.clone());
				(self.copies.contains(&p.name), name, p.name.clone())
			})
			.collect();
		targets.sort_by_key(|(copy, name, _)| (!*copy, name.to_lowercase()));
		targets
	}

	pub(super) fn restore_into_menu(
		&self,
		ix: usize,
		backup: &Backup,
		targets: Rc<Vec<(bool, String, String)>>,
	) -> impl IntoElement {
		let engine = self.engine.clone();
		let serial = self.serial.clone().unwrap_or_default();
		let backup = backup.clone();
		let any = targets.iter().any(|(_, _, p)| p != &backup.meta.package);
		Button::new(("restore-into", ix))
			.label(t!("hs.restore_into"))
			.outline()
			.xsmall()
			.dropdown_caret(true)
			.disabled(!any || self.serial.is_none())
			.tooltip(t!("hs.restore_into_hint"))
			.dropdown_menu(move |menu: PopupMenu, _, _| {
				restore_into_items(menu, &engine, &serial, &backup, &targets)
			})
	}

	/// Third-party apps, system ones aside, with the names the list shows.
	fn apps_to_back_up(&self) -> Vec<AppInfo> {
		let Some(info) = &self.info else {
			return Vec::new();
		};
		info.packages
			.iter()
			.filter(|p| !is_system(&p.name))
			.map(|p| AppInfo {
				package: p.name.clone(),
				name: self
					.names
					.get(&p.name)
					.or_else(|| self.labels.get(&p.name))
					.cloned()
					.unwrap_or_else(|| p.name.clone()),
				version_code: p.version_code,
			})
			.collect()
	}

	fn backups_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
		let apps = self.apps_to_back_up();
		toolbar()
			.child(
				Button::new("back-up-all")
					.icon(Icon::from(AppIcon::Downloads))
					.label(t!("hs.back_up_all", n = apps.len()))
					.outline()
					.disabled(apps.is_empty() || self.serial.is_none())
					.tooltip(t!("hs.back_up_all_hint"))
					.on_click(cx.listener(move |this, _, _, _| {
						let apps = apps.clone();
						this.send(|serial| Command::BackUpAll { serial, apps });
					})),
			)
			.into_any_element()
	}

	pub(super) fn backups_section(&self, cx: &mut Context<Self>) -> AnyElement {
		if self.backups.is_empty() {
			return v_flex()
				.size_full()
				.child(self.backups_toolbar(cx))
				.child(
					div()
						.flex_1()
						.child(centered(t!("hs.no_backups").into_owned(), cx)),
				)
				.into_any_element();
		}
		let toolbar = self.backups_toolbar(cx);
		let theme = cx.theme().clone();
		let c = self.backup_cols;
		let header = table_head(cx)
			.child(
				div()
					.flex_1()
					.min_w(px(NAME_MIN))
					.child(t!("hs.col_name").into_owned()),
			)
			.when(c[0], |h| {
				h.child(
					div()
						.flex_1()
						.min_w_0()
						.child(t!("hs.col_package").into_owned()),
				)
			})
			.when(c[1], |h| {
				h.child(
					div()
						.w(px(DATE_W))
						.flex_shrink_0()
						.child(t!("hs.col_date").into_owned()),
				)
			})
			.when(c[2], |h| {
				h.child(
					div()
						.w(px(SIZE_W))
						.flex_shrink_0()
						.text_right()
						.child(t!("hs.col_size").into_owned()),
				)
			})
			.child(div().w(px(BACKUP_ACTIONS_W)).flex_shrink_0());
		let targets = Rc::new(self.restore_targets());
		let rows = self.backups.iter().enumerate().map(|(ix, backup)| {
			let meta = &backup.meta;
			let date = format_date(meta.created);
			let restore = {
				let (engine, serial, backup) =
					(self.engine.clone(), self.serial.clone(), backup.clone());
				Button::new(("restore", ix))
					.label(t!("hs.restore"))
					.outline()
					.xsmall()
					.disabled(serial.is_none())
					.tooltip(t!("hs.restore_hint"))
					.on_click(move |_, window, cx| {
						if let Some(serial) = &serial {
							ask_restore(&engine, serial, &backup, window, cx);
						}
					})
			};
			let delete = {
				let (engine, backup) = (self.engine.clone(), backup.clone());
				Button::new(("delete", ix))
					.icon(Icon::from(AppIcon::Trash))
					.ghost()
					.xsmall()
					.tooltip(t!("common.delete"))
					.on_click(move |_, window, cx| ask_delete(&engine, &backup, window, cx))
			};
			let menu = {
				let (engine, serial, backup) =
					(self.engine.clone(), self.serial.clone(), backup.clone());
				let targets = targets.clone();
				move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
					backup_menu(
						menu,
						&engine,
						serial.as_deref(),
						&backup,
						&targets,
						window,
						cx,
					)
				}
			};
			table_row(("backup-row", ix), px(ROW_HEIGHT), false, cx)
				.child(
					div()
						.flex_1()
						.min_w(px(NAME_MIN))
						.truncate()
						.font_medium()
						.child(meta.name.clone()),
				)
				.when(c[0], |r| {
					r.child(
						div()
							.flex_1()
							.min_w_0()
							.truncate()
							.text_sm()
							.text_color(theme.muted_foreground)
							.mono(cx)
							.child(meta.package.clone()),
					)
				})
				.when(c[1], |r| {
					r.child(div().w(px(DATE_W)).flex_shrink_0().text_sm().child(date))
				})
				.when(c[2], |r| {
					r.child(
						div()
							.w(px(SIZE_W))
							.flex_shrink_0()
							.text_right()
							.text_sm()
							.child(format_bytes(meta.bytes)),
					)
				})
				.child(
					h_flex()
						.w(px(BACKUP_ACTIONS_W))
						.flex_shrink_0()
						.gap_1()
						.justify_end()
						.child(restore)
						.child(self.restore_into_menu(ix, backup, targets.clone()))
						.child({
							let dir = backup.dir.clone();
							Button::new(("open", ix))
								.icon(Icon::new(IconName::FolderOpen))
								.ghost()
								.xsmall()
								.tooltip(t!("common.open"))
								.on_click(move |_, _, _| open_folder(&dir))
						})
						.child(delete),
				)
				.context_menu(menu)
		});
		v_flex()
			.size_full()
			.child(toolbar)
			.child(framed_table(
				header,
				div()
					.flex_1()
					.min_h_0()
					.overflow_y_scrollbar()
					.children(rows),
				self.backups.len(),
				px(ROW_HEIGHT),
				cx,
			))
			.into_any_element()
	}
}

fn ask_restore(
	engine: &Rc<Engine>,
	serial: &str,
	backup: &Backup,
	window: &mut Window,
	cx: &mut App,
) {
	confirm(
		engine,
		Confirm {
			title: t!("hs.restore_title", name = backup.meta.name).into_owned(),
			text: t!("hs.restore_hint").into_owned(),
			ok: t!("hs.restore").into_owned(),
			danger: false,
		},
		Command::RestoreBackup {
			serial: serial.to_owned(),
			backup: backup.clone(),
			package: backup.meta.package.clone(),
		},
		window,
		cx,
	);
}

fn ask_delete(engine: &Rc<Engine>, backup: &Backup, window: &mut Window, cx: &mut App) {
	let date = format_date(backup.meta.created);
	confirm(
		engine,
		Confirm {
			title: t!("hs.delete_backup_title").into_owned(),
			text: t!(
				"hs.delete_backup_text",
				name = backup.meta.name,
				date = date
			)
			.into_owned(),
			ok: t!("common.delete").into_owned(),
			danger: true,
		},
		Command::DeleteBackup(backup.clone()),
		window,
		cx,
	);
}

/// Installed apps other than the backed-up one, each asking before it restores.
fn restore_into_items(
	mut menu: PopupMenu,
	engine: &Rc<Engine>,
	serial: &str,
	backup: &Backup,
	targets: &[(bool, String, String)],
) -> PopupMenu {
	// The default width limit is too narrow for a name with its package.
	menu = menu.scrollable(true).max_h(px(320.)).max_w(px(720.));
	for (copy, name, package) in targets {
		if package == &backup.meta.package {
			continue;
		}
		let label = if *copy {
			t!("hs.copy_entry", name = name, package = package).into_owned()
		} else {
			format!("{name} ({package})")
		};
		let (engine, serial, backup) = (engine.clone(), serial.to_owned(), backup.clone());
		let (name, package) = (name.clone(), package.clone());
		menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
			confirm(
				&engine,
				Confirm {
					title: t!("hs.restore_into_title").into_owned(),
					text: t!(
						"hs.restore_into_text",
						backup = backup.meta.name,
						date = format_date(backup.meta.created),
						name = name,
						package = package
					)
					.into_owned(),
					ok: t!("hs.restore").into_owned(),
					danger: false,
				},
				Command::RestoreBackup {
					serial: serial.clone(),
					backup: backup.clone(),
					package: package.clone(),
				},
				window,
				cx,
			);
		}));
	}
	menu
}

/// The right-click menu of a backup row.
fn backup_menu(
	mut menu: PopupMenu,
	engine: &Rc<Engine>,
	serial: Option<&str>,
	backup: &Backup,
	targets: &Rc<Vec<(bool, String, String)>>,
	window: &mut Window,
	cx: &mut Context<PopupMenu>,
) -> PopupMenu {
	if let Some(serial) = serial {
		let (restore_engine, restore_serial, restore_backup) =
			(engine.clone(), serial.to_owned(), backup.clone());
		menu = menu.item(
			PopupMenuItem::new(t!("hs.restore")).on_click(move |_, window, cx| {
				ask_restore(
					&restore_engine,
					&restore_serial,
					&restore_backup,
					window,
					cx,
				)
			}),
		);
		if targets.iter().any(|(_, _, p)| p != &backup.meta.package) {
			let (engine, serial, backup, targets) = (
				engine.clone(),
				serial.to_owned(),
				backup.clone(),
				targets.clone(),
			);
			menu = menu.submenu(t!("hs.restore_into"), window, cx, move |menu, _, _| {
				restore_into_items(menu, &engine, &serial, &backup, &targets)
			});
		}
	}
	let dir = backup.dir.clone();
	let (delete_engine, delete_backup) = (engine.clone(), backup.clone());
	menu.item(
		PopupMenuItem::new(t!("common.open_folder")).on_click(move |_, _, _| open_folder(&dir)),
	)
	.separator()
	.item(
		PopupMenuItem::new(t!("common.delete"))
			.on_click(move |_, window, cx| ask_delete(&delete_engine, &delete_backup, window, cx)),
	)
}
