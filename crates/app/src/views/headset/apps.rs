use super::*;

impl HeadsetView {
	pub(super) fn apps_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let disabled = self.info.as_ref().map_or(0, |i| i.disabled.len());
		toolbar()
			.gap_3()
			.child(
				Input::new(&self.filter)
					.prefix(Icon::new(IconName::Search).small())
					.cleanable(true)
					.w(rems(16.)),
			)
			.child(
				Switch::new("show-system")
					.small()
					.checked(self.show_system)
					.disabled(self.show_disabled)
					.label(if self.show_system || self.hidden == 0 {
						t!("hs.system").into_owned()
					} else {
						format!("{} ({})", t!("hs.system"), self.hidden)
					})
					.on_click(cx.listener(|this, checked: &bool, _, cx| {
						this.show_system = *checked;
						cx.notify();
					})),
			)
			.child(
				Switch::new("show-disabled")
					.small()
					.checked(self.show_disabled)
					.label(if disabled == 0 {
						t!("hs.disabled").into_owned()
					} else {
						format!("{} ({disabled})", t!("hs.disabled"))
					})
					.on_click(cx.listener(|this, checked: &bool, _, cx| {
						this.show_disabled = *checked;
						cx.notify();
					})),
			)
			.child(div().flex_1())
			.child(
				Button::new("install-folder")
					.label(t!("hs.install_folder"))
					.outline()
					.on_click(cx.listener(|this, _, _, cx| this.pick_and_install(true, cx))),
			)
			.child(
				Button::new("install-file")
					.label(t!("hs.install_file"))
					.primary()
					.on_click(cx.listener(|this, _, _, cx| this.pick_and_install(false, cx))),
			)
	}

	/// Picking the current column again flips the order.
	pub(super) fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
		if self.sort == sort {
			self.descending = !self.descending;
		} else {
			self.sort = sort;
			self.descending = sort.starts_descending();
		}
		cx.notify();
	}

	pub(super) fn apps_header_row(&self, cx: &mut Context<Self>) -> Div {
		let c = self.app_cols;
		let theme = cx.theme().clone();
		let (current, descending) = (self.sort, self.descending);
		let column = |sort: Sort, label: String, right: bool| {
			let arrow = (current == sort).then(|| {
				Icon::new(if descending {
					IconName::ChevronDown
				} else {
					IconName::ChevronUp
				})
				.xsmall()
			});
			h_flex()
				.id(SharedString::from(format!("hs-col-{sort:?}")))
				.gap_1()
				.whitespace_nowrap()
				.cursor_pointer()
				.when(right, |d| d.justify_end())
				.when(current == sort, |d| d.text_color(theme.foreground))
				.hover(|s| s.text_color(theme.foreground))
				.on_click(cx.listener(move |this, _, _, cx| this.set_sort(sort, cx)))
				.child(div().min_w_0().truncate().child(label))
				.children(arrow)
		};
		let all = !self.rows.is_empty()
			&& self
				.rows
				.iter()
				.all(|r| self.selected_apps.contains(&r.app.package));
		table_head(cx)
			.child(
				Checkbox::new("select-all-apps")
					.checked(all)
					.on_click(cx.listener(|this, checked: &bool, _, cx| {
						let packages = this.rows.iter().map(|r| r.app.package.clone());
						if *checked {
							this.selected_apps.extend(packages);
						} else {
							for package in packages {
								this.selected_apps.remove(&package);
							}
						}
						cx.notify();
					})),
			)
			.child(div().w(px(COVER.0)).flex_shrink_0())
			.child(
				column(Sort::Name, t!("hs.col_name").into(), false)
					.flex_1()
					.min_w(px(NAME_MIN)),
			)
			.when(c[0], |h| {
				h.child(
					column(Sort::Package, t!("hs.col_package").into(), false)
						.flex_1()
						.min_w_0(),
				)
			})
			.when(c[1], |h| {
				h.child(
					column(Sort::Version, t!("hs.col_version").into(), true)
						.w(px(VERSION_W))
						.flex_shrink_0(),
				)
			})
			.when(c[2], |h| {
				h.child(
					column(Sort::Size, t!("hs.col_size").into(), true)
						.w(px(SIZE_W))
						.flex_shrink_0(),
				)
			})
			.when(c[3], |h| {
				h.child(
					div()
						.w(px(TAG_W))
						.flex_shrink_0()
						.child(t!("hs.col_catalog").into_owned()),
				)
			})
			.child(div().w(px(MENU_W)).flex_shrink_0())
	}

	pub(super) fn render_app_rows(
		&mut self,
		range: Range<usize>,
		_window: &mut Window,
		cx: &mut Context<Self>,
	) -> Vec<AnyElement> {
		let theme = cx.theme().clone();
		let root = self.root_works();
		range
			.filter_map(|ix| self.rows.get(ix).map(|row| (ix, row)))
			.map(|(ix, row)| {
				let offline = root.then_some(row.offline);
				let cover = match &row.cover {
					Some(path) => img(path.clone())
						.w(px(COVER.0))
						.h(px(COVER.1))
						.flex_shrink_0()
						.rounded(px(6.))
						.object_fit(ObjectFit::Cover)
						.into_any_element(),
					None => div()
						.w(px(COVER.0))
						.h(px(COVER.1))
						.flex_shrink_0()
						.rounded(px(6.))
						.bg(theme.muted)
						.flex()
						.items_center()
						.justify_center()
						.text_color(theme.muted_foreground)
						.child(initial(&row.app.name))
						.into_any_element(),
				};
				let tag = match (row.app.version_code, row.latest) {
					_ if row.disabled => {
						Some(Badge::new(Tone::Muted, t!("hs.disabled_tag")).into_any_element())
					}
					_ if self.copies.contains(&row.app.package) => {
						Some(Badge::new(Tone::Neutral, t!("hs.copy")).into_any_element())
					}
					(Some(have), Some(latest)) if have >= latest => Some(
						Badge::new(Tone::Muted, t!("hs.latest"))
							.hollow()
							.into_any_element(),
					),
					(have, Some(latest)) if self.held.contains(&row.app.package) => Some(with_tip(
						("held-tip", ix),
						Badge::new(Tone::Muted, t!("hs.update_held")).hollow(),
						update_tip(have, Some(latest), row.installed),
					)),
					(have, Some(latest)) => Some(with_tip(
						("update-tip", ix),
						Badge::new(Tone::Accent, t!("hs.update", version = latest)),
						update_tip(have, Some(latest), row.installed),
					)),
					_ => None,
				};
				let version = row
					.app
					.version_code
					.map_or_else(String::new, |v| format!("v{v}"));
				let size = row
					.usage
					.map_or_else(|| "...".to_owned(), |u| format_bytes(u.total()));
				let breakdown = row.usage.map(|u| {
					t!(
						"hs.size_breakdown",
						apk = format_bytes(u.apk),
						obb = format_bytes(u.obb),
						data = format_bytes(u.data)
					)
					.into_owned()
				});
				let has_name = row.app.name != row.app.package;

				let c = self.app_cols;
				let package = row.app.package.clone();
				let selected = self.selected_apps.contains(&package);
				table_row(("app-row", ix), px(ROW_HEIGHT), selected, cx)
					.child(Checkbox::new(("app-check", ix)).checked(selected).on_click(
						cx.listener(move |this, checked: &bool, _, cx| {
							if *checked {
								this.selected_apps.insert(package.clone());
							} else {
								this.selected_apps.remove(&package);
							}
							cx.stop_propagation();
							cx.notify();
						}),
					))
					.child(cover)
					// Beside the name, so the version badge on the right still shows.
					.child(
						h_flex()
							.flex_1()
							.min_w(px(NAME_MIN))
							.gap_2()
							.child(
								div()
									.min_w_0()
									.truncate()
									.font_medium()
									.child(row.app.name.clone()),
							)
							.when(row.offline, |d| {
								d.child(
									div()
										.flex_shrink_0()
										.child(Badge::new(Tone::Danger, t!("hs.offline_tag"))),
								)
							}),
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
								.when(has_name, |d| d.child(row.app.package.clone())),
						)
					})
					.when(c[1], |r| {
						r.child(
							div()
								.w(px(VERSION_W))
								.flex_shrink_0()
								.text_right()
								.text_sm()
								.child(version),
						)
					})
					.when(c[2], |r| {
						r.child(
							div()
								.id(("app-size", ix))
								.w(px(SIZE_W))
								.flex_shrink_0()
								.text_right()
								.text_sm()
								.when_some(breakdown, |d, text| {
									d.tooltip(move |window, cx| {
										Tooltip::new(text.clone()).build(window, cx)
									})
								})
								.child(size),
						)
					})
					.when(c[3], |r| {
						r.child(h_flex().w(px(TAG_W)).flex_shrink_0().children(tag))
					})
					.child(self.app_menu(ix, &row.app, offline, cx.entity().downgrade()))
					.context_menu({
						let (engine, app, this) = (
							self.engine.clone(),
							row.app.clone(),
							cx.entity().downgrade(),
						);
						let serial = self.serial.clone().unwrap_or_default();
						move |menu, _, _| {
							app_menu_items(menu, &engine, &serial, &app, offline, this.clone())
						}
					})
					.into_any_element()
			})
			.collect()
	}

	pub(super) fn app_menu(
		&self,
		ix: usize,
		app: &AppInfo,
		offline: Option<bool>,
		this: WeakEntity<Self>,
	) -> impl IntoElement {
		let (engine, app) = (self.engine.clone(), app.clone());
		let serial = self.serial.clone().unwrap_or_default();
		Button::new(("app-menu", ix))
			.icon(Icon::from(AppIcon::Dots))
			.ghost()
			.small()
			.w(px(MENU_W))
			.dropdown_menu(move |menu, _, _| {
				app_menu_items(menu, &engine, &serial, &app, offline, this.clone())
			})
	}

	/// Ticked apps the list shows; the filter hides the rest from the actions too.
	fn selected_rows(&self) -> Vec<AppInfo> {
		self.rows
			.iter()
			.filter(|r| self.selected_apps.contains(&r.app.package))
			.map(|r| r.app.clone())
			.collect()
	}

	fn batch_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
		let apps = self.selected_rows();
		if apps.is_empty() {
			return None;
		}
		let theme = cx.theme().clone();
		let serial = self.serial.clone()?;
		let packages: Vec<String> = apps.iter().map(|a| a.package.clone()).collect();
		let internet = |id: &'static str, label: Cow<'static, str>, offline: bool| {
			let (engine, serial, packages) =
				(self.engine.clone(), serial.clone(), packages.clone());
			Button::new(id)
				.label(label)
				.outline()
				.small()
				.on_click(move |_, _, _| {
					engine.send(Command::SetOffline {
						serial: serial.clone(),
						packages: packages.clone(),
						offline,
					});
				})
		};
		let back_up = {
			let (engine, serial, apps) = (self.engine.clone(), serial.clone(), apps.clone());
			Button::new("batch-back-up")
				.label(t!("hs.back_up"))
				.outline()
				.small()
				.on_click(move |_, _, _| {
					engine.send(Command::BackUpAll {
						serial: serial.clone(),
						apps: apps.clone(),
					});
				})
		};
		let uninstall = {
			let (engine, serial, apps) = (self.engine.clone(), serial.clone(), apps.clone());
			Button::new("batch-uninstall")
				.label(t!("hs.uninstall"))
				.danger()
				.small()
				.on_click(move |_, window, cx| {
					open_uninstall(engine.clone(), serial.clone(), apps.clone(), window, cx);
				})
		};
		Some(
			toolbar()
				.child(
					div()
						.pr_2()
						.text_sm()
						.text_color(theme.muted_foreground)
						.child(t!("hs.selected", n = apps.len()).into_owned()),
				)
				.child(back_up)
				.when(self.root_works(), |d| {
					d.child(internet("batch-offline", t!("hs.internet_off"), true))
						.child(internet("batch-online", t!("hs.internet_on"), false))
				})
				.child(uninstall)
				.child(
					Button::new("batch-clear")
						.icon(Icon::new(IconName::Close))
						.ghost()
						.small()
						.tooltip(t!("hs.clear_selection"))
						.on_click(cx.listener(|this, _, _, cx| {
							this.selected_apps.clear();
							cx.notify();
						})),
				)
				.into_any_element(),
		)
	}

	pub(super) fn apps_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
		self.rebuild_rows(cx);
		let none_disabled =
			self.show_disabled && self.info.as_ref().is_some_and(|i| i.disabled.is_empty());
		let table = if none_disabled {
			centered(t!("hs.no_disabled").into_owned(), cx)
		} else if self.rows.is_empty() {
			centered(t!("hs.nothing").into_owned(), cx)
		} else {
			let list = uniform_list(
				"headset-apps",
				self.rows.len(),
				cx.processor(Self::render_app_rows),
			);
			framed_table(
				self.apps_header_row(cx),
				ScrollList::new("headset-apps-scroll", list),
				self.rows.len(),
				px(ROW_HEIGHT),
				cx,
			)
			.into_any_element()
		};
		v_flex()
			.size_full()
			.child(self.apps_toolbar(cx))
			.children(self.batch_bar(cx))
			.child(table)
			.into_any_element()
	}
}

/// The actions of an app row, for its "..." button and its right-click menu.
/// `offline` is `None` without root, which the internet switch needs.
pub(super) fn app_menu_items(
	menu: PopupMenu,
	engine: &Rc<Engine>,
	serial: &str,
	app: &AppInfo,
	offline: Option<bool>,
	this: WeakEntity<HeadsetView>,
) -> PopupMenu {
	let launch = Command::LaunchApp {
		serial: serial.to_owned(),
		package: app.package.clone(),
	};
	let stop = Command::StopApp {
		serial: serial.to_owned(),
		package: app.package.clone(),
	};
	let back_up = Command::BackUpSaves {
		serial: serial.to_owned(),
		app: app.clone(),
	};
	let (uninstall_engine, uninstall_serial, uninstall_app) =
		(engine.clone(), serial.to_owned(), app.clone());
	let save_item = |label: SharedString, with_saves: bool| {
		let (engine, serial, app) = (engine.clone(), serial.to_owned(), app.clone());
		PopupMenuItem::new(label).on_click(move |_, _, cx| {
			let picked = cx.prompt_for_paths(PathPromptOptions {
				files: false,
				directories: true,
				multiple: false,
				prompt: None,
			});
			let (engine, serial, app) = (engine.clone(), serial.clone(), app.clone());
			cx.spawn(async move |_| {
				if let Ok(Ok(Some(mut paths))) = picked.await
					&& let Some(dest) = paths.pop()
				{
					engine.send(Command::SaveApp {
						serial,
						app,
						dest,
						with_saves,
					});
				}
			})
			.detach();
		})
	};
	let log_app = app.clone();
	let editor_view = this.clone();
	menu.item(send_item(engine, t!("hs.launch").into(), launch))
		.item(send_item(engine, t!("hs.stop").into(), stop))
		.item(
			PopupMenuItem::new(t!("hs.app_log")).on_click(move |_, _, cx| {
				let event = HeadsetEvent::AppLog {
					package: log_app.package.clone(),
					name: log_app.name.clone(),
				};
				let _ = this.update(cx, |_, cx| cx.emit(event));
			}),
		)
		.when_some(offline, |menu, offline| {
			let command = Command::SetOffline {
				serial: serial.to_owned(),
				packages: vec![app.package.clone()],
				offline: !offline,
			};
			let label = if offline {
				t!("hs.internet_on")
			} else {
				t!("hs.internet_off")
			};
			menu.item(send_item(engine, label.into(), command))
		})
		.separator()
		.item(send_item(engine, t!("hs.back_up").into(), back_up))
		.item({
			let app = app.clone();
			PopupMenuItem::new(t!("hs.edit_saves")).on_click(move |_, window, cx| {
				let app = app.clone();
				let _ = editor_view.update(cx, |h, cx| h.open_editor(app, window, cx));
			})
		})
		.item(save_item(t!("hs.save_app").into(), false))
		.item(save_item(t!("hs.save_app_whole").into(), true))
		.separator()
		.item(
			PopupMenuItem::new(t!("hs.uninstall_button")).on_click(move |_, window, cx| {
				open_uninstall(
					uninstall_engine.clone(),
					uninstall_serial.clone(),
					vec![uninstall_app.clone()],
					window,
					cx,
				)
			}),
		)
}

/// Without a label the name is the package, whose first part (`com`) says nothing.
pub(super) fn initial(name: &str) -> String {
	let name = match name.rsplit_once('.') {
		Some((_, last)) if !name.contains(' ') => last,
		_ => name,
	};
	name.chars()
		.find(|c| c.is_alphanumeric())
		.map(|c| c.to_uppercase().to_string())
		.unwrap_or_default()
}

/// With the old dialog's two choices: back up saves first, delete OBB files.
pub(super) fn open_uninstall(
	engine: Rc<Engine>,
	serial: String,
	apps: Vec<AppInfo>,
	window: &mut Window,
	cx: &mut App,
) {
	let title = match apps.as_slice() {
		[app] => t!("hs.uninstall_title", name = app.name),
		_ => t!("hs.uninstall_many_title", n = apps.len()),
	}
	.into_owned();
	let muted = cx.theme().muted_foreground;
	let names = (apps.len() > 1).then(|| {
		apps.iter()
			.map(|a| a.name.as_str())
			.collect::<Vec<_>>()
			.join(", ")
	});
	let back_up = Rc::new(Cell::new(true));
	let remove_obb = Rc::new(Cell::new(true));
	window.open_dialog(cx, move |dialog, _, _| {
		let toggle = |id: &'static str, label: String, value: &Rc<Cell<bool>>| {
			let value = value.clone();
			Checkbox::new(id)
				.label(label)
				.checked(value.get())
				.on_click(move |checked: &bool, window, _| {
					value.set(*checked);
					window.refresh();
				})
		};
		let uninstall = {
			let (engine, serial, apps) = (engine.clone(), serial.clone(), apps.clone());
			let (back_up, remove_obb) = (back_up.clone(), remove_obb.clone());
			move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
				for app in &apps {
					engine.send(Command::Uninstall {
						serial: serial.clone(),
						app: app.clone(),
						back_up: back_up.get(),
						remove_obb: remove_obb.get(),
					});
				}
				window.close_dialog(cx);
			}
		};
		dialog
			.title(title.clone())
			.w(px(460.))
			.child(
				v_flex()
					.gap_3()
					.when_some(names.clone(), |d, names| {
						d.child(div().text_sm().text_color(muted).child(names))
					})
					.child(toggle("back-up", t!("hs.backup_first").into(), &back_up))
					.child(toggle(
						"remove-obb",
						t!("hs.delete_obb").into(),
						&remove_obb,
					)),
			)
			.footer(
				h_flex()
					.w_full()
					.justify_end()
					.gap_2()
					.child(
						Button::new("cancel")
							.label(t!("common.cancel"))
							.outline()
							.on_click(|_, window, cx| window.close_dialog(cx)),
					)
					.child(
						Button::new("uninstall")
							.label(t!("hs.uninstall"))
							.danger()
							.on_click(uninstall),
					),
			)
	});
}
