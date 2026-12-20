use super::*;
use crate::widgets::with_tip;
use jonny_rust_ui::badge::Badge;
use jonny_rust_ui::shell::{app_icon, nav_group, nav_group_with, nav_item, sidebar, switcher};

impl Shell {
	fn device_switcher(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
		let (tone, title, subtitle) = match self.selected_device() {
			Some(device) => (
				Tone::Success,
				device.display_name(),
				transport_label(device),
			),
			None => match self.devices.first() {
				Some(device) => (
					Tone::Warning,
					device.display_name(),
					match device.state {
						DeviceState::Unauthorized | DeviceState::Authorizing => {
							t!("dev.unauthorized_short").into_owned()
						}
						_ => state_hint(&device.state),
					},
				),
				None => (
					Tone::Muted,
					t!("dev.none").into_owned(),
					t!("dev.connect_short").into_owned(),
				),
			},
		};

		let devices = self.devices.clone();
		let current = self.selected.clone();
		let shell = cx.entity().downgrade();
		let icon = app_icon(crate::icons::APP_ICON, Some(tone), cx);
		switcher(icon, title, subtitle, true, cx).dropdown_menu(move |mut menu, _, _| {
			for device in &devices {
				let serial = device.serial.clone();
				let online = device.state == DeviceState::Online;
				let detail = if online {
					transport_label(device)
				} else {
					state_hint(&device.state)
				};
				let shell = shell.clone();
				menu = menu.item(
					PopupMenuItem::new(format!("{}  {detail}", device.display_name()))
						.checked(current.as_deref() == Some(serial.as_str()))
						.disabled(!online)
						.on_click(move |_, _, cx| {
							let serial = serial.clone();
							let _ = shell.update(cx, |s, cx| s.select(Some(serial), cx));
						}),
				);
			}
			if !devices.is_empty() {
				menu = menu.separator();
			}
			let wifi = shell.clone();
			let manage = shell.clone();
			menu.item(
				PopupMenuItem::new(t!("wifi.menu"))
					.icon(Icon::new(IconName::Globe))
					.on_click(move |_, window, cx| {
						let _ = wifi.update(cx, |s, cx| s.open_wifi_dialog(window, cx));
					}),
			)
			.item(
				PopupMenuItem::new(t!("dev.manage"))
					.icon(Icon::from(AppIcon::Devices))
					.on_click(move |_, _, cx| {
						let _ = manage.update(cx, |s, cx| {
							s.tab = Tab::Devices;
							cx.notify();
						});
					}),
			)
		})
	}

	fn nav_item(&self, tab: Tab, cx: &mut Context<Self>) -> AnyElement {
		let icon = Icon::from(tab.icon());
		let item = nav_item(tab.id(), icon, tab.label(), self.tab == tab, cx)
			.on_click(cx.listener(move |this, _, window, cx| this.set_tab(tab, window, cx)));
		let badge = match tab {
			Tab::Downloads => {
				let active = self
					.active_tasks()
					.filter(|t| t.kind == TaskKind::Download)
					.count();
				(active > 0)
					.then(|| Badge::new(Tone::Neutral, active.to_string()).into_any_element())
			}
			Tab::Catalog => {
				let updates = self.catalog.read(cx).updates();
				(updates > 0).then(|| {
					with_tip(
						"catalog-updates",
						Badge::new(Tone::Accent, updates.to_string()),
						t!("lib.updates_badge", n = updates).into_owned(),
					)
				})
			}
			_ => None,
		};
		item.children(badge).into_any_element()
	}

	fn fold_button(&self, cx: &mut Context<Self>) -> Button {
		let icon = if self.advanced_folded {
			IconName::ChevronRight
		} else {
			IconName::ChevronDown
		};
		Button::new("fold-advanced")
			.icon(Icon::new(icon))
			.ghost()
			.xsmall()
			.on_click(cx.listener(|this, _, _, cx| {
				this.advanced_folded = !this.advanced_folded;
				cx.notify();
			}))
	}

	pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> Div {
		let main = [Tab::Headset, Tab::Catalog, Tab::Downloads, Tab::Rename]
			.map(|tab| self.nav_item(tab, cx));
		// Folded, the group still shows the tab that is open.
		let advanced: Vec<_> = [Tab::Devices, Tab::Inspector, Tab::Console]
			.into_iter()
			.filter(|tab| !self.advanced_folded || self.tab == *tab)
			.map(|tab| self.nav_item(tab, cx))
			.collect();
		let fold = self.fold_button(cx);
		sidebar(
			self.device_switcher(cx),
			[
				nav_group(t!("nav.main"), main, cx),
				nav_group_with(t!("nav.advanced"), fold, advanced, cx),
			],
			self.nav_item(Tab::Settings, cx),
			cx,
		)
	}
}

pub(super) fn transport_label(device: &DeviceEntry) -> String {
	if device.is_wireless() {
		format!("Wi-Fi {}", device.serial)
	} else {
		"USB".to_owned()
	}
}

pub(super) fn state_hint(state: &DeviceState) -> String {
	match state {
		DeviceState::Unauthorized | DeviceState::Authorizing => t!("dev.unauthorized").into_owned(),
		_ => t!("dev.offline").into_owned(),
	}
}
