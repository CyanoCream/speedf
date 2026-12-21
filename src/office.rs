//! Office conversion through locally installed software (Nitro uses its own
//! converters): Microsoft Office via COM/PowerShell on Windows; LibreOffice or
//! Microsoft Office via AppleScript on macOS; LibreOffice elsewhere.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Large documents take a while; a dialog Office cannot show takes forever.
const TIMEOUT: Duration = Duration::from_secs(300);

pub const OFFICE_EXTS: &[&str] = &["doc", "docx", "rtf", "odt", "txt", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp"];

#[cfg(windows)]
const SCRIPT: &str = r#"
param([string]$Mode, [string]$In, [string]$Out)
$ErrorActionPreference = 'Stop'
$ext = [IO.Path]::GetExtension($In).ToLowerInvariant()
function Word-App { $a = New-Object -ComObject Word.Application; $a.Visible = $false; $a.DisplayAlerts = 0; $a }
if ($Mode -eq 'pdf2word') {
    # Word asks "Word will now convert your PDF..." in a dialog an invisible
    # instance cannot answer; switch the prompt off for this run only.
    $key = 'HKCU:\Software\Microsoft\Office\16.0\Word\Options'
    $old = (Get-ItemProperty $key -Name DisableConvertPdfWarning -ErrorAction SilentlyContinue).DisableConvertPdfWarning
    if (-not (Test-Path $key)) { New-Item $key -Force | Out-Null }
    Set-ItemProperty $key -Name DisableConvertPdfWarning -Value 1 -Type DWord
    $w = Word-App
    try {
        $d = $w.Documents.Open($In, $false, $true, $false)
        $d.SaveAs2($Out, 16)
        $d.Close(0)
    } finally {
        $w.Quit()
        if ($null -eq $old) { Remove-ItemProperty $key -Name DisableConvertPdfWarning -ErrorAction SilentlyContinue }
        else { Set-ItemProperty $key -Name DisableConvertPdfWarning -Value $old -Type DWord }
    }
} elseif (@('.xls', '.xlsx', '.ods', '.csv') -contains $ext) {
    $x = New-Object -ComObject Excel.Application; $x.Visible = $false; $x.DisplayAlerts = $false
    try {
        $b = $x.Workbooks.Open($In, 0, $true)
        $b.ExportAsFixedFormat(0, $Out)
        $b.Close($false)
    } finally { $x.Quit() }
} elseif (@('.ppt', '.pptx', '.odp') -contains $ext) {
    $p = New-Object -ComObject PowerPoint.Application
    try {
        $s = $p.Presentations.Open($In, $true, $false, $false)
        $s.SaveAs($Out, 32)
        $s.Close()
    } finally { $p.Quit() }
} else {
    $w = Word-App
    try {
        $d = $w.Documents.Open($In, $false, $true, $false)
        $d.ExportAsFixedFormat($Out, 17)
        $d.Close(0)
    } finally { $w.Quit() }
}
"#;

/// Converts a Word/Excel/PowerPoint (or text) file to PDF.
pub fn to_pdf(input: &Path, output: &Path) -> Result<(), String> {
    via_temp("office2pdf", input, output)
}

/// Converts a PDF to an editable .docx using Word's PDF reflow.
pub fn pdf_to_word(input: &Path, output: &Path) -> Result<(), String> {
    via_temp("pdf2word", input, output)
}

/// Office works on uniquely named copies in the temp folder: an invisible
/// Word hangs when saving to some locations (seen with a second drive), and
/// refuses file names it once crashed on without asking interactively.
fn via_temp(mode: &str, input: &Path, output: &Path) -> Result<(), String> {
    let stamp = format!(
        "{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    );
    let ext = |p: &Path| p.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = std::env::temp_dir();
    let tmp_in = dir.join(format!("speedf_in_{stamp}.{}", ext(input)));
    let tmp_out = dir.join(format!("speedf_out_{stamp}.{}", ext(output)));
    std::fs::copy(input, &tmp_in).map_err(|e| format!("Cannot read {}: {e}", input.display()))?;
    let result = convert(mode, &tmp_in, &tmp_out).and_then(|()| {
        std::fs::copy(&tmp_out, output).map(|_| ()).map_err(|e| format!("Cannot write {}: {e}", output.display()))
    });
    let _ = std::fs::remove_file(&tmp_in);
    let _ = std::fs::remove_file(&tmp_out);
    result
}

fn abs(p: &Path) -> std::path::PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

#[cfg(windows)]
fn convert(mode: &str, input: &Path, output: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = std::env::temp_dir().join("speedf_office_convert.ps1");
    std::fs::write(&script, SCRIPT).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .args(["-Mode", mode, "-In"])
        .arg(abs(input))
        .arg("-Out")
        .arg(abs(output))
        .creation_flags(CREATE_NO_WINDOW);
    run(cmd, output, "check Task Manager for WINWORD/EXCEL/POWERPNT")
}

/// AppleScript for Microsoft Office for Mac; argv = input path, output path.
#[cfg(target_os = "macos")]
const MAC_SCRIPT_WORD_PDF: &str = r#"
on run argv
    set outHFS to (POSIX file (item 2 of argv)) as text
    tell application "Microsoft Word"
        open (POSIX file (item 1 of argv))
        set d to active document
        save as d file name outHFS file format format PDF
        close d saving no
    end tell
end run
"#;

#[cfg(target_os = "macos")]
const MAC_SCRIPT_WORD_DOCX: &str = r#"
on run argv
    set outHFS to (POSIX file (item 2 of argv)) as text
    tell application "Microsoft Word"
        open (POSIX file (item 1 of argv))
        set d to active document
        save as d file name outHFS file format format document
        close d saving no
    end tell
end run
"#;

#[cfg(target_os = "macos")]
const MAC_SCRIPT_EXCEL: &str = r#"
on run argv
    set outHFS to (POSIX file (item 2 of argv)) as text
    tell application "Microsoft Excel"
        open (POSIX file (item 1 of argv))
        set wb to active workbook
        save workbook as wb filename outHFS file format PDF file format
        close wb saving no
    end tell
end run
"#;

#[cfg(target_os = "macos")]
const MAC_SCRIPT_POWERPOINT: &str = r#"
on run argv
    tell application "Microsoft PowerPoint"
        open (POSIX file (item 1 of argv))
        set p to active presentation
        save p in (POSIX file (item 2 of argv)) as save as PDF
        close p
    end tell
end run
"#;

/// LibreOffice converts headless without permission prompts, so it is tried
/// first for Office → PDF; Microsoft Office (AppleScript) otherwise.
#[cfg(target_os = "macos")]
fn convert(mode: &str, input: &Path, output: &Path) -> Result<(), String> {
    let (input, output) = (abs(input), abs(output));
    let ext = input.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if mode == "office2pdf" {
        let soffice = Path::new("/Applications/LibreOffice.app/Contents/MacOS/soffice");
        if soffice.exists() {
            let dir = std::env::temp_dir().join(format!("speedf_lo_{}", std::process::id()));
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let mut cmd = Command::new(soffice);
            cmd.args(["--headless", "--convert-to", "pdf", "--outdir"]).arg(&dir).arg(&input);
            let produced = dir.join(input.with_extension("pdf").file_name().unwrap_or_default());
            let r = run(cmd, &produced, "LibreOffice may be busy").and_then(|()| {
                std::fs::copy(&produced, &output).map(|_| ()).map_err(|e| e.to_string())
            });
            let _ = std::fs::remove_dir_all(&dir);
            return r;
        }
    }
    let script = match (mode, ext.as_str()) {
        ("pdf2word", _) => MAC_SCRIPT_WORD_DOCX,
        (_, "xls" | "xlsx" | "ods" | "csv") => MAC_SCRIPT_EXCEL,
        (_, "ppt" | "pptx" | "odp") => MAC_SCRIPT_POWERPOINT,
        _ => MAC_SCRIPT_WORD_PDF,
    };
    let path = std::env::temp_dir().join("speedf_office_convert.applescript");
    std::fs::write(&path, script).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.arg(&path).arg(&input).arg(&output);
    run(cmd, &output, "Office may be asking for file access; check its windows")
}

#[cfg(not(any(windows, target_os = "macos")))]
fn convert(mode: &str, input: &Path, output: &Path) -> Result<(), String> {
    if mode != "office2pdf" {
        return Err("PDF → Word needs Microsoft Word (Windows or macOS)".into());
    }
    let dir = output.parent().unwrap_or(Path::new("."));
    let mut cmd = Command::new("soffice");
    cmd.args(["--headless", "--convert-to", "pdf", "--outdir"]).arg(dir).arg(abs(input));
    run(cmd, &output.with_file_name(input.with_extension("pdf").file_name().unwrap_or_default()), "LibreOffice may be busy")
}

/// Runs a converter with a timeout and checks that `output` appeared.
fn run(mut cmd: Command, output: &Path, hint: &str) -> Result<(), String> {
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("Cannot start the converter: {e}"))?;
    let started = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            return Err(format!("The conversion did not finish within {} s ({hint})", TIMEOUT.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    if status.success() && output.exists() {
        Ok(())
    } else {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let msg = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("conversion failed");
        Err(format!("Office conversion failed: {msg}"))
    }
}
