use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    thread,
};

use serde::Deserialize;
use serde_json::json;

use super::Telegram;

const LIMIT: u64 = 4 * 1024 * 1024;
const MAX_TEXT: u64 = 128 * 1024;
const DOWNLOAD: &str =
    "Не удалось получить файл из Telegram. Повторите отправку или пришлите текст.";
const SIZE: &str = "Отправьте фото или PDF размером до 4 МиБ.";
const FAILED: &str = "Не удалось извлечь текст из PDF. Проверьте файл и установку обработчика на сервере или пришлите текст.";
const EMPTY: &str =
    "В PDF нет читаемого текста. Для скана пришлите изображение в формате JPEG или PNG.";

#[derive(Deserialize)]
pub(super) struct Document {
    pub file_id: String,
    file_size: Option<u64>,
    mime_type: Option<String>,
    file_name: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Pdf,
    Photo,
}

#[derive(Deserialize)]
pub(super) struct PhotoSize {
    #[serde(flatten)]
    file: Document,
    width: u32,
    height: u32,
}

const IMAGE: &str = "Пришлите один чек в формате JPEG или PNG, до 4 МиБ и 16 мегапикселей. Максимальная сторона — 10 000 пикселей.";
const OCR_FAILED: &str = "Не удалось распознать фото. Пришлите чёткий снимок чека целиком или его текст. Если ошибка повторяется, проверьте установку Tesseract.";
const NO_TEXT: &str = "Текст на фото не читается. Снимите чек ровно, при хорошем освещении, без бликов и лишнего фона.";

fn dimensions_ok(w: u32, h: u32) -> bool {
    (1..=10_000).contains(&w) && (1..=10_000).contains(&h) && w * h <= 16_000_000
}

pub fn select<'a>(
    document: Option<&'a Document>,
    photos: &'a [PhotoSize],
) -> Result<(&'a Document, Kind), &'static str> {
    if let Some(doc) = document {
        check_size(doc.file_size)?;
        let ext = doc
            .file_name
            .as_deref()
            .and_then(|n| n.rsplit_once('.'))
            .map(|(_, e)| e.to_ascii_lowercase());
        let kind = match doc.mime_type.as_deref() {
            Some("application/pdf") => Kind::Pdf,
            Some("image/jpeg" | "image/png") => Kind::Photo,
            _ => match ext.as_deref() {
                Some("pdf") => Kind::Pdf,
                Some("jpg" | "jpeg" | "png") => Kind::Photo,
                _ => return Err("Пришлите чек текстом, фотографией, файлом JPEG, PNG или PDF."),
            },
        };
        return Ok((doc, kind));
    }
    photos
        .iter()
        .filter(|p| dimensions_ok(p.width, p.height) && check_size(p.file.file_size).is_ok())
        .max_by_key(|p| p.width * p.height)
        .map(|p| (&p.file, Kind::Photo))
        .ok_or(IMAGE)
}

// Only inspect the headers. The restricted OCR process does the actual decoding.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if let Some(header) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return Some((
            u32::from_be_bytes(header.get(..4)?.try_into().ok()?),
            u32::from_be_bytes(header.get(4..8)?.try_into().ok()?),
        ));
    }
    let mut data = bytes.strip_prefix(&[0xff, 0xd8])?;
    while let Some((&0xff, rest)) = data.split_first() {
        data = rest;
        while data.first() == Some(&0xff) {
            data = &data[1..];
        }
        let (&marker, segment) = data.split_first()?;
        let size = usize::from(u16::from_be_bytes(segment.get(..2)?.try_into().ok()?));
        if size < 2 || matches!(marker, 0xda | 0xd9) {
            return None;
        }
        let block = segment.get(..size)?;
        if matches!(marker, 0xc0..=0xc2) {
            let height = u16::from_be_bytes(block.get(3..5)?.try_into().ok()?);
            let width = u16::from_be_bytes(block.get(5..7)?.try_into().ok()?);
            return Some((width.into(), height.into()));
        }
        data = segment.get(size..)?;
    }
    None
}

fn check_size(size: Option<u64>) -> Result<(), &'static str> {
    if size.is_some_and(|n| n == 0 || n > LIMIT) {
        return Err(SIZE);
    }
    Ok(())
}

#[derive(Deserialize)]
struct File {
    file_path: String,
    file_size: Option<u64>,
}

fn valid_path(path: &str) -> bool {
    path.len() <= 256
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && !segment.starts_with('.')
                && segment
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        })
}

impl Telegram {
    pub(super) fn download(&self, file_id: &str) -> Result<Vec<u8>, &'static str> {
        let file: File = self
            .call("getFile", json!({"file_id":file_id}))
            .map_err(|_| DOWNLOAD)?;
        check_size(file.file_size)?;
        if !valid_path(&file.file_path) {
            return Err(DOWNLOAD);
        }
        let url = format!(
            "https://api.telegram.org/file/bot{}/{}",
            self.token.expose(),
            file.file_path
        );
        let mut response = self.client.get(url).call().map_err(|_| DOWNLOAD)?;
        if response.status().as_u16() != 200 {
            return Err(DOWNLOAD);
        }
        response
            .body_mut()
            .with_config()
            .limit(LIMIT)
            .read_to_vec()
            .map_err(|_| DOWNLOAD)
    }
}

struct Converter {
    binary: &'static str,
    data_dir: &'static str,
    args: &'static [&'static str],
    timeout: &'static str,
    memory: &'static str,
    cpu: &'static str,
    failed: &'static str,
    empty: &'static str,
}

pub fn extract(bytes: &[u8], kind: Kind) -> Result<String, &'static str> {
    check_size(Some(bytes.len() as u64))?;
    let converter = match kind {
        Kind::Pdf => {
            if !bytes.starts_with(b"%PDF-") {
                return Err(FAILED);
            }
            Converter {
                binary: "/usr/bin/pdftotext",
                data_dir: "/usr/share/poppler",
                args: &["-layout", "-enc", "UTF-8", "-", "-"],
                timeout: "5s",
                memory: "--as=268435456",
                cpu: "--cpu=3",
                failed: FAILED,
                empty: EMPTY,
            }
        }
        Kind::Photo => {
            if !dimensions(bytes).is_some_and(|(w, h)| dimensions_ok(w, h)) {
                return Err(IMAGE);
            }
            Converter {
                binary: "/usr/bin/tesseract",
                data_dir: "/usr/share/tesseract-ocr",
                args: &[
                    "stdin", "stdout", "-l", "rus+eng", "--psm", "6", "--dpi", "300",
                ],
                timeout: "12s",
                memory: "--as=536870912",
                cpu: "--cpu=10",
                failed: OCR_FAILED,
                empty: NO_TEXT,
            }
        }
    };
    let failed = converter.failed;
    // Only fixed program names and arguments. Never retry without the sandbox.
    let mut child = Command::new("/usr/bin/timeout")
        .env_clear()
        .env("OMP_THREAD_LIMIT", "1")
        .args([
            "--signal=KILL",
            converter.timeout,
            "/usr/bin/prlimit",
            converter.memory,
            converter.cpu,
            "--fsize=0",
            "--core=0",
            "--",
            "/usr/bin/setpriv",
            "--no-new-privs",
            "--landlock-access",
            "fs",
            "--landlock-rule",
            &format!("path-beneath:read-file,execute:{}", converter.binary),
            "--landlock-rule",
            "path-beneath:read-file,execute,read-dir:/usr/lib",
            "--landlock-rule",
            &format!("path-beneath:read-file,read-dir:{}", converter.data_dir),
            converter.binary,
        ])
        .args(converter.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| failed)?;
    // Drain both pipes concurrently. Closing stdout at the limit also prevents
    // large expansions from blocking a writer waiting for the rest of the input.
    let mut output = Vec::new();
    let result = thread::scope(|scope| {
        let mut stdin = child.stdin.take().ok_or(failed)?;
        let stdout = child.stdout.take().ok_or(failed)?;
        let writer = thread::Builder::new()
            .spawn_scoped(scope, move || stdin.write_all(bytes))
            .map_err(|_| failed)?;
        stdout
            .take(MAX_TEXT + 1)
            .read_to_end(&mut output)
            .map_err(|_| failed)?;
        writer.join().map_err(|_| failed)?.map_err(|_| failed)
    });
    let status = child.wait().map_err(|_| failed)?;
    result?;
    if !status.success() || output.len() as u64 > MAX_TEXT {
        return Err(failed);
    }
    let text = String::from_utf8(output).map_err(|_| failed)?;
    if text.trim().is_empty() {
        return Err(converter.empty);
    }
    Ok(text.replace('\u{000c}', "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_cannot_follow_user_urls_or_escape_path() {
        assert!(valid_path("documents/file_12.pdf"));
        for bad in [
            "../other",
            "docs/./file",
            "https://example.com",
            "/root",
            "doc//file",
            "f?x",
            "%2f",
            "f#frag",
            "doc\\f",
            "",
        ] {
            assert!(!valid_path(bad));
        }
        assert_eq!(check_size(Some(LIMIT + 1)), Err(SIZE));
        assert_eq!(extract(b"not a PDF", Kind::Pdf), Err(FAILED));
    }
}

#[cfg(test)]
mod images {
    use super::*;

    #[test]
    fn only_supported_images_and_bounded_dimensions_reach_ocr() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x03\x20\0\0\x02\x58";
        assert_eq!(dimensions(png), Some((800, 600)));
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xc2\0\x07\x08\x02\x58\x03\x20";
        assert_eq!(dimensions(jpeg), Some((800, 600)));
        for data in [png.as_slice(), jpeg.as_slice()] {
            for n in 0..data.len() {
                assert!(dimensions(&data[..n]).is_none());
            }
        }
        for bad in [
            &b"%PDF-not-an-image"[..],
            b"file:///tmp/other",
            b"\xff\xd8\xff\xe0\0\0",
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\xff\xff\xff\xff\0\0\x02\x58",
            b"\xff\xd8\xff\xc0\0\x07\x08\x20\0\x20\0",
        ] {
            assert_eq!(extract(bad, Kind::Photo), Err(IMAGE));
        }
    }
}
