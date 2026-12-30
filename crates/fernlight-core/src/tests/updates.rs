use super::*;
use serde_json::json;

#[test]
fn newer_versions_are_found() {
    let page = "https://github.com/theo-j22/fernlight/releases/tag/v0.7.0";
    let release = |tag: &str, page: &str| json!({"tag_name": tag, "html_url": page});
    assert_eq!(read_release(&release("v0.7.0", page), "0.6.0"), Some(NewVersion { version: "0.7.0".into(), page: page.into() }));
    assert_eq!(read_release(&release("v0.6.0", page), "0.6.0+abc"), None);
    assert_eq!(read_release(&release("v0.7.0", "https://example.com/x"), "0.6.0"), None);
    assert_eq!(read_release(&Value::Null, "0.6.0"), None);
    assert_eq!(parse("1.2-beta"), Some([1, 2, 0]));
}
