//! The app's side of its background threads: starting them, looking after
//! them (docs/WATCHDOG.md) and taking in what they send. UI thread only.

use super::*;

impl App {
    pub(super) fn start_watchers(&mut self, snap: &Snapshot) {
        if !self.cfg.storage_spike {
            // Nothing needs folder events: stop watching and free the threads.
            stop_all_watches();
            return;
        }
        // A drive that was turned off stops being watched.
        let stale: Vec<String> = WATCHES.with(|w_| {
            w_.borrow().iter().filter(|(x, _)| !snap.volumes.iter().any(|v| v.id == x.volume)).map(|(x, _)| x.volume.clone()).collect()
        });
        for vol in stale {
            drop_watches(|w_| w_.volume == vol);
            // Turned back on, it is watched again at once.
            self.watch_tried.remove(&vol);
        }
        let now = snap.at;
        for v in &snap.volumes {
            if WATCHES.with(|w_| w_.borrow().iter().any(|(x, _)| x.volume == v.id)) {
                continue;
            }
            let tried = self.watch_tried.get(&v.id).copied();
            if tried.is_some_and(|t| now.saturating_sub(t) < WATCH_RETRY_SECS && now >= t) {
                continue;
            }
            self.watch_tried.insert(v.id.clone(), now);
            if !sampler::is_fixed(&v.id) {
                continue;
            }
            self.start_watch(&v.id, watcher::worker());
        }
    }

    pub(super) fn start_watch(&self, vol: &str, worker: guard::Worker) {
        if let Some(watch) = watcher::start(vol, self.tx.clone(), worker) {
            let dn = register_handle_notify(self.hwnd, watch.raw());
            WATCHES.with(|w_| w_.borrow_mut().push((watch, dn)));
        }
    }

    /// Brings background work that is stuck back (docs/WATCHDOG.md). On every
    /// reading; costs a few atomic reads when all is well.
    pub(super) fn check_workers(&mut self) {
        let passed = self.guard.passed();
        report::check(passed);
        sendlater::check(passed);
        match supportlater::check(passed) {
            Some(supportlater::News::Sent(c, message, email)) => {
                support::arrived(&c, &message, &email);
                self.sync_tickets_badge();
                self.balloon_entry = None;
                self.tray.balloon(tr("Support message sent"), &monitor_core::support::sent_text(c.number));
            }
            Some(supportlater::News::Held) => {
                self.balloon_entry = None;
                self.tray.balloon(tr("Support message not sent"), tr(monitor_core::supportwait::HELD));
            }
            None => {}
        }
        self.sensors.check(passed);
        self.procs.check(passed);
        self.net.check(passed);
        self.cache.check(passed);
        if self.tickets.stuck(passed) {
            TICKETS_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        if self.upd.check_stuck(passed) {
            // SAFETY: our own window; it picks up the message waiting for it.
            unsafe { PostMessageW(self.hwnd, updater::WM_UPDATE, 0, 0) };
        }
        if let Some(t) = self.scanner.check(passed) {
            self.show_counted(t);
        }
        let stuck: Vec<(String, u64, guard::Worker)> = WATCHES.with(|w_| {
            w_.borrow_mut().iter_mut().filter_map(|(x, _)| watcher::stuck(x, passed).map(|w| (x.volume.clone(), x.id, w))).collect()
        });
        for (vol, id, worker) in stuck {
            drop_watches(|w_| w_.id == id);
            self.start_watch(&vol, worker);
        }
    }

    /// Asks the support relay about open tickets, on a worker thread. Does
    /// nothing (and makes no network call) when no ticket needs a check.
    pub(super) fn refresh_tickets(&mut self) {
        use std::sync::atomic::Ordering;
        if TICKETS_BUSY.swap(true, Ordering::SeqCst) {
            return;
        }
        self.tickets_last = now_secs();
        let Some(body) = tickets::refresh_request() else {
            TICKETS_BUSY.store(false, Ordering::SeqCst);
            self.sync_tickets_badge();
            return;
        };
        let hwnd = self.hwnd as usize;
        let started = self.tickets.spawn(256 * 1024, move |pulse| {
            pulse.begin();
            let items = tickets::fetch_status(&body);
            pulse.rest();
            if pulse.retired() {
                return;
            }
            if let Ok(mut r) = TICKETS_RESULT.lock() {
                *r = items;
            }
            // SAFETY: posts to our own window; harmless if it is gone.
            unsafe { PostMessageW(hwnd as HWND, WM_TICKETS, 0, 0) };
        });
        if !started {
            TICKETS_BUSY.store(false, Ordering::SeqCst);
        }
    }

    /// The worker finished: keep what it found. A failure changes nothing.
    pub(super) fn tickets_arrived(&mut self) {
        TICKETS_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        let items = TICKETS_RESULT.lock().ok().and_then(|mut r| r.take());
        if let Some(items) = items {
            tickets::apply_status(&items);
        }
        self.sync_tickets_badge();
    }

    /// Counts the unread replies again and shows the number on Help's button.
    pub(super) fn sync_tickets_badge(&mut self) {
        self.tickets_unread = tickets::unread_count();
        if let Some(ui) = &self.act {
            ui.set_tickets_label(self.tickets_unread);
        }
    }
}

/// A ticket status check is running (only one at a time), and its answer.
pub(super) static TICKETS_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) static TICKETS_RESULT: std::sync::Mutex<Option<Vec<monitor_core::support::ListItem>>> = std::sync::Mutex::new(None);

/// Ends the watches picked. Each thread closes its own handle.
pub(super) fn drop_watches(pick: impl Fn(&Watch) -> bool) {
    WATCHES.with(|w_| {
        w_.borrow_mut().retain(|(x, dn)| {
            let gone = pick(x);
            if gone {
                unregister_handle_notify(*dn);
            }
            !gone
        })
    });
}

/// Cancels every watcher. Each thread then closes its handle and sends
/// Stopped, which the next tick handles (a no-op once the list is empty).
pub(super) fn stop_all_watches() {
    WATCHES.with(|w_| {
        for (x, dn) in w_.borrow_mut().drain(..) {
            x.cancel();
            unregister_handle_notify(dn);
        }
    });
}

pub(super) fn register_handle_notify(hwnd: HWND, handle: Option<isize>) -> isize {
    let Some(h) = handle else { return 0 };
    // SAFETY: filter struct for a file handle, as documented.
    unsafe {
        let mut f: DEV_BROADCAST_HANDLE = std::mem::zeroed();
        f.dbch_size = std::mem::size_of::<DEV_BROADCAST_HANDLE>() as u32;
        f.dbch_devicetype = DBT_DEVTYP_HANDLE;
        f.dbch_handle = h as _;
        RegisterDeviceNotificationW(hwnd as _, &f as *const _ as *const _, DEVICE_NOTIFY_WINDOW_HANDLE) as isize
    }
}

pub(super) fn unregister_handle_notify(dn: isize) {
    if dn != 0 {
        // SAFETY: handle returned by RegisterDeviceNotificationW.
        unsafe { UnregisterDeviceNotification(dn as _) };
    }
}
