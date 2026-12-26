use rust_i18n::t;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
#[cfg(target_os = "linux")]
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
	ActiveTheme, Disableable, Icon, IconName, Sizable, StyledExt, WindowExt, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::proxy::ProxyKind;
use quest_sideloader_core::rename::KeyStore;
use quest_sideloader_core::settings::{Language, MAX_CONCURRENT_DOWNLOADS, SpeedUnit, Theme};
use quest_sideloader_core::{AppPaths, Command, Engine, Settings};

use crate::dialogs::mirror::{self, MirrorForm, PageUrlForm};
use crate::icons::AppIcon;
use jonny_rust_ui::appearance::AppearanceSettings;
use jonny_rust_ui::settings::{Section, Setting, SettingsPage, segments};
use jonny_rust_ui::table::{table_frame, table_head, table_row};
use jonny_rust_ui::theme::{Appearance, Mode, Mono};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
	Look,
	Downloads,
	Network,
	Mirrors,
	Tools,
	Keys,
	App,
}

impl Category {
	const ALL: [Category; 7] = [
		Category::Look,
		Category::Downloads,
		Category::Network,
		Category::Mirrors,
		Category::Tools,
		Category::Keys,
		Category::App,
	];

	fn section(self) -> Section {
		match self {
			Category::Look => Section::look(),
			Category::Downloads => Section::new(AppIcon::Downloads, t!("set.cat_downloads")),
			Category::Network => Section::new(AppIcon::Network, t!("set.cat_network")),
			Category::Mirrors => Section::new(IconName::Globe, t!("mir.heading")),
			Category::Tools => Section::new(AppIcon::Console, t!("set.cat_tools")),
			Category::Keys => Section::new(AppIcon::Key, t!("set.cat_keys")),
			Category::App => Section::app(),
		}
	}
}

/// Names stay in their own language.
const LANGUAGES: &[(&str, &str)] = &[("en", "English"), ("ru", "Русский"), ("uk", "Українська")];

pub enum SettingsEvent {
	Checkup,
	KeysChanged,
}

struct KeyRow {
	package: String,
	/// The certificate's SHA-256, or why the key file can't be read.
	fingerprint: Result<String, String>,
}

/// Theme and language apply and save at once. Everything else goes into a
/// draft that the bar at the bottom saves or throws away.
pub struct SettingsView {
	engine: Rc<Engine>,
	default_downloads: PathBuf,
	rclone_dir: PathBuf,
	saved: Settings,
	draft: Settings,
	saving: bool,
	/// The next save came from the Save button, so it gets a notice.
	announce: bool,
	category: Category,
	downloads_dir: Entity<InputState>,
	adb_path: Entity<InputState>,
	rclone_path: Entity<InputState>,
	speed: Entity<InputState>,
	proxy_host: Entity<InputState>,
	proxy_port: Entity<InputState>,
	proxy_username: Entity<InputState>,
	proxy_password: Entity<InputState>,
	keys: KeyStore,
	key_rows: Option<Vec<KeyRow>>,
	key_message: Option<Result<String, String>>,
	game_names: HashMap<String, String>,
	_inputs: Vec<Subscription>,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
	pub fn new(
		engine: Rc<Engine>,
		paths: &AppPaths,
		settings: Settings,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let mut input = |cx: &mut Context<Self>, placeholder: String| {
			cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
		};
		let downloads_dir = input(cx, String::new());
		let adb_path = input(cx, t!("set.adb_hint").into_owned());
		let rclone_path = input(cx, t!("set.rclone_hint").into_owned());
		let speed = input(cx, "0".to_owned());
		let proxy_host = input(cx, t!("set.proxy_host_hint").into_owned());
		let proxy_port = input(cx, t!("set.proxy_port_hint").into_owned());
		let proxy_username = input(cx, t!("set.proxy_optional").into_owned());
		let proxy_password = cx.new(|cx| {
			InputState::new(window, cx)
				.masked(true)
				.placeholder(t!("set.proxy_optional").into_owned())
		});
		let subscriptions = vec![
			cx.subscribe_in(&downloads_dir, window, |this, input, event, _, cx| {
				if matches!(event, InputEvent::Change) {
					this.draft.downloads_dir = input.read(cx).value().trim().into();
					cx.notify();
				}
			}),
			cx.subscribe_in(&adb_path, window, |this, input, event, _, cx| {
				if matches!(event, InputEvent::Change) {
					this.draft.adb_path = optional_path(&input.read(cx).value());
					cx.notify();
				}
			}),
			cx.subscribe_in(&rclone_path, window, |this, input, event, _, cx| {
				if matches!(event, InputEvent::Change) {
					this.draft.rclone_path = optional_path(&input.read(cx).value());
					cx.notify();
				}
			}),
			cx.subscribe_in(&speed, window, |this, input, event, _, cx| {
				if matches!(event, InputEvent::Change) {
					let text = input.read(cx).value();
					this.draft.download_limit.value = text.trim().parse().unwrap_or(0);
					cx.notify();
				}
			}),
			cx.subscribe_in(&proxy_host, window, |this, input, event, _, cx| {
				if matches!(event, InputEvent::Change) {
					this.draft.proxy.host = input.read(cx).value().trim().to_owned();
					cx.notify();
				}
			}),
			cx.subscribe_in(&proxy_port, window, |this, input, event, _, cx| {
				if matches!(event, InputEvent::Change) {
					this.draft.proxy.port = input.read(cx).value().trim().parse().unwrap_or(0);
					cx.notify();
				}
			}),
			cx.subscribe_in(&proxy_username, window, |this, input, event, _, cx| {
				if matches!(event, InputEvent::Change) {
					this.draft.proxy.username = input.read(cx).value().to_string();
					cx.notify();
				}
			}),
			cx.subscribe_in(&proxy_password, window, |this, input, event, _, cx| {
				if matches!(event, InputEvent::Change) {
					this.draft.proxy.password = input.read(cx).value().to_string();
					cx.notify();
				}
			}),
		];
		let mut view = Self {
			engine,
			default_downloads: paths.default_downloads_dir(),
			rclone_dir: paths.rclone_dir(),
			draft: settings.clone(),
			saved: settings,
			saving: false,
			announce: false,
			category: Category::Look,
			downloads_dir,
			adb_path,
			rclone_path,
			speed,
			proxy_host,
			proxy_port,
			proxy_username,
			proxy_password,
			keys: KeyStore::new(paths.signing_dir()),
			key_rows: None,
			key_message: None,
			game_names: HashMap::new(),
			_inputs: subscriptions,
		};
		view.fill_inputs(window, cx);
		view
	}

	pub fn open_mirrors(&mut self, cx: &mut Context<Self>) {
		self.category = Category::Mirrors;
		cx.notify();
	}

	/// Returns true when the user asked for this save with the Save button.
	pub fn on_saved(
		&mut self,
		settings: Settings,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> bool {
		// A mirror added but not saved yet needs its config too.
		let used = [settings.mirrors.as_slice(), &self.draft.mirrors].concat();
		mirror::remove_unused_rclone_configs(&used, &self.rclone_dir);
		if self.is_dirty() && !self.saving {
			// Saved elsewhere (a theme pick, "don't ask again"); keep the edits.
			self.draft.theme = settings.theme;
			self.draft.language = settings.language;
			self.draft.contribute_ignored = settings.contribute_ignored.clone();
			self.draft.update_ignored = settings.update_ignored.clone();
			self.draft.favorite_games = settings.favorite_games.clone();
			self.draft.hidden_games = settings.hidden_games.clone();
			// The tool installer sets these. The inputs write into the draft.
			let text = |path: &Option<PathBuf>| {
				path.as_ref()
					.map(|p| p.display().to_string())
					.unwrap_or_default()
			};
			for (input, new, old) in [
				(&self.adb_path, &settings.adb_path, &self.saved.adb_path),
				(
					&self.rclone_path,
					&settings.rclone_path,
					&self.saved.rclone_path,
				),
			] {
				if new != old {
					input.update(cx, |input, cx| input.set_value(text(new), window, cx));
				}
			}
			self.saved = settings;
		} else {
			self.saved = settings.clone();
			self.draft = settings;
			self.fill_inputs(window, cx);
		}
		self.saving = false;
		cx.notify();
		std::mem::take(&mut self.announce)
	}

	pub fn set_game_names(&mut self, names: HashMap<String, String>, cx: &mut Context<Self>) {
		self.game_names = names;
		cx.notify();
	}

	pub fn save_failed(&mut self, cx: &mut Context<Self>) {
		self.saving = false;
		self.announce = false;
		cx.notify();
	}

	pub fn keys_changed(&mut self, cx: &mut Context<Self>) {
		self.key_rows = None;
		cx.notify();
	}

	fn is_dirty(&self) -> bool {
		self.draft != self.saved
	}

	fn fill_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let set = |input: &Entity<InputState>,
		           text: String,
		           window: &mut Window,
		           cx: &mut Context<Self>| {
			input.update(cx, |input, cx| input.set_value(text, window, cx));
		};
		let path_text = |p: &Option<PathBuf>| {
			p.as_ref()
				.map(|p| p.display().to_string())
				.unwrap_or_default()
		};
		set(
			&self.downloads_dir,
			self.draft.downloads_dir.display().to_string(),
			window,
			cx,
		);
		set(&self.adb_path, path_text(&self.draft.adb_path), window, cx);
		set(
			&self.rclone_path,
			path_text(&self.draft.rclone_path),
			window,
			cx,
		);
		set(
			&self.speed,
			self.draft.download_limit.value.to_string(),
			window,
			cx,
		);
		let proxy = self.draft.proxy.clone();
		set(&self.proxy_host, proxy.host, window, cx);
		let port = match proxy.port {
			0 => String::new(),
			port => port.to_string(),
		};
		set(&self.proxy_port, port, window, cx);
		set(&self.proxy_username, proxy.username, window, cx);
		set(&self.proxy_password, proxy.password, window, cx);
	}

	/// Applied and saved right away, without touching the draft's other edits.
	fn save_now(&mut self, change: impl Fn(&mut Settings)) {
		change(&mut self.draft);
		let mut settings = self.saved.clone();
		change(&mut settings);
		self.engine.send(Command::SaveSettings(settings));
	}

	/// `AppearanceSettings` has already applied it.
	fn set_appearance(&mut self, next: &Appearance, cx: &mut Context<Self>) {
		self.save_now(|s| {
			s.theme = match next.mode {
				Mode::System => Theme::System,
				Mode::Dark => Theme::Dark,
				Mode::Light => Theme::Light,
			};
			s.dark_scheme.clone_from(&next.dark_scheme);
			s.light_scheme.clone_from(&next.light_scheme);
		});
		cx.notify();
	}

	fn set_language(
		&mut self,
		code: Option<&'static str>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let language = match code {
			Some("en") => Language::English,
			Some("ru") => Language::Russian,
			Some("uk") => Language::Ukrainian,
			_ => Language::System,
		};
		self.save_now(|s| s.language = language);
		crate::apply_language(language);
		window.refresh();
		cx.notify();
	}

	fn save(&mut self, cx: &mut Context<Self>) {
		let mut settings = self.draft.clone();
		settings.normalize();
		self.saving = true;
		self.announce = true;
		self.engine.send(Command::SaveSettings(settings));
		cx.notify();
	}

	fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.draft = self.saved.clone();
		self.fill_inputs(window, cx);
		cx.notify();
	}

	fn pick_path(
		&mut self,
		target: Entity<InputState>,
		directories: bool,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let paths = cx.prompt_for_paths(PathPromptOptions {
			files: !directories,
			directories,
			multiple: false,
			prompt: None,
		});
		cx.spawn_in(window, async move |_, cx| {
			if let Ok(Ok(Some(paths))) = paths.await
				&& let Some(path) = paths.into_iter().next()
			{
				let _ = cx.update(|window, cx| {
					target.update(cx, |input, cx| {
						input.set_value(path.display().to_string(), window, cx)
					});
				});
			}
		})
		.detach();
	}

	fn look(&self, cx: &mut Context<Self>) -> AppearanceSettings {
		let language = match self.draft.language {
			Language::System => None,
			Language::English => Some("en"),
			Language::Russian => Some("ru"),
			Language::Ukrainian => Some("uk"),
		};
		let view = cx.entity().downgrade();
		let for_language = view.clone();
		AppearanceSettings::new(crate::appearance(&self.draft), move |next, _, cx| {
			let _ = view.update(cx, |this, cx| this.set_appearance(next, cx));
		})
		.languages(language, LANGUAGES, move |code, window, cx| {
			let _ = for_language.update(cx, |this, cx| this.set_language(code, window, cx));
		})
	}

	#[cfg(target_os = "linux")]
	fn desktop_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
		let installed = crate::desktop::is_installed();
		let run = |install: bool| {
			move |_: &mut Self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>| {
				let result = if install {
					crate::desktop::install()
				} else {
					crate::desktop::uninstall()
				};
				let note = match result {
					Ok(()) if install => {
						Notification::success(t!("set.desktop_added").into_owned())
					}
					Ok(()) => Notification::info(t!("set.desktop_removed").into_owned()),
					Err(e) => {
						tracing::warn!("{e}");
						Notification::error(e)
					}
				};
				window.push_notification(note, cx);
				cx.notify();
			}
		};
		h_flex()
			.gap_2()
			.child(
				Button::new("desktop-install")
					.outline()
					.label(if installed {
						t!("set.desktop_update")
					} else {
						t!("set.desktop_add")
					})
					.on_click(cx.listener(run(true))),
			)
			.when(installed, |this| {
				this.child(
					Button::new("desktop-remove")
						.ghost()
						.label(t!("set.desktop_remove"))
						.on_click(cx.listener(run(false))),
				)
			})
			.into_any_element()
	}

	#[cfg(not(target_os = "linux"))]
	fn desktop_buttons(&self, _cx: &mut Context<Self>) -> AnyElement {
		div().into_any_element()
	}

	/// What picking a segment changes in the draft.
	fn choose(
		&self,
		cx: &mut Context<Self>,
		change: impl Fn(&mut Settings, usize) + 'static,
	) -> impl Fn(usize, &mut Window, &mut App) + 'static {
		let view = cx.entity().downgrade();
		move |ix, _, cx| {
			let _ = view.update(cx, |this, cx| {
				change(&mut this.draft, ix);
				cx.notify();
			});
		}
	}

	fn downloads(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let parallel = self.draft.max_concurrent_downloads;
		const UNITS: [SpeedUnit; 2] = [SpeedUnit::KB, SpeedUnit::MB];
		let unit = self.draft.download_limit.unit;
		let unlimited = self.draft.download_limit.value == 0;
		let downloads_dir = self.downloads_dir.clone();
		v_flex()
			.gap_4()
			.child(field(
				t!("set.downloads_folder").into(),
				h_flex()
					.gap_2()
					.child(div().flex_1().child(Input::new(&self.downloads_dir)))
					.child(
						Button::new("browse-downloads")
							.label(t!("common.browse"))
							.outline()
							.on_click(cx.listener(move |this, _, window, cx| {
								this.pick_path(downloads_dir.clone(), true, window, cx)
							})),
					)
					.child(
						Button::new("default-downloads")
							.label(t!("set.default"))
							.outline()
							.on_click(cx.listener(|this, _, window, cx| {
								let text = this.default_downloads.display().to_string();
								this.downloads_dir
									.update(cx, |input, cx| input.set_value(text, window, cx));
							})),
					),
			))
			.child(field(
				t!("set.after_installing").into(),
				Checkbox::new("keep-downloads")
					.label(t!("set.keep_downloads").into_owned())
					.checked(self.draft.keep_downloads)
					.on_click(cx.listener(|this, checked: &bool, _, cx| {
						this.draft.keep_downloads = *checked;
						cx.notify();
					})),
			))
			.child(field(
				t!("set.before_updating").into(),
				Checkbox::new("backup-before-update")
					.label(t!("set.backup_before_update").into_owned())
					.checked(self.draft.backup_before_update)
					.on_click(cx.listener(|this, checked: &bool, _, cx| {
						this.draft.backup_before_update = *checked;
						cx.notify();
					})),
			))
			.child(field(t!("set.held_updates").into(), self.held_updates(cx)))
			.child(field(
				t!("set.parallel").into(),
				segments(
					"parallel",
					(1..=MAX_CONCURRENT_DOWNLOADS).map(|n| n.to_string()),
					usize::from(parallel.saturating_sub(1)),
					self.choose(cx, |draft, ix| {
						draft.max_concurrent_downloads = ix as u8 + 1
					}),
				),
			))
			.child(field(
				t!("set.speed_limit").into(),
				h_flex()
					.gap_2()
					.child(div().w(px(120.)).child(Input::new(&self.speed)))
					.child(segments(
						"speed-unit",
						UNITS.map(SpeedUnit::label),
						UNITS.iter().position(|u| *u == unit).unwrap_or(0),
						self.choose(cx, |draft, ix| draft.download_limit.unit = UNITS[ix]),
					))
					.child(
						div()
							.text_sm()
							.text_color(cx.theme().muted_foreground)
							.child(
								if unlimited {
									t!("set.unlimited")
								} else {
									t!("set.all_downloads")
								}
								.into_owned(),
							),
					),
			))
	}

	fn app(&self, cx: &mut Context<Self>) -> impl IntoElement {
		v_flex()
			.gap_4()
			.child(field(
				t!("set.notifications").into(),
				Checkbox::new("notifications")
					.label(t!("set.notify").into_owned())
					.checked(self.draft.notifications)
					.on_click(cx.listener(|this, checked: &bool, _, cx| {
						this.draft.notifications = *checked;
						cx.notify();
					})),
			))
			.child(field(
				t!("set.app_updates").into(),
				Checkbox::new("check-app-updates")
					.label(t!("set.check_app_updates").into_owned())
					.checked(self.draft.check_app_updates)
					.on_click(cx.listener(|this, checked: &bool, _, cx| {
						this.draft.check_app_updates = *checked;
						cx.notify();
					})),
			))
			.when(cfg!(target_os = "linux"), |this| {
				this.child(field(
					t!("set.desktop").into(),
					v_flex()
						.gap_1()
						.child(self.desktop_buttons(cx))
						.child(hint(t!("set.desktop_hint").into(), cx)),
				))
			})
	}

	fn network(&self, cx: &mut Context<Self>) -> impl IntoElement {
		const KINDS: [ProxyKind; 3] = [ProxyKind::System, ProxyKind::Http, ProxyKind::Socks5];
		let kind = self.draft.proxy.kind;
		let error = self.draft.proxy.url(true).err();
		v_flex()
			.gap_4()
			.child(hint(t!("set.proxy_intro").into(), cx))
			.child(field(
				t!("set.proxy").into(),
				segments(
					"proxy-kind",
					[t!("set.proxy_system"), "HTTP".into(), "SOCKS5".into()],
					KINDS.iter().position(|k| *k == kind).unwrap_or(0),
					self.choose(cx, |draft, ix| draft.proxy.kind = KINDS[ix]),
				),
			))
			.when(kind == ProxyKind::System, |d| {
				d.child(hint(t!("set.proxy_system_hint").into(), cx))
			})
			.when(kind != ProxyKind::System, |d| {
				d.child(field(
					t!("set.proxy_address").into(),
					v_flex()
						.gap_1()
						.child(
							h_flex()
								.gap_2()
								.child(div().flex_1().child(Input::new(&self.proxy_host)))
								.child(div().w(px(100.)).child(Input::new(&self.proxy_port))),
						)
						.when_some(error, |d, error| {
							d.child(div().text_sm().text_color(cx.theme().danger).child(error))
						}),
				))
				.child(field(
					t!("set.proxy_username").into(),
					Input::new(&self.proxy_username),
				))
				.child(field(
					t!("set.proxy_password").into(),
					Input::new(&self.proxy_password).mask_toggle(),
				))
				.child(hint(t!("set.proxy_scope").into(), cx))
			})
	}

	/// Removing one saves at once.
	fn held_updates(&self, cx: &mut Context<Self>) -> AnyElement {
		let packages = &self.saved.update_ignored;
		if packages.is_empty() {
			return hint(t!("set.held_none").into(), cx).into_any_element();
		}
		let theme = cx.theme().clone();
		let header = table_head(cx)
			.child(
				div()
					.w(px(200.))
					.flex_shrink_0()
					.child(t!("lib.col_game").into_owned()),
			)
			.child(div().flex_1().child(t!("lib.package").into_owned()));
		let rows = packages.iter().enumerate().map(|(ix, package)| {
			let remove = package.clone();
			let name = match self.game_names.get(package) {
				Some(name) => div().child(name.clone()),
				None => div().text_color(theme.muted_foreground).child("-"),
			};
			table_row(("held-row", ix), px(36.), false, cx)
				.text_sm()
				.child(name.w(px(200.)).flex_shrink_0().truncate())
				.child(
					div()
						.flex_1()
						.min_w_0()
						.truncate()
						.mono(cx)
						.text_color(theme.muted_foreground)
						.child(package.clone()),
				)
				.child(
					Button::new(("unhold", ix))
						.icon(Icon::from(AppIcon::Trash))
						.xsmall()
						.ghost()
						.tooltip(t!("set.held_remove"))
						.on_click(cx.listener(move |this, _, _, cx| {
							this.save_now(|s| s.update_ignored.retain(|p| p != &remove));
							cx.notify();
						})),
				)
				.context_menu({
					let (view, package) = (cx.entity().downgrade(), package.clone());
					move |menu: PopupMenu, _, _| {
						let (view, package) = (view.clone(), package.clone());
						menu.item(PopupMenuItem::new(t!("set.held_remove")).on_click(
							move |_, _, cx| {
								let package = package.clone();
								let _ = view.update(cx, |this, cx| {
									this.save_now(|s| s.update_ignored.retain(|p| p != &package));
									cx.notify();
								});
							},
						))
					}
				})
		});
		v_flex()
			.gap_2()
			.child(hint(t!("set.held_intro").into(), cx))
			.child(table_frame(cx).m_0().child(header).children(rows))
			.into_any_element()
	}

	fn mirrors(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme().clone();
		let active = self.draft.active_mirror.clone();
		let rows = self.draft.mirrors.iter().enumerate().map(|(ix, m)| {
			let is_active = active.as_deref() == Some(m.id.as_str());
			let (pick, remove) = (m.id.clone(), m.id.clone());
			h_flex()
				.id(("mirror", ix))
				.gap_3()
				.px_3()
				.py_2()
				.rounded(theme.radius)
				.border_1()
				.border_color(if is_active {
					theme.list_active_border
				} else {
					theme.border
				})
				.when(is_active, |r| r.bg(theme.list_active))
				.cursor_pointer()
				.on_click(cx.listener(move |this, _, _, cx| {
					this.draft.active_mirror = Some(pick.clone());
					cx.notify();
				}))
				.child(
					div()
						.size_3()
						.flex_shrink_0()
						.rounded_full()
						.border_1()
						.border_color(theme.primary)
						.when(is_active, |d| d.bg(theme.primary)),
				)
				.child(div().font_medium().child(m.name.clone()))
				.child(
					div()
						.flex_1()
						.min_w_0()
						.truncate()
						.text_sm()
						.text_color(theme.muted_foreground)
						.child(mirror::describe(m)),
				)
				.child({
					let mirror = m.clone();
					let view = cx.entity().downgrade();
					Button::new(("mirror-page", ix))
						.icon(Icon::new(IconName::Globe))
						.ghost()
						.xsmall()
						.tooltip(t!("mir.page_url"))
						.on_click(move |_, window, cx| {
							cx.stop_propagation();
							let (view, id) = (view.clone(), mirror.id.clone());
							PageUrlForm::open(
								mirror.clone(),
								move |page_url, _, cx| {
									let _ = view.update(cx, |this, cx| {
										if let Some(m) =
											this.draft.mirrors.iter_mut().find(|m| m.id == id)
										{
											m.page_url = page_url.clone();
										}
										cx.notify();
									});
								},
								window,
								cx,
							);
						})
				})
				.child(
					Button::new(("remove-mirror", ix))
						.icon(Icon::from(AppIcon::Trash))
						.ghost()
						.xsmall()
						.tooltip(t!("mir.remove"))
						.on_click(cx.listener(move |this, _, _, cx| {
							this.draft.mirrors.retain(|m| m.id != remove);
							this.draft.normalize();
							cx.notify();
						})),
				)
		});
		let view = cx.entity().downgrade();
		let rclone_dir = self.rclone_dir.clone();
		v_flex()
			.gap_3()
			.child(hint(t!("mir.intro").into(), cx))
			.when(self.draft.mirrors.is_empty(), |d| {
				d.child(hint(t!("mir.none").into(), cx))
			})
			.children(rows)
			.child(
				h_flex().child(
					Button::new("add-mirror")
						.label(t!("mir.add_mirror"))
						.icon(Icon::new(IconName::Plus))
						.outline()
						.on_click(move |_, window, cx| {
							let view = view.clone();
							MirrorForm::open(
								rclone_dir.clone(),
								move |mirror, _, cx| {
									let _ = view.update(cx, |this, cx| {
										let id = mirror.id.clone();
										this.draft.mirrors.push(mirror);
										if this.draft.active_mirror.is_none() {
											this.draft.active_mirror = Some(id);
										}
										cx.notify();
									});
								},
								window,
								cx,
							);
						}),
				),
			)
	}

	fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let binary = |id: &'static str, input: &Entity<InputState>, cx: &mut Context<Self>| {
			let (browse, clear) = (input.clone(), input.clone());
			h_flex()
				.gap_2()
				.child(div().flex_1().child(Input::new(input)))
				.child(
					Button::new(SharedString::from(format!("{id}-browse")))
						.label(t!("common.browse"))
						.outline()
						.on_click(cx.listener(move |this, _, window, cx| {
							this.pick_path(browse.clone(), false, window, cx)
						})),
				)
				.child(
					Button::new(SharedString::from(format!("{id}-path")))
						.label(t!("set.use_path"))
						.outline()
						.on_click(cx.listener(move |_, _, window, cx| {
							clear.update(cx, |input, cx| input.set_value("", window, cx));
						})),
				)
		};
		v_flex()
			.gap_4()
			.child(field(
				t!("set.adb_binary").into(),
				binary("adb", &self.adb_path, cx),
			))
			.child(field(
				t!("set.rclone_binary").into(),
				binary("rclone", &self.rclone_path, cx),
			))
			.child(field(
				t!("set.root").into(),
				v_flex()
					.gap_1()
					.items_start()
					.child(
						Checkbox::new("use-root")
							.label(t!("set.use_root").into_owned())
							.checked(self.draft.use_root)
							.on_click(cx.listener(|this, checked: &bool, _, cx| {
								this.draft.use_root = *checked;
								cx.notify();
							})),
					)
					.child(hint(t!("set.use_root_hint").into(), cx)),
			))
			.child(field(
				t!("chk.button").into(),
				v_flex()
					.gap_1()
					.items_start()
					.child(
						Button::new("checkup")
							.label(t!("chk.button"))
							.outline()
							.on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Checkup))),
					)
					.child(hint(t!("chk.hint").into(), cx)),
			))
	}

	fn keys(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme().clone();
		let rows = self.key_rows.get_or_insert_with(|| {
			self.keys
				.packages()
				.into_iter()
				.map(|package| {
					let fingerprint = match self.keys.load(&package) {
						Ok(Some(key)) => Ok(key.fingerprint()),
						Ok(None) => Err(String::new()),
						Err(e) => Err(e.to_string()),
					};
					KeyRow {
						package,
						fingerprint,
					}
				})
				.collect()
		});
		let list = rows.iter().enumerate().map(|(ix, row)| {
			let package = row.package.clone();
			let fingerprint = match &row.fingerprint {
				Ok(f) => div()
					.text_color(theme.muted_foreground)
					.child(format!("SHA-256 {}...", &f[..16.min(f.len())])),
				Err(e) => div().text_color(theme.danger).child(e.clone()),
			};
			h_flex()
				.gap_3()
				.py_1()
				.text_sm()
				.mono(cx)
				.child(
					div()
						.flex_1()
						.min_w_0()
						.truncate()
						.child(row.package.clone()),
				)
				.child(fingerprint)
				.child({
					let package = package.clone();
					Button::new(("export", ix))
						.label(t!("keys.export"))
						.xsmall()
						.outline()
						.on_click(cx.listener(move |this, _, window, cx| {
							this.export_key(package.clone(), window, cx)
						}))
				})
				.child(
					Button::new(("delete-key", ix))
						.icon(Icon::from(AppIcon::Trash))
						.xsmall()
						.ghost()
						.tooltip(t!("keys.delete"))
						.on_click(cx.listener(move |this, _, window, cx| {
							this.delete_key(package.clone(), window, cx)
						})),
				)
		});
		let empty = rows.is_empty();
		v_flex()
			.gap_3()
			.child(hint(t!("keys.intro").into(), cx))
			.when(empty, |d| d.child(hint(t!("keys.none").into(), cx)))
			.children(list)
			.child(
				h_flex().child(
					Button::new("import-key")
						.label(t!("keys.import"))
						.outline()
						.on_click(cx.listener(|this, _, window, cx| this.import_key(window, cx))),
				),
			)
			.children(self.key_message.clone().map(|message| match message {
				Ok(text) => div().text_sm().child(text),
				Err(text) => div().text_sm().text_color(theme.danger).child(text),
			}))
	}

	fn import_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let paths = cx.prompt_for_paths(PathPromptOptions {
			files: true,
			directories: false,
			multiple: false,
			prompt: None,
		});
		cx.spawn_in(window, async move |this, cx| {
			let Ok(Ok(Some(paths))) = paths.await else {
				return;
			};
			let Some(file) = paths.into_iter().next() else {
				return;
			};
			let _ = this.update(cx, |this, cx| {
				this.key_message = Some(match this.keys.import(&file) {
					Ok(package) => {
						this.key_rows = None;
						cx.emit(SettingsEvent::KeysChanged);
						Ok(t!("keys.imported", package = package).into_owned())
					}
					Err(e) => Err(e.to_string()),
				});
				cx.notify();
			});
		})
		.detach();
	}

	fn delete_key(&mut self, package: String, window: &mut Window, cx: &mut Context<Self>) {
		let this = cx.entity().downgrade();
		window.open_alert_dialog(cx, move |alert, _, _| {
			let this = this.clone();
			let package = package.clone();
			alert
				.title(t!("keys.delete_title", package = package).into_owned())
				.description(t!("keys.delete_text").into_owned())
				.confirm()
				.ok_text(t!("common.delete").into_owned())
				.cancel_text(t!("common.cancel").into_owned())
				.ok_variant(ButtonVariant::Danger)
				.on_ok(move |_, _, cx| {
					let _ = this.update(cx, |this, cx| {
						this.key_message = Some(match this.keys.remove(&package) {
							Ok(()) => Ok(t!("keys.deleted", package = package).into_owned()),
							Err(e) => Err(e.to_string()),
						});
						this.key_rows = None;
						cx.emit(SettingsEvent::KeysChanged);
						cx.notify();
					});
					true
				})
		});
	}

	fn export_key(&mut self, package: String, window: &mut Window, cx: &mut Context<Self>) {
		let home = std::env::home_dir().unwrap_or_default();
		let dest = cx.prompt_for_new_path(&home, Some(&format!("{package}.pem")));
		cx.spawn_in(window, async move |this, cx| {
			let Ok(Ok(Some(dest))) = dest.await else {
				return;
			};
			let _ = this.update(cx, |this, cx| {
				this.key_message = Some(match this.keys.export(&package, &dest) {
					Ok(()) => Ok(t!("keys.exported", path = dest.display()).into_owned()),
					Err(e) => Err(e.to_string()),
				});
				cx.notify();
			});
		})
		.detach();
	}

	fn save_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let can_save = !self.saving
			&& !self.draft.downloads_dir.as_os_str().is_empty()
			&& self.draft.proxy.url(true).is_ok();
		h_flex()
			.gap_2()
			.child(
				Button::new("save")
					.label(t!("set.save"))
					.primary()
					.loading(self.saving)
					.disabled(!can_save)
					.on_click(cx.listener(|this, _, _, cx| this.save(cx))),
			)
			.child(
				Button::new("revert")
					.label(t!("set.revert"))
					.outline()
					.disabled(self.saving)
					.on_click(cx.listener(|this, _, window, cx| this.revert(window, cx))),
			)
			.child(
				div()
					.pl_2()
					.text_sm()
					.text_color(cx.theme().muted_foreground)
					.child(t!("set.unsaved").into_owned()),
			)
	}
}

impl Render for SettingsView {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let content = match self.category {
			Category::Look => self.look(cx).into_any_element(),
			Category::Downloads => self.downloads(cx).into_any_element(),
			Category::Network => self.network(cx).into_any_element(),
			Category::Mirrors => self.mirrors(cx).into_any_element(),
			Category::Tools => self.tools(cx).into_any_element(),
			Category::Keys => self.keys(cx).into_any_element(),
			Category::App => self.app(cx).into_any_element(),
		};
		let active = Category::ALL
			.iter()
			.position(|c| *c == self.category)
			.unwrap_or(0);
		let view = cx.entity().downgrade();
		let page = SettingsPage::new(
			Category::ALL.map(Category::section),
			active,
			content,
			move |ix, _, cx| {
				let _ = view.update(cx, |this, cx| {
					this.category = Category::ALL[ix];
					cx.notify();
				});
			},
		);
		if self.is_dirty() || self.saving {
			page.footer(self.save_bar(cx))
		} else {
			page
		}
	}
}

fn optional_path(text: &str) -> Option<PathBuf> {
	let trimmed = text.trim();
	(!trimmed.is_empty()).then(|| trimmed.into())
}

fn field(label: String, control: impl IntoElement) -> impl IntoElement {
	Setting::new(label, control)
}

fn hint(text: String, cx: &App) -> impl IntoElement {
	div()
		.text_sm()
		.text_color(cx.theme().muted_foreground)
		.child(text)
}
