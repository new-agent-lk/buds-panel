//! The popover skeleton. P1 renders the first screen from live State
//! (battery / noise / volume) in an AirPods-style sheet: a #f5f5f7 rounded
//! card holding white sub-cards. Positioning, show/hide animation and the
//! remaining pages come in later phases.
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use flume::{Receiver, Sender};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};

use crate::dbus::{Event, SniCmd, SvcCmd};
use crate::model::{self, State, LEVELS, MODES};

pub mod tokens;

use tokens::{t, with_alpha};

/// Chip click handler: index of the picked option, plus the app context.
type PickFn = Rc<dyn Fn(usize, &mut App)>;

/// Which page the popover is showing.
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Main,
    Settings,
}

pub struct Panel {
    state: State,
    volume_pct: i32,
    volume: Entity<SliderState>,
    svc_tx: Sender<SvcCmd>,
    sni_tx: Sender<SniCmd>,
    page: Page,
    /// Bumped on every Show so the fade-in animation replays.
    fade_gen: u64,
    /// Whether the popover is currently shown.
    visible: bool,
    /// A show that still needs its X move applied (retried by the poll loop).
    pending_pos: Option<(i32, i32)>,
    /// When the current Show started (for the pointer-leave grace period).
    show_ts: std::time::Instant,
    /// Last tray-icon position we anchored to (reused for auto-shows).
    last_pos: Option<(i32, i32)>,
    /// Root-coordinate rect (x, y, w, h) the popover occupies.
    rect: (i32, i32, i32, i32),
    /// Whether the pointer has been inside the popover since it was shown.
    pointer_inside: bool,
    /// Keep the current microphone as the default input (AirBuddy-style lock).
    mic_lock: bool,
    /// The source we pin while the lock is on.
    mic_source: Option<String>,
    /// Backend/codec switch awaiting confirmation: (is_codec, target, label).
    pending: Option<(bool, String, String)>,
    /// One-line result of the last action: (text, is_error).
    notice: Option<(String, bool)>,
    /// The service did not answer the last refresh.
    offline: bool,
    /// Last `LastError` already reported, so a sticky error is not re-shown.
    last_error_seen: String,
    /// When the slider last set the sink itself; external reads are ignored for
    /// a moment after, so a drag or click does not flicker back to the old value.
    vol_local_ts: std::time::Instant,
}

impl Panel {
    pub fn new(
        cx: &mut Context<Self>,
        ui_rx: Receiver<Event>,
        svc_tx: Sender<SvcCmd>,
        sni_tx: Sender<SniCmd>,
    ) -> Self {
        // Popover behaviour is polled so pointer-leave and retried moves share
        // one clock. The UI channel is drained in the same tick: a burst of
        // Activate events must toggle in arrival order, not race a second task.
        cx.spawn(async move |weak: WeakEntity<Panel>, cx: &mut AsyncApp| {
            let mut tick: u32 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                tick = tick.wrapping_add(1);
                let res = weak.update_in(cx, |this, window, cx| {
                    while let Ok(ev) = ui_rx.try_recv() {
                        this.handle_event(ev, window, cx);
                    }
                    if this.pending_pos.is_some() {
                        this.apply_show(window, cx);
                    }
                    if !this.visible {
                        return false;
                    }
                    let elapsed = this.show_ts.elapsed();
                    let inside = pointer_pos().is_some_and(|(px, py)| {
                        let (x, y, w, h) = this.rect;
                        px >= x && px < x + w && py >= y && py < y + h
                    });
                    if inside {
                        this.pointer_inside = true;
                    }
                    // The window never gets focus under override-redirect, so
                    // dismissal is pointer-leave or a second tray activation
                    // (toggle in handle_event).
                    if this.pointer_inside && !inside && elapsed >= Duration::from_millis(300) {
                        this.hide(window, cx);
                    }
                    this.visible
                });
                let Ok(visible) = res else {
                    break;
                };
                // Media keys change the sink behind our back; the slider only
                // shows what pactl reports, so re-read while the panel is open.
                if visible && tick.is_multiple_of(4) {
                    let vol = cx
                        .background_executor()
                        .spawn(async { model::read_volume_pct() })
                        .await;
                    let _ = weak.update_in(cx, |this, window, cx| {
                        if this.visible
                            && this.vol_local_ts.elapsed() >= Duration::from_millis(400)
                            && vol != this.volume_pct
                        {
                            this.volume_pct = vol;
                            this.volume
                                .update(cx, |st, cx| st.set_value(vol as f32, window, cx));
                            cx.notify();
                        }
                    });
                }
            }
        })
        .detach();

        // Volume slider: dragging updates the thumb instantly; a worker thread
        // coalesces the burst of change events into a single `pactl` call so the
        // drag stays smooth (spawning pactl per pixel would stutter).
        let volume = cx.new(|_| SliderState::new().min(0.).max(100.).step(1.));
        let (vol_tx, vol_rx) = flume::unbounded::<i32>();
        std::thread::spawn(move || {
            while let Ok(mut v) = vol_rx.recv() {
                while let Ok(nv) = vol_rx.try_recv() {
                    v = nv;
                }
                std::thread::sleep(Duration::from_millis(25));
                while let Ok(nv) = vol_rx.try_recv() {
                    v = nv;
                }
                model::set_volume_pct(v);
            }
        });
        cx.subscribe(&volume, {
            let vol_tx = vol_tx.clone();
            move |this: &mut Panel,
                  _entity: Entity<SliderState>,
                  ev: &SliderEvent,
                  cx: &mut Context<Panel>| {
                let v = match ev {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.start(),
                };
                this.vol_local_ts = std::time::Instant::now();
                this.volume_pct = v.round() as i32;
                let _ = vol_tx.send(this.volume_pct);
                cx.notify();
            }
        })
        .detach();

        // Initial volume read (pactl is a subprocess: keep it off the UI thread).
        cx.spawn(async move |weak, cx| {
            let vol = cx
                .background_executor()
                .spawn(async { model::read_volume_pct() })
                .await;
            weak.update_in(cx, |this, window, cx| {
                this.volume_pct = vol;
                this.volume
                    .update(cx, |st, cx| st.set_value(vol as f32, window, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();

        // The window is created override-redirect and parked off-screen by
        // main.rs; it stays mapped for the whole process lifetime.
        Panel {
            state: State::default(),
            volume_pct: 0,
            volume,
            svc_tx,
            sni_tx,
            page: Page::Main,
            fade_gen: 0,
            visible: false,
            pending_pos: None,
            show_ts: std::time::Instant::now(),
            last_pos: None,
            rect: (0, 0, 0, 0),
            pointer_inside: false,
            mic_lock: false,
            mic_source: None,
            pending: None,
            notice: None,
            offline: false,
            last_error_seen: String::new(),
            vol_local_ts: std::time::Instant::now(),
        }
    }

    fn handle_event(&mut self, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            Event::State(s) => {
                let connected = s.connected || s.bluetooth_connected;
                self.offline = false;
                // `LastError` stays set until the next successful command, so
                // report each new error once instead of on every 3s refresh.
                if s.last_error != self.last_error_seen {
                    self.last_error_seen = s.last_error.clone();
                    if !s.last_error.is_empty() {
                        self.pending = None;
                        self.notice = Some(match friendly_error(&s.last_error) {
                            Some(m) => (m.to_string(), true),
                            None => (format!("切换失败：{}", s.last_error), true),
                        });
                    }
                }
                self.resolve_pending(&s);
                self.state = s;
                if self.mic_lock && connected {
                    if let Some(src) = self.mic_source.clone() {
                        cx.background_executor()
                            .spawn(async move { model::enforce_default_source(&src) })
                            .detach();
                    }
                }
                cx.notify();
            }
            Event::Show(pos) => {
                if self.visible {
                    self.hide(window, cx);
                } else {
                    // The appindicator extension sends icon-local coordinates
                    // (a few pixels), so fall back to the pointer, which is on
                    // the icon at click time.
                    let pos = pos
                        .filter(|(x, y)| *x > 40 || *y > 40)
                        .or_else(pointer_pos)
                        .or(self.last_pos);
                    self.show_at(pos, window, cx);
                }
            }
            Event::Raise => {
                self.show_at(pointer_pos().or(self.last_pos), window, cx);
            }
            Event::AutoShow => {
                let pos = self.last_pos.or_else(|| {
                    let (sw, _) = screen_size();
                    Some((sw - 240, 30))
                });
                self.show_at(pos, window, cx);
            }
            Event::Offline => {
                self.offline = true;
                cx.notify();
            }
        }
    }

    /// Start a backend/codec switch and say so at once: the D-Bus call blocks
    /// the glib thread for up to 75s, so the UI cannot wait for it to return.
    fn begin_switch(&mut self, is_codec: bool, target: &str, label: &str, cx: &mut Context<Self>) {
        let cur_backend = if self.state.audio_backend.is_empty() {
            "pulse".to_string()
        } else {
            self.state.audio_backend.clone()
        };
        let (same, backend, codec) = if is_codec {
            (self.state.codec == target, cur_backend, target.to_string())
        } else {
            (cur_backend == target, target.to_string(), String::new())
        };
        if same {
            self.notice = Some((format!("已是 {label}"), false));
            cx.notify();
            return;
        }
        self.pending = Some((is_codec, target.to_string(), label.to_string()));
        self.notice = Some((
            if is_codec {
                format!("正在切换编码：{label}…")
            } else {
                "正在切换音频后端，可能需要 5–15 秒…".to_string()
            },
            false,
        ));
        let _ = self.svc_tx.send(SvcCmd::SetAudioBackend(backend, codec));
        cx.notify();
    }

    /// Confirm a pending switch once the service reports the new value.
    fn resolve_pending(&mut self, s: &State) {
        let Some((is_codec, target, label)) = self.pending.clone() else {
            return;
        };
        let cur = if is_codec {
            s.codec.clone()
        } else if s.audio_backend.is_empty() {
            "pulse".to_string()
        } else {
            s.audio_backend.clone()
        };
        if cur == target {
            self.pending = None;
            self.notice = Some((format!("已切换到 {label}"), false));
        }
    }

    fn show_at(&mut self, pos: Option<(i32, i32)>, window: &mut Window, cx: &mut Context<Self>) {
        let pos = pos.or(self.last_pos).or_else(|| {
            let (sw, _) = screen_size();
            Some((sw - 240, 30))
        });
        if let Some(pos) = pos {
            self.last_pos = Some(pos);
            self.pending_pos = Some(pos);
            self.show_ts = std::time::Instant::now();
            self.apply_show(window, cx);
        }
    }

    /// Move the window on screen; keep retrying from the poll loop if X is
    /// briefly unavailable, but do not report it shown until the move stuck.
    fn apply_show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((x, y)) = self.pending_pos else {
            return;
        };
        let Some(rect) = reposition(window, x, y) else {
            if self.show_ts.elapsed() >= Duration::from_millis(1200) {
                self.pending_pos = None;
                self.visible = false;
            }
            return;
        };
        self.rect = rect;
        self.pending_pos = None;
        self.visible = true;
        self.pointer_inside = false;
        self.show_ts = std::time::Instant::now();
        self.fade_gen = self.fade_gen.wrapping_add(1);
        window.activate_window();
        cx.notify();
        let _ = self.sni_tx.send(SniCmd::SetStatus(true));
    }

    fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = false;
        self.pending_pos = None;
        self.pointer_inside = false;
        // Do not resurrect a "正在切换…" from ten minutes ago on the next open.
        self.notice = None;
        park(window);
        cx.notify();
    }

    /// One-line feedback for the last action; empty when there is nothing to say.
    fn notice_line(&self) -> Div {
        let Some((msg, err)) = &self.notice else {
            return div();
        };
        div().w_full().px(px(t().s1)).child(text(
            msg.clone(),
            t().fs_3xs,
            if *err { t().danger } else { t().sub },
            false,
        ))
    }

    /// The in-popover settings page: audio backend + Bluetooth codec selection.
    fn render_settings(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.state;
        let backend = if s.audio_backend == "adaptive" { 1 } else { 0 };

        let back = div()
            .id("back")
            .h(px(t().h_btn))
            .px(px(t().s2b))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(t().r_sm))
            .bg(rgba(t().track))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.page = Page::Main;
                cx.notify();
            }))
            .child(text("‹ 返回", t().fs_sm, t().ink, false));
        let head = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(t().s1))
            .child(back)
            .child(text("声音设置", t().fs_base, t().ink, true));

        // Backend switch: empty codec means "keep current codec" in the service
        // (matches the GTK tray, which sends "" when only the backend changes).
        let me = cx.entity();
        let me_backend = me.clone();
        let backend_pick: PickFn = Rc::new(move |i, cx| {
            let (target, label) = if i == 0 {
                ("pulse", "PulseAudio")
            } else {
                ("adaptive", "aptX Adaptive")
            };
            me_backend.update(cx, |this, cx| this.begin_switch(false, target, label, cx));
        });
        let backend_card = white_card()
            .flex()
            .flex_col()
            .gap(px(t().s1))
            .p(px(t().s3))
            .child(text("音频后端", t().fs_xs, t().ink, true))
            .child(segmented(
                "backend",
                &["兼容", "高质量"],
                backend,
                false,
                backend_pick,
            ));

        // Codec chips, two per row. The labels carry a trailing note
        // ("（接近无损）", "（需安装可选栈）") that made every chip truncate, so
        // only the codec name is shown.
        let mut grid = div().w_full().flex().flex_col().gap(px(t().s1));
        for chunk in s.codecs.chunks(2) {
            let mut row = div().w_full().flex().gap(px(t().s1));
            for (key, label) in chunk {
                let on = *key == s.codec;
                let me = me.clone();
                let (k, l) = (key.clone(), label.clone());
                let display = label.split('\u{ff08}').next().unwrap_or(label).to_string();
                row = row.child(
                    div()
                        .id(format!("codec-{key}"))
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .overflow_hidden()
                        .h(px(t().h_chip))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(t().r_md))
                        .bg(if on {
                            rgba(with_alpha(t().accent, 0x22))
                        } else {
                            rgba(t().track)
                        })
                        .when(!on, |d| {
                            d.hover(|s| s.bg(rgba(with_alpha(t().accent, 0x14))))
                        })
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            let (me, k, l) = (me.clone(), k.clone(), l.clone());
                            me.update(cx, |this, cx| this.begin_switch(true, &k, &l, cx));
                        })
                        .child(
                            div().min_w(Pixels::ZERO).truncate().px(px(t().s2)).child(text(
                                display.clone(),
                                t().fs_xs,
                                if on { t().accent } else { t().ink },
                                on,
                            )),
                        ),
                );
            }
            if chunk.len() == 1 {
                row = row.child(div().flex_1());
            }
            grid = grid.child(row);
        }
        let codec_card = white_card()
            .flex()
            .flex_col()
            .gap(px(t().s1))
            .p(px(t().s3))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text("蓝牙协议", t().fs_xs, t().ink, true))
                    .child(text(codec_label(s), t().fs_xs, t().muted, false)),
            )
            .child(grid);

        // Microphone lock: stop PipeWire from moving the default input to the
        // headset on connect (which silently switches the mic mid-call).
        let on = self.mic_lock;
        let lock_btn = div()
            .id("mic-lock")
            .h(px(t().h_seg))
            .px(px(t().s3))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(t().r_xs))
            .bg(if on {
                rgba(with_alpha(t().accent, 0x22))
            } else {
                rgba(t().track)
            })
            .when(!on, |d| {
                d.hover(|s| s.bg(rgba(with_alpha(t().accent, 0x14))))
            })
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                if this.mic_lock {
                    this.mic_lock = false;
                    this.mic_source = None;
                } else {
                    this.mic_lock = true;
                    let task = cx.background_executor().spawn(async {
                        let src = model::fallback_source();
                        if let Some(s) = src.clone() {
                            model::enforce_default_source(&s);
                        }
                        src
                    });
                    cx.spawn(async move |weak, cx| {
                        let src = task.await;
                        weak.update(cx, |this, cx| {
                            this.mic_source = src;
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                }
                cx.notify();
            }))
            .child(text(
                if on { "已锁定" } else { "未锁定" },
                t().fs_xs,
                if on { t().accent } else { t().ink },
                on,
            ));
        let mic_card = white_card()
            .flex()
            .flex_col()
            .gap(px(t().s1c))
            .p(px(t().s3))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text("锁定麦克风", t().fs_xs, t().ink, true))
                    .child(lock_btn),
            )
            .child(text(
                "连接耳机时不切换默认输入设备",
                t().fs_xs,
                t().muted,
                false,
            ));

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(t().s2))
            .p(px(t().s3))
            .child(head)
            .child(self.notice_line())
            .child(backend_card)
            .child(mic_card)
            .child(codec_card)
            // Spacer + version: three cards leave ~150px of card below them,
            // which read as a page that failed to finish loading.
            .child(div().flex_1())
            .child(div().w_full().flex().justify_center().child(text(
                format!("v{}", env!("CARGO_PKG_VERSION")),
                t().fs_3xs,
                t().muted,
                false,
            )))
    }
}

thread_local! {
    /// One X connection for the popover's lifetime: connecting per call made
    /// moves fail intermittently and churned sockets on every poll tick.
    static X_CONN: std::cell::RefCell<
        Option<(x11rb::rust_connection::RustConnection, usize)>,
    > = const { std::cell::RefCell::new(None) };
}

fn with_x<T>(f: impl FnOnce(&x11rb::rust_connection::RustConnection, usize) -> T) -> Option<T> {
    X_CONN.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = x11rb::connect(None).ok();
        }
        slot.as_ref().map(|(conn, screen)| f(conn, *screen))
    })
}

fn window_xid(window: &mut Window) -> Option<u32> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        _ => None,
    }
}

/// Keep the popover mapped but off every screen. Unmapping a mapped Vulkan
/// surface races the swapchain and can wedge the render thread (xshmfence);
/// parking leaves the surface alive, so hide/show is only a move.
fn park(window: &mut Window) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{configure_window, map_window, ConfigureWindowAux};

    const PARK_X: i32 = -10000;
    const PARK_Y: i32 = -10000;

    let Some(xid) = window_xid(window) else {
        return;
    };
    let _ = with_x(|conn, _| {
        let _ = configure_window(conn, xid, &ConfigureWindowAux::new().x(PARK_X).y(PARK_Y));
        // No-op when already mapped, and recovers if X dropped the window.
        let _ = map_window(conn, xid);
        let _ = conn.flush();
    });
}

/// Where the mouse pointer is right now (X11 root coordinates). The appindicator
/// extension passes the *icon-local* click position to `Activate`, not a screen
/// position, so the pointer is the only reliable anchor at click time.
fn pointer_pos() -> Option<(i32, i32)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    with_x(|conn, screen| {
        let root = conn.setup().roots[screen].root;
        conn.query_pointer(root)
            .ok()?
            .reply()
            .ok()
            .map(|p| (p.root_x as i32, p.root_y as i32))
    })
    .flatten()
}

/// Root screen size (X11), used to place auto-shown popovers.
fn screen_size() -> (i32, i32) {
    use x11rb::connection::Connection;
    with_x(|conn, screen| {
        let root = &conn.setup().roots[screen];
        (root.width_in_pixels as i32, root.height_in_pixels as i32)
    })
    .unwrap_or((1920, 1080))
}

fn reposition(window: &mut Window, icon_x: i32, icon_y: i32) -> Option<(i32, i32, i32, i32)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        configure_window, map_window, ConfigureWindowAux, ConnectionExt as _, StackMode,
    };

    const W: i32 = 380;
    const H: i32 = 580;
    let xid = window_xid(window)?;
    with_x(|conn, screen| {
        let root = &conn.setup().roots[screen];
        let sw = root.width_in_pixels as i32;
        let sh = root.height_in_pixels as i32;

        // Stay inside the work area so the popover never slides under the panel.
        let (mut wa_bottom, mut wa_right) = (sh, sw);
        if let Ok(cookie) = conn.intern_atom(false, b"_NET_WORKAREA") {
            let atom = cookie.reply().map(|r| r.atom).unwrap_or(0);
            if let Ok(cookie) = conn.get_property(
                false,
                root.root,
                atom,
                x11rb::protocol::xproto::AtomEnum::CARDINAL,
                0,
                4,
            ) {
                let v: Vec<u32> = cookie
                    .reply()
                    .map(|r| r.value32().map(|it| it.collect()).unwrap_or_default())
                    .unwrap_or_default();
                if v.len() == 4 {
                    wa_bottom = (v[1] + v[3]) as i32;
                    wa_right = (v[0] + v[2]) as i32;
                }
            }
        }

        let mut left = icon_x - W / 2;
        let mut top = icon_y + 8;
        // Not enough room below: flip above the icon (matches the GTK popover).
        if top + H + 8 > wa_bottom {
            top = icon_y - H - 8;
        }
        left = left.clamp(8, (wa_right - W - 8).max(8));
        top = top.clamp(8, (wa_bottom - H - 8).max(8));

        let _ = configure_window(
            conn,
            xid,
            &ConfigureWindowAux::new()
                .x(left)
                .y(top)
                .stack_mode(StackMode::ABOVE),
        );
        // Already mapped by main.rs; this only recovers if X dropped it.
        let _ = map_window(conn, xid);
        let _ = conn.flush();
        (left, top, W, H)
    })
}

// ---- small text builders ----

/// Raw transport text ("recv: Connection reset by peer (os error 104)") tells
/// the user nothing; the common cases get the one sentence they can act on.
// Xiaomi's own render of the n75g, taken from the MiBuds catalog; a vendor
// asset, so it is not covered by this repository's Apache-2.0 licence.
fn hero_image() -> impl IntoElement {
    let png = if tokens::is_dark() {
        include_bytes!("../../assets/hero-buds5-dark.png").to_vec()
    } else {
        include_bytes!("../../assets/hero-buds5-light.png").to_vec()
    };
    img(Arc::new(gpui_kit::Image::from_bytes(
        gpui_kit::ImageFormat::Png,
        png,
    )))
    .h(px(t().h_hero))
}

fn friendly_error(raw: &str) -> Option<&'static str> {
    let low = raw.to_lowercase();
    [
        ("reset by peer", "耳机未连接"),
        ("timed out", "耳机未连接"),
        ("not connected", "耳机未连接"),
    ]
    .iter()
    .find(|(needle, _)| low.contains(needle))
    .map(|(_, msg)| *msg)
}

/// One run of text. `size` is a `fs_` token and `color` a colour token, both
/// read at the call site so the lookup lands on the active palette.
fn text(content: impl Into<SharedString>, size: f32, color: u32, bold: bool) -> Div {
    div()
        .text_size(px(size))
        .text_color(rgba(color))
        // Weights come from the token scale, the same as size and colour.
        .font_weight(FontWeight(if bold { t().fw_bold } else { t().fw_normal }))
        .child(content.into())
}

fn white_card() -> Div {
    let card = div()
        .w_full()
        .bg(rgba(t().card))
        .rounded(px(t().r_lg))
        .border_1()
        .border_color(rgba(t().hairline));
    // Dark depth comes from the stacked surface colours; a drop shadow on a
    // near-black sheet only smears into the background.
    if tokens::is_dark() {
        card
    } else {
        card.shadow_sm()
    }
}

fn battery_pct(v: Option<(i32, bool)>) -> (String, bool) {
    match v {
        Some((pct, charging)) if pct >= 0 => (format!("{pct}%"), charging),
        _ => ("未检测".to_string(), false),
    }
}

/// Status line, worded like the GTK tray so both front-ends say the same thing.
fn status_line(s: &State, offline: bool) -> String {
    if offline {
        return "服务离线".to_string();
    }
    if s.connected {
        let mode = MODES.get(s.noise_mode as usize).copied().unwrap_or("—");
        return format!("已连接 · {mode}");
    }
    if s.bluetooth_connected {
        return "蓝牙已连接 · 等待音频".to_string();
    }
    if s.has_cache {
        return "缓存状态".to_string();
    }
    "未连接电脑".to_string()
}

fn protocol_line(s: &State) -> String {
    let c = codec_label(s);
    if c.is_empty() {
        return "协议：读取中…".to_string();
    }
    // aptX Adaptive negotiates 48 kHz/24-bit when the link allows it.
    if s.codec.starts_with("aptx_adaptive") {
        format!("协议：{c} · 48 kHz/24-bit")
    } else {
        format!("协议：{c}")
    }
}

fn codec_label(s: &State) -> String {
    s.codecs
        .iter()
        .find(|(k, _)| *k == s.codec)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| s.codec.clone())
}

fn battery_cell(caption: &str, v: Option<(i32, bool)>) -> Div {
    let (value, charging) = battery_pct(v);
    let value_color = if value == "未检测" { t().muted } else { t().ink };
    let mut value_row = div().flex().items_center().gap(px(t().s0));
    value_row = value_row.child(text(value, t().fs_lg, value_color, true));
    if charging {
        value_row = value_row.child(text("⚡", t().fs_sm, t().accent, true));
    }
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(t().s0))
        .child(value_row)
        .child(text(caption, t().fs_2xs, t().muted, false))
}

/// One segmented control row. `selected` indexes the highlighted option;
/// clicking a cell calls `on_pick(index)`.
fn segmented(
    prefix: &str,
    options: &[&str],
    selected: usize,
    disabled: bool,
    on_pick: PickFn,
) -> Div {
    let mut row = div()
        .w_full()
        .flex()
        .gap(px(t().s0b))
        .p(px(t().s0b))
        .rounded(px(t().r_md))
        .bg(rgba(t().track));
    for (i, opt) in options.iter().enumerate() {
        let on = i == selected;
        let pick = on_pick.clone();
        let ink = if disabled {
            t().muted
        } else if on {
            t().accent
        } else {
            t().ink
        };
        row = row.child(
            div()
                .flex_1()
                .h(px(t().h_seg))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t().r_sm))
                // A disabled row keeps no raised chip: the selection is stale
                // state the device will reject anyway.
                .when(on && !disabled, |d| d.bg(rgba(t().card)).shadow_sm())
                .when(!on && !disabled, |d| {
                    d.hover(|s| s.bg(rgba(with_alpha(t().ink, 0x08))))
                })
                .child(text(*opt, t().fs_xs, ink, on && !disabled))
                .id(format!("{prefix}-{i}"))
                .when(!disabled, |d| {
                    d.cursor_pointer().on_click(move |_, _, cx| pick(i, cx))
                }),
        );
    }
    row
}

impl Render for Panel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Follow the system appearance. There is no appearance-change hook in
        // gpui-kit, so this lands on the next repaint the poll loop causes.
        tokens::set_dark(matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ));
        let s = &self.state;
        let name = if s.name.is_empty() {
            "Xiaomi Buds 5".to_string()
        } else {
            s.name.clone()
        };
        let status = status_line(s, self.offline);
        let protocol = protocol_line(s);
        let mode_summary = MODES.get(s.noise_mode as usize).copied().unwrap_or("—");
        let svc_tx = self.svc_tx.clone();

        // Header: the two round buttons only. Name and link state live in the
        // hero, so nothing is printed twice.
        let needs_connect = self.offline || !s.connected;
        let dot = if self.offline || !s.connected {
            t().warning
        } else {
            t().success
        };
        let header = div()
            .w_full()
            .flex()
            .items_center()
            .justify_end()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t().s1))
                    .child(
                        div()
                            .id("refresh")
                            .w(px(t().h_btn))
                            .h(px(t().h_btn))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(rgba(with_alpha(t().ink, 0x0f)))
                            .hover(|s| s.bg(rgba(with_alpha(t().ink, 0x1c))))
                            .cursor_pointer()
                            .on_click(move |_, _, _| {
                                // With the link down the same button is the
                                // retry: it reconnects instead of re-reading.
                                let _ = svc_tx.send(if needs_connect {
                                    SvcCmd::Connect
                                } else {
                                    SvcCmd::Refresh
                                });
                            })
                            .child(text("↻", t().fs_md, t().sub, false)),
                    )
                    .child(
                        div()
                            .id("close")
                            .w(px(t().h_btn))
                            .h(px(t().h_btn))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(rgba(with_alpha(t().ink, 0x0f)))
                            .hover(|s| s.bg(rgba(with_alpha(t().ink, 0x1c))))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                // A tray popover closes; it does not kill the app.
                                this.hide(window, cx);
                            }))
                            .child(text("✕", t().fs_sm, t().sub, false)),
                    ),
            );

        // Hero: the device render, then name and link state.
        let hero = white_card()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(t().s1))
            .pt(px(t().s2b))
            .pb(px(t().s2b))
            .child(hero_image())
            .child(text(name.clone(), t().fs_xl, t().ink, true))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t().s1b))
                    .child(
                        div()
                            .w(px(t().h_dot))
                            .h(px(t().h_dot))
                            .rounded_full()
                            .bg(rgba(dot)),
                    )
                    .child(text(status.clone(), t().fs_xs, t().muted, false)),
            );

        // Battery: three cells (left / right / case).
        let battery = white_card()
            .flex()
            .items_center()
            .justify_between()
            .p(px(t().s3))
            .child(battery_cell("左耳", s.battery[0]))
            .child(battery_cell("右耳", s.battery[1]))
            .child(battery_cell("充电盒", s.battery[2]));

        // Volume: title + %, then a draggable slider (smooth thumb, coalesced set).
        let volume = white_card()
            .flex()
            .flex_col()
            .gap(px(t().s1))
            .p(px(t().s3))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text("音量", t().fs_xs, t().ink, true))
                    .child(text(
                        format!("{}%", self.volume_pct),
                        t().fs_xs,
                        t().sub,
                        false,
                    )),
            )
            .child(
                div().w_full().h(px(t().h_track)).child(
                    Slider::new(&self.volume)
                        .bg(rgba(t().accent))
                        .text_color(rgba(t().accent)),
                ),
            );

        // Noise control: summary + two segmented rows (click to change).
        let mode_tx = self.svc_tx.clone();
        let mode_pick: PickFn = Rc::new(move |i, _| {
            let _ = mode_tx.send(SvcCmd::SetNoiseMode(i as u32));
        });
        let level_tx = self.svc_tx.clone();
        let cur_mode = s.noise_mode;
        let level_pick: PickFn = Rc::new(move |i, _| {
            let _ = level_tx.send(SvcCmd::SetNoiseLevel(cur_mode, i as u32));
        });
        let noise = white_card()
            .flex()
            .flex_col()
            .gap(px(t().s1))
            .p(px(t().s3))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text("降噪控制", t().fs_xs, t().ink, true))
                    .child(text(mode_summary, t().fs_3xs, t().muted, false)),
            )
            .child(segmented(
                "mode",
                &MODES,
                s.noise_mode as usize,
                false,
                mode_pick,
            ))
            // A noise level only exists inside an ANC mode: with ANC off the
            // device rejects the write, so the row is inert rather than an error.
            .child(segmented(
                "level",
                &LEVELS,
                s.noise_level as usize,
                s.noise_mode == 0,
                level_pick,
            ));

        // Bottom status bar (04): protocol on the left, audio backend on the
        // right, both read-only. The whole strip opens settings, so the action
        // row below only carries what this does not duplicate. Offline, waiting
        // for the audio link, or mid-switch turns the strip into the warning
        // tint — the one place a problem shows up without stealing space.
        let backend_label = if s.audio_backend == "adaptive" {
            "高质量"
        } else {
            "兼容"
        };
        let abnormal = self.offline || !s.connected || self.pending.is_some();
        // Text in the abnormal bar uses `warning_text`, not the graphic
        // orange: at 11px the orange is 1.9:1 on a light card.
        let bar_fg = if abnormal {
            t().warning_text
        } else {
            t().muted
        };
        let status_bar = div()
            .id("status-bar")
            .w_full()
            .h(px(t().h_bar))
            .px(px(t().s1))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(t().s2))
            .rounded(px(t().r_2xs))
            .when(abnormal, |d| d.bg(rgba(with_alpha(t().warning, 0x1f))))
            .hover(|s| s.bg(rgba(with_alpha(t().ink, 0x0a))))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.page = Page::Settings;
                cx.notify();
            }))
            .child(div().flex_1().min_w(Pixels::ZERO).truncate().child(text(
                protocol,
                t().fs_xs,
                bar_fg,
                false,
            )))
            // The chevron is the only hint that the whole strip navigates.
            .child(text(
                format!("{backend_label} \u{203a}"),
                t().fs_xs,
                if abnormal { t().warning_text } else { t().sub },
                false,
            ));

        let main_view = div()
            .size_full()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(t().s1c))
            .p(px(t().s3))
            .child(header)
            .child(hero)
            .child(self.notice_line())
            .child(battery)
            .child(volume)
            .child(noise)
            .child(status_bar);

        let body = match self.page {
            Page::Main => main_view,
            Page::Settings => self.render_settings(cx),
        };

        // No shadow: GPUI paints shadows onto the transparent padding as an
        // opaque light halo, which showed up as a white square around the card.
        let card = div()
            .size_full()
            .bg(rgba(t().bg))
            .rounded(px(t().r_2xl))
            .overflow_hidden()
            .child(body);

        // No fade-in: the popover is an override-redirect window and gets no
        // animation frames until it is composited, which left it invisible.
        div().size_full().p(px(t().s3b)).child(card)
    }
}

#[cfg(test)]
mod tests {
    use super::{protocol_line, status_line};
    use crate::model::State;

    #[test]
    fn status_and_protocol_lines() {
        let mut s = State::default();
        assert_eq!(status_line(&s, true), "服务离线");
        assert_eq!(status_line(&s, false), "未连接电脑");
        s.has_cache = true;
        assert_eq!(status_line(&s, false), "缓存状态");
        s.bluetooth_connected = true;
        assert_eq!(status_line(&s, false), "蓝牙已连接 · 等待音频");
        s.connected = true;
        s.noise_mode = 1;
        assert_eq!(status_line(&s, false), "已连接 · 降噪");

        s.codecs = vec![("aptx_adaptive_hq".into(), "aptX Adaptive HQ".into())];
        s.codec = "aptx_adaptive_hq".into();
        assert_eq!(protocol_line(&s), "协议：aptX Adaptive HQ · 48 kHz/24-bit");
        s.codec = "sbc".into();
        assert_eq!(protocol_line(&s), "协议：sbc");
        s.codec.clear();
        assert_eq!(protocol_line(&s), "协议：读取中…");
    }

    /// Pixel literals (`px(12.)`) in Rust source, outside line comments.
    ///
    /// Deliberately a character scan, not a token split: in real code the call
    /// is glued to its setter (`.p(px(12.))`, `point(px(10.), …)`), so a
    /// whitespace-split finds nothing and the guard passes vacuously.
    fn pixel_literals(src: &str) -> Vec<String> {
        src.lines()
            // A comment may quote a literal to explain why it is not used.
            .filter(|line| !line.trim_start().starts_with("//"))
            .flat_map(|line| {
                let bytes = line.as_bytes();
                (0..bytes.len())
                    // Byte comparison: this file is full of CJK text, and
                    // `line[i..]` would cut inside a multi-byte character.
                    .filter(|&i| bytes[i..].starts_with(b"px("))
                    .filter_map(|i| {
                        // Everything from the digit run after `px(` up to the
                        // first byte that cannot belong to a float literal.
                        let rest = &line[i + 3..];
                        let end = rest
                            .find(|c: char| c != '.' && c != '-' && !c.is_ascii_digit())
                            .unwrap_or(rest.len());
                        let number = &rest[..end];
                        // A Rust float literal keeps its trailing dot (`12.`).
                        let is_float = number.ends_with('.')
                            && number.trim_end_matches('.').parse::<f32>().is_ok();
                        is_float.then(|| format!("px({number})"))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Product code takes every size from the token scales, never a `px(12.)`
    /// literal: a literal cannot respond to a theme or a zoom level, and the
    /// scales drift out of use one "just this once" at a time. The test module
    /// itself is exempt (it is not product code).
    #[test]
    fn product_code_has_no_pixel_literals() {
        let product = include_str!("mod.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or("");
        let literals = pixel_literals(product);
        assert!(
            literals.is_empty(),
            "pixel literals in product code: {literals:?}"
        );
    }

    /// The guard is only worth anything if its scanner sees real code. Pin it
    /// to the shapes that appear in this file, including the glued call that
    /// made a whitespace-split version pass on 58 literals.
    #[test]
    fn pixel_literal_scanner_sees_glued_calls() {
        let glued =
            "        .child(div().w_full().p(px(12.)).gap(px(4.)).child(text(x, 11., c, false)))";
        assert_eq!(pixel_literals(glued), ["px(12.)", "px(4.)"]);

        assert_eq!(pixel_literals("            .h(px(6.))"), ["px(6.)"]);
        assert_eq!(
            pixel_literals("point(px(-10000.), px(-10000.))"),
            ["px(-10000.)", "px(-10000.)"]
        );
        assert_eq!(pixel_literals("            .h(px(26.))"), ["px(26.)"]);
        assert_eq!(pixel_literals("            .h(px(24.))"), ["px(24.)"]);
        assert!(pixel_literals("            // was px(12.), now a token").is_empty());
        // Not sizes: a bare number, or a call with no numeric argument.
        assert!(pixel_literals("let x = 12.;").is_empty());
        assert!(pixel_literals("px(rem_size())").is_empty());
    }

    /// Named weights (`FontWeight::BOLD` is 700) written in product code.
    ///
    /// The `fw_` tokens only mean something if every weight is read from
    /// them; a named constant slips past the pixel guard and silently moves
    /// the panel off its own type scale.
    ///
    /// A substring scan, not a token split: the constant is glued to its
    /// setter (`.font_weight(FontWeight::BOLD)`), so splitting on whitespace
    /// yields the whole call as one "word" and finds nothing.
    const NAMED_WEIGHTS: [&str; 9] = [
        "FontWeight::THIN",
        "FontWeight::EXTRALIGHT",
        "FontWeight::LIGHT",
        "FontWeight::NORMAL",
        "FontWeight::MEDIUM",
        "FontWeight::SEMIBOLD",
        "FontWeight::BOLD",
        "FontWeight::EXTRABOLD",
        "FontWeight::BLACK",
    ];

    fn named_weights(src: &str) -> Vec<&'static str> {
        src.lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .flat_map(|line| {
                NAMED_WEIGHTS
                    .iter()
                    .copied()
                    // Whole path only: `FontWeight::BOLDISH` must not match.
                    .filter(move |name| {
                        line.match_indices(name).any(|(at, _)| {
                            let after = line[at + name.len()..].chars().next();
                            after.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
                        })
                    })
            })
            .collect()
    }

    #[test]
    fn product_code_has_no_named_font_weights() {
        let product = include_str!("mod.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or("");
        let weights = named_weights(product);
        assert!(
            weights.is_empty(),
            "named font weights in product code: {weights:?}"
        );
    }

    #[test]
    fn named_weight_scanner_sees_the_real_shapes() {
        // Both arms of the `if` the old `text()` helper used.
        assert_eq!(
            named_weights(
                "            FontWeight::BOLD\n        } else {\n            FontWeight::NORMAL"
            ),
            ["FontWeight::BOLD", "FontWeight::NORMAL"]
        );
        assert_eq!(
            named_weights("        .font_weight(FontWeight::BOLD)"),
            ["FontWeight::BOLD"]
        );
        // A comment quoting the constant is not product code.
        assert!(named_weights("    // was FontWeight::BOLD (700)").is_empty());
        // The token lookup is the replacement, and must not be flagged.
        assert!(named_weights("        .font_weight(FontWeight(t().fw_bold))").is_empty());
        // Mid-word matches are not the constant: `FontWeight::BOLDER` is not a thing.
        assert!(named_weights("FontWeight::BOLDISH").is_empty());
    }
}
