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
use super::agent_bridge::SURFACE_RUNTIME;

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
        if self.settings_open {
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
            download_model as kokoro_download, kokoro_venv_exists, setup_kokoro_venv,
        };
        if self.kokoro_download_progress.is_some() {
            return; // already running
        }
        self.kokoro_download_confirm = false;
        if opencrabs::channels::voice::kokoro_tts::kokoro_model_exists() {
            if let Some(ob) = self.onboard.as_mut() {
                ob.wizard.tts_voice_downloaded = true;
            }
            cx.notify();
            return;
        }
        self.kokoro_download_progress = Some(0.0);
        cx.notify();
        tracing::info!("kokoro download: starting (venv_exists={}, model_exists={})",
            kokoro_venv_exists(), opencrabs::channels::voice::kokoro_tts::kokoro_model_exists());
        cx.spawn(async move |this, cx| {
            tracing::info!("kokoro download: gpui task entered, tokio reactor ok={}",
                tokio::runtime::Handle::try_current().is_ok());
            let result = async {
                if !kokoro_venv_exists() {
                    let (setup_tx, mut setup_rx) =
                        tokio::sync::mpsc::unbounded_channel::<
                            opencrabs::channels::voice::local_tts::SetupProgress,
                        >();
                    tracing::info!("kokoro download: spawning setup forwarder");
                    let rt = SURFACE_RUNTIME.get_or_init(|| {
                        tokio::runtime::Runtime::new().expect("kokoro surface runtime")
                    });
                    let fwd = rt.spawn(async move {
                        while let Some(p) = setup_rx.recv().await {
                            tracing::info!("Kokoro setup: {}", p.stage);
                        }
                    });
                    setup_kokoro_venv(setup_tx).await?;
                    let _ = fwd.await;
                }
                let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<
                    opencrabs::channels::voice::local_tts::DownloadProgress,
                >();
                // The download runs on a tokio worker (its future is Send);
                // the progress pump cannot be one: `this`/`cx` are gpui's
                // non-Send AppCell, so the updates land on the UI thread from
                // this gpui task instead (E0308 follow-up to 0c34f7f50).
                tracing::info!("kokoro download: spawning model download");
                let rt = SURFACE_RUNTIME.get_or_init(|| {
                    tokio::runtime::Runtime::new().expect("kokoro surface runtime")
                });
                let download = rt.spawn(kokoro_download(progress_tx));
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
                download.await.map_err(anyhow::Error::from).and_then(|r| r)
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        tracing::info!("kokoro download: finished ok");
                        this.kokoro_download_progress = None;
                        if let Some(ob) = this.onboard.as_mut() {
                            ob.wizard.tts_voice_downloaded =
                                opencrabs::channels::voice::kokoro_tts::kokoro_model_exists();
                            ob.wizard.tts_voice_download_progress = None;
                        }
                    }
                    Err(e) => {
                        tracing::error!("kokoro download: failed: {e}");
                        this.kokoro_download_progress = None;
                        logging::error(&format!("kokoro download: {e}"));
                        this.turn.live.notices.push(format!("kokoro download: {e}"));
                        if let Some(ob) = this.onboard.as_mut() {
                            ob.wizard.tts_voice_download_progress = None;
                            ob.wizard.tts_voice_download_error = Some(e.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// An audible preview of the picked Kokoro voice, after the model exists.
    /// Renders on a background task; the click never stalls the frame.
    pub(crate) fn preview_kokoro_voice(&mut self, voice_id: &str, cx: &mut Context<Self>) {
        if !opencrabs::channels::voice::kokoro_tts::kokoro_model_exists() {
            return;
        }
        self.kokoro_preview_pending = Some(voice_id.to_string());
        cx.notify();
        tracing::info!("kokoro preview: starting voice={voice_id}");
        let voice_id = voice_id.to_string();
        cx.spawn(async move |this, cx| {
            tracing::info!("kokoro preview: gpui task entered, tokio reactor ok={}",
                tokio::runtime::Handle::try_current().is_ok());
            let result = opencrabs::channels::voice::kokoro_tts::preview_voice(&voice_id).await;
            let _ = this.update(cx, |this, cx| {
                this.kokoro_preview_pending = None;
                if let Err(e) = result {
                    logging::error(&format!("kokoro preview: {e}"));
                    this.turn.live.notices.push(format!("kokoro preview: {e}"));
                }
                cx.notify();
            });
        })
        .detach();
    }
}
