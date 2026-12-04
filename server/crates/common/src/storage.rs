use rand::Rng;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn generate_storage_path(upload_dir: &str, user_id: &str, extension: &str) -> PathBuf {
    let filename = format!(
        "{}_{}",
        Uuid::now_v7(),
        rand::rng().random_range(1000u32..9999)
    );
    let dir = Path::new(upload_dir).join(user_id);
    dir.join(format!("{}.{}", filename, extension))
}

pub fn generate_cover_path(cover_dir: &str, novel_id: &str) -> PathBuf {
    let dir = Path::new(cover_dir);
    dir.join(format!("{}.jpg", novel_id))
}

pub fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
}

pub fn is_allowed_extension(filename: &str) -> bool {
    let ext = filename.rsplit('.').next().unwrap_or("").to_lowercase();
    matches!(ext.as_str(), "epub")
}

pub fn get_extension(filename: &str) -> String {
    filename.rsplit('.').next().unwrap_or("").to_lowercase()
}

pub fn ensure_user_dir(upload_dir: &str, user_id: &str) -> std::io::Result<()> {
    let dir = Path::new(upload_dir).join(user_id);
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(
            sanitize_filename("../../../etc/passwd"),
            ".._.._.._etc_passwd"
        );
        assert_eq!(sanitize_filename("my book.epub"), "my_book.epub");
        assert_eq!(sanitize_filename("你好.epub"), "你好.epub");
    }

    #[test]
    fn test_is_allowed_extension() {
        assert!(is_allowed_extension("book.epub"));
        assert!(!is_allowed_extension("book.pdf"));
        assert!(!is_allowed_extension("book.exe"));
        assert!(!is_allowed_extension("book.zip"));
    }

    #[test]
    fn test_get_extension() {
        assert_eq!(get_extension("test.epub"), "epub");
        assert_eq!(get_extension("test.EPUB"), "epub");
    }
}
