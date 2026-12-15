use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, Stroke};
use netbond::client::{self, Event, LinkState, LinkStats};
use netbond::net::{self, Adapter};
use tokio::sync::oneshot;

use crate::settings::Settings;

const HISTORY: usize = 90;
const GREEN: Color32 = Color32::from_rgb(52, 190, 120);
const AMBER: Color32 = Color32::from_rgb(235, 175, 60);
const GREY: Color32 = Color32::from_rgb(130, 130, 140);
const TEAL: Color32 = Color32::from_rgb(45, 190, 175);
const BLUE: Color32 = Color32::from_rgb(110, 150, 240);

enum Message {
    Event(Event),
    Ended(Result<(), String>),
}

/// The tunnel running on its own thread.
struct Engine {
    stop: Option<oneshot::Sender<()>>,
    messages: Receiver<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    fn start(options: client::Options, ctx: egui::Context) -> Self {
        let (tx, messages) = mpsc::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            let result = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    let events = tx.clone();
                    let wake = ctx.clone();
                    let result = runtime.block_on(client::run(
                        options,
                        move |event| {
                            let _ = events.send(Message::Event(event));
                            wake.request_repaint();
                        },
                        async {
                            let _ = stopped.await;
                        },
                    ));
                    // Dropping the runtime ends every task, which closes the
                    // adapter and removes its routes.
                    drop(runtime);
                    result.map_err(|e| format!("{e:#}"))
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Message::Ended(result));
            ctx.request_repaint();
        });
        Self {
            stop: Some(stop),
            messages,
            thread: Some(thread),
        }
    }

    fn ask_to_stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }

    fn finish(&mut self) {
        self.ask_to_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Idle,
    Connecting,
    Connected,
    Stopping,
}

pub struct App {
    settings: Settings,
    admin: bool,
    adapters: Vec<Adapter>,
    adapters_checked: Option<Instant>,
    engine: Option<Engine>,
    phase: Phase,
    links: Vec<LinkStats>,
    down: f64,
    up: f64,
    history: VecDeque<(f64, f64)>,
    log: VecDeque<String>,
    error: Option<String>,
    show_key: bool,
    /// Sample data for screenshots; never touches the network or the saved settings.
    demo: bool,
    /// Start connecting as soon as the window is up (`netbond-gui --connect`).
    connect_at_start: bool,
}

impl App {
    pub fn new(admin: bool) -> Self {
        Self {
            settings: Settings::load(),
            admin,
            adapters: Vec::new(),
            adapters_checked: None,
            engine: None,
            phase: Phase::Idle,
            links: Vec::new(),
            down: 0.0,
            up: 0.0,
            history: VecDeque::new(),
            log: VecDeque::new(),
            error: None,
            show_key: false,
            demo: false,
            connect_at_start: false,
        }
    }

    pub fn connect_at_start(mut self, yes: bool) -> Self {
        self.connect_at_start = yes;
        self
    }

    /// The connected screen with made-up numbers (`netbond-gui --demo`).
    pub fn demo(admin: bool) -> Self {
        let mut app = Self::new(admin);
        app.settings = Settings {
            server: "203.0.113.5:5151".into(),
            key: "0".repeat(64),
            ..Settings::default()
        };
        app.demo = true;
        app.phase = Phase::Connected;
        let link = |name: &str, state, ping_ms, down, up| LinkStats {
            name: name.into(),
            state,
            ping_ms,
            down,
            up,
        };
        app.links = vec![
            link("Wi-Fi", LinkState::Active, Some(23), 9.2, 4.1),
            link(
                "Ethernet 2 (phone USB)",
                LinkState::Active,
                Some(58),
                14.1,
                7.9,
            ),
            link("Ethernet", LinkState::Missing, None, 0.0, 0.0),
        ];
        app.down = 23.3;
        app.up = 12.0;
        app.history = (0..HISTORY)
            .map(|i| {
                let t = i as f64 / 6.0;
                let ramp = (i as f64 / 12.0).min(1.0);
                (
                    ramp * (21.0 + 3.0 * t.sin()),
                    ramp * (11.0 + 2.0 * (t * 1.3).cos()),
                )
            })
            .collect();
        app.log
            .push_back("Connected (first answer over Wi-Fi).".into());
        app
    }

    fn note(&mut self, text: String) {
        self.log.push_back(text);
        while self.log.len() > 100 {
            self.log.pop_front();
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        self.error = None;
        if self.settings.server.trim().is_empty() {
            self.error = Some("Type the address of your server first.".into());
            return;
        }
        let key = match netbond::crypto::parse_key(&self.settings.key) {
            Ok(key) => key,
            Err(e) => {
                self.error = Some(format!("{e}"));
                return;
            }
        };
        let Ok(dns) = self.settings.dns.trim().parse() else {
            self.error = Some("The DNS server must be an address like 1.1.1.1.".into());
            return;
        };
        if !self.settings.automatic && self.settings.chosen.is_empty() {
            self.error = Some("Tick at least one connection to use.".into());
            return;
        }
        if !self.demo {
            let _ = self.settings.save();
        }
        let options = client::Options {
            server: self.settings.server_address(),
            key,
            links: if self.settings.automatic {
                Vec::new()
            } else {
                self.settings.chosen.clone()
            },
            route_all: self.settings.route_all,
            dns,
        };
        self.links.clear();
        self.history.clear();
        (self.down, self.up) = (0.0, 0.0);
        self.engine = Some(Engine::start(options, ctx.clone()));
        self.phase = Phase::Connecting;
    }

    fn disconnect(&mut self) {
        if let Some(engine) = &mut self.engine {
            engine.ask_to_stop();
            self.phase = Phase::Stopping;
        }
    }

    fn poll(&mut self) {
        let mut ended = None;
        let mut incoming = Vec::new();
        if self.demo {
            return;
        }
        if let Some(engine) = &self.engine {
            loop {
                match engine.messages.try_recv() {
                    Ok(message) => incoming.push(message),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        ended = Some(Ok(()));
                        break;
                    }
                }
            }
        }
        for message in incoming {
            match message {
                Message::Event(Event::Log(text)) => self.note(text),
                Message::Event(Event::Connected) => {
                    if self.phase != Phase::Stopping {
                        self.phase = Phase::Connected;
                    }
                }
                Message::Event(Event::Waiting) => {
                    if self.phase != Phase::Stopping {
                        self.phase = Phase::Connecting;
                    }
                }
                Message::Event(Event::Stats { links, down, up }) => {
                    self.links = links;
                    (self.down, self.up) = (down, up);
                    self.history.push_back((down, up));
                    while self.history.len() > HISTORY {
                        self.history.pop_front();
                    }
                }
                Message::Ended(result) => ended = Some(result),
            }
        }
        if let Some(result) = ended {
            if let Some(mut engine) = self.engine.take() {
                engine.finish();
            }
            if let Err(e) = result {
                self.error = Some(e);
            }
            self.phase = Phase::Idle;
            (self.down, self.up) = (0.0, 0.0);
            self.links.clear();
        }
    }

    fn refresh_adapters(&mut self) {
        let due = self
            .adapters_checked
            .is_none_or(|t| t.elapsed() > Duration::from_secs(3));
        if due {
            self.adapters = net::adapters();
            self.adapters_checked = Some(Instant::now());
        }
    }

    fn status(&self) -> (&'static str, Color32) {
        match self.phase {
            Phase::Idle => ("Disconnected", GREY),
            Phase::Connecting => ("Connecting...", AMBER),
            Phase::Connected => ("Connected", GREEN),
            Phase::Stopping => ("Disconnecting...", AMBER),
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let (text, colour) = self.status();
        ui.horizontal(|ui| {
            ui.heading("netbond");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(text).color(colour).strong());
                let (dot, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 5.5, colour);
            });
        });
        ui.label(
            RichText::new("Joins your internet connections into one fast connection")
                .small()
                .weak(),
        );
    }

    fn connect_button(&mut self, ui: &mut egui::Ui) {
        let (label, enabled) = match self.phase {
            Phase::Idle => ("Connect", true),
            Phase::Connecting | Phase::Connected => ("Disconnect", true),
            Phase::Stopping => ("Disconnecting...", false),
        };
        let button = egui::Button::new(
            RichText::new(label)
                .size(18.0)
                .strong()
                .color(Color32::WHITE),
        )
        .min_size(egui::vec2(ui.available_width(), 44.0))
        .fill(if self.phase == Phase::Idle {
            Color32::from_rgb(15, 118, 110)
        } else {
            Color32::from_rgb(120, 60, 60)
        });
        if ui.add_enabled(enabled, button).clicked() {
            if self.phase == Phase::Idle {
                self.connect(ui.ctx());
            } else {
                self.disconnect();
            }
        }
        if !self.admin && self.phase == Phase::Idle {
            ui.colored_label(
                AMBER,
                "Not running as administrator. Close this window and start netbond again, then choose Yes when Windows asks.",
            );
        }
        if let Some(error) = &self.error {
            ui.colored_label(Color32::from_rgb(235, 100, 100), error);
        }
    }

    fn speeds(&self, ui: &mut egui::Ui) {
        ui.columns(2, |columns| {
            for (column, (value, name, colour)) in columns
                .iter_mut()
                .zip([(self.down, "Download", TEAL), (self.up, "Upload", BLUE)])
            {
                column.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(format!("{value:.1}"))
                            .size(38.0)
                            .strong()
                            .color(colour),
                    );
                    ui.label(RichText::new(format!("Mbps {name}")).weak());
                });
            }
        });
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 70.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6.0, ui.visuals().extreme_bg_color);
        let top = self
            .history
            .iter()
            .flat_map(|(d, u)| [*d, *u])
            .fold(1.0_f64, f64::max);
        for (colour, pick) in [
            (TEAL, (|s: &(f64, f64)| s.0) as fn(&(f64, f64)) -> f64),
            (BLUE, |s: &(f64, f64)| s.1),
        ] {
            let points: Vec<egui::Pos2> = self
                .history
                .iter()
                .enumerate()
                .map(|(i, sample)| {
                    let x = rect.left() + rect.width() * i as f32 / (HISTORY - 1) as f32;
                    let y =
                        rect.bottom() - 6.0 - (rect.height() - 12.0) * (pick(sample) / top) as f32;
                    egui::pos2(x, y)
                })
                .collect();
            if points.len() > 1 {
                painter.add(egui::Shape::line(points, Stroke::new(1.8, colour)));
            }
        }
        painter.text(
            rect.left_top() + egui::vec2(8.0, 4.0),
            egui::Align2::LEFT_TOP,
            format!("{top:.0} Mbps"),
            egui::FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
    }

    fn connections(&self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Connections").strong());
        if self.links.is_empty() {
            ui.label(
                RichText::new(if self.phase == Phase::Idle {
                    "They appear here when you connect."
                } else {
                    "Waiting for the server ..."
                })
                .weak(),
            );
            return;
        }
        let top = self
            .links
            .iter()
            .map(|l| l.down + l.up)
            .fold(1.0_f64, f64::max);
        for link in &self.links {
            let (colour, state) = match link.state {
                LinkState::Active => (GREEN, String::new()),
                LinkState::Silent => (AMBER, "no answer".to_string()),
                LinkState::Missing => (GREY, "not connected".to_string()),
            };
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (dot, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.5, colour);
                    ui.label(RichText::new(&link.name).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if link.state == LinkState::Active {
                            ui.label(format!(
                                "{} ms   down {:.1}   up {:.1}",
                                link.ping_ms.unwrap_or(0),
                                link.down,
                                link.up
                            ));
                        } else {
                            ui.label(RichText::new(state).color(colour));
                        }
                    });
                });
                ui.add(
                    egui::ProgressBar::new(((link.down + link.up) / top) as f32)
                        .desired_height(5.0)
                        .fill(TEAL),
                );
            });
        }
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        self.refresh_adapters();
        let editable = self.phase == Phase::Idle;
        egui::CollapsingHeader::new(RichText::new("Settings").strong())
            .default_open(self.settings.server.is_empty() || self.settings.key.is_empty())
            .show(ui, |ui| {
                ui.add_enabled_ui(editable, |ui| {
                    egui::Grid::new("settings")
                        .num_columns(2)
                        .spacing([10.0, 8.0])
                        .show(ui, |ui| {
                            ui.label("Server");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.server)
                                    .hint_text("203.0.113.5:5151")
                                    .desired_width(f32::INFINITY),
                            );
                            ui.end_row();

                            ui.label("Key");
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.key)
                                        .password(!self.show_key)
                                        .hint_text("64 characters from the server")
                                        .desired_width(ui.available_width() - 60.0),
                                );
                                ui.checkbox(&mut self.show_key, "Show");
                            });
                            ui.end_row();
                        });
                    ui.add_space(4.0);
                    ui.checkbox(
                        &mut self.settings.route_all,
                        "Send all my internet traffic through netbond",
                    );
                    ui.add_space(4.0);
                    ui.radio_value(
                        &mut self.settings.automatic,
                        true,
                        "Use every connection that has internet (recommended)",
                    );
                    ui.radio_value(&mut self.settings.automatic, false, "Let me choose");
                    if !self.settings.automatic {
                        for adapter in &self.adapters {
                            let mut on = self.settings.chosen.contains(&adapter.name);
                            let note = match (adapter.up, adapter.gateway) {
                                (false, _) => "  (down)",
                                (true, None) => "  (no internet of its own)",
                                _ => "",
                            };
                            if ui
                                .checkbox(&mut on, format!("{}{note}", adapter.name))
                                .changed()
                            {
                                self.settings.chosen.retain(|n| n != &adapter.name);
                                if on {
                                    self.settings.chosen.push(adapter.name.clone());
                                }
                            }
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label("DNS server");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.dns).desired_width(110.0),
                        );
                    });
                });
            });
    }

    fn log_panel(&self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(RichText::new("Log").strong()).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(110.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for line in &self.log {
                        ui.label(RichText::new(line).monospace().small());
                    }
                });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if std::mem::take(&mut self.connect_at_start) {
            self.connect(ui.ctx());
        }
        self.poll();
        if self.engine.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.header(ui);
                ui.add_space(10.0);
                self.connect_button(ui);
                ui.add_space(14.0);
                self.speeds(ui);
                ui.add_space(14.0);
                self.connections(ui);
                ui.add_space(14.0);
                self.settings_panel(ui);
                ui.add_space(6.0);
                self.log_panel(ui);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.hyperlink_to(
                        "Help and source code",
                        "https://github.com/nooblk-98/netbond",
                    );
                    ui.label(
                        RichText::new(format!("version {}", env!("CARGO_PKG_VERSION"))).weak(),
                    );
                });
            });
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Give the internet back before the window disappears.
        if let Some(mut engine) = self.engine.take() {
            engine.finish();
        }
        if !self.demo {
            let _ = self.settings.save();
        }
    }
}
