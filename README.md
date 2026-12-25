<!-- markdownlint-disable MD033 -->

# Quest Sideloader

[![CI](https://github.com/JonnyBro/quest-sideloader-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/JonnyBro/quest-sideloader-rust/actions/workflows/ci.yml)
[![GitHub Release](https://img.shields.io/github/v/release/JonnyBro/quest-sideloader-rust)](https://github.com/JonnyBro/quest-sideloader-rust/releases/latest)

Install and manage games and apps on your Meta Quest from a PC. Works on Linux
and Windows. Available in English, Russian and Ukrainian.

Written in Rust with [gpui](https://gpui.rs) and
[GPUI Kit](https://gpui-kit.com).

<picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/headset-light.png"><img src="docs/screenshots/headset-dark.png" alt="Installed apps on the headset"></picture>

## Features

- Install APKs, folders and ZIPs: just drop them on the window.
- Start, stop, update, back up and uninstall apps on the headset.
- Back up saves and restore them, even into a renamed copy of the game.
- Download games from your mirrors and show which ones have updates.
- Make a second copy of a game under another package name, so both can be
  installed at once. No Java needed.
- Browse files on the headset and edit text files there.
- Show battery, temperatures, Wi-Fi and controller charge, change refresh rate
  and CPU/GPU levels, turn on wireless ADB, take screenshots.
- Look inside an APK and run `adb shell` commands.

## Screenshots

The games, the headset and the network here are placeholders.

| Catalog | Catalog, cover grid |
| --- | --- |
| <picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/catalog-light.png"><img src="docs/screenshots/catalog-dark.png" alt="Catalog as a list"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/catalog-grid-light.png"><img src="docs/screenshots/catalog-grid-dark.png" alt="Catalog as a cover grid"></picture> |
| **Device page** | **Tools** |
| <picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/device-light.png"><img src="docs/screenshots/device-dark.png" alt="Headset details"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/tools-light.png"><img src="docs/screenshots/tools-dark.png" alt="Headset tools and performance settings"></picture> |
| **Files** | **Rename** |
| <picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/files-light.png"><img src="docs/screenshots/files-dark.png" alt="Files on the headset"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/rename-light.png"><img src="docs/screenshots/rename-dark.png" alt="Renaming a package"></picture> |
| **APK inspector** | **Color schemes** |
| <picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/inspector-light.png"><img src="docs/screenshots/inspector-dark.png" alt="What is inside an APK"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/settings-light.png"><img src="docs/screenshots/settings-dark.png" alt="Appearance settings with dark and light schemes"></picture> |

## Requirements

- A Quest with developer mode turned on
- A USB cable, at least for the first time
- `adb`, plus `rclone` if you want mirrors. If you don't have them, the app
  offers to download the official builds and checks their hashes
- On Windows: Meta's Quest ADB driver
- On Linux: Wayland or X11, Vulkan or OpenGL, `xdg-desktop-portal` and udev
  rules for the headset, for example `android-udev`

## Installing

1. Download the app from the
   [latest release](https://github.com/JonnyBro/quest-sideloader-rust/releases/latest).
   For Windows there's an installer and a portable ZIP, for Linux a `.tar.gz`.
1. Run the installer, or unpack the archive anywhere and start
   `quest-sideloader`.
1. Turn on developer mode in the Meta Horizon app on your phone.
1. Connect the headset with the cable.
1. Put it on and allow USB debugging. Tick "Always allow from this computer",
   or it'll ask every time.

The headset will show up in the top left corner.

Notes:

- The Windows builds aren't signed, so SmartScreen may complain on the first
  start.
- The installer doesn't need admin rights. When you uninstall the app, it asks
  whether to delete your settings and data too.
- On Linux you can add the app to the application menu: **Settings**,
  **Application**, **Application menu**.
- Settings and data are in your user folders. To keep everything in one place,
  put an empty `portable.txt` next to the executable, and it'll all go to
  `userdata` beside it.
- Something broke? Logs for the last week are in `logs` inside the data folder.

## Mirrors

You don't need a mirror to install your own files, only for the catalog.

1. Open **Settings**, **Mirrors** and press **Add mirror...**
1. Paste a server config (`{"baseUri": "...", "password": "<base64>"}`), or
   choose an rclone config that has a `Quest Games` folder on its remote.
1. Open **Catalog** and press the sync button next to the title.

Notes:

- Volunteers run the mirrors, so please go easy on them. The app does too: up
  to 10 games in the queue, 2 downloads at once (5 at most), and the list syncs
  by itself once a day at most.
- Interrupted downloads resume.
- Game details have a link to the game's page on the mirror's site. It's already
  set up for vrSrc. For other mirrors press the globe button in **Settings**,
  **Mirrors** and enter an address like `https://example.org/game/{package}`.
- If you have an app the mirror lacks, or a newer version, the catalog offers to
  upload it. Nothing is sent until you press **Upload**. An upload has the APK,
  its OBB files, the headset model and a SHA-256 of the serial number.

## Building

You'll need:

- [Git](https://git-scm.com)
- [Rust](https://rustup.rs) 1.95+
- On Linux: `clang`, [mold](https://github.com/rui314/mold) and the dev packages
  for fontconfig, freetype, Wayland, xkbcommon, xcb and Vulkan
- On Windows: the MSVC build tools

1. Clone the repository -
   `git clone https://github.com/JonnyBro/quest-sideloader-rust.git`.
1. Open its folder - `cd quest-sideloader-rust`.
1. Build the app - `cargo build --release`.
1. Start it - `./target/release/quest-sideloader`.

Notes:

- Build the Windows release on Windows. Cross-builds fail, because gpui compiles
  its shaders with DirectX.
- `cargo run` starts a debug build. It's always portable, so it won't touch the
  settings of your installed app.
- Run the tests with `cargo test`.
- Your own builds can't use the vrSrc mirror. If you have a fork, get your own
  application at vrSrc and set `QSR_CLIENT_ID` and `QSR_BUILD_SECRET` when
  building. Never commit them!
- `crates/core` does all the work, `crates/app` is the window.

## License

GPL-3.0-only, see [LICENSE](LICENSE).

The [Geist](https://github.com/vercel/geist-font) font comes with
[jonny-rust-ui](https://github.com/JonnyBro/jonny-rust-ui), its license is there
too.
