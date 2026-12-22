use crate::*;

/// "192.168.1.5:37145", "phone.local:5555" or "[fe80::1]:5555": a host, a colon and a port
/// number. An IPv6 host needs its brackets, and a web address is not a host.
pub(crate) fn valid_addr(addr: &str) -> bool {
    addr.rsplit_once(':').is_some_and(|(host, port)| {
        let host_ok = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            Some(v6) => !v6.is_empty() && v6.chars().all(|c| c.is_ascii_hexdigit() || c == ':'),
            None => !host.is_empty() && !host.contains([' ', ':', '/', '[', ']']),
        };
        host_ok && port.parse::<u16>().is_ok_and(|p| p > 0)
    })
}

/// A Wi-Fi answer counts only for the latest request: a late one from an earlier QR code or
/// pairing must not hide a new code or end a pairing that is still running.
pub(crate) fn wifi_answer_counts(asked: u64, latest: u64) -> bool {
    asked == latest
}

/// The QR code with its 4-module quiet border, black on white in both themes so phone cameras
/// read it.
pub(crate) fn qr_image(ui: &mut egui::Ui, qr: &qrcodegen::QrCode) {
    let n = qr.size() + 8;
    let px = (ui.available_width() / n as f32).floor().clamp(2.0, 5.0);
    let (rect, response) = ui.allocate_exact_size(vec2(px, px) * n as f32, egui::Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Image,
            true,
            tr("QR code to scan with the phone"),
        )
    });
    let p = ui.painter();
    let origin = rect.min.round();
    p.rect_filled(rect, 0, Color32::WHITE);
    for y in 0..qr.size() {
        for x in 0..qr.size() {
            if qr.get_module(x, y) {
                let at = origin + vec2((x + 4) as f32, (y + 4) as f32) * px;
                p.rect_filled(Rect::from_min_size(at, vec2(px, px)), 0, Color32::BLACK);
            }
        }
    }
}

impl App {
    pub(crate) fn run_wifi(&mut self, args: Vec<String>) {
        self.stop_qr();
        self.wifi_working = true;
        self.wifi_msg = None;
        self.wifi_req += 1;
        let asked = self.wifi_req;
        self.later(
            move || {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                phone::wifi(&args)
            },
            move |app, r| {
                if wifi_answer_counts(asked, app.wifi_req) {
                    app.wifi_working = false;
                    app.wifi_msg = Some(r.and_then(|r| r));
                }
            },
        );
    }

    /// Shows a new QR code and waits in the background for the phone to scan it.
    pub(crate) fn show_qr(&mut self) {
        let (name, password, text) = phone::qr_code();
        self.qr = qrcodegen::QrCode::encode_text(&text, qrcodegen::QrCodeEcc::Medium).ok();
        self.wifi_msg = None;
        self.wifi_req += 1;
        let asked = self.wifi_req;
        let id = phone::QR_WAIT.fetch_add(1, Ordering::Relaxed) + 1;
        self.later(
            move || phone::qr_pair(&name, &password, id),
            move |app, r| {
                let r = match r {
                    Ok(None) => return,
                    Ok(Some(r)) => r,
                    Err(e) => Err(e),
                };
                if wifi_answer_counts(asked, app.wifi_req) {
                    app.qr = None;
                    app.wifi_msg = Some(r);
                }
            },
        );
    }

    pub(crate) fn stop_qr(&mut self) {
        if self.qr.take().is_some() {
            phone::QR_WAIT.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn wifi_dialog(&mut self, ctx: &egui::Context, t: &Tokens) {
        if dialog(
            ctx,
            "wifi",
            tr("Connect over Wi-Fi"),
            400.0,
            tr("Close"),
            |ui| self.wifi(ui, t),
        ) {
            self.close_wifi();
        }
    }

    /// Closes the Wi-Fi dialog. A pairing code typed and not used is not kept, nor the box's
    /// undo steps, which hold it too.
    fn close_wifi(&mut self) {
        self.wifi_open = false;
        self.stop_qr();
        self.pair_code.clear();
        super::restore_tab::forget_typing(&self.ctx);
    }

    /// What to ask adb to pair with, from the boxes, or None when they are not filled in right
    /// (said in the dialog). The code is used once, then cleared from the box.
    fn pair_args(&mut self) -> Option<Vec<String>> {
        let addr = self.pair_addr.trim().to_string();
        let code = self.pair_code.trim().to_string();
        if valid_addr(&addr) && code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) {
            self.pair_code.clear();
            super::restore_tab::forget_typing(&self.ctx);
            Some(vec!["pair".into(), addr, code])
        } else {
            self.wifi_msg = Some(Err(tr(
                "Type the address with its port, like 192.168.1.5:37145, and the 6-digit code.",
            )
            .into()));
            None
        }
    }

    pub(crate) fn wifi(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let muted = |s: &str| RichText::new(s).color(t.muted);
        ui.label(muted(tr("The phone and this computer must be on the same Wi-Fi. On the phone, open Settings, Developer options, Wireless debugging.")));
        ui.add_space(12.0);
        ui.label(RichText::new(tr("1. Pair (first time only)")).font(semibold(14.0)));
        let working = self.wifi_working;
        if let Some(qr) = &self.qr {
            ui.label(muted(tr("Tap Pair device with QR code and scan this.")));
            qr_image(ui, qr);
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(tr("Waiting for the phone to scan the code…"));
            });
        } else if ui
            .add_enabled(!working, egui::Button::new(tr("Show QR code")))
            .clicked()
        {
            self.show_qr();
        }
        ui.add_space(8.0);
        ui.label(muted(tr(
            "Or tap Pair device with pairing code, then type what it shows.",
        )));
        let mut fields = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                let label = ui.label(muted(tr("IP address and port")));
                ui.add(
                    egui::TextEdit::singleline(&mut self.pair_addr)
                        .hint_text("192.168.1.5:37145")
                        .desired_width(170.0),
                )
                .labelled_by(label.id);
            });
            ui.vertical(|ui| {
                let label = ui.label(muted(tr("Pairing code")));
                ui.add(
                    egui::TextEdit::singleline(&mut self.pair_code)
                        .hint_text("123456")
                        .desired_width(90.0),
                )
                .labelled_by(label.id);
            });
        };
        // Side by side only when both fit; squeezed, the code's label wrapped and its box sat lower.
        if ui.available_width() >= 280.0 {
            ui.horizontal(fields);
        } else {
            fields(ui);
        }
        if ui
            .add_enabled(!working, egui::Button::new(tr("Pair")))
            .clicked()
            && let Some(args) = self.pair_args()
        {
            self.run_wifi(args);
        }
        ui.add_space(12.0);
        ui.label(RichText::new(tr("2. Connect")).font(semibold(14.0)));
        ui.label(muted(tr(
            "Type the IP address and port shown at the top of the Wireless debugging screen.",
        )));
        ui.add(
            egui::TextEdit::singleline(&mut self.connect_addr)
                .hint_text("192.168.1.5:41235")
                .desired_width(f32::INFINITY),
        )
        .accessible_name(tr("IP address and port to connect to"));
        if ui
            .add_enabled(!working, egui::Button::new(tr("Connect")))
            .clicked()
        {
            let addr = self.connect_addr.trim().to_string();
            if valid_addr(&addr) {
                self.run_wifi(vec!["connect".into(), addr]);
            } else {
                self.wifi_msg = Some(Err(tr(
                    "Type the address with its port, like 192.168.1.5:41235.",
                )
                .into()));
            }
        }
        match &self.wifi_msg {
            _ if working => {
                ui.label(tr("Working…"));
            }
            Some(Ok(m)) => {
                ui.label(translate(m));
            }
            Some(Err(m)) => {
                ui.label(RichText::new(translate(m)).color(t.error));
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn checks_wifi_addresses() {
        assert!(super::valid_addr("192.168.1.5:37145"));
        assert!(super::valid_addr("phone.local:5555"));
        assert!(!super::valid_addr("192.168.1.5:"));
        assert!(!super::valid_addr(":5555"));
        assert!(!super::valid_addr("192.168.1.5"));
        assert!(!super::valid_addr("192.168.1.5:99999"));
        assert!(!super::valid_addr("192.168.1.5:0"));
        assert!(super::valid_addr("[fe80::1]:5555"));
        assert!(!super::valid_addr("fe80::1"), "IPv6 needs its brackets");
        assert!(
            !super::valid_addr("fe80::1:5555"),
            "IPv6 needs its brackets"
        );
        assert!(!super::valid_addr("http://1.2.3.4:5555"));
    }

    #[test]
    fn the_pairing_code_is_not_kept_after_use_or_when_the_dialog_closes() {
        let mut app = crate::App::with(
            crate::egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.pair_addr = "192.168.1.5:37145".into();
        app.pair_code = "123456".into();

        let args = app.pair_args();
        assert_eq!(args.unwrap()[2], "123456");
        assert!(app.pair_code.is_empty());

        app.wifi_open = true;
        app.pair_code = "654321".into();
        app.close_wifi();
        assert!(app.pair_code.is_empty() && !app.wifi_open);

        // A code typed wrong stays, to be put right.
        app.pair_code = "12345".into();
        assert!(app.pair_args().is_none());
        assert_eq!(app.pair_code, "12345");
    }

    #[test]
    fn a_late_wifi_answer_is_dropped() {
        assert!(super::wifi_answer_counts(3, 3));
        assert!(!super::wifi_answer_counts(2, 3));
    }
}
