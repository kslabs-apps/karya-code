//! The page of Karya Tidy: its card, to install, turn on/off and uninstall it, and below it, once it is
//! installed, the "Check code" and "Format code" switches (both on by default, Spec 30 §2).

use super::*;
use crate::extensions::Kind;

impl Shell {
    pub(in crate::shell) fn tidy_layout(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let installed = self.extension(Kind::Tidy).is_some_and(|s| s.version.is_some());
        self.program_page(Kind::Tidy, l, c, cx).when(installed, |d| d.child(self.tidy_settings_view(l, c, cx)))
    }

    fn tidy_settings_view(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let check_on = self.settings.tidy.check;
        let format_on = self.settings.tidy.format;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_4()
            .child(setting_line(
                l.t("extensions.tidy.check"),
                switch("tidy-check-on", l.t("extensions.tidy.check"), check_on, c).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.tidy.check ^= true;
                    this.save_settings();
                    cx.notify();
                })),
            ))
            .child(setting_line(
                l.t("extensions.tidy.format"),
                switch("tidy-format-on", l.t("extensions.tidy.format"), format_on, c).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.tidy.format ^= true;
                    this.save_settings();
                    cx.notify();
                })),
            ))
            .when(
                self.open
                    .as_ref()
                    .and_then(|o| o.project.items.first())
                    .is_some_and(|it| has_external_formatter(Path::new(&it.path))),
                |d| d.child(hint(l.t("extensions.tidy.external_formatter"), c)),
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

/// Maps a Karya Tidy rule identifier to its translation key in `lang/en.json` and `lang/hi.json`.
#[allow(dead_code)]
pub(in crate::shell) fn finding_key(rule: &str) -> &'static str {
    match rule {
        "unused_function" => "tidy.unused_function",
        "unused_variable" => "tidy.unused_variable",
        "unused_import" => "tidy.unused_import",
        "let_never_reassigned" => "tidy.let_never_reassigned",
        "no_var" => "tidy.no_var",
        "unreachable" => "tidy.unreachable",
        "unused_export" => "tidy.unused_export",
        "syntax_error" => "tidy.syntax_error",
        _ => "tidy.syntax_error",
    }
}
