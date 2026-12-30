use super::*;

#[test]
fn start_arguments_are_understood() {
    let read = |arguments: &[&str]| OpenRequest::read(&arguments.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
    assert_eq!(read(&[r"C:\a b.mkv"]), Some(OpenRequest::File(r"C:\a b.mkv".into())));
    assert_eq!(read(&["--resume", "tt1_s1e2"]), Some(OpenRequest::Resume("tt1_s1e2".into())));
    assert_eq!(read(&[]), None);
    assert_eq!(read(&["----AppNotificationActivated:"]), None);
    assert_eq!(quote(r#"a "b" c\"#), r#""a \"b\" c\\""#);
    assert!(is_video("A.MKV"));
    assert!(is_subtitle("a.srt"));
}
