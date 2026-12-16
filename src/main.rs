mod spike;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gpui::{
    App, Bounds, Context, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    relative, rgb, size,
};
use ks_code_core::D56_PROBE_CASES;

struct SpikeWindow;

impl Render for SpikeWindow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // DESIGN.md light theme tokens: bg #f7f4ee, surface #fdfbf7, text #1f1b16, accent #0f6b63
        let mut root = div()
            .size_full()
            .bg(rgb(0xf7f4ee))
            .text_color(rgb(0x1f1b16))
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(0x0f6b63))
                    .line_height(relative(1.4))
                    .child("Karya Code — देवनागरी शेपिंग जांच (D56 Spike)"),
            );

        for case in D56_PROBE_CASES {
            root = root.child(
                div()
                    .bg(rgb(0xfdfbf7))
                    .border_1()
                    .border_color(rgb(0xdcd6cc))
                    .rounded_md()
                    .p_3()
                    .text_base()
                    .line_height(relative(1.55))
                    .child(format!("[{}] {}", case.id, case.text)),
            );
        }

        root
    }
}

fn run_headless_probe() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    let summary = {
        let text = Arc::new(gpui_platform_apple::AppleTextSystem::new());
        spike::run_probe(text)
    };
    #[cfg(not(target_os = "macos"))]
    let summary = {
        let platform = gpui_platform::current_platform(true);
        spike::run_probe(platform.text_system())
    };

    println!("{}", serde_json::to_string_pretty(&summary)?);
    if !summary.all_non_tofu
        || !summary.all_line_wrapper_wraps_valid
        || !summary.all_cursor_x_monotonic
        || !summary.all_snapped_roundtrips_valid
    {
        anyhow::bail!("Devanagari shaping probe reported failures");
    }
    Ok(())
}

fn run_headless_selftest() -> anyhow::Result<()> {
    let verified = Arc::new(AtomicBool::new(false));
    let verified_cb = verified.clone();
    gpui_platform::headless().run(move |cx: &mut App| {
        let text_system = cx.text_system().clone();
        let fonts = text_system.all_font_names();
        let font_id = text_system.resolve_font(&spike::spike_ui_font());
        let width = text_system.layout_width(font_id, px(16.0), 'क');
        verified_cb.store(
            !fonts.is_empty() && f32::from(width) > 0.0,
            Ordering::Release,
        );
        println!(
            "{{\"selftest\":\"ok\",\"font_count\":{},\"ka_width_px\":{:.2}}}",
            fonts.len(),
            f32::from(width)
        );
        cx.quit();
    });
    if !verified.load(Ordering::Acquire) {
        anyhow::bail!("headless gpui App text_system check failed");
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--probe") {
        return run_headless_probe();
    }
    if args.iter().any(|a| a == "--selftest") {
        return run_headless_selftest();
    }

    gpui_platform::application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(760.0), px(520.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| SpikeWindow),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}
