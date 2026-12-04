# Wave Lite for Windows

Build from upstream yamusic-rs 1.1.11, revision 37a80265ed97882fc69341068c4f314f9a8f3a63.
Upstream source and copyright holders are listed at https://github.com/SpolzerMod/yamusic-rs.
Wave Lite adds a separate Slint interface, Windows taskbar controls, manual OAuth entry, explicit audio format selection, and optional timed-text files.

## Start

Run Wave-Lite.exe on 64-bit Windows. Paste a Yandex Music OAuth token with Ctrl+V or the Вставить button, or select the device-code option. The app uses the account, permissions, and subscription associated with the selected login method. Windows stores the token via DPAPI in this client's profile under %APPDATA%/WaveLite. Signing out clears an imported token from this profile while retaining its server-side validity.

Start Wave Lite from the Windows Start menu after the first launch. Use the expand button to enter the player view inside the current window and the exit button in the player view to return. The player view offers lyrics when available and a queue panel. Use the cross at the end of a queue row to remove a waiting track. Windows system media controls use the same Wave Lite identity as the shortcut. The taskbar preview includes a like button.

Use the player or row download button to select MP3 or FLAC. The settings page controls the destination and whether to write an LRC alongside audio when synchronized lyrics are available. FLAC is saved only when a lossless source is supplied.

The lyrics panel fetches Yandex Music LRC or plain text by Track ID. The session cache holds the returned content. When a signed document URL is rejected, the client requests a fresh link. If Yandex provides timed lines without word marks, opening the panel may request word timing from [Better Lyrics](https://docs.betterlyrics.org/reference/get-lyrics) using the song title, artist, album and duration. Only matching lines receive the extra marks, and their original text and line timing are preserved. Yandex credentials are never sent to Better Lyrics.

Right-click a track or use its three-dot button to start My Wave from that track. Use the My Wave page for available vibes and recommendation filters. Settings include playback quality, crossfade duration, a ten-band equalizer and whether closing the window keeps the app in the notification area.

If the current Windows user has the supplied YandexBrandbook font files in Documents/Графика и 3D/font/YandexBrandbook, the app reads them at startup. Otherwise it uses Segoe UI. This archive contains no copies of those fonts.

## Build on Windows

Install Rust 1.95 or newer with the x86_64-pc-windows-msvc toolchain and Visual Studio C++ Build Tools with a Windows SDK.

```powershell
cargo build --bin yamusic-rs --release --locked --config profile.release.lto=false --config profile.release.codegen-units=16
Copy-Item target/release/yamusic-rs.exe Wave-Lite.exe
```

To package the Windows x64 build as a per-user MSI, use the WiX Toolset 3.14 binaries:

```powershell
./packaging/windows/build-msi.ps1 -WixBin C:\path\to\wix -AppExe target/release/yamusic-rs.exe -OutputDir dist
```

Wave Lite and the upstream Rust code are licensed under GPL 3.0 only. See LICENSE. The included Font Awesome Free 6.7.2 icons are by Fonticons, Inc. under CC BY 4.0. See ui/fontawesome/LICENSE.txt.

The SVG files in ui/player-icons and ui/vibe-icons were supplied by the user. The icons in ui/fontawesome are from Font Awesome Free.
