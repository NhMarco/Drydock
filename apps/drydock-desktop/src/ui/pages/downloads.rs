use super::super::*;

impl DrydockApp {
    /// Starts a background depot download (or verify) into the Steam library. Only one job runs at a
    /// time. The install root is the installed game's folder when present, otherwise
    /// `steamapps/common/<installdir>` under the main Steam library (installdir resolved on the thread).
    /// Whether a background download/verify thread is currently running.
    pub(in crate::ui) fn download_running(&self) -> bool {
        self.download_job
            .as_ref()
            .is_some_and(|job| job.finished.is_none())
    }

    /// Whether the running job, if any, is the download at the front of the queue and not a verify.
    fn download_job_is_download(&self) -> bool {
        self.download_job
            .as_ref()
            .is_some_and(|job| job.finished.is_none() && job.kind == DownloadKind::Download)
    }

    /// Spawns the background thread for one depot job and makes it the active `download_job`. Callers
    /// (queue start / verify) guarantee nothing else is running. `root` names the folder to use when it
    /// is already known; otherwise the game's known install is used, or a new folder is chosen.
    pub(in crate::ui) fn spawn_job(
        &mut self,
        app_id: u32,
        name: String,
        kind: DownloadKind,
        cracked: bool,
        source: Option<DepotSource>,
        root: Option<PathBuf>,
    ) -> bool {
        if !self.require_online() {
            return false;
        }
        let steam_root = self.steam.root.clone();
        let installed_dir =
            root.or_else(|| crate::downloads::installed_directory(&self.settings, &self.manifests, app_id));
        if self.uninstall.as_ref().is_some_and(|job| {
            job.app_id == app_id
                || installed_dir
                    .as_deref()
                    .is_some_and(|path| job.folder.overlaps(path))
        }) {
            self.status = "Wait for the uninstall to finish before using this folder.".into();
            self.status_error = true;
            return false;
        }
        let folders = self.install_folders.clone();
        let games_directory = self.games_directory();
        // Parallel connections (0 = fall back to the default), an optional MB/s cap and the verify
        // threads, from Settings.
        let limits = JobLimits {
            connections: match self.settings.max_download_connections {
                0 => Settings::DEFAULT_DOWNLOAD_CONNECTIONS,
                n => n.clamp(1, Settings::MAXIMUM_DOWNLOAD_CONNECTIONS),
            } as usize,
            max_bps: match self.settings.max_download_mbps {
                0 => None,
                mbps => Some(u64::from(mbps) * 1024 * 1024),
            },
            verify_threads: self.settings.verify_threads,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = Arc::clone(&cancel);
        let state = Arc::new(AtomicU8::new(JOB_PREPARING));
        let thread_state = Arc::clone(&state);
        let (sender, receiver) = mpsc::channel();
        let job_name = name.clone();
        let hubcap_key = self
            .hubcap_key
            .clone()
            .filter(|_| source == Some(DepotSource::Hubcap));
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = run_depot_job(
                app_id,
                &job_name,
                kind,
                cracked,
                source,
                hubcap_key,
                steam_root,
                installed_dir,
                games_directory,
                limits,
                &folders,
                &thread_cancel,
                &thread_state,
                &sender,
            );
            let _ = sender.send(DownloadUpdate::Finished(result));
            ctx.request_repaint();
        });
        self.download_job = Some(DownloadJob {
            install_root: None,
            verified: None,
            app_id,
            name,
            kind,
            cracked,
            source,
            cancel,
            state,
            receiver,
            progress: None,
            preparing: None,
            started: Instant::now(),
            speed_bps: 0.0,
            peak_bps: 0.0,
            disk_bps: 0.0,
            peak_disk_bps: 0.0,
            sample: None,
            completion_rate: Default::default(),
            finished: None,
        });
        true
    }

    /// Applies a [`QueueEffect`] from [`drydock_core::download_queue`]: persist the reordered queue and
    /// then start, switch or leave the worker thread alone as the effect requires.
    ///
    /// The ordering rules themselves live in core (and are unit-tested there); this is only the part
    /// that owns threads and the settings file.
    pub(in crate::ui) fn apply_queue_effect(
        &mut self,
        effect: QueueEffect,
        switching_status: &str,
        previous: Vec<QueuedDownload>,
    ) -> bool {
        // With saving disabled for an unreadable settings file the queue lives in memory only, so that
        // downloads keep working; a real write failure takes the change back.
        if effect != QueueEffect::Unchanged && self.persist_settings().is_err() && !self.settings_read_only {
            self.settings.download_queue = previous;
            return false;
        }
        match effect {
            QueueEffect::Unchanged => {}
            QueueEffect::PersistOnly => {}
            QueueEffect::StartFront => {
                self.download_paused = false;
                self.download_error = None;
                self.start_front_download();
            }
            QueueEffect::SwitchToFront => {
                self.switch_or_start(switching_status);
            }
        }
        true
    }

    /// Adds a game to the persistent download queue and starts it when nothing else is downloading.
    /// A game already in the queue isn't added twice. `cracked` asks for the build the game's fix is
    /// made for instead of the latest one.
    pub(in crate::ui) fn enqueue_download(
        &mut self,
        app_id: u32,
        name: String,
        cracked: bool,
        source: Option<DepotSource>,
    ) {
        if !self.require_online() {
            return;
        }
        if self.uninstall.is_some() {
            self.status = "Wait for the uninstall to finish before starting a download.".into();
            self.status_error = true;
            return;
        }
        if self.cancelling_download(app_id) {
            self.status = "Wait for this download to finish cancelling before adding it again.".into();
            self.status_error = true;
            return;
        }
        let busy = self.download_running() || self.download_paused;
        let install_dir = crate::downloads::installed_directory(&self.settings, &self.manifests, app_id);
        let previous = self.settings.download_queue.clone();
        let effect = download_queue::enqueue(
            &mut self.settings.download_queue,
            QueuedDownload {
                app_id,
                name: name.clone(),
                install_dir,
                cracked,
                source: source.map_or_else(String::new, |source| source.key().to_owned()),
            },
            busy,
        );
        if !self.apply_queue_effect(effect, "Switching download…", previous) {
            return;
        }
        match effect {
            QueueEffect::Unchanged => {
                self.status = format!("{name} is already in the download queue.");
                self.status_error = false;
            }
            QueueEffect::PersistOnly => {
                self.status = format!("Queued {name} for download.");
                self.status_error = false;
            }
            _ => {}
        }
    }

    /// Starts (or resumes) the download at the front of the queue. The depot engine skips chunks that
    /// already verify on disk, so this resumes an interrupted download where it left off.
    pub(in crate::ui) fn start_front_download(&mut self) {
        self.start_front_download_checked(None);
    }

    pub(in crate::ui) fn start_front_download_checked(&mut self, confirmed: Option<(u32, &Path)>) {
        if self.offline_mode {
            return;
        }
        if self.download_running() {
            return;
        }
        let Some(front) = self.settings.download_queue.first().cloned() else {
            return;
        };
        let current = crate::downloads::installed_directory(&self.settings, &self.manifests, front.app_id);
        if let Some((id, approved_path)) = confirmed
            && (front.app_id != id || current.as_deref() != Some(approved_path))
        {
            self.pause_for_folder("The download target has changed. Check the queue before resuming.".into());
            return;
        }
        if let Some(expected) = &front.install_dir
            && current.as_ref() != Some(expected)
        {
            self.pause_for_folder(format!(
                "The installation of {} changed. Remove this queued download and select the game again. Expected folder: {}",
                front.name, expected.display()
            ));
            return;
        }
        if let Some(path) = &current
            && !path.is_dir()
        {
            if !matches!(path.try_exists(), Ok(false)) || path.as_os_str().is_empty() {
                self.pause_for_folder(format!("Cannot access the game folder: {}", path.display()));
                return;
            }
            if confirmed.is_none() {
                self.pause_for_folder(format!(
                    "Folder missing: {}. Resume to create it again or remove the download.",
                    path.display()
                ));
                if self.pending_confirm.is_none() {
                    self.pending_confirm =
                        Some(ConfirmAction::RecreateDownloadFolder(front.app_id, path.clone()));
                }
                return;
            }
        }
        if !self.spawn_job(
            front.app_id,
            front.name.clone(),
            DownloadKind::Download,
            front.cracked,
            DepotSource::from_key(&front.source),
            current,
        ) {
            self.pause_for_folder(self.status.clone());
            return;
        }
        self.download_paused = false;
        self.download_error = None;
        self.status = if front.cracked {
            format!("Downloading the cracked version of {}…", front.name)
        } else {
            format!("Downloading {}…", front.name)
        };
        self.status_error = false;
    }

    fn pause_for_folder(&mut self, message: String) {
        self.download_paused = true;
        self.download_error = Some(message.clone());
        self.status = message;
        self.status_error = true;
    }

    /// Runs a one-off verify (not queued/persisted) when nothing is downloading.
    pub(in crate::ui) fn start_verify(&mut self, app_id: u32, name: String) {
        if !self.require_online() {
            return;
        }
        if self.download_running() {
            self.status = "A download is already in progress.".into();
            self.status_error = true;
            return;
        }
        // A cracked install is checked against the build it is, not the latest, and one from a picked
        // source against that source's.
        let installed = self.settings.installed_games.get(&app_id);
        let cracked = installed.is_some_and(|game| game.cracked);
        let source = installed.and_then(|game| DepotSource::from_key(&game.source));
        if self.spawn_job(app_id, name, DownloadKind::Verify, cracked, source, None) {
            self.status = "Verifying files…".into();
            self.status_error = false;
        }
    }

    /// Cancels the currently running download and removes it from the queue once it stops.
    pub(in crate::ui) fn cancel_current_download(&mut self) {
        let Some((app_id, cancel)) = self
            .download_job
            .as_ref()
            .filter(|job| job.kind == DownloadKind::Download && job.finished.is_none())
            .map(|job| (job.app_id, Arc::clone(&job.cancel)))
        else {
            return;
        };
        cancel.store(true, Ordering::Relaxed);
        self.download_cancel_remove = true;
        self.download_paused = true;
        self.download_error = None;
        if self.abandon_preparing_job() {
            self.download_cancel_remove = false;
            self.finish_cancelled_download(app_id);
        } else {
            self.status = "Cancelling the download…".into();
            self.status_error = false;
        }
    }

    /// Pauses the running download: the thread stops cleanly between chunks and the entry stays at the
    /// front of the queue, so partial files remain and it can resume later.
    pub(in crate::ui) fn pause_download(&mut self) {
        let Some(cancel) = self
            .download_job
            .as_ref()
            .filter(|job| job.kind == DownloadKind::Download && job.finished.is_none())
            .map(|job| Arc::clone(&job.cancel))
        else {
            return;
        };
        cancel.store(true, Ordering::Relaxed);
        self.download_paused = true;
        self.download_error = None;
        self.status = if self.abandon_preparing_job() {
            "Download stopped. It stays in the queue — press RESUME to try again.".into()
        } else {
            "Pausing the download…".into()
        };
        self.status_error = false;
    }

    /// Lets go of a job that has not started writing yet, so the user is never locked into waiting.
    ///
    /// Preparing means waiting on the depot package, which the source builds on demand: minutes for
    /// a big title, and the thread only notices a cancel once that request returns. Until then the
    /// banner, the queue and every download control would be frozen with no way out — exactly the
    /// state a stuck "Preparing…" left behind. Dropping the handle frees all of it at once; the
    /// thread finds the job taken (see `JOB_ABANDONED`), writes nothing and ends by itself.
    ///
    /// Returns `false` when the engine already has the files — that job has to be stopped the normal
    /// way, which it does between chunks anyway.
    pub(in crate::ui) fn abandon_preparing_job(&mut self) -> bool {
        let Some(job) = self.download_job.as_ref() else {
            return false;
        };
        if job.finished.is_some() || !claim_abandoned(&job.state) {
            return false;
        }
        let app_id = job.app_id;
        self.download_job = None;
        // An activation waiting on this verify would otherwise keep waiting for a job that no longer
        // reports back, leaving its page disabled for good.
        if self
            .activation_verify
            .as_ref()
            .is_some_and(|(pending, _)| *pending == app_id)
        {
            self.activation_verify = None;
        }
        true
    }

    fn cancelling_download(&self, app_id: u32) -> bool {
        self.download_cancel_remove && self.download_job.as_ref().is_some_and(|job| job.app_id == app_id)
    }

    // START NOW can reorder the queue before the old worker acknowledges cancellation.
    fn finish_cancelled_download(&mut self, app_id: u32) {
        let previous = self.settings.download_queue.clone();
        download_queue::remove_completed(&mut self.settings.download_queue, app_id);
        self.status = "Download cancelled.".into();
        self.status_error = false;
        // Even if the user already removed the stopped job, the new front still needs starting.
        if !self.apply_queue_effect(QueueEffect::StartFront, "Switching download…", previous) {
            self.download_paused = true;
        }
    }

    /// Removes the current (paused) download from the queue and starts the next one, if any. Partial
    /// files are left on disk. Only meaningful when the front download is paused (no thread running).
    pub(in crate::ui) fn remove_current_download(&mut self) -> bool {
        let previous = self.settings.download_queue.clone();
        let effect = download_queue::remove_front(&mut self.settings.download_queue);
        self.apply_queue_effect(effect, "Switching download…", previous)
    }

    /// Uninstall must never start the next worker or proceed with an unsaved queue change.
    pub(in crate::ui) fn dequeue_for_uninstall(&mut self, app_id: u32) -> bool {
        let previous = self.settings.download_queue.clone();
        self.settings
            .download_queue
            .retain(|entry| entry.app_id != app_id);
        if self.persist_settings().is_err() {
            self.settings.download_queue = previous;
            return false;
        }
        if previous.first().is_some_and(|front| front.app_id == app_id) {
            self.clear_removed_front();
        }
        if self
            .download_last
            .as_ref()
            .is_some_and(|tick| tick.app_id == app_id)
        {
            self.download_last = None;
        }
        true
    }

    fn clear_removed_front(&mut self) {
        self.download_error = None;
        self.download_paused &= !self.settings.download_queue.is_empty();
    }

    /// Removes a download listed under UP NEXT by App ID. While a verify is shown that includes the
    /// front entry, which goes without starting the next one.
    pub(in crate::ui) fn remove_queued_download(&mut self, app_id: u32) {
        let previous = self.settings.download_queue.clone();
        let waiting_front =
            !self.download_job_is_download() && previous.first().is_some_and(|front| front.app_id == app_id);
        let effect = if waiting_front {
            self.settings.download_queue.remove(0);
            QueueEffect::PersistOnly
        } else {
            download_queue::remove_queued(&mut self.settings.download_queue, app_id)
        };
        if self.apply_queue_effect(effect, "Switching download…", previous) && waiting_front {
            // Both belonged to the entry just removed; the pause stays for the ones behind it.
            self.clear_removed_front();
        }
    }

    /// Makes a queued download the current one: moves it to the front and starts it. Whatever was
    /// downloading is stopped and stays in the queue right behind it (it resumes when it reaches the
    /// front again).
    pub(in crate::ui) fn activate_download(&mut self, app_id: u32) {
        if !self.require_online() || self.cancelling_download(app_id) {
            return;
        }
        let previous = self.settings.download_queue.clone();
        let running = self.download_running();
        let mut effect = download_queue::activate(&mut self.settings.download_queue, app_id, running);
        // While a verify runs, the front entry is waiting rather than downloading, so it still has to
        // be started.
        if effect == QueueEffect::Unchanged
            && !self.download_job_is_download()
            && self
                .settings
                .download_queue
                .first()
                .is_some_and(|front| front.app_id == app_id)
        {
            effect = QueueEffect::SwitchToFront;
        }
        self.apply_queue_effect(effect, "Switching download…", previous);
    }

    /// Sends the active download to the back of the queue and starts the next one. With nothing else
    /// queued, this just pauses it.
    pub(in crate::ui) fn demote_current_download(&mut self) {
        let previous = self.settings.download_queue.clone();
        let running = self.download_running();
        let effect = download_queue::demote_front(&mut self.settings.download_queue, running);
        if effect == QueueEffect::Unchanged {
            // Fewer than two entries — there is no "back" to move to, so pausing is the useful action.
            self.pause_download();
            return;
        }
        self.apply_queue_effect(effect, "Moving to the back of the queue…", previous);
    }

    /// After the queue was reordered: stop the running thread so the new front starts (a "switch",
    /// not a pause), or start the new front directly when nothing is running.
    pub(in crate::ui) fn switch_or_start(&mut self, switching_status: &str) {
        if self.download_running() {
            if let Some(job) = &self.download_job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            // A job that is still preparing is let go of at once, so the new front starts now instead
            // of behind a package request that can run for minutes.
            if self.abandon_preparing_job() {
                self.download_paused = false;
                self.download_error = None;
                self.start_front_download();
                return;
            }
            self.download_switch_pending = true;
            self.status = switching_status.to_owned();
            self.status_error = false;
        } else {
            self.download_paused = false;
            self.download_error = None;
            self.start_front_download();
        }
    }

    pub(in crate::ui) fn poll_download(&mut self) {
        let mut finished: Option<Result<String, String>> = None;
        if let Some(job) = self.download_job.as_mut() {
            if job.finished.is_some() {
                return;
            }
            loop {
                match job.receiver.try_recv() {
                    Ok(DownloadUpdate::Progress(progress)) => job.progress = Some(progress),
                    Ok(DownloadUpdate::Preparing(step)) => job.preparing = Some(step),
                    Ok(DownloadUpdate::Installed(root)) => job.install_root = Some(root),
                    Ok(DownloadUpdate::Verified(complete)) => job.verified = Some(complete),
                    Ok(DownloadUpdate::Finished(result)) => {
                        finished = Some(result);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = Some(Err("The download ended unexpectedly.".into()));
                        break;
                    }
                }
            }
            // Network and disk are measured apart, from the job's own counters: the wire carries
            // compressed chunks, the disk takes the unpacked bytes, and a chunk that was already
            // valid on disk costs nothing on the wire at all. Reading one number off the other is
            // what made the peak claim hundreds of MB/s on a line doing fifty.
            if let Some(tick) = job.progress.as_ref() {
                let (network, disk) = (tick.network_bytes, tick.disk_bytes);
                let now = Instant::now();
                job.completion_rate.observe(now, tick);
                match job.sample {
                    Some((then, previous_network, previous_disk))
                        if now.duration_since(then).as_secs_f64() >= 0.5 =>
                    {
                        let elapsed = now.duration_since(then).as_secs_f64();
                        // Exponential smoothing so the numbers don't jump around.
                        let smooth = |current: f64, instant: f64| {
                            if current == 0.0 {
                                instant
                            } else {
                                current * 0.6 + instant * 0.4
                            }
                        };
                        job.speed_bps = smooth(
                            job.speed_bps,
                            network.saturating_sub(previous_network) as f64 / elapsed,
                        );
                        job.disk_bps =
                            smooth(job.disk_bps, disk.saturating_sub(previous_disk) as f64 / elapsed);
                        job.peak_bps = job.peak_bps.max(job.speed_bps);
                        job.peak_disk_bps = job.peak_disk_bps.max(job.disk_bps);
                        job.sample = Some((now, network, disk));
                    }
                    None => job.sample = Some((now, network, disk)),
                    _ => {}
                }
            }
            if let Some(result) = finished.clone() {
                job.finished = Some(result);
            }
        }
        // Remember the latest progress so a paused download can still show its position.
        if let Some(progress) = self.download_job.as_ref().and_then(|job| job.progress.clone()) {
            self.download_last = Some(progress);
        }
        if let Some(result) = finished {
            let kind = self.download_job.as_ref().map(|job| job.kind);
            match &result {
                Ok(message) => {
                    self.status = message.clone();
                    self.status_error = false;
                }
                Err(message) => {
                    self.status = message.clone();
                    self.status_error = true;
                }
            }
            if kind == Some(DownloadKind::Download) {
                let was_pause = self.download_paused;
                let cancel_remove = std::mem::take(&mut self.download_cancel_remove);
                let switching = std::mem::take(&mut self.download_switch_pending);
                let finished_game = self.download_job.as_ref().map(|job| {
                    (
                        job.app_id,
                        job.name.clone(),
                        job.install_root.clone(),
                        job.cracked,
                        job.source,
                    )
                });
                self.download_job = None; // the download thread has ended
                match result {
                    Ok(_) => {
                        // Completed: drop it from the queue by App ID (robust to reordering) and register
                        // it in the Drydock library in one saved change, then resume the next one.
                        let mut unsaved = None;
                        if let Some((id, name, Some(root), cracked, source)) = finished_game {
                            drydock_core::download_queue::register_completed(
                                &mut self.settings,
                                id,
                                &name,
                                &root,
                                cracked,
                                source.map_or("", DepotSource::key),
                            );
                            // The cracked build is only half of it: its fix goes on next, by itself.
                            self.pending_fixes.retain(|(pending, _)| *pending != id);
                            if cracked && BRAND.features.denuvo_fix {
                                self.pending_fixes.push_back((id, root.clone()));
                                self.ctx.request_repaint();
                            }
                            if let Err(error) = self.write_settings() {
                                // The registration stays in memory: reverting it would queue the finished
                                // game again, forever while saving is disabled for an unreadable settings
                                // file. A real write failure still pauses the queue so it gets noticed.
                                self.status =
                                    format!("Download finished but registration could not be saved: {error}");
                                self.status_error = true;
                                if !self.settings_read_only {
                                    unsaved = Some(error);
                                }
                            }
                            self.start_download_install_detect(id, name, root);
                        }
                        self.download_paused = unsaved.is_some();
                        self.download_error = unsaved;
                        self.refresh_dynamic_state();
                        if !self.download_paused {
                            self.start_front_download();
                        }
                    }
                    Err(message) => {
                        if cancel_remove {
                            if let Some((id, ..)) = finished_game {
                                self.finish_cancelled_download(id);
                            }
                        } else if switching {
                            // Cancelled only to switch to a reordered front — the game stays queued at
                            // its new position; start whatever is now at the front.
                            self.download_paused = false;
                            self.download_error = None;
                            self.start_front_download();
                        } else {
                            // A user pause or a real error: keep the entry so it can resume; record the
                            // message only when it wasn't a deliberate pause.
                            self.download_paused = true;
                            self.download_error = if was_pause { None } else { Some(message) };
                        }
                    }
                }
            } else {
                // A one-off verify leaves its result in `download_job` (the banner shows DISMISS). One an
                // activation waited for carries on with it instead; refreshing would reset the selected
                // game when it is not a Steam install.
                let verified = self.download_job.as_ref().map(|job| (job.app_id, job.verified));
                let for_activation = verified.is_some_and(|(app_id, verified)| {
                    self.finish_activation_verify(app_id, verified, &result)
                });
                if !for_activation {
                    self.refresh_dynamic_state();
                }
                // START NOW stopped this verify to make room for the download now at the front.
                if std::mem::take(&mut self.download_switch_pending) {
                    self.download_paused = false;
                    self.download_error = None;
                    self.start_front_download();
                }
            }
        }
    }

    /// Keep a verify result visible until acknowledged, then release the queue it was holding up.
    pub(in crate::ui) fn dismiss_verify(&mut self) {
        if self.download_running() {
            return;
        }
        self.download_job = None;
        if !self.download_paused {
            self.start_front_download();
        }
    }

    /// The full Downloads page, Steam-style: a hero banner of the current game, live network/peak
    /// speed tiles, the download + install/verify progress bars, and the (currently single-job) queue.
    pub(in crate::ui) fn downloads_page(&mut self, ui: &mut egui::Ui) {
        if back_button(ui, "Return to the previous page").clicked() {
            self.navigate_back();
            return;
        }
        ui.add_space(12.0);
        page_heading(ui, "Downloads");
        ui.add_space(16.0);

        // The banner shows a running/finished verify, or the current download (queue front) whether
        // running, paused, or stopped by an error. With neither, there is nothing to download.
        let verify = self
            .download_job
            .as_ref()
            .filter(|job| job.kind == DownloadKind::Verify);
        let front = self.settings.download_queue.first().cloned();
        if verify.is_none() && front.is_none() {
            panel(ui, |ui| {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("No active downloads.")
                        .size(13.5)
                        .strong()
                        .color(TEXT),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Open a game and press Download to fetch its files here.")
                        .size(11.5)
                        .color(MUTED),
                );
                ui.add_space(8.0);
                if ui.add(primary_button("BROWSE THE STORE")).clicked() {
                    self.page = Page::Home;
                }
            });
            return;
        }

        let is_verify = verify.is_some();
        let (app_id, name) = match verify {
            Some(job) => (job.app_id, job.name.clone()),
            None => {
                let front = front.as_ref().expect("front present");
                (front.app_id, front.name.clone())
            }
        };
        let active = self
            .download_job
            .as_ref()
            .filter(|job| job.finished.is_none() && job.app_id == app_id);
        let running = active.is_some();
        let verify_finished = verify.and_then(|job| job.finished.clone());
        let paused = !is_verify && !running;
        let error = if paused { self.download_error.clone() } else { None };
        // Progress from the live thread, else the last remembered tick (so a paused bar keeps its
        // position), matched by App ID so it never shows a different game's progress.
        let progress = active.and_then(|job| job.progress.clone()).or_else(|| {
            self.download_last
                .as_ref()
                .filter(|tick| tick.app_id == app_id)
                .cloned()
        });
        // A pause that is still winding down reports zero rather than a number fading out over
        // several seconds, which read as "it is still going".
        let stopping = running && self.download_paused;
        let speed = if stopping {
            0.0
        } else {
            active.map_or(0.0, |job| job.speed_bps)
        };
        let peak = active.map_or(0.0, |job| job.peak_bps);
        let disk = if stopping {
            0.0
        } else {
            active.map_or(0.0, |job| job.disk_bps)
        };
        // Before the first chunk there is nothing to measure, so the banner names the step the job is
        // waiting on and how long it has waited: a package the source is still building then reads as
        // work in progress instead of a hang — and PAUSE/CANCEL end it either way.
        let preparing = active.map(|job| {
            let step = job.preparing.unwrap_or("Preparing…");
            let waited = job.started.elapsed().as_secs();
            if waited >= 5 {
                format!("{step}  {}:{:02}", waited / 60, waited % 60)
            } else {
                step.to_owned()
            }
        });

        let queue_len = self.settings.download_queue.len();
        let mut pause_clicked = false;
        let mut demote_clicked = false;
        let mut resume_clicked = false;
        let mut remove_clicked = false;
        let mut cancel_clicked = false;
        let mut cancel_download_clicked = false;
        let mut dismiss = false;

        let done = progress.as_ref().map_or(0, |p| p.done_bytes);
        let total = progress.as_ref().map_or(0, |p| p.total_bytes);
        let remaining = total.saturating_sub(done);
        let eta = if running
            && !stopping
            && !is_verify
            && progress
                .as_ref()
                .is_some_and(|tick| tick.stage == drydock_core::DownloadStage::Downloading)
        {
            format_eta(remaining, active.map_or(0.0, |job| job.completion_rate.bps))
        } else {
            None
        };
        let fraction = if total > 0 {
            (done as f32 / total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };

        // A wide banner like Steam's Downloads header: the game's hero art fills the card, a solid
        // info panel sits on the right (speed stats on top, the progress bar below), and the game
        // name is set over the art on the left. On narrow windows the art narrows gracefully so the
        // stats and controls never clip.
        let width = ui.available_width();
        let compact_banner = width < 760.0;
        let banner_h = if compact_banner {
            280.0
        } else {
            (width * 0.26).clamp(220.0, 290.0)
        };
        let corner = egui::CornerRadius::same(12);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, banner_h), Sense::hover());
        // The `header.jpg`/`capsule` art matches the banner's art region far better than the very wide
        // `library_hero`, so cover-fitting it fills the region with almost no crop — and no borders.
        let urls = [
            format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app_id}/header.jpg"),
            format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app_id}/capsule_616x353.jpg"),
            format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app_id}/library_hero.jpg"),
        ];
        let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        // The solid banner base (also the right-hand info panel), then the game art cover-fitted into
        // the left art region — filled edge to edge, no borders.
        ui.painter().rect_filled(rect, corner, SURFACE);
        let panel_w = (width * 0.56).clamp(320.0, 640.0).min((width - 140.0).max(260.0));
        let split_x = rect.right() - panel_w;
        let art_rect = egui::Rect::from_min_max(rect.min, egui::pos2(split_x, rect.bottom()));
        paint_remote_image_cover_multi(
            ui,
            art_rect,
            &refs,
            egui::CornerRadius {
                nw: 12,
                ne: 0,
                sw: 12,
                se: 0,
            },
        );
        {
            let painter = ui.painter().with_clip_rect(art_rect);
            // A bottom band under the name so it stays legible over any art.
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(rect.left(), rect.bottom() - 58.0),
                    egui::pos2(split_x, rect.bottom()),
                ),
                egui::CornerRadius {
                    nw: 0,
                    ne: 0,
                    sw: 12,
                    se: 0,
                },
                scrim(150),
            );
            painter.text(
                egui::pos2(rect.left() + 18.0, rect.bottom() - 19.0),
                egui::Align2::LEFT_BOTTOM,
                &name,
                FontId::proportional(if compact_banner { 18.0 } else { 24.0 }),
                TEXT,
            );
        }

        // The info content, laid out inside the solid right-hand panel.
        let content = egui::Rect::from_min_max(
            egui::pos2(split_x + 22.0, rect.top() + 20.0),
            egui::pos2(rect.right() - 22.0, rect.bottom() - 18.0),
        );
        let stage_label = if is_verify {
            match &verify_finished {
                Some(Ok(_)) => "Complete",
                Some(Err(_)) => "Verify failed",
                None => "Files are being verified…",
            }
        } else if stopping {
            "Pausing…"
        } else if running {
            // Working through the file list comes before the first byte — saying "downloading"
            // through it is what made the start look stuck.
            if progress
                .as_ref()
                .is_some_and(|tick| tick.stage == drydock_core::DownloadStage::Allocating)
            {
                "The download is being prepared…"
            } else {
                "Data is downloading…"
            }
        } else if error.is_some() {
            "Paused — download error"
        } else {
            "Paused"
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(18.0, 8.0);
                download_mini_stat(ui, "NETWORK", &human_bps(speed), ACCENT_SOFT);
                download_mini_stat(ui, "PEAK", &human_bps(peak), ACCENT);
                // Written while downloading, read while verifying — and the only thing moving while
                // the engine works through chunks it already has, where the wire stays idle.
                download_mini_stat(ui, "DISK", &human_bps(disk), VERDIGRIS);
                download_mini_stat(ui, "TOTAL SIZE", &human_bytes(total), AMBER);
            });
            ui.add_space(12.0);
            ui.painter().line_segment(
                [
                    egui::pos2(content.left(), ui.cursor().top()),
                    egui::pos2(content.right(), ui.cursor().top()),
                ],
                Stroke::new(1.0, text_alpha(30)),
            );
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new(stage_label).size(12.5).strong().color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let bytes_text = match eta {
                        Some(ref eta_label) => {
                            format!("{} / {} · {eta_label}", human_bytes(done), human_bytes(total))
                        }
                        None => format!("{} / {}", human_bytes(done), human_bytes(total)),
                    };
                    ui.label(RichText::new(bytes_text).size(12.0).color(MUTED));
                });
            });
            ui.add_space(8.0);
            ui.add(
                egui::ProgressBar::new(fraction)
                    .desired_width(content.width())
                    .text(format!("{:.0}%", fraction * 100.0)),
            );
            if let Some(p) = &progress {
                if !p.current_file.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new(tail(&p.current_file, 48)).size(10.5).color(MUTED));
                }
            } else if running {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(preparing.as_deref().unwrap_or("Preparing…"))
                            .size(11.0)
                            .color(MUTED),
                    );
                });
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if is_verify {
                    match &verify_finished {
                        Some(result) => {
                            let label = if queue_len > 0 && !self.download_paused && !self.offline_mode {
                                "CONTINUE QUEUE"
                            } else {
                                "DISMISS"
                            };
                            dismiss = ui.add(primary_button(label)).clicked();
                            let (message, color) = match result {
                                Ok(message) => (message, VERDIGRIS),
                                Err(message) => (message, DANGER),
                            };
                            ui.label(RichText::new(message).size(10.5).color(color));
                        }
                        None => {
                            if ui.add(ghost_button("CANCEL")).clicked() {
                                cancel_clicked = true;
                            }
                        }
                    }
                } else if running {
                    if ui
                        .add(ghost_button("CANCEL"))
                        .on_hover_text("Cancel this download and remove it from the queue")
                        .clicked()
                    {
                        cancel_download_clicked = true;
                    }
                    if stopping {
                        ui.add_enabled(false, ghost_button("PAUSING…"));
                    } else if ui.add(ghost_button("PAUSE")).clicked() {
                        pause_clicked = true;
                    }
                    if queue_len > 1
                        && !stopping
                        && ui
                            .add(ghost_button("TO QUEUE"))
                            .on_hover_text("Send this download to the back of the queue and start the next")
                            .clicked()
                    {
                        demote_clicked = true;
                    }
                } else {
                    if self.download_switch_pending {
                        ui.add_enabled(false, ghost_button("SWITCHING…"));
                    } else if ui.add(ghost_button("REMOVE")).clicked() {
                        remove_clicked = true;
                    }
                    if !self.download_switch_pending && ui.add(primary_button("RESUME")).clicked() {
                        resume_clicked = true;
                    }
                    if let Some(message) = &error {
                        ui.label(RichText::new(message).size(10.5).color(DANGER));
                    }
                }
            });
        });

        // UP NEXT: the queued downloads behind the current one, each reorderable and removable.
        let upcoming_skip = upcoming_queue_skip(is_verify);
        let upcoming: Vec<QueuedDownload> = self
            .settings
            .download_queue
            .iter()
            .skip(upcoming_skip)
            .cloned()
            .collect();
        let mut remove_queued: Option<u32> = None;
        let mut activate_queued: Option<u32> = None;
        let mut move_queued_item: Option<(u32, isize)> = None;
        ui.add_space(22.0);
        section_label(ui, &format!("UP NEXT ({})", upcoming.len()));
        ui.add_space(10.0);
        if upcoming.is_empty() {
            panel(ui, |ui| {
                ui.label(RichText::new("No downloads are queued.").size(11.5).color(MUTED));
            });
        } else {
            let upcoming_len = upcoming.len();
            for (idx, item) in upcoming.iter().enumerate() {
                panel(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&item.name).size(12.5).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.cancelling_download(item.app_id) {
                                ui.label(RichText::new("CANCELLING…").color(MUTED));
                                return;
                            }
                            if ui.add(ghost_button("REMOVE")).clicked() {
                                remove_queued = Some(item.app_id);
                            }
                            if ui
                                .add(primary_button("START NOW"))
                                .on_hover_text("Download this now (the current one goes back into the queue)")
                                .clicked()
                            {
                                activate_queued = Some(item.app_id);
                            }
                            if ui
                                .add_enabled(idx + 1 < upcoming_len, ghost_button("↓"))
                                .on_hover_text("Move down in queue")
                                .clicked()
                            {
                                move_queued_item = Some((item.app_id, 1));
                            }
                            if ui
                                .add_enabled(idx > 0, ghost_button("↑"))
                                .on_hover_text("Move up in queue")
                                .clicked()
                            {
                                move_queued_item = Some((item.app_id, -1));
                            }
                        });
                    });
                });
                ui.add_space(6.0);
            }
        }

        if cancel_download_clicked {
            self.cancel_current_download();
        }
        if pause_clicked {
            self.pause_download();
        }
        if demote_clicked {
            self.demote_current_download();
        }
        if resume_clicked && self.require_online() {
            self.start_front_download();
        }
        if remove_clicked {
            self.remove_current_download();
        }
        if let Some(app_id) = activate_queued {
            self.activate_download(app_id);
        }
        if let Some((app_id, delta)) = move_queued_item {
            let previous = self.settings.download_queue.clone();
            let effect = drydock_core::download_queue::move_queued(
                &mut self.settings.download_queue,
                app_id,
                delta,
                upcoming_skip,
            );
            self.apply_queue_effect(effect, "Updated download queue order", previous);
        }
        if cancel_clicked {
            if let Some(job) = &self.download_job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            // Cancelled while it was still preparing: nothing was checked, so the banner has no
            // result to show and simply goes away.
            let for_activation = self
                .activation_verify
                .as_ref()
                .is_some_and(|(pending, _)| *pending == app_id);
            self.status = if self.abandon_preparing_job() {
                dismiss = true;
                if for_activation {
                    "Verify cancelled — the activation was not started.".into()
                } else {
                    "Verify cancelled.".into()
                }
            } else {
                "Cancelling the verify…".into()
            };
            self.status_error = false;
        }
        if dismiss {
            self.dismiss_verify();
        }
        if let Some(app_id) = remove_queued {
            self.remove_queued_download(app_id);
        }
    }
}
