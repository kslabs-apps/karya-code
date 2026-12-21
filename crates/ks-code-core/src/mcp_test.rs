use super::*;

/// The browser helper is known by its name on every system, written in any way that runs it.
// issue: CD-023
#[test]
fn the_browser_helper_is_known_however_its_path_is_written() {
    let server = |command: &str, args: &[&str]| Server { name: "a".into(), command: command.into(), args: args.iter().map(|a| (*a).into()).collect(), pass_env: Vec::new(), enabled: true };
    for command in [
        "karya-browser", "karya-browser.exe", "/x/karya-browser", "/Users/A B/Library/Application Support/com.ks.code/extensions/karya-browser/karya-browser",
        r"C:\Users\A B\AppData\Roaming\com.ks.code\extensions\karya-browser\karya-browser.exe", r"C:\X\KARYA-BROWSER.EXE", "C:/x/karya-browser.exe",
        r"C:/x\Karya-Browser.Exe", "/x/KARYA-BROWSER", r"\\server\share\karya-browser.exe", "C:/x/karya-browser.exe.", "C:/x/karya-browser.exe ",
    ] {
        assert!(server(command, &["--mcp"]).is_browser_helper(), "{command}");
        assert!(!server(command, &["--mcp", "--x"]).is_browser_helper() && !server(command, &[]).is_browser_helper(), "{command}");
    }
    for command in ["/x/karya-browser-old", "/x/karya-browser/other", r"C:\karya-browser\other.exe", "karya-browsers.exe", "/x/karya-computer", "karya"] {
        assert!(!server(command, &["--mcp"]).is_browser_helper(), "{command}");
    }
}
