use std::collections::HashMap;
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, ModelRc, VecModel};

use crate::api::{self, WheelItem, WAVE};
use crate::config::log;
use crate::player::{Cmd, Shared, Source};

use super::{with_context, App, AppContext, WaveOption, WaveSettingGroup, WheelEntry};

const RECOMMENDATION_TTL: Duration = Duration::from_secs(300);
const MAX_CACHED_WHEELS: usize = 12;

const VIBE_ARTWORK: [(&str, &str, &[u8]); 16] = [
    ("вечериниться", "activity:party", include_bytes!("../../ui/vibe-icons/01.svg")),
    ("назад к привычному", "user:onyourwave", include_bytes!("../../ui/vibe-icons/02.svg")),
    ("сон зовёт", "activity:fall-asleep", include_bytes!("../../ui/vibe-icons/03.svg")),
    ("тут русский рэп", "genre:rap", include_bytes!("../../ui/vibe-icons/04.svg")),
    ("тренироваться в ритме", "activity:workout", include_bytes!("../../ui/vibe-icons/05.svg")),
    ("сбегаю от грустных мыслей в сон", "", include_bytes!("../../ui/vibe-icons/06.svg")),
    ("встряхнуть мою волну", "diversity:reshuffle", include_bytes!("../../ui/vibe-icons/07.svg")),
    ("прожить эту грусть", "", include_bytes!("../../ui/vibe-icons/08.svg")),
    ("музыка эпохи барокко без слов", "", include_bytes!("../../ui/vibe-icons/09.svg")),
    ("радостно на душе", "", include_bytes!("../../ui/vibe-icons/10.svg")),
    ("сохранять спокойствие", "mood:calm", include_bytes!("../../ui/vibe-icons/11.svg")),
    ("пауэр-поп", "", include_bytes!("../../ui/vibe-icons/12.svg")),
    ("добавить энергии", "mood:energetic", include_bytes!("../../ui/vibe-icons/13.svg")),
    ("самба, и ноги сами", "", include_bytes!("../../ui/vibe-icons/14.svg")),
    ("блюз восточного побережья", "", include_bytes!("../../ui/vibe-icons/15.svg")),
    ("поднимаю настроение спортом", "", include_bytes!("../../ui/vibe-icons/16.svg")),
];

fn vibe_icon(item: &WheelItem) -> Option<usize> {
    let title = item.name.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    VIBE_ARTWORK.iter().position(|(name, _, _)| *name == title).or_else(|| {
        VIBE_ARTWORK.iter().position(|(_, seed, _)| match *seed {
            "" => false,
            "genre:rap" => {
                item.seeds.iter().any(|s| s == "genre:rap") && item.seeds.iter().any(|s| s == "local-language:russian")
            }
            "diversity:reshuffle" => item.seeds.iter().any(|s| s.starts_with("diversity:reshuffle_")),
            _ => item.seeds.iter().any(|s| s == *seed),
        })
    })
}

fn cover_key(uri: &str) -> &str {
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    let path = path.trim_start_matches("https://").trim_start_matches("http://");
    if let Some((key, size)) = path.rsplit_once('/') {
        let dimensions =
            size.split_once('x').is_some_and(|(w, h)| w.parse::<u32>().is_ok() && h.parse::<u32>().is_ok());
        if matches!(size, "%%" | "orig") || dimensions {
            return key;
        }
    }
    path
}

fn vibe_icons_by_cover<'a>(items: impl Iterator<Item = &'a WheelItem>) -> HashMap<String, usize> {
    let mut icons = HashMap::new();
    for item in items {
        if let (Some(cover), Some(icon)) = (&item.cover, vibe_icon(item)) {
            let existing = icons.entry(cover_key(cover).to_owned()).or_insert(icon);
            *existing = (*existing).min(icon);
        }
    }
    icons
}

fn wheel_symbol(item: &WheelItem, known_covers: &HashMap<String, usize>) -> Option<usize> {
    item.cover.as_deref().and_then(|cover| known_covers.get(cover_key(cover)).copied()).or_else(|| vibe_icon(item))
}

fn wheel_seeds(player: &Shared) -> Vec<String> {
    player
        .source
        .station()
        .into_iter()
        .flat_map(|station| std::iter::once(station.to_owned()).chain(player.wave_seeds.iter().cloned()))
        .collect()
}

#[test]
fn wheel_reuses_local_artwork_for_renamed_cards_and_shared_covers() {
    let card = |name: &str, seeds: &[&str], cover: &str| WheelItem {
        name: name.into(),
        description: String::new(),
        cover: Some(cover.into()),
        round: false,
        control_accent: false,
        seeds: seeds.iter().map(|seed| (*seed).into()).collect(),
        color: None,
    };
    let party = card("Веселюсь на вечеринке под лучшие треки", &["mood:happy", "activity:party"], "host/party/%%");
    let alias = card("Потанцевать", &[], "https://host/party/600x600");
    let unrelated = card("Другой вайб", &[], "https://host/other/600x600");
    let icons = vibe_icons_by_cover([&party, &alias, &unrelated].into_iter());

    assert_eq!(vibe_icon(&party), Some(0));
    assert_eq!(wheel_symbol(&alias, &icons), wheel_symbol(&party, &icons));
    assert_eq!(wheel_symbol(&unrelated, &icons), None);
    let shake = card("Перемешать рекомендации", &["diversity:reshuffle_123"], "host/shake/%%");
    assert_eq!(vibe_icon(&shake), Some(6));
}

pub(super) struct TuningGroup {
    group: api::WaveSettingGroup,
    selected: Option<usize>,
    images: Vec<Image>,
}

pub(super) fn is_activity(seed: &str) -> bool {
    seed.starts_with("activity:")
}

// У картинок занятий с сервера бывает непрозрачный круглый фон.
// После colorize от них остаётся один силуэт, поэтому используем контурные значки.
fn tuning_icon(name: &str) -> Option<Image> {
    let path = match name {
        "Танцую" => {
            "M9 17V5l12-3v13M9 9l12-3M9 17a3.5 3 0 1 1-7 0 3.5 3 0 1 1 7 0M21 15a3.5 3 0 1 1-7 0 3.5 3 0 1 1 7 0"
        }
        "Просыпаюсь" => "M2 17h20M6 21h12M7 14a5 5 0 0 1 10 0M12 3v2M4 6l2 2M20 6l-2 2M2 13h1M21 13h1",
        "В дороге" => "M3 11l3-6h12l3 6v7H3zM3 11h18M6 14h2M16 14h2M5 18v2M19 18v2",
        "Работаю" => "M2 7h20v13H2zM8 7V4h8v3M2 11l10 3 10-3M12 12v4",
        "Тренируюсь" => "M7 12h10M4 6h3v12H4zM17 6h3v12h-3zM1 10v4M23 10v4",
        "Отдыхаю" => "M3 11l2-6h14l2 6M6 15h12v-3a2 2 0 0 1 4 0v7H2v-7a2 2 0 0 1 4 0zM5 19v2M19 19v2",
        "Засыпаю" => "M21 14A10 10 0 0 1 10 3a9 9 0 1 0 11 11z",
        "Бодрое" => "M14 2L4 14h7l-1 8 10-12h-7z",
        "Весёлое" | "Веселое" => "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M8 9v1M16 9v1M7 14q5 7 10 0",
        "Спокойное" => "M3 17Q0 6 21 3q1 23-18 14zM2 22L15 10",
        "Грустное" => "M6 15a4 4 0 0 1-1-8 7 7 0 0 1 13 1 4 4 0 0 1 0 8M9 16l-2 4M14 16l-2 5",
        _ => return None,
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d="{path}" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
    );
    Image::load_from_svg_data(svg.as_bytes()).ok()
}

impl AppContext {
    pub(super) fn sync_wave_context(self: &Rc<Self>, app: &App, player: &Shared) {
        if !player.wave_seeds.is_empty() && app.get_page() == super::Page::Wave && !app.get_logged_out() {
            let missing = !self.state.borrow().wave_settings_loaded;
            if missing && !app.get_lite_wave_loading() && !app.get_lite_wave_error() {
                self.load_wave_settings();
            }
        }
        let context = match &player.source {
            Source::Seed { station, title, .. } if is_activity(station) => {
                setting_caption(&self.state.borrow().wave_tune, &player.wave_seeds, Some(title))
                    .unwrap_or_else(|| title.clone())
            }
            Source::Seed { header, title, .. } if !title.is_empty() && (header.is_empty() || header == "Моя волна") => {
                title.clone()
            }
            Source::Seed { header, title, .. } if !title.is_empty() => format!("{header} «{title}»"),
            Source::Seed { header, .. } if !header.is_empty() => header.clone(),
            Source::Seed { .. } => "Особая волна".into(),
            Source::Wave if !player.wave_seeds.is_empty() => {
                let state = self.state.borrow();
                setting_caption(&state.wave_tune, &player.wave_seeds, None)
                    .unwrap_or_else(|| "Настроенная волна".into())
            }
            _ => String::new(),
        };
        let title = match &player.source {
            Source::List { title, .. } => title.as_str(),
            _ if context.is_empty() => "Моя волна",
            _ => &context,
        };
        app.set_source_title(title.into());
        app.set_wave_context_title(context.into());
        if app.get_page() == super::Page::Wave && !app.get_logged_out() {
            let seeds = wheel_seeds(player);
            if self.state.borrow().vibes_key.as_ref() != Some(&seeds) {
                self.load_vibes_for(seeds);
            }
        }
    }

    /// Панель настроек «Моей волны»: варианты приходят с сервера, выбранные — из последней волны
    /// в любом клиенте.
    pub(super) fn open_wave_settings(self: &Rc<Self>) {
        self.ui().global::<App>().set_wave_settings_open(true);
        self.load_wave_settings();
    }

    fn load_wave_settings(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_lite_wave_loading() {
            return;
        }
        let player = self.player.state();
        let (net, request_id, fetch_saved) = {
            let mut state = self.state.borrow_mut();
            let Some(net) = state.net.clone() else {
                return;
            };
            state.wave_settings_request = state.wave_settings_request.wrapping_add(1);
            let fetch_saved = player.source.station().is_none() && state.tune_seeds.is_empty();
            (net, state.wave_settings_request, fetch_saved)
        };
        app.set_lite_wave_loading(true);
        app.set_lite_wave_error(false);
        thread::spawn(move || {
            let groups = net.api.wave_setting_groups();
            let saved = if fetch_saved { net.api.wave_settings() } else { Vec::new() };

            let _ = slint::invoke_from_event_loop(move || {
                with_context(|cx| {
                    if cx.state.borrow().wave_settings_request != request_id {
                        return;
                    }
                    let ui = cx.ui();
                    let app = ui.global::<App>();
                    app.set_lite_wave_loading(false);
                    match groups {
                        Ok(groups) => {
                            cx.state.borrow_mut().wave_settings_loaded = true;
                            let player = cx.player.state();
                            let mut seeds = cx.state.borrow().tune_seeds.clone();
                            if matches!(player.source, Source::Wave) || player.source.station().is_some_and(is_activity)
                            {
                                seeds = player.wave_seeds.clone();
                            } else if seeds.is_empty() {
                                seeds = saved;
                            }
                            seeds.extend(player.source.station().filter(|seed| is_activity(seed)).map(str::to_owned));
                            cx.set_wave_settings(groups, &seeds);
                            cx.sync_wave_context(&app, &player);
                        }
                        Err(error) => {
                            log(format!("Настройка Моей волны: {error}"));
                            app.set_lite_wave_error(true);
                        }
                    }
                });
            });
        });
    }

    pub(super) fn reset_wave_tuning(self: &Rc<Self>) {
        {
            let mut state = self.state.borrow_mut();
            state.trailer = None;
            state.tune_seeds.clear();
            state.wave_before_shake = None;
            for tuning in &mut state.wave_tune {
                tuning.selected = tuning.group.options.iter().position(|option| option.any);
            }
        }
        self.show_wave_settings();
        self.player.send(Cmd::TuneWave(Vec::new()));
        self.start();
    }

    fn set_wave_settings(self: &Rc<Self>, groups: Vec<api::WaveSettingGroup>, selected_seeds: &[String]) {
        let mut tuning_groups = Vec::new();
        let mut image_urls = Vec::new();
        for group in groups.into_iter().filter(|group| !group.options.is_empty()) {
            let group_index = tuning_groups.len();
            let options = &group.options;
            let has_activity = options.iter().any(|option| is_activity(&option.seed));
            let selected = options
                .iter()
                .position(|option| selected_seeds.contains(&option.seed))
                .or_else(|| options.iter().position(|option| option.any))
                .or_else(|| (!has_activity).then_some(0));
            let mut images = vec![Image::default(); options.len()];
            for (option_index, option) in options.iter().enumerate() {
                if let Some(icon) = tuning_icon(&option.name) {
                    images[option_index] = icon;
                } else if let Some(url) = &option.image {
                    image_urls.push((group_index, option_index, url.clone()));
                }
            }
            tuning_groups.push(TuningGroup { group, selected, images });
        }

        self.state.borrow_mut().wave_tune = tuning_groups;
        self.show_wave_settings();
        for (group_index, option_index, url) in image_urls {
            self.images.get(&url, 48, move |image| {
                with_context(|cx| {
                    let mut state = cx.state.borrow_mut();
                    if let Some(slot) =
                        state.wave_tune.get_mut(group_index).and_then(|group| group.images.get_mut(option_index))
                    {
                        *slot = image.clone();
                    }
                    drop(state);
                    cx.show_wave_settings();
                });
            });
        }
    }

    fn show_wave_settings(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let groups: Vec<WaveSettingGroup> = self
            .state
            .borrow()
            .wave_tune
            .iter()
            .map(|tuning| {
                let options: Vec<_> = tuning
                    .group
                    .options
                    .iter()
                    .zip(&tuning.images)
                    .enumerate()
                    .map(|(index, (option, image))| WaveOption {
                        name: option.name.as_str().into(),
                        image: image.clone(),
                        selected: tuning.selected == Some(index),
                    })
                    .collect();
                WaveSettingGroup {
                    name: tuning.group.name.as_str().into(),
                    options: ModelRc::new(VecModel::from(options)),
                }
            })
            .collect();
        ui.global::<App>().set_wave_settings(ModelRc::new(VecModel::from(groups)));
    }

    pub(super) fn set_wheel(self: &Rc<Self>, items: Vec<WheelItem>) {
        let known_covers = {
            let state = self.state.borrow();
            if state.wheel == items {
                return;
            }
            let cached = state.vibes_cache.values().flat_map(|(_, items)| items);
            vibe_icons_by_cover(items.iter().chain(&state.wheel).chain(cached))
        };
        let model = Rc::new(VecModel::from(
            items
                .iter()
                .map(|item| WheelEntry {
                    name: item.name.clone().into(),
                    description: item.description.clone().into(),
                    cover: Image::default(),
                    symbol: wheel_symbol(item, &known_covers)
                        .and_then(|icon| Image::load_from_svg_data(VIBE_ARTWORK[icon].2).ok())
                        .unwrap_or_default(),
                    round: item.round,
                    control_accent: item.control_accent,
                })
                .collect::<Vec<_>>(),
        ));
        self.ui().global::<App>().set_wheel(ModelRc::from(model.clone()));
        for (index, item) in items.iter().enumerate() {
            self.load_cover(&model, index, item.cover.as_deref(), 96.0, |row, image| row.cover = image);
        }
        self.state.borrow_mut().wheel = items;
    }

    pub(super) fn load_vibes(self: &Rc<Self>) {
        self.load_vibes_for(wheel_seeds(&self.player.state()));
    }

    fn load_vibes_for(self: &Rc<Self>, seeds: Vec<String>) {
        let (net, request_id, cached) = {
            let mut state = self.state.borrow_mut();
            let Some(net) = state.net.clone() else {
                return;
            };
            state.vibes_request = state.vibes_request.wrapping_add(1);
            let cached = state.vibes_cache.get(&seeds).cloned();
            state.vibes_key = Some(seeds.clone());
            (net, state.vibes_request, cached)
        };
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_lite_vibes_loading(cached.is_none());
        app.set_lite_vibes_error(false);
        if let Some((fetched_at, items)) = cached {
            self.set_wheel(items);
            if fetched_at.elapsed() < RECOMMENDATION_TTL {
                return;
            }
        }
        thread::spawn(move || {
            let recommendations = net.api.wheel(&seeds);
            let _ = slint::invoke_from_event_loop(move || {
                with_context(|cx| {
                    if cx.state.borrow().vibes_request != request_id {
                        return;
                    }
                    let ui = cx.ui();
                    let app = ui.global::<App>();
                    app.set_lite_vibes_loading(false);
                    match recommendations {
                        Ok(items) => {
                            let mut state = cx.state.borrow_mut();
                            if state.vibes_cache.len() >= MAX_CACHED_WHEELS {
                                state.vibes_cache.clear();
                            }
                            state.vibes_cache.insert(seeds, (Instant::now(), items.clone()));
                            drop(state);
                            cx.set_wheel(items);
                        }
                        Err(error) => {
                            log(format!("Вайбы: {error}"));
                            app.set_lite_vibes_error(true);
                        }
                    }
                });
            });
        });
    }

    pub(super) fn play_wheel(self: &Rc<Self>, index: usize) {
        let Some(recommendation) = self.state.borrow().wheel.get(index).cloned() else {
            return;
        };
        let name = recommendation.name.to_lowercase();
        if name.contains("назад к привычному") {
            self.restore_familiar_wave();
            return;
        }
        if name.contains("встряхнуть") {
            let mut state = self.state.borrow_mut();
            let player = self.player.state();
            let previous = if player.source.station().is_some() { player.source } else { Source::Wave };
            state.wave_before_shake.get_or_insert((previous, player.wave_seeds));
        } else {
            self.state.borrow_mut().wave_before_shake = None;
        }
        let extra_seeds: Vec<_> = recommendation.seeds.iter().skip(1).cloned().collect();
        let station = recommendation.station().unwrap_or_else(|| WAVE.to_owned());
        self.state.borrow_mut().tune_seeds = extra_seeds.clone();
        let source = if station == WAVE && extra_seeds.is_empty() {
            Source::Wave
        } else {
            Source::Seed { station, header: "Моя волна".into(), title: recommendation.name }
        };
        self.player.send(Cmd::Vibe { source, extra_seeds });
        self.start();
    }

    pub(super) fn restore_familiar_wave(self: &Rc<Self>) {
        let (source, extra_seeds) = self.state.borrow_mut().wave_before_shake.take().unwrap_or_default();

        let cache_key: Vec<_> =
            source.station().into_iter().map(str::to_owned).chain(extra_seeds.iter().cloned()).collect();
        {
            let mut state = self.state.borrow_mut();
            state.vibes_cache.remove(&cache_key);
            state.tune_seeds = extra_seeds.clone();
        }
        self.player.send(Cmd::Vibe { source, extra_seeds });
        self.start();
    }

    pub(super) fn tune_wave(self: &Rc<Self>, group: i32, option: i32) {
        let (seeds, activity) = {
            let mut state = self.state.borrow_mut();
            let Some(tuning) = state.wave_tune.get_mut(group.max(0) as usize) else {
                return;
            };
            let index = (option.max(0) as usize).min(tuning.group.options.len().saturating_sub(1));
            tuning.selected =
                (!(is_activity(&tuning.group.options[index].seed) && tuning.selected == Some(index))).then_some(index);
            wave_selection(&state.wave_tune)
        };

        self.show_wave_settings();
        self.state.borrow_mut().trailer = None;
        self.state.borrow_mut().tune_seeds = seeds.clone();
        match activity {
            Some(activity) => self.player.send(Cmd::Vibe {
                source: Source::Seed {
                    station: activity.seed, header: "Моя волна".into(), title: activity.name
                },
                extra_seeds: seeds,
            }),
            None => self.player.send(Cmd::TuneWave(seeds)),
        }
        self.start();
    }
}

fn wave_selection(groups: &[TuningGroup]) -> (Vec<String>, Option<api::WaveSettingOption>) {
    let mut seeds = Vec::new();
    let mut activity = None;
    for option in groups.iter().filter_map(|g| g.group.options.get(g.selected?)) {
        if is_activity(&option.seed) {
            activity = Some(option.clone());
        } else if !option.any && !option.seed.is_empty() {
            seeds.push(option.seed.clone());
        }
    }
    (seeds, activity)
}

fn setting_caption(groups: &[TuningGroup], seeds: &[String], activity: Option<&str>) -> Option<String> {
    let mut names: Vec<_> = activity.into_iter().collect();
    let mut configured = activity.is_some();
    for group in groups {
        let options = &group.group.options;
        if let Some(option) = options.iter().find(|o| !o.any && !is_activity(&o.seed) && seeds.contains(&o.seed)) {
            names.push(&option.name);
            configured = true;
        } else if let Some(default) = options.iter().find(|o| o.any) {
            names.push(&default.name);
        }
    }
    configured.then(|| names.join(" • "))
}

#[test]
fn tuning_icons_decode() {
    for name in [
        "Танцую",
        "Просыпаюсь",
        "В дороге",
        "Работаю",
        "Тренируюсь",
        "Отдыхаю",
        "Засыпаю",
        "Бодрое",
        "Весёлое",
        "Спокойное",
        "Грустное",
    ] {
        assert_eq!(tuning_icon(name).unwrap().size().width, 24, "{name}");
    }
}

#[test]
fn wave_combines_activity_and_filters_in_group_order() {
    let group = |name: &str, seed: &str, any| TuningGroup {
        group: api::WaveSettingGroup {
            name: String::new(),
            options: vec![api::WaveSettingOption { name: name.into(), seed: seed.into(), image: None, any }],
        },
        selected: Some(0),
        images: Vec::new(),
    };
    let groups = [
        group("Работаю", "activity:work", false),
        group("Популярное", "popular", false),
        group("Бодрое", "energetic", false),
        group("Любой язык", "any-language", true),
    ];
    let active = ["any-language".into(), "energetic".into(), "popular".into()];
    let (seeds, activity) = wave_selection(&groups);
    assert_eq!(seeds, ["popular", "energetic"]);
    assert_eq!(activity.unwrap().seed, "activity:work");
    assert_eq!(
        setting_caption(&groups, &active, Some("Работаю")).as_deref(),
        Some("Работаю • Популярное • Бодрое • Любой язык")
    );
    assert_eq!(setting_caption(&groups, &["any-language".into()], None), None);
}
