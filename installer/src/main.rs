#![windows_subsystem = "windows"]
//! Speedf Setup: installs for the current user (no administrator rights)
//! into %LOCALAPPDATA%\Programs\Speedf, adds Start menu and desktop
//! shortcuts, registers Speedf for PDF files ("Open with" and Default
//! apps) and adds an entry to Settings › Installed apps. `/uninstall` (what
//! Installed apps runs) removes all of it again.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, RichText};
use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, SHChangeNotify, SHGetKnownFolderPath, ShellLink, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));
const VERSION: &str = env!("SPEEDF_VERSION");
const APP: &str = "Speedf";
const EXE: &str = "speedf.exe";
const UNINSTALLER: &str = "uninstall.exe";
const PROG_ID: &str = "Speedf.Document";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Speedf";
const CAPABILITIES: &str = r"Software\Speedf\Capabilities";
const ACCENT: Color32 = Color32::from_rgb(232, 88, 42);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

type Res<T> = Result<T, String>;

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn default_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
    base.join("Programs").join(APP)
}

fn known_folder(id: &windows::core::GUID) -> Res<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(e)?;
        let s = p.to_string().map_err(e);
        CoTaskMemFree(Some(p.0 as _));
        Ok(PathBuf::from(s?))
    }
}

fn start_menu_link() -> Res<PathBuf> {
    Ok(known_folder(&FOLDERID_Programs)?.join(format!("{APP}.lnk")))
}

fn desktop_link() -> Res<PathBuf> {
    Ok(known_folder(&FOLDERID_Desktop)?.join(format!("{APP}.lnk")))
}

fn make_link(link: &Path, target: &Path, dir: &Path) -> Res<()> {
    unsafe {
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(e)?;
        sl.SetPath(&HSTRING::from(target.as_os_str())).map_err(e)?;
        sl.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).map_err(e)?;
        sl.SetDescription(&HSTRING::from("View and edit PDF files")).map_err(e)?;
        sl.SetIconLocation(&HSTRING::from(target.as_os_str()), 0).map_err(e)?;
        sl.cast::<IPersistFile>().map_err(e)?.Save(&HSTRING::from(link.as_os_str()), true).map_err(e)?;
    }
    Ok(())
}

/// Where an earlier install put the app, if any.
fn installed_dir() -> Option<PathBuf> {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY).ok()?;
    key.get_value::<String, _>("InstallLocation").ok().map(PathBuf::from)
}

struct Options {
    dir: PathBuf,
    desktop: bool,
    register: bool,
}

fn install(o: &Options) -> Res<()> {
    std::fs::create_dir_all(&o.dir).map_err(|err| format!("Cannot create {}: {err}", o.dir.display()))?;

    // Files.
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(PAYLOAD)).map_err(e)?;
    let mut size = 0u64;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(e)?;
        let Some(name) = f.enclosed_name() else { continue };
        let dest = o.dir.join(name);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(e)?;
        }
        let mut data = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut data).map_err(e)?;
        size += data.len() as u64;
        std::fs::write(&dest, &data).map_err(|err| {
            if err.raw_os_error() == Some(32) {
                format!("{APP} is running. Close it and click Install again.")
            } else {
                format!("Cannot write {}: {err}", dest.display())
            }
        })?;
    }
    let me = std::env::current_exe().map_err(e)?;
    let uninstaller = o.dir.join(UNINSTALLER);
    if me != uninstaller {
        std::fs::copy(&me, &uninstaller).map_err(e)?;
    }
    let exe = o.dir.join(EXE);
    let exe_s = exe.display().to_string();

    // Shortcuts.
    make_link(&start_menu_link()?, &exe, &o.dir)?;
    let desk = desktop_link()?;
    if o.desktop {
        make_link(&desk, &exe, &o.dir)?;
    } else {
        let _ = std::fs::remove_file(desk);
    }

    // Settings › Installed apps.
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (k, _) = hkcu.create_subkey(UNINSTALL_KEY).map_err(e)?;
    k.set_value("DisplayName", &APP).map_err(e)?;
    k.set_value("DisplayVersion", &VERSION).map_err(e)?;
    k.set_value("Publisher", &APP).map_err(e)?;
    k.set_value("DisplayIcon", &format!("{exe_s},0")).map_err(e)?;
    k.set_value("InstallLocation", &o.dir.display().to_string()).map_err(e)?;
    k.set_value("UninstallString", &format!("\"{}\" /uninstall", uninstaller.display())).map_err(e)?;
    k.set_value("QuietUninstallString", &format!("\"{}\" /uninstall /quiet", uninstaller.display())).map_err(e)?;
    k.set_value("NoModify", &1u32).map_err(e)?;
    k.set_value("NoRepair", &1u32).map_err(e)?;
    k.set_value("EstimatedSize", &((size / 1024) as u32)).map_err(e)?;

    // PDF files: "Open with" and Settings › Default apps.
    unregister_files();
    if o.register {
        let classes = r"Software\Classes";
        let (p, _) = hkcu.create_subkey(format!(r"{classes}\{PROG_ID}")).map_err(e)?;
        p.set_value("", &"PDF Document").map_err(e)?;
        p.set_value("FriendlyTypeName", &"PDF Document").map_err(e)?;
        hkcu.create_subkey(format!(r"{classes}\{PROG_ID}\DefaultIcon")).map_err(e)?.0.set_value("", &format!("{exe_s},0")).map_err(e)?;
        hkcu.create_subkey(format!(r"{classes}\{PROG_ID}\shell\open\command"))
            .map_err(e)?
            .0
            .set_value("", &format!("\"{exe_s}\" \"%1\""))
            .map_err(e)?;
        hkcu.create_subkey(format!(r"{classes}\.pdf\OpenWithProgids")).map_err(e)?.0.set_value(PROG_ID, &"").map_err(e)?;
        let (a, _) = hkcu.create_subkey(format!(r"{classes}\Applications\{EXE}")).map_err(e)?;
        a.set_value("FriendlyAppName", &APP).map_err(e)?;
        hkcu.create_subkey(format!(r"{classes}\Applications\{EXE}\SupportedTypes")).map_err(e)?.0.set_value(".pdf", &"").map_err(e)?;
        hkcu.create_subkey(format!(r"{classes}\Applications\{EXE}\shell\open\command"))
            .map_err(e)?
            .0
            .set_value("", &format!("\"{exe_s}\" \"%1\""))
            .map_err(e)?;
        let (c, _) = hkcu.create_subkey(CAPABILITIES).map_err(e)?;
        c.set_value("ApplicationName", &APP).map_err(e)?;
        c.set_value("ApplicationDescription", &"View, edit, convert, sign and protect PDF files").map_err(e)?;
        c.set_value("ApplicationIcon", &format!("{exe_s},0")).map_err(e)?;
        hkcu.create_subkey(format!(r"{CAPABILITIES}\FileAssociations")).map_err(e)?.0.set_value(".pdf", &PROG_ID).map_err(e)?;
        hkcu.create_subkey(r"Software\RegisteredApplications").map_err(e)?.0.set_value(APP, &CAPABILITIES).map_err(e)?;
    }
    notify_assoc_changed();
    Ok(())
}

fn notify_assoc_changed() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Removes the PDF registration (keys that are not there are ignored).
fn unregister_files() {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let classes = r"Software\Classes";
    let _ = hkcu.delete_subkey_all(format!(r"{classes}\{PROG_ID}"));
    let _ = hkcu.delete_subkey_all(format!(r"{classes}\Applications\{EXE}"));
    if let Ok(k) = hkcu.open_subkey_with_flags(format!(r"{classes}\.pdf\OpenWithProgids"), winreg::enums::KEY_ALL_ACCESS) {
        let _ = k.delete_value(PROG_ID);
    }
    let _ = hkcu.delete_subkey_all(r"Software\Speedf");
    if let Ok(k) = hkcu.open_subkey_with_flags(r"Software\RegisteredApplications", winreg::enums::KEY_ALL_ACCESS) {
        let _ = k.delete_value(APP);
    }
}

fn uninstall(dir: &Path) -> Res<()> {
    if let Ok(l) = start_menu_link() {
        let _ = std::fs::remove_file(l);
    }
    if let Ok(l) = desktop_link() {
        let _ = std::fs::remove_file(l);
    }
    unregister_files();
    let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(UNINSTALL_KEY);
    notify_assoc_changed();
    // Files: everything but this program, which is removed once it exits.
    for name in [EXE, "pdfium.dll"] {
        let p = dir.join(name);
        if p.exists() {
            std::fs::remove_file(&p).map_err(|err| {
                if err.raw_os_error() == Some(32) {
                    format!("{APP} is running. Close it and run the uninstaller again.")
                } else {
                    format!("Cannot remove {}: {err}", p.display())
                }
            })?;
        }
    }
    let _ = std::fs::remove_dir_all(dir.join("licenses"));
    Ok(())
}

/// Deletes the install folder (with this program in it) once this process
/// has exited: a hidden cmd retries for up to 30 seconds.
fn remove_folder_after_exit(dir: &Path) {
    let d = dir.display().to_string();
    let script = format!("for /l %i in (1,1,30) do (ping 127.0.0.1 -n 2 >nul & rmdir /s /q \"{d}\" 2>nul & if not exist \"{d}\" exit)");
    let _ = std::process::Command::new("cmd")
        .args(["/q", "/c"])
        // Verbatim: Rust would escape the quotes as \", which cmd does not understand.
        .raw_arg(&script)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

/// Installed size of the payload plus the uninstaller, in MB.
fn payload_mb() -> u64 {
    let unpacked: u64 = zip::ZipArchive::new(std::io::Cursor::new(PAYLOAD)).map_or(0, |mut z| (0..z.len()).filter_map(|i| z.by_index(i).ok().map(|f| f.size())).sum());
    let me = std::env::current_exe().and_then(std::fs::metadata).map_or(0, |m| m.len());
    (unpacked + me).div_ceil(1 << 20)
}

fn message(text: &str, error: bool) {
    rfd::MessageDialog::new()
        .set_title(format!("{APP} Setup"))
        .set_description(text)
        .set_level(if error { rfd::MessageLevel::Error } else { rfd::MessageLevel::Info })
        .show();
}

fn run_uninstall(quiet: bool) {
    let dir = installed_dir().or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)));
    let Some(dir) = dir else { return };
    if !quiet {
        let yes = rfd::MessageDialog::new()
            .set_title(format!("Uninstall {APP}"))
            .set_description(format!("Remove {APP} from this computer?\n\nYour settings in %APPDATA%\\{APP} and your documents are kept."))
            .set_buttons(rfd::MessageButtons::YesNo)
            .set_level(rfd::MessageLevel::Warning)
            .show();
        if yes != rfd::MessageDialogResult::Yes {
            return;
        }
    }
    match uninstall(&dir) {
        Ok(()) => {
            if !quiet {
                message(&format!("{APP} was removed."), false);
            }
            remove_folder_after_exit(&dir);
        }
        Err(err) if !quiet => message(&err, true),
        Err(_) => {}
    }
}

// ------------------------------------------------------------------ wizard

enum Step {
    Options,
    Done,
    Failed(String),
}

struct Wizard {
    o: Options,
    step: Step,
    launch: bool,
    upgrade: bool,
}

impl eframe::App for Wizard {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("banner").exact_size(76.0).frame(egui::Frame::new().fill(ACCENT).inner_margin(egui::Margin::symmetric(22, 14))).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(APP).size(22.0).strong().color(Color32::WHITE));
                    ui.label(RichText::new(format!("Version {VERSION} · Setup")).color(Color32::from_rgb(255, 225, 210)));
                });
            });
        });
        egui::Panel::bottom("buttons").frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(22, 14))).show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match &self.step {
                Step::Options => {
                    if ui.button("Cancel").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    let label = if self.upgrade { "Update" } else { "Install" };
                    if ui.add(egui::Button::new(RichText::new(label).color(Color32::WHITE).strong()).fill(ACCENT).min_size(egui::vec2(96.0, 28.0))).clicked() {
                        self.step = match install(&self.o) {
                            Ok(()) => Step::Done,
                            Err(err) => Step::Failed(err),
                        };
                    }
                }
                Step::Done => {
                    if ui.add(egui::Button::new(RichText::new("Finish").color(Color32::WHITE).strong()).fill(ACCENT).min_size(egui::vec2(96.0, 28.0))).clicked() {
                        if self.launch {
                            let dir = self.o.dir.clone();
                            let _ = std::process::Command::new(dir.join(EXE)).current_dir(dir).spawn();
                        }
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Step::Failed(_) => {
                    if ui.button("Close").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button("Back").clicked() {
                        self.step = Step::Options;
                    }
                }
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(22, 16))).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            match &self.step {
                Step::Options => {
                    ui.label(if self.upgrade {
                        format!("{APP} is already installed. Setup will update it to version {VERSION}.")
                    } else {
                        format!("Setup installs {APP} for your user account; no administrator rights are needed.")
                    });
                    ui.add_space(4.0);
                    ui.label(RichText::new("Install folder").strong());
                    ui.horizontal(|ui| {
                        let mut s = self.o.dir.display().to_string();
                        if ui.add(egui::TextEdit::singleline(&mut s).desired_width(380.0)).changed() {
                            self.o.dir = PathBuf::from(s);
                        }
                        if ui.button("Browse…").clicked() {
                            if let Some(d) = rfd::FileDialog::new().set_directory(self.o.dir.parent().unwrap_or(&self.o.dir)).pick_folder() {
                                self.o.dir = d.join(APP);
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.o.desktop, "Create a desktop shortcut");
                    ui.checkbox(&mut self.o.register, "Register Speedf for PDF files (Open with, Default apps)");
                    ui.add_space(4.0);
                    ui.weak(format!("Needs about {} MB. A Start menu shortcut is always created.", payload_mb()));
                }
                Step::Done => {
                    ui.label(RichText::new(format!("{APP} is installed.")).size(16.0).strong());
                    ui.label(format!("Folder: {}", self.o.dir.display()));
                    ui.label("Find it in the Start menu; remove it from Settings › Apps › Installed apps.");
                    ui.add_space(6.0);
                    if self.o.register {
                        ui.label("To open PDF files with Speedf by default, choose it in Default apps:");
                        if ui.button("Open Default apps…").clicked() {
                            let _ = std::process::Command::new("explorer").arg("ms-settings:defaultapps?registeredAppUser=Speedf").spawn();
                        }
                        ui.add_space(6.0);
                    }
                    ui.checkbox(&mut self.launch, format!("Start {APP} now"));
                }
                Step::Failed(err) => {
                    ui.label(RichText::new("Setup could not finish").size(16.0).strong().color(Color32::from_rgb(200, 50, 40)));
                    ui.label(err);
                }
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let args: Vec<String> = std::env::args().skip(1).map(|a| a.to_lowercase()).collect();
    let quiet = args.iter().any(|a| a == "/quiet" || a == "/s");
    if args.iter().any(|a| a == "/uninstall") {
        run_uninstall(quiet);
        return Ok(());
    }
    let previous = installed_dir();
    let o = Options { dir: previous.clone().unwrap_or_else(default_dir), desktop: true, register: true };
    if quiet {
        if let Err(err) = install(&o) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let mut viewport = egui::ViewportBuilder::default().with_title(format!("{APP} Setup")).with_inner_size([600.0, 380.0]).with_resizable(false).with_maximize_button(false);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/speedf.png")) {
        viewport = viewport.with_icon(icon);
    }
    eframe::run_native(
        &format!("{APP} Setup"),
        eframe::NativeOptions { viewport, ..Default::default() },
        Box::new(move |cc| {
            cc.egui_ctx.set_theme(egui::Theme::Light);
            Ok(Box::new(Wizard { o, step: Step::Options, launch: true, upgrade: previous.is_some() }))
        }),
    )
}
