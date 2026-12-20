//! `karya` on Windows, where an app has no terminal: the same command as the app's, without a window's code
//! in it. The ledger's key is read from the Credential Manager directly (`specs/cli.md`).

fn main() {
    ks_code_cli::cli::run(|ledger| ks_code_cli::credentials::key_for(ledger, &ks_code_cli::credentials::System))
}
