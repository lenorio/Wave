use std::io::Read;

use crate::api::SyncLine;

#[derive(Clone, Debug, PartialEq)]
pub struct TimedWord {
    pub start: f32,
    pub byte_end: usize,
}

fn time(input: &str) -> Option<f32> {
    let value = if let Some(v) = input.strip_suffix("ms") {
        v.parse::<f32>().ok()? / 1_000.0
    } else {
        let input = input.strip_suffix('s').unwrap_or(input);
        input.split(':').try_fold(0_f32, |value, part| Some(value * 60.0 + part.parse::<f32>().ok()?))?
    };
    (value.is_finite() && value >= 0.0).then_some(value)
}

pub fn enhanced_line(input: &str) -> (String, Vec<TimedWord>) {
    let input = input.trim();
    let mut result = String::new();
    let mut words = Vec::new();
    let mut from = None;
    let mut cursor = 0;
    for (open, _) in input.match_indices('<') {
        if open < cursor { continue; }
        let Some((stamp, rest)) = input[open + 1..].split_once('>') else { break };
        let Some(at) = stamp.contains(':').then(|| time(stamp)).flatten() else { continue };
        append(&mut result, &mut words, &input[cursor..open], from);
        cursor = input.len() - rest.len();
        from = Some(at);
    }
    append(&mut result, &mut words, &input[cursor..], from);
    (result, words)
}

fn append(text: &mut String, words: &mut Vec<TimedWord>, part: &str, from: Option<f32>) {
    text.push_str(part);
    if let Some(start) = from.filter(|_| !part.trim().is_empty()) {
        words.push(TimedWord { start, byte_end: text.trim_end().len() });
    }
}

pub fn parse_ttml(input: &str) -> Option<Vec<SyncLine>> {
    let doc = roxmltree::Document::parse(input).ok()?;
    let mut result = Vec::new();
    for line in doc.descendants().filter(|n| n.has_tag_name("p")) {
        let Some(from) = line.attribute("begin").and_then(time) else { continue };
        let mut text = String::new();
        let mut words = Vec::new();
        for part in line.children() {
            if part.is_text() {
                append(&mut text, &mut words, part.text().unwrap_or_default(), None);
            } else if part.has_tag_name("span") {
                if part.attributes().any(|a| a.name() == "role") { continue; }
                let content = part.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect::<String>();
                append(&mut text, &mut words, &content, part.attribute("begin").and_then(time));
            }
        }
        if !text.trim().is_empty() {
            result.push(SyncLine { from, to: line.attribute("end").and_then(time), text, words });
        }
    }
    result.sort_by(|a, b| a.from.total_cmp(&b.from));
    for i in 0..result.len().saturating_sub(1) {
        if result[i].to.is_none() {
            result[i].to = Some(result[i + 1].from);
        }
    }
    result.iter().any(|line| line.words.len() > 1).then_some(result)
}

pub fn fetch(track: &crate::api::Track) -> Option<Vec<SyncLine>> {
    if track.duration_ms < 15_000 { return None; }
    let duration = ((track.duration_ms + 500) / 1000).to_string();
    let response = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build().ok()?
        .get("https://api.betterlyrics.org/getLyrics")
        .query(&[("s", track.title.as_str()), ("a", track.artists.as_str()),
            ("al", track.album_title.as_str()), ("d", duration.as_str())])
        .send().ok()?.error_for_status().ok()?;
    let mut body = Vec::new();
    response.take(1_048_576).read_to_end(&mut body).ok()?;
    let payload: serde_json::Value = serde_json::from_slice(&body).ok()?;
    let result = parse_ttml(payload.get("ttml")?.as_str()?)?;
    (result.last()?.from <= track.duration_ms as f32 / 1000.0 + 2.0).then_some(result)
}

fn normalized(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

pub fn merge_timing(original: &mut [SyncLine], detailed: &[SyncLine]) -> bool {
    let candidates: Vec<_> = detailed.iter().filter(|line| line.words.len() > 1)
        .map(|line| (normalized(&line.text), line)).collect();
    let matches: Vec<_> = original.iter().enumerate().filter_map(|(i, line)| {
        let text = normalized(&line.text);
        if text.chars().count() < 3 || !line.words.is_empty() { return None; }
        let (_, candidate) = candidates.iter()
            .filter(|(candidate, timing)| candidate == &text && (line.from - timing.from).abs() <= 4.0)
            .min_by(|(_, a), (_, b)| (line.from - a.from).abs().total_cmp(&(line.from - b.from).abs()))?;
        Some((i, *candidate))
    }).collect();
    if matches.len() < 3 { return false; }

    for (i, candidate) in matches {
        let line = &mut original[i];
        let positions: Vec<_> = line.text.char_indices().filter(|(_, c)| c.is_alphanumeric())
            .flat_map(|(offset, c)| c.to_lowercase().map(move |_| offset + c.len_utf8())).collect();
        line.words = candidate.words.iter().filter_map(|word| {
            let count = normalized(candidate.text.get(..word.byte_end)?).chars().count();
            let mut end = *positions.get(count.checked_sub(1)?)?;
            if count == positions.len() {
                end = line.text.len();
            }
            Some(TimedWord { start: word.start, byte_end: end })
        }).collect();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_marks_preserve_unicode_boundaries() {
        let (text, words) = enhanced_line("<00:05.00>Добрый <00:05.45>вечер");
        assert_eq!(text, "Добрый вечер");
        assert_eq!(words[1].start, 5.45);
        assert_eq!(&text[..words[0].byte_end], "Добрый");
    }

    #[test]
    fn ttml_keeps_words_and_ignores_translation() {
        let fixture = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
          <body><div><p begin="00:04.10" end="6s"><span begin="4.1s">Test</span> <span begin="4500ms">line</span><span ttm:role="x-translation">skip</span></p></div></body></tt>"#;
        let lines = parse_ttml(fixture).unwrap();
        assert_eq!(lines[0].text, "Test line");
        assert_eq!(lines[0].words[1].start, 4.5);
        assert_eq!(lines[0].to, Some(6.0));
    }

    #[test]
    fn fallback_retains_original_lyrics_and_line_times() {
        let texts = ["Привет, утро!", "Добрый, вечер!", "Спи, город!"];
        let mut original: Vec<_> = texts.iter().enumerate().map(|(i, text)| SyncLine {
            text: (*text).into(), from: i as f32 * 3.0, to: Some(i as f32 * 3.0 + 2.0), words: vec![],
        }).collect();
        let detailed: Vec<_> = original.iter().map(|line| {
            let text = line.text.replace([',', '!'], "");
            SyncLine {
                from: line.from + 0.2, to: Some(line.from + 2.2),
                words: vec![
                    TimedWord { start: line.from + 0.3, byte_end: text.find(' ').unwrap() },
                    TimedWord { start: line.from + 0.8, byte_end: text.len() },
                ],
                text,
            }
        }).collect();
        assert!(merge_timing(&mut original, &detailed));
        assert_eq!(original[0].text, texts[0]);
        assert_eq!((original[0].from, original[0].to), (0.0, Some(2.0)));
        assert_eq!(&original[0].text[..original[0].words[0].byte_end], "Привет");
        assert_eq!(original[0].words[1].start, 0.8);
    }
}
