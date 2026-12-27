//! Giao diện.

use std::sync::Arc;
use std::time::{Duration, Instant};

use android_activity::AndroidApp;
use eframe::egui;

use crate::device::{open_settings, open_url, read_stats};
use crate::framegen::FrameGen;
use crate::model::{advice, thermal_label, Stats};

const REFRESH: Duration = Duration::from_secs(2);
const GB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Clone, Copy, PartialEq)]
enum AppTab {
    Monitor,
    FrameGen,
}

pub struct MonitorApp {
    android: AndroidApp,
    stats: Stats,
    last_read: Instant,
    framegen: FrameGen,
    active_tab: AppTab,
}

impl MonitorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, android: AndroidApp) -> Self {
        load_system_font(&cc.egui_ctx);
        configure_visuals(&cc.egui_ctx);
        let stats = read_stats(&android);
        Self {
            android,
            stats,
            last_read: Instant::now(),
            framegen: FrameGen::new(),
            active_tab: AppTab::Monitor,
        }
    }
}

/// Dùng Roboto có sẵn trên máy để hiển thị đủ dấu tiếng Việt.
fn load_system_font(ctx: &egui::Context) {
    let Ok(bytes) = std::fs::read("/system/fonts/Roboto-Regular.ttf") else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("roboto".into(), Arc::new(egui::FontData::from_owned(bytes)));
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "roboto".into());
    ctx.set_fonts(fonts);
}

fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = egui::Color32::from_rgb(7, 10, 16);
    visuals.window_fill = egui::Color32::from_rgb(10, 14, 22);
    visuals.extreme_bg_color = egui::Color32::from_rgb(3, 6, 10);
    ctx.set_visuals(visuals);
}

fn card(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.strong(title);
        content(ui);
    });
    ui.add_space(8.0);
}

fn gaming_card(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style())
        .stroke(egui::Stroke::new(
            1.3,
            egui::Color32::from_rgb(0, 255, 179),
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong(title);
            content(ui);
        });
    ui.add_space(10.0);
}

impl MonitorApp {
    fn framegen_ui(&mut self, ui: &mut egui::Ui) {
        gaming_card(ui, "FRAMEGEN // GRAPHICS", |ui| {
            ui.label("LOGO / BANNER");
            ui.label("Khung giữ chỗ cho banner hoặc logo đồ họa");
        });

        gaming_card(ui, "Điều khiển", |ui| {
            ui.horizontal(|ui| {
                let enabled = self.framegen.enabled();
                if ui.selectable_label(!enabled, "OFF").clicked() {
                    self.framegen.set_enabled(&self.android, false);
                }
                if ui.selectable_label(enabled, "ON").clicked() {
                    self.framegen.set_enabled(&self.android, true);
                }
            });
            ui.label(self.framegen.status());

            ui.separator();
            ui.label("Tỷ lệ khung hình");
            let mut selected = self.framegen.multiplier();
            ui.horizontal(|ui| {
                if ui.selectable_label(selected == 2.0, "2X").clicked() {
                    selected = 2.0;
                }
                if ui.selectable_label(selected == 3.0, "3X").clicked() {
                    selected = 3.0;
                }
                ui.label(format!("{selected}X"));
            });

            // Thermal Guard: tự động hạ từ 3X xuống 2X khi nhiệt độ thiết bị
            // (đọc từ src/device.rs) vượt ngưỡng cài đặt.
            let s = &self.stats;
            let thermal_hot = s
                .thermal_status
                .map_or(false, |t| t >= 2)
                || s.battery_temp_c.map_or(false, |t| t >= 40.0);
            let final_mult = if thermal_hot && selected == 3.0 { 2.0 } else { selected };
            self.framegen.set_multiplier(final_mult);

            if thermal_hot {
                ui.label("🌡️ Thermal Guard: đang giảm xuống 2X vì thiết bị đang nóng.");
            }

            let mut sharpness = self.framegen.sharpness();
            ui.add(
                egui::Slider::new(&mut sharpness, 0.0..=1.0)
                    .text("Sharpness")
                    .show_value(true),
            );
            self.framegen.set_sharpness(sharpness);

            let mut motion = self.framegen.motion_threshold();
            ui.add(
                egui::Slider::new(&mut motion, 0.0..=255.0)
                    .text("Motion Threshold")
                    .show_value(true),
            );
            self.framegen.set_motion_threshold(motion);
        });

        gaming_card(ui, "HUD / OVERLAY", |ui| {
            ui.label(self.framegen.hud_text());
            ui.label(format!(
                "Base FPS: {:.0} | Generated FPS: {:.0} | Latency: {:.1} ms",
                self.framegen.base_fps(),
                self.framegen.generated_fps(),
                self.framegen.latency_ms()
            ));
        });

        gaming_card(ui, "HỖ TRỢ PHÁT TRIỂN", |ui| {
            ui.label("Thích ứng dụng? Mời dev một ly cà phê:");
            let button = egui::Button::new("Support Dev (Ko-fi / Buy Me a Coffee)")
                .min_size(egui::vec2(ui.available_width(), 36.0));
            if ui.add(button).clicked() {
                open_url(&self.android, "https://ko-fi.com/rustgamemonitor");
            }
        });
    }

    fn monitor_ui(&mut self, ui: &mut egui::Ui) {
        let s = &self.stats;
        card(ui, "Pin", |ui| {
            match s.battery_percent {
                Some(p) => {
                    let state = if s.charging { " (đang sạc)" } else { "" };
                    ui.add(
                        egui::ProgressBar::new(f32::from(p) / 100.0)
                            .text(format!("{p}%{state}")),
                    );
                }
                None => {
                    ui.label("Không đọc được");
                }
            }
            if let Some(t) = s.battery_temp_c {
                ui.label(format!("Nhiệt độ pin: {t:.1} °C"));
            }
        });

        card(ui, "RAM", |ui| {
            if s.ram_total == 0 {
                ui.label("Không đọc được");
                return;
            }
            ui.add(egui::ProgressBar::new(s.ram_used_ratio()).show_percentage());
            ui.label(format!(
                "Còn trống {:.1} / {:.1} GB",
                s.ram_available as f64 / GB,
                s.ram_total as f64 / GB
            ));
        });

        card(ui, "Hệ thống", |ui| {
            let thermal = s.thermal_status.map_or("Không hỗ trợ", thermal_label);
            ui.label(format!("Mức nhiệt: {thermal}"));
            if let Some(hz) = s.refresh_rate {
                ui.label(format!("Tần số quét màn hình: {hz:.0} Hz"));
            }
            let saver = if s.power_save { "Đang bật" } else { "Tắt" };
            ui.label(format!("Tiết kiệm pin: {saver}"));
        });

        card(ui, "Trước khi chơi", |ui| {
            let tips = advice(s);
            if tips.is_empty() {
                ui.label("Không phát hiện vấn đề nào.");
            }
            for tip in tips {
                ui.label(format!("• {tip}"));
            }
        });

        for (label, action) in [
            (
                "Cài đặt tiết kiệm pin",
                "android.settings.BATTERY_SAVER_SETTINGS",
            ),
            ("Cài đặt màn hình", "android.settings.DISPLAY_SETTINGS"),
        ] {
            let button =
                egui::Button::new(label).min_size(egui::vec2(ui.available_width(), 48.0));
            if ui.add(button).clicked() {
                open_settings(&self.android, action);
            }
        }
    }
}

impl eframe::App for MonitorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.last_read.elapsed() >= REFRESH {
            self.stats = read_stats(&self.android);
            self.last_read = Instant::now();
        }
        self.framegen.poll_capture(&self.android);
        if self.framegen.enabled() {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(REFRESH);
        }

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(32.0); // chừa chỗ cho thanh trạng thái
                ui.heading("Rust Game Monitor");
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(self.active_tab == AppTab::Monitor, "Monitor")
                        .clicked()
                    {
                        self.active_tab = AppTab::Monitor;
                    }
                    if ui
                        .selectable_label(self.active_tab == AppTab::FrameGen, "FrameGen")
                        .clicked()
                    {
                        self.active_tab = AppTab::FrameGen;
                    }
                });
                ui.separator();

                match self.active_tab {
                    AppTab::Monitor => self.monitor_ui(ui),
                    AppTab::FrameGen => self.framegen_ui(ui),
                }
            });
        });
    }
}
