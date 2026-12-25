//! The page of Karya CodeSweep: its card, to install, turn on/off and uninstall it, and below it, once it is
//! installed, the "Check code" and "Format code" switches (both on by default, Spec 30 §2).

use super::*;
use crate::extensions::Kind;

impl Shell {
    pub(in crate::shell) fn codesweep_layout(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let installed = self.extension(Kind::CodeSweep).is_some_and(|s| s.version.is_some());
        self.program_page(Kind::CodeSweep, l, c, cx).when(installed, |d| d.child(self.codesweep_settings_view(l, c, cx)))
    }

    fn codesweep_settings_view(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let check_on = self.settings.codesweep.check;
        let format_on = self.settings.codesweep.format;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_4()
            .child(setting_line(
                l.t("extensions.codesweep.check"),
                switch("codesweep-check-on", l.t("extensions.codesweep.check"), check_on, c).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.codesweep.check ^= true;
                    this.save_settings();
                    cx.notify();
                })),
            ))
            .child(setting_line(
                l.t("extensions.codesweep.format"),
                switch("codesweep-format-on", l.t("extensions.codesweep.format"), format_on, c).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.codesweep.format ^= true;
                    this.save_settings();
                    cx.notify();
                })),
            ))
            .when(
                self.open
                    .as_ref()
                    .and_then(|o| o.project.items.first())
                    .is_some_and(|it| has_external_formatter(Path::new(&it.path))),
                |d| d.child(hint(l.t("extensions.codesweep.external_formatter"), c)),
            )
    }
}

/// Checks whether a project folder configures Prettier, ESLint, or Biome.
fn has_external_formatter(folder: &Path) -> bool {
    const CONFIGS: &[&str] = &[
        ".prettierrc",
        ".prettierrc.json",
        ".prettierrc.yml",
        ".prettierrc.yaml",
        ".prettierrc.js",
        ".prettierrc.cjs",
        ".prettierrc.mjs",
        ".prettierrc.toml",
        "prettier.config.js",
        "prettier.config.cjs",
        "prettier.config.mjs",
        ".eslintrc",
        ".eslintrc.json",
        ".eslintrc.yml",
        ".eslintrc.yaml",
        ".eslintrc.js",
        ".eslintrc.cjs",
        "eslint.config.js",
        "eslint.config.mjs",
        "eslint.config.cjs",
        "eslint.config.ts",
        "biome.json",
        "biome.jsonc",
    ];
    CONFIGS.iter().any(|name| folder.join(name).is_file())
}

/// Maps a Karya CodeSweep rule identifier to its translation key in `lang/en.json` and `lang/hi.json`.
#[allow(dead_code)]
pub(in crate::shell) fn finding_key(rule: &str) -> &'static str {
    match rule {
        "unused_function" => "codesweep.unused_function",
        "unused_variable" => "codesweep.unused_variable",
        "unused_import" => "codesweep.unused_import",
        "let_never_reassigned" => "codesweep.let_never_reassigned",
        "no_var" => "codesweep.no_var",
        "unreachable" => "codesweep.unreachable",
        "unused_export" => "codesweep.unused_export",
        "syntax_error" => "codesweep.syntax_error",
        _ => "codesweep.syntax_error",
    }
}
