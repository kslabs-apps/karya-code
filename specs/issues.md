# Issues (ks-code)

| ID | Found | Platform | Issue | Status | Fixed in | Test |
|---|---|---|---|---|---|---|
| CD-001 | 2026-12-16 --:-- | macOS, Windows | The thread ledger (`ledger.db`) is not encrypted: whoever can read this user's files can read every conversation. Only the file mode (macOS) and the disk encryption of the system protect it. **Needs the owner's decision before any release**: leave it to FileVault and BitLocker and say so to the user, or approve a way to encrypt it ([ledger](ledger.md)) | open | | |
| CD-002 | 2026-12-17 --:-- | Windows | The self-test opened no window and still said PASS. It asked gpui for `WindowingRequest::Headless`, which on Windows forbids every window (`gpui_platform_windows` 0.3.0, `platform.rs:415` and `:318`), and a part that ended with exit code 0 counted as good without its steps. The app itself also ended with exit code 0 and no visible word when it had no window | fixed | unreleased | `src/selftest.rs`, `tests/selftest_fails.rs` |
| CD-003 | 2026-12-17 --:-- | Windows | The self-test took the focus when it changed the window size. gpui's `Window::resize` calls `SetWindowPos` with only `SWP_NOMOVE` (`gpui_platform_windows` 0.3.0, `window.rs:684-692`), which activates the window; only the self-test called it | fixed | unreleased | `tests/selftest_fails.rs`, and the step `window-resized` on Windows |
