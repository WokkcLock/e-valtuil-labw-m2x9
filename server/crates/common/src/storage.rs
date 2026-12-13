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

pub fn novel_assets_dir(upload_dir: &str, novel_id: &str) -> PathBuf {
    Path::new(upload_dir).join("assets").join(novel_id)
}

pub fn is_safe_asset_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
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

    #[test]
    fn test_novel_assets_dir() {
        assert_eq!(
            novel_assets_dir("./data/uploads", "n_12345"),
            PathBuf::from("./data/uploads/assets/n_12345")
        );
        assert_eq!(
            novel_assets_dir("/var/lib/elab/uploads", "novel-abc"),
            PathBuf::from("/var/lib/elab/uploads/assets/novel-abc")
        );
    }

    #[test]
    fn test_is_safe_asset_name() {
        // Valid names
        assert!(is_safe_asset_name("asset_0001.png"));
        assert!(is_safe_asset_name("fig-01_a.JPG"));
        assert!(is_safe_asset_name("a.b.c"));
        assert!(is_safe_asset_name(&"a".repeat(128)));

        // Invalid names: empty, >128, leading dot, double dot, slashes, non-ASCII, whitespace
        assert!(!is_safe_asset_name(""));
        assert!(!is_safe_asset_name(&"a".repeat(129)));
        assert!(!is_safe_asset_name(".hidden"));
        assert!(!is_safe_asset_name(".png"));
        assert!(!is_safe_asset_name(".."));
        assert!(!is_safe_asset_name("a..b.png"));
        assert!(!is_safe_asset_name("../secret.png"));
        assert!(!is_safe_asset_name("dir/asset_0001.png"));
        assert!(!is_safe_asset_name("dir\\asset_0001.png"));
        assert!(!is_safe_asset_name("插图.png"));
        assert!(!is_safe_asset_name("asset 01.png"));
        assert!(!is_safe_asset_name("asset%2F01.png"));
    }
}
