//! Text editor for files on the headset: a game's own files, shown in place of
//! the app list, or any one file from the file manager.

use rust_i18n::t;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
	ActiveTheme, Disableable, Icon, IconName, Sizable, StyledExt, WindowExt, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::prefs::{AddError, PrefKind, Prefs, is_prefs_path};
use quest_sideloader_core::save_edit::{Opened, SaveFile};
use quest_sideloader_core::{AppInfo, Command, Engine, format_bytes};

use crate::icons::AppIcon;
use crate::widgets::centered;
use jonny_rust_ui::page::toolbar;
use jonny_rust_ui::theme::Mono;

pub enum TextEditorEvent {
	Close,
}

pub struct TextEditor {
	engine: Rc<Engine>,
	serial: String,
	/// The hardware serial: `serial` changes when the headset moves to Wi-Fi.
	headset: String,
	/// The game whose files are listed; `None` edits the one open file.
	app: Option<AppInfo>,
	files: Option<Result<Vec<SaveFile>, String>>,
	open: Option<String>,
	/// What the headset has, to tell whether there is anything to save.
	loaded: Option<Result<String, String>>,
	saving: Option<Saving>,
	editor: Entity<EditorState>,
	/// Folders of the tree the user folded, by group and path.
	collapsed: std::collections::HashSet<String>,
	/// The open `shared_prefs` file as a table, when it reads as one.
	table: Option<PrefsTable>,
	/// The user picked text over the table; kept for the next files.
	as_text: bool,
	/// The file before its first edit from this app, kept on the PC.
	original: Option<String>,
	/// Outlives the table, which is rebuilt after every add or removal.
	prefs_bar: PrefsBar,
}

/// What was sent to the headset; typing goes on meanwhile.
struct Saving {
	serial: String,
	path: String,
	text: String,
}

type Then = Rc<dyn Fn(&mut TextEditor, &mut Context<TextEditor>)>;

struct PrefsBar {
	search: Entity<InputState>,
	name: Entity<InputState>,
	value: Entity<InputState>,
	kind: PrefKind,
	error: Option<String>,
	_search: Subscription,
}

struct PrefsTable {
	prefs: Prefs,
	/// `None` for values edited with a switch or only as text.
	inputs: Vec<Option<Entity<InputState>>>,
	/// Rows whose input doesn't fit the type; the text keeps the old value.
	invalid: std::collections::HashSet<usize>,
	_changes: Vec<Subscription>,
}

impl EventEmitter<TextEditorEvent> for TextEditor {}

impl TextEditor {
	pub fn game(
		engine: Rc<Engine>,
		(serial, headset): (String, String),
		app: AppInfo,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let mut this = Self::empty(engine, (serial, headset), Some(app), window, cx);
		this.reload_list();
		this
	}

	pub fn file(
		engine: Rc<Engine>,
		(serial, headset): (String, String),
		path: String,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let mut this = Self::empty(engine, (serial, headset), None, window, cx);
		this.open(path, cx);
		this
	}

	fn empty(
		engine: Rc<Engine>,
		(serial, headset): (String, String),
		app: Option<AppInfo>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		Self {
			engine,
			serial,
			headset,
			app,
			files: None,
			open: None,
			loaded: None,
			saving: None,
			collapsed: Default::default(),
			table: None,
			as_text: false,
			original: None,
			prefs_bar: PrefsBar::new(window, cx),
			editor: cx.new(|cx| EditorState::new(window, cx).line_number(true)),
		}
	}

	/// The table changed as a whole: write it into the text and build it anew.
	fn rewrite_prefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(table) = &self.table else {
			return;
		};
		let xml = table.prefs.to_xml();
		self.editor.update(cx, |e, cx| e.set_value(xml, window, cx));
		self.build_table(window, cx);
		cx.notify();
	}

	fn add_pref(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let bar = &self.prefs_bar;
		let name = bar.name.read(cx).value().trim().to_owned();
		let kind = bar.kind;
		let value = match bar.value.read(cx).value().trim() {
			"" if kind == PrefKind::Boolean => "false".to_owned(),
			value => value.to_owned(),
		};
		let Some(table) = &mut self.table else {
			return;
		};
		self.prefs_bar.error = match table.prefs.add(&name, kind, &value) {
			Ok(()) => None,
			Err(AddError::NoName) => Some(t!("edit.add_no_name").into_owned()),
			Err(AddError::Taken) => Some(t!("edit.add_taken", name = name).into_owned()),
			Err(AddError::BadValue) => {
				Some(t!("edit.bad_value_new", kind = kind.tag()).into_owned())
			}
		};
		if self.prefs_bar.error.is_none() {
			for input in [&self.prefs_bar.name, &self.prefs_bar.value] {
				input.update(cx, |i, cx| i.set_value("", window, cx));
			}
			self.rewrite_prefs(window, cx);
		}
		cx.notify();
	}

	fn remove_pref(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
		if let Some(table) = &mut self.table {
			table.prefs.remove(ix);
			self.rewrite_prefs(window, cx);
		}
	}

	pub fn package(&self) -> Option<&str> {
		self.app.as_ref().map(|a| a.package.as_str())
	}

	pub fn serial(&self) -> &str {
		&self.serial
	}

	/// The same headset under another adb serial: carry on there.
	pub fn follow(&mut self, headset: &str, serial: &str, cx: &mut Context<Self>) {
		if self.headset != headset || self.serial == serial {
			return;
		}
		self.serial = serial.to_owned();
		if self.files.is_none() {
			self.reload_list();
		}
		if self.loaded.is_none()
			&& let Some(path) = self.open.clone()
		{
			self.open(path, cx);
		}
	}

	/// The open file has edits that were neither saved nor sent.
	pub fn unsaved(&self, cx: &App) -> bool {
		self.changed(cx)
			&& !self.saving.as_ref().is_some_and(|s| {
				self.open.as_deref() == Some(s.path.as_str())
					&& self.editor.read(cx).value().as_ref() == s.text.as_str()
			})
	}

	pub fn saving(&self) -> bool {
		self.saving.is_some()
	}

	/// Runs `then`, asking first when it would lose edits.
	fn leave(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) {
		if !self.unsaved(cx) {
			then(self, cx);
			return;
		}
		let view = cx.entity().downgrade();
		confirm_discard(
			move |_, cx| {
				let _ = view.update(cx, |this, cx| then(this, cx));
			},
			window,
			cx,
		);
	}

	fn pick(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
		// Reading a file that is still being written could show the old text.
		if self.saving.as_ref().is_some_and(|s| s.path == path) {
			return;
		}
		self.leave(
			Rc::new(move |this, cx| this.open(path.clone(), cx)),
			window,
			cx,
		);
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
		result: Result<Opened, String>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if self.open.as_deref() != Some(path) {
			return;
		}
		self.original = None;
		if let Ok(opened) = &result {
			let (text, language) = (opened.text.clone(), language(path, &opened.text));
			self.editor.update(cx, |e, cx| {
				e.set_highlighter(language, cx);
				e.set_value(text, window, cx);
			});
			self.original = opened.original.clone();
		}
		self.loaded = Some(result.map(|o| o.text));
		self.build_table(window, cx);
		cx.notify();
	}

	/// From the editor's text, so edits made as text show up in the table.
	fn build_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.table = None;
		let Some(path) = self.open.clone().filter(|p| is_prefs_path(p)) else {
			return;
		};
		if !matches!(self.loaded, Some(Ok(_))) {
			return;
		}
		let text = self.editor.read(cx).value().to_string();
		let Some(prefs) = Prefs::parse(&path, &text) else {
			return;
		};
		let (mut inputs, mut changes) = (Vec::new(), Vec::new());
		for (ix, pref) in prefs.entries.iter().enumerate() {
			if !pref.kind.editable() || pref.kind == PrefKind::Boolean || pref.value.contains('\n')
			{
				inputs.push(None);
				continue;
			}
			let value = pref.value.clone();
			let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
			changes.push(cx.subscribe_in(
				&input,
				window,
				move |this: &mut Self, input, event: &InputEvent, window, cx| {
					if matches!(event, InputEvent::Change) {
						let value = input.read(cx).value().to_string();
						this.edit_pref(ix, &value, window, cx);
					}
				},
			));
			inputs.push(Some(input));
		}
		self.table = Some(PrefsTable {
			prefs,
			inputs,
			invalid: Default::default(),
			_changes: changes,
		});
	}

	fn edit_pref(&mut self, ix: usize, value: &str, window: &mut Window, cx: &mut Context<Self>) {
		let Some(table) = &mut self.table else {
			return;
		};
		let same = table
			.prefs
			.entries
			.get(ix)
			.is_some_and(|p| p.value == value);
		if same || table.prefs.set(ix, value) {
			table.invalid.remove(&ix);
		} else {
			table.invalid.insert(ix);
		}
		if !same && !table.invalid.contains(&ix) {
			let xml = table.prefs.to_xml();
			self.editor.update(cx, |e, cx| e.set_value(xml, window, cx));
		}
		cx.notify();
	}

	fn showing_table(&self) -> bool {
		self.table.is_some() && !self.as_text
	}

	fn pref_table(&self, cx: &mut Context<Self>) -> AnyElement {
		let theme = cx.theme().clone();
		let Some(table) = &self.table else {
			return div().into_any_element();
		};
		let cell = |w: f32| div().flex_shrink_0().w(px(w)).min_w_0().truncate();
		let header = h_flex()
			.px_3()
			.py_2()
			.gap_3()
			.mt_2()
			.bg(theme.table_head)
			.text_sm()
			.font_medium()
			.text_color(theme.table_head_foreground)
			.child(cell(260.).child(t!("edit.col_name").into_owned()))
			.child(cell(64.).child(t!("edit.col_type").into_owned()))
			.child(div().flex_1().child(t!("edit.col_value").into_owned()));
		let bar = &self.prefs_bar;
		let query = bar.search.read(cx).value().trim().to_lowercase();
		let mut rows = v_flex();
		for (ix, pref) in table.prefs.entries.iter().enumerate() {
			if !query.is_empty() && !pref.name.to_lowercase().contains(&query) {
				continue;
			}
			let invalid = table.invalid.contains(&ix);
			let value: AnyElement = match (&table.inputs[ix], pref.kind) {
				(Some(input), _) => Input::new(input).small().into_any_element(),
				(None, PrefKind::Boolean) => Switch::new(("pref-bool", ix))
					.checked(pref.value == "true")
					.on_click(cx.listener(move |this, checked: &bool, window, cx| {
						let value = if *checked { "true" } else { "false" };
						this.edit_pref(ix, value, window, cx);
					}))
					.into_any_element(),
				(None, _) => {
					let shown = pref.value.replace('\n', ", ");
					div()
						.id(("pref-text", ix))
						.min_w_0()
						.truncate()
						.text_sm()
						.text_color(theme.muted_foreground)
						.mono(cx)
						.tooltip(|window, cx| {
							Tooltip::new(t!("edit.only_as_text").into_owned()).build(window, cx)
						})
						.child(shown)
						.into_any_element()
				}
			};
			let tip = pref.name.clone();
			rows = rows.child(
				h_flex()
					.px_3()
					.py_1()
					.gap_3()
					.border_b_1()
					.border_color(theme.border)
					.child(
						cell(260.)
							.id(("pref-name", ix))
							.text_sm()
							.mono(cx)
							.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
							.child(pref.name.clone()),
					)
					.child(
						cell(64.)
							.text_xs()
							.text_color(theme.muted_foreground)
							.child(pref.kind.tag()),
					)
					.child(v_flex().flex_1().min_w_0().child(value).when(invalid, |d| {
						d.child(
							div()
								.text_xs()
								.text_color(theme.danger)
								.child(t!("edit.bad_value", kind = pref.kind.tag()).into_owned()),
						)
					}))
					.child(
						Button::new(("pref-remove", ix))
							.icon(Icon::from(AppIcon::Trash))
							.ghost()
							.xsmall()
							.tooltip(t!("common.delete"))
							.on_click(cx.listener(move |this, _, window, cx| {
								this.remove_pref(ix, window, cx)
							})),
					),
			);
		}
		let view = cx.entity().downgrade();
		let kind_menu = Button::new("pref-kind")
			.label(bar.kind.tag())
			.outline()
			.small()
			.dropdown_caret(true)
			.dropdown_menu(move |mut menu: PopupMenu, _, _| {
				for kind in PrefKind::ADDABLE {
					let view = view.clone();
					menu = menu.item(PopupMenuItem::new(kind.tag()).on_click(move |_, _, cx| {
						let _ = view.update(cx, |this, cx| {
							this.prefs_bar.kind = kind;
							this.prefs_bar.error = None;
							cx.notify();
						});
					}));
				}
				menu
			});
		let add = v_flex()
			.px_3()
			.py_2()
			.gap_1()
			.border_t_1()
			.border_color(theme.border)
			.child(
				h_flex()
					.gap_3()
					.child(
						div()
							.flex_shrink_0()
							.w(px(260.))
							.child(Input::new(&bar.name).small()),
					)
					.child(kind_menu)
					.child(
						div()
							.flex_1()
							.min_w_0()
							.child(Input::new(&bar.value).small()),
					)
					.child(
						Button::new("pref-add")
							.label(t!("edit.add"))
							.outline()
							.small()
							.on_click(cx.listener(|this, _, window, cx| this.add_pref(window, cx))),
					),
			)
			.when_some(bar.error.clone(), |d, error| {
				d.child(div().text_xs().text_color(theme.danger).child(error))
			});
		v_flex()
			.size_full()
			.child(
				div()
					.px_3()
					.pt_2()
					.child(div().w(px(260.)).child(Input::new(&bar.search).small())),
			)
			.child(header)
			.child(div().flex_1().min_h_0().overflow_y_scrollbar().child(rows))
			.child(add)
			.into_any_element()
	}

	pub fn written(&mut self, serial: &str, path: &str, ok: bool, cx: &mut Context<Self>) {
		let Some(saved) = self
			.saving
			.take_if(|s| s.serial == serial && s.path == path)
		else {
			return;
		};
		if ok && self.open.as_deref() == Some(path) && matches!(self.loaded, Some(Ok(_))) {
			let text = saved.text;
			// The engine keeps the first version it overwrote and drops it once
			// the file is back to it; this follows the same rule.
			if self.original.is_none()
				&& let Some(Ok(before)) = &self.loaded
			{
				self.original = Some(before.clone());
			}
			if self.original.as_deref() == Some(text.as_str()) {
				self.original = None;
			}
			self.loaded = Some(Ok(text));
		}
		cx.notify();
	}

	/// Into the editor only: the user still saves it.
	fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(original) = self.original.clone() else {
			return;
		};
		self.editor
			.update(cx, |e, cx| e.set_value(original, window, cx));
		if self.table.is_some() {
			self.build_table(window, cx);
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
		let (serial, text) = (
			self.serial.clone(),
			self.editor.read(cx).value().to_string(),
		);
		self.saving = Some(Saving {
			serial: serial.clone(),
			path: path.clone(),
			text: text.clone(),
		});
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
							.on_click(cx.listener(move |this, _, window, cx| {
								this.pick(path.clone(), window, cx)
							}))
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

/// Asks before unsaved edits are thrown away.
pub fn confirm_discard(
	on_ok: impl Fn(&mut Window, &mut App) + 'static,
	window: &mut Window,
	cx: &mut App,
) {
	let on_ok = Rc::new(on_ok);
	window.open_alert_dialog(cx, move |alert, _, _| {
		let on_ok = on_ok.clone();
		alert
			.title(t!("edit.discard_title").into_owned())
			.description(t!("edit.discard_text").into_owned())
			.confirm()
			.ok_text(t!("edit.discard_ok").into_owned())
			.cancel_text(t!("common.cancel").into_owned())
			.ok_variant(ButtonVariant::Danger)
			.on_ok(move |_, window, cx| {
				on_ok(window, cx);
				true
			})
	});
}

impl PrefsBar {
	fn new(window: &mut Window, cx: &mut Context<TextEditor>) -> Self {
		let input = |placeholder: String, window: &mut Window, cx: &mut Context<TextEditor>| {
			cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
		};
		let search = input(t!("edit.search_keys").into_owned(), window, cx);
		let _search = cx.subscribe_in(&search, window, |_, _, event: &InputEvent, _, cx| {
			if matches!(event, InputEvent::Change) {
				cx.notify();
			}
		});
		Self {
			name: input(t!("edit.new_name").into_owned(), window, cx),
			value: input(t!("edit.new_value").into_owned(), window, cx),
			search,
			kind: PrefKind::String,
			error: None,
			_search,
		}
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
		let can_revert = matches!(self.loaded, Some(Ok(_)))
			&& self
				.original
				.as_deref()
				.is_some_and(|o| self.editor.read(cx).value().as_ref() != o);
		let bad_values =
			self.showing_table() && self.table.as_ref().is_some_and(|t| !t.invalid.is_empty());
		let body = match (&self.open, &self.loaded) {
			(None, _) => centered(t!("edit.pick").into_owned(), cx),
			(Some(_), None) => centered(t!("edit.loading").into_owned(), cx),
			(Some(_), Some(Err(e))) => centered(e.clone(), cx),
			(Some(_), Some(Ok(_))) if self.showing_table() => self.pref_table(cx),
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
		let toolbar = toolbar()
			.gap_3()
			.child(
				Button::new("edit-back")
					.icon(Icon::new(IconName::ChevronLeft))
					.label(back)
					.ghost()
					.small()
					.on_click(cx.listener(|this, _, window, cx| {
						this.leave(Rc::new(|_, cx| cx.emit(TextEditorEvent::Close)), window, cx)
					})),
			)
			.child(
				div()
					.flex_1()
					.min_w_0()
					.truncate()
					.when(self.app.is_none(), |d| d.mono(cx))
					.when(self.app.is_some(), |d| d.font_medium())
					.child(title),
			)
			.when(
				self.open.as_deref().is_some_and(is_prefs_path)
					&& matches!(self.loaded, Some(Ok(_))),
				|d| {
					d.child(
						Button::new("edit-view")
							.label(if self.showing_table() {
								t!("edit.as_text")
							} else {
								t!("edit.as_table")
							})
							.ghost()
							.small()
							.on_click(cx.listener(|this, _, window, cx| {
								if this.showing_table() {
									this.as_text = true;
								} else {
									this.build_table(window, cx);
									this.as_text = false;
									if this.table.is_none() {
										window.push_notification(
											t!("edit.not_prefs").into_owned(),
											cx,
										);
									}
								}
								cx.notify();
							})),
					)
				},
			)
			.when(can_revert, |d| {
				d.child(
					Button::new("edit-revert")
						.label(t!("edit.revert"))
						.ghost()
						.small()
						.tooltip(t!("edit.revert_hint"))
						.on_click(cx.listener(|this, _, window, cx| this.revert(window, cx))),
				)
			})
			.child(
				Button::new("edit-reload")
					.icon(Icon::from(AppIcon::Refresh))
					.ghost()
					.small()
					.tooltip(t!("edit.reload"))
					.disabled(self.saving())
					.on_click(cx.listener(|this, _, window, cx| {
						let reload: Then = Rc::new(|this, cx| {
							this.reload_list();
							if let Some(path) = this.open.clone() {
								this.open(path, cx);
							}
							cx.notify();
						});
						this.leave(reload, window, cx);
					})),
			)
			.child(
				Button::new("edit-save")
					.label(t!("edit.save"))
					.primary()
					.small()
					.loading(self.saving())
					.disabled(!changed || self.saving() || bad_values)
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
