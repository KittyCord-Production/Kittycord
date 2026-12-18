use crate::core::{Image, Kind, StringHit};
use eframe::egui;

pub fn run(path: Option<String>) {
    let options = eframe::NativeOptions::default();
    let _ = eframe::run_native(
        "kittycord-devkit",
        options,
        Box::new(move |_cc| Ok(Box::new(App::new(path)) as Box<dyn eframe::App>)),
    );
}

struct App {
    path: String,
    image: Option<Image>,
    status: String,
    min_len: usize,
    utf16: bool,
    data_only: bool,
    query: String,
    strings: Vec<StringHit>,
    filtered: Vec<usize>,
    last_filter: (String, usize, bool),
    selected: Option<usize>,
    xrefs: Vec<u64>,
    sig_va: String,
    sig_len: usize,
    sig_out: String,
    find_pat: String,
    find_out: String,
    dis_va: String,
    dis_count: usize,
    dis_out: String,
}

impl App {
    fn new(path: Option<String>) -> App {
        let mut app = App {
            path: path.clone().unwrap_or_default(),
            image: None,
            status: "no image loaded".into(),
            min_len: 6,
            utf16: false,
            data_only: true,
            query: String::new(),
            strings: Vec::new(),
            filtered: Vec::new(),
            last_filter: (String::new(), 0, false),
            selected: None,
            xrefs: Vec::new(),
            sig_va: String::new(),
            sig_len: 24,
            sig_out: String::new(),
            find_pat: String::new(),
            find_out: String::new(),
            dis_va: String::new(),
            dis_count: 16,
            dis_out: String::new(),
        };
        if path.is_some() {
            app.load();
        }
        app
    }

    fn load(&mut self) {
        match Image::load(&self.path) {
            Ok(img) => {
                self.strings = img.strings(self.min_len, self.utf16, self.data_only);
                let t = img.text();
                self.status = match t {
                    Some(t) => format!(
                        "base {:#x}  .text {:#x}..{:#x}  {} strings",
                        img.image_base,
                        t.va,
                        t.va + t.rsize as u64,
                        self.strings.len()
                    ),
                    None => format!("base {:#x}  no .text  {} strings", img.image_base, self.strings.len()),
                };
                self.image = Some(img);
                self.selected = None;
                self.xrefs.clear();
                self.last_filter = ("\0".into(), 0, false);
            }
            Err(e) => self.status = e,
        }
    }

    fn refilter(&mut self) {
        let key = (self.query.to_lowercase(), self.min_len, self.utf16);
        if key == self.last_filter {
            return;
        }
        self.filtered.clear();
        for (i, h) in self.strings.iter().enumerate() {
            if key.0.is_empty() || h.text.to_lowercase().contains(&key.0) {
                self.filtered.push(i);
                if self.filtered.len() >= 5000 {
                    break;
                }
            }
        }
        self.last_filter = key;
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("PE");
                ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(420.0));
                if ui.button("Load").clicked() {
                    self.load();
                }
                ui.separator();
                ui.label(&self.status);
            });
        });

        egui::SidePanel::left("strings")
            .resizable(true)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("filter");
                    ui.add(egui::TextEdit::singleline(&mut self.query).desired_width(220.0));
                    ui.label("min");
                    let mut changed = ui.add(egui::DragValue::new(&mut self.min_len)).changed();
                    changed |= ui.checkbox(&mut self.utf16, "utf16").changed();
                    changed |= ui.checkbox(&mut self.data_only, "data only").changed();
                    if changed && self.image.is_some() {
                        let img = self.image.take().unwrap();
                        self.strings = img.strings(self.min_len, self.utf16, self.data_only);
                        self.image = Some(img);
                        self.last_filter = ("\0".into(), 0, false);
                    }
                });
                self.refilter();
                ui.label(format!("{} shown (cap 5000)", self.filtered.len()));
                ui.separator();
                let rows: Vec<usize> = self.filtered.clone();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for &i in &rows {
                        let va_opt = self.strings[i].va;
                        let va = va_opt.map(|v| format!("{v:08x}")).unwrap_or_else(|| "--------".into());
                        let k = if self.strings[i].kind == Kind::Utf16 { "w" } else { "a" };
                        let t: String = self.strings[i].text.chars().take(80).collect();
                        let label = format!("{va} {k} {t}");
                        if ui.selectable_label(self.selected == Some(i), label).clicked() {
                            self.selected = Some(i);
                            self.xrefs = match (self.image.as_ref(), va_opt) {
                                (Some(img), Some(va)) => img.lea_refs(va),
                                _ => Vec::new(),
                            };
                        }
                    }
                });
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                if let Some(i) = self.selected {
                    let off = self.strings[i].off;
                    let va_opt = self.strings[i].va;
                    let text = self.strings[i].text.clone();
                    ui.heading("selected string");
                    ui.monospace(format!(
                        "off {:#x}   va {}",
                        off,
                        va_opt.map(|v| format!("{v:#x}")).unwrap_or_else(|| "-".into())
                    ));
                    ui.monospace(&text);
                    if let Some(va) = va_opt {
                        if ui.button("make sig here").clicked() {
                            self.sig_va = format!("{va:#x}");
                        }
                    }
                    ui.label(format!("{} rip-relative ref(s):", self.xrefs.len()));
                    let refs: String = self.xrefs.iter().take(64).map(|v| format!("{v:#x}\n")).collect();
                    ui.monospace(refs);
                    ui.separator();
                }

                ui.heading("signature");
                ui.horizontal(|ui| {
                    ui.label("va");
                    ui.add(egui::TextEdit::singleline(&mut self.sig_va).desired_width(140.0));
                    ui.label("len");
                    ui.add(egui::DragValue::new(&mut self.sig_len));
                    if ui.button("make").clicked() {
                        self.sig_out = match (self.image.as_ref(), parse_addr(&self.sig_va)) {
                            (Some(img), Some(va)) => match img.make_sig(va, self.sig_len) {
                                Ok(s) => format!("matches {}\n{}\n\n{}", s.matches, s.ida(), s.rust()),
                                Err(e) => e,
                            },
                            (None, _) => "load an image first".into(),
                            _ => "bad va".into(),
                        };
                    }
                });
                ui.add(
                    egui::TextEdit::multiline(&mut self.sig_out)
                        .code_editor()
                        .desired_rows(5)
                        .desired_width(f32::INFINITY),
                );
                ui.separator();

                ui.heading("find signature");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.find_pat)
                            .desired_width(360.0)
                            .hint_text("48 8B ?? ?? C3"),
                    );
                    if ui.button("find").clicked() {
                        self.find_out = match self.image.as_ref() {
                            Some(img) => match img.find_sig(&self.find_pat) {
                                Ok(h) => {
                                    let shown: String = h.iter().take(64).map(|v| format!("{v:#x}\n")).collect();
                                    format!("{} match(es)\n{}", h.len(), shown)
                                }
                                Err(e) => e,
                            },
                            None => "load an image first".into(),
                        };
                    }
                });
                ui.add(
                    egui::TextEdit::multiline(&mut self.find_out)
                        .code_editor()
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                );
                ui.separator();

                ui.heading("disassemble");
                ui.horizontal(|ui| {
                    ui.label("va");
                    ui.add(egui::TextEdit::singleline(&mut self.dis_va).desired_width(140.0));
                    ui.label("count");
                    ui.add(egui::DragValue::new(&mut self.dis_count));
                    if ui.button("go").clicked() {
                        self.dis_out = match (self.image.as_ref(), parse_addr(&self.dis_va)) {
                            (Some(img), Some(va)) => img.disasm(va, self.dis_count).unwrap_or_else(|e| e),
                            (None, _) => "load an image first".into(),
                            _ => "bad va".into(),
                        };
                    }
                });
                ui.add(
                    egui::TextEdit::multiline(&mut self.dis_out)
                        .code_editor()
                        .desired_rows(12)
                        .desired_width(f32::INFINITY),
                );
            });
        });
    }
}

fn parse_addr(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        u64::from_str_radix(s, 16).ok()
    }
}
