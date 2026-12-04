//! Сохранение трека в файл с тегами: общее для десктопа и Android.

use crate::api::{Api, Track, STOPPED};
use crate::config::log;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Имя файла или папки, которое Windows точно примет: без запрещённых и управляющих
/// символов, без точки и пробела в конце, не зарезервированное (CON, NUL, COM1…), не длиннее `max`.
pub fn file_name_max(s: &str, max: usize) -> String {
    let mut out: String =
        s.chars().map(|c| if "\\/:*?\"<>|".contains(c) || (c as u32) < 0x20 { '_' } else { c }).collect();
    if out.chars().count() > max {
        out = out.chars().take(max).collect();
    }
    let out = out.trim_end_matches(['.', ' ']).trim_start().to_string();
    if out.is_empty() {
        return "_".into();
    }
    let stem = out.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{out}")
    } else {
        out
    }
}

/// Расширение по первым байтам: mp3, AAC (ADTS), MP4 или FLAC.
pub fn audio_ext(b: &[u8]) -> &'static str {
    match b {
        [b'I', b'D', b'3', ..] => "mp3",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "m4a",
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [0xFF, x, ..] if x & 0xF6 == 0xF0 => "aac",
        _ => "mp3",
    }
}

pub fn track_file_stem(t: &Track) -> String {
    file_name_max(&format!("{} — {}", t.artists, t.title), 120)
}

/// Трек уже скачан: готовый файл (не `.part`) с ненулевым размером.
pub fn saved_already(dir: &std::path::Path, t: &Track) -> bool {
    let stem = track_file_stem(t);
    ["mp3", "m4a", "aac", "flac"]
        .iter()
        .any(|e| std::fs::metadata(dir.join(format!("{stem}.{e}"))).is_ok_and(|m| m.len() > 0))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Mp3,
    PreferFlac,
    Flac,
}

impl AudioFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::PreferFlac | Self::Flac => "flac",
        }
    }
}

pub fn save_synced_lyrics(api: &Api, audio: &std::path::Path, track_id: &str) -> Result<bool, String> {
    let path = audio.with_extension("lrc");
    if path.is_file() {
        return Ok(true);
    }
    let lyrics = api.lyrics(track_id)?;
    let text = format_lrc(&lyrics.synced);
    if text.is_empty() {
        return Ok(false);
    }
    let part = audio.with_extension("lrc.part");
    std::fs::write(&part, text).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&part, &path) {
        let _ = std::fs::remove_file(&part);
        return Err(e.to_string());
    }
    Ok(true)
}

fn format_lrc(lines: &[crate::api::SyncLine]) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    for line in lines.iter().filter(|line| line.from.is_finite() && line.from >= 0.0) {
        // Use the entire timestamp before splitting so 59.999 s carries to 01:00.00.
        let ticks = (f64::from(line.from) * 100.0).round() as u64;
        let clean = line.text.replace(['\n', '\r'], " ");
        let _ = writeln!(text, "[{:02}:{:02}.{:02}]{clean}", ticks / 6000, ticks / 100 % 60, ticks % 100);
    }
    text
}

/// Скачать трек: сначала в `.part`, теги — в mp3 и FLAC, и только после этого переименовать в
/// готовое имя. Обрыв оставит лишь `.part`, который следующая попытка перезапишет.
/// Скачать трек в `dir`. Поднятый `stop` прерывает загрузку, недокачанный файл удаляется.
pub fn save_track(
    api: &Api,
    dir: &std::path::Path,
    t: &Track,
    flac: bool,
    stop: &AtomicBool,
) -> Result<std::path::PathBuf, String> {
    let format = if flac { AudioFormat::PreferFlac } else { AudioFormat::Mp3 };
    save_track_as(api, dir, t, format, stop)
}

pub fn save_track_as(
    api: &Api,
    dir: &std::path::Path,
    t: &Track,
    format: AudioFormat,
    stop: &AtomicBool,
) -> Result<std::path::PathBuf, String> {
    let flac = format != AudioFormat::Mp3;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let stem = track_file_stem(t);
    let part = dir.join(format!("{stem}.part"));
    let mut last = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2 * attempt));
        }
        let url = || {
            if flac {
                match api.flac_url(&t.id) {
                    Ok(Some(u)) => return Ok(u),
                    Ok(None) if format == AudioFormat::Flac => return Err("Яндекс не отдаёт этот трек в FLAC".into()),
                    Err(e) if format == AudioFormat::Flac => return Err(e),
                    Ok(None) => {}
                    Err(e) => log(format!("flac {}: {e}", t.id)),
                }
            }
            // Без «Скачивать в FLAC» файл — mp3, даже если плеер играет lossless.
            api.mp3_url(&t.id).map(|link| link.url)
        };
        match url().and_then(|u| api.download_to(&u, &part, stop)) {
            Ok(n) if n > 0 => {
                last.clear();
                break;
            }
            Ok(_) => last = "пустой файл".into(),
            Err(e) => last = e,
        }
        if stop.load(Ordering::Relaxed) {
            last = STOPPED.into();
            break;
        }
    }
    if !last.is_empty() {
        let _ = std::fs::remove_file(&part);
        return Err(last);
    }
    let finish = || -> Result<std::path::PathBuf, String> {
        let mut head = [0u8; 16];
        {
            use std::io::Read as _;
            let mut f = std::fs::File::open(&part).map_err(|e| e.to_string())?;
            let n = f.read(&mut head).map_err(|e| e.to_string())?;
            if n < head.len() {
                return Err("файл слишком короткий".into());
            }
        }
        let ext = audio_ext(&head);
        let path = dir.join(format!("{stem}.{ext}"));
        let remux = flac && ext == "m4a";
        if format == AudioFormat::Flac && ext != "flac" && !remux {
            return Err("Сервис вернул аудио без FLAC".into());
        }
        if format == AudioFormat::Mp3
            && (ext != "mp3" || !(head.starts_with(b"ID3") || head[0] == 0xff && head[1] & 0xe0 == 0xe0))
        {
            return Err("Сервис вернул аудио без MP3".into());
        }
        let title = if t.version.is_empty() { t.title.clone() } else { format!("{} ({})", t.title, t.version) };
        let cover = if ext == "mp3" || remux { t.cover_url(400).and_then(|u| api.fetch_bytes(&u).ok()) } else { None };
        let tags = crate::tags::Tags {
            title: &title,
            artist: &t.artists,
            album: &t.album_title,
            year: t.year,
            track: t.position,
            cover: cover.as_deref(),
        };
        if remux {
            let path = dir.join(format!("{stem}.flac"));
            let tmp = dir.join(format!("{stem}.flac.part"));
            match crate::flac::from_mp4(&part, &tmp, crate::tags::flac_blocks(&tags)) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&part);
                    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
                    return Ok(path);
                }
                // Не разобрали MP4 — сохраним как .m4a, FLAC в нём тоже играется.
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    if format == AudioFormat::Flac {
                        return Err(format!("Не удалось извлечь FLAC: {e}"));
                    }
                    log(format!("flac {}: {e}", t.id));
                }
            }
        }
        if ext == "mp3" {
            let tag = crate::tags::id3(&tags);
            let tagged = dir.join(format!("{stem}.tagged.part"));
            {
                use std::io::{Read as _, Seek as _, Write as _};
                let mut src = std::fs::File::open(&part).map_err(|e| e.to_string())?;
                let mut probe = vec![0u8; 10];
                let _ = src.read(&mut probe);
                let skip = crate::tags::existing_id3_len(&probe) as u64;
                src.seek(std::io::SeekFrom::Start(skip)).map_err(|e| e.to_string())?;
                let mut out = std::fs::File::create(&tagged).map_err(|e| e.to_string())?;
                out.write_all(&tag).map_err(|e| e.to_string())?;
                std::io::copy(&mut src, &mut out).map_err(|e| e.to_string())?;
                out.sync_all().map_err(|e| e.to_string())?;
            }
            let _ = std::fs::remove_file(&part);
            std::fs::rename(&tagged, &path).map_err(|e| e.to_string())?;
        } else {
            std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
        }
        Ok(path)
    };
    finish().inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::SyncLine;

    #[test]
    fn lrc_carries_rounded_timestamps_and_preserves_cyrillic() {
        let lines = [
            SyncLine { from: -1.0, to: None, text: "Без отметки".into(), words: Vec::new() },
            SyncLine { from: 59.999, to: None, text: "Первая строка".into(), words: Vec::new() },
            SyncLine { from: 62.34, to: None, text: "Вторая строка".into(), words: Vec::new() },
        ];
        assert_eq!(format_lrc(&lines), "[01:00.00]Первая строка\n[01:02.34]Вторая строка\n");
    }
}
