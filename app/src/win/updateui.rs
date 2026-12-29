//! What the app does with the update worker's results. UI thread only.

use super::*;

impl App {
    /// "Check now" (or "Install") under Updates on the About screen.
    pub(super) fn check_or_install(&mut self) {
        if self.upd.busy() {
            self.upd_status = tr("Already checking...").into();
        } else if let Some(plan) = self.upd_offer.take() {
            if self.upd.install(plan.clone(), true) {
                self.upd_status = trf("Downloading version {0}...", &[&plan.version.display()]);
            } else {
                self.upd_offer = Some(plan);
            }
        } else {
            self.upd.check(true, self.cfg.beta, self.cfg.auto_update);
            self.upd_status = tr("Checking GitHub for a new version...").into();
        }
        self.sync_update_ui();
    }

    pub(super) fn update_failed(&mut self, manual: bool, text: &str) {
        report::log("warn", text);
        self.upd_status = text.to_string();
        self.sync_update_ui();
        if manual {
            self.balloon_entry = None;
            self.tray.balloon(tr("Couldn't update"), text);
        }
    }

    /// Results from the update worker.
    pub(super) fn update_msgs(&mut self) -> Option<Deferred> {
        let mut deferred = None;
        while let Some(m) = self.upd.try_recv() {
            let now = now_secs();
            match m {
                updater::Msg::Checked { manual, result: Ok(None) } => {
                    self.upd_sched.succeeded(now);
                    self.upd_status = trf("You have the newest version, {0}.", &[&updater::current_version().display()]);
                    if manual {
                        self.balloon_entry = None;
                        self.tray.balloon(tr("No update needed"), &self.upd_status.clone());
                    }
                }
                updater::Msg::Checked { manual, result: Ok(Some(plan)) } => {
                    self.upd_sched.succeeded(now);
                    let v = plan.version.display();
                    self.upd_status = trf("Version {0} is ready to install.", &[&v]);
                    if manual {
                        deferred = Some(Deferred::AskInstall(plan.clone()));
                    } else {
                        self.balloon_entry = None;
                        self.tray.balloon(
                            &trf("Version {0} is available", &[&v]),
                            tr("To install it, open the app, go to About and click Install."),
                        );
                    }
                    self.upd_offer = Some(plan);
                }
                updater::Msg::Checked { manual, result: Err(text) } => {
                    // "Check now" offline doesn't grow the automatic backoff.
                    if manual {
                        self.upd_sched.manual_failed(now);
                    } else {
                        self.upd_sched.failed(now);
                    }
                    self.update_failed(manual, &text);
                }
                updater::Msg::Staged { version, path } => {
                    self.upd_sched.succeeded(now);
                    self.upd_offer = None;
                    self.upd_status = trf("Installing version {0}...", &[&version.display()]);
                    deferred = Some(Deferred::Restart(path));
                }
                updater::Msg::Failed { manual, text } => {
                    // A download that failed is tried again later, not at once.
                    if manual {
                        self.upd_sched.manual_failed(now);
                    } else {
                        self.upd_sched.failed(now);
                    }
                    self.update_failed(manual, &text);
                }
            }
        }
        self.sync_update_ui();
        deferred
    }

    pub(super) fn sync_update_ui(&self) {
        if let Some(ui) = &self.act {
            let button = if self.upd_offer.is_some() { tr("Install") } else { tr("Check now") };
            ui.set_update(&self.upd_status, button, !self.upd.busy());
        }
    }
}
