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
    "Не удалось получить PDF из Telegram. Повторите отправку или пришлите текст.";
const SIZE: &str = "Отправьте PDF размером до 4 МиБ.";
const FAILED: &str = "Не удалось извлечь текст из PDF. Проверьте файл и установку обработчика на сервере или пришлите текст.";
const EMPTY: &str = "В PDF нет читаемого текста. Для скана пока пришлите чек текстом.";

#[derive(Deserialize)]
pub(super) struct Document {
    file_id: String,
    file_size: Option<u64>,
    mime_type: Option<String>,
    file_name: Option<String>,
}

impl Document {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.mime_type.as_deref() != Some("application/pdf")
            && !self
                .file_name
                .as_ref()
                .is_some_and(|s| s.to_ascii_lowercase().ends_with(".pdf"))
        {
            return Err("Для чека нужен PDF или текст сообщения.");
        }
        check_size(self.file_size)
    }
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
    pub(super) fn download(&self, document: &Document) -> Result<Vec<u8>, &'static str> {
        let file: File = self
            .call("getFile", json!({"file_id":document.file_id}))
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

pub fn extract(bytes: &[u8]) -> Result<String, &'static str> {
    check_size(Some(bytes.len() as u64))?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(FAILED);
    }
    // No shell, filenames, inherited secrets or temporary files. Fail closed if
    // the Linux host lacks the sandbox. Never retry a failed PDF without limits.
    let mut child = Command::new("/usr/bin/timeout")
        .env_clear()
        .args([
            "--signal=KILL",
            "5s",
            "/usr/bin/prlimit",
            "--as=268435456",
            "--cpu=3",
            "--fsize=0",
            "--core=0",
            "--",
            "/usr/bin/setpriv",
            "--no-new-privs",
            "--landlock-access",
            "fs",
            "--landlock-rule",
            "path-beneath:read-file,execute:/usr/bin/pdftotext",
            "--landlock-rule",
            "path-beneath:read-file,execute,read-dir:/usr/lib",
            "--landlock-rule",
            "path-beneath:read-file,read-dir:/usr/share/poppler",
            "/usr/bin/pdftotext",
            "-layout",
            "-enc",
            "UTF-8",
            "-",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| FAILED)?;
    // Drain both pipes concurrently. Closing stdout at the limit also prevents
    // large expansions from blocking a writer waiting for the rest of the input.
    let mut output = Vec::new();
    let result = thread::scope(|scope| {
        let mut stdin = child.stdin.take().ok_or(FAILED)?;
        let stdout = child.stdout.take().ok_or(FAILED)?;
        let writer = thread::Builder::new()
            .spawn_scoped(scope, move || stdin.write_all(bytes))
            .map_err(|_| FAILED)?;
        stdout
            .take(MAX_TEXT + 1)
            .read_to_end(&mut output)
            .map_err(|_| FAILED)?;
        writer.join().map_err(|_| FAILED)?.map_err(|_| FAILED)
    });
    let status = child.wait().map_err(|_| FAILED)?;
    result?;
    if !status.success() || output.len() as u64 > MAX_TEXT {
        return Err(FAILED);
    }
    let text = String::from_utf8(output).map_err(|_| FAILED)?;
    if text.trim().is_empty() {
        return Err(EMPTY);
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
        assert_eq!(extract(b"not a PDF"), Err(FAILED));
    }
}
