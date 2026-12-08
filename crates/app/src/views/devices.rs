use rust_i18n::t;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::adb::{DeviceEntry, DeviceInfo, DeviceState};
use quest_sideloader_core::{
	AdbStatus, Command, Engine, TaskSnapshot, TaskState, format_bytes, platform_tools,
};

use crate::icons::AppIcon;
use crate::theme::Mono;
use crate::widgets::soft_tag;

pub enum DevicesEvent {
	/// Work with this headset: the Headset tab, installs, the console.
	Select(String),
	SetUpAdb,
}

pub struct DevicesView {
	engine: Rc<Engine>,
	adb: Option<AdbStatus>,
	devices: Vec<DeviceEntry>,
	infos: HashMap<String, DeviceInfo>,
	selected: Option<String>,
	/// The latest firmware update task.
	firmware: Option<TaskSnapshot>,
	address: Entity<InputState>,
	_address_events: Subscription,
}

impl EventEmitter<DevicesEvent> for DevicesView {}

impl DevicesView {
	pub fn new(
		engine: Rc<Engine>,
		last_wireless: Option<String>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let address = cx.new(|cx| {
			InputState::new(window, cx)
				.placeholder("192.168.1.50:5555")
				.default_value(last_wireless.unwrap_or_default())
		});
		let events = cx.subscribe_in(&address, window, |this, _, event, _, cx| match event {
			InputEvent::PressEnter { .. } => this.connect(cx),
			InputEvent::Change => cx.notify(),
			_ => {}
		});
		Self {
			engine,
			adb: None,
			devices: Vec::new(),
			infos: HashMap::new(),
			selected: None,
			firmware: None,
			address,
			_address_events: events,
		}
	}

	pub fn update_state(
		&mut self,
		adb: Option<AdbStatus>,
		devices: Vec<DeviceEntry>,
		infos: HashMap<String, DeviceInfo>,
		selected: Option<String>,
		cx: &mut Context<Self>,
	) {
		self.adb = adb;
		self.devices = devices;
		self.infos = infos;
		self.selected = selected;
		cx.notify();
	}

	fn connect(&mut self, cx: &mut Context<Self>) {
		let address = self.address.read(cx).value().trim().to_owned();
		if !address.is_empty() {
			self.engine.send(Command::ConnectWireless(address));
		}
	}

	fn adb_down(&self) -> bool {
		matches!(
			self.adb,
			Some(AdbStatus::Missing(_) | AdbStatus::Unavailable(_))
		)
	}

	fn wifi_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let empty = self.address.read(cx).value().trim().is_empty();
		h_flex()
			.gap_2()
			.child(
				div()
					.w(px(220.))
					.mono(cx)
					.child(Input::new(&self.address).small()),
			)
			.child(
				Button::new("connect-wifi")
					.label(t!("dev.connect"))
					.small()
					.outline()
					.disabled(empty)
					.on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
			)
	}

	pub fn on_firmware_task(&mut self, task: TaskSnapshot, cx: &mut Context<Self>) {
		self.firmware = Some(task);
		cx.notify();
	}

	fn pick_firmware(&mut self, serial: String, window: &mut Window, cx: &mut Context<Self>) {
		let paths = cx.prompt_for_paths(PathPromptOptions {
			files: true,
			directories: false,
			multiple: false,
			prompt: None,
		});
		cx.spawn_in(window, async move |this, cx| {
			if let Ok(Ok(Some(mut paths))) = paths.await
				&& let Some(path) = paths.pop()
			{
				let _ = this.update(cx, |this, _| {
					this.engine.send(Command::InstallFirmware { serial, path });
				});
			}
		})
		.detach();
	}

	fn firmware_body(&self, serial: &str, cx: &mut Context<Self>) -> Div {
		let theme = cx.theme().clone();
		let task = self
			.firmware
			.as_ref()
			.filter(|t| t.serial.as_deref() == Some(serial));
		let running = task.is_some_and(|t| !t.state.is_finished());
		let status = task.map(|task| {
			let text = |text: String, color: Hsla| div().text_color(color).child(text);
			match &task.state {
				TaskState::Done => text(task.stage.clone(), theme.success).into_any_element(),
				TaskState::Failed(e) => text(e.clone(), theme.danger).into_any_element(),
				TaskState::Cancelled => {
					text(t!("fw.cancelled").into(), theme.muted_foreground).into_any_element()
				}
				_ => v_flex()
					.gap_2()
					.child(text(task.stage.clone(), theme.muted_foreground))
					.child(match task.progress {
						Some(p) => h_flex()
							.gap_2()
							.child(
								Progress::new("firmware-progress")
									.value(p * 100.)
									.w(px(300.)),
							)
							.child(div().text_sm().mono(cx).child(format!("{:.0}%", p * 100.)))
							.into_any_element(),
						None => Spinner::new().small().into_any_element(),
					})
					.into_any_element(),
			}
		});
		let serial = serial.to_owned();
		v_flex()
			.gap_3()
			.child(div().text_xl().child(t!("fw.ui_title").into_owned()))
			.child(
				div()
					.text_color(theme.muted_foreground)
					.child(t!("fw.ui_text").into_owned()),
			)
			.children(status)
			.child(
				h_flex().child(
					Button::new("pick-firmware")
						.label(t!("fw.pick"))
						.primary()
						.disabled(running)
						.on_click(cx.listener(move |this, _, window, cx| {
							this.pick_firmware(serial.clone(), window, cx)
						})),
				),
			)
	}

	/// The Headset tab shows this too.
	pub fn help(&self, cx: &mut Context<Self>) -> AnyElement {
		let theme = cx.theme().clone();
		let title = |text: String| div().text_xl().child(text);
		let text = |text: String| div().text_color(theme.muted_foreground).child(text);
		let body = if self.adb_down() {
			v_flex()
				.gap_3()
				.child(title(t!("help.no_adb_title").into()))
				.child(text(t!("help.no_adb").into()))
				.child(
					h_flex().child(
						Button::new("set-up-adb")
							.label(t!("dev.set_up_adb"))
							.primary()
							.on_click(cx.listener(|_, _, _, cx| cx.emit(DevicesEvent::SetUpAdb))),
					),
				)
		} else if let Some(device) = self
			.devices
			.iter()
			.find(|d| d.state == DeviceState::Sideload)
		{
			self.firmware_body(&device.serial, cx)
		} else if let Some(device) = self.devices.first() {
			let unauthorized = device.state == DeviceState::Unauthorized;
			v_flex()
				.gap_3()
				.child(title(if unauthorized {
					t!("help.unauthorized_title").into()
				} else {
					t!("help.waiting_title").into()
				}))
				.child(text(if unauthorized {
					t!("help.unauthorized").into()
				} else {
					state_hint(&device.state).unwrap_or_default()
				}))
		} else {
			let steps = [
				t!("help.step_dev_mode"),
				t!("help.step_cable"),
				t!("help.step_allow"),
			];
			v_flex()
				.gap_3()
				.child(title(t!("help.none_title").into()))
				.child(
					v_flex()
						.gap_2()
						.children(steps.into_iter().enumerate().map(|(i, step)| {
							h_flex()
								.gap_3()
								.items_start()
								.child(
									div()
										.size_6()
										.flex_shrink_0()
										.rounded_full()
										.bg(theme.primary)
										.text_color(theme.primary_foreground)
										.flex()
										.items_center()
										.justify_center()
										.text_sm()
										.child((i + 1).to_string()),
								)
								.child(div().flex_1().min_w_0().pt_0p5().child(step.into_owned()))
						})),
				)
				.when(cfg!(windows), |d| {
					d.child(
						h_flex()
							.gap_1()
							.flex_wrap()
							.child(text(t!("help.windows_driver").into()))
							.child(
								Button::new("driver-link")
									.label(t!("adb.driver_link"))
									.link()
									.on_click(|_, _, cx| {
										cx.open_url(platform_tools::QUEST_DRIVER_URL)
									}),
							),
					)
				})
				.child(
					v_flex()
						.gap_2()
						.pt_2()
						.child(text(t!("help.or_wifi").into()))
						.child(self.wifi_form(cx)),
				)
		};
		div()
			.size_full()
			.flex()
			.items_center()
			.justify_center()
			.p_8()
			.child(
				div()
					.w_full()
					.max_w(px(620.))
					.p_6()
					.rounded(theme.radius_lg)
					.border_1()
					.border_color(theme.border)
					.bg(theme.muted)
					.child(body),
			)
			.into_any_element()
	}

	/// USB comes first in each group.
	fn groups(&self) -> Vec<Vec<&DeviceEntry>> {
		let mut groups: Vec<(&str, Vec<&DeviceEntry>)> = Vec::new();
		for device in &self.devices {
			let k = headset_id(&self.infos, &device.serial);
			match groups.iter_mut().find(|(g, _)| *g == k) {
				Some((_, entries)) => entries.push(device),
				None => groups.push((k, vec![device])),
			}
		}
		groups
			.into_iter()
			.map(|(_, mut entries)| {
				entries.sort_by_key(|d| d.is_wireless());
				entries
			})
			.collect()
	}

	fn device_card(&self, ix: usize, group: &[&DeviceEntry], cx: &mut Context<Self>) -> AnyElement {
		let theme = cx.theme().clone();
		let is_selected = |d: &&DeviceEntry| self.selected.as_deref() == Some(d.serial.as_str());
		let online = |d: &&DeviceEntry| d.state == DeviceState::Online;
		let primary = *group
			.iter()
			.find(|d| is_selected(d))
			.or_else(|| group.iter().find(|d| online(d)))
			.unwrap_or(&group[0]);
		let selected = group.iter().any(is_selected);
		let any_online = group.iter().any(online);
		let dot = match primary.state {
			DeviceState::Online => theme.success,
			DeviceState::Unauthorized
			| DeviceState::Authorizing
			| DeviceState::Connecting
			| DeviceState::Sideload
			| DeviceState::Recovery => theme.warning,
			_ => theme.danger,
		};
		let hardware_serial = headset_id(&self.infos, &primary.serial).to_owned();

		let refresh = (primary.state == DeviceState::Online).then(|| {
			let serial = primary.serial.clone();
			Button::new(("refresh", ix))
				.icon(Icon::from(AppIcon::Refresh))
				.ghost()
				.xsmall()
				.tooltip(t!("common.refresh"))
				.on_click(cx.listener(move |this, _, _, cx| {
					// The card around takes clicks too.
					cx.stop_propagation();
					this.engine.send(Command::RefreshDevice(serial.clone()))
				}))
		});

		let connections = group.iter().enumerate().map(|(cix, device)| {
			let label = if device.is_wireless() {
				format!("Wi-Fi {}", device.serial)
			} else {
				"USB".to_owned()
			};
			let mut row = h_flex()
				.gap_2()
				.text_sm()
				.child(div().mono(cx).child(label))
				.child(
					div()
						.flex_1()
						.text_color(theme.muted_foreground)
						.child(state_label(&device.state)),
				);
			if is_selected(device) {
				row = row.child(soft_tag(theme.success, t!("dev.in_use").into_owned()));
			} else if online(device) {
				let pick = device.serial.clone();
				row = row.child(
					Button::new(("use", ix * 10 + cix))
						.label(t!("dev.use"))
						.xsmall()
						.outline()
						.on_click(cx.listener(move |_, _, _, cx| {
							cx.stop_propagation();
							cx.emit(DevicesEvent::Select(pick.clone()))
						})),
				);
			}
			if device.is_wireless() {
				let serial = device.serial.clone();
				row = row.child(
					Button::new(("disconnect", ix * 10 + cix))
						.label(t!("dev.disconnect"))
						.xsmall()
						.ghost()
						.on_click(cx.listener(move |this, _, _, cx| {
							cx.stop_propagation();
							this.engine
								.send(Command::DisconnectWireless(serial.clone()))
						})),
				);
			}
			row
		});

		let body = if let Some(hint) = state_hint(&primary.state) {
			div()
				.text_sm()
				.text_color(theme.muted_foreground)
				.child(hint)
				.into_any_element()
		} else {
			match self.infos.get(&primary.serial) {
				None => h_flex()
					.gap_2()
					.text_sm()
					.child(Spinner::new().xsmall())
					.child(t!("dev.reading").into_owned())
					.into_any_element(),
				Some(info) => info_grid(ix, info, &theme, cx).into_any_element(),
			}
		};

		let pick = primary.serial.clone();
		v_flex()
			.id(("device", ix))
			.p_4()
			.gap_3()
			.rounded(theme.radius_lg)
			.border_1()
			.border_color(if selected {
				theme.list_active_border
			} else {
				theme.border
			})
			.bg(theme.muted)
			// Clicking an online card makes it the headset the app works with.
			.when(any_online && !selected, |card| {
				card.cursor_pointer()
					.hover(|s| s.border_color(theme.list_active_border.opacity(0.5)))
					.on_click(
						cx.listener(move |_, _, _, cx| cx.emit(DevicesEvent::Select(pick.clone()))),
					)
			})
			.child(
				h_flex()
					.gap_3()
					.child(div().size_2().flex_shrink_0().rounded_full().bg(dot))
					.child(
						v_flex()
							.flex_1()
							.min_w_0()
							.child(div().truncate().child(primary.display_name()))
							.child(
								div()
									.text_sm()
									.text_color(theme.muted_foreground)
									.mono(cx)
									.child(hardware_serial),
							),
					)
					.children(refresh),
			)
			.child(v_flex().gap_1().children(connections))
			.child(body)
			.into_any_element()
	}
}

fn info_grid(ix: usize, info: &DeviceInfo, theme: &Theme, cx: &App) -> impl IntoElement {
	let row = |label: String, value: AnyElement| {
		h_flex()
			.gap_4()
			.text_sm()
			.child(
				div()
					.w(px(140.))
					.flex_shrink_0()
					.text_color(theme.muted_foreground)
					.child(label),
			)
			.child(value)
	};
	let battery = match info.battery {
		Some(b) => format!(
			"{}%{}",
			b.level,
			if b.charging {
				t!("dev.charging")
			} else {
				"".into()
			}
		),
		None => t!("dev.unknown").into_owned(),
	};
	let storage = match info.storage {
		Some(s) => {
			let used = s.total_bytes.saturating_sub(s.free_bytes);
			let fraction = if s.total_bytes == 0 {
				0.
			} else {
				used as f32 / s.total_bytes as f32
			};
			h_flex()
				.gap_3()
				.child(
					Progress::new(("storage", ix))
						.value(fraction * 100.)
						.w(px(180.)),
				)
				.child(
					div().child(
						t!(
							"dev.free_of",
							free = format_bytes(s.free_bytes),
							total = format_bytes(s.total_bytes)
						)
						.into_owned(),
					),
				)
				.into_any_element()
		}
		None => div()
			.child(t!("dev.unknown").into_owned())
			.into_any_element(),
	};
	v_flex()
		.gap_1()
		.child(row(
			t!("dev.model").into(),
			div().child(info.model.replace('_', " ")).into_any_element(),
		))
		.child(row(
			t!("dev.android").into(),
			div()
				.mono(cx)
				.child(info.android_version.clone())
				.into_any_element(),
		))
		.child(row(
			t!("dev.battery").into(),
			div().child(battery).into_any_element(),
		))
		.child(row(t!("dev.storage").into(), storage))
}

/// One headset on USB and Wi-Fi has two adb serials; its hardware serial,
/// which is also the USB one, tells it's the same device. Without info read
/// yet (a headset that isn't online), the adb serial is all there is.
pub fn headset_id<'a>(infos: &'a HashMap<String, DeviceInfo>, serial: &'a str) -> &'a str {
	infos
		.get(serial)
		.map(|i| i.serial.trim())
		.filter(|s| !s.is_empty())
		.unwrap_or(serial)
}

pub fn state_label(state: &DeviceState) -> String {
	match state {
		DeviceState::Online => t!("dev.state_online").into(),
		DeviceState::Offline => t!("dev.state_offline").into(),
		DeviceState::Unauthorized => t!("dev.state_unauthorized").into(),
		DeviceState::Authorizing => t!("dev.state_authorizing").into(),
		DeviceState::Connecting => t!("dev.state_connecting").into(),
		DeviceState::NoPermissions => t!("dev.state_no_permissions").into(),
		DeviceState::Sideload => t!("dev.state_sideload").into(),
		DeviceState::Recovery => t!("dev.state_recovery").into(),
		DeviceState::Other(s) => s.clone(),
	}
}

pub fn state_hint(state: &DeviceState) -> Option<String> {
	Some(
		match state {
			DeviceState::Online => return None,
			DeviceState::Unauthorized => t!("dev.hint_unauthorized"),
			DeviceState::Authorizing | DeviceState::Connecting => t!("dev.hint_waiting"),
			DeviceState::Offline => t!("dev.hint_offline"),
			DeviceState::NoPermissions => t!("dev.hint_no_permissions"),
			DeviceState::Sideload => t!("dev.hint_sideload"),
			DeviceState::Recovery => t!("dev.hint_recovery"),
			DeviceState::Other(_) => t!("dev.hint_other"),
		}
		.into_owned(),
	)
}

impl Render for DevicesView {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme().clone();
		let adb = match &self.adb {
			None | Some(AdbStatus::Starting) => h_flex()
				.gap_2()
				.child(Spinner::new().xsmall())
				.child(t!("dev.starting").into_owned())
				.into_any_element(),
			Some(AdbStatus::Running { version }) => div()
				.text_color(theme.muted_foreground)
				.child(t!("dev.running", version = version).into_owned())
				.into_any_element(),
			Some(AdbStatus::Unavailable(e) | AdbStatus::Missing(e)) => div()
				.text_color(theme.danger)
				.truncate()
				.child(t!("dev.unavailable", error = e).into_owned())
				.into_any_element(),
		};
		let header = h_flex()
			.px_5()
			.pt_4()
			.pb_3()
			.gap_4()
			.border_b_1()
			.border_color(theme.border)
			.child(
				div()
					.text_xl()
					.flex_shrink_0()
					.child(t!("tab.devices").into_owned()),
			)
			.child(div().flex_1().min_w_0().text_sm().child(adb))
			// With no devices the help card below has the same form.
			.when(!self.devices.is_empty(), |header| {
				header.child(
					h_flex()
						.flex_shrink_0()
						.gap_2()
						.child(
							div()
								.text_color(theme.muted_foreground)
								.child(t!("dev.wifi").into_owned()),
						)
						.child(self.wifi_form(cx)),
				)
			});
		let body = if self.devices.is_empty() {
			self.help(cx)
		} else {
			let cards: Vec<AnyElement> = self
				.groups()
				.iter()
				.enumerate()
				.map(|(ix, group)| self.device_card(ix, group, cx))
				.collect();
			div()
				.size_full()
				.overflow_y_scrollbar()
				.child(v_flex().p_5().gap_3().max_w(px(900.)).children(cards))
				.into_any_element()
		};
		v_flex()
			.size_full()
			.child(header)
			.child(div().flex_1().min_h_0().child(body))
	}
}
