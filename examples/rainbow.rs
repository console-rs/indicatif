use std::{fmt::Write, thread, time::Duration};

use console::Color::{self, Black, White};
use console::{colors_enabled_stderr, style};
use indicatif::{style::TemplateError, ProgressBar, ProgressState, ProgressStyle};

fn main() -> Result<(), TemplateError> {
    // ANSI background colors paired with a contrasting foreground.
    const PALETTE: [(u8, Color); 14] = [
        (160, White),
        (202, Black),
        (214, Black),
        (226, Black),
        (154, Black),
        (46, Black),
        (48, Black),
        (51, Black),
        (39, Black),
        (27, White),
        (57, White),
        (129, White),
        (201, Black),
        (198, Black),
    ];
    const COLOR_CYCLES: usize = 4;

    let rainbow = ProgressStyle::with_template("┌{border}┐\n│{rainbow}│\n└{border}┘")?
        .with_width_aware_key("border", |_: &ProgressState, width, out: &mut dyn Write| {
            out.write_str(&"─".repeat(width)).unwrap();
        })?
        .with_width_aware_key(
            "rainbow",
            |state: &ProgressState, width: usize, out: &mut dyn Write| {
                let progress = state.fraction();
                let filled = (progress * width as f32) as usize;
                let label = format!(" {:>3.0}%", progress * 100.0);

                if colors_enabled_stderr() {
                    let phase = (progress * (PALETTE.len() * COLOR_CYCLES) as f32) as usize;
                    let (background, foreground) = PALETTE[phase % PALETTE.len()];
                    let row = format!("{label:<filled$}");
                    let (fill, empty) = row.split_at(filled);
                    let fill = style(fill)
                        .fg(foreground)
                        .on_color256(background)
                        .for_stderr();
                    write!(out, "{fill}{empty}").unwrap();
                } else {
                    let blocks = "█".repeat(filled.saturating_sub(label.len()));
                    write!(out, "{label}{blocks}").unwrap();
                }
            },
        )?;

    let bar = ProgressBar::new(100).with_style(rainbow);
    for position in 0..100 {
        bar.set_position(position);
        thread::sleep(Duration::from_millis(45));
    }
    bar.finish();
    Ok(())
}
