# Wave Lite для Windows

Обзор функций и скриншоты находятся в [основном README](https://github.com/lenorio/Wave).

## Сборка Windows x64

Понадобятся Rust 1.95 или новее с целью `x86_64-pc-windows-msvc`, Visual Studio C++ Build Tools, Windows SDK и WiX 3.14 для MSI.

```powershell
cargo test --locked --release --config profile.release.lto=false --config profile.release.codegen-units=16
cargo build --locked --release --config profile.release.lto=false --config profile.release.codegen-units=16
$manifest = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
$app = $manifest.packages.targets | Where-Object { $_.kind -contains 'bin' } | Select-Object -First 1
./packaging/windows/build-msi.ps1 -WixBin C:\path\to\wix -AppExe "target/release/$($app.name).exe" -OutputDir dist
```

Готовый MSI находится в `dist`. Он устанавливает Wave Lite для текущего пользователя и добавляет ярлык в меню «Пуск».

## Discord RPC

Откройте **Настройки → Discord RPC** и включите показ трека. В кратком статусе можно показывать трек, автора или имя приложения Wave. В профиле остаются название трека и исполнитель.

При паузе Wave останавливает таймер. Выберите пометку «Пауза», скрытие статуса или показ трека без таймера. После десяти минут паузы статус скрывается во всех режимах. При возобновлении таймер учитывает текущую позицию.

Флажок «Ссылка на Wave» управляет кнопкой проекта в профиле. Кнопка прослушивания в Яндекс Музыке остаётся доступной.

## Подключение MCP

Включите сервер в **Настройки → ИИ-диджей**. Для HTTP-клиента укажите `http://127.0.0.1:17328/mcp` и транспорт **Streamable HTTP**. Пример для локальных CLI:

```powershell
codex mcp add wave-lite --url http://127.0.0.1:17328/mcp
claude mcp add --transport http wave-lite http://127.0.0.1:17328/mcp
```

Пример конфигурации для клиента с `mcpServers` и stdio. Замените путь, если MSI установлен в другой каталог.

```json
{
  "mcpServers": {
    "wave-lite": {
      "command": "C:\\Users\\YOUR_NAME\\AppData\\Local\\Wave Lite\\Wave-Lite.exe",
      "args": ["--mcp-stdio"]
    }
  }
}
```

Сервер предоставляет `wave_status`, `search_tracks`, `enqueue_track`, `playback` и `start_wave`. Вызов `start_wave` заменяет текущую очередь. Команды доступны локальным процессам, пока переключатель MCP включён. Для поиска и воспроизведения используется аккаунт, в который уже выполнен вход в Wave Lite.

## Данные и ресурсы

- Настройки находятся в `%APPDATA%\WaveLite`. Windows защищает сохранённые токены с помощью DPAPI.
- Если сервис вернул LRC без отметок для отдельных слов, Wave Lite может запросить их у [Better Lyrics](https://docs.betterlyrics.org/reference/get-lyrics) по названию трека, исполнителю, альбому и длительности. Учётные данные Яндекса в запрос не входят.
- Код Wave Lite распространяется по GPL-3.0-only. Иконки нижней панели предоставлены в архиве с ресурсами. Источник указан в архиве как [спрайт Яндекс Музыки](https://music.yandex.ru/music-spa/icons/sprite.svg). Иконки Font Awesome Free 6.7.2 принадлежат Fonticons, Inc. и распространяются по CC BY 4.0, см. `ui/fontawesome/LICENSE.txt`.
