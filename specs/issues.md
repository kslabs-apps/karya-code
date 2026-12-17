# Issues (ks-code)

| ID | Found | Platform | Issue | Status | Fixed in | Test |
|---|---|---|---|---|---|---|
| CD-001 | 2026-12-16 --:-- | macOS, Windows | The thread ledger (`ledger.db`) was not encrypted: whoever could read this user's files could read every conversation. The owner decided on 2026-12-17 to encrypt it before the first release ([encryption](encryption.md)) | fixed | unreleased | `crates/ks-code-core/tests/encrypted.rs`, the ledger's unit tests, and the steps `nothing-readable` and `lost-key` |
| CD-002 | 2026-12-17 --:-- | Windows | The self-test opened no window and still said PASS. It asked gpui for `WindowingRequest::Headless`, which on Windows forbids every window (`gpui_platform_windows` 0.3.0, `platform.rs:415` and `:318`), and a part that ended with exit code 0 counted as good without its steps. The app itself also ended with exit code 0 and no visible word when it had no window | fixed | unreleased | `src/selftest.rs`, `tests/selftest_fails.rs` |
| CD-003 | 2026-12-17 --:-- | Windows | The self-test took the focus when it changed the window size. gpui's `Window::resize` calls `SetWindowPos` with only `SWP_NOMOVE` (`gpui_platform_windows` 0.3.0, `window.rs:684-692`), which activates the window; only the self-test called it | fixed | unreleased | `tests/selftest_fails.rs`, and the step `window-resized` on Windows |
