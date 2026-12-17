//! Text editor for files on the headset: a game's own files, shown in place of
//! the app list, or any one file from the file manager.

use rust_i18n::t;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::save_edit::SaveFile;
use quest_sideloader_core::{AppInfo, Command, Engine, format_bytes};

use crate::icons::AppIcon;
use crate::theme::Mono;
use crate::widgets::centered;

pub enum TextEditorEvent {
	Close,
}

pub struct TextEditor {
	engine: Rc<Engine>,
	serial: String,
	/// The game whose files are listed; `None` edits the one open file.
	app: Option<AppInfo>,
	files: Option<Result<Vec<SaveFile>, String>>,
	open: Option<String>,
	/// What the headset has, to tell whether there is anything to save.
	loaded: Option<Result<String, String>>,
	saving: bool,
	editor: Entity<EditorState>,
	/// Folders of the tree the user folded, by group and path.
	collapsed: std::collections::HashSet<String>,
}

impl EventEmitter<TextEditorEvent> for TextEditor {}

impl TextEditor {
	pub fn game(
		engine: Rc<Engine>,
		serial: String,
		app: AppInfo,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let mut this = Self::empty(engine, serial, Some(app), window, cx);
		this.reload_list();
		this
	}

	pub fn file(
		engine: Rc<Engine>,
		serial: String,
		path: String,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let mut this = Self::empty(engine, serial, None, window, cx);
		this.open(path, cx);
		this
	}

	fn empty(
		engine: Rc<Engine>,
		serial: String,
		app: Option<AppInfo>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		Self {
			engine,
			serial,
			app,
			files: None,
			open: None,
			loaded: None,
			saving: false,
			collapsed: Default::default(),
			editor: cx.new(|cx| EditorState::new(window, cx).line_number(true)),
		}
	}

	pub fn package(&self) -> Option<&str> {
		self.app.as_ref().map(|a| a.package.as_str())
	}

	fn reload_list(&mut self) {
		let Some(app) = &self.app else {
			return;
		};
		self.files = None;
		self.engine.send(Command::ListSaveFiles {
			serial: self.serial.clone(),
			package: app.package.clone(),
		});
	}

	pub fn set_files(&mut self, result: Result<Vec<SaveFile>, String>, cx: &mut Context<Self>) {
		self.files = Some(result);
		cx.notify();
	}

	fn open(&mut self, path: String, cx: &mut Context<Self>) {
		self.open = Some(path.clone());
		self.loaded = None;
		let serial = self.serial.clone();
		self.engine.send(match &self.app {
			Some(app) => Command::ReadSaveFile {
				serial,
				package: app.package.clone(),
				path,
			},
			None => Command::ReadTextFile { serial, path },
		});
		cx.notify();
	}

	pub fn set_text(
		&mut self,
		path: &str,
		result: Result<String, String>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if self.open.as_deref() != Some(path) {
			return;
		}
		if let Ok(text) = &result {
			let (text, language) = (text.clone(), language(path, text));
			self.editor.update(cx, |e, cx| {
				e.set_highlighter(language, cx);
				e.set_value(text, window, cx);
			});
		}
		self.loaded = Some(result);
		cx.notify();
	}

	pub fn written(&mut self, path: &str, ok: bool, cx: &mut Context<Self>) {
		if self.open.as_deref() != Some(path) {
			return;
		}
		self.saving = false;
		if ok {
			let text = self.editor.read(cx).value().to_string();
			self.loaded = Some(Ok(text));
		}
		cx.notify();
	}

	fn changed(&self, cx: &App) -> bool {
		match &self.loaded {
			Some(Ok(text)) => self.editor.read(cx).value().as_ref() != text.as_str(),
			_ => false,
		}
	}

	fn save(&mut self, cx: &mut Context<Self>) {
		let Some(path) = self.open.clone() else {
			return;
		};
		self.saving = true;
		let (serial, text) = (
			self.serial.clone(),
			self.editor.read(cx).value().to_string(),
		);
		self.engine.send(match &self.app {
			Some(app) => Command::WriteSaveFile {
				serial,
				app: app.clone(),
				path,
				text,
			},
			None => Command::WriteTextFile { serial, path, text },
		});
		cx.notify();
	}

	fn file_list(&self, cx: &mut Context<Self>) -> AnyElement {
		let theme = cx.theme().clone();
		let files = match &self.files {
			None => return centered(t!("edit.loading").into_owned(), cx),
			Some(Err(e)) => return centered(e.clone(), cx),
			Some(Ok(files)) if files.is_empty() => {
				return centered(t!("edit.no_files").into_owned(), cx);
			}
			Some(Ok(files)) => files.clone(),
		};
		let package = self.package().unwrap_or_default().to_owned();
		let (private, shared): (Vec<_>, Vec<_>) = files.into_iter().partition(SaveFile::private);
		let groups = [
			(
				"shared",
				format!("Android/data/{package}"),
				t!("edit.no_root_needed"),
				shared,
			),
			(
				"private",
				format!("/data/data/{package}"),
				t!("edit.root_needed"),
				private,
			),
		];
		let mut list = v_flex().gap_1();
		let mut ix = 0usize;
		for (group, title, access, files) in groups {
			if files.is_empty() {
				continue;
			}
			let entries: Vec<(String, SaveFile)> = files
				.into_iter()
				.map(|f| (f.short(&package).to_owned(), f))
				.collect();
			list = list.child(
				h_flex()
					.px_2()
					.pt_2()
					.pb_1()
					.gap_2()
					.child(
						div()
							.flex_1()
							.min_w_0()
							.truncate()
							.text_sm()
							.mono(cx)
							.child(title),
					)
					.child(
						div()
							.flex_shrink_0()
							.text_xs()
							.text_color(theme.muted_foreground)
							.child(access.into_owned()),
					),
			);
			for row in tree_rows(group, &entries, &self.collapsed) {
				ix += 1;
				let indent = px(8. + 14. * row.depth as f32);
				list = list.child(match row.kind {
					TreeRow::Dir { key, label, open } => h_flex()
						.id(("save-dir", ix))
						.pl(indent)
						.pr_2()
						.py_0p5()
						.gap_1()
						.rounded(theme.radius)
						.cursor_pointer()
						.hover(|s| s.bg(theme.list_hover))
						.on_click(cx.listener(move |this, _, _, cx| {
							if !this.collapsed.remove(&key) {
								this.collapsed.insert(key.clone());
							}
							cx.notify();
						}))
						.child(
							Icon::new(if open {
								IconName::ChevronDown
							} else {
								IconName::ChevronRight
							})
							.xsmall(),
						)
						.child(
							div()
								.min_w_0()
								.truncate()
								.text_sm()
								.text_color(theme.muted_foreground)
								.mono(cx)
								.child(label),
						)
						.into_any_element(),
					TreeRow::File { name, file } => {
						let selected = self.open.as_deref() == Some(file.path.as_str());
						let (path, tip) = (file.path.clone(), file.path.clone());
						h_flex()
							.id(("save-file", ix))
							.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
							// Lined up with a folder's name, past its chevron.
							.pl(indent + px(18.))
							.pr_2()
							.py_0p5()
							.gap_2()
							.rounded(theme.radius)
							.cursor_pointer()
							.when(selected, |d| d.bg(theme.list_active))
							.hover(|s| s.bg(theme.list_hover))
							.on_click(
								cx.listener(move |this, _, _, cx| this.open(path.clone(), cx)),
							)
							.child(
								div()
									.flex_1()
									.min_w_0()
									.truncate()
									.text_sm()
									.mono(cx)
									.child(name),
							)
							.child(
								div()
									.flex_shrink_0()
									.text_xs()
									.text_color(theme.muted_foreground)
									.child(format_bytes(file.size)),
							)
							.into_any_element()
					}
				});
			}
		}
		list.into_any_element()
	}
}

struct Row {
	depth: usize,
	kind: TreeRow,
}

enum TreeRow {
	Dir {
		key: String,
		label: String,
		open: bool,
	},
	File {
		name: String,
		file: SaveFile,
	},
}

#[derive(Default)]
struct Node {
	dirs: std::collections::BTreeMap<String, Node>,
	files: Vec<(String, SaveFile)>,
}

/// Folders before files, each sorted; a folder holding just one folder is
/// shown as one row with both names, the way code editors do.
fn tree_rows(
	group: &str,
	entries: &[(String, SaveFile)],
	collapsed: &std::collections::HashSet<String>,
) -> Vec<Row> {
	let mut root = Node::default();
	for (relative, file) in entries {
		let mut node = &mut root;
		let mut parts: Vec<&str> = relative.split('/').filter(|p| !p.is_empty()).collect();
		let name = parts.pop().unwrap_or_default();
		for part in parts {
			node = node.dirs.entry(part.to_owned()).or_default();
		}
		node.files.push((name.to_owned(), file.clone()));
	}
	let mut rows = Vec::new();
	emit(&root, group, 0, collapsed, &mut rows);
	rows
}

fn emit(
	node: &Node,
	prefix: &str,
	depth: usize,
	collapsed: &std::collections::HashSet<String>,
	rows: &mut Vec<Row>,
) {
	for (name, child) in &node.dirs {
		let (mut label, mut child) = (name.clone(), child);
		while child.files.is_empty() && child.dirs.len() == 1 {
			let (next, grandchild) = child.dirs.iter().next().expect("one folder");
			label = format!("{label}/{next}");
			child = grandchild;
		}
		let key = format!("{prefix}/{label}");
		let open = !collapsed.contains(&key);
		rows.push(Row {
			depth,
			kind: TreeRow::Dir {
				key: key.clone(),
				label,
				open,
			},
		});
		if open {
			emit(child, &key, depth + 1, collapsed, rows);
		}
	}
	let mut files: Vec<_> = node.files.iter().collect();
	files.sort_by_key(|a| a.0.to_lowercase());
	for (name, file) in files {
		rows.push(Row {
			depth,
			kind: TreeRow::File {
				name: name.clone(),
				file: file.clone(),
			},
		});
	}
}

impl Render for TextEditor {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme().clone();
		let changed = self.changed(cx);
		let body = match (&self.open, &self.loaded) {
			(None, _) => centered(t!("edit.pick").into_owned(), cx),
			(Some(_), None) => centered(t!("edit.loading").into_owned(), cx),
			(Some(_), Some(Err(e))) => centered(e.clone(), cx),
			(Some(_), Some(Ok(_))) => Editor::new(&self.editor).h_full().into_any_element(),
		};
		let (back, title, hint) = match &self.app {
			Some(app) => (
				t!("edit.back"),
				t!("edit.title", name = app.name).into_owned(),
				t!("edit.save_hint"),
			),
			None => (
				t!("edit.back_files"),
				self.open.clone().unwrap_or_default(),
				t!("edit.save_file_hint"),
			),
		};
		let toolbar = h_flex()
			.px_5()
			.py_3()
			.gap_3()
			.child(
				Button::new("edit-back")
					.icon(Icon::new(IconName::ChevronLeft))
					.label(back)
					.ghost()
					.small()
					.on_click(cx.listener(|_, _, _, cx| cx.emit(TextEditorEvent::Close))),
			)
			.child(
				div()
					.flex_1()
					.min_w_0()
					.truncate()
					.when(self.app.is_none(), |d| d.mono(cx))
					.child(title),
			)
			.child(
				Button::new("edit-reload")
					.icon(Icon::from(AppIcon::Refresh))
					.ghost()
					.small()
					.tooltip(t!("edit.reload"))
					.on_click(cx.listener(|this, _, _, cx| {
						this.reload_list();
						if let Some(path) = this.open.clone() {
							this.open(path, cx);
						}
						cx.notify();
					})),
			)
			.child(
				Button::new("edit-save")
					.label(t!("edit.save"))
					.primary()
					.small()
					.loading(self.saving)
					.disabled(!changed || self.saving)
					.tooltip(hint)
					.on_click(cx.listener(|this, _, _, cx| this.save(cx))),
			);
		let body = div().size_full().child(body);
		let content = if self.app.is_some() {
			// The divider drags; the group remembers the width by its id.
			h_resizable("edit-split")
				.child(
					resizable_panel()
						.size(px(320.))
						.size_range(px(160.)..px(900.))
						.child(
							div()
								.size_full()
								.p_2()
								.overflow_y_scrollbar()
								.child(self.file_list(cx)),
						),
				)
				.child(resizable_panel().child(body))
				.into_any_element()
		} else {
			body.into_any_element()
		};
		v_flex().size_full().child(toolbar).child(
			div()
				.flex_1()
				.min_h_0()
				.border_t_1()
				.border_color(theme.border)
				.child(content),
		)
	}
}

/// The highlighter for a file: by its extension, or by how it starts for the
/// `.dat` and `.sav` files games name as they like.
fn language(path: &str, text: &str) -> &'static str {
	let path = path.strip_suffix(".gz").unwrap_or(path);
	let extension = path
		.rsplit_once('.')
		.map(|(_, e)| e.to_ascii_lowercase())
		.unwrap_or_default();
	match extension.as_str() {
		"json" => "json",
		// The HTML grammar reads XML well enough.
		"xml" | "html" | "plist" => "html",
		"yaml" | "yml" => "yaml",
		"lua" => "lua",
		"toml" | "ini" | "cfg" | "conf" | "config" | "properties" => "toml",
		_ => match text.trim_start().chars().next() {
			Some('{' | '[') => "json",
			Some('<') => "html",
			_ => "text",
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use ::core::prelude::v1::test;

	#[test]
	fn folds_single_folder_chains() {
		let file = |path: &str| SaveFile {
			path: path.to_owned(),
			size: 1,
		};
		let entries = vec![
			("files/SaveData/Profile0/a.json.gz".to_owned(), file("a")),
			("files/SaveData/Profile0/b.json.gz".to_owned(), file("b")),
			("files/Logs/log.txt".to_owned(), file("c")),
			("top.json".to_owned(), file("d")),
		];
		let shape = |rows: &[Row]| -> Vec<String> {
			rows.iter()
				.map(|r| match &r.kind {
					TreeRow::Dir { label, .. } => format!("{}{label}/", r.depth),
					TreeRow::File { name, .. } => format!("{}{name}", r.depth),
				})
				.collect()
		};
		let mut collapsed = std::collections::HashSet::new();
		assert_eq!(
			shape(&tree_rows("g", &entries, &collapsed)),
			[
				"0files/",
				"1Logs/",
				"2log.txt",
				"1SaveData/Profile0/",
				"2a.json.gz",
				"2b.json.gz",
				"0top.json",
			]
		);
		collapsed.insert("g/files/SaveData/Profile0".to_owned());
		assert_eq!(
			shape(&tree_rows("g", &entries, &collapsed)),
			[
				"0files/",
				"1Logs/",
				"2log.txt",
				"1SaveData/Profile0/",
				"0top.json"
			]
		);
	}

	#[test]
	fn picks_highlighter() {
		assert_eq!(language("/a/b/prefs.xml", ""), "html");
		assert_eq!(language("/a/PlayerData.dat", "  {\"a\":1}"), "json");
		assert_eq!(language("/a/save.sav", "\u{1}bin"), "text");
		assert_eq!(language("/a/settings.INI", ""), "toml");
		assert_eq!(language("/a/Flags.json.gz", ""), "json");
	}
}
