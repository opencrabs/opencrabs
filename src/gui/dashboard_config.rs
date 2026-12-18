//! What the window re-derives when `config.toml` changes (#3040).
//!
//! The window read its config once, when it opened, so a save never reached the
//! view: not a hand edit, and not the agent writing config on its own.
//! `config_reload` runs the watcher and hands each pass over here. The pass is
//! the terminal's own `config_watcher::reload_once`, which has already loaded
//! the files, kept the last-good snapshot honest and published the new values
//! to `Config::current()`. So this file refreshes only what the window cached
//! at boot, and everything that reads `Config::current()` per frame is already
//! up to date before it runs.
//!
//! Part of the dashboard split (#2822).

use super::*;

/// Everything an audible preview needs, captured before the worker starts so a
/// later focus change cannot make it speak a different voice.
enum VoicePreview {
    Piper {
        voice_id: String,
        label: String,
    },
    Kokoro {
        voice_id: String,
        label: String,
    },
    OpenAi {
        api_key: String,
        voice: String,
        model: String,
        label: String,
    },
    Voicebox {
        base_url: String,
        profile_id: String,
        engine: String,
        label: String,
    },
}

impl VoicePreview {
    fn label(&self) -> &str {
        match self {
            Self::Piper { label, .. }
            | Self::Kokoro { label, .. }
            | Self::OpenAi { label, .. }
            | Self::Voicebox { label, .. } => label,
        }
    }

    async fn play(self) -> Result<(), String> {
        let result = match self {
            Self::Piper { voice_id, .. } => {
                opencrabs::channels::voice::local_tts::preview_voice(&voice_id).await
            }
            Self::Kokoro { voice_id, .. } => {
                opencrabs::channels::voice::kokoro_tts::preview_voice(&voice_id).await
            }
            Self::OpenAi {
                api_key,
                voice,
                model,
                ..
            } => {
                opencrabs::channels::voice::openai_tts::preview_voice(
                    &api_key,
                    &voice,
                    &model,
                    "https://api.openai.com",
                )
                .await
            }
            Self::Voicebox {
                base_url,
                profile_id,
                engine,
                ..
            } => {
                opencrabs::channels::voice::voicebox_tts::preview_voice(
                    &base_url,
                    &profile_id,
                    &engine,
                )
                .await
            }
        };
        result.map_err(|error| format!("{error:#}"))
    }
}

impl Dashboard {
    /// Drain every reload the watcher thread has queued.
    ///
    /// One `try_recv` per poll tick when nothing happened, which is the common
    /// case: a save is the only thing that ever puts a value here.
    pub(crate) fn drain_config_reloads(&mut self, cx: &mut Context<Self>) {
        let mut queued = Vec::new();
        while let Ok(reload) = self.config_reload.try_recv() {
            queued.push(reload);
        }
        for reload in queued {
            self.apply_config_reload(reload, cx);
        }
    }

    /// Fold one reload into the window.
    fn apply_config_reload(&mut self, reload: config_reload::Reload, cx: &mut Context<Self>) {
        let (config, notice) = match reload {
            config_reload::Reload::Applied(config) => (Some(config), None),
            config_reload::Reload::Rejected { config, notice } => (config, Some(notice)),
        };
        // A rejected write still carries the config the process is running
        // (recovered last-known-good), and that is what the window must show.
        if let Some(config) = config {
            self.refresh_from_config(&config, cx);
        }
        if let Some(notice) = notice {
            logging::warn(&format!("config reload: {notice}"));
            // When the surface is serving, its own watcher already says this
            // line in the conversation. Two watchers on one file must not make
            // the reader hear it twice, so the window speaks only for itself,
            // which is the case where no surface booted and nothing else can.
            if !agent_bridge::surface_serving() {
                self.turn.live.notices.push(notice);
            }
            cx.notify();
        }
    }

    /// Rebuild the values the window keeps instead of reading the disk per
    /// frame. Everything else on the window already reads `Config::current()`,
    /// which the reload swapped in place.
    fn refresh_from_config(&mut self, config: &Config, cx: &mut Context<Self>) {
        // #3318: the rail's mount was decided once, when the window opened, so
        // the settings toggle sat there until the next launch. Turning it on
        // mounts it now; turning it off drops it and its probe.
        if config.gui.instance_rail != self.instance_rail {
            if config.gui.instance_rail {
                self.enable_instance_rail(cx);
            } else {
                self.disable_instance_rail(cx);
            }
        }
        let names: Vec<String> = configured_channels_from(config)
            .iter()
            .map(|channel| channel.name().to_string())
            .collect();
        if names != self.chip_channel_names {
            logging::info(&format!(
                "config reload: {} configured channel(s)",
                names.len()
            ));
            self.chip_channel_names = names;
            // The chip's line is worked out off the UI thread, so ask it to
            // run now rather than leave the previous answer up for up to five
            // seconds (#2452).
            self.refresh_channel_chip(cx);
        }
        // Seeker reads the live channels when it opens. While it is open it has
        // to be told, or its hint keeps saying "not set up" for a channel that
        // was just configured (#2462).
        if self.finder.is_some() {
            self.finder_channels = configured_channels_from(config);
        }
        // A hand edit or an agent write while the modal is open: re-read the
        // rows. The cursor, the open section and any credential being typed are
        // left alone, so a reload never moves the reader's place.
        //
        // #3310: only when the modal is showing THIS machine's config. A
        // paired crab's rows come from that crab, and a local reload would
        // paint this machine's values over the remote ones.
        if self.settings_open && self.settings_crab.is_none() {
            self.settings_values = settings_view::current_values(config);
            self.settings_creds = settings_view::credential_rows(config);
        }
        cx.notify();
    }

    /// Start the Kokoro download for real: the same venv setup plus model
    /// fetch the terminal drives at dialogs.rs:944, with progress landing in
    /// `kokoro_download_progress` so the picked voice card paints a bar.
    pub(crate) fn start_kokoro_download(&mut self, cx: &mut Context<Self>) {
        use opencrabs::channels::voice::kokoro_tts::{
            download_model as kokoro_download, kokoro_ready, kokoro_venv_exists, setup_kokoro_venv,
        };
        if self.kokoro_download_progress.is_some() {
            return; // already running
        }
        self.kokoro_download_confirm = false;
        let voice_for_preview = self
            .onboard
            .as_ref()
            .map(|ob| ob.wizard.tts_api_voice.clone())
            .unwrap_or_default();
        if kokoro_ready() {
            if let Some(ob) = self.onboard.as_mut() {
                ob.wizard.tts_voice_downloaded = true;
            }
            self.preview_kokoro_voice(&voice_for_preview, cx);
            cx.notify();
            return;
        }
        let model_already_downloaded =
            opencrabs::channels::voice::kokoro_tts::kokoro_model_exists();
        self.kokoro_download_progress = Some(0.0);
        cx.notify();
        tracing::info!(
            "kokoro download: starting (venv_exists={}, model_exists={}, ready={})",
            kokoro_venv_exists(),
            model_already_downloaded,
            kokoro_ready()
        );
        cx.spawn(async move |this, cx| {
            tracing::info!("kokoro download: gpui task entered, tokio reactor ok={}",
                tokio::runtime::Handle::try_current().is_ok());
            // Everything that touches tokio::process or tokio timers runs on a
            // worker lane, which owns a current-thread runtime with the I/O
            // driver enabled. Awaiting `setup_kokoro_venv` inline in this gpui
            // task ran it on gpui's executor, which has no reactor, and
            // tokio::process panicked the moment it opened the child's stdout
            // pipe (macOS abort, 2026-11-29).
            //
            // Not the surface runtime: get_or_init on that one races the
            // bootstrap thread, and losing that race would drop the runtime
            // the agent service boots on. The lane owns its own runtime, so
            // there is nothing to collide with.
            let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<
                opencrabs::channels::voice::local_tts::DownloadProgress,
            >();
            let (result_tx, mut result_rx) =
                tokio::sync::mpsc::unbounded_channel::<Result<(), String>>();
            let worker_tx = result_tx.clone();
            let spawned = agent_bridge::spawn_worker("gui-kokoro-download", move |runtime| {
                let outcome = runtime.block_on(async move {
                    // Always call setup: it is idempotent, and a venv left
                    // behind by a crashed run has no kokoro_onnx in it. The
                    // old existence-only guard saw the directory, skipped the
                    // install, and the preview died with ModuleNotFoundError
                    // (#3261).
                    let (setup_tx, mut setup_rx) = tokio::sync::mpsc::unbounded_channel::<
                        opencrabs::channels::voice::local_tts::SetupProgress,
                    >();
                    // The setup stages are worth a line each: the venv
                    // build is the slow part of the first click.
                    tokio::spawn(async move {
                        while let Some(p) = setup_rx.recv().await {
                            tracing::info!("Kokoro setup: {}", p.stage);
                            if let Some(error) = p.error {
                                tracing::error!("Kokoro setup error: {error}");
                            }
                        }
                    });
                    setup_kokoro_venv(setup_tx).await.map_err(|e| e.to_string())?;
                    if model_already_downloaded {
                        let _ = progress_tx
                            .send(opencrabs::channels::voice::local_tts::DownloadProgress {
                                downloaded: 0,
                                total: None,
                                done: true,
                                error: None,
                            });
                        Ok(())
                    } else {
                        kokoro_download(progress_tx).await.map_err(|e| e.to_string())
                    }
                });
                let _ = worker_tx.send(outcome);
            });
            if let Err(e) = spawned {
                let _ = result_tx.send(Err(e));
            }
            // The lane holds the only other sender. Dropping it here means a
            // worker that dies mid-download closes the channel instead of
            // leaving this task waiting on a result that never comes.
            drop(result_tx);
            tracing::info!("kokoro download: draining progress channel");
            while let Some(p) = progress_rx.recv().await {
                tracing::debug!(downloaded = p.downloaded, total = ?p.total, "kokoro download: tick");
                let frac = match p.total {
                    Some(t) if t > 0 => p.downloaded as f32 / t as f32,
                    _ => 0.0,
                };
                let _ = this.update(cx, |this, cx| {
                    if p.done {
                        this.kokoro_download_progress = None;
                    } else if this.kokoro_download_progress.is_some() {
                        this.kokoro_download_progress = Some(frac.clamp(0.0, 1.0) as f64);
                    }
                    cx.notify();
                });
            }
            let result = match result_rx.recv().await {
                Some(outcome) => outcome,
                None => Err("the download worker dropped its result".to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        tracing::info!("kokoro download: finished ok");
                        this.kokoro_download_progress = None;
                        let downloaded =
                            opencrabs::channels::voice::kokoro_tts::kokoro_ready();
                        if let Some(ob) = this.onboard.as_mut() {
                            ob.wizard.tts_voice_downloaded = downloaded;
                            ob.wizard.tts_voice_download_progress = None;
                            if !downloaded {
                                let error = "kokoro download finished, but the model or runtime is still missing; fetch it again".to_string();
                                ob.wizard.tts_voice_download_error = Some(error.clone());
                                ob.voice_feedback_error(error.clone());
                                this.turn.live.notices.push(error);
                            }
                        }
                        if downloaded {
                            this.preview_kokoro_voice(&voice_for_preview, cx);
                        }
                    }
                    Err(e) => {
                        tracing::error!("kokoro download: failed: {e}");
                        this.kokoro_download_progress = None;
                        logging::error(&format!("kokoro download: {e}"));
                        let clean = opencrabs::channels::voice::format_tts_setup_error(&e);
                        this.turn.live.notices.push(format!("Kokoro setup failed: {clean}"));
                        if let Some(ob) = this.onboard.as_mut() {
                            ob.wizard.tts_voice_download_progress = None;
                            ob.voice_feedback_error(format!("Kokoro setup failed: {clean}"));
                            ob.wizard.tts_voice_download_error = Some(clean);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Start the Whisper STT model download for the picked preset. The same
    /// worker-lane shape `start_kokoro_download` uses: progress lands in
    /// `stt_model_download_progress` so the picked row paints a bar, and a
    /// failure lands in `stt_model_download_error` so the step says why
    /// instead of going silent. A complete cache also skips the first-use
    /// download and model load that transcription would otherwise pay for.
    #[cfg(feature = "local-stt")]
    pub(crate) fn start_stt_download(&mut self, cx: &mut Context<Self>) {
        use opencrabs::channels::voice::local_whisper::{
            LOCAL_MODEL_PRESETS, download_model as whisper_download,
        };
        let Some(ob) = self.onboard.as_mut() else {
            return;
        };
        if ob.wizard.stt_model_download_progress.is_some() {
            return; // already running
        }
        self.stt_download_confirm = false;
        let idx = ob.wizard.selected_local_stt_model;
        if idx >= LOCAL_MODEL_PRESETS.len() {
            return;
        }
        ob.wizard.stt_model_download_progress = Some(0.0);
        ob.wizard.stt_model_download_error = None;
        cx.notify();
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<
            opencrabs::channels::voice::local_whisper::DownloadProgress,
        >();
        let (result_tx, mut result_rx) =
            tokio::sync::mpsc::unbounded_channel::<Result<(), String>>();
        let worker_tx = result_tx.clone();
        let spawned = agent_bridge::spawn_worker("gui-whisper-download", move |runtime| {
            let outcome = runtime.block_on(async move {
                whisper_download(&LOCAL_MODEL_PRESETS[idx], progress_tx)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            });
            let _ = worker_tx.send(outcome);
        });
        if let Err(e) = spawned {
            let _ = result_tx.send(Err(e));
        }
        // The lane holds the only other sender. Dropping it here means a
        // worker that dies mid-download closes the channel instead of leaving
        // this task waiting on a result that never comes.
        drop(result_tx);
        let label = LOCAL_MODEL_PRESETS[idx].label;
        cx.spawn(async move |this, cx| {
            while let Some(p) = progress_rx.recv().await {
                let frac = match p.total {
                    Some(t) if t > 0 => p.downloaded as f32 / t as f32,
                    _ => 0.0,
                };
                let _ = this.update(cx, |this, cx| {
                    if p.done {
                        if let Some(ob) = this.onboard.as_mut() {
                            ob.wizard.stt_model_download_progress = None;
                        }
                    } else if let Some(ob) = this.onboard.as_mut() {
                        ob.wizard.stt_model_download_progress = Some(frac.clamp(0.0, 1.0) as f64);
                    }
                    cx.notify();
                });
            }
            let result = result_rx
                .recv()
                .await
                .unwrap_or_else(|| Err("the download worker dropped its result".to_string()));
            let _ = this.update(cx, |this, cx| {
                if let Some(ob) = this.onboard.as_mut() {
                    ob.wizard.stt_model_download_progress = None;
                    match result {
                        Ok(()) => {
                            let downloaded = opencrabs::channels::voice::local_whisper::is_model_downloaded(
                                &opencrabs::channels::voice::local_whisper::LOCAL_MODEL_PRESETS[idx],
                            );
                            ob.wizard.stt_model_downloaded = downloaded;
                            if downloaded {
                                ob.wizard.stt_model_download_error = None;
                                this.turn
                                    .live
                                    .notices
                                    .push(format!("whisper model ready: {label}"));
                            } else {
                                let message = format!(
                                    "whisper download finished, but {label} still has missing or empty model files; fetch it again"
                                );
                                ob.wizard.stt_model_download_error = Some(message.clone());
                                this.turn.live.notices.push(message);
                            }
                        }
                        Err(e) => {
                            tracing::error!("whisper download: failed: {e}");
                            logging::error(&format!("whisper download: {e}"));
                            this.turn
                                .live
                                .notices
                                .push(format!("whisper download: {e}"));
                            ob.wizard.stt_model_download_error = Some(e);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Start the Piper voice download for the picked voice, or the Kokoro
    /// venv plus shared model when the picked voice is a Kokoro one. The same
    /// worker-lane shape `start_kokoro_download` uses, so the tokio::process
    /// paths never run on gpui's executor (macOS abort, 2026-11-29).
    #[cfg(feature = "local-tts")]
    pub(crate) fn start_piper_download(&mut self, cx: &mut Context<Self>) {
        use opencrabs::channels::voice::local_tts::{
            PIPER_VOICES, delete_other_voices, download_voice as piper_download, piper_venv_exists,
            setup_piper_venv,
        };
        let Some(ob) = self.onboard.as_mut() else {
            return;
        };
        if ob.wizard.tts_voice_download_progress.is_some() {
            return; // already running
        }
        self.piper_download_confirm = false;
        let idx = ob.wizard.selected_tts_voice;
        // Kokoro voices sit past the Piper list and own their download
        // (`start_kokoro_download`); this handles the Piper half.
        if idx >= PIPER_VOICES.len() {
            return;
        }
        let voice_id = PIPER_VOICES[idx].id.to_string();
        // One voice at a time on disk, the same rule the terminal applies.
        delete_other_voices(&voice_id);
        ob.wizard.tts_voice_downloaded = false;
        ob.wizard.tts_voice_download_progress = Some(0.0);
        ob.wizard.tts_voice_download_error = None;
        cx.notify();
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<
            opencrabs::channels::voice::local_tts::DownloadProgress,
        >();
        let (result_tx, mut result_rx) =
            tokio::sync::mpsc::unbounded_channel::<Result<(), String>>();
        let worker_tx = result_tx.clone();
        let voice_for_worker = voice_id.clone();
        let spawned = agent_bridge::spawn_worker("gui-piper-download", move |runtime| {
            let outcome = runtime.block_on(async move {
                if !piper_venv_exists() {
                    let (setup_tx, mut setup_rx) = tokio::sync::mpsc::unbounded_channel::<
                        opencrabs::channels::voice::local_tts::SetupProgress,
                    >();
                    // The setup stages are worth a line each: the venv build
                    // is the slow part of the first click.
                    tokio::spawn(async move {
                        while let Some(p) = setup_rx.recv().await {
                            tracing::info!("Piper setup: {}", p.stage);
                            if let Some(error) = p.error {
                                tracing::error!("Piper setup error: {error}");
                            }
                        }
                    });
                    setup_piper_venv(setup_tx)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                piper_download(&voice_for_worker, progress_tx)
                    .await
                    .map_err(|e| e.to_string())
            });
            let _ = worker_tx.send(outcome);
        });
        if let Err(e) = spawned {
            let _ = result_tx.send(Err(e));
        }
        // The lane holds the only other sender; dropping ours closes the
        // channel when a worker dies mid-download.
        drop(result_tx);
        let voice_for_result = voice_id;
        cx.spawn(async move |this, cx| {
            while let Some(p) = progress_rx.recv().await {
                let frac = match p.total {
                    Some(t) if t > 0 => p.downloaded as f32 / t as f32,
                    _ => 0.0,
                };
                let _ = this.update(cx, |this, cx| {
                    if p.done {
                        if let Some(ob) = this.onboard.as_mut() {
                            ob.wizard.tts_voice_download_progress = None;
                        }
                    } else if let Some(ob) = this.onboard.as_mut() {
                        ob.wizard.tts_voice_download_progress = Some(frac.clamp(0.0, 1.0) as f64);
                    }
                    cx.notify();
                });
            }
            let result = result_rx
                .recv()
                .await
                .unwrap_or_else(|| Err("the download worker dropped its result".to_string()));
            let _ = this.update(cx, |this, cx| {
                let mut downloaded = false;
                if let Some(ob) = this.onboard.as_mut() {
                    ob.wizard.tts_voice_download_progress = None;
                    match result {
                        Ok(()) => {
                            downloaded =
                                opencrabs::channels::voice::local_tts::piper_voice_exists(
                                    &voice_for_result,
                                );
                            ob.wizard.tts_voice_downloaded = downloaded;
                            if !downloaded {
                                let error = format!(
                                    "piper download finished, but {voice_for_result} is still missing voice files; fetch it again"
                                );
                                ob.wizard.tts_voice_download_error = Some(error.clone());
                                ob.voice_feedback_error(error.clone());
                                this.turn.live.notices.push(error);
                            }
                        }
                        Err(e) => {
                            tracing::error!("piper download: failed: {e}");
                            logging::error(&format!("piper download: {e}"));
                            let clean = opencrabs::channels::voice::format_tts_setup_error(&e);
                            this.turn.live.notices.push(format!("Piper setup failed: {clean}"));
                            ob.voice_feedback_error(format!("Piper setup failed: {clean}"));
                            ob.wizard.tts_voice_download_error = Some(clean);
                        }
                    }
                }
                if downloaded {
                    let label = opencrabs::channels::voice::local_tts::PIPER_VOICES
                        .iter()
                        .find(|voice| voice.id == voice_for_result)
                        .map(|voice| format!("piper · {}", voice.label))
                        .unwrap_or_else(|| format!("piper · {voice_for_result}"));
                    this.start_voice_preview(
                        VoicePreview::Piper {
                            voice_id: voice_for_result.clone(),
                            label,
                        },
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Resolve the preview's key without logging it. A newly typed key wins;
    /// otherwise the saved TTS key and then the ordinary OpenAI key apply.
    fn openai_voice_preview(ob: &onboard::Onboard) -> Result<VoicePreview, String> {
        let config = Config::load()
            .map_err(|error| format!("could not load OpenAI voice settings: {error}"))?;
        let api_key = opencrabs::config::stored_key::real_key(&ob.wizard.tts_api_key_input)
            .map(str::to_string)
            .or_else(|| {
                config
                    .providers
                    .tts
                    .as_ref()
                    .and_then(|tts| tts.openai.as_ref())
                    .and_then(|openai| openai.api_key.clone())
            })
            .or_else(|| {
                config
                    .providers
                    .openai
                    .as_ref()
                    .and_then(|openai| openai.api_key.clone())
            })
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| {
                "OpenAI voice preview needs an API key; enter one or save an OpenAI chat key"
                    .to_string()
            })?;
        let voice = ob.wizard.tts_api_voice.clone();
        let model = config.voice_config().tts_model;
        Ok(VoicePreview::OpenAi {
            api_key,
            label: format!("openai · {voice}"),
            voice,
            model,
        })
    }

    /// One completion path for every engine: working while synthesis and
    /// playback run, ready only after the player exits successfully, and the
    /// full error when any stage fails.
    fn start_voice_preview(&mut self, preview: VoicePreview, cx: &mut Context<Self>) {
        if let Some(running) = self.voice_preview_pending.as_deref() {
            if let Some(ob) = self.onboard.as_mut() {
                ob.voice_feedback_pending(format!(
                    "{running} preview is still playing; wait for its result before starting another"
                ));
            }
            cx.notify();
            return;
        }
        let label = preview.label().to_string();
        let is_voicebox = matches!(&preview, VoicePreview::Voicebox { .. });
        if let Some(ob) = self.onboard.as_mut() {
            ob.begin_voice_preview(&label);
        }
        self.voice_preview_pending = Some(label.clone());
        self.turn
            .live
            .notices
            .push(format!("{label}: preparing audible preview"));
        cx.notify();

        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let spawned = agent_bridge::spawn_worker("gui-voice-preview", move |runtime| {
            let result = runtime.block_on(preview.play());
            let _ = result_tx.send(result);
        });
        if let Err(error) = spawned {
            self.voice_preview_pending = None;
            if let Some(ob) = self.onboard.as_mut() {
                if is_voicebox {
                    ob.finish_voicebox_tts_preview(&label, Err(error.clone()));
                } else {
                    ob.finish_voice_preview(&label, Err(error.clone()));
                }
            }
            self.turn
                .live
                .notices
                .push(format!("{label} preview failed: {error}"));
            cx.notify();
            return;
        }

        cx.spawn(async move |this, cx| {
            let result = result_rx
                .await
                .unwrap_or_else(|_| Err("the voice preview worker dropped its result".to_string()));
            let _ = this.update(cx, |this, cx| {
                this.voice_preview_pending = None;
                if let Some(ob) = this.onboard.as_mut() {
                    if is_voicebox {
                        ob.finish_voicebox_tts_preview(&label, result.clone());
                    } else {
                        ob.finish_voice_preview(&label, result.clone());
                    }
                }
                match result {
                    Ok(()) => {
                        this.turn
                            .live
                            .notices
                            .push(format!("{label} preview played"));
                    }
                    Err(error) => {
                        tracing::error!("{label} preview failed: {error}");
                        logging::error(&format!("{label} preview failed: {error}"));
                        this.turn
                            .live
                            .notices
                            .push(format!("{label} preview failed: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_voicebox_tts_preview(&mut self, cx: &mut Context<Self>) {
        let Some(ob) = self.onboard.as_ref() else {
            return;
        };
        let base_url = ob.wizard.tts_voicebox_base_url.trim().to_string();
        let profile_id = ob.wizard.tts_voicebox_profile_id.trim().to_string();
        let engine = ob.wizard.tts_voicebox_engine.trim().to_string();
        let label = format!("voicebox · {profile_id} ({engine})");
        self.start_voice_preview(
            VoicePreview::Voicebox {
                base_url,
                profile_id,
                engine,
                label,
            },
            cx,
        );
    }

    fn start_voicebox_stt_probe(&mut self, cx: &mut Context<Self>) {
        if self.voicebox_stt_probe_pending {
            return;
        }
        let Some(ob) = self.onboard.as_ref() else {
            return;
        };
        let base_url = ob.wizard.stt_voicebox_base_url.trim().to_string();
        if let Some(ob) = self.onboard.as_mut() {
            ob.begin_voicebox_stt_probe(&base_url);
        }
        self.voicebox_stt_probe_pending = true;
        self.turn
            .live
            .notices
            .push(format!("Voicebox STT: checking {base_url}"));
        cx.notify();

        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let spawned = agent_bridge::spawn_worker("gui-voicebox-stt-probe", move |runtime| {
            let result = runtime.block_on(async {
                opencrabs::channels::voice::voicebox_stt::probe_readiness(&base_url)
                    .await
                    .map(|_| ())
                    .map_err(|error| format!("{error:#}"))
            });
            let _ = result_tx.send(result);
        });
        if let Err(error) = spawned {
            self.voicebox_stt_probe_pending = false;
            if let Some(ob) = self.onboard.as_mut() {
                ob.finish_voicebox_stt_probe(Err(error.clone()));
            }
            self.turn
                .live
                .notices
                .push(format!("Voicebox STT check failed: {error}"));
            cx.notify();
            return;
        }

        cx.spawn(async move |this, cx| {
            let result = result_rx
                .await
                .unwrap_or_else(|_| Err("the Voicebox STT probe dropped its result".to_string()));
            let _ =
                this.update(cx, |this, cx| {
                    this.voicebox_stt_probe_pending = false;
                    if let Some(ob) = this.onboard.as_mut() {
                        ob.finish_voicebox_stt_probe(result.clone());
                    }
                    match result {
                        Ok(()) => this.turn.live.notices.push(
                            "Voicebox STT service and transcription model are ready".to_string(),
                        ),
                        Err(error) => {
                            tracing::error!("Voicebox STT check failed: {error}");
                            logging::error(&format!("Voicebox STT check failed: {error}"));
                            this.turn
                                .live
                                .notices
                                .push(format!("Voicebox STT check failed: {error}"));
                        }
                    }
                    cx.notify();
                });
        })
        .detach();
    }

    /// Keyboard and mouse requests use the same drain, so neither can leave a
    /// selection queued with no worker and no explanation.
    pub(super) fn drain_voice_action_requests(&mut self, cx: &mut Context<Self>) {
        let Some(ob) = self.onboard.as_mut() else {
            return;
        };
        let stt = ob.take_voicebox_stt_probe_request();
        let tts = ob.take_voicebox_tts_preview_request();
        if stt {
            self.start_voicebox_stt_probe(cx);
        }
        if tts {
            self.start_voicebox_tts_preview(cx);
        }
    }

    /// Apply the voice pick the dialog is naming, then follow it: a voice that
    /// is not on this machine yet asks to be fetched, and a ready voice plays
    /// through the same worker path for every engine (#3262, #3357).
    pub(crate) fn confirm_onboard_voice_pick(&mut self, cx: &mut Context<Self>) {
        let applied = self.onboard.as_mut().and_then(|ob| ob.confirm_voice_pick());
        let Some(pick) = applied else {
            return;
        };
        let downloaded = self
            .onboard
            .as_ref()
            .map(|ob| ob.wizard.tts_voice_downloaded)
            .unwrap_or(false);
        let stt_downloaded = self
            .onboard
            .as_ref()
            .is_some_and(|ob| ob.wizard.stt_model_downloaded);
        match pick {
            onboard::VoicePick::SttModel(_) if !stt_downloaded => {
                self.stt_download_confirm = true;
            }
            onboard::VoicePick::KokoroVoice(id) if downloaded => {
                self.preview_kokoro_voice(&id, cx);
            }
            onboard::VoicePick::KokoroVoice(id) => {
                if let Some(ob) = self.onboard.as_mut() {
                    ob.voice_feedback_pending(format!(
                        "kokoro · {id} selected; download required before preview"
                    ));
                }
                self.kokoro_download_confirm = true;
            }
            onboard::VoicePick::PiperVoice(id) if downloaded => {
                let label = opencrabs::channels::voice::local_tts::PIPER_VOICES
                    .iter()
                    .find(|voice| voice.id == id)
                    .map(|voice| format!("piper · {}", voice.label))
                    .unwrap_or_else(|| format!("piper · {id}"));
                self.start_voice_preview(
                    VoicePreview::Piper {
                        voice_id: id,
                        label,
                    },
                    cx,
                );
            }
            onboard::VoicePick::PiperVoice(id) => {
                if let Some(ob) = self.onboard.as_mut() {
                    ob.voice_feedback_pending(format!(
                        "piper · {id} selected; download required before preview"
                    ));
                }
                self.piper_download_confirm = true;
            }
            onboard::VoicePick::TtsVoice(_) => {
                let request = self.onboard.as_ref().map(Self::openai_voice_preview);
                match request {
                    Some(Ok(preview)) => self.start_voice_preview(preview, cx),
                    Some(Err(error)) => {
                        if let Some(ob) = self.onboard.as_mut() {
                            ob.finish_voice_preview("openai", Err(error.clone()));
                        }
                        logging::error(&format!("openai preview failed: {error}"));
                        self.turn
                            .live
                            .notices
                            .push(format!("openai preview failed: {error}"));
                    }
                    None => {}
                }
            }
            _ => {}
        }
        self.refocus_screen();
        cx.notify();
    }

    /// An audible preview of the picked Kokoro voice, after the model exists.
    pub(crate) fn preview_kokoro_voice(&mut self, voice_id: &str, cx: &mut Context<Self>) {
        let label = opencrabs::channels::voice::kokoro_tts::KOKORO_VOICES
            .iter()
            .find(|voice| voice.id == voice_id)
            .map(|voice| format!("kokoro · {}", voice.label))
            .unwrap_or_else(|| format!("kokoro · {voice_id}"));
        if !opencrabs::channels::voice::kokoro_tts::kokoro_ready() {
            let error = "Kokoro is not downloaded; fetch it before previewing".to_string();
            if let Some(ob) = self.onboard.as_mut() {
                ob.finish_voice_preview(&label, Err(error.clone()));
            }
            self.turn
                .live
                .notices
                .push(format!("{label} preview failed: {error}"));
            cx.notify();
            return;
        }
        self.start_voice_preview(
            VoicePreview::Kokoro {
                voice_id: voice_id.to_string(),
                label,
            },
            cx,
        );
    }
}
