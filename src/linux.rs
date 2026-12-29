use crate::pdf::Document;
use std::{
    cell::RefCell,
    fs::File,
    io::{Seek, Write},
    process::{Child, Command, Stdio},
};

fn checked(command: &mut Command) -> Result<String, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let result = command
        .output()
        .map_err(|e| format!("Could not run {name}: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "{name} failed: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout)
        .trim_end()
        .to_string())
}

pub fn recognize(data: &[u8], w: u32, h: u32) -> Result<String, Box<dyn std::error::Error>> {
    let mut image = tempfile::tempfile()?;
    write!(image, "P5\n{w} {h}\n255\n")?;
    let gray: Vec<_> = data
        .chunks_exact(4)
        .map(|p| ((77 * p[0] as u32 + 150 * p[1] as u32 + 29 * p[2] as u32) >> 8) as u8)
        .collect();
    image.write_all(&gray)?;
    image.rewind()?;
    let language = std::env::var("TINYPDF_OCR_LANGUAGE").unwrap_or_else(|_| "eng".into());
    let text = checked(
        Command::new("tesseract")
            .args(["stdin", "stdout", "-l", &language, "--dpi", "200"])
            .stdin(image),
    )
    .map_err(|e| format!("Install Tesseract and the {language} language data. {e}"))?;
    if text.is_empty() {
        return Err("No text recognized in this area.".into());
    }
    Ok(text)
}

pub struct Speech(RefCell<Option<Child>>);
impl Speech {
    pub fn new() -> Result<Self, String> {
        Ok(Self(RefCell::new(None)))
    }
    pub fn speak(&self, text: &str) -> Result<(), String> {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if text.is_empty() {
            return Ok(());
        }
        // A file avoids blocking the document worker on a full pipe during playback.
        let mut input = tempfile::tempfile().map_err(|e| e.to_string())?;
        input
            .write_all(text.as_bytes())
            .and_then(|_| input.rewind())
            .map_err(|e| e.to_string())?;
        let mut child = Command::new("espeak-ng")
            .args(["--stdin", "-b", "1"])
            .stdin(input)
            .spawn()
            .map_err(|e| format!("Install espeak-ng: {e}"))?;
        std::thread::sleep(std::time::Duration::from_millis(60));
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if !status.success() => {
                return Err("Check your audio output and eSpeak NG installation.".into());
            }
            None => self.0.replace(Some(child)),
            _ => None,
        };
        Ok(())
    }
}
impl Drop for Speech {
    fn drop(&mut self) {
        let _ = self.speak("");
    }
}

pub struct PrintJob {
    printer: String,
    range: String,
    orientation: String,
}

fn valid_range(range: &str, pages: u32) -> bool {
    range.is_empty() || range.split(',').all(|part| {
        let (start, end) = part.split_once('-').unwrap_or((part, part));
        matches!((start.parse::<u32>(),end.parse::<u32>()),(Ok(a),Ok(b)) if a>0 && a<=b && b<=pages)
    })
}

impl PrintJob {
    pub fn choose(_: Option<isize>, pages: u32, page: u32) -> Result<Option<Self>, String> {
        let list = checked(Command::new("lpstat").env("LC_ALL", "C").arg("-a"))?;
        let printers: Vec<_> = list
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .filter(|name| !name.contains('|'))
            .collect();
        if printers.is_empty() {
            return Err("No printers found. Configure a CUPS printer first.".into());
        }
        let result = Command::new("zenity")
            .args([
                "--forms",
                "--title=Print PDF",
                "--ok-label=Print",
                &format!(
                    "--text=Current page {} of {pages}. Leave pages blank for all.",
                    page + 1
                ),
                "--add-combo=Printer",
                &format!("--combo-values={}", printers.join("|")),
                "--add-entry=Pages (1-3,5)",
                "--add-combo=Orientation",
                "--combo-values=Automatic|Portrait|Landscape",
            ])
            .output()
            .map_err(|e| format!("Install Zenity for printer selection: {e}"))?;
        if result.status.code() == Some(1) {
            return Ok(None);
        }
        if !result.status.success() {
            return Err("Unable to display print dialog.".into());
        }
        let answer = String::from_utf8_lossy(&result.stdout);
        let fields: Vec<_> = answer.trim_end().split('|').collect();
        let [printer, range, orientation] = fields.as_slice() else {
            return Err("Invalid print settings.".into());
        };
        let range = range.replace(' ', "");
        if !valid_range(&range, pages) {
            return Err("Enter pages such as 1-3,5 within the document.".into());
        }
        if !printers.contains(printer) {
            return Err("Select a printer.".into());
        }
        Ok(Some(Self {
            printer: printer.to_string(),
            range,
            orientation: orientation.to_string(),
        }))
    }

    fn submit(&self, mut file: File, title: &str, rotation: u8) -> Result<(), String> {
        file.rewind().map_err(|e| e.to_string())?;
        if rotation % 4 != 0 {
            let mut rotated = tempfile::tempfile().map_err(|e| e.to_string())?;
            checked(
                Command::new("qpdf")
                    .args([
                        "/dev/stdin",
                        &format!("--rotate=+{}", 90 * (rotation % 4) as u16),
                        "-",
                    ])
                    .stdin(file)
                    .stdout(Stdio::from(rotated.try_clone().map_err(|e| e.to_string())?)),
            )?;
            rotated.rewind().map_err(|e| e.to_string())?;
            file = rotated;
        }
        let mut lp = Command::new("lp");
        lp.args(["-d", &self.printer, "-t", title, "-o", "fit-to-page"]);
        if !self.range.is_empty() {
            lp.args(["-P", &self.range]);
        }
        match self.orientation.as_str() {
            "Portrait" => {
                lp.args(["-o", "orientation-requested=3"]);
            }
            "Landscape" => {
                lp.args(["-o", "orientation-requested=4"]);
            }
            _ => {}
        }
        checked(lp.stdin(file))?;
        Ok(())
    }

    pub fn print(self, doc: &Document<'_>, title: &str, rotation: u8) -> Result<(), String> {
        if !doc.can_print() {
            return Err("This PDF does not allow printing.".into());
        }
        if !doc.can_print_high_quality() {
            return Err(
                "This PDF restricts high-quality printing. Cannot submit a vector copy.".into(),
            );
        }
        self.submit(
            doc.print_source().map_err(|e| e.to_string())?,
            title,
            rotation,
        )
    }
}

#[test]
fn page_ranges() {
    for range in ["", "1", "1-2,4"] {
        assert!(valid_range(range, 4));
    }
    for range in ["0", "1-5", "3-1", "1,", "-1", "2;lp"] {
        assert!(!valid_range(range, 4));
    }
}
