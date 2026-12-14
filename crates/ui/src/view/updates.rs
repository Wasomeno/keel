//! Settings → Updates, its relaunch confirm, and the sidebar update status (`UPDATER.md`, "Check, download, install" and "Settings
//! and UI"). The blocking work lives in `keel-update` and runs on the
//! background executor; this file owns the state machine and the drawing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{AnimationExt as _, ClickEvent, Context, IntoElement, div, prelude::*, px};
use keel_theme::Tokens;
use keel_update::{Check, GateError, Offer, Ready, Status, UpdateError, msg};

use super::KeelWindow;
use super::settings::{
    ButtonKind, button, section_header, setting_row_info, settings_list, toggle,
};
use crate::hover_fade::HoverFadeExt;
use crate::icons::Icon;
use crate::style::{KeelStyled, c, zpx};

/// `fraction` slot for the download thread: f32 bits, or this for unknown.
const NO_FRACTION: u32 = u32::MAX;
/// How often the window reads the download's progress.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

pub(super) struct UpdateUi {
    pub status: Status,
    /// `None` until the launch-time gate ran (or there is no config).
    pub gate: Option<Result<keel_update::Gate, GateError>>,
    /// The staged build behind `Status::Ready`.
    pub ready: Option<Ready>,
    /// The release notes link for the version on offer or staged.
    pub notes_url: Option<String>,
    /// Bumped per check, so a stale result is dropped.
    pub ticket: u64,
    pub confirm: bool,
    pub confirm_gen: u64,
    pub confirm_leaving: Option<u64>,
    /// The last sampled width; ease toward the new byte count from here.
    progress_from: f32,
}

impl Default for UpdateUi {
    fn default() -> Self {
        Self {
            status: Status::Idle,
            gate: None,
            ready: None,
            notes_url: None,
            ticket: 0,
            confirm: false,
            confirm_gen: 0,
            confirm_leaving: None,
            progress_from: 0.,
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// One manifest request: the answer, and whether it was parsed (so
/// `checked_at` is written only then).
fn check_once() -> keel_update::Result<Check> {
    let (url, loopback) = keel_update::manifest_url()?;
    let body = keel_update::fetch_manifest(&url)?;
    keel_update::evaluate(
        &body,
        keel_update::CURRENT_VERSION,
        &keel_update::arch_key(),
        loopback,
    )
}

/// Download, verify, stage. The work dir goes on any failure.
fn fetch_and_stage(
    offer: &Offer,
    public_key: &str,
    progress: &AtomicU32,
) -> keel_update::Result<Ready> {
    let dir = keel_update::new_work_dir()?;
    let staged = (|| {
        let archive = keel_update::download(&offer.asset, &dir, |f| {
            progress.store(f.map_or(NO_FRACTION, f32::to_bits), Ordering::Relaxed);
        })?;
        keel_update::verify_signature(&archive, &offer.asset.signature, public_key)?;
        keel_update::stage(&archive, &offer.version, offer.notes_url.clone())
    })();
    match staged {
        Ok(ready) => {
            keel_update::cleanup_stale(
                &std::env::temp_dir(),
                keel_update::CURRENT_VERSION,
                Some(&ready.dir),
            );
            Ok(ready)
        }
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(err)
        }
    }
}

impl KeelWindow {
    /// On launch: gate, sweep old temp dirs, pick up a build staged by an
    /// earlier launch, then the daily check when it is due and allowed.
    pub(super) fn updates_boot(&mut self, cx: &mut Context<Self>) {
        if keel_update::config().is_none() {
            return;
        }
        let data_dir = self.state.data_dir.clone();
        let auto = self.state.ui_settings.auto_update != Some(false);
        cx.spawn(async move |this, cx| {
            let (gate, ready, due) = cx
                .background_spawn(async move {
                    let gate = keel_update::gate();
                    if gate.is_err() {
                        return (gate, None, false);
                    }
                    let temp = std::env::temp_dir();
                    keel_update::cleanup_stale(&temp, keel_update::CURRENT_VERSION, None);
                    let ready = keel_update::find_ready(&temp, keel_update::CURRENT_VERSION);
                    let due = ready.is_none() && keel_update::check_due(&data_dir, now_secs());
                    (gate, ready, due)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let allowed = gate.is_ok();
                this.updates.gate = Some(gate);
                if let Some(ready) = ready {
                    this.updates_set_ready(ready);
                } else if allowed && auto && due {
                    this.updates_check(false, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn updates_set_ready(&mut self, ready: Ready) {
        self.updates.status = Status::Ready {
            version: ready.version.clone(),
        };
        self.updates.notes_url = ready.notes_url.clone();
        self.updates.ready = Some(ready);
    }

    fn updates_busy(&self) -> bool {
        matches!(
            self.updates.status,
            Status::Checking
                | Status::Available { .. }
                | Status::Downloading { .. }
                | Status::Installing
        )
    }

    /// `Check now`. `manual` failures show in Settings; automatic ones log
    /// at info and fall back to `Idle`.
    pub(super) fn updates_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.updates_busy() || self.updates.ready.is_some() {
            return;
        }
        match &self.updates.gate {
            Some(Ok(_)) => {}
            Some(Err(gate)) => {
                if manual {
                    self.updates.status = Status::Failed {
                        message: gate.message().into(),
                    };
                    cx.notify();
                }
                return;
            }
            None => return,
        }
        let Some(config) = keel_update::config() else {
            return;
        };
        self.updates.ticket += 1;
        let ticket = self.updates.ticket;
        self.updates.status = Status::Checking;
        let data_dir = self.state.data_dir.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let res = check_once();
                    if res.is_ok() {
                        keel_update::mark_checked(&data_dir, now_secs());
                    }
                    res
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.updates.ticket != ticket {
                    return;
                }
                match res {
                    Ok(Check::UpToDate) => this.updates.status = Status::UpToDate,
                    Ok(Check::NoBuild { version }) => {
                        tracing::info!(
                            "update: {version} has no build for {}",
                            keel_update::arch_key()
                        );
                        this.updates_fail(manual, UpdateError::new(msg::NO_BUILD, ""));
                    }
                    Ok(Check::Update(offer))
                        if !keel_update::public_key_usable(config.public_key) =>
                    {
                        tracing::info!(
                            "update: {} is out, but this build has no update key",
                            offer.version
                        );
                        this.updates_fail(manual, UpdateError::new(msg::NO_KEY, ""));
                    }
                    Ok(Check::Update(offer)) => this.updates_download(offer, config.public_key, cx),
                    Err(err) => {
                        tracing::info!("update: check failed: {err}");
                        this.updates_fail(manual, err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn updates_fail(&mut self, manual: bool, err: UpdateError) {
        self.updates.status = if manual {
            Status::Failed {
                message: err.message,
            }
        } else {
            Status::Idle
        };
    }

    /// Starts without asking: the download is the slow part, and applying
    /// it still waits for Relaunch.
    fn updates_download(&mut self, offer: Offer, public_key: &'static str, cx: &mut Context<Self>) {
        let ticket = self.updates.ticket;
        let version = offer.version.clone();
        self.updates.notes_url = offer.notes_url.clone();
        self.updates.status = Status::Downloading {
            version: version.clone(),
            fraction: None,
        };
        self.updates.progress_from = 0.;
        let progress = Arc::new(AtomicU32::new(NO_FRACTION));
        // Progress: read on a slow timer while the download runs.
        let seen = progress.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_EVERY).await;
                let bits = seen.load(Ordering::Relaxed);
                let fraction = (bits != NO_FRACTION).then(|| f32::from_bits(bits));
                let going = this.update(cx, |this, cx| {
                    let Status::Downloading {
                        fraction: shown, ..
                    } = &mut this.updates.status
                    else {
                        return false;
                    };
                    if this.updates.ticket != ticket {
                        return false;
                    }
                    if *shown != fraction {
                        this.updates.progress_from = shown.unwrap_or(0.);
                        *shown = fraction;
                        if this.settings_open
                            || !this.state.ui_settings.sidebar_collapsed
                            || this.sidebar_peek
                        {
                            cx.notify();
                        }
                    }
                    true
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move { fetch_and_stage(&offer, public_key, &progress) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.updates.ticket != ticket {
                    return;
                }
                match res {
                    Ok(ready) => {
                        tracing::info!("update: {} is staged", ready.version);
                        this.updates_set_ready(ready);
                    }
                    // A refused archive or signature always shows, even
                    // after an automatic check: something is wrong upstream.
                    Err(err) => {
                        tracing::warn!("update: {version} not staged: {err}");
                        this.updates.status = Status::Failed {
                            message: err.message,
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn turn_in_flight(&self) -> bool {
        self.state
            .chats
            .values()
            .any(|c| c.status == keel_proto::ChatStatus::Running)
    }

    pub(super) fn open_update_confirm(&mut self, cx: &mut Context<Self>) {
        if self.updates.ready.is_none() || self.updates_busy() {
            return;
        }
        self.updates.confirm_gen += 1;
        self.updates.confirm = true;
        self.updates.confirm_leaving = None;
        cx.notify();
    }

    pub(super) fn dismiss_update_confirm(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.updates.confirm) {
            return;
        }
        self.updates.confirm_gen += 1;
        let n = self.updates.confirm_gen;
        self.updates.confirm_leaving = Some(n);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::FAST + Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.updates.confirm_leaving == Some(n) {
                    this.updates.confirm_leaving = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn update_confirm_open(&self) -> bool {
        self.updates.confirm
    }

    /// Escape: the confirm goes at once, without its leave fade.
    pub(super) fn cut_update_confirm(&mut self) {
        self.updates.confirm = false;
        self.updates.confirm_leaving = None;
    }

    /// Relaunch: replace the bundle, kick a daemon this bundle runs, hand
    /// the reopen to a `/bin/sh` waiter, then quit (the quit hook flushes
    /// the engine).
    fn updates_install(&mut self, cx: &mut Context<Self>) {
        let (Some(ready), Some(Ok(gate))) = (self.updates.ready.clone(), self.updates.gate.clone())
        else {
            return;
        };
        let Some(config) = keel_update::config() else {
            return;
        };
        self.dismiss_update_confirm(cx);
        self.updates.status = Status::Installing;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let daemon = config
                        .plist_path
                        .as_deref()
                        .map(|plist| keel_update::Daemon {
                            plist,
                            label: config.plist_label,
                        });
                    let installed = keel_update::install(&ready.app(), &gate.app, daemon)?;
                    keel_update::spawn_waiter(
                        std::process::id(),
                        &installed.app,
                        installed.previous.as_deref(),
                        Some(&ready.dir),
                    )
                    .map_err(|e| UpdateError::new(msg::REDOWNLOAD, format!("waiter: {e}")))?;
                    Ok::<_, UpdateError>(installed)
                })
                .await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(installed) => {
                    tracing::info!(
                        "update: installed {}, daemon kicked: {}",
                        installed.app.display(),
                        installed.kickstarted
                    );
                    cx.quit();
                }
                Err(err) => {
                    tracing::warn!("update: install failed: {err}");
                    this.updates.ready = None;
                    this.updates.status = Status::Failed {
                        message: err.message,
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn update_sentence(&self) -> String {
        if let Some(Err(gate)) = &self.updates.gate {
            return gate.message().to_string();
        }
        match &self.updates.status {
            Status::Idle if self.state.ui_settings.auto_update == Some(false) => {
                "Automatic checks are off.".into()
            }
            Status::Idle => "Keel checks for updates once a day.".into(),
            Status::Checking => "Checking for updates…".into(),
            Status::UpToDate => format!("Keel {} is up to date.", keel_update::CURRENT_VERSION),
            Status::Available { version } => format!("Keel {version} is available."),
            Status::Downloading {
                version,
                fraction: Some(f),
            } if *f >= 1. => format!("Verifying Keel {version}…"),
            Status::Downloading {
                version,
                fraction: Some(f),
            } => format!("Downloading Keel {version}… {}%", download_percent(*f)),
            Status::Downloading {
                version,
                fraction: None,
            } => format!("Downloading Keel {version}…"),
            Status::Ready { version } => {
                format!("Keel {version} is ready. Relaunch to finish updating.")
            }
            Status::Installing => "Installing the update…".into(),
            Status::Failed { message } => message.clone(),
        }
    }

    /// Settings home, after Appearance.
    pub(super) fn render_updates_section(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let failed = matches!(self.updates.status, Status::Failed { .. })
            || matches!(self.updates.gate, Some(Err(GateError::MustMove)));
        let hide_button = matches!(self.updates.gate, Some(Err(GateError::NotInstalled)) | None);
        let busy = self.updates_busy();
        let ready =
            matches!(self.updates.status, Status::Ready { .. }) && self.updates.ready.is_some();
        let fraction = match &self.updates.status {
            Status::Downloading { fraction, .. } => Some(fraction.unwrap_or(0.)),
            _ => None,
        };

        let action = (!hide_button).then(|| {
            if ready {
                button(
                    "updates-relaunch",
                    "Relaunch to update",
                    ButtonKind::Primary,
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_update_confirm(cx)))
                .into_any_element()
            } else if busy {
                button(
                    "updates-check-busy",
                    "Check now",
                    ButtonKind::Ghost,
                    false,
                    t,
                )
                .into_any_element()
            } else {
                button("updates-check", "Check now", ButtonKind::Ghost, true, t)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.updates_check(true, cx)),
                    )
                    .into_any_element()
            }
        });
        let notes = self
            .updates
            .notes_url
            .clone()
            .filter(|u| u.starts_with("https://"))
            .map(|url| {
                button("updates-notes", "Release notes", ButtonKind::Ghost, true, t)
                    .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url))
                    .into_any_element()
            });

        let version_row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .min_h(zpx(44.))
            .py_2p5()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .t_body()
                            .text_color(c(t.text))
                            .child(format!("Keel {}", keel_update::CURRENT_VERSION)),
                    )
                    .child(
                        div()
                            .t_small()
                            .text_color(c(if failed { t.danger } else { t.text_muted }))
                            .child(self.update_sentence()),
                    )
                    .children(fraction.map(|f| {
                        div()
                            .mt_1()
                            .h(px(2.))
                            .w_full()
                            .max_w(zpx(220.))
                            .rounded_full()
                            .bg(c(t.border))
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(f.clamp(0., 1.)))
                                    .rounded_full()
                                    .bg(c(t.accent)),
                            )
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .children(notes)
                    .children(action),
            );

        let auto = self.state.ui_settings.auto_update != Some(false);
        let auto_row = setting_row_info(
            t,
            "Check automatically",
            Some("Daily on launch. Installs when you relaunch."),
            toggle("updates-auto".into(), auto, t)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let on = this.state.ui_settings.auto_update == Some(false);
                    this.state.ui_settings.auto_update = (!on).then_some(false);
                    this.state.save_settings();
                    cx.notify();
                }))
                .into_any_element(),
        );

        div()
            .flex()
            .flex_col()
            .child(section_header("Updates", "", None, t))
            .child(settings_list(vec![version_row, auto_row], t))
    }

    /// Centered relaunch confirm, in the delete-chats modal's style.
    pub(super) fn render_update_confirm(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (leaving, modal_gen) = match (self.updates.confirm, self.updates.confirm_leaving) {
            (true, _) => (false, self.updates.confirm_gen),
            (false, Some(n)) => (true, n),
            _ => return None,
        };
        let version = match &self.updates.ready {
            Some(r) => r.version.clone(),
            None => String::new(),
        };
        let mut body = format!("The running session stops. Keel opens again on {version}.");
        if self.turn_in_flight() {
            body.push_str(" An agent is still working, and its turn stops too.");
        }
        let reduced = self.reduced();
        let card = div()
            .id(("update-modal-card", modal_gen as usize))
            .w(zpx(360.))
            .max_w(gpui::relative(0.9))
            .p_4()
            .floating_surface(t)
            .rounded(crate::style::r_xl())
            .flex()
            .flex_col()
            .gap_3()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(
                div()
                    .t_title()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Relaunch to update Keel?"),
            )
            .child(div().t_body().text_color(c(t.text_muted)).child(body))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("cancel-update-btn", "Cancel", ButtonKind::Ghost, true, t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.dismiss_update_confirm(cx)
                            }),
                        ),
                    )
                    .child(
                        button(
                            "confirm-update-btn",
                            "Relaunch",
                            ButtonKind::Primary,
                            true,
                            t,
                        )
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.updates_install(cx)),
                        ),
                    ),
            );
        let card = if leaving {
            crate::motion::dismiss(card, ("update-modal-out", modal_gen as usize), reduced)
        } else {
            crate::motion::appear(
                card,
                ("update-modal-in", modal_gen as usize),
                crate::motion::BASE,
                14.,
                reduced,
            )
            .into_any_element()
        };
        Some(
            gpui::deferred(crate::motion::scrim(
                div()
                    .id(("update-modal", modal_gen as usize))
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss_update_confirm(cx)),
                    )
                    .child(card),
                (
                    if leaving {
                        "update-scrim-out"
                    } else {
                        "update-scrim-in"
                    },
                    modal_gen as usize,
                ),
                0.24,
                leaving,
                reduced,
            ))
            .with_priority(3),
        )
    }

    /// Shared by the docked and peeking sidebars. Only a verified, staged
    /// update is actionable; the existing confirmation owns the relaunch.
    pub(super) fn render_sidebar_update(
        &self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let status = sidebar_update(&self.updates.status, self.updates.ready.is_some())?;
        let reduced = self.reduced();
        let signal = c(if matches!(status, SidebarUpdate::Ready(_)) {
            t.success
        } else {
            t.accent
        });
        let surface = div()
            .mx(zpx(3.))
            .mb(zpx(6.))
            .px(zpx(8.))
            .py(zpx(7.))
            .min_h(zpx(50.))
            .rounded(zpx(9.))
            .border_1()
            .border_color(signal.opacity(0.19))
            .bg(signal.opacity(0.055))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.));
        let glyph = |icon: gpui::AnyElement| {
            div()
                .size(zpx(26.))
                .flex_none()
                .rounded(zpx(7.))
                .bg(signal.opacity(0.11))
                .text_color(signal)
                .flex()
                .items_center()
                .justify_center()
                .child(icon)
        };
        let headline = |text: &'static str| {
            div()
                .t_small()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text))
                .truncate()
                .child(text)
        };
        let caption = |text: &'static str| {
            div()
                .t_small()
                .text_color(c(t.text_muted))
                .truncate()
                .child(text)
        };
        let view = match status {
            SidebarUpdate::Ready(version) => {
                let ready = surface
                    .id("sidebar-update-ready")
                    .aria_label(format!("Keel {version} ready. Relaunch to update."))
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_color(c(t.focus)))
                    .cursor_pointer()
                    .hover_fade(signal.opacity(0.10), None)
                    .active(|s| s.opacity(0.8))
                    .child(glyph(Icon::Check.el(zpx(14.)).into_any_element()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(headline("Update ready"))
                            .child(caption("Relaunch to install")),
                    )
                    .child(Icon::ArrowUpRight.el(zpx(13.)).text_color(signal))
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.open_update_confirm(cx)),
                    );
                if reduced {
                    ready.into_any_element()
                } else {
                    ready
                        .with_animation(
                            ("sidebar-update-ready-in", self.updates.ticket as usize),
                            gpui::Animation::new(crate::motion::BASE)
                                .with_easing(crate::motion::ease_out_strong),
                            |el, d| el.opacity(d),
                        )
                        .into_any_element()
                }
            }
            SidebarUpdate::Progress(fraction) => {
                // The displayed percent is sampled bytes, not a time estimate.
                // Ease only the small fill, leaving the labels and footer fixed.
                let fill = div()
                    .h_full()
                    .w(gpui::relative(fraction))
                    .rounded_full()
                    .bg(signal);
                let from = self.updates.progress_from.clamp(0., fraction);
                let fill = if reduced || from == fraction {
                    fill.into_any_element()
                } else {
                    fill.with_animation(
                        ("sidebar-update-fill", fraction.to_bits() as usize),
                        gpui::Animation::new(crate::motion::FAST),
                        move |el, d| el.w(gpui::relative(from + (fraction - from) * d)),
                    )
                    .into_any_element()
                };
                let percent = download_percent(fraction);
                surface
                    .id("sidebar-update-progress")
                    .aria_label(format!("Downloading update, {percent} percent"))
                    .child(glyph(Icon::ArrowDown.el(zpx(14.)).into_any_element()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(zpx(5.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(zpx(4.))
                                    .child(headline("Downloading update"))
                                    .child(
                                        div()
                                            .flex_none()
                                            .t_small()
                                            .text_color(c(t.text_muted))
                                            .child(format!("{percent}%")),
                                    ),
                            )
                            .child(
                                div()
                                    .h(zpx(3.))
                                    .w_full()
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(signal.opacity(0.16))
                                    .child(fill),
                            ),
                    )
                    .into_any_element()
            }
            SidebarUpdate::Working(label, detail) => surface
                .id("sidebar-update-working")
                .aria_label(format!("{label}. {detail}"))
                .child(glyph(crate::motion::spin(
                    Icon::Reload.el(zpx(13.)),
                    "sidebar-update-spin",
                    reduced,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(headline(label))
                        .child(caption(detail)),
                )
                .into_any_element(),
        };
        Some(view)
    }
}

#[derive(Debug, PartialEq)]
enum SidebarUpdate<'a> {
    Working(&'static str, &'static str),
    Progress(f32),
    Ready(&'a str),
}

fn download_percent(fraction: f32) -> u32 {
    (fraction.clamp(0., 1.) * 100.).floor() as u32
}

fn sidebar_update(status: &Status, staged: bool) -> Option<SidebarUpdate<'_>> {
    match status {
        Status::Downloading {
            fraction: Some(f), ..
        } if f.is_finite() && *f >= 1. => Some(SidebarUpdate::Working(
            "Verifying update",
            "Preparing to install",
        )),
        Status::Downloading {
            fraction: Some(f), ..
        } if f.is_finite() => Some(SidebarUpdate::Progress(f.clamp(0., 1.))),
        Status::Downloading { .. } => {
            Some(SidebarUpdate::Working("Downloading update", "Connecting…"))
        }
        Status::Ready { version } if staged => Some(SidebarUpdate::Ready(version)),
        Status::Installing => Some(SidebarUpdate::Working(
            "Installing update",
            "Keel will relaunch",
        )),
        _ => None,
    }
}

#[cfg(test)]
mod sidebar_update_tests {
    use super::*;

    #[test]
    fn never_promises_an_update_until_it_is_staged() {
        let version = "0.3.0-beta.12".to_string();
        assert_eq!(sidebar_update(&Status::Checking, false), None);
        assert_eq!(
            sidebar_update(
                &Status::Available {
                    version: version.clone()
                },
                false
            ),
            None
        );
        assert_eq!(
            sidebar_update(
                &Status::Downloading {
                    version: version.clone(),
                    fraction: Some(1.)
                },
                false
            ),
            Some(SidebarUpdate::Working(
                "Verifying update",
                "Preparing to install"
            )),
        );
        let ready = Status::Ready { version };
        assert_eq!(sidebar_update(&ready, false), None);
        assert_eq!(
            sidebar_update(&ready, true),
            Some(SidebarUpdate::Ready("0.3.0-beta.12"))
        );
        assert_eq!(
            sidebar_update(
                &Status::Failed {
                    message: "Bad signature".into()
                },
                true
            ),
            None
        );
    }

    #[test]
    fn shows_measured_progress_and_an_indeterminate_start() {
        let download = |fraction| Status::Downloading {
            version: "next".into(),
            fraction,
        };
        assert_eq!(
            sidebar_update(&download(None), false),
            Some(SidebarUpdate::Working("Downloading update", "Connecting…")),
        );
        assert_eq!(
            sidebar_update(&download(Some(0.42)), false),
            Some(SidebarUpdate::Progress(0.42))
        );
        assert_eq!(download_percent(0.425), 42);
        assert_eq!(
            sidebar_update(&Status::Installing, true),
            Some(SidebarUpdate::Working(
                "Installing update",
                "Keel will relaunch"
            )),
        );
    }
}
