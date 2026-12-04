use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, ModelRc, VecModel};

use crate::api::{self, WheelItem, WAVE};
use crate::config::log;
use crate::player::{Cmd, Source};

use super::{with_ctx, App, Ctx, WaveOption, WaveSettingGroup, WheelEntry};

const RECOMMENDATION_TTL: Duration = Duration::from_secs(300);
const MAX_CACHED_WHEELS: usize = 12;

pub(super) struct TuningGroup {
    group: api::WaveSettingGroup,
    selected: Option<usize>,
    images: Vec<Image>,
}

pub(super) fn is_activity(seed: &str) -> bool {
    seed.starts_with("activity:")
}

impl Ctx {
    /// Панель настроек «Моей волны»: варианты приходят с сервера, выбранные — из последней волны
    /// в любом клиенте.
    pub(super) fn open_wave_settings(self: &Rc<Self>) {
        let (net, request_id, saved_seeds) = {
            let mut state = self.st.borrow_mut();
            let Some(net) = state.net.clone() else {
                return;
            };
            state.wave_settings_request = state.wave_settings_request.wrapping_add(1);
            (net, state.wave_settings_request, state.tune_seeds.clone())
        };
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_wave_settings_open(true);
        app.set_lite_wave_loading(true);
        app.set_lite_wave_error(false);
        let activity = self
            .player
            .state()
            .source
            .station()
            .filter(|seed| is_activity(seed))
            .map(str::to_owned);
        thread::spawn(move || {
            let groups = net.api.wave_setting_groups();
            let mut selected_seeds = if saved_seeds.is_empty() {
                net.api.wave_settings()
            } else {
                saved_seeds
            };
            selected_seeds.extend(activity);

            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|cx| {
                    if cx.st.borrow().wave_settings_request != request_id {
                        return;
                    }
                    let ui = cx.ui();
                    let app = ui.global::<App>();
                    app.set_lite_wave_loading(false);
                    match groups {
                        Ok(groups) => cx.set_wave_settings(groups, &selected_seeds),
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
            let mut state = self.st.borrow_mut();
            state.trailer = None;
            state.tune_seeds.clear();
            for tuning in &mut state.wave_tune {
                tuning.selected = tuning.group.options.iter().position(|option| option.any);
            }
        }
        self.show_wave_settings();
        self.player.send(Cmd::TuneWave(Vec::new()));
        self.start();
    }

    fn set_wave_settings(
        self: &Rc<Self>,
        groups: Vec<api::WaveSettingGroup>,
        selected_seeds: &[String],
    ) {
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
            for (option_index, option) in options.iter().enumerate() {
                if let Some(url) = &option.image {
                    image_urls.push((group_index, option_index, url.clone()));
                }
            }
            let images = vec![Image::default(); options.len()];
            tuning_groups.push(TuningGroup {
                group,
                selected,
                images,
            });
        }

        self.st.borrow_mut().wave_tune = tuning_groups;
        self.show_wave_settings();
        for (group_index, option_index, url) in image_urls {
            self.images.get(&url, 48, move |image| {
                with_ctx(|cx| {
                    let mut state = cx.st.borrow_mut();
                    if let Some(slot) = state
                        .wave_tune
                        .get_mut(group_index)
                        .and_then(|group| group.images.get_mut(option_index))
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
            .st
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
        ui.global::<App>()
            .set_wave_settings(ModelRc::new(VecModel::from(groups)));
    }

    pub(super) fn set_wheel(self: &Rc<Self>, items: Vec<WheelItem>) {
        if self.st.borrow().wheel == items {
            return;
        }
        let model = Rc::new(VecModel::from(
            items
                .iter()
                .map(|item| WheelEntry {
                    name: item.name.clone().into(),
                    description: item.description.clone().into(),
                    cover: Image::default(),
                    round: item.round,
                    control_accent: item.control_accent,
                })
                .collect::<Vec<_>>(),
        ));
        self.ui()
            .global::<App>()
            .set_wheel(ModelRc::from(model.clone()));
        for (index, item) in items.iter().enumerate() {
            self.load_cover(&model, index, item.cover.as_deref(), 80.0, |row, image| {
                row.cover = image
            });
        }
        self.st.borrow_mut().wheel = items;
    }

    pub(super) fn load_vibes(self: &Rc<Self>) {
        let source = self.player.state().source;
        let (net, request_id, seeds, cached) = {
            let mut state = self.st.borrow_mut();
            let Some(net) = state.net.clone() else {
                return;
            };
            let mut seeds = Vec::new();
            if let Some(station) = source.station() {
                seeds.push(station.to_owned());
                seeds.extend(state.tune_seeds.iter().cloned());
            }
            state.vibes_request = state.vibes_request.wrapping_add(1);
            let cached = state.vibes_cache.get(&seeds).cloned();
            (net, state.vibes_request, seeds, cached)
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
        } else {
            self.set_wheel(Vec::new());
        }
        thread::spawn(move || {
            let recommendations = net.api.wheel(&seeds);
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|cx| {
                    if cx.st.borrow().vibes_request != request_id {
                        return;
                    }
                    let ui = cx.ui();
                    let app = ui.global::<App>();
                    app.set_lite_vibes_loading(false);
                    match recommendations {
                        Ok(items) => {
                            let mut state = cx.st.borrow_mut();
                            if state.vibes_cache.len() >= MAX_CACHED_WHEELS {
                                state.vibes_cache.clear();
                            }
                            state
                                .vibes_cache
                                .insert(seeds, (Instant::now(), items.clone()));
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
        let Some(recommendation) = self.st.borrow().wheel.get(index).cloned() else {
            return;
        };
        let name = recommendation.name.to_lowercase();
        if name.contains("назад к привычному") {
            self.restore_familiar_wave();
            return;
        }
        if name.contains("встряхнуть") {
            let mut state = self.st.borrow_mut();
            let previous = self.player.state().source;
            let previous = if previous.station().is_some() {
                previous
            } else {
                Source::Wave
            };
            let settings = state.tune_seeds.clone();
            state.wave_before_shake.get_or_insert((previous, settings));
            self.ui().global::<App>().set_lite_shaken_wave(true);
        } else {
            self.st.borrow_mut().wave_before_shake = None;
            self.ui().global::<App>().set_lite_shaken_wave(false);
        }
        let extra_seeds: Vec<_> = recommendation.seeds.iter().skip(1).cloned().collect();
        let station = recommendation.station().unwrap_or_else(|| WAVE.to_owned());
        self.st.borrow_mut().tune_seeds = extra_seeds.clone();
        let source = if station == WAVE && extra_seeds.is_empty() {
            Source::Wave
        } else {
            Source::Seed {
                station,
                header: "Моя волна".into(),
                title: recommendation.name,
            }
        };
        self.player.send(Cmd::Vibe {
            source,
            extra_seeds,
        });
        self.start();
    }

    pub(super) fn restore_familiar_wave(self: &Rc<Self>) {
        let (source, extra_seeds) = self
            .st
            .borrow_mut()
            .wave_before_shake
            .take()
            .unwrap_or_default();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_lite_shaken_wave(false);

        let cache_key: Vec<_> = source
            .station()
            .into_iter()
            .map(str::to_owned)
            .chain(extra_seeds.iter().cloned())
            .collect();
        {
            let mut state = self.st.borrow_mut();
            state.vibes_cache.remove(&cache_key);
            state.tune_seeds = extra_seeds.clone();
        }
        self.player.send(Cmd::Vibe {
            source,
            extra_seeds,
        });
        self.start();
    }

    pub(super) fn tune_wave(self: &Rc<Self>, group: i32, option: i32) {
        let (seeds, activity) = {
            let mut state = self.st.borrow_mut();
            let Some(tuning) = state.wave_tune.get_mut(group.max(0) as usize) else {
                return;
            };
            let index = (option.max(0) as usize).min(tuning.group.options.len().saturating_sub(1));
            let picked = tuning.group.options[index].clone();

            // Повторный выбор занятия возвращает к настроенной «Моей волне».
            let activity = if is_activity(&picked.seed) {
                tuning.selected = (tuning.selected != Some(index)).then_some(index);
                tuning.selected.map(|_| picked)
            } else {
                tuning.selected = Some(index);
                for tuning in &mut state.wave_tune {
                    if tuning
                        .group
                        .options
                        .iter()
                        .any(|option| is_activity(&option.seed))
                    {
                        tuning.selected = None;
                    }
                }
                None
            };

            let seeds: Vec<_> = state
                .wave_tune
                .iter()
                .filter_map(|tuning| tuning.group.options.get(tuning.selected?))
                .filter(|option| !option.any && !is_activity(&option.seed))
                .map(|option| option.seed.clone())
                .collect();
            (seeds, activity)
        };

        self.show_wave_settings();
        self.st.borrow_mut().trailer = None;
        match activity {
            Some(activity) => self.player.send(Cmd::Wave(Source::Seed {
                station: activity.seed,
                header: "Моя волна".into(),
                title: activity.name,
            })),
            None => {
                self.st.borrow_mut().tune_seeds = seeds.clone();
                self.player.send(Cmd::TuneWave(seeds));
            }
        }
        self.start();
    }
}
