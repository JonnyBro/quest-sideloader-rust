use rust_i18n::t;
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
	ActiveTheme, Disableable, Icon, IconName, Sizable, WindowExt, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::adb::RemoteEntry;
use quest_sideloader_core::adb::browse::{STORAGE_ROOT, in_storage, join, valid_name};
use quest_sideloader_core::{Command, Engine, format_bytes};

use super::text_editor::{TextEditor, TextEditorEvent, confirm_discard};
use crate::icons::AppIcon;
use crate::widgets::{Confirm, ScrollList, centered, confirm, format_date, prompt_name};
use jonny_rust_ui::table::{framed_table, table_head, table_row};
use jonny_rust_ui::theme::Mono;

const ROW_HEIGHT: f32 = 36.;
const SIZE_W: f32 = 96.;
const DATE_W: f32 = 150.;
const MODE_W: f32 = 100.;
const OWNER_W: f32 = 110.;

pub struct FilesView {
	engine: Rc<Engine>,
	serial: Option<String>,
	/// The hardware serial, the same over USB and Wi-Fi.
	headset: String,
	path: String,
	/// `None` while the folder loads.
	entries: Option<Result<Vec<RemoteEntry>, String>>,
	requested: Option<(String, String)>,
	selected: HashSet<String>,
	clipboard: Option<Clipboard>,
	/// Root works on this headset: the whole file system can be read and changed.
	root: bool,
	/// The warning about changing files outside `/sdcard` was accepted.
	outside_ok: bool,
	/// Shown in place of the list while a file is being edited.
	editor: Option<(Entity<TextEditor>, Subscription)>,
}

struct Clipboard {
	paths: Vec<String>,
	copy: bool,
}

impl FilesView {
	pub fn new(engine: Rc<Engine>) -> Self {
		Self {
			engine,
			serial: None,
			headset: String::new(),
			path: STORAGE_ROOT.to_owned(),
			entries: None,
			requested: None,
			selected: HashSet::new(),
			clipboard: None,
			root: false,
			outside_ok: false,
			editor: None,
		}
	}

	pub fn set_root(&mut self, root: bool, cx: &mut Context<Self>) {
		self.root = root;
		if !root && !in_storage(&self.path) {
			self.open(STORAGE_ROOT.to_owned(), cx);
		}
		cx.notify();
	}

	pub fn set_outside_ok(&mut self, ok: bool) {
		self.outside_ok = ok;
	}

	pub fn outside_ok(&self) -> bool {
		self.outside_ok
	}

	/// Outside `/sdcard` only root changes anything.
	fn writable(&self) -> bool {
		in_storage(&self.path) || self.root
	}

	/// The first change outside `/sdcard` asks first; `then` runs once it's
	/// accepted. Returns whether the caller may go on right away.
	fn may_change(
		&mut self,
		touched: &[String],
		then: FileAction,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> bool {
		let outside = !in_storage(&self.path) || touched.iter().any(|p| !in_storage(p));
		if !outside || self.outside_ok {
			return true;
		}
		let view = cx.entity().downgrade();
		window.open_alert_dialog(cx, move |alert, _, _| {
			let view = view.clone();
			let then = then.clone();
			alert
				.title(t!("files.outside_title").into_owned())
				.description(t!("files.outside_text").into_owned())
				.confirm()
				.ok_text(t!("files.outside_ok").into_owned())
				.cancel_text(t!("common.cancel").into_owned())
				.ok_variant(ButtonVariant::Danger)
				.on_ok(move |_, window, cx| {
					let then = then.clone();
					let _ = view.update(cx, |this, cx| {
						this.outside_ok = true;
						// After this dialog closes, so a dialog `then` opens survives.
						cx.defer_in(window, move |this, window, cx| then(this, window, cx));
					});
					true
				})
		});
		false
	}

	fn top(&self) -> &'static str {
		if self.root { "/" } else { STORAGE_ROOT }
	}

	pub fn set_serial(&mut self, serial: Option<String>, cx: &mut Context<Self>) {
		if self.serial == serial {
			return;
		}
		self.serial = serial;
		self.path = STORAGE_ROOT.to_owned();
		self.entries = None;
		self.requested = None;
		self.selected.clear();
		self.clipboard = None;
		cx.notify();
	}

	pub fn set_headset(&mut self, headset: String, serial: &str, cx: &mut Context<Self>) {
		if let Some((editor, _)) = &self.editor {
			editor.update(cx, |e, cx| e.follow(&headset, serial, cx));
		}
		self.headset = headset;
	}

	pub fn editor(&self) -> Option<&Entity<TextEditor>> {
		self.editor.as_ref().map(|(e, _)| e)
	}

	pub fn ensure_loaded(&mut self) {
		let current = self.serial.clone().map(|s| (s, self.path.clone()));
		if self.entries.is_none() && self.requested != current {
			self.load();
		}
	}

	pub fn set_listing(
		&mut self,
		serial: &str,
		path: &str,
		result: Result<Vec<RemoteEntry>, String>,
		cx: &mut Context<Self>,
	) {
		if self.serial.as_deref() != Some(serial) || self.path != path {
			return;
		}
		if let Ok(entries) = &result {
			self.selected
				.retain(|name| entries.iter().any(|e| &e.name == name));
		}
		self.entries = Some(result);
		cx.notify();
	}

	fn load(&mut self) {
		if let Some(serial) = &self.serial {
			self.requested = Some((serial.clone(), self.path.clone()));
			self.engine.send(Command::ListDir {
				serial: serial.clone(),
				path: self.path.clone(),
			});
		}
	}

	fn open(&mut self, path: String, cx: &mut Context<Self>) {
		self.path = path;
		self.entries = None;
		self.selected.clear();
		self.load();
		cx.notify();
	}

	fn listed(&self) -> &[RemoteEntry] {
		match &self.entries {
			Some(Ok(entries)) => entries,
			_ => &[],
		}
	}

	fn selected_paths(&self) -> Vec<String> {
		self.listed()
			.iter()
			.filter(|e| self.selected.contains(&e.name))
			.map(|e| join(&self.path, &e.name))
			.collect()
	}

	/// Uploads and downloads replace files that have the same name.
	fn confirm_replace(
		&self,
		taken: &[String],
		command: Command,
		window: &mut Window,
		cx: &mut App,
	) {
		if taken.is_empty() {
			self.engine.send(command);
			return;
		}
		let mut names = taken.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
		if taken.len() > 5 {
			names.push_str("...");
		}
		confirm(
			&self.engine,
			Confirm {
				title: t!("files.replace_title").into_owned(),
				text: t!("files.replace_text", names = names).into_owned(),
				ok: t!("files.replace_ok").into_owned(),
				danger: true,
			},
			command,
			window,
			cx,
		);
	}

	fn pull(&self, paths: Vec<String>, cx: &mut Context<Self>) {
		let Some(serial) = self.serial.clone() else {
			return;
		};
		if paths.is_empty() {
			return;
		}
		let dest = cx.prompt_for_paths(PathPromptOptions {
			files: false,
			directories: true,
			multiple: false,
			prompt: None,
		});
		let this = cx.entity().downgrade();
		cx.spawn(async move |_, cx| {
			if let Ok(Ok(Some(mut dirs))) = dest.await
				&& let Some(dest) = dirs.pop()
			{
				let taken: Vec<String> = paths
					.iter()
					.filter_map(|p| p.rsplit('/').next())
					.filter(|name| dest.join(name).exists())
					.map(str::to_owned)
					.collect();
				let command = Command::PullFiles {
					serial,
					paths,
					dest,
				};
				let _ = this.update_in(cx, |this, window, cx| {
					this.confirm_replace(&taken, command, window, cx)
				});
			}
		})
		.detach();
	}

	fn pick_and_push(&mut self, directories: bool, window: &mut Window, cx: &mut Context<Self>) {
		let again: FileAction =
			Rc::new(move |this, window, cx| this.pick_and_push(directories, window, cx));
		if !self.may_change(&[], again, window, cx) {
			return;
		}
		let paths = cx.prompt_for_paths(PathPromptOptions {
			files: !directories,
			directories,
			multiple: true,
			prompt: None,
		});
		let this = cx.entity().downgrade();
		cx.spawn(async move |_, cx| {
			if let Ok(Ok(Some(paths))) = paths.await {
				let _ = this.update_in(cx, |this, window, cx| this.push(paths, window, cx));
			}
		})
		.detach();
	}

	fn push(&mut self, local: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
		let retry = local.clone();
		let again: FileAction =
			Rc::new(move |this, window, cx| this.push(retry.clone(), window, cx));
		if !self.writable() || !self.may_change(&[], again, window, cx) {
			return;
		}
		if let Some(serial) = self.serial.clone()
			&& !local.is_empty()
			&& self.writable()
		{
			// Shared storage ignores the case of names.
			let key = |name: &str| {
				if in_storage(&self.path) {
					name.to_lowercase()
				} else {
					name.to_owned()
				}
			};
			let there: HashSet<String> = self.listed().iter().map(|e| key(&e.name)).collect();
			let taken: Vec<String> = local
				.iter()
				.filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
				.filter(|name| there.contains(&key(name)))
				.collect();
			let command = Command::PushFiles {
				serial,
				local,
				dir: self.path.clone(),
			};
			self.confirm_replace(&taken, command, window, cx);
		}
	}

	fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(serial) = self.serial.clone() else {
			return;
		};
		let paths = self.selected_paths();
		if !self.may_change(
			&paths,
			Rc::new(|this, w, cx| this.delete(w, cx)),
			window,
			cx,
		) {
			return;
		}
		let text = match paths.as_slice() {
			[] => return,
			[one] => t!("files.delete_one", name = one).into_owned(),
			_ => t!("files.delete_many", n = paths.len()).into_owned(),
		};
		confirm(
			&self.engine,
			Confirm {
				title: t!("files.delete_title").into_owned(),
				text,
				ok: t!("common.delete").into_owned(),
				danger: true,
			},
			Command::DeleteFiles {
				serial,
				paths,
				dir: self.path.clone(),
			},
			window,
			cx,
		);
	}

	fn pick_up(&mut self, copy: bool, cx: &mut Context<Self>) {
		let paths = self.selected_paths();
		if !paths.is_empty() {
			self.clipboard = Some(Clipboard { paths, copy });
			self.selected.clear();
			cx.notify();
		}
	}

	fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(serial) = self.serial.clone() else {
			return;
		};
		// Moving takes files away from where they were; copying only reads them.
		let touched = match &self.clipboard {
			Some(c) if !c.copy => c.paths.clone(),
			Some(_) => Vec::new(),
			None => return,
		};
		if !self.may_change(
			&touched,
			Rc::new(|this, w, cx| this.paste(w, cx)),
			window,
			cx,
		) {
			return;
		}
		let Some(clipboard) = self.clipboard.take() else {
			return;
		};
		self.engine.send(Command::PasteFiles {
			serial,
			paths: clipboard.paths.clone(),
			dir: self.path.clone(),
			copy: clipboard.copy,
		});
		// A copy can be pasted again elsewhere; moved files are gone from their place.
		if clipboard.copy {
			self.clipboard = Some(clipboard);
		}
		cx.notify();
	}

	fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(serial) = self.serial.clone() else {
			return;
		};
		if !self.may_change(
			&[],
			Rc::new(|this, w, cx| this.new_folder(w, cx)),
			window,
			cx,
		) {
			return;
		}
		let (engine, dir) = (self.engine.clone(), self.path.clone());
		prompt_name(
			t!("files.new_folder").into_owned(),
			"",
			t!("files.create").into_owned(),
			valid_name,
			move |name, _| {
				engine.send(Command::MakeDir {
					serial: serial.clone(),
					dir: dir.clone(),
					name,
				})
			},
			window,
			cx,
		);
	}

	/// The selected file, when exactly one plain file is selected.
	fn selected_file(&self) -> Option<String> {
		let [name] = self.selected.iter().collect::<Vec<_>>()[..] else {
			return None;
		};
		self.listed()
			.iter()
			.find(|e| &e.name == name && !e.is_dir)
			.map(|e| join(&self.path, &e.name))
	}

	fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let (Some(serial), Some(path)) = (self.serial.clone(), self.selected_file()) else {
			return;
		};
		let touched = [path.clone()];
		if !self.may_change(
			&touched,
			Rc::new(|this, w, cx| this.edit(w, cx)),
			window,
			cx,
		) {
			return;
		}
		// Out of sight here means it belongs to another headset.
		if let Some((editor, _)) = &self.editor
			&& editor.read(cx).unsaved(cx)
		{
			let view = cx.entity().downgrade();
			confirm_discard(
				move |window, cx| {
					let _ = view.update(cx, |this, cx| {
						this.editor = None;
						this.edit(window, cx);
					});
				},
				window,
				cx,
			);
			return;
		}
		let (engine, headset) = (self.engine.clone(), self.headset.clone());
		let editor = cx.new(|cx| TextEditor::file(engine, (serial, headset), path, window, cx));
		let subscription = cx.subscribe(&editor, |this, _, event, cx| match event {
			TextEditorEvent::Close => {
				this.editor = None;
				let path = this.path.clone();
				this.open(path, cx);
			}
		});
		self.editor = Some((editor, subscription));
		cx.notify();
	}

	pub fn editor_text(
		&mut self,
		path: &str,
		result: Result<quest_sideloader_core::save_edit::Opened, String>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some((editor, _)) = &self.editor
			&& self.serial.as_deref() == Some(editor.read(cx).serial())
		{
			editor.update(cx, |e, cx| e.set_text(path, result, window, cx));
		}
	}

	pub fn editor_written(&mut self, serial: &str, path: &str, ok: bool, cx: &mut Context<Self>) {
		if let Some((editor, _)) = &self.editor {
			editor.update(cx, |e, cx| e.written(serial, path, ok, cx));
		}
	}

	fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(serial) = self.serial.clone() else {
			return;
		};
		if self.selected.len() != 1 {
			return;
		}
		let Some(from) = self.selected.iter().next().cloned() else {
			return;
		};
		let touched = [join(&self.path, &from)];
		if !self.may_change(
			&touched,
			Rc::new(|this, w, cx| this.rename(w, cx)),
			window,
			cx,
		) {
			return;
		}
		let (engine, dir) = (self.engine.clone(), self.path.clone());
		let initial = from.clone();
		prompt_name(
			t!("files.rename_title", name = from).into_owned(),
			&initial,
			t!("files.rename").into_owned(),
			valid_name,
			move |to, _| {
				if to != from {
					engine.send(Command::RenameFile {
						serial: serial.clone(),
						dir: dir.clone(),
						from: from.clone(),
						to,
					});
				}
			},
			window,
			cx,
		);
	}

	fn breadcrumbs(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let top = self.top();
		let relative = self.path.strip_prefix(top).unwrap_or_default();
		let mut crumbs = vec![(top.to_owned(), top.to_owned())];
		let mut current = top.to_owned();
		for part in relative.split('/').filter(|p| !p.is_empty()) {
			current = join(&current, part);
			crumbs.push((part.to_owned(), current.clone()));
		}
		let last = crumbs.len() - 1;
		let separator = theme.muted_foreground.opacity(0.5);
		h_flex()
			.flex_1()
			.min_w_0()
			.gap_1()
			.overflow_hidden()
			.mono(cx)
			.text_sm()
			.children(crumbs.into_iter().enumerate().map(|(ix, (label, path))| {
				h_flex()
					.gap_1()
					.flex_shrink_0()
					.when(ix > 0 && !(ix == 1 && top == "/"), |d| {
						d.child(div().text_color(separator).child("/"))
					})
					.child(if ix == last {
						div().px_1().text_xs().child(label).into_any_element()
					} else {
						Button::new(("crumb", ix))
							.label(label)
							.ghost()
							.xsmall()
							.on_click(
								cx.listener(move |this, _, _, cx| this.open(path.clone(), cx)),
							)
							.into_any_element()
					})
			}))
	}

	fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let parent = (self.path != self.top())
			.then(|| {
				self.path
					.rsplit_once('/')
					.map(|(p, _)| if p.is_empty() { "/" } else { p }.to_owned())
			})
			.flatten();
		let has_selection = !self.selected.is_empty();
		let writable = self.writable();
		let navigation = h_flex()
			.gap_2()
			.child(
				Button::new("up")
					.icon(Icon::new(IconName::ArrowUp))
					.ghost()
					.small()
					.tooltip(t!("files.up"))
					.disabled(parent.is_none())
					.on_click(cx.listener(move |this, _, _, cx| {
						if let Some(parent) = parent.clone() {
							this.open(parent, cx);
						}
					})),
			)
			.child(
				Button::new("reload")
					.icon(Icon::from(AppIcon::Refresh))
					.ghost()
					.small()
					.tooltip(t!("files.reload"))
					.loading(self.entries.is_none())
					.on_click(cx.listener(|this, _, _, cx| {
						let path = this.path.clone();
						this.open(path, cx);
					})),
			)
			.child(self.breadcrumbs(cx));
		let selection = h_flex()
			.gap_2()
			.flex_wrap()
			.child(
				Button::new("copy")
					.icon(Icon::new(IconName::Copy))
					.ghost()
					.small()
					.tooltip(t!("files.copy_hint"))
					.disabled(!has_selection || !writable)
					.on_click(cx.listener(|this, _, _, cx| this.pick_up(true, cx))),
			)
			.child(
				Button::new("cut")
					.icon(Icon::from(AppIcon::Cut))
					.ghost()
					.small()
					.tooltip(t!("files.cut_hint"))
					.disabled(!has_selection || !writable)
					.on_click(cx.listener(|this, _, _, cx| this.pick_up(false, cx))),
			)
			.children(self.clipboard.as_ref().map(|clipboard| {
				let label = format!("{} ({})", t!("files.paste"), clipboard.paths.len());
				let tip = if clipboard.copy {
					t!("files.paste_copy_hint")
				} else {
					t!("files.paste_move_hint")
				};
				h_flex()
					.child(
						Button::new("paste")
							.icon(Icon::from(AppIcon::Paste))
							.label(label)
							.outline()
							.small()
							.tooltip(tip)
							.disabled(!writable)
							.on_click(cx.listener(|this, _, window, cx| this.paste(window, cx))),
					)
					.child(
						Button::new("clear-clipboard")
							.icon(Icon::new(IconName::Close))
							.ghost()
							.xsmall()
							.tooltip(t!("files.clear_clipboard"))
							.on_click(cx.listener(|this, _, _, cx| {
								this.clipboard = None;
								cx.notify();
							})),
					)
			}))
			.child(
				Button::new("edit")
					.label(t!("files.edit"))
					.outline()
					.small()
					.disabled(self.selected_file().is_none() || !writable)
					.tooltip(t!("files.edit_hint"))
					.on_click(cx.listener(|this, _, window, cx| this.edit(window, cx))),
			)
			.child(
				Button::new("rename")
					.label(t!("files.rename"))
					.outline()
					.small()
					.disabled(self.selected.len() != 1 || !writable)
					.on_click(cx.listener(|this, _, window, cx| this.rename(window, cx))),
			)
			.child(
				Button::new("delete")
					.icon(Icon::from(AppIcon::Trash))
					.label(t!("common.delete"))
					.outline()
					.small()
					.disabled(!has_selection || !writable)
					.on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
			)
			.child(
				Button::new("pull")
					.icon(Icon::from(AppIcon::Downloads))
					.label(t!("files.pull"))
					.outline()
					.small()
					.disabled(!has_selection)
					.tooltip(t!("files.pull_hint"))
					.on_click(cx.listener(|this, _, _, cx| {
						let paths = this.selected_paths();
						this.pull(paths, cx);
					})),
			);
		let create = h_flex()
			.gap_2()
			.flex_wrap()
			.child(
				Button::new("new-folder")
					.icon(Icon::new(IconName::FolderOpen))
					.label(t!("files.new_folder"))
					.outline()
					.small()
					.disabled(!writable)
					.on_click(cx.listener(|this, _, window, cx| this.new_folder(window, cx))),
			)
			.child(
				Button::new("push-folder")
					.label(t!("files.push_folder"))
					.outline()
					.small()
					.disabled(!writable)
					.on_click(
						cx.listener(|this, _, window, cx| this.pick_and_push(true, window, cx)),
					),
			)
			.child(
				Button::new("push-files")
					.icon(Icon::from(AppIcon::Upload))
					.label(t!("files.push_files"))
					.primary()
					.small()
					.disabled(!writable)
					.tooltip(t!("files.push_hint"))
					.on_click(
						cx.listener(|this, _, window, cx| this.pick_and_push(false, window, cx)),
					),
			);
		v_flex().gap_2().px_5().pb_3().child(navigation).child(
			h_flex()
				.gap_2()
				.flex_wrap()
				.justify_between()
				.child(selection)
				.child(create),
		)
	}

	fn header_row(&self, cx: &mut Context<Self>) -> Div {
		let entries = self.listed();
		let all = !entries.is_empty() && self.selected.len() == entries.len();
		table_head(cx)
			.child(
				Checkbox::new("select-all")
					.checked(all)
					.disabled(entries.is_empty())
					.on_click(cx.listener(|this, checked: &bool, _, cx| {
						this.selected = if *checked {
							this.listed().iter().map(|e| e.name.clone()).collect()
						} else {
							HashSet::new()
						};
						cx.notify();
					})),
			)
			.child(
				div()
					.flex_1()
					.min_w_0()
					.child(t!("hs.col_name").into_owned()),
			)
			.child(
				div()
					.w(px(MODE_W))
					.flex_shrink_0()
					.child(t!("files.col_mode").into_owned()),
			)
			.child(
				div()
					.w(px(OWNER_W))
					.flex_shrink_0()
					.child(t!("files.col_owner").into_owned()),
			)
			.child(
				div()
					.w(px(OWNER_W))
					.flex_shrink_0()
					.child(t!("files.col_group").into_owned()),
			)
			.child(
				div()
					.w(px(DATE_W))
					.flex_shrink_0()
					.child(t!("files.col_modified").into_owned()),
			)
			.child(
				div()
					.w(px(SIZE_W))
					.flex_shrink_0()
					.text_right()
					.child(t!("hs.col_size").into_owned()),
			)
	}

	fn render_rows(
		&mut self,
		range: Range<usize>,
		_window: &mut Window,
		cx: &mut Context<Self>,
	) -> Vec<AnyElement> {
		let theme = cx.theme().clone();
		let entries = self.listed();
		range
			.filter_map(|ix| entries.get(ix).map(|e| (ix, e)))
			.map(|(ix, entry)| {
				let name = entry.name.clone();
				let path = join(&self.path, &entry.name);
				let is_dir = entry.is_dir;
				let icon = if is_dir {
					Icon::new(IconName::Folder).text_color(theme.link)
				} else {
					Icon::from(AppIcon::File).text_color(theme.muted_foreground)
				};
				table_row(
					("file-row", ix),
					px(ROW_HEIGHT),
					self.selected.contains(&entry.name),
					cx,
				)
				.when(is_dir, |r| r.cursor_pointer())
				.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
					if is_dir {
						this.open(path.clone(), cx);
					} else if event.click_count() == 1 {
						if !this.selected.remove(&name) {
							this.selected.insert(name.clone());
						}
						cx.notify();
					}
				}))
				.child({
					let name = entry.name.clone();
					Checkbox::new(("file-check", ix))
						.checked(self.selected.contains(&entry.name))
						.on_click(cx.listener(move |this, checked: &bool, _, cx| {
							if *checked {
								this.selected.insert(name.clone());
							} else {
								this.selected.remove(&name);
							}
							cx.stop_propagation();
							cx.notify();
						}))
				})
				.child(
					h_flex()
						.flex_1()
						.min_w_0()
						.gap_2()
						.child(icon.small())
						.child(div().truncate().child(entry.name.clone())),
				)
				.child(
					div()
						.w(px(MODE_W))
						.flex_shrink_0()
						.text_sm()
						.text_color(theme.muted_foreground)
						.mono(cx)
						.child(entry.mode.clone()),
				)
				.children([&entry.owner, &entry.group].map(|name| {
					div()
						.w(px(OWNER_W))
						.flex_shrink_0()
						.truncate()
						.text_sm()
						.text_color(theme.muted_foreground)
						.child(name.clone())
				}))
				.child(
					div()
						.w(px(DATE_W))
						.flex_shrink_0()
						.text_sm()
						.text_color(theme.muted_foreground)
						.child(format_date(entry.modified)),
				)
				.child(
					div()
						.w(px(SIZE_W))
						.flex_shrink_0()
						.text_right()
						.text_sm()
						.child(if is_dir {
							String::new()
						} else {
							format_bytes(entry.size)
						}),
				)
				.context_menu({
					let (view, name) = (cx.entity().downgrade(), entry.name.clone());
					move |menu, _, cx| file_menu(menu, &view, &name, is_dir, cx)
				})
				.into_any_element()
			})
			.collect()
	}
}

type FileAction = Rc<dyn Fn(&mut FilesView, &mut Window, &mut Context<FilesView>)>;

/// Right-clicking outside the selection selects just that row, as file
/// managers do; the actions then work on the selection.
fn file_menu(
	menu: PopupMenu,
	view: &WeakEntity<FilesView>,
	name: &str,
	is_dir: bool,
	cx: &mut Context<PopupMenu>,
) -> PopupMenu {
	let Some(entity) = view.upgrade() else {
		return menu;
	};
	let (single, can_paste, dir, writable) = entity.update(cx, |this, cx| {
		if !this.selected.contains(name) {
			this.selected.clear();
			this.selected.insert(name.to_owned());
			cx.notify();
		}
		(
			this.selected.len() == 1,
			this.clipboard.is_some(),
			join(&this.path, name),
			this.writable(),
		)
	});
	let action = |label: SharedString, f: FileAction| {
		let view = view.clone();
		PopupMenuItem::new(label).on_click(move |_, window, cx| {
			let f = f.clone();
			let _ = view.update(cx, |this, cx| f(this, window, cx));
		})
	};
	let menu = if is_dir && single {
		menu.item(action(
			t!("common.open").into(),
			Rc::new(move |this, _, cx| this.open(dir.clone(), cx)),
		))
		.separator()
	} else {
		menu
	};
	let menu = menu.item(action(
		t!("files.pull").into(),
		Rc::new(|this, _, cx| {
			let paths = this.selected_paths();
			this.pull(paths, cx)
		}),
	));
	if !writable {
		return menu;
	}
	menu.separator()
		.item(action(
			t!("files.copy").into(),
			Rc::new(|this, _, cx| this.pick_up(true, cx)),
		))
		.item(action(
			t!("files.cut").into(),
			Rc::new(|this, _, cx| this.pick_up(false, cx)),
		))
		.when(can_paste, |menu| {
			menu.item(action(
				t!("files.paste").into(),
				Rc::new(|this, window, cx| this.paste(window, cx)),
			))
		})
		.separator()
		.when(single && !is_dir, |menu| {
			menu.item(action(
				t!("files.edit").into(),
				Rc::new(|this, window, cx| this.edit(window, cx)),
			))
		})
		.when(single, |menu| {
			menu.item(action(
				t!("files.rename").into(),
				Rc::new(|this, window, cx| this.rename(window, cx)),
			))
		})
		.item(action(
			t!("common.delete").into(),
			Rc::new(|this, window, cx| this.delete(window, cx)),
		))
}

impl Render for FilesView {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		if let Some((editor, _)) = &self.editor
			&& self.serial.as_deref() == Some(editor.read(cx).serial())
		{
			return div().size_full().child(editor.clone()).into_any_element();
		}
		let body = match &self.entries {
			None => centered(t!("files.loading").into_owned(), cx),
			Some(Err(e)) if !in_storage(&self.path) => v_flex()
				.size_full()
				.items_center()
				.justify_center()
				.gap_3()
				.child(
					div()
						.max_w(px(560.))
						.text_center()
						.text_color(cx.theme().muted_foreground)
						.child(e.clone()),
				)
				.child(
					Button::new("files-home")
						.label(t!("files.back_to_storage"))
						.outline()
						.small()
						.on_click(
							cx.listener(|this, _, _, cx| this.open(STORAGE_ROOT.to_owned(), cx)),
						),
				)
				.into_any_element(),
			Some(Err(e)) => centered(e.clone(), cx),
			Some(Ok(entries)) if entries.is_empty() => centered(t!("files.empty").into_owned(), cx),
			Some(Ok(entries)) => {
				let count = entries.len();
				let rows = uniform_list("headset-files", count, cx.processor(Self::render_rows));
				framed_table(
					self.header_row(cx),
					ScrollList::new("headset-files-scroll", rows),
					count,
					px(ROW_HEIGHT),
					cx,
				)
				.into_any_element()
			}
		};
		let drop_tint = cx.theme().primary.opacity(0.08);
		let drop_border = cx.theme().primary;
		v_flex()
			.id("files")
			.size_full()
			.drag_over::<ExternalPaths>(move |style, _, _, _| {
				style.bg(drop_tint).border_2().border_color(drop_border)
			})
			// Dropped files go into the open folder instead of being installed.
			.on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
				this.push(paths.paths().to_vec(), window, cx);
				cx.stop_propagation();
			}))
			.child(self.toolbar(cx))
			.when(!self.writable(), |d| {
				d.child(
					div()
						.px_5()
						.pb_3()
						.text_sm()
						.text_color(cx.theme().muted_foreground)
						.child(t!("files.read_only").into_owned()),
				)
			})
			.child(body)
			.into_any_element()
	}
}
