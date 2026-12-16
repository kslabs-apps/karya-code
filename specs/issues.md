# Issues (ks-code)

| ID | Found | Platform | Issue | Status | Fixed in | Test |
|---|---|---|---|---|---|---|
| CD-001 | 2026-12-16 --:-- | macOS, Windows | The thread ledger (`ledger.db`) is not encrypted: whoever can read this user's files can read every conversation. Only the file mode (macOS) and the disk encryption of the system protect it. **Needs the owner's decision before any release**: leave it to FileVault and BitLocker and say so to the user, or approve a way to encrypt it ([ledger](ledger.md)) | open | | |
